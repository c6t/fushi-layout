//! CSS 渐变背景：语法（gradient_syntax.rs）、Blink 色标求值（gradient_resolve.rs）、
//! Skia 着色器取色与抖动（gradient_ramp.rs）、色标颜色交给着色器前的准备（gradient_color.rs；
//! 颜色模型与运算用 color_space / color_parse）、多层背景的值、简写与几何（background_layers.rs，
//! 渐变层与 url 图片层共用）。
//!
//! 每个渐变层在最终定位后按设备像素栅格化，沿用 fl-display 的内嵌图片资源，
//! 不改变显示列表协议。通用绘制端在这里逐像素着色；Windows 原生端
//! （gradient_native.rs）把同一组着色器参数交给 Skia。
use super::{ComputedStyle, LengthContext};
use crate::{
    fragments::Rect,
    frame::{Radii, Scene},
    images::MAX_PIXELS,
};
use tiny_skia::Pixmap;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "gradient_native.rs"]
mod native;

#[path = "gradient_color.rs"]
pub(crate) mod color;
#[path = "background_layers.rs"]
pub(crate) mod layers;
#[path = "gradient_ramp.rs"]
pub(crate) mod ramp;
#[path = "gradient_resolve.rs"]
pub(crate) mod resolve;
#[path = "gradient_syntax.rs"]
pub(crate) mod syntax;

pub(crate) use layers::Backgrounds;
use layers::{BoxArea, BoxInput, LayerGeometry, LayerImage, Mode, Natural};
use resolve::{Geometry, Resolved};

use crate::gradient_noise as noise;
use noise::dither;

/// 是否有需要绘制的背景图片层（渐变或 url）。
pub(crate) fn has_image(style: &ComputedStyle) -> bool {
    style.backgrounds.as_ref().is_some_and(|b| b.paints())
}

pub(crate) use syntax::Gradient;

impl Gradient {
    /// 作为 `<image>` 用在背景以外的属性（如 `shape-outside`）时的解析入口。
    pub(crate) fn parse_image(raw: &str, ctx: LengthContext) -> Option<Self> {
        Self::parse(raw, ctx)
    }

    /// 在 `width × height` 的 CSS px 图像上按像素中心求各像素的 alpha（0–255，行优先）。
    /// 与背景绘制共用同一套求值（`resolve` 的几何与色标、`ramp::Shader` 取色），
    /// 供 `shape-outside: <gradient>` 按 alpha 阈值取形状（Blink 先把生成图片绘制成位图再扫描，
    /// `ShapeOutsideInfo::CreateShapeForImage`）。alpha 与抖动无关，不加噪声。
    ///
    /// 位图面积超过图片像素预算 [`MAX_PIXELS`] 时返回 `None`，不分配：Blink 在
    /// `Shape::CreateRasterShape` 里先用 `IsValidRasterShapeSize` 检查图像尺寸，过大时直接得到
    /// 空栅格形状（`CreateEmptyRasterShape`），由调用方照此处理。
    pub(crate) fn alpha_raster(
        &self,
        current: color::Color,
        width: u32,
        height: u32,
    ) -> Option<Vec<u8>> {
        let area = u64::from(width) * u64::from(height);
        if area > MAX_PIXELS {
            return None;
        }
        let mut out = Vec::with_capacity(area as usize);
        if area == 0 {
            return Some(out);
        }
        let resolved = self.resolve([f64::from(width), f64::from(height)], current);
        let Some(shader) = ramp::Shader::new(&resolved.stops) else {
            out.resize(area as usize, 0);
            return Some(out);
        };
        for y in 0..height {
            let v = f64::from(y) + 0.5;
            for x in 0..width {
                let u = f64::from(x) + 0.5;
                let c = shader.shade(resolved.geometry.t(u, v));
                out.push(ramp::store(c, 0., 1.)[3]);
            }
        }
        Some(out)
    }
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    let longhand = matches!(
        key,
        "background-image"
            | "background-size"
            | "-webkit-background-size"
            | "background-position"
            | "background-position-x"
            | "background-position-y"
            | "background-repeat"
            | "background-origin"
            | "-webkit-background-origin"
            | "background-clip"
            | "-webkit-background-clip"
            | "background-attachment"
    );
    if key != "background" && !longhand {
        return false;
    }
    let keyword = val.trim().to_ascii_lowercase();
    if key == "background" {
        match keyword.as_str() {
            "inherit" => {
                style.backgrounds = parent.backgrounds.clone();
                style.background_paint = parent.background_paint;
            }
            "initial" | "unset" | "none" | "revert" => {
                style.backgrounds = None;
                style.background_paint = super::CascadedColor::Absolute([0; 4]);
            }
            _ => {
                // CSS Backgrounds 3 §2.10。任一层非法时丢弃整条简写，保留原来的底色和图层。
                let Some((bg, color)) = layers::parse_shorthand(val, ctx) else {
                    return true;
                };
                style.backgrounds = Some(Box::new(bg));
                style.background_paint = color;
            }
        }
        return true;
    }
    let mut bg = style
        .backgrounds
        .take()
        .map_or_else(Backgrounds::default, |b| *b);
    let defaults = Backgrounds::default();
    let reset = |bg: &mut Backgrounds, from: &Backgrounds| match key {
        "background-image" => bg.images = from.images.clone(),
        "background-size" | "-webkit-background-size" => bg.sizes = from.sizes.clone(),
        "background-position" => {
            bg.x = from.x.clone();
            bg.y = from.y.clone();
        }
        "background-position-x" => bg.x = from.x.clone(),
        "background-position-y" => bg.y = from.y.clone(),
        "background-repeat" => bg.repeats = from.repeats.clone(),
        "background-origin" | "-webkit-background-origin" => bg.origins = from.origins.clone(),
        "background-clip" | "-webkit-background-clip" => bg.clips = from.clips.clone(),
        "background-attachment" => bg.attachments = from.attachments.clone(),
        _ => {}
    };
    match keyword.as_str() {
        "inherit" => {
            let from = parent.backgrounds.as_deref().cloned().unwrap_or_default();
            reset(&mut bg, &from);
        }
        "initial" | "unset" | "revert" => reset(&mut bg, &defaults),
        _ => {
            layers::apply_longhand(&mut bg, key, val, ctx);
        }
    }
    style.backgrounds = (bg != defaults).then(|| Box::new(bg));
    true
}

fn box_input(
    style: &ComputedStyle,
    rect: Rect,
    radii: Radii,
    transformed: bool,
    viewport: [f64; 2],
) -> BoxInput {
    // 由不透明边框遮盖的圆角在中线处结束，外缘不重复合成半透明像素。
    let trim = if style.border_width.iter().all(|v| *v > 0.)
        && style.border_colors().iter().all(|c| c[3] == 255)
    {
        style.border_width.map(|v| v * 0.5)
    } else {
        [0.; 4]
    };
    BoxInput {
        border_box: rect,
        border: style.border_width,
        padding: style.padding,
        radii,
        trim,
        transformed,
        viewport: Rect {
            x: 0.,
            y: 0.,
            width: viewport[0],
            height: viewport[1],
        },
        canvas: None,
    }
}

/// background-clip 不是 border-box 时底色的裁剪区（CSS Backgrounds 3 §3.7：
/// 底色按最底层的裁剪区绘制）。返回 `None` 时沿用边框盒。
pub(crate) fn color_area(
    style: &ComputedStyle,
    rect: Rect,
    radii: Radii,
    transformed: bool,
) -> Option<(Rect, Radii)> {
    let bg = style.backgrounds.as_ref()?;
    let area = bg.color_clip();
    if matches!(area, BoxArea::Border | BoxArea::Text) {
        return None;
    }
    let mut input = box_input(style, rect, radii, transformed, [0.; 2]);
    input.trim = [0.; 4];
    Some(layers::color_box(&input, area))
}

// Chromium CPU 合成器按 256 像素的光栅块绘制，块的两边各保留 1 像素采样边缘。
// 抖动以光栅块为原点。独立重复的背景图先栅格化，抖动以图像自身为原点。
// https://github.com/chromium/chromium/blob/main/cc/base/tiling_data.cc
fn raster_coordinate(p: u32) -> u32 {
    const EDGE: u32 = 1;
    const STRIDE: u32 = 256 - 2 * EDGE;
    p - p.saturating_sub(EDGE) / STRIDE * STRIDE
}

/// 可重复的背景先光栅化为独立图像，再按像素中心双线性取样。
/// Skia 的图片着色器按面积限制中间缓冲区，保留宽高比。
/// https://github.com/google/skia/blob/main/src/shaders/SkPictureShader.cpp
struct Tile {
    width: usize,
    height: usize,
    texels: Vec<[u8; 4]>,
}

impl Tile {
    /// `draw(u, v, x, y)`：u、v 为周期内的 CSS 坐标，x、y 为纹素下标（抖动原点）。
    fn new(
        size: [f64; 2],
        dpr: f64,
        draw: impl Fn(f64, f64, u32, u32) -> [u8; 4],
    ) -> Result<Self, String> {
        let [w, h] = size;
        let [pw, ph] = size.map(|s| (s * dpr) as f32);
        let scale = (2048. / (pw * ph).sqrt()).min(1.);
        let width = (pw * scale).ceil() as usize;
        let height = (ph * scale).ceil() as usize;
        let area = width
            .checked_mul(height)
            .filter(|&s| s > 0 && s as u64 <= MAX_PIXELS)
            .ok_or("渐变图块大小无效")?;
        let mut texels = Vec::with_capacity(area);
        for y in 0..height {
            let v = (y as f64 + 0.5) * h / height as f64;
            for x in 0..width {
                let u = (x as f64 + 0.5) * w / width as f64;
                texels.push(draw(u, v, x as u32, y as u32));
            }
        }
        Ok(Self {
            width,
            height,
            texels,
        })
    }

    fn axis(t: f64, n: usize) -> (usize, usize, f64) {
        let p = t.rem_euclid(1.) * n as f64 - 0.5;
        let i = (p.floor() as isize).rem_euclid(n as isize) as usize;
        (i, (i + 1) % n, p - p.floor())
    }

    fn at(&self, u: f64, v: f64) -> [f64; 4] {
        let (x0, x1, wx) = Self::axis(u, self.width);
        let (y0, y1, wy) = Self::axis(v, self.height);
        let mix = |x: f64, y: f64, t: f64| x + (y - x) * t;
        std::array::from_fn(|ch| {
            let point = |x: usize, y: usize| f64::from(self.texels[y * self.width + x][ch]);
            let top = mix(point(x0, y0), point(x1, y0), wx);
            let bottom = mix(point(x0, y1), point(x1, y1), wx);
            mix(top, bottom, wy).round_ties_even()
        })
    }
}

/// 圆角裁剪盒与绘制区的抗锯齿覆盖率（像素中心到边的距离加半个像素）。
fn coverage(u: f64, v: f64, dpr: f64, dest: Rect, clip: Rect, radii: Radii) -> f64 {
    let (l, t) = (dest.x, dest.y);
    let (r, b) = (dest.x + dest.width, dest.y + dest.height);
    let mut cov = (0.5 + dpr * (u - l).min(r - u).min(v - t).min(b - v)).clamp(0., 1.);
    let (cl, ct) = (clip.x, clip.y);
    let (cr, cb) = (clip.x + clip.width, clip.y + clip.height);
    let (cx, cy, corner) = match (u < (cl + cr) * 0.5, v < (ct + cb) * 0.5) {
        (true, true) => (u - cl, v - ct, 0),
        (false, true) => (cr - u, v - ct, 1),
        (false, false) => (cr - u, cb - v, 2),
        (true, false) => (u - cl, cb - v, 3),
    };
    let [rx, ry] = radii[corner];
    if rx > 0. && ry > 0. && cx < rx && cy < ry {
        let distance = (libm::hypot(1. - cx / rx, 1. - cy / ry) - 1.) * rx.min(ry);
        cov = cov.min((0.5 - distance * dpr).clamp(0., 1.));
    }
    cov
}

/// 单一圆角背景不经过中间透明位图，用已有 SVG 图片格式携带色标和曲线。
/// 只用于默认几何下的不透明纵向线性渐变（旧式颜色、无重复）。
fn vector_gradient(
    resolved: &Resolved,
    rect: Rect,
    radii: Radii,
    inset: f64,
    repeat: bool,
) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::fmt::Write;
    if rect.width <= 0. || rect.height <= 0. || radii != [radii[0]; 4] {
        return None;
    }
    let [rx, ry] = radii[0];
    let (w, h) = (rect.width, rect.height);
    let h1 = h - inset * 2.;
    let w1 = w - inset * 2.;
    if h1 <= 0. || w1 <= 0. {
        return None;
    }
    let stops = &resolved.stops;
    let Geometry::Linear { p0, p1 } = resolved.geometry else {
        return None;
    };
    if p0 != [0., 0.]
        || p1 != [0., h1 as f32]
        || stops.repeat
        || !matches!(
            stops.space,
            ramp::SkSpace::Destination | ramp::SkSpace::Srgb
        )
        || stops.pos.len() > 256
        || stops.pos.iter().any(|t| !(0. ..=1.).contains(t))
        || stops.pos.windows(2).any(|p| p[0] >= p[1])
        || stops
            .colors
            .iter()
            .any(|c| c[3] != 1. || c[..3].iter().any(|v| (v * 255.).fract() != 0.))
    {
        return None;
    }
    let spread = if repeat { "repeat" } else { "pad" };
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w1}" height="{h1}"><defs><linearGradient id="g" gradientUnits="userSpaceOnUse" spreadMethod="{spread}" x1="0" y1="0" x2="0" y2="{h1}">"#
    );
    for (t, c) in stops.pos.iter().zip(&stops.colors) {
        let [r, g, b] = [c[0], c[1], c[2]].map(|v| (v * 255.) as u8);
        write!(
            &mut svg,
            r#"<stop offset="{t}" stop-color="rgb({r},{g},{b})"/>"#
        )
        .ok()?;
    }
    let corners = if rx <= 0. || ry <= 0. {
        String::new()
    } else {
        format!(r#" rx="{rx}" ry="{ry}""#)
    };
    write!(&mut svg,r#"</linearGradient></defs><rect id="r" x="-{inset}" y="-{inset}" width="{w}" height="{h}"{corners} fill="url(#g)"/></svg>"#).ok()?;
    Some(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(svg)
    ))
}

/// 绘制盒的全部背景图片层（底层先画）：渐变层按层栅格化，url 层输出图片命令
/// （`layers::paint_image`）。`viewport` 为视口尺寸（`background-attachment: fixed` 的定位区）。
pub(crate) fn enqueue(
    scene: &mut Scene,
    style: &ComputedStyle,
    rect: Rect,
    radii: Radii,
    transformed: bool,
    viewport: [f64; 2],
) {
    let input = box_input(style, rect, radii, transformed, viewport);
    enqueue_layers(scene, style, &input);
}

/// 画布背景（CSS Backgrounds 3 §2.11.2）：`style` 为传播到画布的根元素或 body 的样式，
/// `root_box` 为根元素的边框盒、`root` 为根元素样式（图片按根元素的盒定位），
/// 绘制区为整个画布 `canvas`。
pub(crate) fn enqueue_canvas(
    scene: &mut Scene,
    style: &ComputedStyle,
    root: &ComputedStyle,
    root_box: Rect,
    canvas: Rect,
) {
    let mut input = box_input(
        root,
        root_box,
        [[0.; 2]; 4],
        false,
        [canvas.width, canvas.height],
    );
    input.trim = [0.; 4];
    input.canvas = Some(canvas);
    enqueue_layers(scene, style, &input);
}

fn enqueue_layers(scene: &mut Scene, style: &ComputedStyle, input: &BoxInput) {
    let Some(bg) = style.backgrounds.as_deref() else {
        return;
    };
    if !bg.paints() {
        return;
    }
    let current = style.current_color();
    let count = bg.images.len();
    // 第一层在最上面：从列表末项开始绘制。
    for i in (0..count).rev() {
        let gradient = match bg.images[i].as_ref() {
            None => continue,
            Some(LayerImage::Url(value)) => {
                let Some(gradient) = value.gradient(scene.dpr()) else {
                    layers::paint_image(scene, bg, i, input, value, style.image.rendering);
                    continue;
                };
                gradient
            }
            Some(LayerImage::Gradient(g)) => g,
        };
        let Some(geo) = layers::layer(bg, i, input, Natural::default()) else {
            continue;
        };
        let resolved = gradient.resolve([geo.tile.width, geo.tile.height], current);
        if count == 1 && input.canvas.is_none() && try_vector(scene, style, input, &geo, &resolved)
        {
            continue;
        }
        enqueue_layer(scene, geo, resolved);
    }
}

/// Windows 原生端的矢量路径：默认几何（padding-box 定位、border-box 裁剪、
/// 等宽不透明边框）下的纵向线性渐变。
fn try_vector(
    scene: &mut Scene,
    style: &ComputedStyle,
    input: &BoxInput,
    geo: &LayerGeometry,
    resolved: &Resolved,
) -> bool {
    let vector = match scene.mode {
        crate::frame::RasterMode::Portable => false,
        #[cfg(all(windows, feature = "windows-skia"))]
        crate::frame::RasterMode::Windows => true,
    };
    let top = style.border_width[0];
    if !vector || style.border_width != [top; 4] || input.trim != [top / 2.; 4] {
        return false;
    }
    let bg = style.backgrounds.as_deref();
    let default_layer = bg.is_some_and(|b| {
        b.origins[0] == BoxArea::Padding
            && b.clips[0] == BoxArea::Border
            && b.repeats[0] == [layers::RepeatStyle::Repeat; 2]
            && b.attachments[0] != layers::Attachment::Fixed
            && matches!(
                b.sizes[0],
                layers::BgSize::Explicit(layers::SizeAxis::Auto, layers::SizeAxis::Auto)
            )
            && b.x[0] == super::css_position::Edge::start()
            && b.y[0] == super::css_position::Edge::start()
    });
    if !default_layer {
        return false;
    }
    let outer = if input.transformed {
        input.border_box
    } else {
        crate::frame::snapped(input.border_box, 1.)
    };
    let middle = Rect {
        x: outer.x + input.trim[3],
        y: outer.y + input.trim[0],
        width: outer.width - top,
        height: outer.height - top,
    };
    let needs_pattern = top > 0.
        && (input.border_box.width > outer.width || input.border_box.height > outer.height);
    let Some(uri) = vector_gradient(resolved, middle, geo.radii, top / 2., needs_pattern) else {
        return false;
    };
    scene.image(
        &uri,
        Rect {
            x: outer.x + top,
            y: outer.y + top,
            width: outer.width - 2. * top,
            height: outer.height - 2. * top,
        },
    );
    true
}

/// 竖直线性渐变在一条扫描线上具有相同的预乘颜色。只预计算完整覆盖的八个抖动相位，
/// 裁剪或圆角边缘仍逐像素计算覆盖率后取整。相位用光栅块内坐标，不能用行内列号。
fn row_palette(color: [f32; 4], phase_y: u32) -> [[u8; 4]; 8] {
    std::array::from_fn(|i| ramp::store(color, dither(i as u32, phase_y) as f32, 1.))
}

fn enqueue_layer(scene: &mut Scene, geo: LayerGeometry, resolved: Resolved) {
    scene.raster_with_mode(move |dpr, viewport, _mode| {
        let dest = geo.dest;
        let [x, y] = [dest.x, dest.y].map(|v| (v * dpr).floor().max(0.) as u32);
        let right = ((dest.x + dest.width).min(viewport[0]) * dpr).ceil();
        let bottom = ((dest.y + dest.height).min(viewport[1]) * dpr).ceil();
        if !(right > f64::from(x) && bottom > f64::from(y)) {
            return Ok(None);
        }
        let (right, bottom) = (right as u32, bottom as u32);
        let (iw, ih) = (right - x, bottom - y);
        if u64::from(iw) * u64::from(ih) > MAX_PIXELS {
            return Err("渐变超出像素预算".into());
        }
        let mut image = Pixmap::new(iw, ih).ok_or("渐变图片分配失败")?;
        let placed = Rect {
            x: f64::from(x) / dpr,
            y: f64::from(y) / dpr,
            width: f64::from(iw) / dpr,
            height: f64::from(ih) / dpr,
        };
        #[cfg(all(windows, feature = "windows-skia"))]
        if matches!(_mode, crate::frame::RasterMode::Windows)
            && geo.tile.width * dpr <= 16384.
            && geo.tile.height * dpr <= 16384.
        {
            native::paint(&mut image, [x, y], &geo, dpr, &resolved)?;
            return Ok(Some((placed, image)));
        }
        let Some(shader) = ramp::Shader::new(&resolved.stops) else {
            return Ok(None);
        };
        // 单色着色器不抖动（Skia 只对非常量着色器抖动）。
        let constant = resolved.geometry == Geometry::Solid;
        let shade = |u: f64, v: f64| shader.shade(resolved.geometry.t(u, v));
        let period = [
            geo.tile.width + geo.space[0],
            geo.tile.height + geo.space[1],
        ];
        let texture = if geo.mode == Mode::Texture {
            Some(Tile::new(period, dpr, |u, v, tx, ty| {
                if u > geo.tile.width || v > geo.tile.height {
                    return [0; 4];
                }
                let noise = if constant { 0. } else { dither(tx, ty) as f32 };
                ramp::store(shade(u, v), noise, 1.)
            })?)
        } else {
            None
        };
        let vertical = iw >= 8
            && texture.is_none()
            && matches!(resolved.geometry,Geometry::Linear{p0,p1} if p0[0]==p1[0] && p0[1]!=p1[1]);
        let phase_x: Vec<_> = (x..right).map(raster_coordinate).collect();
        for (row, bytes) in image
            .data_mut()
            .chunks_exact_mut(iw as usize * 4)
            .enumerate()
        {
            let py = y + row as u32;
            let phase_y = raster_coordinate(py);
            let v = (f64::from(py) + 0.5) / dpr;
            let palette = vertical.then(|| {
                let mut lv = v - geo.tile.y;
                if geo.mode == Mode::Wrap {
                    lv = lv.rem_euclid(geo.tile.height);
                }
                row_palette(shade(0., lv), phase_y)
            });
            for (col, dst) in bytes.chunks_exact_mut(4).enumerate() {
                let px = x + col as u32;
                let u = (f64::from(px) + 0.5) / dpr;
                let cov = coverage(u, v, dpr, dest, geo.clip, geo.radii);
                if cov <= 0. {
                    continue;
                }
                if let Some(row) = &palette {
                    if cov == 1. {
                        dst.copy_from_slice(&row[(phase_x[col] & 7) as usize]);
                        continue;
                    }
                }
                let (lu, lv) = (u - geo.tile.x, v - geo.tile.y);
                let out = match (&texture, geo.mode) {
                    (Some(tile), _) => {
                        let c = tile.at(lu / period[0], lv / period[1]);
                        std::array::from_fn(|i| (c[i] * cov).round() as u8)
                    }
                    (None, Mode::Wrap) => {
                        let noise = if constant {
                            0.
                        } else {
                            dither(phase_x[col], phase_y) as f32
                        };
                        let c = shade(
                            lu.rem_euclid(geo.tile.width),
                            lv.rem_euclid(geo.tile.height),
                        );
                        ramp::store(c, noise, cov as f32)
                    }
                    (None, _) => {
                        let noise = if constant {
                            0.
                        } else {
                            dither(phase_x[col], phase_y) as f32
                        };
                        ramp::store(shade(lu, lv), noise, cov as f32)
                    }
                };
                dst.copy_from_slice(&out);
            }
        }
        Ok(Some((placed, image)))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_raster_refuses_oversized_bitmaps() {
        // shape-outside 的渐变位图受图片像素预算约束（Blink IsValidRasterShapeSize）：
        // 超出时不分配，返回 None 由调用方得空形状。
        let g = Gradient::parse_image(
            "linear-gradient(red, transparent)",
            LengthContext {
                em: 16.,
                root_fs: 16.,
                viewport_w: 200.,
                viewport_h: 100.,
                percent_base: None,
            },
        )
        .unwrap();
        let black = color::Color::from_rgba8([0, 0, 0, 255]);
        assert_eq!(g.alpha_raster(black, 4097, 4096), None);
        assert_eq!(g.alpha_raster(black, u32::MAX, u32::MAX), None);
        let small = g.alpha_raster(black, 2, 4).unwrap();
        assert_eq!(small.len(), 8);
        assert!(small[0] > small[7]);
    }

    #[test]
    fn raster_edges_and_repeating_image_have_distinct_origins() {
        assert_eq!(
            [0, 254, 255, 508, 509].map(raster_coordinate),
            [0, 254, 1, 254, 1]
        );
        let tile = Tile::new(
            [2., 1.],
            1.,
            |x, _, _, _| {
                if x < 1. {
                    [0, 0, 0, 255]
                } else {
                    [255; 4]
                }
            },
        )
        .unwrap();
        assert_eq!(tile.at(0.25, 0.5), tile.at(1.25, 0.5));
        assert_eq!(tile.at(0., 0.5), [128., 128., 128., 255.]);
        assert_eq!(tile.at(-0.25, 0.5), [255.; 4]);
    }

    #[test]
    fn row_palette_tracks_device_phase_across_raster_tiles() {
        for color in [[0.213, 0.375, 0.78, 1.], [0.023, 0.111, 0.355, 0.4]] {
            for y in [0, 1, 75, 254, 255, 511] {
                let row = row_palette(color, raster_coordinate(y));
                for x in 7..790 {
                    let phase = raster_coordinate(x);
                    assert_eq!(
                        row[(phase & 7) as usize],
                        ramp::store(color, dither(phase, raster_coordinate(y)) as f32, 1.)
                    );
                }
            }
        }
    }

    #[test]
    fn dither_has_no_bias() {
        let bias: f64 = (0..8).flat_map(|y| (0..8).map(move |x| dither(x, y))).sum();
        assert_eq!(bias, 0.);
    }

    #[test]
    fn rounded_clip_reduces_corner_coverage() {
        let r = Rect {
            x: 0.,
            y: 0.,
            width: 20.,
            height: 20.,
        };
        let radii = [[10.; 2]; 4];
        assert_eq!(coverage(10., 10., 1., r, r, radii), 1.);
        assert_eq!(coverage(0.5, 0.5, 1., r, r, radii), 0.);
    }
}
