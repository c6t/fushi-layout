//! 宿主和命令行共用的 CPU 绘制端。使用布局时持有的字体实例，不查询系统字体或再次整形。
use crate::bleed::Bleed;
use crate::{
    fonts::FontRegistry,
    fragments::Rect as Bounds,
    frame::{
        drop_shadow,
        effect::{self, Edge},
        Affine, BlendMode, BoxBleed, Clip, Command, DropShadow, FillRule, FilterOp, Frame, Linear,
        PathVerb, ACCEPTED_SCHEMAS,
    },
    images::{sampling, Image},
    style::paint_color::Source,
    transform3d::projective_mul,
};
use crate::{
    glyph_mask, layers,
    transform_raster::{self, Mode, Space},
};
use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use tiny_skia::{Color, FilterQuality, Paint, Pattern, Pixmap, Rect, SpreadMode, Transform};

/// 字形轮廓直接构造成 AAA 光栅器的路径（`SkPathBuilder` 语义）。
#[derive(Default)]
struct Outline(fl_aaa::Path);
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y)
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}

/// `glyph_stroke` 的字形轮廓：描边走 tiny-skia 的描边器，路径用它自己的构造器。
#[derive(Default)]
struct StrokeOutline(tiny_skia::PathBuilder);
impl OutlineBuilder for StrokeOutline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y)
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}

/// 线性部分两列长度的较大者。只用平方根，保持逐字节一致。
fn column_scale(xf: Transform) -> f64 {
    let (a, b, c, d) = (
        f64::from(xf.sx),
        f64::from(xf.ky),
        f64::from(xf.kx),
        f64::from(xf.sy),
    );
    (a * a + b * b).sqrt().max((c * c + d * d).sqrt())
}

/// 变换分组里的图片：Blink `GraphicsContext::DrawImage` 在带矩阵的画布上 `drawImageRect`，
/// 填充抗锯齿开启。采样由局部（变换前）尺寸决定（`ComputeInterpolationQuality`）：
/// 原尺寸绘制得到 `kInterpolationNone`，随后被提升为 `kInterpolationLow`，即双线性。
/// 缩放的图片先按设备上的缩放栅格化到局部尺寸，再双线性映射，与无变换时的缩放路径一致。
fn transformed_image(
    surface: &mut Pixmap,
    dpr: f64,
    r: &Bounds,
    image: &Image,
    xf: Transform,
) -> Result<(), String> {
    let (w, h) = (r.width * dpr, r.height * dpr);
    if w.is_nan() || h.is_nan() || w <= 0. || h <= 0. {
        return Ok(());
    }
    let scale = column_scale(xf).max(f64::EPSILON);
    // CSS 尺寸恰为 PNG 固有尺寸时直接采样原图（Blink 判定用 float epsilon）。
    let integral = |v: f64| (v - v.round()).abs() < f64::from(f32::EPSILON);
    let natural = (integral(r.width) && integral(r.height))
        .then(|| image.native_png(r.width.round() as u32, r.height.round() as u32))
        .flatten();
    let owned;
    let bitmap = match natural {
        Some(bitmap) => bitmap,
        None => {
            let [iw, ih] = raster_size(w, h, scale);
            owned = match image.native_png(iw, ih) {
                Some(bitmap) => bitmap.clone(),
                None => image.rasterize(iw, ih)?,
            };
            &owned
        }
    };
    let (x, y) = ((r.x * dpr) as f32, (r.y * dpr) as f32);
    let pattern = Transform::from_row(
        (w / f64::from(bitmap.width())) as f32,
        0.,
        0.,
        (h / f64::from(bitmap.height())) as f32,
        x,
        y,
    );
    let brush = Paint {
        shader: Pattern::new(
            bitmap.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.,
            pattern,
        ),
        anti_alias: true,
        ..Default::default()
    };
    if let Some(dest) = Rect::from_xywh(x, y, w as f32, h as f32) {
        surface.fill_rect(dest, &brush, xf, None);
    }
    Ok(())
}

/// 变换下栅格化图片的位图尺寸：设备尺寸乘矩阵列缩放，面积超出图片像素预算
/// （[`crate::images::MAX_PIXELS`]）时按面积等比降低栅格比例（与 `transform_raster::composite_group`
/// 限制分组画布的做法相同），只损失清晰度，不让整帧失败。
fn raster_size(w: f64, h: f64, scale: f64) -> [u32; 2] {
    let budget = crate::images::MAX_PIXELS as f64;
    let area = w * h * scale * scale;
    let k = if area > budget {
        scale * (budget / area).sqrt()
    } else {
        scale
    };
    let size = |v: f64, round: fn(f64) -> f64| (round(v * k) as u32).max(1);
    let rounded = [size(w, f64::round), size(h, f64::round)];
    // 两边都向上取整可能略超预算，退回向下取整（乘积不超过 w·h·k² ≤ 预算）。
    if u64::from(rounded[0]) * u64::from(rounded[1]) > crate::images::MAX_PIXELS {
        [size(w, f64::floor), size(h, f64::floor)]
    } else {
        rounded
    }
}

fn bounds(r: &Bounds) -> [f64; 4] {
    [r.x, r.y, r.width, r.height]
}

/// 同尺寸 PNG 无需插值；按预乘 RGBA8 做 source-over（[`layers::src_over_s32a`]），保留低透明度阴影的整数覆盖率。
fn image_at(surface: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    let sx = x.saturating_neg().max(0) as usize;
    let sy = y.saturating_neg().max(0) as usize;
    let dx = x.max(0) as usize;
    let dy = y.max(0) as usize;
    let sw = src.width() as usize;
    let dw = surface.width() as usize;
    let width = sw.saturating_sub(sx).min(dw.saturating_sub(dx));
    let height = (src.height() as usize)
        .saturating_sub(sy)
        .min((surface.height() as usize).saturating_sub(dy));
    if width == 0 || height == 0 {
        return;
    }
    let data = surface.data_mut();
    for row in 0..height {
        let i = ((sy + row) * sw + sx) * 4;
        let j = ((dy + row) * dw + dx) * 4;
        let source = &src.data()[i..i + 4 * width];
        let target = &mut data[j..j + 4 * width];
        for (s, d) in source.chunks_exact(4).zip(target.chunks_exact_mut(4)) {
            // 预乘输入下 alpha 为 0 的源全零，跳过与混合结果相同。
            if s[3] != 0 {
                layers::src_over_s32a(d, [s[0], s[1], s[2], s[3]]);
            }
        }
    }
}

/// 局部坐标（`space` 映射到画布 CSS px）里的一段命令在透明画布上栅格化，再按屏幕矩阵
/// 采样合成（[`transform_raster::composite_group`]）。用于合成层、射影分组，以及旋转、斜切下
/// 只实现了轴对齐设备空间的图元。
fn composite_in_space(
    surface: &mut Pixmap,
    target: &transform_raster::Target<'_>,
    space: &Space,
    commands: &[Command],
) -> Result<(), String> {
    let dpr = target.dpr;
    let device = projective_mul(&[dpr, 0., 0., 0., dpr, 0., 0., 0., 1.], &space.0);
    transform_raster::composite_group(
        surface,
        commands,
        &device,
        dpr,
        &mut |local, viewport, scale| {
            render(
                local,
                &transform_raster::Target {
                    grid: None,
                    cache: target.cache,
                    images: target.images,
                    faces: target.faces,
                    keys: target.keys,
                    viewport,
                    dpr: scale,
                    origin: [0, 0],
                    size: None,
                },
                None,
            )
        },
    )
}

/// 栈上的一层：设备空间图层（`push` 系列），或矢量绘制的 `push_transform` 进入前的空间。
enum Entry<'a> {
    Layer(Pixmap, Layer<'a>),
    Transform(Space),
}

/// 图层出栈时的合成方式。
enum Layer<'a> {
    /// 整体透明度、可选的圆角矩形裁剪与裁剪是否经过 frame 端的变换映射（`push.transformed`）。
    Group(f64, Option<&'a Clip>, bool),
    /// 路径蒙版裁剪（fl-display/2 `push_path`），第三项为是否抗锯齿。
    Path(FillRule, &'a [PathVerb], bool),
    /// 圆角矩形之外的裁剪（fl-display/2 `push_outside`）。
    Outside(&'a Clip),
    /// 文字投影（fl-display/2 `push_shadow`），偏移与模糊已按进入时的绘制空间映射。
    Shadow(Vec<DropShadow>),
    /// 滤镜、透明度与混合模式（fl-display/2 `push_effect`），滤镜已按进入时的绘制空间映射。
    Effect(f64, BlendMode, Vec<FilterOp>),
}

/// tiny-skia 是 Skia 光栅流水线的移植，混合公式与 SkBlendMode 一一对应。
fn blend_mode(mode: BlendMode) -> tiny_skia::BlendMode {
    use tiny_skia::BlendMode as B;
    match mode {
        BlendMode::Normal => B::SourceOver,
        BlendMode::Multiply => B::Multiply,
        BlendMode::Screen => B::Screen,
        BlendMode::Overlay => B::Overlay,
        BlendMode::Darken => B::Darken,
        BlendMode::Lighten => B::Lighten,
        BlendMode::ColorDodge => B::ColorDodge,
        BlendMode::ColorBurn => B::ColorBurn,
        BlendMode::HardLight => B::HardLight,
        BlendMode::SoftLight => B::SoftLight,
        BlendMode::Difference => B::Difference,
        BlendMode::Exclusion => B::Exclusion,
        BlendMode::Hue => B::Hue,
        BlendMode::Saturation => B::Saturation,
        BlendMode::Color => B::Color,
        BlendMode::Luminosity => B::Luminosity,
        // Compositing 2 的 plus-lighter 即 Skia kPlus（逐分量相加并钳制）。
        BlendMode::PlusLighter => B::Plus,
    }
}

/// 局部坐标里的裁剪（可带自身仿射）在当前绘制空间下的合成参数：
/// `(圆角矩形, 裁剪仿射, 设备矩阵)`，交给 [`layers::composite`]。
/// 轴对齐空间直接改写矩形或把空间并进仿射，保持无变换时的精确路径。
type ClipGeometry = (([f64; 4], [[f64; 2]; 4]), Option<Affine>, Transform);

fn clip_in_space(c: &Clip, mode: Mode) -> ClipGeometry {
    match mode {
        Mode::Identity => (
            (bounds(&c.rect), c.radii),
            c.transform,
            Transform::identity(),
        ),
        Mode::AxisAligned([sx, sy, tx, ty]) => match c.transform {
            None => {
                let [x, y, w, h] = bounds(&c.rect);
                (
                    (
                        [x * sx + tx, y * sy + ty, w * sx, h * sy],
                        c.radii.map(|[u, v]| [u * sx, v * sy]),
                    ),
                    None,
                    Transform::identity(),
                )
            }
            Some([a, b, cc, d, e, f]) => (
                (bounds(&c.rect), c.radii),
                Some([sx * a, sy * b, sx * cc, sy * d, sx * e + tx, sy * f + ty]),
                Transform::identity(),
            ),
        },
        Mode::General(xf) => ((bounds(&c.rect), c.radii), c.transform, xf),
    }
}

/// `push_effect` 入栈：新图层底部先画经背景滤镜处理、按边框盒圆角裁剪的父层像素。
/// 裁剪在局部坐标里，按当前绘制空间映射；滤镜作用范围取映射后的设备外包矩形。
fn backdrop_layer(
    parent: &Pixmap,
    mut layer: Pixmap,
    target: &transform_raster::Target<'_>,
    space: &Space,
    backdrop: &[FilterOp],
    clip: Option<&Clip>,
) -> Pixmap {
    let Some(clip) = clip.filter(|_| !backdrop.is_empty()) else {
        return layer;
    };
    let dpr = target.dpr;
    let (w, h) = (parent.width() as usize, parent.height() as usize);
    let region = effect::device_region(&space.map_bounds(&clip.rect, clip.transform), dpr, w, h);
    let mut pixels = parent.data().to_vec();
    effect::apply(
        &mut pixels,
        w,
        h,
        dpr,
        &space.map_filters(backdrop),
        target.images,
        region,
        Edge::Mirror,
    );
    let Some(size) = tiny_skia::IntSize::from_wh(w as u32, h as u32) else {
        return layer;
    };
    if let Some(filtered) = Pixmap::from_vec(pixels, size) {
        let (rect, affine, xf) = clip_in_space(clip, space.mode(dpr));
        layers::composite(
            &mut layer,
            &filtered,
            dpr,
            1.,
            Some(rect),
            affine,
            xf,
            false,
        );
    }
    layer
}

/// `push_effect` 出栈：整层运行滤镜链，乘透明度后按混合模式合成到父层。
fn composite_effect(
    parent: &mut Pixmap,
    child: Pixmap,
    target: &transform_raster::Target<'_>,
    opacity: f64,
    blend: BlendMode,
    filter: &[FilterOp],
) {
    let (w, h) = (child.width() as usize, child.height() as usize);
    let Some(size) = tiny_skia::IntSize::from_wh(child.width(), child.height()) else {
        return;
    };
    let child = if filter.is_empty() {
        child
    } else {
        let mut pixels = child.take();
        effect::apply(
            &mut pixels,
            w,
            h,
            target.dpr,
            filter,
            target.images,
            [0, 0, w, h],
            Edge::Decal,
        );
        match Pixmap::from_vec(pixels, size) {
            Some(p) => p,
            None => return,
        }
    };
    if blend == BlendMode::Normal {
        layers::composite(
            parent,
            &child,
            target.dpr,
            opacity,
            None,
            None,
            Transform::identity(),
            false,
        );
    } else if opacity.is_finite() && opacity > 0. {
        let paint = tiny_skia::PixmapPaint {
            opacity: opacity.clamp(0., 1.) as f32,
            blend_mode: blend_mode(blend),
            quality: tiny_skia::FilterQuality::Nearest,
        };
        parent.draw_pixmap(0, 0, child.as_ref(), &paint, Transform::identity(), None);
    }
}

/// 投影合成交给两个绘制端共用的整数实现，结果按预乘 source-over 覆盖到父层。
fn composite_shadow(parent: &mut Pixmap, child: &Pixmap, dpr: f64, shadows: &[DropShadow]) {
    let (w, h) = (child.width() as usize, child.height() as usize);
    let Some(out) = drop_shadow::compose(child.data(), w, h, dpr, shadows) else {
        return;
    };
    let Some(size) = tiny_skia::IntSize::from_wh(out.width as u32, out.height as u32) else {
        return;
    };
    if let Some(image) = Pixmap::from_vec(out.pixels, size) {
        image_at(parent, &image, out.x as i32, out.y as i32);
    }
}

/// fl-display/2 `push.fold`（frame 端按 cc `PlaybackFoldingIterator::FindNextOp` 标注）：
/// 无裁剪的 `push` 后恰好一条单绘制 op 的 `box` 再 `pop`，不建图层，把图层 alpha 折进这次绘制
/// （`ScopedRasterFlags`）。结构不符时（手写的帧）按普通图层处理。返回 (图层透明度, 盒命令)。
fn folded_box(commands: &[Command], i: usize) -> Option<(f64, &Command)> {
    let Command::Push {
        opacity,
        clip: None,
        fold: true,
        ..
    } = commands.get(i)?
    else {
        return None;
    };
    let item = commands.get(i + 1)?;
    if !matches!(item, Command::Box { .. }) || !matches!(commands.get(i + 2)?, Command::Pop) {
        return None;
    }
    Some((*opacity, item))
}

/// `bleed.clip_layer` 包住的 `commands` 条命令：同一外框的边框，同色边框是一条 `box`；分色边框是
/// 若干组 `push`（条带裁剪、透明度 1）/ `box` / `pop`。命令里有背景图、内阴影等其他内容时返回
/// `None`（绘制端的图层只承载边框，见 docs/display.md）。
fn clip_layer_borders(
    commands: &[Command],
    rect: &Bounds,
    radii: &[[f64; 2]; 4],
) -> Option<Vec<layers::BorderDraw>> {
    let same = |r: &Bounds, rr: &[[f64; 2]; 4]| r == rect && rr == radii;
    let mut draws = Vec::new();
    let mut j = 0;
    while j < commands.len() {
        match (commands.get(j), commands.get(j + 1), commands.get(j + 2)) {
            (
                Some(Command::Box {
                    rect: r,
                    radii: rr,
                    widths: Some(w),
                    color,
                    ..
                }),
                ..,
            ) if same(r, rr) => {
                draws.push((None, *w, *color));
                j += 1;
            }
            (
                Some(Command::Push {
                    opacity,
                    clip: Some(band),
                    ..
                }),
                Some(Command::Box {
                    rect: r,
                    radii: rr,
                    widths: Some(w),
                    color,
                    ..
                }),
                Some(Command::Pop),
            ) if *opacity == 1. && same(r, rr) && band.transform.is_none() => {
                draws.push((Some((bounds(&band.rect), band.radii)), *w, *color));
                j += 3;
            }
            _ => return None,
        }
    }
    (!draws.is_empty()).then_some(draws)
}

/// 用 `fl_aaa` 描边字形轮廓（与内置 tiny-skia 补丁 P4 对纯色 SrcOver 抗锯齿描边的走法一致），
/// 并在整数设备像素原点 `origin` 上裁剪与落盘。
fn stroke_glyph_path(
    surface: &mut Pixmap,
    origin: [i32; 2],
    path: &tiny_skia::Path,
    color: [u8; 4],
    width: f32,
    transform: Transform,
) {
    if !width.is_finite() || width < 0. {
        return;
    }
    let mut style = fl_aaa::stroke::StrokeStyle::new(width);
    style.miter = 4.;
    style.cap = fl_aaa::stroke::Cap::Butt;
    style.join = fl_aaa::stroke::Join::Miter;
    let paint = fl_aaa::draw::Paint::solid(color, Some(style));
    let clip = fl_aaa::draw::RasterClip::device_at(
        origin[0],
        origin[1],
        surface.width(),
        surface.height(),
    );
    let _ = fl_aaa::draw::draw_path(
        surface.data_mut(),
        &clip,
        &fl_aaa::Path::from_tiny(path),
        fl_aaa::FillType::WINDING,
        &paint,
        transform,
    );
}

/// 将单条图元的局部几何映射到整帧设备像素并求保守整数外包矩形，再裁到目标画布范围 `clip`。
/// 返回 `Ok(None)` 表示图元为空或完全在目标画布之外；遇到非有限坐标时退回 `clip` 保证语义不变。
fn primitive_device_bounds(
    raw: &Command,
    target: &transform_raster::Target<'_>,
    space: &Space,
    clip: [i32; 4],
) -> Result<Option<[i32; 4]>, String> {
    let dpr = target.dpr;
    if !dpr.is_finite() || dpr <= 0. || !space.0.iter().all(|v| v.is_finite()) {
        return Ok(Some(clip));
    }
    let mut acc: Option<[f64; 4]> = None;
    let mut push_point = |x: f64, y: f64| -> bool {
        let [dx, dy] = space.device_point(dpr, x, y);
        if !dx.is_finite() || !dy.is_finite() {
            return false;
        }
        acc = Some(match acc {
            None => [dx, dy, dx, dy],
            Some([x0, y0, x1, y1]) => [x0.min(dx), y0.min(dy), x1.max(dx), y1.max(dy)],
        });
        true
    };
    let dev_pad = match raw {
        Command::Box { rect: r, .. } => {
            if ![r.x, r.y, r.width, r.height].iter().all(|v| v.is_finite()) {
                return Ok(Some(clip));
            }
            // 预留 CSS px 像素吸附（±1 CSS px）与一般变换前后的余量。
            let pad = 2.;
            let (x0, x1) = (r.x.min(r.x + r.width) - pad, r.x.max(r.x + r.width) + pad);
            let (y0, y1) = (r.y.min(r.y + r.height) - pad, r.y.max(r.y + r.height) + pad);
            for (cx, cy) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
                if !push_point(cx, cy) {
                    return Ok(Some(clip));
                }
            }
            (2. * dpr).ceil() + 4.
        }
        Command::Stroke { rect: r, width, .. } => {
            if !width.is_finite() || *width <= 0. {
                return Ok(None);
            }
            if ![r.x, r.y, r.width, r.height].iter().all(|v| v.is_finite()) {
                return Ok(Some(clip));
            }
            // 斜接上限 4 → 半笔宽最多外扩 2×width，再留圆头端点与余量。
            let pad = *width * 2.5 + 2.;
            let (x0, x1) = (r.x.min(r.x + r.width) - pad, r.x.max(r.x + r.width) + pad);
            let (y0, y1) = (r.y.min(r.y + r.height) - pad, r.y.max(r.y + r.height) + pad);
            for (cx, cy) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
                if !push_point(cx, cy) {
                    return Ok(Some(clip));
                }
            }
            4.
        }
        Command::GlyphRun {
            font,
            font_size,
            font_weight,
            glyphs,
            linear,
            ..
        }
        | Command::GlyphStroke {
            font,
            font_size,
            font_weight,
            glyphs,
            linear,
            ..
        } => {
            let stroke_width = match raw {
                Command::GlyphStroke { width, .. } => {
                    if !width.is_finite()
                        || *width <= 0.
                        || !font_size.is_finite()
                        || *font_size <= 0.
                    {
                        return Ok(None);
                    }
                    Some(*width)
                }
                _ => None,
            };
            let loaded = target.faces.get(*font).ok_or("未注册的字体")?;
            let face = loaded.rustybuzz_face(*font_weight).ok_or("未注册的字体")?;
            let glyph_count = face.number_of_glyphs();
            for glyph in glyphs {
                if glyph.glyph_id >= glyph_count {
                    return Err("字形编号越界".into());
                }
            }
            if glyphs.is_empty() {
                return Ok(None);
            }
            let upem = f64::from(face.units_per_em());
            if !font_size.is_finite() || upem <= 0. || !linear.iter().all(|v| v.is_finite()) {
                return Ok(Some(clip));
            }
            let scale = *font_size / upem;
            let global = face.global_bounding_box();
            let embolden = stroke_width.is_none()
                && target.keys.get(*font).is_some_and(|key| key.synthetic_bold);
            let extra_local = match stroke_width {
                Some(w) => w.max(0.) * 2.5 + 1.,
                None if embolden => font_size.abs() * 0.5 + 1.,
                None => 0.,
            };
            let tables = face.tables();
            let color_or_bitmap = tables.colr.is_some()
                || tables.cbdt.is_some()
                || tables.sbix.is_some()
                || tables.ebdt.is_some();
            let is_tricky = skrifa::FontRef::from_index(&loaded.data, loaded.face_index)
                .ok()
                .is_some_and(|f| {
                    use skrifa::MetadataProvider;
                    f.outline_glyphs().require_interpreter()
                });
            let variable = face.is_variable();
            let upright_vertical_run =
                glyphs.iter().all(|g| g.x_advance == 0.) && glyphs.iter().any(|g| g.y_advance < 0.);
            let em_fallback = font_size.abs() * 2.;
            let [a, b, c, d] = *linear;
            for glyph in glyphs {
                if !glyph.x.is_finite() || !glyph.y.is_finite() {
                    return Ok(Some(clip));
                }
                let gid = GlyphId(glyph.glyph_id);
                let glyph_bb = face.glyph_bounding_box(gid);
                let bb = glyph_bb.unwrap_or(global);
                let mut lx0 = f64::from(bb.x_min) * scale;
                let mut ly0 = f64::from(bb.y_min) * scale;
                let mut lx1 = f64::from(bb.x_max) * scale;
                let mut ly1 = f64::from(bb.y_max) * scale;
                if glyph_bb.is_none() || color_or_bitmap || variable || is_tricky {
                    // 可变字体、特殊字节码字体与彩色/位图字形的实际墨迹可能超出默认轮廓 bbox，
                    // 并入整字体全局包围盒并按字号及实际前进量保守外扩，避免子画布裁边。
                    let gx0 = f64::from(global.x_min) * scale;
                    let gy0 = f64::from(global.y_min) * scale;
                    let gx1 = f64::from(global.x_max) * scale;
                    let gy1 = f64::from(global.y_max) * scale;
                    let adv_pad = glyph.x_advance.abs().max(glyph.y_advance.abs());
                    let fallback = em_fallback.max(adv_pad * 1.5);
                    lx0 = lx0.min(gx0).min(-fallback);
                    ly0 = ly0.min(gy0).min(-fallback);
                    lx1 = lx1.max(gx1).max(fallback);
                    ly1 = ly1.max(gy1).max(fallback);
                }
                if upright_vertical_run || glyph.y_advance < 0. {
                    // 竖排直立字形及同段组合标记的顶边修正（glyph_mask::ink_shift_from_top）。
                    ly0 -= em_fallback;
                    ly1 += em_fallback;
                }
                lx0 -= extra_local;
                ly0 -= extra_local;
                lx1 += extra_local;
                ly1 += extra_local;
                for (lx, ly) in [(lx0, ly0), (lx1, ly0), (lx1, ly1), (lx0, ly1)] {
                    let vx = glyph.x + a * lx - c * ly;
                    let vy = glyph.y + b * lx - d * ly;
                    if !push_point(vx, vy) {
                        return Ok(Some(clip));
                    }
                }
            }
            8.
        }
        _ => return Ok(None),
    };
    let Some([min_x, min_y, max_x, max_y]) = acc else {
        return Ok(None);
    };
    let [cl, ct, cr, cb] = clip;
    let clamp = |v: f64, lo: i32, hi: i32| v.clamp(f64::from(lo), f64::from(hi)) as i32;
    let l = clamp((min_x - dev_pad).floor(), cl, cr);
    let t = clamp((min_y - dev_pad).floor(), ct, cb);
    let r = clamp((max_x + dev_pad).ceil(), cl, cr);
    let b = clamp((max_y + dev_pad).ceil(), ct, cb);
    if l >= r || t >= b {
        return Ok(None);
    }
    Ok(Some([l, t, r, b]))
}

/// fl-display/2 `source`：Chrome 走 Skia 光栅流水线的颜色。tiny-skia 只接受 [0, 1] 的颜色，
/// 低精度混合又用近似的 `div255`，都与 Chrome 不同，所以先把同一图元用不透明白色画到透明
/// 子画布上取得覆盖率（alpha 即覆盖率，与颜色无关），再按 `paint_color::Source::blend`
/// 逐像素做 Chrome 的预乘、量化与混合。子画布只分配图元在设备像素中的保守外包矩形，以
/// 整数设备像素原点平移（#139），几何与正常绘制逐像素一致。
fn draw_raster_pipeline(
    surface: &mut Pixmap,
    target: &transform_raster::Target<'_>,
    space: &Space,
    raw: &Command,
    source: [f32; 4],
) -> Result<(), String> {
    let mut white = raw.clone();
    match &mut white {
        Command::Box { color, source, .. }
        | Command::GlyphRun { color, source, .. }
        | Command::Stroke { color, source, .. }
        | Command::GlyphStroke { color, source, .. } => {
            *color = [255; 4];
            *source = None;
        }
        _ => return Ok(()),
    }
    let [base_x, base_y] = target.origin;
    let clip = [
        base_x,
        base_y,
        base_x.saturating_add(i32::try_from(surface.width()).unwrap_or(i32::MAX)),
        base_y.saturating_add(i32::try_from(surface.height()).unwrap_or(i32::MAX)),
    ];
    let Some([l, t, r, b]) = primitive_device_bounds(&white, target, space, clip)? else {
        return Ok(());
    };
    let bw = (r - l) as u32;
    let bh = (b - t) as u32;
    let commands = if *space == Space::IDENTITY {
        vec![white]
    } else {
        vec![
            Command::PushTransform {
                matrix: space.0,
                layer: false,
            },
            white,
            Command::Pop,
        ]
    };
    let sub_target = transform_raster::Target {
        origin: [l, t],
        size: Some([bw, bh]),
        ..*target
    };
    let coverage = render(&commands, &sub_target, None)?;
    let source = Source::from_skia_input(source);
    let dx = (l - base_x) as usize;
    let dy = (t - base_y) as usize;
    let dst_w = surface.width() as usize;
    let cov_w = bw as usize;
    let cov_data = coverage.data();
    let dst_data = surface.data_mut();
    for row in 0..bh as usize {
        let dst_start = ((dy + row) * dst_w + dx) * 4;
        let dst_row = &mut dst_data[dst_start..dst_start + cov_w * 4];
        let cov_start = row * cov_w * 4;
        let cov_row = &cov_data[cov_start..cov_start + cov_w * 4];
        for (dst, cov) in dst_row.chunks_exact_mut(4).zip(cov_row.chunks_exact(4)) {
            if cov[3] != 0 {
                let out = source.blend([dst[0], dst[1], dst[2], dst[3]], cov[3]);
                dst.copy_from_slice(&out);
            }
        }
    }
    Ok(())
}

pub(crate) fn draw(frame: &Frame, fonts: &FontRegistry) -> Result<Pixmap, String> {
    draw_on(frame, fonts, Some(Color::WHITE), None, None)
}

pub(crate) fn draw_cached(
    frame: &Frame,
    fonts: &FontRegistry,
    cache: &crate::RasterCache,
) -> Result<Pixmap, String> {
    draw_on(frame, fonts, Some(Color::WHITE), Some(cache), None)
}

impl crate::ScrollPlan {
    /// 用同一套坐标和裁剪规则绘制滚动帧及其补片。仅静态、无图像且能整体平移的
    /// 命令流可创建该计划。独立帧、动画和原生分页仍按整帧的设备坐标绘制。
    /// position 是整帧的滚动位置，补片再加上片内起点，单位 CSS px。
    pub fn rasterize(
        &self,
        frame: &Frame,
        fonts: &FontRegistry,
        position: [f64; 2],
    ) -> Result<Pixmap, String> {
        let offset: [f64; 2] = std::array::from_fn(|i| position[i] - self.base_scroll[i]);
        if offset
            .iter()
            .any(|v| v.fract() != 0. || (*v * frame.dpr).fract() != 0.)
        {
            return Err("滚动位置与原视口的像素相位不一致".into());
        }
        // 相位只限制复用的两帧。网格必须锚定文档，同一滚动位置重新排版时也要
        // 选中相同的格子，与第一次加载的位置无关。CSS 像素的小数部分留在盒内。
        let grid = layers::ScrollGrid {
            offset: position.map(f64::floor),
            viewport: self.viewport,
        };
        draw_on(frame, fonts, Some(Color::WHITE), None, Some(grid))
    }
}

/// 帧入口的结构校验（两个绘制端共用）：`bleed.clip_layer` 的命令数是帧里的不可信输入，
/// 必须落在其后的命令表之内，绘制时的结束下标 `index + 1 + n` 才不会溢出或越界。
pub(crate) fn validate_commands(commands: &[Command]) -> Result<(), String> {
    for (index, command) in commands.iter().enumerate() {
        if let Command::Box {
            bleed: Some(BoxBleed::ClipLayer { commands: n }),
            ..
        } = command
        {
            if *n > commands.len() - index - 1 {
                return Err(format!("第 {index} 条命令的 clip_layer 越过命令表末尾"));
            }
        }
    }
    Ok(())
}

/// `background` 为 `None` 时从透明画布开始（取覆盖率用）。
fn draw_on(
    frame: &Frame,
    fonts: &FontRegistry,
    background: Option<Color>,
    cache: Option<&crate::RasterCache>,
    grid: Option<layers::ScrollGrid>,
) -> Result<Pixmap, String> {
    if !ACCEPTED_SCHEMAS.contains(&frame.schema.as_str()) {
        return Err("未知绘制协议".into());
    }
    validate_commands(&frame.commands)?;
    let faces = frame
        .fonts
        .iter()
        .map(|key| {
            fonts
                .get(&key.family)
                .filter(|font| key.verify(font))
                .ok_or_else(|| format!("字体摘要或索引不符 {}", key.family))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let target = transform_raster::Target {
        cache,
        grid,
        images: &frame.images,
        faces: &faces,
        keys: &frame.fonts,
        viewport: frame.viewport,
        dpr: frame.dpr,
        origin: [0, 0],
        size: None,
    };
    render(&frame.commands, &target, background)
}

/// 在一张画布上执行一段命令。顶层帧用白底；合成层分组在透明画布上按局部坐标绘制。
pub(crate) fn render(
    commands: &[Command],
    target: &transform_raster::Target<'_>,
    background: Option<Color>,
) -> Result<Pixmap, String> {
    let dpr = target.dpr;
    let origin = target.origin;
    let (w, h) = match target.size {
        Some([w, h]) => (w, h),
        None => (
            (target.viewport[0] * dpr).round() as u32,
            (target.viewport[1] * dpr).round() as u32,
        ),
    };
    let pixels = u64::from(w) * u64::from(h);
    if w == 0 || h == 0 || pixels > 64 * 1024 * 1024 {
        return Err(format!("不可分配的画布尺寸 {w}×{h}"));
    }
    let blank = || Pixmap::new(w, h).ok_or("创建画布失败");
    // 首条命令若是覆盖整幅画布的实色无圆角矩形，直接合并为一次画布初始化，省去全屏白底
    // 再整屏覆写的双倍 8.3 MB 写入。
    let full_opaque_first = (origin == [0, 0])
        .then(|| {
            if let Some(Command::Box {
                rect: r,
                radii,
                widths: None,
                color,
                bleed: None,
                transformed: false,
                source: None,
            }) = commands.first()
            {
                if color[3] == 255
                    && *radii == [[0.0; 2]; 4]
                    && r.x.is_finite()
                    && r.y.is_finite()
                    && r.width.is_finite()
                    && r.height.is_finite()
                    && r.x * dpr <= 0.0
                    && r.y * dpr <= 0.0
                    && (r.x + r.width) * dpr >= f64::from(w)
                    && (r.y + r.height) * dpr >= f64::from(h)
                {
                    return Some(*color);
                }
            }
            None
        })
        .flatten();
    let (mut surface, mut skip_to) = if let Some(rgba) = full_opaque_first {
        let pm = if rgba == [255, 255, 255, 255] {
            let size = tiny_skia::IntSize::from_wh(w, h).ok_or("创建画布失败")?;
            Pixmap::from_vec(vec![255u8; (pixels * 4) as usize], size).ok_or("创建画布失败")?
        } else {
            let mut pm = blank()?;
            pm.fill(Color::from_rgba8(rgba[0], rgba[1], rgba[2], 255));
            pm
        };
        (pm, 1)
    } else if background == Some(Color::WHITE) {
        let size = tiny_skia::IntSize::from_wh(w, h).ok_or("创建画布失败")?;
        let pm =
            Pixmap::from_vec(vec![255u8; (pixels * 4) as usize], size).ok_or("创建画布失败")?;
        (pm, 0)
    } else {
        let mut pm = blank()?;
        if let Some(color) = background {
            pm.fill(color);
        }
        (pm, 0)
    };
    let mut stack: Vec<Entry> = Vec::new();
    let mut space = Space::IDENTITY;
    // Skia 只在不透明、未进入透明图层的画布上出 LCD 文字；合成层的透明画布不算。
    let opaque_canvas = background.is_some_and(|c| c.is_opaque());
    let faces = target.faces;
    // 默认精确度量后端启用出版级 sRGB 线性光灰阶渲染；归档浏览器对照后端保持 Linux LCD 路径。
    let platform = match crate::glyph_metrics::backend() {
        crate::glyph_metrics::GlyphMetricsBackend::Exact => glyph_mask::Platform::Publication,
        crate::glyph_metrics::GlyphMetricsBackend::FreeType
        | crate::glyph_metrics::GlyphMetricsBackend::DirectWrite => glyph_mask::Platform::Linux,
    };
    let mut text = glyph_mask::Cache::new(platform);
    for (index, raw) in commands.iter().enumerate() {
        if index < skip_to {
            continue;
        }
        // 轴对齐的正缩放与平移直接改写命令坐标；旋转、斜切把矩阵交给光栅器。
        let mode = space.mode(dpr);
        let map = |cmd: &Command| match mode {
            Mode::AxisAligned(axis) => transform_raster::map_axis(cmd, axis),
            _ => cmd.clone(),
        };
        let xf = match mode {
            Mode::General(xf) => xf,
            _ => Transform::identity(),
        };
        if let Some((opacity, folded)) = folded_box(commands, index) {
            skip_to = index + 3;
            // PaintLayerPainter::PaintedOutputInvisible：透明度低于 0.0004 时整棵子树不画。
            if !opacity.is_finite() || (opacity as f32) < 0.0004_f32 {
                continue;
            }
            if let Command::Box {
                rect: r,
                radii,
                widths,
                color,
                transformed,
                ..
            } = map(folded)
            {
                let opts = layers::BoxPaint {
                    grid: target.grid,
                    fold_alpha: Some(opacity as f32),
                    bleed: Bleed::None,
                    xf,
                    transformed,
                    origin,
                };
                layers::round_rect_with(&mut surface, dpr, bounds(&r), radii, widths, color, opts);
            }
            continue;
        }
        let mapped;
        let item = match mode {
            Mode::AxisAligned(_) => {
                mapped = map(raw);
                &mapped
            }
            _ => raw,
        };
        match item {
            // 极小的 alpha 量化为 0 时，高精度源仍可能可见，所以不按 `color` 的 alpha 跳过。
            Command::Box {
                source: Some(source),
                ..
            }
            | Command::GlyphRun {
                source: Some(source),
                ..
            }
            | Command::Stroke {
                source: Some(source),
                ..
            }
            | Command::GlyphStroke {
                source: Some(source),
                ..
            } => draw_raster_pipeline(&mut surface, target, &space, raw, *source)?,
            Command::PushTransform { .. } => {
                // 矩阵取未改写的原始命令，它作用在当前空间的局部坐标上。
                let Command::PushTransform { matrix, layer } = raw else {
                    unreachable!("映射保持命令种类");
                };
                // 没有合成层的仿射分组：矩阵并入当前空间，组内命令按变换后的几何直接绘制。
                if transform_raster::draws_in_place(matrix, *layer) {
                    if let Some(next) = space.then(matrix) {
                        if !next.invertible() {
                            skip_to = transform_raster::group_end(commands, index)? + 1;
                            continue;
                        }
                        stack.push(Entry::Transform(space));
                        space = next;
                        continue;
                    }
                }
                // 合成层或射影矩阵：局部栅格化后按屏幕矩阵采样合成。
                // 当前空间乘分组矩阵得到局部 CSS px 到设备像素的映射。
                let end = transform_raster::group_end(commands, index)?;
                let inner = Space(projective_mul(&space.0, matrix));
                composite_in_space(&mut surface, target, &inner, &commands[index + 1..end])?;
                skip_to = end + 1;
            }
            // 图层种类记录原始命令：`pop` 时绘制空间已回到同一层，在那里统一映射。
            Command::Push { .. } => {
                let Command::Push {
                    opacity,
                    clip,
                    transformed,
                    ..
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Group(*opacity, clip.as_ref(), *transformed),
                ));
            }
            Command::PushShadow { .. } => {
                let Command::PushShadow { shadows } = raw else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Shadow(space.map_shadows(shadows)),
                ));
            }
            Command::PushEffect { .. } => {
                let Command::PushEffect {
                    opacity,
                    blend,
                    filter,
                    backdrop,
                    clip,
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 3) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                let layer =
                    backdrop_layer(&surface, blank()?, target, &space, backdrop, clip.as_ref());
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, layer),
                    Layer::Effect(*opacity, *blend, space.map_filters(filter)),
                ));
            }
            Command::PushPath { .. } => {
                let Command::PushPath {
                    fill_rule,
                    path,
                    antialias,
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Path(*fill_rule, path, *antialias),
                ));
            }
            Command::PushOutside { .. } => {
                let Command::PushOutside { clip } = raw else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Outside(clip),
                ));
            }
            // 线宽与虚线段长是标量，非等比缩放下不能改写坐标，所以描边总在原始命令上带矩阵绘制。
            Command::Stroke { .. } => {
                let Command::Stroke {
                    rect: r,
                    radii,
                    width,
                    color,
                    dash,
                    round_cap,
                    ..
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                layers::stroke_round_rect(
                    &mut surface,
                    origin,
                    dpr,
                    bounds(r),
                    *radii,
                    *width,
                    *color,
                    *dash,
                    *round_cap,
                    space.device(dpr),
                )
            }
            Command::Pop => match stack.pop().ok_or("图层栈下溢")? {
                Entry::Transform(previous) => space = previous,
                Entry::Layer(mut parent, layer) => {
                    let device = space.device(dpr);
                    match layer {
                        Layer::Group(opacity, clip, transformed) => {
                            // 裁剪在 `push` 时的局部坐标里；`pop` 时空间已回到同一层。
                            let (clip, affine, clip_xf) = match clip {
                                None => (None, None, Transform::identity()),
                                Some(c) => {
                                    let (rect, affine, xf) = clip_in_space(c, space.mode(dpr));
                                    (Some(rect), affine, xf)
                                }
                            };
                            layers::composite(
                                &mut parent,
                                &surface,
                                dpr,
                                opacity,
                                clip,
                                affine,
                                clip_xf,
                                transformed,
                            )
                        }
                        Layer::Path(rule, path, antialias) => layers::composite_path(
                            &mut parent,
                            &surface,
                            dpr,
                            rule,
                            path,
                            antialias,
                            device,
                        ),
                        Layer::Outside(clip) => layers::composite_outside(
                            &mut parent,
                            &surface,
                            dpr,
                            bounds(&clip.rect),
                            clip.radii,
                            clip.transform,
                            device,
                        ),
                        Layer::Shadow(shadows) => {
                            composite_shadow(&mut parent, &surface, dpr, &shadows)
                        }
                        Layer::Effect(opacity, blend, filter) => {
                            let child = std::mem::replace(&mut surface, blank()?);
                            composite_effect(&mut parent, child, target, opacity, blend, &filter);
                        }
                    }
                    surface = parent;
                }
            },
            Command::Box {
                rect: r,
                radii,
                widths,
                color,
                bleed,
                transformed,
                source: None,
            } => {
                // 简单轴对齐盒完全落在当前画布之外时直接跳过，避免无用路径构造与光栅裁剪。
                if xf.is_identity()
                    && !*transformed
                    && bleed.is_none()
                    && r.x.is_finite()
                    && r.y.is_finite()
                    && r.width.is_finite()
                    && r.height.is_finite()
                    && r.width >= 0.0
                    && r.height >= 0.0
                {
                    let ox = f64::from(origin[0]);
                    let oy = f64::from(origin[1]);
                    let sw = f64::from(surface.width());
                    let sh = f64::from(surface.height());
                    if (r.x + r.width) * dpr <= ox - 2.0
                        || r.x * dpr >= ox + sw + 2.0
                        || (r.y + r.height) * dpr <= oy - 2.0
                        || r.y * dpr >= oy + sh + 2.0
                    {
                        continue;
                    }
                }
                // Blink 的背景（BoxPainterBase）与边框（BoxBorderPainter）是两次独立绘制，
                // 各自经 Skia 扫描器与下层做 source-over，不合并成一次覆盖。
                // 渗色规避由 frame 端按 ComputeBleedAvoidance 写进 `bleed`（轴对齐映射已缩放内缩
                // 宽度），这里只读字段。
                let opts = layers::BoxPaint {
                    grid: target.grid,
                    xf,
                    transformed: *transformed,
                    origin,
                    ..layers::BoxPaint::default()
                };
                match bleed {
                    Some(BoxBleed::ShrinkBackground {
                        widths: border_widths,
                        fraction,
                    }) if widths.is_none() => {
                        layers::shrunk_background(
                            &mut surface,
                            dpr,
                            bounds(r),
                            *radii,
                            *border_widths,
                            *fraction,
                            *color,
                            opts,
                        );
                        continue;
                    }
                    Some(BoxBleed::ClipLayer { commands: n }) if widths.is_none() => {
                        // 边框在原始命令上解析（映射不改变「同一外框」的判定），几何再按轴映射。
                        let Command::Box {
                            rect: raw_rect,
                            radii: raw_radii,
                            ..
                        } = raw
                        else {
                            unreachable!("映射保持命令种类");
                        };
                        // 帧入口已校验 n 不越过整帧命令表；分组内的子切片再截到切片末尾。
                        let end = (index + 1 + n).min(commands.len());
                        if let Some(draws) =
                            clip_layer_borders(&commands[index + 1..end], raw_rect, raw_radii)
                        {
                            let draws: Vec<_> = draws
                                .into_iter()
                                .map(|(band, w, c)| match mode {
                                    Mode::AxisAligned([sx, sy, tx, ty]) => (
                                        band.map(|([x, y, bw, bh], rr)| {
                                            (
                                                [x * sx + tx, y * sy + ty, bw * sx, bh * sy],
                                                rr.map(|[u, v]| [u * sx, v * sy]),
                                            )
                                        }),
                                        [w[0] * sy, w[1] * sx, w[2] * sy, w[3] * sx],
                                        c,
                                    ),
                                    _ => (band, w, c),
                                })
                                .collect();
                            layers::box_decoration_clip_layer(
                                &mut surface,
                                dpr,
                                bounds(r),
                                *radii,
                                *color,
                                &draws,
                                opts,
                            );
                            skip_to = end;
                            continue;
                        }
                    }
                    _ => {}
                }
                layers::round_rect_with(
                    &mut surface,
                    dpr,
                    bounds(r),
                    *radii,
                    *widths,
                    *color,
                    opts,
                );
            }
            Command::Image { rect: r, resource } => {
                if !xf.is_identity() {
                    let src = target.images.get(*resource).ok_or("图片索引越界")?;
                    transformed_image(&mut surface, dpr, r, &Image::from_data_url(src)?, xf)?;
                    continue;
                }
                let (x, y) = ((r.x * dpr).round() as i32, (r.y * dpr).round() as i32);
                let (iw, ih) = (
                    ((r.x + r.width) * dpr - f64::from(x)).round() as u32,
                    ((r.y + r.height) * dpr - f64::from(y)).round() as u32,
                );
                if iw > 0 && ih > 0 {
                    let src = target.images.get(*resource).ok_or("图片索引越界")?;
                    use crate::raster_cache::Bitmap;
                    let owned;
                    let cached;
                    let bitmap = if let Some(cache) = target.cache {
                        cached = cache.image(src, iw, ih)?;
                        cached.as_ref()
                    } else {
                        owned = Image::from_data_url(src)?.into_bitmap(iw, ih)?;
                        &owned
                    };
                    let image = match bitmap {
                        Bitmap::Native(bitmap) => {
                            image_at(&mut surface, bitmap, x, y);
                            continue;
                        }
                        Bitmap::Rendered(bitmap) => bitmap,
                    };
                    surface.draw_pixmap(
                        x,
                        y,
                        image.as_ref(),
                        &Default::default(),
                        Transform::identity(),
                        None,
                    );
                }
            }
            Command::ImageRect {
                resource,
                rect: r,
                source,
                interpolation,
            } => {
                if !xf.is_identity() {
                    // 旋转、斜切下的整幅绘制按普通图片的变换路径；带源矩形的子图在局部坐标按
                    // 轴对齐路径栅格化后按屏幕矩阵合成（Skia 端由带矩阵的画布绘制同一命令）。
                    if source.is_none() {
                        let src = target.images.get(*resource).ok_or("图片索引越界")?;
                        transformed_image(&mut surface, dpr, r, &Image::from_data_url(src)?, xf)?;
                    } else {
                        composite_in_space(
                            &mut surface,
                            target,
                            &space,
                            std::slice::from_ref(raw),
                        )?;
                    }
                    continue;
                }
                let src = target.images.get(*resource).ok_or("图片索引越界")?;
                let image = Image::from_data_url(src)?;
                let prepared = sampling::prepare(&image, dpr, *r, *source, None, *interpolation)?;
                if let Some(p) = prepared {
                    sampling::draw(&mut surface, &p.bitmap, p.source, p.dst, p.filter, None);
                }
            }
            Command::ImagePattern {
                resource,
                area,
                tile,
                gap,
                source,
                interpolation,
            } => {
                // 旋转、斜切下的平铺：images2 的采样只实现轴对齐的设备空间，所以在局部坐标
                // 栅格化后按屏幕矩阵合成（Skia 端由带矩阵的画布绘制同一命令）。
                if !xf.is_identity() {
                    composite_in_space(&mut surface, target, &space, std::slice::from_ref(raw))?;
                    continue;
                }
                let src = target.images.get(*resource).ok_or("图片索引越界")?;
                let image = Image::from_data_url(src)?;
                let prepared = sampling::prepare(
                    &image,
                    dpr,
                    *area,
                    *source,
                    Some((*tile, *gap)),
                    *interpolation,
                )?;
                if let Some(p) = prepared {
                    sampling::draw(&mut surface, &p.bitmap, p.source, p.dst, p.filter, p.tiling);
                }
            }
            Command::GlyphRun {
                font,
                font_size,
                font_weight,
                color,
                glyphs,
                linear,
                source: None,
            } => {
                let loaded = *faces.get(*font).ok_or("未注册的字体")?;
                if color[3] == 0 {
                    continue;
                }
                let embolden = target.keys.get(*font).is_some_and(|key| key.synthetic_bold);
                let paths_storage: Vec<crate::display_list::PositionedGlyph>;
                if let Mode::General(xf) = mode {
                    let face = loaded.rustybuzz_face(*font_weight).ok_or("未注册的字体")?;
                    let upem = f64::from(face.units_per_em());
                    let scale = (*font_size * dpr / upem) as f32;
                    let bold_width = embolden.then(|| {
                        face.units_per_em() as f32
                            * crate::fonts::font_match::fake_bold_scale(
                                crate::fonts::cached_font_size(*font_size) as f32,
                            )
                    });
                    let embolden_glyph =
                        |surface: &mut Pixmap, gid: GlyphId, transform: Transform| {
                            if let Some(stroke_width) = bold_width {
                                let mut outline = StrokeOutline::default();
                                face.outline_glyph(gid, &mut outline);
                                if let Some(path) = outline.0.finish() {
                                    stroke_glyph_path(
                                        surface,
                                        origin,
                                        &path,
                                        *color,
                                        stroke_width,
                                        transform,
                                    );
                                }
                            }
                        };
                    let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                    // 带旋转、斜切的矩阵下，字形按 Skia 的规则栅格化：不做 hinting
                    // （`SkScalerContext_FreeType` 对非轴对齐矩阵关闭 hinting；轮廓本来就未 hinting），
                    // 设备原点两个轴都量化到四分之一像素相位；字形过大改画路径时不量化。
                    let full = xf.pre_concat(Transform::from_row(a, b, -c, -d, 0., 0.));
                    let em = |p: f32, q: f32| {
                        let (p, q) = (f64::from(p), f64::from(q));
                        (p * p + q * q).sqrt() * upem
                    };
                    let em_matrix_y_down = [
                        (f64::from(full.sx) * upem) as f32,
                        (f64::from(full.ky) * upem) as f32,
                        (-f64::from(full.kx) * upem) as f32,
                        (-f64::from(full.sy) * upem) as f32,
                    ];
                    let tricky_ppem = libm::hypotf(em_matrix_y_down[0], em_matrix_y_down[1])
                        .max(libm::hypotf(em_matrix_y_down[2], em_matrix_y_down[3]));
                    let as_path = em(full.sx, full.ky) > transform_raster::GLYPH_PATH_THRESHOLD
                        || em(full.kx, full.sy) > transform_raster::GLYPH_PATH_THRESHOLD;
                    for glyph in glyphs {
                        let gid = GlyphId(glyph.glyph_id);
                        if gid.0 >= face.number_of_glyphs() {
                            return Err("字形编号越界".into());
                        }
                        let [raw_x, raw_y] = space.device_point(dpr, glyph.x, glyph.y);
                        let [x, y] = if as_path {
                            [raw_x, raw_y]
                        } else {
                            [
                                transform_raster::glyph_phase(raw_x),
                                transform_raster::glyph_phase(raw_y),
                            ]
                        };
                        if glyph_mask::draw_color_or_bitmap_glyph_at(
                            &mut surface,
                            origin,
                            &mut text,
                            loaded,
                            *font,
                            *font_weight,
                            glyph.glyph_id,
                            *color,
                            em_matrix_y_down,
                            [x, y],
                        )? {
                            continue;
                        }
                        if let Some(hinted) = glyph_mask::tricky_hinted_outline(
                            &mut text,
                            loaded,
                            *font,
                            *font_weight,
                            glyph.glyph_id,
                            tricky_ppem,
                        ) {
                            if let Some(path) = hinted {
                                let rem = em_matrix_y_down.map(|v| v / tricky_ppem);
                                let ts = Transform::from_row(
                                    rem[0], rem[1], rem[2], rem[3], x as f32, y as f32,
                                );
                                let (sw, sh) = (surface.width(), surface.height());
                                fl_aaa::fill_path_rgba_at(
                                    surface.data_mut(),
                                    origin,
                                    sw,
                                    sh,
                                    &fl_aaa::Path::from_tiny(&path),
                                    fl_aaa::FillType::WINDING,
                                    ts,
                                    *color,
                                )
                                .map_err(|e| e.to_string())?;
                                if let Some(stroke_width) = bold_width {
                                    stroke_glyph_path(
                                        &mut surface,
                                        origin,
                                        &path,
                                        *color,
                                        stroke_width * (tricky_ppem / upem as f32),
                                        ts,
                                    );
                                }
                            }
                            continue;
                        }
                        let mut outline = Outline::default();
                        face.outline_glyph(gid, &mut outline);
                        let transform = Transform::from_row(
                            full.sx, full.ky, full.kx, full.sy, x as f32, y as f32,
                        );
                        let (sw, sh) = (surface.width(), surface.height());
                        fl_aaa::fill_path_rgba_at(
                            surface.data_mut(),
                            origin,
                            sw,
                            sh,
                            &outline.0,
                            fl_aaa::FillType::WINDING,
                            transform,
                            *color,
                        )
                        .map_err(|e| e.to_string())?;
                        embolden_glyph(&mut surface, gid, transform);
                    }
                    continue;
                }
                // 参考端 Chrome Linux 经 Skia 的 Fontations 后端出字形蒙版；能覆盖的字体与变换都按同一管线绘制。
                // 延迟到轮廓回退时再解析 `rustybuzz::Face`，避免每条 GlyphRun 重复解析数 MB 字体表。
                let run = glyph_mask::Run {
                    font: loaded,
                    font_index: *font,
                    font_weight: *font_weight,
                    font_size: *font_size,
                    dpr,
                    linear: *linear,
                    glyphs,
                    color: *color,
                    opaque_target: opaque_canvas
                        && !stack.iter().any(|e| matches!(e, Entry::Layer(..))),
                };
                // 字形蒙版管线不做合成粗体，加粗的字形改走轮廓（彩色/位图字形在下方仍走彩色/位图管线）。
                let outcome = if embolden {
                    glyph_mask::Outcome::Unsupported
                } else {
                    glyph_mask::draw_at(&mut surface, origin, &mut text, &run)?
                };
                let outlines = match outcome {
                    glyph_mask::Outcome::Drawn => continue,
                    glyph_mask::Outcome::Unsupported => glyphs.as_slice(),
                    glyph_mask::Outcome::Paths(rest) => {
                        paths_storage = rest;
                        paths_storage.as_slice()
                    }
                };
                let face = loaded.rustybuzz_face(*font_weight).ok_or("未注册的字体")?;
                let upem = f64::from(face.units_per_em());
                let scale = (*font_size * dpr / upem) as f32;
                // 合成粗体：Skia 在只含字号的字形空间里描边并填充（`kStrokeAndFill_Style`），
                // 描边宽度 = 字号 × fake_bold_scale(字号)；换算到字体单位即 upem × 比例。
                // 之后再施加切变、压缩与 DPR，所以描边放在轮廓的局部坐标中，与填充同一变换。
                let bold_width = embolden.then(|| {
                    face.units_per_em() as f32
                        * crate::fonts::font_match::fake_bold_scale(crate::fonts::cached_font_size(
                            *font_size,
                        )
                            as f32)
                });
                // 加粗描边画在填充之上（同一颜色、同一变换）。
                let embolden_glyph = |surface: &mut Pixmap, gid: GlyphId, transform: Transform| {
                    if let Some(stroke_width) = bold_width {
                        let mut outline = StrokeOutline::default();
                        face.outline_glyph(gid, &mut outline);
                        if let Some(path) = outline.0.finish() {
                            stroke_glyph_path(
                                surface,
                                origin,
                                &path,
                                *color,
                                stroke_width,
                                transform,
                            );
                        }
                    }
                };
                let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                let rounding = glyph_position_rounding(*linear, *font_size * dpr);
                let em_matrix_y_down = [
                    (f64::from(a) * upem) as f32,
                    (f64::from(b) * upem) as f32,
                    (f64::from(c) * upem) as f32,
                    (f64::from(d) * upem) as f32,
                ];
                let tricky_ppem = libm::hypotf(em_matrix_y_down[0], em_matrix_y_down[1])
                    .max(libm::hypotf(em_matrix_y_down[2], em_matrix_y_down[3]));
                for glyph in outlines {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    let (x, y) = rounding.apply(glyph.x * dpr, glyph.y * dpr);
                    if glyph_mask::draw_color_or_bitmap_glyph_at(
                        &mut surface,
                        origin,
                        &mut text,
                        loaded,
                        *font,
                        *font_weight,
                        glyph.glyph_id,
                        *color,
                        em_matrix_y_down,
                        [f64::from(x), f64::from(y)],
                    )? {
                        continue;
                    }
                    if let Some(hinted) = glyph_mask::tricky_hinted_outline(
                        &mut text,
                        loaded,
                        *font,
                        *font_weight,
                        glyph.glyph_id,
                        tricky_ppem,
                    ) {
                        if let Some(path) = hinted {
                            let rem = em_matrix_y_down.map(|v| v / tricky_ppem);
                            let ts = Transform::from_row(rem[0], rem[1], rem[2], rem[3], x, y);
                            let (sw, sh) = (surface.width(), surface.height());
                            fl_aaa::fill_path_rgba_at(
                                surface.data_mut(),
                                origin,
                                sw,
                                sh,
                                &fl_aaa::Path::from_tiny(&path),
                                fl_aaa::FillType::WINDING,
                                ts,
                                *color,
                            )
                            .map_err(|e| e.to_string())?;
                            if let Some(stroke_width) = bold_width {
                                stroke_glyph_path(
                                    &mut surface,
                                    origin,
                                    &path,
                                    *color,
                                    stroke_width * (tricky_ppem / upem as f32),
                                    ts,
                                );
                            }
                        }
                        continue;
                    }
                    let mut outline = Outline::default();
                    face.outline_glyph(gid, &mut outline);
                    let path = outline.0;
                    let transform = Transform::from_row(a, b, -c, -d, x, y);
                    let (sw, sh) = (surface.width(), surface.height());
                    fl_aaa::fill_path_rgba_at(
                        surface.data_mut(),
                        origin,
                        sw,
                        sh,
                        &path,
                        fl_aaa::FillType::WINDING,
                        transform,
                        *color,
                    )
                    .map_err(|e| e.to_string())?;
                    embolden_glyph(&mut surface, gid, transform);
                }
            }
            // 笔宽是标量，非等比缩放下不能改写坐标，与 `stroke` 一样总在原始命令上带矩阵绘制。
            Command::GlyphStroke { .. } => {
                let Command::GlyphStroke {
                    font,
                    font_size,
                    font_weight,
                    color,
                    width,
                    glyphs,
                    linear,
                    ..
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                if color[3] == 0 || *width <= 0. || *font_size <= 0. {
                    continue;
                }
                let loaded_font = *faces.get(*font).ok_or("未注册的字体")?;
                let face = loaded_font
                    .rustybuzz_face(*font_weight)
                    .ok_or("未注册的字体")?;
                let upem = f64::from(face.units_per_em());
                let scale = (*font_size * dpr / upem) as f32;
                // 笔宽在字体设计单位中给出，随字形变换一起映射到设备像素。
                let stroke_width = (*width * upem / *font_size) as f32;
                let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                let device = space.device(dpr);
                let full_linear = device.pre_concat(Transform::from_row(a, b, -c, -d, 0., 0.));
                let em_matrix_y_down = [
                    (f64::from(full_linear.sx) * upem) as f32,
                    (f64::from(full_linear.ky) * upem) as f32,
                    (-f64::from(full_linear.kx) * upem) as f32,
                    (-f64::from(full_linear.sy) * upem) as f32,
                ];
                let tricky_ppem = libm::hypotf(em_matrix_y_down[0], em_matrix_y_down[1])
                    .max(libm::hypotf(em_matrix_y_down[2], em_matrix_y_down[3]));
                for glyph in glyphs {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    if let Some(hinted) = glyph_mask::tricky_hinted_outline(
                        &mut text,
                        loaded_font,
                        *font,
                        *font_weight,
                        glyph.glyph_id,
                        tricky_ppem,
                    ) {
                        if let Some(path) = hinted {
                            let rem = em_matrix_y_down.map(|v| v / tricky_ppem);
                            let [dx, dy] = space.device_point(dpr, glyph.x, glyph.y);
                            let ts = Transform::from_row(
                                rem[0], rem[1], rem[2], rem[3], dx as f32, dy as f32,
                            );
                            stroke_glyph_path(
                                &mut surface,
                                origin,
                                &path,
                                *color,
                                stroke_width * (tricky_ppem / upem as f32),
                                ts,
                            );
                        }
                        continue;
                    }
                    let mut outline = StrokeOutline::default();
                    face.outline_glyph(gid, &mut outline);
                    if let Some(path) = outline.0.finish() {
                        let transform = device.pre_concat(Transform::from_row(
                            a,
                            b,
                            -c,
                            -d,
                            (glyph.x * dpr) as f32,
                            (glyph.y * dpr) as f32,
                        ));
                        stroke_glyph_path(
                            &mut surface,
                            origin,
                            &path,
                            *color,
                            stroke_width,
                            transform,
                        );
                    }
                }
            }
        }
    }
    if !stack.is_empty() {
        return Err("图层栈不平衡".into());
    }
    Ok(surface)
}

/// Skia 字形缓存按轴对齐方式决定的字形原点取整（`SkGlyphPositionRoundingSpec`）。
#[derive(Clone, Copy, Debug, PartialEq)]
enum GlyphRounding {
    /// 字形 x 轴映射到设备 x 轴：x 量化到 1/4 设备像素相位，y 取整到设备像素。
    AxisX,
    /// 字形 x 轴映射到设备 y 轴（侧转）：y 量化到 1/4 相位，x 取整。
    AxisY,
    /// 任意变换或按路径绘制的大字形：原点不取整。
    Exact,
}

impl GlyphRounding {
    fn apply(self, x: f64, y: f64) -> (f32, f32) {
        // 在 f64 中先取整，再收窄到 f32，避免远离原点时 f32 尾数把临界点推到下一相位。
        let pixel = |v: f64| (v + 0.5).floor() as f32;
        match self {
            Self::AxisX => (subpixel_phase(x), pixel(y)),
            Self::AxisY => (pixel(x), subpixel_phase(y)),
            Self::Exact => (x as f32, y as f32),
        }
    }
}

/// Skia 以 2 位亚像素缓存字形：加 1/8 后向下截到 1/4 设备像素（`kSubpixelRounding`）。
fn subpixel_phase(v: f64) -> f32 {
    ((4. * v + 0.5).floor() * 0.25) as f32
}

/// 参考端 Chromium 经 Skia 光栅化文字：字形先按缓存相位落位，同一相位的字形覆盖率相同，
/// 所以排版上相差不到 1/8 设备像素的两段文字画出的像素完全一致。规则取自
/// `SkScalerContext::computeAxisAlignmentForHText`（只看字形 x 轴的像），
/// 字形矩阵任一列超过 256 设备像素时 `SkStrikeSpec::ShouldDrawAsPath` 按路径绘制、原点不取整
/// （与 `glyph_mask` 退回轮廓路径的判定相同）。
fn glyph_position_rounding(linear: Linear, device_size: f64) -> GlyphRounding {
    let [a, b, c, d] = linear;
    let limit = transform_raster::GLYPH_PATH_THRESHOLD;
    let too_big = |p: f64, q: f64| (p * p + q * q) * device_size * device_size > limit * limit;
    if too_big(a, b) || too_big(c, d) {
        GlyphRounding::Exact
    } else if b == 0. && a != 0. {
        GlyphRounding::AxisX
    } else if a == 0. && b != 0. {
        GlyphRounding::AxisY
    } else {
        GlyphRounding::Exact
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::SCHEMA;

    #[test]
    fn glyph_origins_follow_skia_cache_rounding() {
        // 横排：x 取 1/4 相位（1/8 处向正方向进位），y 取整到设备像素。
        let r = glyph_position_rounding([1., 0., 0., 1.], 32.);
        assert_eq!(r, GlyphRounding::AxisX);
        assert_eq!(r.apply(64.124, 10.49), (64.0, 10.0));
        assert_eq!(r.apply(64.125, 10.5), (64.25, 11.0));
        // 侧转：两轴互换。
        let r = glyph_position_rounding([0., 1., -1., 0.], 32.);
        assert_eq!(r, GlyphRounding::AxisY);
        assert_eq!(r.apply(10.5, 64.3), (11.0, 64.25));
        // 斜向变换与超过缓存上限的字形保持原位。
        let r = glyph_position_rounding([0.8, 0.6, -0.6, 0.8], 32.);
        assert_eq!(r.apply(1.3, 2.7), (1.3, 2.7));
        // 斜切让字形 y 列变长：200 × √(0.9² + 1) ≈ 269 > 256，与字形蒙版退回路径的判定一致。
        assert_eq!(
            glyph_position_rounding([1., 0., 0.9, 1.], 200.),
            GlyphRounding::Exact
        );
        assert_eq!(
            glyph_position_rounding([1., 0., 0., 1.], 300.),
            GlyphRounding::Exact
        );
    }

    fn sample(commands: Vec<Command>) -> Pixmap {
        let frame = Frame {
            schema: SCHEMA.into(),
            viewport: [12., 12.],
            dpr: 1.5,
            fonts: Vec::new(),
            images: Vec::new(),
            commands,
        };
        draw(&frame, &FontRegistry::new()).unwrap()
    }

    fn shape(x: f64, width: f64, color: [u8; 4], widths: Option<[f64; 4]>) -> Command {
        Command::Box {
            rect: Bounds {
                x,
                y: 1.,
                width,
                height: 7.,
            },
            radii: [[0.; 2]; 4],
            widths,
            color,
            bleed: None,
            transformed: false,
            source: None,
        }
    }

    /// 依次画每个盒子：白底上逐条 `layers::round_rect`。
    fn sequential(shapes: &[Command]) -> Pixmap {
        let mut canvas = Pixmap::new(18, 18).unwrap();
        canvas.fill(Color::WHITE);
        for shape in shapes {
            let Command::Box {
                rect,
                radii,
                widths,
                color,
                ..
            } = shape
            else {
                unreachable!()
            };
            layers::round_rect(
                &mut canvas,
                1.5,
                bounds(rect),
                *radii,
                *widths,
                *color,
                Transform::identity(),
            );
        }
        canvas
    }

    #[test]
    fn covered_background_still_composites_its_own_edge() {
        // 与 Chrome 一致：下层不透明矩形的半像素边沿先混入画布，上层再与之 source-over。
        // 位置取 1.25 CSS px：不在 CSS 整数网格上（frame 没吸附，等同变换后的盒），绘制端不吸附，
        // 乘 DPR 1.5 后边沿落在像素中间。
        let base = shape(1.25, 7., [255, 0, 0, 255], None);
        let front = shape(1.25, 7., [0, 128, 0, 255], None);
        let both = vec![base.clone(), shape(0., 3., [0; 4], None), front.clone()];
        assert_eq!(
            sample(both).data(),
            sequential(&[base.clone(), front.clone()]).data()
        );
        assert_ne!(
            sample(vec![base.clone(), front.clone()]).data(),
            sample(vec![front.clone()]).data()
        );
        let translucent = sample(vec![
            base,
            Command::Push {
                opacity: 0.5,
                clip: None,
                fold: false,
                transformed: false,
            },
            front.clone(),
            Command::Pop,
        ]);
        assert_ne!(sample(vec![front]).data(), translucent.data());
    }

    #[test]
    fn background_and_border_are_separate_draws() {
        let paint = [0, 128, 0, 255];
        let canvas = shape(2., 6., paint, None);
        let border = shape(2., 6., [255; 4], Some([0., 0., 0., 1.]));
        assert_eq!(
            sample(vec![canvas.clone(), border.clone()]).data(),
            sequential(&[canvas, border]).data()
        );
    }

    fn rounded(widths: Option<[f64; 4]>, color: [u8; 4]) -> Command {
        Command::Box {
            rect: Bounds {
                x: 1.,
                y: 1.,
                width: 10.,
                height: 10.,
            },
            radii: [[4.; 2]; 4],
            widths,
            color,
            bleed: None,
            transformed: false,
            source: None,
        }
    }

    #[test]
    fn single_box_in_an_opacity_layer_is_folded() {
        // SaveLayerAlpha / 一次绘制 / Restore：frame 端标注 `fold` 后，绘制端等同于直接用 alpha
        // 乘过的颜色画。
        let mut commands = vec![
            Command::Push {
                opacity: 0.5,
                clip: None,
                fold: false,
                transformed: false,
            },
            rounded(None, [0, 0, 255, 255]),
            Command::Pop,
        ];
        crate::paint_hints::annotate_folds(&mut commands);
        assert!(matches!(commands[0], Command::Push { fold: true, .. }));
        let layer = sample(commands);
        let direct = sample(vec![rounded(None, [0, 0, 255, 128])]);
        assert_eq!(layer.data(), direct.data());
        // 空图层（Push 紧跟 Pop）什么也不画：与白底空帧相同。
        let empty = sample(vec![
            Command::Push {
                opacity: 0.5,
                clip: None,
                fold: false,
                transformed: false,
            },
            Command::Pop,
        ]);
        assert_eq!(empty.data(), sample(Vec::new()).data());
    }

    #[test]
    fn opaque_rounded_border_shrinks_the_background() {
        // 背景 + 不透明同色圆角边框 → frame 端给出 ShrinkBackground：外沿抗锯齿像素里不再混入
        // 背景色。
        let bg = rounded(None, [255, 0, 0, 255]);
        let border = rounded(Some([2.; 4]), [0, 0, 0, 255]);
        let mut shrunk = bg.clone();
        if let Command::Box { bleed, .. } = &mut shrunk {
            *bleed = Some(BoxBleed::ShrinkBackground {
                widths: [2.; 4],
                fraction: 0.5,
            });
        }
        let out = sample(vec![shrunk, border.clone()]);
        let plain = sequential(&[bg, border]);
        assert_ne!(out.data(), plain.data());
        // 白底上，外框圆角弧的抗锯齿像素只混入黑色边框（灰色，红绿相等），没有背景的红。
        let plain_bleeds = plain
            .pixels()
            .iter()
            .any(|p| p.red() > p.green() && p.green() > 0);
        assert!(plain_bleeds);
        assert!(out
            .pixels()
            .iter()
            .all(|p| p.red() == p.green() || p.green() == 0));
    }

    #[test]
    fn transformed_image_over_the_pixel_budget_lowers_the_raster_scale() {
        // 旋转下 4096×4096 CSS px、DPR 3 的矢量图：按原比例需 1.5 亿像素，超出图片预算。
        let [iw, ih] = raster_size(4096. * 3., 4096. * 3., 1.);
        assert!(u64::from(iw) * u64::from(ih) <= crate::images::MAX_PIXELS);
        assert_eq!(iw, ih);
        // 预算之内保持原比例。
        assert_eq!(raster_size(30., 20., 1.5), [45, 30]);
        // 整帧照常绘制，不报错。
        let src = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 20'%3E%3Crect width='20' height='20' fill='red'/%3E%3C/svg%3E";
        let image = Image::from_data_url(src).unwrap();
        let mut surface = Pixmap::new(16, 16).unwrap();
        let r = Bounds {
            x: -2048.,
            y: -2048.,
            width: 4096.,
            height: 4096.,
        };
        transformed_image(&mut surface, 3., &r, &image, Transform::from_rotate(30.)).unwrap();
        assert_eq!(surface.pixel(8, 8).unwrap().red(), 255);
    }

    #[test]
    fn rotated_sub_images_and_patterns_are_drawn() {
        // 旋转 30° 的就地变换分组里，带源矩形的子图与平铺都要画出（此前被跳过）。
        let red = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 20'%3E%3Crect width='20' height='20' fill='red'/%3E%3C/svg%3E";
        let (c, s) = (
            libm::cos(30_f64.to_radians()),
            libm::sin(30_f64.to_radians()),
        );
        let rect = Bounds {
            x: -6.,
            y: -6.,
            width: 12.,
            height: 12.,
        };
        let half = Bounds {
            x: 0.,
            y: 0.,
            width: 10.,
            height: 10.,
        };
        for command in [
            Command::ImageRect {
                resource: 0,
                rect,
                source: Some(half),
                interpolation: Default::default(),
            },
            Command::ImagePattern {
                resource: 0,
                area: rect,
                tile: Bounds {
                    width: 4.,
                    height: 4.,
                    ..rect
                },
                gap: [0.; 2],
                source: Some(half),
                interpolation: Default::default(),
            },
        ] {
            let frame = Frame {
                schema: SCHEMA.into(),
                viewport: [20., 20.],
                dpr: 1.5,
                fonts: Vec::new(),
                images: vec![red.into()],
                commands: vec![
                    Command::PushTransform {
                        matrix: [c, -s, 10., s, c, 10., 0., 0., 1.],
                        layer: false,
                    },
                    command,
                    Command::Pop,
                ],
            };
            let out = draw(&frame, &FontRegistry::new()).unwrap();
            // 分组中心（10, 10 CSS px → 15, 15 设备像素）是红色，远角仍是白底。
            let center = out.pixel(15, 15).unwrap();
            assert_eq!((center.red(), center.green(), center.blue()), (255, 0, 0));
            assert_eq!(out.pixel(0, 0).unwrap().green(), 255);
        }
    }

    /// Ahem 的 `X` 是整个 em 方块：字号决定设备里的字形边长。
    fn ahem_frame(font_size: f64) -> (FontRegistry, Frame) {
        let options = crate::RenderOptions {
            case_id: "probe.html".into(),
            viewport_width: 160.,
            viewport_height: 100.,
            device_pixel_ratio: 2.,
            font_size_px: 20.,
            line_height: "normal".into(),
            matrix_injection: crate::style::MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))),
        };
        let html = format!(
            "<!doctype html><style>@font-face{{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}}\
             body{{margin:0;font-family:Probe;font-size:{font_size}px;line-height:1}}</style>X"
        );
        let (_, fonts, frame) = crate::pipeline::render_frame(
            crate::dom::DomTree::parse(&html),
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
            &options,
            &crate::pipeline::Axes::default(),
        )
        .unwrap();
        (fonts, frame)
    }

    #[test]
    fn oversized_outline_glyphs_leave_the_mask_pipeline_as_paths() {
        // 字号 100px × DPR 2 = 200 设备像素仍画蒙版；150px × 2 = 300 超过 256，轮廓字形改画路径。
        for (font_size, as_path) in [(100., false), (150., true)] {
            let (fonts, frame) = ahem_frame(font_size);
            let Some(Command::GlyphRun {
                font,
                font_size,
                font_weight,
                color,
                glyphs,
                linear,
                ..
            }) = frame
                .commands
                .iter()
                .find(|c| matches!(c, Command::GlyphRun { .. }))
            else {
                panic!("没有字形命令");
            };
            let run = glyph_mask::Run {
                font: fonts.get(&frame.fonts[*font].family).unwrap(),
                font_index: *font,
                font_weight: *font_weight,
                font_size: *font_size,
                dpr: frame.dpr,
                linear: *linear,
                glyphs,
                color: *color,
                opaque_target: true,
            };
            let mut cache = glyph_mask::Cache::new(glyph_mask::Platform::Linux);
            let mut canvas = Pixmap::new(320, 200).unwrap();
            let outcome = glyph_mask::draw(&mut canvas, &mut cache, &run).unwrap();
            if as_path {
                assert_eq!(outcome, glyph_mask::Outcome::Paths(glyphs.clone()));
                // 蒙版管线没有画任何东西，整帧由轮廓路径画出完整的方块。
                assert!(canvas.pixels().iter().all(|p| p.alpha() == 0));
                let out = draw(&frame, &fonts).unwrap();
                // 文字色 #111；方块占设备 x ∈ [0, 300)，纵向铺满 200 像素高的视口。
                let ink = out.pixels().iter().filter(|p| p.red() == 17).count();
                assert_eq!(ink, 300 * 200);
            } else {
                assert_eq!(outcome, glyph_mask::Outcome::Drawn);
            }
        }
    }

    #[test]
    fn exact_backend_uses_publication_grayscale_while_legacy_uses_linux_lcd() {
        let (fonts, frame) = ahem_frame(16.);
        let publication = crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::Exact,
            || draw(&frame, &fonts).unwrap(),
        );
        // Exact 后端启用 Platform::Publication：纯灰阶 A8 抗锯齿，无横向 RGB 彩边。
        assert!(publication
            .pixels()
            .iter()
            .all(|p| p.red() == p.green() && p.green() == p.blue()));
        assert!(publication.pixels().iter().any(|p| p.red() == 17));

        let legacy = crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::FreeType,
            || draw(&frame, &fonts).unwrap(),
        );
        // 归档对照后端保持 Platform::Linux：32 设备像素不透明白底启用横向 LCD16，边缘出现 RGB 彩边。
        assert!(legacy
            .pixels()
            .iter()
            .any(|p| p.red() != p.green() || p.green() != p.blue()));
    }

    #[test]
    fn clip_layer_count_past_the_end_is_rejected_at_frame_entry() {
        let border = rounded(Some([2.; 4]), [0, 0, 255, 128]);
        for n in [2, usize::MAX] {
            let mut bg = rounded(None, [255, 0, 0, 255]);
            if let Command::Box { bleed, .. } = &mut bg {
                *bleed = Some(BoxBleed::ClipLayer { commands: n });
            }
            let frame = Frame {
                schema: SCHEMA.into(),
                viewport: [12., 12.],
                dpr: 1.5,
                fonts: Vec::new(),
                images: Vec::new(),
                commands: vec![bg, border.clone()],
            };
            assert!(draw(&frame, &FontRegistry::new()).is_err());
        }
    }

    #[test]
    fn translucent_rounded_border_uses_a_clip_layer() {
        // 半透明边框 → frame 端给出 ClipLayer：外框之外不留背景；边框带里背景与边框都有。
        let mut bg = rounded(None, [255, 0, 0, 255]);
        if let Command::Box { bleed, .. } = &mut bg {
            *bleed = Some(BoxBleed::ClipLayer { commands: 1 });
        }
        let border = rounded(Some([2.; 4]), [0, 0, 255, 128]);
        let out = sample(vec![bg, border]);
        // 外框左上角（1.5, 1.5 设备像素）外侧仍是白底。
        assert_eq!(
            out.pixel(1, 1).unwrap(),
            sample(Vec::new()).pixel(1, 1).unwrap()
        );
        // 边框带（设备 y ≈ 2）中段：红背景 + 半透明蓝。
        let band = out.pixel(9, 2).unwrap();
        assert!(band.red() > 0 && band.blue() > 0);
    }

    #[test]
    fn shared_src_over_matches_the_former_native_png_blend() {
        // image_at 原先的逐通道式：alpha 255 直接复制，其余 s + ((d·(256 − a)) >> 8)。
        // 预乘输入（s ≤ a）下与 layers::src_over_s32a 逐值相同。
        for a in 1..=255_u16 {
            for c in 0..=a {
                for d in 0..=255_u16 {
                    let former = if a == 255 {
                        c as u8
                    } else {
                        (c + ((d * (256 - a)) >> 8)) as u8
                    };
                    let mut px = [d as u8, 0, 0, 255];
                    layers::src_over_s32a(&mut px, [c as u8, 0, 0, a as u8]);
                    assert_eq!(px[0], former, "a={a} c={c} d={d}");
                }
            }
        }
    }

    #[test]
    fn png_at_native_size_clips_negative_offsets_and_uses_premultiplied_color() {
        let mut source = Pixmap::new(2, 1).unwrap();
        source
            .data_mut()
            .copy_from_slice(&[255, 0, 0, 255, 0, 0, 1, 8]);
        let mut target = Pixmap::new(2, 1).unwrap();
        target.fill(Color::from_rgba8(18, 18, 18, 255));
        image_at(&mut target, &source, -1, 0);
        assert_eq!(target.data(), &[17, 17, 18, 255, 18, 18, 18, 255]);
        image_at(&mut target, &source, i32::MIN, i32::MAX);
        assert_eq!(target.data(), &[17, 17, 18, 255, 18, 18, 18, 255]);
    }

    /// 整画布参考实现（#139 改动前的逻辑）：用于核对按外包矩形分配的子画布逐像素全等。
    fn full_canvas_raster_pipeline(
        surface: &mut Pixmap,
        target: &transform_raster::Target<'_>,
        space: &Space,
        raw: &Command,
        source: [f32; 4],
    ) {
        let mut white = raw.clone();
        match &mut white {
            Command::Box { color, source, .. }
            | Command::GlyphRun { color, source, .. }
            | Command::Stroke { color, source, .. }
            | Command::GlyphStroke { color, source, .. } => {
                *color = [255; 4];
                *source = None;
            }
            _ => return,
        }
        let commands = if *space == Space::IDENTITY {
            vec![white]
        } else {
            vec![
                Command::PushTransform {
                    matrix: space.0,
                    layer: false,
                },
                white,
                Command::Pop,
            ]
        };
        let coverage = render(&commands, target, None).unwrap();
        let source = Source::from_skia_input(source);
        for (dst, cov) in surface
            .data_mut()
            .chunks_exact_mut(4)
            .zip(coverage.data().chunks_exact(4))
        {
            if cov[3] != 0 {
                let out = source.blend([dst[0], dst[1], dst[2], dst[3]], cov[3]);
                dst.copy_from_slice(&out);
            }
        }
    }

    #[test]
    fn bounded_raster_pipeline_matches_full_canvas_pixel_for_pixel() {
        let (fonts, base_frame) = ahem_frame(20.);
        let mut keys = base_frame.fonts.clone();
        let mut bold_key = keys[0].clone();
        bold_key.synthetic_bold = true;
        keys.push(bold_key);
        let faces: Vec<_> = keys.iter().map(|k| fonts.get(&k.family).unwrap()).collect();
        let glyph_id = base_frame
            .commands
            .iter()
            .find_map(|c| match c {
                Command::GlyphRun { glyphs, .. } => glyphs.first().map(|g| g.glyph_id),
                _ => None,
            })
            .unwrap();
        let target = transform_raster::Target {
            grid: None,
            cache: None,
            images: &[],
            faces: &faces,
            keys: &keys,
            viewport: [240., 180.],
            dpr: 1.5,
            origin: [0, 0],
            size: None,
        };
        let source = [1.15_f32, -0.05, 0.2, 0.55];
        let glyph = crate::display_list::PositionedGlyph {
            glyph_id,
            x: 82.3,
            y: 64.7,
            x_advance: 20.,
            y_advance: 0.,
        };
        let primitives = vec![
            // 1. 圆角填充盒
            Command::Box {
                rect: Bounds {
                    x: 40.25,
                    y: 28.75,
                    width: 44.5,
                    height: 31.25,
                },
                radii: [[6., 4.], [3., 5.], [7., 3.], [2., 6.]],
                widths: None,
                color: [255, 0, 0, 140],
                bleed: None,
                transformed: false,
                source: Some(source),
            },
            // 2. 圆角边框 + 渗色内缩背景
            Command::Box {
                rect: Bounds {
                    x: 110.1,
                    y: 42.6,
                    width: 52.,
                    height: 34.,
                },
                radii: [[8., 8.]; 4],
                widths: Some([3., 4., 2., 5.]),
                color: [255, 0, 0, 140],
                bleed: None,
                transformed: false,
                source: Some(source),
            },
            Command::Box {
                rect: Bounds {
                    x: 110.1,
                    y: 42.6,
                    width: 52.,
                    height: 34.,
                },
                radii: [[8., 8.]; 4],
                widths: None,
                color: [255, 0, 0, 140],
                bleed: Some(BoxBleed::ShrinkBackground {
                    widths: [3., 4., 2., 5.],
                    fraction: 0.5,
                }),
                transformed: false,
                source: Some(source),
            },
            // 3. 虚线与圆点描边
            Command::Stroke {
                rect: Bounds {
                    x: 55.4,
                    y: 96.2,
                    width: 68.,
                    height: 28.,
                },
                radii: [[5., 5.]; 4],
                width: 3.5,
                color: [255, 0, 0, 140],
                dash: Some([6., 3.]),
                round_cap: true,
                source: Some(source),
            },
            // 4. 常规字形蒙版与合成粗体字形
            Command::GlyphRun {
                font: 0,
                font_size: 20.,
                font_weight: 400,
                color: [255, 0, 0, 140],
                glyphs: vec![glyph.clone()],
                linear: [1., 0., 0., 1.],
                source: Some(source),
            },
            Command::GlyphRun {
                font: 1,
                font_size: 20.,
                font_weight: 400,
                color: [255, 0, 0, 140],
                glyphs: vec![glyph.clone()],
                linear: [1., 0., 0., 1.],
                source: Some(source),
            },
            // 5. 字形描边
            Command::GlyphStroke {
                font: 0,
                font_size: 24.,
                font_weight: 400,
                color: [255, 0, 0, 140],
                width: 2.25,
                glyphs: vec![glyph.clone()],
                linear: [1., 0., 0., 1.],
                source: Some(source),
            },
            // 6. 完全在视口外的图元（应跳过且像素不变）
            Command::Box {
                rect: Bounds {
                    x: -100.,
                    y: -100.,
                    width: 20.,
                    height: 20.,
                },
                radii: [[0.; 2]; 4],
                widths: None,
                color: [255, 0, 0, 140],
                bleed: None,
                transformed: false,
                source: Some(source),
            },
            // 7. 部分裁出视口右边界的图元
            Command::Box {
                rect: Bounds {
                    x: 225.3,
                    y: 162.7,
                    width: 40.,
                    height: 30.,
                },
                radii: [[4., 4.]; 4],
                widths: None,
                color: [255, 0, 0, 140],
                bleed: None,
                transformed: false,
                source: Some(source),
            },
        ];
        let (c, s) = (
            libm::cos(22_f64.to_radians()),
            libm::sin(22_f64.to_radians()),
        );
        let spaces = [
            Space::IDENTITY,
            Space([1.25, 0., 12.5, 0., 0.9, 7.25, 0., 0., 1.]),
            Space([c, -s, 30.2, s, c, -10.4, 0., 0., 1.]),
        ];
        let (w, h) = (
            (target.viewport[0] * target.dpr).round() as u32,
            (target.viewport[1] * target.dpr).round() as u32,
        );
        for (si, space) in spaces.iter().enumerate() {
            for (pi, cmd) in primitives.iter().enumerate() {
                let mut bounded = Pixmap::new(w, h).unwrap();
                bounded.fill(Color::from_rgba8(217, 199, 163, 255));
                let mut full = bounded.clone();
                draw_raster_pipeline(&mut bounded, &target, space, cmd, source).unwrap();
                full_canvas_raster_pipeline(&mut full, &target, space, cmd, source);
                assert_eq!(
                    bounded.data(),
                    full.data(),
                    "space #{si}, primitive #{pi} 像素不一致"
                );
            }
        }
        // 验证子画布确实小于整帧，且越界字形编号仍报错。
        let clip = [0, 0, w as i32, h as i32];
        let [l, t, r, b] = primitive_device_bounds(&primitives[0], &target, &Space::IDENTITY, clip)
            .unwrap()
            .unwrap();
        assert!(((r - l) as u32) < w / 2 && ((b - t) as u32) < h / 2);
        let invalid = Command::GlyphRun {
            font: 0,
            font_size: 20.,
            font_weight: 400,
            color: [255, 0, 0, 140],
            glyphs: vec![crate::display_list::PositionedGlyph {
                glyph_id: u16::MAX,
                x: -500.,
                y: -500.,
                x_advance: 0.,
                y_advance: 0.,
            }],
            linear: [1., 0., 0., 1.],
            source: Some(source),
        };
        let mut dst = Pixmap::new(w, h).unwrap();
        assert!(
            draw_raster_pipeline(&mut dst, &target, &Space::IDENTITY, &invalid, source).is_err()
        );
    }
}
