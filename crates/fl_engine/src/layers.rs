//! CPU 端的背景、边框、溢出裁剪与图层合成。输入坐标、圆角和边框宽度均为 CSS px。
//!
//! 绘制分解对照 Blink（`BoxPainterBase` 画背景、`BoxBorderPainter` 画边框，两次独立绘制）与
//! Skia（`SkCanvas::drawRect` / `drawRRect` / `drawDRRect` / `drawPath`、`SkRasterClip::op`）。
//! 几何先按 `gfx::RectF` → `SkRect` / `SkRRect` 在 CSS 像素里构造成 f32，再由 CTM（DPR 缩放）
//! 交给 `fl_aaa` 的 Skia 扫描器映射到设备，每次绘制都走移植来的扫描器。
use crate::bleed::{self, Bleed};
use crate::border_sides;
use crate::paint_hints;
use crate::style::inset_radii;
use fl_aaa::{draw::RasterClip, RRect, RRectType};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

type Bounds = [f64; 4];
type Radii = [[f64; 2]; 4];
/// 同一外框的一条边框命令：可选的分色条带裁剪（CSS px）、边宽（上、右、下、左）与颜色。
pub(crate) type BorderDraw = (Option<(Bounds, Radii)>, [f64; 4], [u8; 4]);

/// CTM：CSS 像素到设备像素的 DPR 缩放，再乘变换分组的矩阵 `xf`（把「局部 CSS px × DPR」映射到
/// 设备像素；没有分组时为单位矩阵）。设备矩阵为 `xf·S(dpr)`，矩阵只在这里相乘一次。
fn ctm(dpr: f64, xf: Transform) -> Transform {
    if xf.is_identity() {
        Transform::from_scale(dpr as f32, dpr as f32)
    } else {
        xf.pre_scale(dpr as f32, dpr as f32)
    }
}

/// `gfx::RectF` → `SkRect`：先把 x、y、宽、高各自转成 float（`gfx::RectF` 把负宽高钳成 0），
/// 右下角再在 float 里相加。
fn sk_rect([x, y, w, h]: Bounds) -> [f32; 4] {
    let (x, y) = (x as f32, y as f32);
    let (w, h) = ((w as f32).max(0.), (h as f32).max(0.));
    [x, y, x + w, y + h]
}

/// `SkRRect(FloatRoundedRect)` → `SkRRect::setRectRadii`。
fn sk_rrect(bounds: Bounds, radii: Radii) -> RRect {
    RRect::new(sk_rect(bounds), radii.map(|[u, v]| [u as f32, v as f32]))
}

/// `SkCanvas::drawRect`（填充）：`fCTM->mapPoints` 后交给 `SkScan::AntiFillRect`（经裁剪）。
fn draw_rect(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    xf: Transform,
    r: [f32; 4],
    color: [u8; 4],
) {
    let paint = fl_aaa::draw::Paint::solid(color, None);
    // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
    let _ = fl_aaa::draw::draw_rect(surface.data_mut(), clip, r, &paint, ctm(dpr, xf));
}

/// `SkCanvas::drawRRect`：`onDrawRRect` 把矩形交给 `drawRect`、椭圆交给 `drawOval`
/// （`SkPath::Oval`，起点 1），其余 `SkPath::RRect`（起点 6）。
fn draw_rrect(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    xf: Transform,
    rr: &RRect,
    color: [u8; 4],
) {
    if rr.kind == RRectType::Empty {
        return;
    }
    let paint = fl_aaa::draw::Paint::solid(color, None);
    // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
    let _ = fl_aaa::draw::draw_rrect(surface.data_mut(), clip, rr, &paint, ctm(dpr, xf));
}

/// `SkCanvas::drawDRRect`：外框为空不画；内框为空退化为 `drawRRect(outer)`；外框包围盒不含
/// 内框包围盒时不画；否则 `SkDevice::drawDRRect`——`addRRect(outer)`、`addRRect(inner)`，
/// 奇偶填充一次画环。
fn draw_drrect(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    xf: Transform,
    outer: &RRect,
    inner: &RRect,
    color: [u8; 4],
) {
    if outer.is_empty() {
        return;
    }
    if inner.is_empty() {
        draw_rrect(surface, clip, dpr, xf, outer, color);
        return;
    }
    let (o, i) = (outer.rect, inner.rect);
    // SkRect::contains（两者已非空）
    if !(o[0] <= i[0] && o[1] <= i[1] && o[2] >= i[2] && o[3] >= i[3]) {
        return;
    }
    let mut path = fl_aaa::Path::new();
    path.add_rrect(outer, 6);
    path.add_rrect(inner, 6);
    let paint = fl_aaa::draw::Paint::solid(color, None);
    // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
    let _ = fl_aaa::draw::draw_path(
        surface.data_mut(),
        clip,
        &path,
        fl_aaa::FillType::EVEN_ODD,
        &paint,
        ctm(dpr, xf),
    );
}

/// `DrawBleedAdjustedDRRect` 的 `kBackgroundBleedClipLayer` 分支：外框已经裁在整个图层上，
/// 改为反向非零填充内框圆角矩形（`SkPathBuilder(kInverseWinding).addRRect(SkRRect(inner))`），
/// 一直画到图层（裁剪）边界。
fn draw_inverse_inner(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    xf: Transform,
    inner: &RRect,
    color: [u8; 4],
) {
    let mut path = fl_aaa::Path::new();
    // SkPathBuilder::addRRect(rrect) 默认 kCW、起点 6（矩形、椭圆按 SimplifyRRect 退化）。
    path.add_rrect(inner, 6);
    let fill = fl_aaa::FillType {
        even_odd: false,
        inverse: true,
    };
    let paint = fl_aaa::draw::Paint::solid(color, None);
    // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
    let _ = fl_aaa::draw::draw_path(surface.data_mut(), clip, &path, fill, &paint, ctm(dpr, xf));
}

/// 以文档原点为基准。offset 为缓冲区起点的整数 CSS 位移，viewport 为完整视口物理像素尺寸。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollGrid {
    pub offset: [f64; 2],
    pub viewport: [u32; 2],
}

/// 盒命令的绘制选项：cc 折叠进来的图层透明度、渗色规避方式与设备像素原点偏移。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BoxPaint {
    /// 完整的保留视口和局部补片必须生成相同的路径覆盖率。
    pub(crate) grid: Option<ScrollGrid>,
    /// `PlaybackFoldingIterator` 把 `SaveLayerAlpha` 折进这次绘制时的 alpha（`None` 为不折叠）。
    pub(crate) fold_alpha: Option<f32>,
    /// `BackgroundBleedAvoidance`。
    pub(crate) bleed: Bleed,
    /// 变换分组的「局部 CSS px × DPR → 设备像素」矩阵（缺省为单位矩阵）。
    pub(crate) xf: Transform,
    /// fl-display/2 `box.transformed`：几何经过了 frame 端的变换映射，不做像素吸附。
    pub(crate) transformed: bool,
    /// 画布左上角在整帧设备像素中的整数偏移（默认 `[0, 0]`）。
    pub(crate) origin: [i32; 2],
}

impl BoxPaint {
    fn device(self, surface: &Pixmap) -> RasterClip {
        let clip = RasterClip::device_at(
            self.origin[0],
            self.origin[1],
            surface.width(),
            surface.height(),
        );
        if let Some(grid) = self.grid {
            clip.crop_coverage(grid.viewport)
        } else {
            clip
        }
    }
}

/// 在固定的视口网格内构造圆角路径，避免当前补片的起点影响 f32 舍入。
/// 与首屏相交的轴保留原坐标。更远的盒移到自身所在格，避免长章末尾丢失低位。
/// 格子边界可能不是整数 CSS 像素。仅移动整数 CSS 部分，余数留在设备变换中。
fn local_box(mut bounds: Bounds, mut opts: BoxPaint, dpr: f64) -> (Bounds, BoxPaint) {
    let Some(grid) = opts.grid else {
        return (bounds, opts);
    };
    let mut phase = [0.; 2];
    for (axis, offset) in grid.offset.into_iter().enumerate() {
        let start = bounds[axis] + offset;
        let span = f64::from(grid.viewport[axis]).max(1.);
        let base = if start * dpr >= span || start + bounds[axis + 2] <= 0. {
            (start * dpr / span).floor() * span
        } else {
            0.
        };
        let css = (base / dpr).floor();
        bounds[axis] = start - css;
        // 整数 CSS 位移仍可能落在设备像素之间，不能截掉该段相位（负数亦同）。
        let device = offset * dpr;
        let pixel = device.floor();
        opts.origin[axis] = opts.origin[axis].saturating_add((pixel - base) as i32);
        phase[axis] = (css * dpr - base - (device - pixel)) as f32;
    }
    // 保留计划只接受平移，进入此处时轴向矩阵已折入 bounds。
    opts.xf = Transform::from_translate(phase[0], phase[1]);
    (bounds, opts)
}

/// `ScopedRasterFlags`：`flags.setAlphaf(flags.getAlphaf() · alpha)`（f32），之后 blitter 取
/// `SkPaint::getColor()`——`SkColor4f::toSkColor`：`(uint8_t)(pin(a, 0, 1) · 255 + 0.5)`。
/// 颜色的 alpha 来自 8 位颜色（`Sk4f_fromL32`：`a · (1/255)`）。
pub(crate) fn fold_color(color: [u8; 4], alpha: Option<f32>) -> [u8; 4] {
    let Some(alpha) = alpha else {
        return color;
    };
    if alpha == 1. {
        return color;
    }
    let a = f32::from(color[3]) * (1.0_f32 / 255.0);
    // SkPaint::setColor(SkColor4f) 把 alpha 钳到 [0, 1]。
    let folded = (a * alpha).clamp(0., 1.);
    let a8 = (folded * 255.0_f32 + 0.5) as u8;
    [color[0], color[1], color[2], a8]
}

/// 盒命令的 Blink 几何（`paint_hints::snapped_geometry`）与 CTM。参考端的设备像素比来自设备
/// 模拟：Blink 在 zoom 1 的 CSS px 里排版、吸附（`ToPixelSnappedRect`、`ConstrainRadii`、
/// `ClampLineWidth` 都在 CSS px 里），设备像素比只是光栅化时 `GraphicsContext` 的 CTM 缩放。
/// 所以几何留在 CSS px，DPR 并进矩阵：返回 (1, `xf·S(dpr)`, 几何)，之后的绘制与边框分解
/// （`border_sides::Painter` 的边宽取整）都在 CSS px 里进行，与 Blink 一致。
fn device_geometry(
    dpr: f64,
    xf: Transform,
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    transformed: bool,
) -> (f64, Transform, Bounds, Radii, Option<[f64; 4]>) {
    let (bounds, radii, widths) = paint_hints::snapped_geometry(bounds, radii, widths, transformed);
    (1., ctm(dpr, xf), bounds, radii, widths)
}

/// 宽度顺序为上、右、下、左。`widths` 为空时是背景（`BoxPainterBase` → `FillRect` /
/// `FillRoundedRect` → `drawRect` / `drawRRect`），否则是同色实线边框，按
/// `BoxBorderPainter::PaintBorderFastPath` 与复杂路径的分支绘制。背景与边框各是一次独立绘制，
/// 外沿的抗锯齿覆盖率分别与下层做 source-over（无圆角时 Blink 不做 bleed avoidance）。
/// 几何先按 Blink 约定吸附到设备像素（`pixel_snap`）。
#[cfg(test)]
pub(crate) fn round_rect(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    color: [u8; 4],
    xf: Transform,
) {
    let opts = BoxPaint {
        xf,
        ..BoxPaint::default()
    };
    round_rect_with(surface, dpr, bounds, radii, widths, color, opts);
}

/// `round_rect` 带上 alpha 折叠与渗色规避（`kBackgroundBleedShrinkBackground` 时背景按半边宽
/// 内缩；`kBackgroundBleedClipLayer` 由 `box_decoration_clip_layer` 处理）。
pub(crate) fn round_rect_with(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    color: [u8; 4],
    opts: BoxPaint,
) {
    // SkPaint::nothingToDraw
    if color[3] == 0 {
        return;
    }
    let (bounds, opts) = local_box(bounds, opts, dpr);
    let paint_color = fold_color(color, opts.fold_alpha);
    let device = opts.device(surface);
    let (dpr, xf, bounds, radii, widths) =
        device_geometry(dpr, opts.xf, bounds, radii, widths, opts.transformed);
    let Some(widths) = widths else {
        // ShrinkBackground 的背景要用到边框宽度，由 `shrunk_background` 处理。
        fill_background(surface, &device, dpr, xf, bounds, radii, paint_color);
        return;
    };
    border(
        surface,
        &device,
        dpr,
        xf,
        BorderBox {
            bounds,
            radii,
            widths,
        },
        color,
        paint_color,
        opts.bleed,
    );
}

/// `kBackgroundBleedShrinkBackground` 的背景：外框吸附后按边框的设备宽度（`UsedWidth`）乘
/// `fraction`（1/2，有双线边时 1/6）内缩，再 `FillRoundedRect`（不可渲染或无圆角时 `FillRect`）。
/// `border_widths` 为 fl-display/2 `bleed.shrink_background.widths`（同一盒边框的 CSS 宽度）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn shrunk_background(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    border_widths: [f64; 4],
    fraction: f64,
    color: [u8; 4],
    opts: BoxPaint,
) {
    if color[3] == 0 {
        return;
    }
    let (bounds, opts) = local_box(bounds, opts, dpr);
    let paint_color = fold_color(color, opts.fold_alpha);
    let device = opts.device(surface);
    let (dpr, xf, bounds, radii, widths) = device_geometry(
        dpr,
        opts.xf,
        bounds,
        radii,
        Some(border_widths),
        opts.transformed,
    );
    let widths = widths.unwrap_or(border_widths);
    // 内缩量与 `UsedWidth` 同在 CSS px 里。
    let (b, r) = bleed::shrink_background(bounds, radii, widths, fraction);
    let rounded = r.iter().any(|c| c[0] != 0. || c[1] != 0.);
    if rounded && !renderable(b, r) {
        // PaintFastBottomLayer：内缩后的圆角矩形不可渲染时 `RoundedInnerRectClipper` 逐角
        // AA 裁剪（矩形伸到盒的外框），再按直角矩形 `FillRect`。
        let ts = ctm(dpr, xf);
        let mut clip = device;
        for (cb, cr) in bleed::rounded_inner_rect_clips(bounds, b, r) {
            let rr = sk_rrect(cb, cr);
            if rr.kind == RRectType::Rect || rr.kind == RRectType::Empty {
                clip.clip_rect(rr.rect, ts, fl_aaa::draw::ClipOp::Intersect, true);
            } else {
                clip.clip_rrect(&rr, ts, fl_aaa::draw::ClipOp::Intersect, true);
            }
        }
        draw_rect(surface, &clip, dpr, xf, sk_rect(b), paint_color);
        return;
    }
    fill_background(surface, &device, dpr, xf, b, r, paint_color);
}

/// 背景色：`FillRoundedRect`——无圆角或不可渲染时 `FillRect(rect)`，否则 `drawRRect`。
fn fill_background(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    xf: Transform,
    bounds: Bounds,
    radii: Radii,
    color: [u8; 4],
) {
    let rr = sk_rrect(bounds, radii);
    let rounded = radii.iter().any(|c| c[0] != 0. || c[1] != 0.);
    if rounded && !renderable(bounds, radii) {
        // FloatRoundedRect::IsRenderable 不成立：FillRect(rrect.Rect())。
        draw_rect(surface, clip, dpr, xf, sk_rect(bounds), color);
        return;
    }
    draw_rrect(surface, clip, dpr, xf, &rr, color);
}

/// `FloatRoundedRect::IsRenderable`（容差 1.0001）。
pub(crate) fn renderable([_, _, w, h]: Bounds, radii: Radii) -> bool {
    let r = radii.map(|[a, b]| [a as f32, b as f32]);
    let (w, h) = (w as f32 * 1.0001, h as f32 * 1.0001);
    r[0][0] + r[1][0] <= w
        && r[3][0] + r[2][0] <= w
        && r[0][1] + r[3][1] <= h
        && r[1][1] + r[2][1] <= h
}

/// `kBackgroundBleedClipLayer`：`ClipContouredRect(PixelSnappedContouredBorder, AA)` 后
/// `BeginLayer()`，背景按直角吸附矩形 `FillRect`（`is_rounded_fill` 为假），各边框部分改画
/// 内框的反向填充（快速路径）或跳过外框裁剪（复杂路径），`EndLayer()` 按同一裁剪以 alpha 1
/// 回写。`borders` 为同一外框的边框命令，分色边框带着条带裁剪（CSS px）。
pub(crate) fn box_decoration_clip_layer(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    bg_color: [u8; 4],
    borders: &[BorderDraw],
    opts: BoxPaint,
) {
    let band_xf = opts.xf;
    let (bounds, opts) = local_box(bounds, opts, dpr);
    let (xf, transformed) = (opts.xf, opts.transformed);
    let (w, h) = (surface.width(), surface.height());
    let (cdpr, cxf, cbounds, cradii, _) =
        device_geometry(dpr, xf, bounds, radii, None, transformed);
    let open = opts.device(surface);
    let mut clip = open.clone();
    let outer = sk_rrect(cbounds, cradii);
    if outer.kind == RRectType::Rect || outer.kind == RRectType::Empty {
        clip.clip_rect(
            outer.rect,
            ctm(cdpr, cxf),
            fl_aaa::draw::ClipOp::Intersect,
            true,
        );
    } else {
        clip.clip_rrect(
            &outer,
            ctm(cdpr, cxf),
            fl_aaa::draw::ClipOp::Intersect,
            true,
        );
    }
    let Some(mut layer) = Pixmap::new(w, h) else {
        return;
    };
    // Skia `saveLayer` 的新图层设备有自己的裁剪栈，初始全开：层内绘制不受外框裁剪，
    // 只在 `restore` 时按外框裁剪回写一次（Chrome 158 / 真实 Skia 实测外沿只有一次 AA 覆盖）。
    if clip.is_empty() {
        return;
    }
    if bg_color[3] != 0 {
        draw_rect(&mut layer, &open, cdpr, cxf, sk_rect(cbounds), bg_color);
    }
    for &(band, widths, color) in borders {
        if color[3] == 0 {
            continue;
        }
        let (bdpr, bxf, bb, br, bw) =
            device_geometry(dpr, xf, bounds, radii, Some(widths), transformed);
        let bw = bw.unwrap_or(widths);
        let part = BorderBox {
            bounds: bb,
            radii: br,
            widths: bw,
        };
        match band {
            None => border(
                &mut layer,
                &open,
                bdpr,
                bxf,
                part,
                color,
                color,
                Bleed::ClipLayer,
            ),
            Some((band_bounds, band_radii)) => {
                // 分色边框的条带：先画进子图层，再按条带裁剪合成（同 `push` / `pop`）。
                let Some(mut sub) = Pixmap::new(w, h) else {
                    continue;
                };
                border(
                    &mut sub,
                    &open,
                    bdpr,
                    bxf,
                    part,
                    color,
                    color,
                    Bleed::ClipLayer,
                );
                composite(
                    &mut layer,
                    &sub,
                    dpr,
                    1.,
                    Some((band_bounds, band_radii)),
                    None,
                    band_xf,
                    transformed,
                );
            }
        }
    }
    restore_layer(surface, &layer, 1., &clip);
}

/// 设备（或 CSS）坐标下的一条边框：外框、半径（左上、右上、右下、左下）与上、右、下、左边宽。
#[derive(Clone, Copy, Debug)]
struct BorderBox {
    bounds: Bounds,
    radii: Radii,
    widths: [f64; 4],
}

/// `WebCoreFloatNearlyEqual`：`SkScalarNearlyEqual(ClampNonFiniteToZero(a), ClampNonFiniteToZero(b))`。
fn nearly_equal(a: f32, b: f32) -> bool {
    let fin = |v: f32| if v.is_finite() { v } else { 0. };
    (fin(a) - fin(b)).abs() <= 1. / 4096.
}

/// Blink 的内框半径（`FloatRoundedRect::Radii::Outset(−边宽)`）：每个维度大于 0 才减，结果经
/// `gfx::SizeF` 钳制（不大于 8ε 记 0）。与 `inset_radii`（任一维塌缩则整角归零）不同。
fn blink_inner_radii(radii: [[f32; 2]; 4], [t, r, b, l]: [f32; 4]) -> [[f32; 2]; 4] {
    let trivial = 8. * f32::EPSILON;
    let mut out = radii;
    for (c, d) in out.iter_mut().zip([[l, t], [r, t], [r, b], [l, b]]) {
        for (v, w) in c.iter_mut().zip(d) {
            if *v > 0. {
                let n = *v + -w;
                *v = if n > trivial { n } else { 0. };
            }
        }
    }
    out
}

/// `GraphicsContext::FillDRRect` 的 `IsSimpleDRRect`：四边等宽、每个角外内半径都各向同性且
/// 外半径等于内半径加边宽（或内外都为零）时，可改画描边圆角矩形，返回描边宽度。
/// `outer` / `inner` 为 `gfx::RectF` 的 (x, y, 宽, 高) 与 Blink 原始半径（未经 `SkRRect` 归一化）。
fn simple_drrect_stroke(
    outer: ([f32; 4], [[f32; 2]; 4]),
    inner: ([f32; 4], [[f32; 2]; 4]),
) -> Option<f32> {
    let ([ox, oy, ow, oh], o_radii) = outer;
    let ([ix, iy, iw, ih], i_radii) = inner;
    let (sx, sy) = (ix - ox, iy - oy);
    if !nearly_equal(sx / sy, 1.)
        || !nearly_equal(sx, (ox + ow) - (ix + iw))
        || !nearly_equal(sy, (oy + oh) - (iy + ih))
    {
        return None;
    }
    let simple = |o: [f32; 2], i: [f32; 2]| {
        let zero = |c: [f32; 2]| c[0] == 0. && c[1] == 0.;
        if zero(o) && zero(i) {
            return true;
        }
        nearly_equal(o[0], o[1]) && nearly_equal(i[0], i[1]) && nearly_equal(o[0], i[0] + sx)
    };
    if (0..4).all(|k| simple(o_radii[k], i_radii[k])) {
        Some(sx)
    } else {
        None
    }
}

/// 描边画笔（`GraphicsContext` 的描边状态：平头、斜接、斜接上限 4、抗锯齿）。
fn stroke_paint(width: f32, color: [u8; 4]) -> fl_aaa::draw::Paint {
    fl_aaa::draw::Paint::solid(color, Some(fl_aaa::stroke::StrokeStyle::new(width)))
}

/// 同色实线边框（一条 `box` 命令即 `is_uniform_color_`）。`color` 用于 Blink 录制时的分支判断，
/// `paint_color` 是实际绘制的颜色（cc 折叠图层透明度后的 alpha）；`clip` 为当前光栅裁剪，
/// `bleed` 为 `BackgroundBleedAvoidance`。
#[allow(clippy::too_many_arguments)]
fn border(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    xf: Transform,
    bb: BorderBox,
    color: [u8; 4],
    paint_color: [u8; 4],
    bleed: Bleed,
) {
    let BorderBox {
        bounds,
        radii,
        widths,
    } = bb;
    let [t, r, b, l] = widths;
    let [x, y, w, h] = bounds;
    let outer = sk_rrect(bounds, radii);
    let inner_bounds = [x + l, y + t, w - l - r, h - t - b];
    let inner = sk_rrect(inner_bounds, inset_radii(radii, widths));
    // outer_.IsRounded()
    let rounded = !matches!(outer.kind, RRectType::Rect | RRectType::Empty);
    // PaintBorderFastPath 要求 inner_.IsRenderable()（Blink 半径语义）；否则走复杂路径。
    if !paint_hints::inner_is_renderable(dpr, bounds, radii, widths) {
        border_sides::paint_complex(
            surface,
            clip,
            dpr,
            xf,
            bounds,
            radii,
            widths,
            color,
            bleed.is_clipping(),
        );
        return;
    }
    if widths.iter().all(|&v| v > 0.) {
        if !rounded && t == r && r == b && b == l {
            // 四边等宽的直角实线框 → DrawSolidBorderRect → StrokeRect：中线矩形内缩半个边宽、
            // 描边宽度为边宽。宽高都为正时 drawRect（kStroke → SkScan::AntiFrameRect；越出定点
            // 范围时 draw_rect_as_path → SkStroke）；只有一维为正时画来回折返的闭合路径
            // moveTo(l, t) → lineTo(r, b) → close 并描边；都不为正时不画。
            let half = (t as f32) / 2.;
            let [rx, ry, rw, rh] = [x as f32, y as f32, w as f32, h as f32];
            // gfx::RectF::Outset(−w/2)：宽高减去边宽，不小于 0。
            let (sw, sh) = ((rw - 2. * half).max(0.), (rh - 2. * half).max(0.));
            let (sx, sy) = (rx + half, ry + half);
            let sr = [sx, sy, sx + sw, sy + sh];
            let (valid_w, valid_h) = (sr[2] - sr[0] > 0., sr[3] - sr[1] > 0.);
            let paint = stroke_paint(t as f32, paint_color);
            if valid_w && valid_h {
                // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
                let _ = fl_aaa::draw::draw_rect(surface.data_mut(), clip, sr, &paint, ctm(dpr, xf));
            } else if valid_w || valid_h {
                let mut path = fl_aaa::Path::new();
                path.move_to(sr[0], sr[1]);
                path.line_to(sr[2], sr[3]);
                path.close();
                // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
                let _ = fl_aaa::draw::draw_path(
                    surface.data_mut(),
                    clip,
                    &path,
                    fl_aaa::FillType::WINDING,
                    &paint,
                    ctm(dpr, xf),
                );
            }
            return;
        }
        // 其余四边可见的实线边框 → DrawBleedAdjustedDRRect → FillDRRect：`IsSimpleDRRect` 时
        // 改画 `outer.inset(w/2, w/2)` 的描边圆角矩形（SkStroke），否则 drawDRRect。
        let o_rect = [x as f32, y as f32, (w as f32).max(0.), (h as f32).max(0.)];
        let i_rect = [
            (x + l) as f32,
            (y + t) as f32,
            ((w - l - r) as f32).max(0.),
            ((h - t - b) as f32).max(0.),
        ];
        let o_radii = radii.map(|[u, v]| [u as f32, v as f32]);
        let i_radii = blink_inner_radii(o_radii, widths.map(|v| v as f32));
        if bleed == Bleed::ClipLayer {
            // DrawBleedAdjustedDRRect(kBackgroundBleedClipLayer)：外框已裁在图层上。
            let i = i_rect;
            let inner_blink = RRect::new([i[0], i[1], i[0] + i[2], i[1] + i[3]], i_radii);
            draw_inverse_inner(surface, clip, dpr, xf, &inner_blink, paint_color);
            return;
        }
        if let Some(sw) = simple_drrect_stroke((o_rect, o_radii), (i_rect, i_radii)) {
            let stroke_rr = fl_aaa::stroke::rrect_inset(&outer, sw / 2., sw / 2.);
            // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
            let _ = fl_aaa::draw::draw_rrect(
                surface.data_mut(),
                clip,
                &stroke_rr,
                &stroke_paint(sw, paint_color),
                ctm(dpr, xf),
            );
            return;
        }
        draw_drrect(surface, clip, dpr, xf, &outer, &inner, paint_color);
        return;
    }
    if !rounded {
        if color[3] != 255 {
            // 缺边且半透明：一条非零环绕路径，逐边 AddRect（CalculateSideRect，上、右、下、左）。
            let [ox, oy, or, ob] = outer.rect;
            let sides = [
                (t, [ox, oy, or, oy + t as f32]),
                (r, [or - r as f32, oy, or, ob]),
                (b, [ox, ob - b as f32, or, ob]),
                (l, [ox, oy, ox + l as f32, ob]),
            ];
            let mut path = fl_aaa::Path::new();
            for (width, side) in sides {
                if width > 0. {
                    path.add_rect(side, 0);
                }
            }
            let paint = fl_aaa::draw::Paint::solid(paint_color, None);
            // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
            let _ = fl_aaa::draw::draw_path(
                surface.data_mut(),
                clip,
                &path,
                fl_aaa::FillType::WINDING,
                &paint,
                ctm(dpr, xf),
            );
        } else {
            // 缺边且不透明：复杂路径逐边 PaintSide。同色无样式限制时不做斜接，每条边是一个
            // 完整的 FillRect（drawRect），绘制顺序按 kSidePriority：上、下、右、左。
            let [ox, oy, or, ob] = outer.rect;
            let sides = [
                (t, [ox, oy, or, oy + t as f32]),
                (b, [ox, ob - b as f32, or, ob]),
                (r, [or - r as f32, oy, or, ob]),
                (l, [ox, oy, ox + l as f32, ob]),
            ];
            for (width, side) in sides {
                if width > 0. {
                    draw_rect(surface, clip, dpr, xf, side, paint_color);
                }
            }
        }
        return;
    }
    // 圆角且缺边：BoxBorderPainter 复杂路径——外框 AA 裁剪、裁掉内框，逐边
    // ClipBorderSidePolygon 后 FillRect（border_sides.rs）。
    border_sides::paint_complex(
        surface,
        clip,
        dpr,
        xf,
        bounds,
        radii,
        widths,
        color,
        bleed.is_clipping(),
    );
}

/// 裁剪轮廓的构造尺度与映射到设备坐标的矩阵：轴对齐裁剪直接按 `dpr` 构造轮廓；
/// 带仿射 `[a, b, c, d, e, f]`（CSS px）的裁剪在局部 CSS 坐标构造，整体经仿射再乘 `dpr` 映射。
fn clip_space(dpr: f64, transform: Option<[f64; 6]>) -> (f64, Transform) {
    match transform {
        None => (dpr, Transform::identity()),
        Some([a, b, c, d, e, f]) => {
            let px = |v: f64| (v * dpr) as f32;
            (
                1.,
                Transform::from_row(px(a), px(b), px(c), px(d), px(e), px(f)),
            )
        }
    }
}

/// 一条圆角矩形裁剪的设备矩阵与（吸附后的）几何：轴对齐、未经 frame 端变换映射（`push.transformed`
/// 为假）的裁剪先按 Blink 在 CSS px 里吸附
/// （`ToSnappedClipRect` / `PixelSnappedContouredBorder`），带仿射的裁剪在局部 CSS 坐标里，
/// 由矩阵映射。设备矩阵为 `xf·A_dpr·S(scale)`，`xf` 只乘一次。
fn clip_geometry(
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    transform: Option<[f64; 6]>,
    xf: Transform,
    transformed: bool,
) -> (Transform, Bounds, Radii) {
    let (scale, clip_device) = clip_space(dpr, transform);
    let device = xf.pre_concat(clip_device);
    let (bounds, radii) = if transform.is_none() {
        let (b, r, _) = paint_hints::snapped_geometry(bounds, radii, None, transformed);
        (b, r)
    } else {
        (bounds, radii)
    };
    (ctm(scale, device), bounds, radii)
}

/// `SkPaint::getAlpha()`：`sk_float_round2int(fA · 255)`。
///
/// 对照链路：Blink `EffectPaintPropertyNode::Opacity()`（float）→ `paint_chunks_to_cc_layer.cc`
/// `ConversionContext::StartEffect` 的 `push<cc::SaveLayerAlphaOp>(effect.Opacity())`（float 原样存）
/// → cc `SaveLayerAlphaOp::Raster` 的 `SkPaint::setAlphaf`（夹到 [0, 1]）→ 恢复图层时
/// `SkSpriteBlitter::ChooseL32` / `SkBlitter::Choose` 取 `paint.getAlpha()`。乘法在 f32 里做，
/// `sk_float_round` 再转 double 求 `floor(x + 0.5)`，所以 0.3 → 76.5f → 77（f64 直接舍入得 76）。
fn opacity_to_alpha(opacity: f64) -> u32 {
    let a = (opacity as f32).clamp(0., 1.);
    let x = a * 255.0_f32;
    (f64::from(x) + 0.5).floor() as u32
}

/// `SkAlphaMulInv256`（`src/core/SkColorData.h`）：`prod = 0xFFFF - value·alpha256`，
/// 返回 `(prod + (prod >> 8)) >> 8`，即 `256 - value·alpha256/255` 的定点近似。
fn alpha_mul_inv256(value: u32, alpha256: u32) -> u32 {
    let prod = 0xFFFF_u32.wrapping_sub(value.wrapping_mul(alpha256));
    prod.wrapping_add(prod >> 8) >> 8
}

/// `SkOpts::blit_row_s32a_opaque`（`src/opts/SkBlitRow_opts.h` 的 `SkPMSrcOver_SSE2` /
/// `SkPMSrcOver_AVX2`，标量尾部 `SkPMSrcOver` 结果相同）：逐通道
/// `d' = sat_u8(s + ((d · (256 - sa)) >> 8))`。`_mm_mullo_epi16` 的积不超过 255·256，不会回绕。
pub(crate) fn src_over_s32a(dst: &mut [u8], src: [u8; 4]) {
    let scale = 256 - u32::from(src[3]);
    for c in 0..4 {
        let scaled = ((u32::from(dst[c]) * scale) >> 8) as u8;
        dst[c] = src[c].saturating_add(scaled);
    }
}

/// `blit_row_s32a_blend`（`src/core/SkBlitRow_D32.cpp`，x86 走 `SkBlendARGB32_SSE2`，标量尾部
/// `SkBlendARGB32` 同式）：`S = aa + 1`（`SkAlpha255To256`），`D = SkAlphaMulInv256(sa, S)`，
/// 逐通道（含 A）`d' = ((s·S + d·D) mod 2^16) >> 8`——`_mm_mullo_epi16` / `_mm_add_epi16` 都是
/// 16 位回绕，预乘输入时和不超过 0xFFFF。
fn blend_argb32(dst: &mut [u8], src: [u8; 4], aa: u32) {
    let src_scale = aa + 1;
    let dst_scale = alpha_mul_inv256(u32::from(src[3]), src_scale);
    for c in 0..4 {
        let s = u16::from(src[c]).wrapping_mul(src_scale as u16);
        let d = u16::from(dst[c]).wrapping_mul(dst_scale as u16);
        dst[c] = (s.wrapping_add(d) >> 8) as u8;
    }
}

/// 非 AA 裁剪（BW 区域或 AA 裁剪 `quickContains` 整个图层）下的图层回写：
/// `SkCanvas::internalRestore` → `SkDevice::drawDevice` → `SkBitmapDevice::drawSpecial` →
/// `skcpu::Draw::drawBitmap`（整数平移、`clipHandlesSprite` 成立）→ `SkBlitter::ChooseSprite` →
/// `SkSpriteBlitter::ChooseL32` → `Sprite_D32_S32`。图层设备恒为 `kPremul`，`src.isOpaque()` 为假，
/// 故按整张位图选 proc（不按像素分支）：`alpha < 255` 用 `kGlobalAlpha | kSrcPixelAlpha` →
/// `blit_row_s32a_blend(dst, src, alpha)`；`alpha == 255` 只有 `kSrcPixelAlpha` →
/// `SkOpts::blit_row_s32a_opaque`。
fn layer_over(dst: &mut [u8], src: [u8; 4], a: u32) {
    if a == 255 {
        src_over_s32a(dst, src);
    } else {
        blend_argb32(dst, src, a);
    }
}

/// `clipHandlesSprite`：`clip.isBW() || clip.quickContains(图层矩形)`。Blink 的
/// `SaveLayerAlphaOp` 不带边界，图层边界取保存时的设备裁剪边界，也就是蒙版非零像素的外接矩形；
/// 外接矩形内全为 0xFF 时（BW 矩形裁剪或 AA 裁剪完全包含图层）走精灵路径。
#[cfg(test)]
fn clip_handles_sprite(mask: &[u8], width: usize) -> bool {
    let (mut l, mut t, mut r, mut b) = (usize::MAX, usize::MAX, 0, 0);
    for (i, &m) in mask.iter().enumerate() {
        if m != 0 {
            let (x, y) = (i % width, i / width);
            l = l.min(x);
            t = t.min(y);
            r = r.max(x);
            b = b.max(y);
        }
    }
    if l == usize::MAX {
        return true;
    }
    (t..=b).all(|y| {
        mask[y * width + l..=y * width + r]
            .iter()
            .all(|&m| m == 255)
    })
}

/// 把整幅同尺寸图层（预乘 RGBA）回写到父层，对照 Skia 3279352f 在 Chromium 下的 CPU 路径。
///
/// - 无 AA 裁剪：见 `layer_over`（`Sprite_D32_S32`）。蒙版为 0 的像素在 BW 区域外，不画。
/// - AA 裁剪（`SkRasterClip` 非 BW）且不包含整个图层：`drawBitmap` 落到
///   `drawRect(srcBounds, paintWithShader)`（钳制、最近邻图像着色器）→ `SkScan::FillRect` 经
///   `SkAAClipBlitterWrapper` 包上 `SkAAClipBlitter`。Chromium 定义了
///   `SK_ENABLE_LEGACY_SHADERCONTEXT`，N32 + srcover + 无抖动时 `SkBlitter::UseLegacyBlitter`
///   成立，`SkImageShader::onMakeContext` 给出 `BitmapProcShaderContext`，blitter 是
///   `SkARGB32_Shader_Blitter`（不是光栅管线，没有 lowp/highp、`lerp_1_float`、`scale_1_float`）：
///   1. 着色：`S32_alpha_D32_nofilter_DX` 先把图层透明度并入源，`s' = (s·(alpha+1)) >> 8`
///      （`SkAlphaMulQ`，`fAlphaScale = SkAlpha255To256(paintAlpha)`；alpha 为 255 时
///      `Clamp_S32_opaque_D32_nofilter_DX_shaderproc` 原样取色）。
///   2. 覆盖率：`SkAAClipBlitter::blitH` / `blitRect` 把裁剪行展开成游程交给
///      `blitH` / `blitAntiH`：0 跳过；0xFF 用 `fProc32` = `blit_row_s32a_opaque`（srcover）；
///      其余用 `fProc32Blend` = `blit_row_s32a_blend(dst, s', 覆盖率)`。
#[cfg(test)]
fn blend_layer(surface: &mut Pixmap, child: &Pixmap, alpha: u32, mask: Option<&[u8]>) {
    let width = surface.width() as usize;
    let sprite = match mask {
        None => true,
        Some(m) => clip_handles_sprite(m, width),
    };
    let scale = alpha + 1;
    for (i, (dst, src)) in surface
        .data_mut()
        .chunks_exact_mut(4)
        .zip(child.data().chunks_exact(4))
        .enumerate()
    {
        let src = [src[0], src[1], src[2], src[3]];
        // 全零源在两条路径上都不改目标：S·0 + d·SkAlphaMulInv256(0, S) = d·256，>> 8 得 d；
        // srcover 为 0 + (d·256 >> 8) = d。跳过与 Skia 逐字节等价。
        if src == [0; 4] {
            continue;
        }
        let coverage = mask.map_or(255, |m| m[i]);
        if coverage == 0 {
            continue;
        }
        if sprite {
            layer_over(dst, src, alpha);
            continue;
        }
        let shaded = if alpha == 255 {
            src
        } else {
            src.map(|c| ((u32::from(c) * scale) >> 8) as u8)
        };
        if coverage == 255 {
            src_over_s32a(dst, shaded);
        } else {
            blend_argb32(dst, shaded, u32::from(coverage));
        }
    }
}

/// `GraphicsContext::BeginLayer(opacity)` / `EndLayer` 在任意光栅裁剪下的回写（边框的透明度组）。
/// 仅扫描 `clip.bounds()` 紧包围盒内的像素，避免全视口掩码展开与无效像素遍历。
/// `clipHandlesSprite` 为 `clip.isBW() || quickContains`：BW 区域（无论形状）或无局部覆盖率
/// 掩码的矩形裁剪走精灵路径；AA 局部掩码走逐像素 `blend_argb32` 调制。
pub(crate) fn restore_layer(
    surface: &mut Pixmap,
    child: &Pixmap,
    opacity: f64,
    clip: &fl_aaa::draw::RasterClip,
) {
    if clip.is_empty() || !opacity.is_finite() {
        return;
    }
    let alpha = opacity_to_alpha(opacity);
    if alpha == 0 || surface.width() != child.width() || surface.height() != child.height() {
        return;
    }
    let b = clip.buffer_bounds();
    let sw = surface.width() as usize;
    let sh = surface.height() as usize;
    let x0 = b.l.max(0) as usize;
    let y0 = b.t.max(0) as usize;
    let x1 = (b.r.max(0) as usize).min(sw);
    let y1 = (b.b.max(0) as usize).min(sh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let bw = (b.r - b.l) as usize;
    let mask = clip.mask_slice();
    let dst_data = surface.data_mut();
    let src_data = child.data();
    let scale = alpha + 1;

    if clip.is_bw() || mask.is_none() {
        for y in y0..y1 {
            let row_px = y * sw;
            let m_row = (y as i32 - b.t) as usize * bw;
            for x in x0..x1 {
                if let Some(m) = mask {
                    if m[m_row + (x as i32 - b.l) as usize] == 0 {
                        continue;
                    }
                }
                let off = (row_px + x) * 4;
                let src = [
                    src_data[off],
                    src_data[off + 1],
                    src_data[off + 2],
                    src_data[off + 3],
                ];
                if src == [0; 4] {
                    continue;
                }
                layer_over(&mut dst_data[off..off + 4], src, alpha);
            }
        }
        return;
    }

    let m = mask.expect("已处理 None 分支");
    for y in y0..y1 {
        let row_px = y * sw;
        let m_row = (y as i32 - b.t) as usize * bw;
        for x in x0..x1 {
            let off = (row_px + x) * 4;
            let src = [
                src_data[off],
                src_data[off + 1],
                src_data[off + 2],
                src_data[off + 3],
            ];
            if src == [0; 4] {
                continue;
            }
            let coverage = m[m_row + (x as i32 - b.l) as usize];
            if coverage == 0 {
                continue;
            }
            let shaded = if alpha == 255 {
                src
            } else {
                src.map(|c| ((u32::from(c) * scale) >> 8) as u8)
            };
            if coverage == 255 {
                src_over_s32a(&mut dst_data[off..off + 4], shaded);
            } else {
                blend_argb32(&mut dst_data[off..off + 4], shaded, u32::from(coverage));
            }
        }
    }
}

/// 先合并同一图层内的所有子项，最后只对整个图层应用一次透明度。
///
/// 对照：普通元素的静态 `opacity`（无 will-change / 动画 / 3D）没有直接合成原因，
/// `PaintArtifactCompositor::Layerizer::DecompositeEffect` 把它去合成化，cc 属性树里没有对应
/// EffectNode、也不建 render surface；`PaintChunksToCcLayer` 把它转成 `SaveLayerAlphaOp`，由 cc
/// 分块光栅在 Skia CPU 后端回放。透明度低于 `kMinimumVisibleOpacity`（0.0004f）时
/// `PaintLayerPainter::PaintedOutputInvisible` 整棵子树不画；取整后 alpha 为 0 时
/// `SkCanvas::saveLayer` 因 `nothingToDraw` 改成空裁剪，同样不画。
///
/// 图层始终在设备空间（Skia `saveLayer`）；裁剪轮廓在 `push` 时的局部坐标里：`transform` 给出时
/// 裁剪的圆角矩形位于裁剪自身的局部坐标，经仿射 `[a, b, c, d, e, f]`（CSS px，与 CSS `matrix()`
/// 同序）映射到当前坐标系；`xf` 再把「当前坐标系 CSS px × DPR」映射到设备像素（变换分组的矩阵，
/// 没有分组时为单位矩阵），设备矩阵为 `xf·S(dpr)·A`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn composite(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    opacity: f64,
    clip: Option<(Bounds, Radii)>,
    transform: Option<[f64; 6]>,
    xf: Transform,
    transformed: bool,
) {
    if !opacity.is_finite() || (opacity as f32) < 0.0004_f32 {
        return;
    }
    let alpha = opacity_to_alpha(opacity);
    if alpha == 0 {
        return;
    }
    let same = surface.width() == child.width() && surface.height() == child.height();
    if let Some((bounds, radii)) = clip {
        if !same {
            return;
        }
        let (ts, b, r) = clip_geometry(dpr, bounds, radii, transform, xf, transformed);
        let rr = sk_rrect(b, r);
        if rr.kind == RRectType::Empty {
            return;
        }
        let mut rc = RasterClip::device(surface.width(), surface.height());
        rc.clip_rrect(&rr, ts, fl_aaa::draw::ClipOp::Intersect, true);
        if rc.is_empty() {
            return;
        }
        let full_device = rc.mask_slice().is_none()
            && rc.bounds().l == 0
            && rc.bounds().t == 0
            && rc.bounds().r == surface.width() as i32
            && rc.bounds().b == surface.height() as i32;
        if !(full_device && alpha == 255) {
            restore_layer(surface, child, opacity, &rc);
            return;
        }
    } else if same && alpha < 255 {
        let rc = RasterClip::device(surface.width(), surface.height());
        restore_layer(surface, child, opacity, &rc);
        return;
    }
    let paint = PixmapPaint {
        opacity: opacity.min(1.) as f32,
        ..Default::default()
    };
    surface.draw_pixmap(0, 0, child.as_ref(), &paint, Transform::identity(), None);
}

/// fl-display/2 `push_path`：把视口 CSS px 中的路径映射到设备像素，裁剪子图层后回写
/// （`clipPath(path, doAA)` 后 `saveLayer` / `restore`）。抗锯齿时 `SkAAClip::setPath`
/// （AAA，forceRLE），否则 `SkRegion::setPath`（非抗锯齿 `SkScan::FillPath`）；回写按
/// `restore_layer` 的 BW / AA 两条路径。`xf` 是变换分组的「CSS px × DPR → 设备像素」矩阵，
/// 路径在 `push_path` 时的局部坐标里。
pub(crate) fn composite_path(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    rule: crate::frame::FillRule,
    path: &[crate::frame::PathVerb],
    antialias: bool,
    xf: Transform,
) {
    use crate::frame::{FillRule as Rule, PathVerb};
    let px = |[x, y]: [f64; 2]| ((x * dpr) as f32, (y * dpr) as f32);
    let mut dev = fl_aaa::Path::new();
    for verb in path {
        match *verb {
            PathVerb::Move { to } => {
                let (x, y) = px(to);
                dev.move_to(x, y);
            }
            PathVerb::Line { to } => {
                let (x, y) = px(to);
                dev.line_to(x, y);
            }
            PathVerb::Quad { ctrl, to } => {
                let ((cx, cy), (x, y)) = (px(ctrl), px(to));
                dev.quad_to(cx, cy, x, y);
            }
            PathVerb::Cubic { ctrl: [a, b], to } => {
                let ((ax, ay), (bx, by), (x, y)) = (px(a), px(b), px(to));
                dev.cubic_to(ax, ay, bx, by, x, y);
            }
            PathVerb::Close => dev.close(),
        }
    }
    let fill = match rule {
        Rule::Nonzero => fl_aaa::FillType::WINDING,
        Rule::Evenodd => fl_aaa::FillType::EVEN_ODD,
    };
    let mut clip = RasterClip::device(surface.width(), surface.height());
    clip.clip_path_fill(&dev, fill, xf, fl_aaa::draw::ClipOp::Intersect, antialias);
    restore_layer(surface, child, 1., &clip);
}

/// fl-display/2 `push_outside`：只保留圆角矩形之外的部分（`clipRRect(rrect, kDifference, AA)`
/// 后 `saveLayer` / `restore`）。圆角矩形为空时不裁剪。`transform` 是裁剪自身的仿射（同
/// [`composite`]），`xf` 同 [`composite_path`]；设备矩阵为 `xf·S(dpr)·A`。
pub(crate) fn composite_outside(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    transform: Option<[f64; 6]>,
    xf: Transform,
) {
    let (ts, b, r) = clip_geometry(dpr, bounds, radii, transform, xf, false);
    let rr = sk_rrect(b, r);
    let mut clip = RasterClip::device(surface.width(), surface.height());
    if !rr.is_empty() {
        clip.clip_rrect(&rr, ts, fl_aaa::draw::ClipOp::Difference, true);
    }
    restore_layer(surface, child, 1., &clip);
}

/// fl-display/2 `stroke`：沿圆角矩形轮廓描边，交给 `styled_stroke::stroke_rrect`（`SkDashPathEffect`
/// → `SkStroke` → AAA 填充 / hairline，全部走 aaa 模块）。`xf` 同 [`composite_path`]：在局部坐标
/// 描边后整体变换（描边精度按 `SkStrokeRec::setResScale(matrix)` 随矩阵缩放）。`origin` 为画布
/// 左上角在整帧设备像素中的整数偏移。
#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_round_rect(
    surface: &mut Pixmap,
    origin: [i32; 2],
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    width: f64,
    color: [u8; 4],
    dash: Option<[f64; 2]>,
    round_cap: bool,
    xf: Transform,
) {
    if color[3] == 0 || !width.is_finite() || width <= 0. {
        return;
    }
    let clip = RasterClip::device_at(origin[0], origin[1], surface.width(), surface.height());
    crate::styled_stroke::stroke_rrect(
        surface, &clip, dpr, bounds, radii, width, color, dash, round_cap, xf,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distant_scroll_cells_keep_subpixel_corners() {
        // 超过单精度可逐个表示整数的范围，横竖两个轴分别覆盖正、负向滚动。
        let draw = |offset: [f64; 2]| {
            let mut surface = Pixmap::new(130, 120).unwrap();
            let opts = BoxPaint {
                grid: Some(ScrollGrid {
                    offset,
                    viewport: [130, 120],
                }),
                transformed: true,
                ..BoxPaint::default()
            };
            round_rect_with(
                &mut surface,
                1.25,
                [7.25, 8.625, 54.5, 57.25],
                [[9.25, 13.625]; 4],
                Some([1.5; 4]),
                [78, 32, 148, 173],
                opts,
            );
            surface
        };
        let first = draw([0., 0.]);
        assert!(first.data().iter().any(|&v| v != 0));
        for offset in [
            [104. * 200_000., 0.],
            [-104. * 200_000., 0.],
            [0., 96. * 200_000.],
            [0., -96. * 200_000.],
        ] {
            assert!(draw(offset).data() == first.data(), "{offset:?}");
        }
    }

    #[test]
    fn elliptical_ring_respects_asymmetric_widths() {
        let mut surface = Pixmap::new(40, 40).unwrap();
        round_rect(
            &mut surface,
            2.,
            [2., 2., 16., 16.],
            [[6., 4.]; 4],
            Some([1., 2., 3., 4.]),
            [255, 0, 0, 128],
            Transform::identity(),
        );
        let alpha = |x, y| surface.pixel(x, y).unwrap().alpha();
        assert_eq!(alpha(4, 4), 0);
        assert_eq!(alpha(20, 5), 128);
        assert_eq!(alpha(20, 6), 0);
        assert_eq!(alpha(31, 20), 0);
        assert_eq!(alpha(32, 20), 128);
        assert_eq!(alpha(20, 29), 0);
        assert_eq!(alpha(20, 30), 128);
        assert_eq!(alpha(11, 20), 128);
        assert_eq!(alpha(12, 20), 0);
    }

    #[test]
    fn clipped_group_applies_opacity_once() {
        let mut surface = Pixmap::new(32, 32).unwrap();
        let mut child = surface.clone();
        child.fill(tiny_skia::Color::WHITE);
        round_rect(
            &mut child,
            1.,
            [10., 0., 20., 32.],
            [[0.; 2]; 4],
            None,
            [255, 0, 0, 255],
            Transform::identity(),
        );
        composite(
            &mut surface,
            &child,
            1.,
            0.5,
            Some(([2., 2., 28., 28.], [[10., 10.]; 4])),
            None,
            Transform::identity(),
            false,
        );
        let pixel = |x, y| surface.pixel(x, y).unwrap();
        assert_eq!(pixel(1, 16).alpha(), 0);
        assert_eq!(pixel(2, 2).alpha(), 0);
        assert_eq!(pixel(16, 16).green(), 0);
        assert_eq!(pixel(6, 16).green(), pixel(16, 16).alpha());
        assert!((127..=128).contains(&pixel(16, 16).alpha()));
        assert!(surface
            .pixels()
            .iter()
            .any(|p| (1..127).contains(&p.alpha())));
    }

    #[test]
    fn group_opacity_matches_premultiplied_source_over() {
        let mut surface = Pixmap::new(2, 1).unwrap();
        let mut child = surface.clone();
        surface
            .data_mut()
            .copy_from_slice(&[86, 58, 126, 255, 0, 0, 0, 0]);
        child
            .data_mut()
            .copy_from_slice(&[187, 61, 30, 255, 0, 0, 128, 128]);
        composite(
            &mut surface,
            &child,
            1.,
            0.5,
            None,
            None,
            Transform::identity(),
            false,
        );
        assert_eq!(surface.data(), &[136, 59, 77, 255, 0, 0, 64, 64]);
    }

    /// 参考端（Chrome 158，设备模拟 DPR 1.5，`<div>` 7×8、`border: 1px solid #111`）：Blink 在
    /// zoom 1 的 CSS px 里吸附与取整边宽，DPR 只是 CTM 缩放，所以外框 (0, 0, 10.5, 12)、边宽
    /// 1.5 设备像素，右、下外沿与内沿都落在半像素上（`StrokeRect` 中线描边）。期望值是 Chrome 截图
    /// 第 4 行 / 第 4 列的红色通道。
    #[test]
    fn fractional_dpr_scales_css_snapped_box_edges() {
        let mut canvas = Pixmap::new(12, 12).unwrap();
        canvas.fill(tiny_skia::Color::WHITE);
        round_rect(
            &mut canvas,
            1.5,
            [0., 0., 7., 8.],
            [[0.; 2]; 4],
            Some([1.; 4]),
            [17, 17, 17, 255],
            Transform::identity(),
        );
        let row: Vec<u8> = (0..12).map(|x| canvas.pixel(x, 4).unwrap().red()).collect();
        let column: Vec<u8> = (0..12).map(|y| canvas.pixel(4, y).unwrap().red()).collect();
        assert_eq!(
            row,
            [17, 135, 255, 255, 255, 255, 255, 255, 255, 17, 135, 255]
        );
        assert_eq!(
            column,
            [17, 135, 255, 255, 255, 255, 255, 255, 255, 255, 136, 17]
        );
    }

    /// `draw_drrect`（`SkCanvas::drawDRRect` 的移植：奇偶环、抗锯齿）与真实 Skia 逐像素对照。
    /// 几何取半像素的分数 DPR 环（外框 (0, 0, 10.5, 12)、内框 (1.5, 1.5, 9, 10.5)）。等宽直角的
    /// 盒命令经 `round_rect` 走 `StrokeRect`（见 `fractional_dpr_scales_css_snapped_box_edges`），
    /// 所以这里直接对照 drawDRRect 本身。
    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn fractional_dpr_ring_matches_skia() {
        use skia_safe::{
            surfaces, AlphaType, Color, ColorType, ImageInfo, Paint, RRect as SkRRect, Rect,
        };
        let mut canvas = Pixmap::new(12, 12).unwrap();
        canvas.fill(tiny_skia::Color::WHITE);
        let device = RasterClip::device(12, 12);
        let outer = RRect::new([0., 0., 10.5, 12.], [[0.; 2]; 4]);
        let inner = RRect::new([1.5, 1.5, 9., 10.5], [[0.; 2]; 4]);
        draw_drrect(
            &mut canvas,
            &device,
            1.,
            Transform::identity(),
            &outer,
            &inner,
            [17, 17, 17, 255],
        );
        // 画布必须是 N32（Windows 上为 BGRA）：Skia 只在 N32 目标上选 `SkARGB32_*_Blitter`，
        // 其他颜色类型走光栅管线，混合舍入不同。读回时再转成 RGBA。
        let n32 = ImageInfo::new_n32((12, 12), AlphaType::Premul, None);
        let mut surface = surfaces::raster(&n32, None, None).unwrap();
        let info = ImageInfo::new((12, 12), ColorType::RGBA8888, AlphaType::Premul, None);
        let sk = surface.canvas();
        sk.clear(Color::WHITE);
        let mut paint = Paint::default();
        paint
            .set_anti_alias(true)
            .set_color(Color::from_rgb(17, 17, 17));
        sk.draw_drrect(
            SkRRect::new_rect(Rect::new(0., 0., 10.5, 12.)),
            SkRRect::new_rect(Rect::new(1.5, 1.5, 9., 10.5)),
            &paint,
        );
        let mut skia = vec![0_u8; 12 * 12 * 4];
        assert!(sk.read_pixels(&info, &mut skia, 48, (0, 0)));
        assert_eq!(canvas.data(), &skia[..]);
    }

    #[test]
    fn background_and_complex_border_share_the_snapped_outer_rect() {
        // 同一外框的背景（快速路径）与圆角缺边边框（复杂路径）在 DPR 1.5 下的外沿一致：
        // 两者都从 ToPixelSnappedRect 出发，背景右缘像素与边框右缘像素同列。
        let mut bg = Pixmap::new(20, 20).unwrap();
        let mut border = Pixmap::new(20, 20).unwrap();
        let rect = [1., 1., 9., 9.];
        let radii = [[2.; 2]; 4];
        round_rect(
            &mut bg,
            1.5,
            rect,
            radii,
            None,
            [0, 0, 0, 255],
            Transform::identity(),
        );
        round_rect(
            &mut border,
            1.5,
            rect,
            radii,
            Some([0., 2., 0., 0.]),
            [0, 0, 0, 255],
            Transform::identity(),
        );
        let last_col = |p: &Pixmap| (0..20).rev().find(|&x| p.pixel(x, 8).unwrap().alpha() > 0);
        assert_eq!(last_col(&bg), last_col(&border));
        // 吸附后右缘为整像素：最右一列完全覆盖。
        let x = last_col(&bg).unwrap();
        assert_eq!(bg.pixel(x, 8).unwrap().alpha(), 255);
    }

    #[test]
    fn folded_alpha_follows_sk_color4f_rounding() {
        // a = 255/255 · 0.5 = 0.5 → 0.5 · 255 + 0.5 = 128；a = 128/255 · 0.3 → 38.4 + 0.5 → 38。
        assert_eq!(fold_color([1, 2, 3, 255], Some(0.5)), [1, 2, 3, 128]);
        assert_eq!(fold_color([1, 2, 3, 128], Some(0.3)), [1, 2, 3, 38]);
        assert_eq!(fold_color([1, 2, 3, 77], None), [1, 2, 3, 77]);
        assert_eq!(fold_color([1, 2, 3, 77], Some(1.)), [1, 2, 3, 77]);
    }

    #[test]
    fn shrink_background_stays_inside_the_border() {
        // ShrinkBackground：背景内缩半个边宽，外沿的抗锯齿只来自边框。
        let mut plain = Pixmap::new(24, 24).unwrap();
        let mut shrunk = Pixmap::new(24, 24).unwrap();
        let rect = [2., 2., 20., 20.];
        let radii = [[6.; 2]; 4];
        round_rect(
            &mut plain,
            1.,
            rect,
            radii,
            None,
            [255, 0, 0, 255],
            Transform::identity(),
        );
        shrunk_background(
            &mut shrunk,
            1.,
            rect,
            radii,
            [4.; 4],
            0.5,
            [255, 0, 0, 255],
            BoxPaint::default(),
        );
        // 外框左上角弧外附近：内缩后的背景不再覆盖。
        assert!(plain.pixel(3, 6).unwrap().alpha() > 0);
        assert_eq!(shrunk.pixel(3, 6).unwrap().alpha(), 0);
        // 内部仍然铺满。
        assert_eq!(shrunk.pixel(12, 12).unwrap().alpha(), 255);
    }

    #[test]
    fn clip_layer_paints_background_and_border_under_one_outer_clip() {
        // 半透明圆角边框：外框 AA 裁剪 + 图层，背景按直角矩形填充、边框画内框的反向填充。
        let mut s = Pixmap::new(30, 30).unwrap();
        s.fill(tiny_skia::Color::WHITE);
        let rect = [2., 2., 24., 24.];
        let radii = [[8.; 2]; 4];
        box_decoration_clip_layer(
            &mut s,
            1.,
            rect,
            radii,
            [0, 0, 255, 255],
            &[(None, [3.; 4], [255, 0, 0, 128])],
            BoxPaint::default(),
        );
        let px = |x, y| s.pixel(x, y).unwrap();
        // 外框之外（左上角弧外）保持白色。
        assert_eq!(px(2, 2).red(), 255);
        assert_eq!(px(2, 2).blue(), 255);
        assert_eq!(px(2, 2).green(), 255);
        // 内部只有背景。
        assert_eq!(px(14, 14).blue(), 255);
        assert_eq!(px(14, 14).red(), 0);
        // 边框带：半透明红压在蓝色背景上（背景没有从边框外沿渗出）。
        let band = px(14, 3);
        assert!(band.red() > 0 && band.blue() > 0 && band.green() == 0);
    }

    #[test]
    fn empty_clip_is_not_an_unclipped_draw() {
        let mut surface = Pixmap::new(4, 4).unwrap();
        let mut child = surface.clone();
        child.fill(tiny_skia::Color::WHITE);
        composite(
            &mut surface,
            &child,
            1.,
            1.,
            Some(([0., 0., 0., 4.], [[0.; 2]; 4])),
            None,
            Transform::identity(),
            false,
        );
        composite(
            &mut surface,
            &child,
            1.,
            0.,
            None,
            None,
            Transform::identity(),
            false,
        );
        assert!(surface.pixels().iter().all(|p| p.alpha() == 0));
        composite(
            &mut surface,
            &child,
            1.,
            1.,
            None,
            None,
            Transform::identity(),
            false,
        );
        assert_eq!(surface.data(), child.data());
    }

    #[test]
    fn opacity_rounds_like_sk_paint_get_alpha() {
        // getAlpha = floor(double(f32(opacity) · 255f) + 0.5)：
        // f32(0.3)·255 = 76.50000304 → 就近到 f32 的 76.5 → 77；f64 的 0.3·255 = 76.4999… 会得 76。
        assert_eq!(opacity_to_alpha(0.3), 77);
        // f32(0.7)·255 同样落到 178.5f → 179。
        assert_eq!(opacity_to_alpha(0.7), 179);
        // 0.5·255 = 127.5 → 128；0.15·255 = 38.25 → 38；越界夹到 [0, 255]。
        assert_eq!(opacity_to_alpha(0.5), 128);
        assert_eq!(opacity_to_alpha(0.15), 38);
        assert_eq!(opacity_to_alpha(2.), 255);
        assert_eq!(opacity_to_alpha(-1.), 0);
    }

    #[test]
    fn sprite_restore_uses_blend_argb32_for_every_pixel() {
        // Sprite_D32_S32，alpha = 128 → blit_row_s32a_blend：S = 129。
        // 像素 0：s = [60,30,0,120]，d = [10,20,30,40]。
        //   D = SkAlphaMulInv256(120, 129)：prod = 65535 - 15480 = 50055，
        //   (50055 + 195) >> 8 = 50250 >> 8 = 196。
        //   r = (60·129 + 10·196) >> 8 = (7740 + 1960) >> 8 = 9700 >> 8 = 37
        //   g = (30·129 + 20·196) >> 8 = (3870 + 3920) >> 8 = 7790 >> 8 = 30
        //   b = (0 + 30·196) >> 8 = 5880 >> 8 = 22
        //   a = (120·129 + 40·196) >> 8 = (15480 + 7840) >> 8 = 23320 >> 8 = 91
        //   （旧实现的精确除法得 [38,30,23,91]。）
        // 像素 1：不透明源压半透明目标，s = [200,100,50,255]，d = [0,0,80,80]。
        //   D = SkAlphaMulInv256(255, 129)：prod = 65535 - 32895 = 32640，
        //   (32640 + 127) >> 8 = 127。
        //   r = 25800 >> 8 = 100；g = 12900 >> 8 = 50；
        //   b = (6450 + 80·127) >> 8 = 16610 >> 8 = 64；a = (32895 + 10160) >> 8 = 43055 >> 8 = 168。
        //   （旧实现在目标不透明时才走 256 定点分支，这里走了精确除法得 b = 65。）
        let mut surface = Pixmap::new(2, 1).unwrap();
        let mut child = surface.clone();
        surface
            .data_mut()
            .copy_from_slice(&[10, 20, 30, 40, 0, 0, 80, 80]);
        child
            .data_mut()
            .copy_from_slice(&[60, 30, 0, 120, 200, 100, 50, 255]);
        composite(
            &mut surface,
            &child,
            1.,
            0.5,
            None,
            None,
            Transform::identity(),
            false,
        );
        assert_eq!(surface.data(), &[37, 30, 22, 91, 100, 50, 64, 168]);
    }

    #[test]
    fn aa_clip_restore_scales_source_then_blends_by_coverage() {
        // AA 裁剪不包含图层 → SkARGB32_Shader_Blitter。图层不透明蓝 s = [0,0,255,255]，
        // alpha = 128，目标白色。
        // 着色：s' = SkAlphaMulQ(s, 129) → 255·129 >> 8 = 32895 >> 8 = 128，s' = [0,0,128,128]。
        // 覆盖率 255（blit_row_s32a_opaque）：scale = 256 - 128 = 128，
        //   r = g = 0 + (255·128 >> 8) = 32640 >> 8 = 127；b = a = 128 + 127 = 255。
        // 覆盖率 100（blit_row_s32a_blend）：S = 101，
        //   D = SkAlphaMulInv256(128, 101)：prod = 65535 - 12928 = 52607，(52607 + 205) >> 8 = 206；
        //   r = g = 255·206 >> 8 = 52530 >> 8 = 205；b = a = (128·101 + 52530) >> 8 = 65458 >> 8 = 255。
        // 覆盖率 0：不变。
        let mut surface = Pixmap::new(3, 1).unwrap();
        surface.fill(tiny_skia::Color::WHITE);
        let mut child = Pixmap::new(3, 1).unwrap();
        child.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        blend_layer(&mut surface, &child, 128, Some(&[255, 100, 0][..]));
        assert_eq!(
            surface.data(),
            &[127, 127, 255, 255, 205, 205, 255, 255, 255, 255, 255, 255]
        );
    }

    #[test]
    fn fully_covered_mask_takes_the_sprite_path() {
        // 蒙版外接矩形内全为 0xFF（BW 裁剪）→ clipHandlesSprite → Sprite_D32_S32：
        // 与 aa_clip_restore_scales_source_then_blends_by_coverage 同样的源与目标，
        // 但走 blit_row_s32a_blend(alpha = 128)：S = 129，D = SkAlphaMulInv256(255, 129) = 127，
        //   r = g = 255·127 >> 8 = 32385 >> 8 = 126；b = a = (255·129 + 255·127) >> 8 = 65280 >> 8 = 255。
        // 蒙版为 0 的像素在 BW 区域外，不变。
        let mut surface = Pixmap::new(3, 1).unwrap();
        surface.fill(tiny_skia::Color::WHITE);
        let mut child = Pixmap::new(3, 1).unwrap();
        child.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        blend_layer(&mut surface, &child, 128, Some(&[255, 255, 0][..]));
        assert_eq!(
            surface.data(),
            &[126, 126, 255, 255, 126, 126, 255, 255, 255, 255, 255, 255]
        );
    }
}
