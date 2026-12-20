//! COLRv1 / COLRv0 彩色字形，按 Chrome Linux（Skia Fontations 后端）的管线绘制。
//!
//! 对应上游实现（Skia `src/ports/SkTypeface_fontations.cpp` 与 `src/ports/fontations/src/colr.rs`）：
//!
//! - 字形图边界：COLRv1 有 ClipBox 时取 `bounding_box(坐标, 字号)`，y 取反、经剩余矩阵后 `roundOut`；
//!   否则用 `BoundsPainter` 把各层裁剪字形路径与裁剪框的设备包围盒并起来；
//! - 字形图是一张清零的 N32 预乘位图，画布先平移 `(-left, -top)`，再乘 `scalerMatrix · scale(1/upem)`，
//!   之后按 skrifa 的 paint 回调逐层绘制（`ColorPainter`）：裁剪字形 / 裁剪框都是抗锯齿裁剪，
//!   纯色填充走 ARGB32 传统 blitter，渐变走光栅管线（非预乘 sRGB 插值、按像素中心取样），
//!   `push_layer` 是 `saveLayer`，恢复时以对应混合模式合成；
//! - 字形图不带次像素平移，按字形原点的整数部分贴进画布，`S32A_Opaque` / `S32A_Blend` 逐像素 SrcOver。

use crate::glyph_mask::{mul_div255_round, Pen};
use skrifa::color::{Brush, ColorPainter, ColorStop, CompositeMode, Extend, Transform};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlineGlyphCollection};
use skrifa::raw::types::BoundingBox;
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use tiny_skia::Pixmap;

/// CPAL 里表示「用文字前景色」的调色板下标。
const FOREGROUND: u16 = 0xFFFF;

/// 一枚彩色字形的绘制参数。
pub(crate) struct ColorGlyphRun<'a> {
    pub(crate) font: &'a FontRef<'a>,
    pub(crate) outlines: &'a OutlineGlyphCollection<'a>,
    pub(crate) coords: LocationRef<'a>,
    pub(crate) glyph: GlyphId,
    /// y 向缩放后的设备字号（`fScale.y()`）。
    pub(crate) ppem: f32,
    /// 剩余矩阵 (m0, m1, m2, m3)：x' = m0·x + m2·y，y' = m1·x + m3·y（y 轴向下）。
    pub(crate) remaining: [f32; 4],
    /// 字形原点的整数设备坐标。
    pub(crate) origin: [i64; 2],
    /// 文字颜色（非预乘 RGBA），既是前景色，也以 alpha 调制整张字形图。
    pub(crate) color: [u8; 4],
}

/// 该字形是否有彩色版本（COLRv1 优先，其次 COLRv0）。
pub(crate) fn has_color_glyph(font: &FontRef<'_>, glyph: GlyphId) -> bool {
    font.color_glyphs().get(glyph).is_some()
}

/// COLRv1 字形在给定字号下的整数顶边（`SkGlyph` 边界，clip box y 取反后 roundOut）；没有 clip box 时为 `None`。
pub(crate) fn ink_top(
    font: &FontRef<'_>,
    coords: LocationRef<'_>,
    glyph: GlyphId,
    size: f32,
) -> Option<f32> {
    let b = font
        .color_glyphs()
        .get(glyph)?
        .bounding_box(coords, Size::new(size))?;
    Some(libm::floorf(-b.y_max))
}

/// 一张 ARGB 字形图：预乘 RGBA8，左上角在设备坐标 `(left, top)`。
pub(crate) struct ColorImage {
    pub(crate) left: i64,
    pub(crate) top: i64,
    pub(crate) width: usize,
    pub(crate) pixels: Vec<u8>,
}

/// 生成彩色字形图（`generateImage` 的 COLR 分支），不贴进画布。
/// 外层 `None`：没有彩色版本或绘制失败；`Some(None)`：字形图为空。
pub(crate) fn render(run: &ColorGlyphRun<'_>) -> Option<Option<ColorImage>> {
    let color_glyph = run.font.color_glyphs().get(run.glyph)?;
    let upem = run.font.head().map(|h| h.units_per_em()).unwrap_or(0);
    if upem == 0 {
        return None;
    }
    let [m0, m1, m2, m3] = run.remaining;
    let remaining = tiny_skia::Transform::from_row(m0, m1, m2, m3, 0., 0.);
    // scalerMatrix = 剩余矩阵 · scale(ppem)，再 preScale(1/upem) 让 paint 回调在字体单位里工作。
    let scaler = remaining
        .pre_scale(run.ppem, run.ppem)
        .pre_scale(1. / f32::from(upem), 1. / f32::from(upem));
    let bounds = match color_glyph.bounding_box(run.coords, Size::new(run.ppem)) {
        Some(b) => {
            let rect = tiny_skia::Rect::from_ltrb(b.x_min, -b.y_max, b.x_max, -b.y_min);
            rect.and_then(|r| map_rect(remaining, r))
        }
        None => {
            let mut painter = BoundsPainter {
                outlines: run.outlines,
                coords: run.coords,
                stack: vec![scaler],
                bounds: None,
                clip_level: 0,
            };
            color_glyph
                .paint(run.coords, &mut painter)
                .ok()
                .and(painter.bounds)
        }
    };
    let Some(bounds) = bounds else {
        return Some(None);
    };
    let Some((left, top, width, height)) = image_bounds(bounds) else {
        // 超出单字形位图像素上限时返回 `None`，交由调用方回退到矢量轮廓绘制而非直接丢字。
        return None;
    };
    let palette: Vec<[u8; 4]> = run
        .font
        .color_palettes()
        .get(0)
        .map(|p| {
            p.colors()
                .iter()
                .map(|c| [c.red, c.green, c.blue, c.alpha])
                .collect()
        })
        .unwrap_or_default();
    let ctm = scaler.post_translate(-left as f32, -top as f32);
    let mut canvas = Canvas {
        outlines: run.outlines,
        coords: run.coords,
        palette,
        foreground: run.color,
        width,
        height,
        pixels: vec![0; width * height * 4],
        transforms: vec![ctm],
        clips: vec![None],
        layers: Vec::new(),
        work: 0,
    };
    // 超出工作量预算的字形放弃绘制（同绘制失败）。
    if color_glyph.paint(run.coords, &mut canvas).is_err() || canvas.over_budget() {
        return None;
    }
    Some(Some(ColorImage {
        left: run.origin[0] + i64::from(left),
        top: run.origin[1] + i64::from(top),
        width,
        pixels: canvas.pixels,
    }))
}

/// 字形图的像素上限（4096 × 4096）。Skia 把大于图集尺寸的字形改走路径 / 绘制对象，不生成
/// 这么大的掩码；这里逐字形生成位图，超出上限按空字形处理，避免巨额分配。
const MAX_IMAGE_PIXELS: u64 = 1 << 24;

/// 一枚字形全部填充、裁剪与图层合成累计处理的像素数上限。skrifa 的遍历最多访问 16384 个
/// 节点（`MAX_NODES`），但每个节点都要扫一遍整张字形图；预算按 4096 次整图操作 × 上限面积
/// 的 1/16 取值，正常字形（几十层、百像素见方）远达不到。
const MAX_WORK_PIXELS: u64 = 1 << 32;

/// 累计一次处理 `area` 像素的整图操作，返回累计量是否仍在 [`MAX_WORK_PIXELS`] 之内。
fn charge_work(work: &mut u64, area: u64) -> bool {
    *work = work.saturating_add(area);
    *work <= MAX_WORK_PIXELS
}

/// `roundOut` 后的整数字形图边界 `(left, top, width, height)`；空或超出上限时为 `None`。
///
/// 对齐 Skia `SkScalerContext::SaturateGlyphBounds`：左上角饱和到 int16，宽高饱和到 uint16
/// （`SkGlyph` 的字段宽度）。宽高按 i64 求差，极大的边界不会在 i32 上溢出。
fn image_bounds(bounds: tiny_skia::Rect) -> Option<(i32, i32, usize, usize)> {
    // f32 → i64 的 `as` 转换饱和（NaN 为 0）。
    let left = libm::floorf(bounds.left()) as i64;
    let top = libm::floorf(bounds.top()) as i64;
    let right = libm::ceilf(bounds.right()) as i64;
    let bottom = libm::ceilf(bounds.bottom()) as i64;
    let saturate_i16 = |v: i64| v.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i32;
    let saturate_u16 = |v: i64| v.clamp(0, i64::from(u16::MAX)) as usize;
    let width = saturate_u16(right.saturating_sub(left));
    let height = saturate_u16(bottom.saturating_sub(top));
    if width == 0 || height == 0 || (width as u64) * (height as u64) > MAX_IMAGE_PIXELS {
        return None;
    }
    Some((saturate_i16(left), saturate_i16(top), width, height))
}

/// `SkMatrix::mapRect`：四角映射后取轴对齐包围盒。
fn map_rect(m: tiny_skia::Transform, r: tiny_skia::Rect) -> Option<tiny_skia::Rect> {
    let mut pts = [
        tiny_skia::Point::from_xy(r.left(), r.top()),
        tiny_skia::Point::from_xy(r.right(), r.top()),
        tiny_skia::Point::from_xy(r.right(), r.bottom()),
        tiny_skia::Point::from_xy(r.left(), r.bottom()),
    ];
    m.map_points(&mut pts);
    let (mut l, mut t, mut rr, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in pts {
        l = l.min(p.x);
        t = t.min(p.y);
        rr = rr.max(p.x);
        b = b.max(p.y);
    }
    tiny_skia::Rect::from_ltrb(l, t, rr, b)
}

/// `SkMatrixFromFontationsTransform`：y 轴取反后的仿射矩阵。
fn to_matrix(t: &Transform) -> tiny_skia::Transform {
    tiny_skia::Transform::from_row(t.xx, -t.yx, -t.xy, t.yy, t.dx, -t.dy)
}

/// 未缩放（字体单位）、不 hinting 的字形轮廓，y 轴向下（`generatePathForGlyphId(.., upem, no_hinting)`）。
fn glyph_path(
    outlines: &OutlineGlyphCollection<'_>,
    coords: LocationRef<'_>,
    glyph: GlyphId,
) -> Option<tiny_skia::Path> {
    let outline = outlines.get(glyph)?;
    let mut pen = Pen::new();
    outline
        .draw(DrawSettings::unhinted(Size::unscaled(), coords), &mut pen)
        .ok()?;
    pen.finish()
}

fn union(a: Option<tiny_skia::Rect>, b: tiny_skia::Rect) -> Option<tiny_skia::Rect> {
    Some(match a {
        None => b,
        Some(a) => tiny_skia::Rect::from_ltrb(
            a.left().min(b.left()),
            a.top().min(b.top()),
            a.right().max(b.right()),
            a.bottom().max(b.bottom()),
        )?,
    })
}

/// Skia `BoundsPainter`：只在第一层裁剪处累计包围盒（往里的绘制不会超出它）。
struct BoundsPainter<'a> {
    outlines: &'a OutlineGlyphCollection<'a>,
    coords: LocationRef<'a>,
    stack: Vec<tiny_skia::Transform>,
    bounds: Option<tiny_skia::Rect>,
    clip_level: u32,
}

impl ColorPainter for BoundsPainter<'_> {
    fn push_transform(&mut self, transform: Transform) {
        if self.clip_level > 0 {
            return;
        }
        let top = *self
            .stack
            .last()
            .unwrap_or(&tiny_skia::Transform::identity());
        self.stack.push(top.pre_concat(to_matrix(&transform)));
    }
    fn pop_transform(&mut self) {
        if self.clip_level > 0 {
            return;
        }
        self.stack.pop();
    }
    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        if self.clip_level == 0 {
            let top = *self
                .stack
                .last()
                .unwrap_or(&tiny_skia::Transform::identity());
            if let Some(path) =
                glyph_path(self.outlines, self.coords, glyph).and_then(|p| p.transform(top))
            {
                self.bounds = union(self.bounds, path.bounds());
            }
        }
        self.clip_level += 1;
    }
    fn push_clip_box(&mut self, clip_box: BoundingBox<f32>) {
        if self.clip_level == 0 {
            let top = *self
                .stack
                .last()
                .unwrap_or(&tiny_skia::Transform::identity());
            if let Some(r) = tiny_skia::Rect::from_ltrb(
                clip_box.x_min,
                -clip_box.y_max,
                clip_box.x_max,
                -clip_box.y_min,
            )
            .and_then(|r| map_rect(top, r))
            {
                self.bounds = union(self.bounds, r);
            }
        }
        self.clip_level += 1;
    }
    fn pop_clip(&mut self) {
        self.clip_level = self.clip_level.saturating_sub(1);
    }
    fn fill(&mut self, _brush: Brush<'_>) {}
    fn fill_glyph(
        &mut self,
        glyph: GlyphId,
        _brush_transform: Option<Transform>,
        _brush: Brush<'_>,
    ) {
        self.push_clip_glyph(glyph);
        self.pop_clip();
    }
    fn push_layer(&mut self, _composite_mode: CompositeMode) {}
}

/// 以字形图为目标的最小 SkCanvas：变换栈、抗锯齿裁剪栈（A8 覆盖率）、图层栈。
struct Canvas<'a> {
    outlines: &'a OutlineGlyphCollection<'a>,
    coords: LocationRef<'a>,
    /// CPAL 调色板 0（非预乘 RGBA）。
    palette: Vec<[u8; 4]>,
    foreground: [u8; 4],
    width: usize,
    height: usize,
    /// 当前图层（预乘 RGBA8）。
    pixels: Vec<u8>,
    transforms: Vec<tiny_skia::Transform>,
    /// 每层裁剪：`None` 表示不裁剪。
    clips: Vec<Option<Vec<u8>>>,
    /// `saveLayer` 时压下的底层像素与恢复时的混合模式。
    layers: Vec<(Vec<u8>, CompositeMode)>,
    /// 已处理的像素数（每次填充、裁剪、图层各计整张图）；超过 [`MAX_WORK_PIXELS`] 后
    /// 其余操作都跳过，整枚字形按绘制失败处理。
    work: u64,
}

/// 渐变的一种几何。
enum Geometry {
    Linear {
        p0: [f32; 2],
        p1: [f32; 2],
    },
    Radial {
        c0: [f32; 2],
        r0: f32,
        c1: [f32; 2],
        r1: f32,
    },
    Sweep {
        c: [f32; 2],
        start: f32,
        end: f32,
    },
}

/// 渐变着色器：局部坐标的几何、色标（非预乘 RGBA，0..1）、平铺方式、设备到局部的逆矩阵。
struct Gradient {
    geometry: Geometry,
    stops: Vec<f32>,
    colors: Vec<[f32; 4]>,
    extend: Extend,
    inverse: tiny_skia::Transform,
}

impl Canvas<'_> {
    /// 记一次整图操作；预算用尽时返回 `false`，调用方跳过这次操作。
    fn charge(&mut self) -> bool {
        charge_work(&mut self.work, (self.width as u64) * (self.height as u64))
    }

    fn over_budget(&self) -> bool {
        self.work > MAX_WORK_PIXELS
    }

    fn ctm(&self) -> tiny_skia::Transform {
        *self
            .transforms
            .last()
            .unwrap_or(&tiny_skia::Transform::identity())
    }

    fn clip(&self) -> Option<&Vec<u8>> {
        self.clips.last().and_then(|c| c.as_ref())
    }

    /// 抗锯齿填充路径（设备坐标经当前矩阵）得到的覆盖率。
    fn coverage(&self, path: &tiny_skia::Path, transform: tiny_skia::Transform) -> Vec<u8> {
        fl_aaa::fill_path(path, transform, self.width as u32, self.height as u32)
    }

    /// `clipPath(path, AA)` 的交集：新覆盖率与旧裁剪逐像素 `SkMulDiv255Round`。
    fn push_clip_path(&mut self, path: Option<tiny_skia::Path>) {
        if !self.charge() {
            // 只保持栈平衡；整枚字形随后按失败丢弃。
            self.clips.push(None);
            return;
        }
        let mut mask = match path {
            Some(p) => self.coverage(&p, self.ctm()),
            None => vec![0; self.width * self.height],
        };
        if let Some(old) = self.clip() {
            for (m, &o) in mask.iter_mut().zip(old) {
                *m = mul_div255_round(u32::from(*m), u32::from(o)) as u8;
            }
        }
        self.clips.push(Some(mask));
    }

    fn color_of(&self, palette_index: u16, alpha: f32) -> [f32; 4] {
        let c = if palette_index == FOREGROUND {
            self.foreground
        } else {
            // 越界下标按 Skia 取品红。
            *self
                .palette
                .get(usize::from(palette_index))
                .unwrap_or(&[255, 0, 255, 255])
        };
        [
            f32::from(c[0]) / 255.,
            f32::from(c[1]) / 255.,
            f32::from(c[2]) / 255.,
            f32::from(c[3]) / 255. * alpha,
        ]
    }

    /// 纯色填充（ARGB32 传统 blitter）。`cover` 为 `None` 表示整张画布（`drawPaint`）。
    fn fill_solid(&mut self, color: [f32; 4], cover: Option<Vec<u8>>) {
        // SkColor4f::toSkColor：逐通道 ×255 四舍五入；再 SkPreMultiplyARGB。
        let unpremul = color.map(|v| (v.clamp(0., 1.) * 255. + 0.5) as u32);
        let a = unpremul[3];
        let pm = [
            mul_div255_round(unpremul[0], a),
            mul_div255_round(unpremul[1], a),
            mul_div255_round(unpremul[2], a),
            a,
        ];
        let clip = self.clips.last().and_then(|c| c.as_deref());
        for i in 0..self.width * self.height {
            let mut aa = cover.as_ref().map_or(255, |c| u32::from(c[i]));
            if let Some(clip) = &clip {
                aa = mul_div255_round(aa, u32::from(clip[i]));
            }
            if aa == 0 {
                continue;
            }
            let px = &mut self.pixels[i * 4..i * 4 + 4];
            if aa == 255 && pm[3] == 255 {
                for (d, &s) in px.iter_mut().zip(&pm) {
                    *d = s as u8;
                }
                continue;
            }
            // SkBlitRow::Color32：sc = SkAlphaMulQ(pm, aa+1)，dst = sc + SkAlphaMulQ(dst, 256 - sc.a)。
            let scale = if aa == 255 { 256 } else { aa + 1 };
            let sc = pm.map(|v| (v * scale) >> 8);
            let dst_scale = 256 - sc[3];
            for (d, &s) in px.iter_mut().zip(&sc) {
                *d = (s + ((u32::from(*d) * dst_scale) >> 8)) as u8;
            }
        }
    }

    /// 渐变填充（光栅管线，f32 计算，SrcOver 后按覆盖率插值）。
    fn fill_gradient(&mut self, gradient: &Gradient, cover: Option<Vec<u8>>) {
        let clip = self.clips.last().and_then(|c| c.as_deref());
        for y in 0..self.height {
            for x in 0..self.width {
                let i = y * self.width + x;
                let mut aa = cover.as_ref().map_or(255, |c| u32::from(c[i]));
                if let Some(clip) = &clip {
                    aa = mul_div255_round(aa, u32::from(clip[i]));
                }
                if aa == 0 {
                    continue;
                }
                let Some(src) = gradient.shade(x as f32 + 0.5, y as f32 + 0.5) else {
                    continue;
                };
                let px = &mut self.pixels[i * 4..i * 4 + 4];
                let dst = [0, 1, 2, 3].map(|k| f32::from(px[k]) / 255.);
                let c = aa as f32 / 255.;
                for k in 0..4 {
                    let blended = src[k] + dst[k] * (1. - src[3]);
                    px[k] = store(dst[k] + (blended - dst[k]) * c);
                }
            }
        }
    }

    fn fill_brush(
        &mut self,
        brush: Brush<'_>,
        cover: Option<Vec<u8>>,
        brush_transform: tiny_skia::Transform,
    ) {
        if !self.charge() {
            return;
        }
        let (geometry, stops, extend) = match brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => {
                let color = self.color_of(palette_index, alpha);
                self.fill_solid(color, cover);
                return;
            }
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => (
                Geometry::Linear {
                    p0: [p0.x, -p0.y],
                    p1: [p1.x, -p1.y],
                },
                color_stops,
                extend,
            ),
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => (
                Geometry::Radial {
                    c0: [c0.x, -c0.y],
                    r0,
                    c1: [c1.x, -c1.y],
                    r1,
                },
                color_stops,
                extend,
            ),
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => (
                Geometry::Sweep {
                    c: [c0.x, -c0.y],
                    start: start_angle,
                    end: end_angle,
                },
                color_stops,
                extend,
            ),
        };
        let (mut offsets, mut colors) = self.stops(stops);
        if offsets.is_empty() {
            return;
        }
        if offsets.len() == 1 {
            // 只有一个色标：Skia 直接画纯色。
            let c = colors[0];
            self.fill_solid(c, cover);
            return;
        }
        let geometry = match geometry {
            Geometry::Radial { c0, r0, c1, r1 } => {
                match truncate_negative_radii(c0, r0, c1, r1, extend, &mut offsets, &mut colors) {
                    Some(g) => g,
                    None => return,
                }
            }
            g => g,
        };
        let Some(inverse) = self.ctm().pre_concat(brush_transform).invert() else {
            return;
        };
        let gradient = Gradient {
            geometry,
            stops: offsets,
            colors,
            extend,
            inverse,
        };
        self.fill_gradient(&gradient, cover);
    }

    /// `populateStopsAndColors`。
    fn stops(&self, stops: &[ColorStop]) -> (Vec<f32>, Vec<[f32; 4]>) {
        let offsets = stops.iter().map(|s| s.offset).collect();
        let colors = stops
            .iter()
            .map(|s| self.color_of(s.palette_index, s.alpha))
            .collect();
        (offsets, colors)
    }

    /// `restore()` 合并 `saveLayer`：图层以混合模式画回底层，当前裁剪作覆盖率。
    fn pop_layer_into(&mut self, below: Vec<u8>, mode: CompositeMode) {
        let src = std::mem::replace(&mut self.pixels, below);
        let clip = self.clips.last().and_then(|c| c.as_deref());
        for i in 0..self.width * self.height {
            let aa = clip.as_ref().map_or(255, |c| u32::from(c[i]));
            if aa == 0 {
                continue;
            }
            let s = [0, 1, 2, 3].map(|k| u32::from(src[i * 4 + k]));
            let px = &mut self.pixels[i * 4..i * 4 + 4];
            if matches!(mode, CompositeMode::SrcOver) && aa == 255 {
                // S32A_Opaque_BlitRow32：dst = src + SkAlphaMulQ(dst, 256 - src.a)。
                let dst_scale = 256 - s[3];
                for (d, &v) in px.iter_mut().zip(&s) {
                    *d = (v + ((u32::from(*d) * dst_scale) >> 8)).min(255) as u8;
                }
                continue;
            }
            let sf = s.map(|v| v as f32 / 255.);
            let df = [0, 1, 2, 3].map(|k| f32::from(px[k]) / 255.);
            let out = blend(mode, sf, df);
            let c = aa as f32 / 255.;
            for k in 0..4 {
                px[k] = store(df[k] + (out[k] - df[k]) * c);
            }
        }
    }
}

impl ColorPainter for Canvas<'_> {
    fn push_transform(&mut self, transform: Transform) {
        let top = self.ctm().pre_concat(to_matrix(&transform));
        self.transforms.push(top);
    }

    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        let path = glyph_path(self.outlines, self.coords, glyph);
        self.push_clip_path(path);
    }

    fn push_clip_box(&mut self, clip_box: BoundingBox<f32>) {
        let path = tiny_skia::Rect::from_ltrb(
            clip_box.x_min,
            -clip_box.y_min,
            clip_box.x_max,
            -clip_box.y_max,
        )
        .or_else(|| {
            tiny_skia::Rect::from_ltrb(
                clip_box.x_min,
                -clip_box.y_max,
                clip_box.x_max,
                -clip_box.y_min,
            )
        })
        .map(tiny_skia::PathBuilder::from_rect);
        self.push_clip_path(path);
    }

    fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }

    fn fill(&mut self, brush: Brush<'_>) {
        self.fill_brush(brush, None, tiny_skia::Transform::identity());
    }

    fn fill_glyph(&mut self, glyph: GlyphId, brush_transform: Option<Transform>, brush: Brush<'_>) {
        // Skia 的 fill_glyph_*：路径按当前矩阵抗锯齿填充，渐变额外乘画笔矩阵。
        let Some(path) = glyph_path(self.outlines, self.coords, glyph) else {
            return;
        };
        if !self.charge() {
            return;
        }
        let cover = self.coverage(&path, self.ctm());
        let paint_transform = brush_transform
            .as_ref()
            .map_or(tiny_skia::Transform::identity(), to_matrix);
        self.fill_brush(brush, Some(cover), paint_transform);
    }

    fn push_layer(&mut self, composite_mode: CompositeMode) {
        if !self.charge() {
            // 空的底层表示没有真正分出图层（预算已用尽），恢复时什么也不做。
            self.layers.push((Vec::new(), composite_mode));
            return;
        }
        let below = std::mem::replace(&mut self.pixels, vec![0; self.width * self.height * 4]);
        self.layers.push((below, composite_mode));
    }

    fn pop_layer(&mut self) {
        let Some((below, mode)) = self.layers.pop() else {
            return;
        };
        if below.is_empty() {
            return;
        }
        if !self.charge() {
            self.pixels = below;
            return;
        }
        self.pop_layer_into(below, mode);
    }
}

/// 光栅管线的 `store_8888`：截到 [0, 1] 后 ×255 就近取整（偶数舍入）。
fn store(v: f32) -> u8 {
    libm::rintf(v.clamp(0., 1.) * 255.) as u8
}

impl Gradient {
    /// 设备像素中心处的预乘颜色；落在锥形渐变的未定义区时返回 `None`（透明）。
    fn shade(&self, x: f32, y: f32) -> Option<[f32; 4]> {
        // 着色器把设备点经逆矩阵映回渐变空间（`SkMatrix::mapPoints`）。
        let mut q = tiny_skia::Point::from_xy(x, y);
        self.inverse.map_point(&mut q);
        let p = [q.x, q.y];
        let t = match self.geometry {
            Geometry::Linear { p0, p1 } => {
                let d = [p1[0] - p0[0], p1[1] - p0[1]];
                let len2 = d[0] * d[0] + d[1] * d[1];
                if len2 == 0. {
                    return None;
                }
                ((p[0] - p0[0]) * d[0] + (p[1] - p0[1]) * d[1]) / len2
            }
            Geometry::Radial { c0, r0, c1, r1 } => two_point_conical(p, c0, r0, c1, r1)?,
            Geometry::Sweep { c, start, end } => {
                let mut angle = libm::atan2f(p[1] - c[1], p[0] - c[0]).to_degrees();
                if angle < 0. {
                    angle += 360.;
                }
                if end == start {
                    return None;
                }
                (angle - start) / (end - start)
            }
        };
        let t = match self.extend {
            Extend::Repeat => t - libm::floorf(t),
            Extend::Reflect => {
                let m = t - 2. * libm::floorf(t * 0.5);
                if m > 1. {
                    2. - m
                } else {
                    m
                }
            }
            _ => t.clamp(0., 1.),
        };
        let c = sample(&self.stops, &self.colors, t);
        Some([c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]])
    }
}

/// 色标插值（非预乘）：t 落在哪一段就在该段两端线性插值，两端之外取端点色。
fn sample(stops: &[f32], colors: &[[f32; 4]], t: f32) -> [f32; 4] {
    if t <= stops[0] {
        return colors[0];
    }
    for i in 1..stops.len() {
        if t <= stops[i] {
            let span = stops[i] - stops[i - 1];
            if span <= 0. {
                return colors[i];
            }
            let f = (t - stops[i - 1]) / span;
            let (a, b) = (colors[i - 1], colors[i]);
            return [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * f);
        }
    }
    colors[colors.len() - 1]
}

/// 两点锥形渐变：求满足 |p − c(t)| = r(t)、r(t) ≥ 0 的最大 t。
fn two_point_conical(p: [f32; 2], c0: [f32; 2], r0: f32, c1: [f32; 2], r1: f32) -> Option<f32> {
    let cd = [c1[0] - c0[0], c1[1] - c0[1]];
    let pd = [p[0] - c0[0], p[1] - c0[1]];
    let dr = r1 - r0;
    let a = cd[0] * cd[0] + cd[1] * cd[1] - dr * dr;
    let b = pd[0] * cd[0] + pd[1] * cd[1] + r0 * dr;
    let c = pd[0] * pd[0] + pd[1] * pd[1] - r0 * r0;
    if a.abs() < 1e-12 {
        if b == 0. {
            return None;
        }
        let t = c / (2. * b);
        return (r0 + t * dr >= 0.).then_some(t);
    }
    let disc = b * b - a * c;
    if disc < 0. {
        return None;
    }
    let root = disc.sqrt();
    let (t1, t2) = ((b + root) / a, (b - root) / a);
    let (hi, lo) = if t1 > t2 { (t1, t2) } else { (t2, t1) };
    if r0 + hi * dr >= 0. {
        Some(hi)
    } else if r0 + lo * dr >= 0. {
        Some(lo)
    } else {
        None
    }
}

/// `configure_radial_paint` 对负半径的处理（colr-gradients-spec#367）。
fn truncate_negative_radii(
    mut c0: [f32; 2],
    mut r0: f32,
    mut c1: [f32; 2],
    mut r1: f32,
    extend: Extend,
    stops: &mut Vec<f32>,
    colors: &mut Vec<[f32; 4]>,
) -> Option<Geometry> {
    if r0 >= 0. && r1 >= 0. {
        return Some(Geometry::Radial { c0, r0, c1, r1 });
    }
    if r0 == r1 {
        return None;
    }
    let to_end = [c1[0] - c0[0], c1[1] - c0[1]];
    let radius_diff = r1 - r0;
    if matches!(extend, Extend::Pad) || matches!(extend, Extend::Unknown) {
        let mut zero_stop = 0.;
        let mut truncate_start = true;
        if r0 < 0. {
            zero_stop = -r0 / (r1 - r0);
            r0 = 0.;
            c0 = [c0[0] + to_end[0] * zero_stop, c0[1] + to_end[1] * zero_stop];
        }
        if r1 < 0. {
            truncate_start = false;
            zero_stop = -r0 / (r1 - r0);
            r1 = 0.;
            let k = 1. - zero_stop;
            c1 = [c1[0] - (c1[0] - c0[0]) * k, c1[1] - (c1[1] - c0[1]) * k];
        }
        if !(r0 == 0. && r1 == 0.) {
            truncate_stops(zero_stop, colors, stops, truncate_start);
        } else if radius_diff > 0. {
            c1 = [c0[0] + to_end[0], c0[1] + to_end[1]];
            r1 = radius_diff;
            let (s, c) = (stops[stops.len() - 1], colors[colors.len() - 1]);
            *stops = vec![s];
            *colors = vec![c];
        } else {
            c0 = [c0[0] - to_end[0], c0[1] - to_end[1]];
            r0 = -radius_diff;
            stops.truncate(1);
            colors.truncate(1);
        }
    } else {
        let factor = r0 / (r0 - r1);
        let in_range = (0. ..=1.).contains(&factor);
        let direction = if in_range && radius_diff < 0. {
            -1.
        } else {
            1.
        };
        let f = factor * direction;
        let mut multiple = if f > 0. {
            libm::ceilf(f) as i32
        } else {
            libm::floorf(f) as i32 - 1
        };
        if matches!(extend, Extend::Reflect) && multiple % 2 != 0 {
            multiple += if multiple < 0 { -1 } else { 1 };
        }
        let m = multiple as f32;
        r0 += m * radius_diff;
        r1 += m * radius_diff;
        c0 = [c0[0] + to_end[0] * m, c0[1] + to_end[1] * m];
        c1 = [c1[0] + to_end[0] * m, c1[1] + to_end[1] * m];
    }
    Some(Geometry::Radial { c0, r0, c1, r1 })
}

/// `truncateToStopInterpolating`：在 `zero_stop` 处截断色标线并插值出端点色，再把色标重新归一。
fn truncate_stops(
    zero_stop: f32,
    colors: &mut Vec<[f32; 4]>,
    stops: &mut Vec<f32>,
    truncate_start: bool,
) {
    if stops.len() <= 1 || zero_stop < stops[0] || zero_stop > stops[stops.len() - 1] {
        return;
    }
    let lerp = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] {
        if t < 0. {
            return a;
        }
        if t > 1. {
            return b;
        }
        [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * t)
    };
    if truncate_start {
        let after = stops
            .iter()
            .position(|&s| s > zero_stop)
            .unwrap_or(stops.len() - 1);
        let before = after.saturating_sub(1);
        let span = stops[after] - stops[before];
        let t = if span > 0. {
            (zero_stop - stops[before]) / span
        } else {
            0.
        };
        let c = lerp(colors[before], colors[after], t);
        stops.drain(..after);
        colors.drain(..after);
        stops.insert(0, zero_stop);
        colors.insert(0, c);
    } else {
        let before = stops.iter().rposition(|&s| s < zero_stop).unwrap_or(0);
        let after = (before + 1).min(stops.len() - 1);
        let span = stops[after] - stops[before];
        let t = if span > 0. {
            (zero_stop - stops[before]) / span
        } else {
            0.
        };
        let c = lerp(colors[before], colors[after], t);
        stops.truncate(after);
        colors.truncate(after);
        stops.push(zero_stop);
        colors.push(c);
    }
    let (first, last) = (stops[0], stops[stops.len() - 1]);
    let range = last - first;
    if range > 0. {
        for s in stops.iter_mut() {
            *s = (*s - first) / range;
        }
    }
}

/// 预乘 f32 的 Porter-Duff / 可分离 / 不可分离混合（Skia `SkBlendMode` 的定义）。
fn blend(mode: CompositeMode, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    let (sa, da) = (s[3], d[3]);
    let pd = |fs: f32, fd: f32| -> [f32; 4] { [0, 1, 2, 3].map(|k| s[k] * fs + d[k] * fd) };
    // 可分离混合：B(cs, cd) 按预乘形式 s·(1−da) + d·(1−sa) + f(s, d)。
    let sep = |f: &dyn Fn(f32, f32, f32, f32) -> f32| -> [f32; 4] {
        let mut out = [0.; 4];
        for k in 0..3 {
            out[k] = s[k] * (1. - da) + d[k] * (1. - sa) + f(s[k], d[k], sa, da);
        }
        out[3] = sa + da - sa * da;
        out
    };
    match mode {
        CompositeMode::Clear => [0.; 4],
        CompositeMode::Src => s,
        CompositeMode::Dest => d,
        CompositeMode::SrcOver => pd(1., 1. - sa),
        CompositeMode::DestOver => pd(1. - da, 1.),
        CompositeMode::SrcIn => pd(da, 0.),
        CompositeMode::DestIn => pd(0., sa),
        CompositeMode::SrcOut => pd(1. - da, 0.),
        CompositeMode::DestOut => pd(0., 1. - sa),
        CompositeMode::SrcAtop => pd(da, 1. - sa),
        CompositeMode::DestAtop => pd(1. - da, sa),
        CompositeMode::Xor => pd(1. - da, 1. - sa),
        CompositeMode::Plus => [0, 1, 2, 3].map(|k| (s[k] + d[k]).min(1.)),
        CompositeMode::Screen => [0, 1, 2, 3].map(|k| s[k] + d[k] - s[k] * d[k]),
        CompositeMode::Multiply => {
            let mut out = [0.; 4];
            for k in 0..4 {
                out[k] = s[k] * (1. - da) + d[k] * (1. - sa) + s[k] * d[k];
            }
            out
        }
        CompositeMode::Darken => sep(&|s, d, sa, da| (s * da).min(d * sa)),
        CompositeMode::Lighten => sep(&|s, d, sa, da| (s * da).max(d * sa)),
        CompositeMode::Difference => {
            let mut out = [0.; 4];
            for k in 0..3 {
                out[k] = s[k] + d[k] - 2. * (s[k] * da).min(d[k] * sa);
            }
            out[3] = sa + da - sa * da;
            out
        }
        CompositeMode::Exclusion => {
            let mut out = [0.; 4];
            for k in 0..3 {
                out[k] = s[k] + d[k] - 2. * s[k] * d[k];
            }
            out[3] = sa + da - sa * da;
            out
        }
        CompositeMode::Overlay => sep(&|s, d, sa, da| hard_light(d, s, da, sa)),
        CompositeMode::HardLight => sep(&hard_light),
        CompositeMode::ColorDodge => sep(&|s, d, sa, da| {
            if d == 0. {
                0.
            } else if s == sa {
                sa * da
            } else {
                sa * da.min(d * sa / (sa - s))
            }
        }),
        CompositeMode::ColorBurn => sep(&|s, d, sa, da| {
            if d == da {
                sa * da
            } else if s == 0. {
                0.
            } else {
                sa * (da - da.min((da - d) * sa / s)).max(0.)
            }
        }),
        CompositeMode::SoftLight => sep(&|s, d, sa, da| {
            // SkRasterPipeline softlight。
            let m = if da > 0. { d / da } else { 0. };
            let s2 = 2. * s;
            let m4 = 4. * m;
            let dark_src = d * (sa + (s2 - sa) * (1. - m));
            let dark_dst = (m4 * m4 + m4) * (m - 1.) + 7. * m;
            let lite_dst = m.sqrt() - m;
            let lite_src = d * sa + da * (s2 - sa) * if 4. * d <= da { dark_dst } else { lite_dst };
            if s2 <= sa {
                dark_src
            } else {
                lite_src
            }
        }),
        CompositeMode::HslHue
        | CompositeMode::HslSaturation
        | CompositeMode::HslColor
        | CompositeMode::HslLuminosity => non_separable(mode, s, d),
        _ => d,
    }
}

fn hard_light(s: f32, d: f32, sa: f32, da: f32) -> f32 {
    if 2. * s <= sa {
        2. * s * d
    } else {
        sa * da - 2. * (da - d) * (sa - s)
    }
}

/// 不可分离混合（hue / saturation / color / luminosity），Skia `SkBlendMode` 的 HSL 公式。
fn non_separable(mode: CompositeMode, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    let (sa, da) = (s[3], d[3]);
    let lum = |c: [f32; 3]| 0.30 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let sat = |c: [f32; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    let set_sat = |c: [f32; 3], s: f32| -> [f32; 3] {
        let mn = c[0].min(c[1]).min(c[2]);
        let mx = c[0].max(c[1]).max(c[2]);
        if mx > mn {
            c.map(|v| (v - mn) * s / (mx - mn))
        } else {
            [0.; 3]
        }
    };
    let set_lum = |c: [f32; 3], l: f32, a: f32| -> [f32; 3] {
        let diff = l - lum(c);
        let c = c.map(|v| v + diff);
        let l = lum(c);
        let mn = c[0].min(c[1]).min(c[2]);
        let mx = c[0].max(c[1]).max(c[2]);
        c.map(|v| {
            let mut v = v;
            if mn < 0. && l != mn {
                v = l + (v - l) * l / (l - mn);
            }
            if mx > a && mx != l {
                v = l + (v - l) * (a - l) / (mx - l);
            }
            v.max(0.)
        })
    };
    let sc = [s[0] * da, s[1] * da, s[2] * da];
    let dc = [d[0] * sa, d[1] * sa, d[2] * sa];
    let a = sa * da;
    let r = match mode {
        CompositeMode::HslHue => set_lum(set_sat(sc, sat(dc)), lum(dc), a),
        CompositeMode::HslSaturation => set_lum(set_sat(dc, sat(sc)), lum(dc), a),
        CompositeMode::HslColor => set_lum(sc, lum(dc), a),
        _ => set_lum(dc, lum(sc), a),
    };
    let mut out = [0.; 4];
    for k in 0..3 {
        out[k] = s[k] * (1. - da) + d[k] * (1. - sa) + r[k];
    }
    out[3] = sa + da - sa * da;
    out
}

/// 把预乘字形图按 SrcOver 贴进画布（`S32A_Opaque_BlitRow32` / `S32A_Blend_BlitRow32`）。
pub(crate) fn blit_argb(
    surface: &mut Pixmap,
    image: &[u8],
    width: usize,
    at: [i64; 2],
    paint_alpha: u8,
) {
    let sw = i64::from(surface.width());
    let sh = i64::from(surface.height());
    let height = image.len() / 4 / width.max(1);
    let data = surface.data_mut();
    let scale = u32::from(paint_alpha) + 1;
    for row in 0..height {
        let dy = at[1] + row as i64;
        if dy < 0 || dy >= sh {
            continue;
        }
        for col in 0..width {
            let dx = at[0] + col as i64;
            if dx < 0 || dx >= sw {
                continue;
            }
            let si = (row * width + col) * 4;
            let src = [0, 1, 2, 3].map(|k| u32::from(image[si + k]));
            if src[3] == 0 && src[..3] == [0, 0, 0] {
                continue;
            }
            let di = ((dy * sw + dx) * 4) as usize;
            let px = &mut data[di..di + 4];
            if paint_alpha == 255 {
                let dst_scale = 256 - src[3];
                for (d, &s) in px.iter_mut().zip(&src) {
                    *d = (s + ((u32::from(*d) * dst_scale) >> 8)).min(255) as u8;
                }
            } else {
                // S32A_Blend：src·scale 与 dst·(256 − srcA·scale/256) 相加。
                let dst_scale = 256 - ((src[3] * scale) >> 8);
                for (d, &s) in px.iter_mut().zip(&src) {
                    *d = (((s * scale) >> 8) + ((u32::from(*d) * dst_scale) >> 8)).min(255) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_bounds_saturate_like_skia_and_reject_huge_canvases() {
        let r = |l, t, rr, b| tiny_skia::Rect::from_ltrb(l, t, rr, b).unwrap();
        assert_eq!(
            image_bounds(r(-0.5, -10.2, 20.1, 3.)),
            Some((-1, -11, 22, 14))
        );
        // 极大的边界：旧实现 `as i32` 饱和后 `right - left` 溢出；现在按 i64 求差，宽高饱和到
        // uint16 后超出像素上限，按空字形处理。
        assert_eq!(image_bounds(r(-3e9, -3e9, 3e9, 3e9)), None);
        // 宽度饱和到 uint16 上限 65535，单行面积仍在像素上限内。
        assert_eq!(
            image_bounds(r(-1e38, 0., 1e38, 1.)),
            Some((-32768, 0, 65535, 1))
        );
        // 一维很大、面积仍在上限内：左缘饱和到 int16。
        assert_eq!(
            image_bounds(r(-1e6, 0., -1e6 + 100., 1.)),
            Some((-32768, 0, 100, 1))
        );
        // 不足一像素的退化矩形仍是一像素（roundOut）；零面积为空。
        assert_eq!(image_bounds(r(0.2, 0.2, 0.3, 0.3)), Some((0, 0, 1, 1)));
    }

    #[test]
    fn work_budget_stops_after_the_pixel_limit() {
        let area = 1024 * 1024;
        let mut work = 0;
        let allowed = MAX_WORK_PIXELS / area;
        for _ in 0..allowed {
            assert!(charge_work(&mut work, area));
        }
        assert!(!charge_work(&mut work, area));
        // 累计饱和，不回绕。
        assert!(!charge_work(&mut work, u64::MAX));
        assert!(!charge_work(&mut work, 1));
    }

    #[test]
    fn conical_gradient_picks_larger_root() {
        // 同心圆：r0 = 0，r1 = 10，点在半径 5 处，t = 0.5。
        let t = two_point_conical([5., 0.], [0., 0.], 0., [0., 0.], 10.).unwrap();
        assert!((t - 0.5).abs() < 1e-6);
    }

    #[test]
    fn stops_interpolate_unpremultiplied() {
        let c = sample(&[0., 1.], &[[1., 0., 0., 1.], [0., 0., 1., 0.]], 0.5);
        assert_eq!(c, [0.5, 0., 0.5, 0.5]);
    }

    #[test]
    fn srcover_blit_matches_skia_alpha_mul() {
        let mut pm = Pixmap::new(1, 1).unwrap();
        pm.data_mut().copy_from_slice(&[255, 255, 255, 255]);
        blit_argb(&mut pm, &[64, 0, 0, 128], 1, [0, 0], 255);
        // 64 + 255·128/256 = 64 + 127。
        assert_eq!(pm.data(), &[191, 127, 127, 255]);
    }
}
