//! 从内嵌图片计算固有尺寸和绘制。不提供网络或本地文件解析器。
//! 位图按文件签名识别（PNG / GIF / JPEG / WebP），解码见 [`decode`]；缩放采样见 [`sampling`]；
//! `srcset` / `sizes` / `<picture>` 的选图见 [`srcset`]。

#[path = "image_decode.rs"]
mod decode;

pub(crate) fn mime(bytes: &[u8], path: &std::path::Path) -> Option<&'static str> {
    use decode::Kind;
    match decode::sniff(bytes) {
        Some(Kind::Png) => Some("png"),
        Some(Kind::Gif) => Some("gif"),
        Some(Kind::Jpeg) => Some("jpeg"),
        Some(Kind::WebP) => Some("webp"),
        None if path.extension()?.eq_ignore_ascii_case("svg") => Some("svg+xml"),
        None => None,
    }
}
#[path = "image_jpeg_progressive.rs"]
mod jpeg_progressive;
#[path = "image_sampling.rs"]
pub mod sampling;
#[path = "skia_bitmap.rs"]
pub mod skia_bitmap;
#[path = "srcset.rs"]
pub(crate) mod srcset;
#[path = "image_webp.rs"]
mod webp;

use crate::data_url::{parse_data_url, DataUrl};
use crate::dom::{DomTree, NodeId};
use crate::style::LengthOrAuto;
pub use decode::{png_ihdr, PngIhdr};
use resvg::usvg::{self, roxmltree};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PIXELS: u64 = 16 * 1024 * 1024;

fn check_size(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err("无效或过大的图片尺寸".into());
    }
    Ok(())
}

fn data(src: &str) -> Result<DataUrl, String> {
    if src.len() > MAX_BYTES * 3 {
        return Err("图片 URL 过大".into());
    }
    let url = parse_data_url(src)?;
    if url.bytes.len() > MAX_BYTES {
        return Err("图片数据过大".into());
    }
    Ok(url)
}

/// 位图像素尺寸。按签名识别格式，与 MIME 无关（Chromium 同样嗅探内容）。
fn bitmap_size(bytes: &[u8]) -> Result<Option<(u32, u32)>, String> {
    let Some(kind) = decode::sniff(bytes) else {
        return Ok(None);
    };
    let (w, h) = decode::size(kind, bytes)?;
    check_size(w, h)?;
    Ok(Some((w, h)))
}

/// 媒体类型是否可能是 SVG（只有 SVG 按 MIME 判断，位图按签名）。
fn is_svg_type(media_type: &str) -> bool {
    media_type == "image/svg+xml"
}

/// 校验 `src` 是否为合法的位图 `data:` URL（PNG / GIF / JPEG / WebP），
/// 显式排除 SVG（含 `data:image/svg+xml`）以防内联 `<svg><image>` 递归炸弹。
pub(crate) fn is_raster_data_url(src: &str) -> bool {
    let trimmed = src.trim();
    if trimmed
        .get(..18)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml"))
    {
        return false;
    }
    let Ok(url) = data(trimmed) else {
        return false;
    };
    if is_svg_type(&url.media_type) {
        return false;
    }
    bitmap_size(&url.bytes).ok().flatten().is_some()
}

/// `<source type>` 与 `image-set(type())` 可接受的类型：只列出本解码器支持的格式。
pub(crate) fn supported_type(media_type: &str) -> bool {
    matches!(
        media_type.trim().to_ascii_lowercase().as_str(),
        "image/png"
            | "image/apng"
            | "image/gif"
            | "image/jpeg"
            | "image/jpg"
            | "image/pjpeg"
            | "image/webp"
            | "image/svg+xml"
    )
}

/// 背景、边框图片等需要确定尺寸的 SVG：把根元素的 width / height 改写为具体对象尺寸
/// （CSS Images 3 §5.2 concrete object size），绘制端据此得到自然尺寸。位图原样返回。
pub(crate) fn sized_svg(src: &str, size: [f64; 2]) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let url = data(src).ok()?;
    if !is_svg_type(&url.media_type) {
        return Some(src.to_owned());
    }
    if size.iter().any(|v| !v.is_finite() || *v <= 0.) {
        return None;
    }
    let text = url.decode_text();
    let doc = svg_document(&text).ok()?;
    let root = doc.root_element();
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut insert = String::new();
    for (name, value) in [("width", size[0]), ("height", size[1])] {
        match root
            .attributes()
            .find(|a| a.namespace().is_none() && a.name() == name)
        {
            Some(a) => edits.push((a.range_value(), value.to_string())),
            None => insert.push_str(&format!(" {name}=\"{value}\"")),
        }
    }
    // 根标签名之后插入缺少的属性。
    let open = root.range().start + 1;
    let tag_end =
        open + text[open..].find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')?;
    if !insert.is_empty() {
        edits.push((tag_end..tag_end, insert));
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = text.clone();
    for (range, value) in edits {
        out.replace_range(range, &value);
    }
    if out.len() > MAX_BYTES {
        return None;
    }
    Some(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(out)
    ))
}

fn svg_document(text: &str) -> Result<roxmltree::Document<'_>, String> {
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 32768,
        },
    )
    .map_err(|e| e.to_string())?;
    if !doc.root_element().has_tag_name("svg") {
        return Err("无效 SVG 根节点".into());
    }
    Ok(doc)
}

pub(crate) fn svg_tree(text: &str) -> Result<usvg::Tree, String> {
    let doc = svg_document(text)?;
    parse_tree(&doc)
}

fn parse_tree(doc: &roxmltree::Document<'_>) -> Result<usvg::Tree, String> {
    // 绝不允许 usvg 直接访问文件系统（resolve_string 恒返回 None）；
    // resolve_data 仅放行已通过沙箱与尺寸校验的内存位图（PNG / GIF / JPEG / WebP），
    // 显式拒绝嵌套 SVG data URL 以防递归炸弹。
    let default_data = usvg::ImageHrefResolver::default_data_resolver();
    let opt = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            resolve_data: Box::new(move |mime, data, opts| {
                if mime.eq_ignore_ascii_case("image/svg+xml") || data.len() > MAX_BYTES {
                    return None;
                }
                let kind = decode::sniff(&data)?;
                bitmap_size(&data).ok().flatten()?;
                match default_data(mime, data.clone(), opts) {
                    Some(usvg::ImageKind::SVG(_)) => None,
                    Some(resolved) => Some(resolved),
                    None => match kind {
                        decode::Kind::Png => Some(usvg::ImageKind::PNG(data)),
                        decode::Kind::Gif => Some(usvg::ImageKind::GIF(data)),
                        decode::Kind::Jpeg => Some(usvg::ImageKind::JPEG(data)),
                        decode::Kind::WebP => Some(usvg::ImageKind::WEBP(data)),
                    },
                }
            }),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(doc, &opt).map_err(|e| e.to_string())?;
    Ok(tree)
}

fn group_has_image(group: &usvg::Group) -> bool {
    group.children().iter().any(|node| match node {
        usvg::Node::Image(_) => true,
        usvg::Node::Group(g) => group_has_image(g),
        _ => false,
    })
}

fn svg_blend_mode(mode: usvg::BlendMode) -> tiny_skia::BlendMode {
    match mode {
        usvg::BlendMode::Normal => tiny_skia::BlendMode::SourceOver,
        usvg::BlendMode::Multiply => tiny_skia::BlendMode::Multiply,
        usvg::BlendMode::Screen => tiny_skia::BlendMode::Screen,
        usvg::BlendMode::Overlay => tiny_skia::BlendMode::Overlay,
        usvg::BlendMode::Darken => tiny_skia::BlendMode::Darken,
        usvg::BlendMode::Lighten => tiny_skia::BlendMode::Lighten,
        usvg::BlendMode::ColorDodge => tiny_skia::BlendMode::ColorDodge,
        usvg::BlendMode::ColorBurn => tiny_skia::BlendMode::ColorBurn,
        usvg::BlendMode::HardLight => tiny_skia::BlendMode::HardLight,
        usvg::BlendMode::SoftLight => tiny_skia::BlendMode::SoftLight,
        usvg::BlendMode::Difference => tiny_skia::BlendMode::Difference,
        usvg::BlendMode::Exclusion => tiny_skia::BlendMode::Exclusion,
        usvg::BlendMode::Hue => tiny_skia::BlendMode::Hue,
        usvg::BlendMode::Saturation => tiny_skia::BlendMode::Saturation,
        usvg::BlendMode::Color => tiny_skia::BlendMode::Color,
        usvg::BlendMode::Luminosity => tiny_skia::BlendMode::Luminosity,
    }
}

/// 渲染含 `<image>` 的 SVG 树：本仓 `resvg` 关闭了 `raster-images` 特性，
/// 这里按文档绘制顺序用本引擎确定性位图解码器绘制 `Node::Image`，其余矢量节点仍交 `resvg`。
fn render_svg_group_children(group: &usvg::Group, ts: Transform, dst: &mut Pixmap) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) if group_has_image(g) => {
                let child_ts = ts.pre_concat(g.transform());
                if !g.should_isolate() {
                    render_svg_group_children(g, child_ts, dst);
                    continue;
                }
                let Some(mut sub) = Pixmap::new(dst.width(), dst.height()) else {
                    continue;
                };
                render_svg_group_children(g, child_ts, &mut sub);
                for filter in g.filters() {
                    resvg::apply_filter(filter, child_ts, &mut sub);
                }
                if let Some(clip) = g.clip_path() {
                    apply_svg_clip_path(clip, child_ts, &mut sub);
                }
                if let Some(mask) = g.mask() {
                    apply_svg_mask(mask, child_ts, &mut sub);
                }
                let paint = PixmapPaint {
                    opacity: g.opacity().get(),
                    blend_mode: svg_blend_mode(g.blend_mode()),
                    quality: FilterQuality::Nearest,
                };
                dst.draw_pixmap(0, 0, sub.as_ref(), &paint, Transform::identity(), None);
            }
            usvg::Node::Image(img) => {
                render_svg_image(img, ts, dst);
            }
            usvg::Node::Path(path) if path.abs_bounding_box().to_non_zero_rect().is_none() => {
                if !path.is_visible() {
                    continue;
                }
                if let Some(stroke) = path.stroke() {
                    if let usvg::Paint::Color(c) = stroke.paint() {
                        let mut paint = tiny_skia::Paint {
                            anti_alias: path.rendering_mode().use_shape_antialiasing(),
                            ..Default::default()
                        };
                        paint.set_color_rgba8(
                            c.red,
                            c.green,
                            c.blue,
                            (stroke.opacity().get() * 255.0).round() as u8,
                        );
                        dst.stroke_path(path.data(), &paint, &stroke.to_tiny_skia(), ts, None);
                    }
                }
            }
            _ => {
                if let Some(bbox) = node.abs_layer_bounding_box() {
                    resvg::render_node(
                        node,
                        ts.pre_translate(bbox.x(), bbox.y()),
                        &mut dst.as_mut(),
                    );
                }
            }
        }
    }
}

fn render_svg_image(img: &usvg::Image, ts: Transform, dst: &mut Pixmap) {
    if !img.is_visible() {
        return;
    }
    let bytes = match img.kind() {
        usvg::ImageKind::PNG(d)
        | usvg::ImageKind::JPEG(d)
        | usvg::ImageKind::GIF(d)
        | usvg::ImageKind::WEBP(d) => d.as_slice(),
        usvg::ImageKind::SVG(_) => return,
    };
    let Some(kind) = decode::sniff(bytes) else {
        return;
    };
    if bitmap_size(bytes).ok().flatten().is_none() {
        return;
    }
    let Ok(raster) = decode::decode(kind, bytes) else {
        return;
    };
    let Some(rect) =
        tiny_skia::Rect::from_xywh(0.0, 0.0, raster.width() as f32, raster.height() as f32)
    else {
        return;
    };
    let quality = match img.rendering_mode() {
        usvg::ImageRendering::OptimizeSpeed
        | usvg::ImageRendering::CrispEdges
        | usvg::ImageRendering::Pixelated => FilterQuality::Nearest,
        usvg::ImageRendering::Smooth => FilterQuality::Bilinear,
        usvg::ImageRendering::OptimizeQuality | usvg::ImageRendering::HighQuality => {
            FilterQuality::Bicubic
        }
    };
    let paint = tiny_skia::Paint {
        shader: tiny_skia::Pattern::new(
            raster.as_ref(),
            tiny_skia::SpreadMode::Pad,
            quality,
            1.0,
            Transform::identity(),
        ),
        ..Default::default()
    };
    dst.fill_rect(rect, &paint, ts, None);
}

fn apply_svg_clip_path(clip: &usvg::ClipPath, ts: Transform, pixmap: &mut Pixmap) {
    let Some(mut clip_pixmap) = Pixmap::new(pixmap.width(), pixmap.height()) else {
        return;
    };
    clip_pixmap.fill(tiny_skia::Color::BLACK);
    draw_svg_clip_children(
        clip.root(),
        tiny_skia::BlendMode::Clear,
        ts.pre_concat(clip.transform()),
        &mut clip_pixmap,
    );
    if let Some(sub_clip) = clip.clip_path() {
        apply_svg_clip_path(sub_clip, ts, pixmap);
    }
    let mut mask = tiny_skia::Mask::from_pixmap(clip_pixmap.as_ref(), tiny_skia::MaskType::Alpha);
    mask.invert();
    pixmap.apply_mask(&mask);
}

fn draw_svg_clip_children(
    group: &usvg::Group,
    mode: tiny_skia::BlendMode,
    ts: Transform,
    pixmap: &mut Pixmap,
) {
    for child in group.children() {
        match child {
            usvg::Node::Path(path) if path.is_visible() => {
                let Some(fill) = path.fill() else {
                    continue;
                };
                let rule = match fill.rule() {
                    usvg::FillRule::NonZero => tiny_skia::FillRule::Winding,
                    usvg::FillRule::EvenOdd => tiny_skia::FillRule::EvenOdd,
                };
                let mut paint = tiny_skia::Paint {
                    anti_alias: path.rendering_mode().use_shape_antialiasing(),
                    blend_mode: mode,
                    ..Default::default()
                };
                paint.set_color(tiny_skia::Color::BLACK);
                pixmap.fill_path(path.data(), &paint, rule, ts, None);
            }
            usvg::Node::Text(text) => {
                draw_svg_clip_children(text.flattened(), mode, ts, pixmap);
            }
            usvg::Node::Group(g) => {
                let child_ts = ts.pre_concat(g.transform());
                if let Some(sub_clip) = g.clip_path() {
                    let Some(mut sub) = Pixmap::new(pixmap.width(), pixmap.height()) else {
                        continue;
                    };
                    // 嵌套带 `clip-path` 的子组先在透明画布上用 SourceOver 绘出自身形状再施加内层裁剪，
                    // 再按当前层极性合入外层裁剪掩码（与 `resvg/src/clip.rs` 保持一致并避免重叠异或反消）。
                    draw_svg_clip_children(g, tiny_skia::BlendMode::SourceOver, child_ts, &mut sub);
                    apply_svg_clip_path(sub_clip, child_ts, &mut sub);
                    let compose_mode = if mode == tiny_skia::BlendMode::Clear {
                        tiny_skia::BlendMode::DestinationOut
                    } else {
                        tiny_skia::BlendMode::SourceOver
                    };
                    let paint = PixmapPaint {
                        blend_mode: compose_mode,
                        ..Default::default()
                    };
                    pixmap.draw_pixmap(0, 0, sub.as_ref(), &paint, Transform::identity(), None);
                } else {
                    draw_svg_clip_children(g, mode, child_ts, pixmap);
                }
            }
            _ => {}
        }
    }
}

fn apply_svg_mask(mask: &usvg::Mask, ts: Transform, pixmap: &mut Pixmap) {
    if mask.root().children().is_empty() {
        pixmap.fill(tiny_skia::Color::TRANSPARENT);
        return;
    }
    let Some(mut mask_pixmap) = Pixmap::new(pixmap.width(), pixmap.height()) else {
        return;
    };
    if let Some(mut alpha_mask) = tiny_skia::Mask::new(pixmap.width(), pixmap.height()) {
        alpha_mask.fill_path(
            &tiny_skia::PathBuilder::from_rect(mask.rect().to_rect()),
            tiny_skia::FillRule::Winding,
            true,
            ts,
        );
        render_svg_group_children(mask.root(), ts, &mut mask_pixmap);
        mask_pixmap.apply_mask(&alpha_mask);
    }
    if let Some(sub_mask) = mask.mask() {
        apply_svg_mask(sub_mask, ts, pixmap);
    }
    let mask_type = match mask.kind() {
        usvg::MaskType::Luminance => tiny_skia::MaskType::Luminance,
        usvg::MaskType::Alpha => tiny_skia::MaskType::Alpha,
    };
    let applied = tiny_skia::Mask::from_pixmap(mask_pixmap.as_ref(), mask_type);
    pixmap.apply_mask(&applied);
}

fn svg_viewport(text: &str, width: f64, height: f64) -> Result<std::borrow::Cow<'_, str>, String> {
    let doc = svg_document(text)?;
    let root = doc.root_element();
    // 无 viewBox 的图片保留自己的用户单位，再由渲染器将输出缩放到设备像素。
    if !root.has_attribute("viewBox") {
        return Ok(text.into());
    }
    let mut viewport = text.to_owned();
    let attrs = root.attributes();
    let mut insert = String::new();
    for (name, value) in [("width", width), ("height", height)] {
        if !root.has_attribute(name) {
            insert.push_str(&format!(" {name}=\"{value}\""));
        }
    }
    // 从后向前替换，XML 的源区间在每次替换后仍有效。
    let position = attrs.clone().next().ok_or("无效 SVG 视口")?.range().start;
    for a in attrs.rev() {
        if a.namespace().is_some() {
            continue;
        }
        let value = match a.name() {
            "width" => width,
            "height" => height,
            _ => continue,
        };
        viewport.replace_range(a.range_value(), &value.to_string());
    }
    viewport.insert_str(position, &format!("{insert} "));
    Ok(viewport.into())
}

/// usvg 把圆与椭圆转换为近似三次曲线。原生画笔可通过来源保留精确椭圆，
/// 不从路径形状猜测。没有唯一编号的图形仍走通用路径。
#[cfg(all(windows, feature = "windows-skia"))]
pub struct VectorImage {
    pub tree: usvg::Tree,
    pub ellipses: std::collections::BTreeSet<String>,
    pub rectangles: std::collections::BTreeSet<String>,
    /// 保留原生圆角椭圆弧，避免将 usvg 展开的近似三次曲线当成图元本身。
    pub rounded_rects: std::collections::BTreeMap<String, [f32; 2]>,
}

/// 单幅图像组成独立滤镜组时，以标准 SVG 色彩矩阵保存原声明顺序，不改变帧协议。
/// 仅处理已通过本地字节预算和 XML 守卫的 SVG。保留原始图形、变换与 viewBox。
pub(crate) fn colored_svg(src: &str, matrices: &[[f32; 20]]) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::fmt::Write;
    let url = data(src).ok()?;
    if url.media_type != "image/svg+xml" {
        return None;
    }
    let text = url.decode_text();
    let doc = svg_document(&text).ok()?;
    let root = doc.root_element();
    if root.attribute("filter").is_some()
        || root.tag_name().namespace() != Some("http://www.w3.org/2000/svg")
    {
        return None;
    }
    let start = root.first_child()?.range().start;
    let end = root.last_child()?.range().end;
    let mut id = String::from("__fl_color");
    for i in 0..128 {
        if !text.contains(&id) {
            break;
        }
        id = format!("__fl_color_{i}");
    }
    if text.contains(&id) {
        return None;
    }
    let mut img = text[..start].to_owned();
    write!(
        img,
        r#"<defs><filter id="{id}" color-interpolation-filters="sRGB">"#
    )
    .ok()?;
    for m in matrices {
        img.push_str(r#"<feColorMatrix type="matrix" values=""#);
        for v in m {
            write!(img, "{v} ").ok()?;
        }
        img.push_str(r#""/>"#);
    }
    write!(img, r#"</filter></defs><g filter="url(#{id})">"#).ok()?;
    img.push_str(&text[start..end]);
    img.push_str("</g>");
    img.push_str(&text[end..]);
    if img.len() > MAX_BYTES {
        return None;
    }
    Some(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(img)
    ))
}

/// 可供显示列表消费端重建的内嵌图片。只接受 data: 资源，SVG 不解析外部引用。
pub struct Image(Source);

enum Source {
    Svg(String),
    /// 已解码的位图（PNG / GIF 首帧 / JPEG），预乘 RGBA。
    Png(Pixmap),
}

/// usvg 会把矩形和椭圆转换为普通路径，丢失原生图元类型。若同一文档
/// 含多个匿名图形，只在用于原生绘制的内存副本里给图元补唯一编号。
/// 含选择器或实例引用时不能引入可被匹配的新 id，保留通用路径。
#[cfg(all(windows, feature = "windows-skia"))]
fn identify_primitives(text: &str, doc: &roxmltree::Document<'_>) -> Option<String> {
    const PREFIX: &str = "__fl_rect_";
    if text.contains(PREFIX)
        || doc
            .descendants()
            .any(|n| n.has_tag_name("style") || n.has_tag_name("use"))
    {
        return None;
    }
    let root = doc.root_element();
    let multiple = root.children().filter(|n| n.is_element()).nth(1).is_some();
    let mut out = String::new();
    let mut start = 0;
    for node in doc.descendants().filter(|node| {
        (node.has_tag_name("ellipse")
            || node.has_tag_name("circle")
            || (node.has_tag_name("rect")
                && !node.has_attribute("rx")
                && !node.has_attribute("ry")))
            && !node.has_attribute("id")
            && (multiple || node.parent() != Some(root))
    }) {
        let end = node.attributes().next()?.range().start;
        out.push_str(text.get(start..end)?);
        out.push_str(&format!(r#"id="{PREFIX}{end}" "#));
        start = end;
    }
    if start == 0 || out.len() + text.len() - start > MAX_BYTES {
        return None;
    }
    out.push_str(&text[start..]);
    Some(out)
}

impl Image {
    pub fn from_data_url(src: &str) -> Result<Self, String> {
        let url = data(src)?;
        let source = if let Some(kind) = decode::sniff(&url.bytes) {
            bitmap_size(&url.bytes)?;
            Source::Png(decode::decode(kind, &url.bytes)?)
        } else if is_svg_type(&url.media_type) {
            let text = url.decode_text();
            svg_document(&text)?;
            Source::Svg(text)
        } else {
            return Err("仅支持内嵌 PNG、GIF、JPEG 与 SVG 图片".into());
        };
        Ok(Self(source))
    }

    /// 自然尺寸：位图为像素数；SVG 取根元素的 width / height，缺失时依次用 viewBox
    /// 与默认对象尺寸 300×150。引擎会在需要时先用 [`sized_svg`] 写入具体尺寸。
    pub fn natural_size(&self) -> [f64; 2] {
        match &self.0 {
            Source::Png(bitmap) => [f64::from(bitmap.width()), f64::from(bitmap.height())],
            Source::Svg(text) => {
                let Ok(doc) = svg_document(text) else {
                    return [300., 150.];
                };
                let root = doc.root_element();
                let w = root
                    .attribute("width")
                    .and_then(dimension)
                    .filter(|v| *v > 0.);
                let h = root
                    .attribute("height")
                    .and_then(dimension)
                    .filter(|v| *v > 0.);
                let vb = root.attribute("viewBox").and_then(view_box);
                match (w, h, vb) {
                    (Some(w), Some(h), _) => [w, h],
                    (Some(w), None, Some([_, _, vw, vh])) => [w, w * vh / vw],
                    (None, Some(h), Some([_, _, vw, vh])) => [h * vw / vh, h],
                    (None, None, Some([_, _, vw, vh])) => [vw, vh],
                    (w, h, None) => [w.unwrap_or(300.), h.unwrap_or(150.)],
                }
            }
        }
    }

    /// 采样用的位图与它相对自然尺寸的倍率。位图原样返回（倍率 1）；SVG 按 `scale`
    /// 倍自然尺寸栅格化，使后续采样接近 1:1。
    pub fn pixels(&self, scale: f64) -> Result<(std::borrow::Cow<'_, Pixmap>, [f64; 2]), String> {
        match &self.0 {
            Source::Png(bitmap) => Ok((std::borrow::Cow::Borrowed(bitmap), [1., 1.])),
            Source::Svg(_) => {
                let [w, h] = self.natural_size();
                let pw = (w * scale).round().max(1.);
                let ph = (h * scale).round().max(1.);
                let raster = self.rasterize(pw as u32, ph as u32)?;
                Ok((std::borrow::Cow::Owned(raster), [pw / w, ph / h]))
            }
        }
    }

    pub(crate) fn into_bitmap(
        self,
        width: u32,
        height: u32,
    ) -> Result<crate::raster_cache::Bitmap, String> {
        use crate::raster_cache::Bitmap;
        match self.0 {
            Source::Png(bitmap) if bitmap.width() == width && bitmap.height() == height => {
                Ok(Bitmap::Native(bitmap))
            }
            _ => self.rasterize(width, height).map(Bitmap::Rendered),
        }
    }

    /// 原尺寸 PNG 保留已解码的预乘通道；SVG 与缩放图片仍走栅格化。
    pub fn native_png(&self, width: u32, height: u32) -> Option<&Pixmap> {
        match &self.0 {
            Source::Png(bitmap) if bitmap.width() == width && bitmap.height() == height => {
                Some(bitmap)
            }
            _ => None,
        }
    }
    /// 原生对照绘制器可使用同一受限解析器直接绘制矢量图形。先检查目标位图预算，
    /// 再按未取整的 CSS 内容区建立视口，让 preserveAspectRatio 在 CSS 坐标系求值。
    #[cfg(all(windows, feature = "windows-skia"))]
    pub fn vector_tree(
        &self,
        pixels: [u32; 2],
        viewport: [f64; 2],
    ) -> Result<Option<VectorImage>, String> {
        let Source::Svg(text) = &self.0 else {
            return Ok(None);
        };
        check_size(pixels[0], pixels[1])?;
        if viewport.iter().any(|v| !v.is_finite() || *v <= 0.) {
            return Err("无效 SVG 视口".into());
        }
        let doc = svg_viewport(text, viewport[0], viewport[1])?;
        let parsed = svg_document(&doc)?;
        let tagged = identify_primitives(&doc, &parsed);
        let xml = if let Some(text) = tagged.as_deref() {
            svg_document(text)?
        } else {
            parsed
        };
        let tree = parse_tree(&xml)?;
        let mut seen = std::collections::BTreeSet::new();
        let mut ellipses = std::collections::BTreeSet::new();
        let mut rectangles = std::collections::BTreeSet::new();
        let mut rounded_rects = std::collections::BTreeMap::new();
        // 无 id 的图元只在根下有唯一直接图形时可无歧义地对应 usvg 的匿名路径。
        let root = xml.root_element();
        let sole_child = root.children().filter(|n| n.is_element()).count() == 1;
        for node in xml.descendants().filter(|node| node.is_element()) {
            let id = node.attribute("id").unwrap_or_default();
            if id.is_empty() && (!sole_child || node.parent() != Some(root)) {
                continue;
            }
            if !seen.insert(id) {
                ellipses.remove(id);
                rectangles.remove(id);
                rounded_rects.remove(id);
            } else if node.has_tag_name("ellipse") || node.has_tag_name("circle") {
                ellipses.insert(id.to_owned());
            } else if node.has_tag_name("rect") {
                if !node.has_attribute("rx") && !node.has_attribute("ry") {
                    rectangles.insert(id.to_owned());
                }
                // 普通长度直接按本地用户单位存储；百分比及复杂表达式仍用 usvg 已解析的路径。
                let radius = |key, other| {
                    let text = node
                        .attribute(key)
                        .or_else(|| node.attribute(other))?
                        .trim();
                    text.strip_suffix("px")
                        .unwrap_or(text)
                        .parse::<f32>()
                        .ok()
                        .filter(|n| n.is_finite() && *n > 0.)
                };
                if let (Some(rx), Some(ry)) = (radius("rx", "ry"), radius("ry", "rx")) {
                    rounded_rects.insert(id.to_owned(), [rx, ry]);
                }
            }
        }
        Ok(Some(VectorImage {
            tree,
            ellipses,
            rectangles,
            rounded_rects,
        }))
    }

    /// 输出指定物理像素大小的预乘 RGBA 画布。
    pub fn rasterize(&self, width: u32, height: u32) -> Result<Pixmap, String> {
        check_size(width, height)?;
        let mut frame = Pixmap::new(width, height).ok_or("创建图片画布失败")?;
        let scale = |w: f32, h: f32| Transform::from_scale(width as f32 / w, height as f32 / h);
        match &self.0 {
            Source::Svg(text) => {
                // width/height 决定固有尺寸，真正绘制时视口由 CSS 使用尺寸决定。
                // 先建立最终视口，让 SVG 自己解释 preserveAspectRatio，避免非等比拉伸。
                let viewport = svg_viewport(text, f64::from(width), f64::from(height))?;
                let tree = svg_tree(&viewport)?;
                let size = tree.size();
                let root_ts = scale(size.width(), size.height());
                if group_has_image(tree.root()) {
                    render_svg_group_children(tree.root(), root_ts, &mut frame);
                } else {
                    resvg::render(&tree, root_ts, &mut frame.as_mut());
                }
            }
            Source::Png(pixmap) => {
                let paint = PixmapPaint {
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                };
                frame.draw_pixmap(
                    0,
                    0,
                    pixmap.as_ref(),
                    &paint,
                    scale(pixmap.width() as f32, pixmap.height() as f32),
                    None,
                );
            }
        }
        Ok(frame)
    }
}

/// 按替换元素排版的 HTML 元素（HTML §15.4 Replaced elements）：内容不参与 CSS 流排版，
/// 尺寸来自固有尺寸，或 CSS Images 3 §4.3 的默认对象尺寸 300×150。
/// `<iframe>` 是嵌入内容（HTML §4.8.5），Chromium 的 LayoutIFrame 同样是 LayoutReplaced。
/// `<video>` 同样是替换元素（HTML §4.8.9），没有视频帧时显示 poster，否则为默认对象尺寸。
pub(crate) fn is_replaced(tag: Option<&str>) -> bool {
    matches!(tag, Some("svg" | "img" | "canvas" | "iframe" | "video"))
}

/// HTML 按非负整数算法读取前导数字，忽略数字之后的单位等字符。
fn canvas_attribute(raw: &str) -> Option<u32> {
    let s = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let s = s.strip_prefix('+').unwrap_or(s);
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    s[..len].parse().ok()
}

fn dimension(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    raw.strip_suffix("px")
        .unwrap_or(raw)
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.)
}

/// HTML 尺寸提示低于作者声明，CSS 显式 auto 可以取消它。
pub(crate) fn hint(raw: &str) -> Option<LengthOrAuto> {
    if let Some(percent) = raw.trim().strip_suffix('%') {
        dimension(percent).map(LengthOrAuto::Percent)
    } else {
        dimension(raw).map(LengthOrAuto::Px)
    }
}

pub(crate) fn view_box(raw: &str) -> Option<[f64; 4]> {
    let mut vals = raw
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|v| !v.is_empty())
        .map(str::parse::<f64>);
    let [Ok(x), Ok(y), Ok(w), Ok(h)] = [vals.next()?, vals.next()?, vals.next()?, vals.next()?]
    else {
        return None;
    };
    if vals.next().is_some() || !x.is_finite() || !y.is_finite() || w <= 0. || h <= 0. {
        return None;
    }
    (w.is_finite() && h.is_finite()).then_some([x, y, w, h])
}

fn view_ratio(raw: &str) -> Option<f64> {
    let [_, _, w, h] = view_box(raw)?;
    Some(w / h).filter(|r| r.is_finite())
}

/// CSS Images：先在替换元素的逻辑尺寸中应用 SVG 的纵横比，再把结果投到像素
/// 对齐后的目标框。把原始可见范围写回标准 viewBox，使离线重放者不需要额外字段。
/// 只在取整改变纵横比时处理，保留 PNG、内联 SVG、无 viewBox 与显式拉伸的原始资源。
pub(crate) fn replaced_svg(src: &str, logical: [f64; 2], target: [f64; 2]) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let [width, height] = logical;
    if width * target[1] == height * target[0]
        || logical
            .iter()
            .chain(&target)
            .any(|v| !v.is_finite() || *v <= 0.)
        || !src
            .get(..18)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml"))
    {
        return None;
    }
    let url = data(src).ok()?;
    if url.media_type != "image/svg+xml" {
        return None;
    }
    let text = url.decode_text();
    let xml = svg_document(&text).ok()?;
    let root = xml.root_element();
    let vb = root.attribute_node("viewBox")?;
    let [x, y, w, h] = view_box(vb.value())?;
    let aspect = root.attribute_node("preserveAspectRatio");
    let mut words = aspect
        .as_ref()
        .map_or("xMidYMid", |a| a.value())
        .split_ascii_whitespace();
    let mut align = words.next()?;
    if align == "defer" {
        align = words.next()?;
    }
    if align == "none" {
        return None;
    }
    let (xa, ya) = align.strip_prefix('x')?.split_once('Y')?;
    let factor = |s: &str| match s {
        "Min" => Some(0.),
        "Mid" => Some(0.5),
        "Max" => Some(1.),
        _ => None,
    };
    let (ax, ay) = (factor(xa)?, factor(ya)?);
    let scale = match words.next() {
        None | Some("meet") => (width / w).min(height / h),
        Some("slice") => (width / w).max(height / h),
        _ => return None,
    };
    if words.next().is_some() || !scale.is_finite() || scale <= 0. {
        return None;
    }
    let (vw, vh) = (width / scale, height / scale);
    let (vx, vy) = (x - (vw - w) * ax, y - (vh - h) * ay);
    if [vx, vy, vw, vh].iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut edits = vec![(vb.range_value(), format!("{vx} {vy} {vw} {vh}"))];
    if let Some(a) = aspect {
        edits.push((a.range_value(), "none".to_owned()));
    } else {
        let i = vb.range().start;
        edits.push((i..i, "preserveAspectRatio=\"none\" ".to_owned()));
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut normalized = text;
    for (range, val) in edits {
        normalized.replace_range(range, &val);
    }
    if normalized.len() > MAX_BYTES {
        return None;
    }
    Some(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(normalized)
    ))
}

/// 内嵌 data URL 图片的固有尺寸 (宽, 高, 宽高比)；不能解码时返回 `None`。
/// 列表标记图片（`list-style-image`、`::marker { content: url() }`）用它决定标记盒大小。
pub(crate) fn data_url_intrinsic(src: &str) -> Option<(Option<f64>, Option<f64>, Option<f64>)> {
    let size = Intrinsic::from_data(src).ok()?;
    Some((size.width, size.height, size.ratio))
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Intrinsic {
    width: Option<f64>,
    height: Option<f64>,
    pub ratio: Option<f64>,
}

impl Intrinsic {
    fn new(width: Option<f64>, height: Option<f64>, view_box: Option<&str>) -> Self {
        let ratio = match (width, height) {
            (Some(w), Some(h)) if w > 0. && h > 0. => Some(w / h),
            _ => view_box.and_then(view_ratio),
        };
        Self {
            width,
            height,
            ratio,
        }
    }

    fn from_data(src: &str) -> Result<Self, String> {
        let url = data(src)?;
        if let Some((w, h)) = bitmap_size(&url.bytes)? {
            return Ok(Self::new(Some(f64::from(w)), Some(f64::from(h)), None));
        }
        match url.media_type.as_str() {
            "image/svg+xml" => {
                let text = url.decode_text();
                let doc = svg_document(&text)?;
                let root = doc.root_element();
                // SVG 图片文档里 em 相对根元素的初始字号 medium（16px）。
                let length = |name| {
                    root.attribute(name)
                        .and_then(|v| crate::inline_svg::intrinsic_length(v, 16.))
                };
                Ok(Self::new(
                    length("width"),
                    length("height"),
                    root.attribute("viewBox"),
                ))
            }
            _ => Err("图片格式不支持".into()),
        }
    }

    /// 背景与边框图片的自然尺寸。无法解析时返回 None（按未加载的图片处理）。
    pub(crate) fn of_url(src: &str) -> Option<Self> {
        Self::from_data(src).ok()
    }

    /// 自然宽高（CSS px），缺失为 None。
    pub(crate) fn size(&self) -> [Option<f64>; 2] {
        [self.width, self.height]
    }

    /// 选图结果的密度换算：自然尺寸 = 像素尺寸 ÷ 密度（HTML §4.8.4.3.5 current pixel density）。
    pub(crate) fn scaled(mut self, density: f64) -> Self {
        if density.is_finite() && density > 0. {
            self.width = self.width.map(|w| w / density);
            self.height = self.height.map(|h| h / density);
        }
        self
    }

    /// 带选图结果的固有尺寸：`img` 用 srcset / picture 选中的来源，`video` 用 poster。
    pub(crate) fn of_selected(
        dom: &DomTree,
        id: NodeId,
        selected: Option<&srcset::Selected>,
    ) -> Self {
        match (dom.tag_name(id), selected) {
            (Some("img"), Some(sel)) => Self::from_data(&sel.url)
                .map(|i| i.scaled(sel.density))
                .unwrap_or_else(|_| Self::new(Some(0.), Some(0.), None)),
            (Some("video"), Some(sel)) => Self::from_data(&sel.url)
                .map(|i| i.scaled(sel.density))
                .unwrap_or_default(),
            _ => Self::of(dom, id),
        }
    }

    pub fn of(dom: &DomTree, id: NodeId) -> Self {
        match dom.tag_name(id) {
            Some("img") => dom
                .attr(id, "src")
                .and_then(|src| Self::from_data(src).ok())
                .unwrap_or_else(|| Self::new(Some(0.), Some(0.), None)),
            // Blink `LayoutVideo::GetNaturalDimensions`：没有视频帧时用已加载的 poster 尺寸，
            // 否则没有自然尺寸也没有自然比例（`PhysicalNaturalSizingInfo::None()`），
            // 由替换元素尺寸算法取默认 300×150（见 aspect_ratio.rs `replaced_content_size`）。
            Some("video") => dom
                .attr(id, "poster")
                .and_then(|src| Self::from_data(src).ok())
                .unwrap_or_default(),
            Some("canvas") => {
                let attr = |name, default| {
                    Some(
                        dom.attr(id, name)
                            .and_then(canvas_attribute)
                            .map(f64::from)
                            .unwrap_or(default),
                    )
                };
                Self::new(attr("width", 300.), attr("height", 150.), None)
            }
            // 嵌套浏览上下文没有固有尺寸与比例（HTML §15.4.3），按默认对象尺寸 300×150 解析；
            // `width` / `height` 属性是映射到 CSS 的尺寸提示，不是固有尺寸，见 style.rs。
            Some("iframe") => Self::default(),
            Some("svg") => Self::svg_root(dom, id, 16.),
            _ => Self::default(),
        }
    }

    /// 内联最外层 svg 的固有尺寸与比例（Blink `LayoutSVGRoot::UnscaledIntrinsicSizingInfo`）：
    /// `width` / `height` 属性是非百分比长度时给出固有尺寸，em 相对元素字号；两者都非空时
    /// 比例取宽高比，否则取 viewBox 比例。
    pub(crate) fn svg_root(dom: &DomTree, id: NodeId, font_size: f64) -> Self {
        let length = |name| {
            dom.attr(id, name)
                .and_then(|v| crate::inline_svg::intrinsic_length(v, font_size))
        };
        Self::new(length("width"), length("height"), dom.attr(id, "viewbox"))
    }

    /// CSS Images 3 §5.3 默认尺寸算法（没有指定尺寸）：有两个固有尺寸时取固有尺寸；
    /// 只有一个且有比例时按比例补齐；只有比例时按 contain 放进默认对象尺寸；
    /// 其余缺失的维度取默认对象尺寸（Blink `StyleImage::ImageSize`）。
    pub(crate) fn default_sized(&self, default: (f64, f64)) -> (f64, f64) {
        match (self.width, self.height, self.ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) if r > 0. => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (None, None, Some(r)) if r > 0. => {
                let (dw, dh) = default;
                if dw / r <= dh {
                    (dw, dw / r)
                } else {
                    (dh * r, dh)
                }
            }
            (w, h, _) => (w.unwrap_or(default.0), h.unwrap_or(default.1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;

    const SVG:&str="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 30 10'%3E%3Crect width='30' height='10' fill='green'/%3E%3C/svg%3E";

    #[test]
    fn svg_uses_destination_viewport_and_preserves_aspect_ratio() {
        let image = Image::from_data_url(SVG).unwrap();
        let picture = image.rasterize(48, 40).unwrap();
        assert_eq!(picture.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(picture.pixel(1, 20).unwrap().green(), 128);
        assert_eq!(picture.pixel(47, 39).unwrap().alpha(), 0);
        let none = SVG.replace("viewBox", "preserveAspectRatio='none' viewBox");
        let stretched = Image::from_data_url(&none)
            .unwrap()
            .rasterize(48, 40)
            .unwrap();
        assert_eq!(stretched.pixel(0, 0).unwrap().green(), 128);
    }

    #[test]
    fn png_scales_from_natural_size_and_rejects_large_surfaces() {
        use std::fmt::Write;
        let mut tile = Pixmap::new(18, 12).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let mut src = "data:image/png,".to_owned();
        for byte in tile.encode_png().unwrap() {
            write!(src, "%{byte:02x}").unwrap();
        }
        // 自然尺寸与比例（按比例缩放的尺寸算法见 aspect_ratio.rs `replaced_size` 的单测）。
        let natural = Intrinsic::from_data(&src).unwrap();
        assert_eq!(natural.size(), [Some(18.), Some(12.)]);
        assert_eq!(natural.ratio, Some(1.5));
        let image = Image::from_data_url(&src).unwrap();
        let bitmap = image.rasterize(36, 24).unwrap();
        assert!(bitmap.pixels().iter().all(|p| p.red() == 255));
        assert!(image.rasterize(0, 24).is_err());
        assert!(image.rasterize(u32::MAX, u32::MAX).is_err());
    }

    #[test]
    fn img_in_flow_uses_html_hints_css_and_intrinsic_ratios() {
        let opts = RenderOptions {
            case_id: "sizing".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 2.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let html = format!(
            r#"<!doctype html><style>body{{width:240px;margin:0}}</style><body><img src="{SVG}" width="60"><img src="{SVG}" width="72" style="width:auto;height:12px"><canvas width="100px" height="40px"></canvas><img style="display:block;max-width:120px" src="{SVG}"></body>"#
        );
        let out = render_html(&html, Path::new("."), &opts).unwrap();
        let children = &out.layout_dump.root.children[1].children;
        let dimensions: Vec<_> = children
            .iter()
            .map(|n| (n.rect.width, n.rect.height))
            .collect();
        assert_eq!(
            dimensions,
            [(60., 20.), (36., 12.), (100., 40.), (120., 40.)]
        );
        assert_eq!(children[2].rect.x, 96.);
    }

    #[test]
    fn iframe_is_replaced_with_default_object_size_and_ua_inset_border() {
        let opts = RenderOptions {
            case_id: "iframe".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let html = r#"<!doctype html><style>body{width:240px;margin:0}div{display:block}</style><body><iframe></iframe><iframe width="60" height="20"></iframe><iframe width="50%"></iframe><iframe width="400" style="width:30px;border:0"></iframe><iframe srcdoc="<p>x</p>" style="display:block;height:auto">fallback</iframe></body>"#;
        let out = render_html(html, Path::new("."), &opts).unwrap();
        let children = &out.layout_dump.root.children[1].children;
        let dimensions: Vec<_> = children
            .iter()
            .map(|n| (n.rect.width, n.rect.height))
            .collect();
        // 默认对象尺寸 300×150 没有固有比例：只给宽度时高度仍是 150。
        assert_eq!(
            dimensions,
            [
                (304., 154.),
                (64., 24.),
                (124., 154.),
                (30., 150.),
                (304., 154.)
            ]
        );
    }

    #[test]
    fn image_sources_are_offline_and_restricted() {
        assert!(Image::from_data_url("file:///tmp/a.png").is_err());
        assert!(Image::from_data_url("https://example.org/a.svg").is_err());
        assert!(Image::from_data_url("data:image/png,bad").is_err());
        assert!(Image::from_data_url("data:text/plain,svg").is_err());
        let with_external = SVG.replace("rect", "image href='file:///missing.png'");
        let bitmap = Image::from_data_url(&with_external)
            .unwrap()
            .rasterize(30, 10)
            .unwrap();
        assert!(bitmap.pixels().iter().all(|p| p.alpha() == 0));

        // 嵌套 SVG data URL 同样拒绝，仅放行位图 data URL。
        assert!(!is_raster_data_url(SVG));
        let with_nested_svg = SVG.replace(
            "rect width='30' height='10' fill='green'",
            "image width='30' height='10' href='data:image/svg+xml;base64,PHN2Zy8+'",
        );
        let nested_bitmap = Image::from_data_url(&with_nested_svg)
            .unwrap()
            .rasterize(30, 10)
            .unwrap();
        assert!(nested_bitmap.pixels().iter().all(|p| p.alpha() == 0));
    }

    #[test]
    fn svg_embedded_bitmap_image_rasterizes_through_sandboxed_decoder() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut tile = Pixmap::new(4, 4).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(20, 180, 60, 255));
        let png_url = format!(
            "data:image/png;base64,{}",
            STANDARD.encode(tile.encode_png().unwrap())
        );
        assert!(is_raster_data_url(&png_url));
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 10 10"><image width="10" height="10" xlink:href="{png_url}"/></svg>"#
        );
        let svg_url = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
        let rendered = Image::from_data_url(&svg_url)
            .unwrap()
            .rasterize(20, 20)
            .unwrap();
        let center = rendered.pixel(10, 10).unwrap();
        assert_eq!(
            (center.red(), center.green(), center.blue(), center.alpha()),
            (20, 180, 60, 255)
        );
    }

    #[test]
    fn svg_image_with_nested_clip_path_inside_clip_path_preserves_intersection() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut tile = Pixmap::new(4, 4).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(20, 180, 60, 255));
        let png_url = format!(
            "data:image/png;base64,{}",
            STANDARD.encode(tile.encode_png().unwrap())
        );
        // `usvg` 将 `<clipPath id="outer">` 内带 `clip-path="url(#inner)"` 的子图元封装为带
        // `clip_path` 的子组 `Node::Group`。其有效区域为 `[4, 16) × [4, 16)` 与 `[0, 10) × [0, 20)`
        // 的交集 `[4, 10) × [4, 16)`；不得被错误清零。
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><defs><clipPath id="inner"><rect x="4" y="4" width="12" height="12"/></clipPath><clipPath id="outer"><rect x="0" y="0" width="10" height="20" clip-path="url(#inner)"/></clipPath></defs><g clip-path="url(#outer)"><image width="20" height="20" href="{png_url}"/></g></svg>"#
        );
        let svg_url = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
        let rendered = Image::from_data_url(&svg_url)
            .unwrap()
            .rasterize(20, 20)
            .unwrap();
        let inside = rendered.pixel(7, 10).unwrap();
        assert_eq!(
            (inside.red(), inside.green(), inside.blue(), inside.alpha()),
            (20, 180, 60, 255),
            "交集区域 [4,10)×[4,16) 内的像素应保留原位图颜色"
        );
        for (x, y) in [(2, 10), (12, 10), (7, 2), (7, 18)] {
            let outside = rendered.pixel(x, y).unwrap();
            assert_eq!(outside.alpha(), 0, "交集外部像素 ({x}, {y}) 应被裁剪为透明");
        }
    }
}
