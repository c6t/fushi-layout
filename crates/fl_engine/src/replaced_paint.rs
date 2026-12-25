//! 替换元素内容与 border-image 的几何和绘制命令。样式解析在 `image_style.rs`；
//! 背景图片层（渐变与 url）的几何与绘制统一在 `background_layers.rs`。
//!
//! - 替换元素：CSS Images 3 §5.5 的 object-fit / object-position 求出对象矩形，再按 Blink
//!   `ImagePainter::PaintIntoRect` 处理溢出：位图不加裁剪层，而是把目标收缩到对齐后的内容盒、
//!   按比例缩小源矩形；SVG 保持矢量，外加内容盒裁剪。
//! - border-image：CSS Backgrounds 3 §6 与 Blink `NinePieceImageGrid` / `NinePieceImagePainter`，
//!   九宫格在设备像素整数网格上求宽度，四边与中间按 stretch / repeat / round / space 平铺。

use crate::fragments::Rect;
use crate::frame::{Clip, Command, Scene};
use crate::images::Intrinsic;
use crate::style::gradient::layers::RepeatStyle;
use crate::style::image_style::{
    BorderImageOutset, BorderImageWidth, ImageStyle, ObjectFit, SliceValue,
};
use crate::style::ComputedStyle;

fn is_svg(src: &str) -> bool {
    src.get(..18)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml"))
}

fn is_data_image(src: &str) -> bool {
    src.get(..11)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/"))
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

fn contains(outer: Rect, inner: Rect) -> bool {
    const EPS: f64 = 1. / 128.;
    inner.x >= outer.x - EPS
        && inner.y >= outer.y - EPS
        && inner.x + inner.width <= outer.x + outer.width + EPS
        && inner.y + inner.height <= outer.y + outer.height + EPS
}

/// 把 `part`（位于 `from` 内）按比例映射到 `to` 的坐标中。
fn map_rect(part: Rect, from: Rect, to: Rect) -> Rect {
    let sx = to.width / from.width;
    let sy = to.height / from.height;
    Rect {
        x: to.x + (part.x - from.x) * sx,
        y: to.y + (part.y - from.y) * sy,
        width: part.width * sx,
        height: part.height * sy,
    }
}

// ---------------------------------------------------------------- object-fit

/// CSS Images 3 §5.5：按 object-fit 求具体对象尺寸，再按 object-position 定位。
pub(crate) fn object_rect(content: Rect, natural: &Intrinsic, style: &ImageStyle) -> Rect {
    let [nw, nh] = natural.size();
    let ratio = natural.ratio.filter(|r| r.is_finite() && *r > 0.);
    let (cw, ch) = (content.width, content.height);
    let constrain = |cover: bool| -> (f64, f64) {
        match ratio {
            Some(r) => {
                let by_width = (cw, cw / r);
                let by_height = (ch * r, ch);
                let pick_width = if cover { cw / r >= ch } else { cw / r <= ch };
                if pick_width {
                    by_width
                } else {
                    by_height
                }
            }
            None => (cw, ch),
        }
    };
    // 不指定尺寸时的默认尺寸算法：缺失的维度由比例或内容盒补全。
    let natural_size = || -> (f64, f64) {
        match (nw, nh, ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (None, None, Some(_)) => constrain(false),
            (w, h, None) => (w.unwrap_or(cw), h.unwrap_or(ch)),
        }
    };
    let (w, h) = match style.fit {
        ObjectFit::Fill => (cw, ch),
        ObjectFit::Contain => constrain(false),
        ObjectFit::Cover => constrain(true),
        ObjectFit::None => natural_size(),
        ObjectFit::ScaleDown => {
            let (a, b) = natural_size();
            let (c, d) = constrain(false);
            if a * b <= c * d {
                (a, b)
            } else {
                (c, d)
            }
        }
    };
    let p = style.object_position();
    Rect {
        x: content.x + p.x.resolve(cw - w),
        y: content.y + p.y.resolve(ch - h),
        width: w,
        height: h,
    }
}

/// `img` / `video poster` 的绘制。返回是否生成了命令。
pub(crate) fn paint_replaced_image(
    scene: &mut Scene,
    src: &str,
    content: Rect,
    natural: &Intrinsic,
    style: &ImageStyle,
    transformed: bool,
) -> bool {
    if !(is_data_image(src) && content.width > 0. && content.height > 0.) {
        return false;
    }
    let object = object_rect(content, natural, style);
    if !(object.width > 0. && object.height > 0.) {
        return false;
    }
    let snap = |r: Rect| {
        if transformed {
            r
        } else {
            crate::frame::snapped(r, 1.)
        }
    };
    if is_svg(src) {
        // 矢量内容保持在对象矩形中绘制，溢出部分由内容盒裁剪。
        let dst = snap(object);
        let adapted = if transformed {
            None
        } else {
            crate::images::replaced_svg(src, [object.width, object.height], [dst.width, dst.height])
        };
        let image = adapted.as_deref().unwrap_or(src);
        let clip = !contains(content, object);
        if clip {
            scene.commands.push(Command::Push {
                opacity: 1.,
                clip: Some(Clip {
                    rect: snap(content),
                    radii: [[0.; 2]; 4],
                    transform: None,
                }),
                fold: false,
                transformed: false,
            });
        }
        scene.replaced_svg(image, dst);
        if clip {
            scene.commands.push(Command::Pop);
        }
        return true;
    }
    // 位图：源矩形使用图片像素坐标。
    let Some([Some(iw), Some(ih)]) = Intrinsic::of_url(src).map(|i| i.size()) else {
        return false;
    };
    let full = Rect {
        x: 0.,
        y: 0.,
        width: iw,
        height: ih,
    };
    let mut dest = snap(object);
    let mut source = None;
    if !contains(content, object) {
        let Some(visible) = intersect(snap(content), dest) else {
            return true;
        };
        source = Some(map_rect(visible, dest, full));
        dest = visible;
    }
    scene.image_rect(src, dest, source, style.rendering);
    true
}

// ---------------------------------------------------------------- border-image

/// Blink `LayoutUnit(float)`：乘 64 后向零截断（饱和到 int 范围）。
fn layout_unit_trunc(v: f32) -> f32 {
    let raw = (v * 64.).clamp(i32::MIN as f32, i32::MAX as f32);
    if raw.is_nan() {
        0.
    } else {
        raw.trunc() / 64.
    }
}

/// Blink `SnapEdgeWidths` 的单轴：两侧宽度之和与（整数）区尺寸相差不超过 1/64 时，
/// 前一侧 `LayoutUnit::Round`、后一侧取补足；否则两侧各自 `Floor`。
fn snap_edge_pair(a: f32, b: f32, extent: f64) -> (f64, f64) {
    let extent = extent.round();
    if extent - f64::from(a + b) <= 1. / 64. {
        let first = (f64::from(a) + 0.5).floor();
        (first, extent - first)
    } else {
        (f64::from(a).floor(), f64::from(b).floor())
    }
}

/// Blink `LayoutUnit::FromFloatRound`：乘 64 后 roundf（半数远离零）。
fn layout_unit_round(v: f32) -> f32 {
    let raw = (v * 64.).clamp(i32::MIN as f32, i32::MAX as f32);
    if raw.is_nan() {
        0.
    } else {
        raw.round() / 64.
    }
}

/// Blink `NinePieceImagePainter::ComputeTileParameters` 的单轴结果：
/// (块尺寸, 首块相对目标起点的偏移, 间隙)。None 表示该块不绘制（space 放不下一块）。
fn tile_parameters(rule: RepeatStyle, dst: f64, tile: f64) -> Option<(f64, f64, f64)> {
    if tile.is_nan() || tile <= 0. {
        return None;
    }
    match rule {
        RepeatStyle::Stretch => Some((dst, 0., 0.)),
        RepeatStyle::Repeat => Some((tile, (dst - tile) / 2., 0.)),
        RepeatStyle::Round => {
            let n = (dst / tile).round().max(1.);
            Some((dst / n, 0., 0.))
        }
        RepeatStyle::Space | RepeatStyle::NoRepeat => {
            let n = (dst / tile).floor();
            if n < 1. {
                return None;
            }
            let space = (dst - n * tile) / (n + 1.);
            Some((tile, space, space))
        }
    }
}

// 零宽切片没有缩放比例，交给对边或默认缩放处理。
fn border_slice_ratio(dst: f64, src: f64) -> Option<f64> {
    if dst > 0. && src > 0. {
        Some(dst / src)
    } else {
        None
    }
}

/// 绘制 border-image。返回 true 表示已绘制，调用方不再画普通边框。
///
/// 九宫格照 Blink `NinePieceImageGrid` 在缩放后的局部布局单位（CSS px × 设备缩放）里计算：
/// 边框图片区按 `ToPixelSnappedRect` 对齐；切片经 `LayoutUnit::FromFloatRound` 取到 1/64；
/// 宽度为 `LayoutUnit`（1/64 截断），按比例缩小后由 `SnapEdgeWidths` 取整到整数像素。
/// 变换只作用于绘制结果，局部坐标里的取整与无变换时相同，所以 `_transformed` 不影响计算。
pub(crate) fn paint_border_image(
    scene: &mut Scene,
    style: &ComputedStyle,
    border_box: Rect,
    _transformed: bool,
) -> bool {
    let bi = &style.image.border_image;
    let Some(value) = bi.source.as_ref() else {
        return false;
    };
    let dpr = scene.dpr();
    let Some(image) = value.resolve(dpr) else {
        return false;
    };
    let bw = style.border_width;
    // 外扩：数字乘以对应边框宽度。
    let out: [f64; 4] = std::array::from_fn(|i| match bi.outset[i] {
        BorderImageOutset::Number(n) => n * bw[i],
        BorderImageOutset::Length(l) => l,
    });
    let area_css = Rect {
        x: border_box.x - out[3],
        y: border_box.y - out[0],
        width: border_box.width + out[1] + out[3],
        height: border_box.height + out[0] + out[2],
    };
    // 九宫格在缩放后的整数像素网格上计算（Blink 的布局单位已含设备缩放）。
    let zoom = dpr;
    let scale = dpr;
    let area = {
        let s = crate::frame::snapped(area_css, dpr);
        Rect {
            x: s.x * dpr,
            y: s.y * dpr,
            width: s.width * dpr,
            height: s.height * dpr,
        }
    };
    if !(area.width > 0. && area.height > 0.) {
        return false;
    }
    // SVG 没有自然尺寸时以边框图片区为具体尺寸。
    let svg = image.svg;
    let natural = [
        image.natural[0].or_else(|| image.ratio.zip(image.natural[1]).map(|(r, h)| h * r)),
        image.natural[1].or_else(|| image.ratio.zip(image.natural[0]).map(|(r, w)| w / r)),
    ];
    let concrete = [
        natural[0].unwrap_or(area_css.width),
        natural[1].unwrap_or(area_css.height),
    ];
    let (url, size) = if svg {
        match crate::images::sized_svg(&image.url, concrete) {
            Some(u) => (u, concrete),
            None => return false,
        }
    } else {
        (image.url.clone(), image.pixels)
    };
    let [iw, ih] = size;
    if !(iw > 0. && ih > 0.) {
        return false;
    }
    // Blink 的「图片局部单位」：位图为像素，SVG 为缩放后的 px。`local` 为每个本地图片单位
    // （位图像素 / SVG 的 CSS px）对应的局部单位数；`slice_scale` 为图片尺寸 ÷ 未缩放尺寸
    // （位图即密度，SVG 即缩放）。
    let local = if svg { zoom } else { 1. };
    let slice_scale = if svg {
        [zoom, zoom]
    } else {
        [iw / concrete[0], ih / concrete[1]]
    };
    // ComputeEdgeSlice：数字乘 slice_scale，百分比相对图片尺寸（float），夹到图片内，
    // 再经 LayoutUnit::FromFloatRound 取到 1/64（不是取整到整数像素）。
    let slice_local: [f64; 4] = std::array::from_fn(|i| {
        let axis = if i % 2 == 0 { 1 } else { 0 };
        let maximum = (size[axis] * local) as f32;
        let resolved = match bi.slice[i] {
            SliceValue::Number(n) => n as f32 * slice_scale[axis] as f32,
            SliceValue::Percent(p) => maximum * p as f32 / 100.,
        };
        f64::from(layout_unit_round(resolved.min(maximum).max(0.)))
    });
    let slice = slice_local.map(|v| v / local);
    // ComputeEdgeWidth（缩放后单位，LayoutUnit 截断）：数字乘以整数边框宽度，
    // auto 取切片 × zoom ÷ slice_scale，长度相对对齐后的边框图片区。
    let resolved: [f32; 4] = std::array::from_fn(|i| {
        let axis = if i % 2 == 0 { 1 } else { 0 };
        let extent = if axis == 1 { area.height } else { area.width };
        let border_side = (bw[i] * zoom).trunc();
        let v = match &bi.width[i] {
            BorderImageWidth::Number(n) => n * border_side,
            BorderImageWidth::Length(l) => l.resolve(Some(extent / zoom)) * zoom,
            BorderImageWidth::Auto => {
                f64::from(slice_local[i] as f32 * (zoom / slice_scale[axis]) as f32)
            }
        };
        layout_unit_trunc(v as f32)
    });
    let [mut wt, mut wr, mut wb, mut wl] = resolved;
    // 总宽超出边框图片区时按 f = min(区宽 / 左右和, 区高 / 上下和) 缩小（float）。
    let f = (area.width as f32 / (wl + wr)).min(area.height as f32 / (wt + wb));
    if f < 1. {
        [wt, wr, wb, wl] = [wt, wr, wb, wl].map(|w| layout_unit_trunc(w * f));
    }
    let (wl, wr) = snap_edge_pair(wl, wr, area.width);
    let (wt, wb) = snap_edge_pair(wt, wb, area.height);
    let [st, sr, sb, sl] = slice;
    let to_css = |r: Rect| Rect {
        x: r.x / scale,
        y: r.y / scale,
        width: r.width / scale,
        height: r.height / scale,
    };
    // 九宫格边界：源（本地图片单位）与目标（缩放后单位）。
    let sx = [0., sl, iw - sr, iw];
    let sy = [0., st, ih - sb, ih];
    let dx = [
        area.x,
        area.x + wl,
        area.x + area.width - wr,
        area.x + area.width,
    ];
    let dy = [
        area.y,
        area.y + wt,
        area.y + area.height - wb,
        area.y + area.height,
    ];
    // 中间块的缩放：水平取上边（缺失时取下边）的比例，垂直取左边（缺失时取右边）的比例；
    // 都没有时 Blink 用 zoom（每个图片局部单位放大 zoom 倍），换算到本地单位再乘 local。
    let middle_x = border_slice_ratio(wt, st).or_else(|| border_slice_ratio(wb, sb));
    let middle_y = border_slice_ratio(wl, sl).or_else(|| border_slice_ratio(wr, sr));
    let rendering = style.image.rendering;
    for row in 0..3 {
        for col in 0..3 {
            if row == 1 && col == 1 && !bi.fill {
                continue;
            }
            let src = Rect {
                x: sx[col],
                y: sy[row],
                width: sx[col + 1] - sx[col],
                height: sy[row + 1] - sy[row],
            };
            let dst = Rect {
                x: dx[col],
                y: dy[row],
                width: dx[col + 1] - dx[col],
                height: dy[row + 1] - dy[row],
            };
            if !(src.width > 0. && src.height > 0. && dst.width > 0. && dst.height > 0.) {
                continue;
            }
            // 每块的缩放比例与平铺规则：角块拉伸；上下边水平按规则、垂直拉伸；左右边相反。
            let (rule_x, rule_y, scale_x, scale_y) = match (row, col) {
                (1, 1) => {
                    let kx = middle_x.unwrap_or(zoom * local);
                    let ky = middle_y.unwrap_or(zoom * local);
                    (bi.repeat[0], bi.repeat[1], kx, ky)
                }
                (0 | 2, 1) => {
                    let k = dst.height / src.height;
                    (bi.repeat[0], RepeatStyle::Stretch, k, k)
                }
                (1, 0 | 2) => {
                    let k = dst.width / src.width;
                    (RepeatStyle::Stretch, bi.repeat[1], k, k)
                }
                _ => (RepeatStyle::Stretch, RepeatStyle::Stretch, 1., 1.),
            };
            let source = Some(src);
            if rule_x == RepeatStyle::Stretch && rule_y == RepeatStyle::Stretch {
                scene.image_rect(&url, to_css(dst), source, rendering);
                continue;
            }
            let Some((tw, ox, gx)) = tile_parameters(rule_x, dst.width, src.width * scale_x) else {
                continue;
            };
            let Some((th, oy, gy)) = tile_parameters(rule_y, dst.height, src.height * scale_y)
            else {
                continue;
            };
            let tile = Rect {
                x: dst.x + ox,
                y: dst.y + oy,
                width: tw,
                height: th,
            };
            scene.image_pattern(
                &url,
                to_css(dst),
                to_css(tile),
                [gx / scale, gy / scale],
                source,
                rendering,
            );
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_image_needs_two_positive_lengths_for_scaling() {
        assert_eq!(border_slice_ratio(9., 6.), Some(1.5));
        for absent in [0., -2., f64::NAN] {
            assert_eq!(border_slice_ratio(absent, 6.), None);
            assert_eq!(border_slice_ratio(9., absent), None);
        }
    }

    #[test]
    fn border_image_grid_rounding_follows_nine_piece_image_grid() {
        // 切片取到 1/64 而不是整数像素：10.3 → 659/64。
        assert_eq!(layout_unit_round(10.3), 659. / 64.);
        // LayoutUnit(float) 向零截断：1.999 → 127/64。
        assert_eq!(layout_unit_trunc(1.999), 127. / 64.);
        // 两侧 12.5 + 7.5 恰好铺满 20：左侧四舍五入为 13，右侧补足 7。
        assert_eq!(snap_edge_pair(12.5, 7.5, 20.), (13., 7.));
        // 未铺满时各自向下取整。
        assert_eq!(snap_edge_pair(12.5, 6.75, 20.), (12., 6.));
    }

    #[test]
    fn border_image_tile_rules() {
        assert_eq!(
            tile_parameters(RepeatStyle::Stretch, 30., 10.),
            Some((30., 0., 0.))
        );
        assert_eq!(
            tile_parameters(RepeatStyle::Repeat, 30., 8.),
            Some((8., 11., 0.))
        );
        assert_eq!(
            tile_parameters(RepeatStyle::Round, 30., 8.),
            Some((7.5, 0., 0.))
        );
        assert_eq!(
            tile_parameters(RepeatStyle::Space, 30., 8.),
            Some((8., 1.5, 1.5))
        );
        assert_eq!(tile_parameters(RepeatStyle::Space, 7., 8.), None);
    }
}
