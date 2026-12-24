//! 图片与替换元素相关的样式：`object-fit`、`object-position`、`image-rendering`、
//! `aspect-ratio`、`<image>` 中的 `url()` / `image-set()`，以及 `border-image` 全部属性。
//! 只做解析与级联，几何与绘制在 `replaced_paint.rs`。`background-*` 的列表值与简写只在
//! `background_layers.rs` 解析，图片层的 `url()` / `image-set()` 用这里的 [`parse_image`]。
//!
//! 规范：CSS Images 3 §5（object-fit / object-position）、CSS Images 3 §7.1（image-rendering）、
//! CSS Sizing 4 §5（aspect-ratio）、CSS Backgrounds 3 §6（border-image）、
//! CSS Images 4 §2.2（image-set）。无效声明整条丢弃，保留之前的级联值。

use super::css_position::{self, Position, Syntax};
use super::gradient::layers::{repeat_keyword, RepeatStyle};
use super::{
    parse_length_percentage, split_top_level, split_top_level_ws, ComputedStyle, LengthContext,
    LengthPercentage,
};
use crate::css_math::eval_length_px;
use crate::frame::Interpolation;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// `aspect-ratio`：初始值 `auto`。
///
/// `ratio` 按 Blink `StyleAspectRatio::ratio_`（`gfx::SizeF`）存分子与分母两个 float：
/// `16 / 9` 存 `[16, 9]`，单个 `<number>` 存 `[n, 1]`；布局表示在 `aspect_ratio::layout_ratio`
/// 里由它换成 LayoutUnit。任一分量为 0 的退化比例对布局等同 auto（Blink `GetType()`），这里直接存 `None`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AspectRatio {
    pub auto: bool,
    pub ratio: Option<[f32; 2]>,
}

impl Default for AspectRatio {
    fn default() -> Self {
        Self {
            auto: true,
            ratio: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Candidate {
    Url(Arc<str>),
    Gradient(Box<super::gradient::Gradient>),
}

/// CSS Images 4 §2.2。候选只在计算声明时排序，保留每种密度首个受支持的选项。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ImageValue {
    options: Vec<(Candidate, f64)>,
    pub(super) source: super::host_images::Source,
}

impl ImageValue {
    fn selected(&self, dpr: f64) -> Option<&(Candidate, f64)> {
        let next = self.options.partition_point(|(_, scale)| *scale < dpr);
        // 零分辨率是合法的描述符，但图片不能显示或参与自然尺寸除法。
        self.options
            .get(next)
            .or_else(|| self.options.last())
            .filter(|(_, scale)| *scale > 0.)
    }

    pub(crate) fn pick(&self, dpr: f64) -> Option<(&str, f64)> {
        match self.selected(dpr)? {
            (Candidate::Url(url), scale) => Some((url, *scale)),
            _ => None,
        }
    }

    pub(crate) fn gradient(&self, dpr: f64) -> Option<&super::gradient::Gradient> {
        match self.selected(dpr)? {
            (Candidate::Gradient(gradient), _) => Some(gradient),
            _ => None,
        }
    }

    pub(super) fn loaded(&mut self, data: Option<Arc<str>>, density: f64) {
        self.options.clear();
        if let Some(url) = data {
            self.options.push((Candidate::Url(url), density));
        }
    }

    pub(crate) fn has_candidates(&self) -> bool {
        !self.options.is_empty()
    }

    /// 按 DPR 选出候选并读出固有尺寸。只接受内嵌 data URL 图片，无法解析时返回 None
    /// （按未加载的图片处理，该层或边框图片不绘制）。
    pub(crate) fn resolve(&self, dpr: f64) -> Option<PickedImage> {
        let (url, resolution) = self.pick(dpr)?;
        let is_data = url
            .get(..11)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:image/"));
        if !is_data {
            return None;
        }
        let intrinsic = crate::images::Intrinsic::of_url(url)?;
        let [w, h] = intrinsic.size();
        Some(PickedImage {
            url: url.to_owned(),
            natural: [w.map(|v| v / resolution), h.map(|v| v / resolution)],
            ratio: intrinsic.ratio.filter(|r| r.is_finite() && *r > 0.),
            pixels: [w.unwrap_or(0.), h.unwrap_or(0.)],
            svg: url
                .get(..18)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml")),
        })
    }
}

/// 选定的图片：地址、自然尺寸（CSS px，已除以分辨率）、固有比例与图片自身坐标的尺寸。
pub(crate) struct PickedImage {
    pub url: String,
    pub natural: [Option<f64>; 2],
    pub ratio: Option<f64>,
    /// 图片自身坐标中的尺寸：位图为像素数（SVG 由调用方写入具体尺寸）。
    pub pixels: [f64; 2],
    pub svg: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SliceValue {
    Number(f64),
    Percent(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BorderImageWidth {
    Number(f64),
    Length(LengthPercentage),
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BorderImageOutset {
    Number(f64),
    Length(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BorderImage {
    pub source: Option<ImageValue>,
    /// 上、右、下、左。
    pub slice: [SliceValue; 4],
    pub fill: bool,
    pub width: [BorderImageWidth; 4],
    pub outset: [BorderImageOutset; 4],
    /// 水平、垂直。
    pub repeat: [RepeatStyle; 2],
}

impl Default for BorderImage {
    fn default() -> Self {
        Self {
            source: None,
            slice: [SliceValue::Percent(100.); 4],
            fill: false,
            width: [const { BorderImageWidth::Number(1.) }; 4],
            outset: [BorderImageOutset::Number(0.); 4],
            repeat: [RepeatStyle::Stretch; 2],
        }
    }
}

/// 计算样式里的图片相关属性。只有 `image-rendering` 继承。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ImageStyle {
    /// content 的匿名替换盒由渐变直接生成，无外部文件与自然比例。
    pub generated_gradient: bool,
    pub fit: ObjectFit,
    pub position: Option<Position>,
    pub rendering: Interpolation,
    pub aspect: AspectRatio,
    pub border_image: BorderImage,
}

impl ImageStyle {
    pub(crate) fn inherit(parent: &Self) -> Self {
        Self {
            rendering: parent.rendering,
            ..Self::default()
        }
    }

    /// `object-position` 的计算值，初始为 `50% 50%`。百分比相对「容器尺寸 − 对象尺寸」。
    pub(crate) fn object_position(&self) -> Position {
        self.position.clone().unwrap_or_else(Position::center)
    }
}

// ---------------------------------------------------------------- 词法辅助

fn lower(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

use super::css_url;

fn is_gradient(token: &str) -> bool {
    let t = lower(token);
    t.contains("gradient(") && !t.starts_with("url(")
}

/// CSS Images 4 §2.2：分辨率与类型各至多出现一次，可交换顺序。
fn descriptors(rest: &[&str]) -> Option<(f64, bool)> {
    let mut density = None;
    let mut supported = None;
    for part in rest {
        let p = lower(part);
        if let Some(ty) = p.strip_prefix("type(").and_then(|x| x.strip_suffix(')')) {
            if supported.is_some() {
                return None;
            }
            supported = Some(crate::images::supported_type(&css_url::string(ty.trim())?));
        } else if density.replace(resolution::parse(&p)?).is_some() {
            return None;
        }
    }
    Some((density.unwrap_or(1.), supported.unwrap_or(true)))
}

pub(crate) fn parse_image(token: &str) -> Option<ImageValue> {
    parse_with_context(token, None)
}

/// 生成内容的独立渐变与 image-set 里的渐变使用相同的选图与布局流程。
pub(super) fn parse_generated(token: &str, ctx: LengthContext) -> Option<ImageValue> {
    if let Some(gradient) = super::gradient::Gradient::parse_image(token, ctx) {
        Some(ImageValue {
            options: vec![(Candidate::Gradient(Box::new(gradient)), 1.)],
            source: Default::default(),
        })
    } else {
        parse_with_context(token, Some(ctx))
    }
}

/// 背景和形状提供长度上下文，以便为渐变候选计算相对长度。相同密度按声明顺序取首项。
pub(crate) fn parse_with_context(token: &str, ctx: Option<LengthContext>) -> Option<ImageValue> {
    if let Some(url) = css_url::parse_url(token) {
        return Some(ImageValue {
            options: vec![(Candidate::Url(url.into()), 1.)],
            source: Default::default(),
        });
    }
    let t = token.trim();
    let open = t.find('(')?;
    let name = t[..open].to_ascii_lowercase();
    if !matches!(name.as_str(), "image-set" | "-webkit-image-set") {
        return None;
    }
    let args = t[open + 1..].strip_suffix(')')?;
    let mut options = Vec::new();
    for option in split_top_level(args, b',') {
        let parts = split_top_level_ws(option);
        let (first, rest) = parts.split_first()?;
        let (density, supported) = descriptors(rest)?;
        let item = if let Some(url) = css_url::url_or_string(first) {
            Candidate::Url(url.into())
        } else {
            Candidate::Gradient(Box::new(super::gradient::Gradient::parse_image(
                first, ctx?,
            )?))
        };
        if supported {
            options.push((item, density));
        }
    }
    options.sort_by(|a, b| a.1.total_cmp(&b.1));
    options.dedup_by(|a, b| a.1 == b.1);
    Some(ImageValue {
        options,
        source: Default::default(),
    })
}

#[path = "image_resolution.rs"]
mod resolution;

/// 把顶层的 `/` 拆成独立记号（`center/cover` → `center`、`/`、`cover`）。
fn tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for t in split_top_level_ws(value) {
        let parts = split_top_level(t, b'/');
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                out.push("/".to_owned());
            }
            if !part.is_empty() {
                out.push((*part).to_owned());
            }
        }
    }
    out
}

fn parse_number(t: &str) -> Option<f64> {
    t.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_length(t: &str, ctx: LengthContext) -> Option<f64> {
    let t = t.trim();
    if t.ends_with('%') {
        return None;
    }
    if parse_number(t).is_some_and(|v| v != 0.) {
        return None;
    }
    eval_length_px(t, ctx)
}

// ---------------------------------------------------------------- border-image

fn parse_slice(parts: &[&str]) -> Option<([SliceValue; 4], bool)> {
    let mut fill = false;
    let mut values = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if p.eq_ignore_ascii_case("fill") {
            // fill 只能出现在首或尾。
            if fill || (i != 0 && i + 1 != parts.len()) {
                return None;
            }
            fill = true;
            continue;
        }
        let v = if let Some(pct) = p.strip_suffix('%') {
            SliceValue::Percent(parse_number(pct).filter(|v| *v >= 0.)?)
        } else {
            SliceValue::Number(parse_number(p).filter(|v| *v >= 0.)?)
        };
        values.push(v);
    }
    Some((four(&values)?, fill))
}

/// 1 到 4 个值按上、右、下、左展开。
fn four<T: Clone>(v: &[T]) -> Option<[T; 4]> {
    match v {
        [a] => Some([a.clone(), a.clone(), a.clone(), a.clone()]),
        [a, b] => Some([a.clone(), b.clone(), a.clone(), b.clone()]),
        [a, b, c] => Some([a.clone(), b.clone(), c.clone(), b.clone()]),
        [a, b, c, d] => Some([a.clone(), b.clone(), c.clone(), d.clone()]),
        _ => None,
    }
}

fn parse_bi_width(parts: &[&str], ctx: LengthContext) -> Option<[BorderImageWidth; 4]> {
    let values: Option<Vec<_>> = parts
        .iter()
        .map(|p| {
            if p.eq_ignore_ascii_case("auto") {
                return Some(BorderImageWidth::Auto);
            }
            if let Some(n) = parse_number(p) {
                return (n >= 0.).then_some(BorderImageWidth::Number(n));
            }
            let v = parse_length_percentage(p, ctx)?;
            if matches!(v, LengthPercentage::Px(n) | LengthPercentage::Percent(n) if n < 0.) {
                return None;
            }
            Some(BorderImageWidth::Length(v))
        })
        .collect();
    four(&values?)
}

fn parse_bi_outset(parts: &[&str], ctx: LengthContext) -> Option<[BorderImageOutset; 4]> {
    let values: Option<Vec<_>> = parts
        .iter()
        .map(|p| {
            if let Some(n) = parse_number(p) {
                return (n >= 0.).then_some(BorderImageOutset::Number(n));
            }
            let v = parse_length(p, ctx)?;
            (v >= 0.).then_some(BorderImageOutset::Length(v))
        })
        .collect();
    four(&values?)
}

/// `border-image-repeat` 的关键字：背景的平铺关键字去掉 `no-repeat`，加上 `stretch`。
fn bi_repeat_keyword(t: &str) -> Option<RepeatStyle> {
    if t.trim().eq_ignore_ascii_case("stretch") {
        return Some(RepeatStyle::Stretch);
    }
    repeat_keyword(t.trim()).filter(|r| *r != RepeatStyle::NoRepeat)
}

fn parse_bi_repeat(parts: &[&str]) -> Option<[RepeatStyle; 2]> {
    match parts {
        [a] => bi_repeat_keyword(a).map(|r| [r, r]),
        [a, b] => Some([bi_repeat_keyword(a)?, bi_repeat_keyword(b)?]),
        _ => None,
    }
}

/// `border-image` 简写：`<source> || <slice> [/ <width> | / <width>? / <outset>]? || <repeat>`。
fn parse_border_image(val: &str, ctx: LengthContext) -> Option<BorderImage> {
    let toks = tokens(val);
    let mut out = BorderImage::default();
    let (mut seen_source, mut seen_slice, mut seen_repeat) = (false, false, false);
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].as_str();
        if !seen_source
            && (t.eq_ignore_ascii_case("none") || parse_image(t).is_some() || is_gradient(t))
        {
            seen_source = true;
            out.source = parse_image(t);
            i += 1;
            continue;
        }
        if !seen_repeat && bi_repeat_keyword(t).is_some() {
            seen_repeat = true;
            let mut j = i + 1;
            if toks.get(j).is_some_and(|n| bi_repeat_keyword(n).is_some()) {
                j += 1;
            }
            let parts: Vec<&str> = toks[i..j].iter().map(String::as_str).collect();
            out.repeat = parse_bi_repeat(&parts)?;
            i = j;
            continue;
        }
        if !seen_slice
            && (t.eq_ignore_ascii_case("fill") || parse_number(t.trim_end_matches('%')).is_some())
        {
            seen_slice = true;
            let mut j = i;
            while j < toks.len()
                && (toks[j].eq_ignore_ascii_case("fill")
                    || parse_number(toks[j].trim_end_matches('%')).is_some())
            {
                j += 1;
            }
            let parts: Vec<&str> = toks[i..j].iter().map(String::as_str).collect();
            let (slice, fill) = parse_slice(&parts)?;
            out.slice = slice;
            out.fill = fill;
            i = j;
            // 可选的 / width / outset。
            let group = |start: usize| -> usize {
                let mut k = start;
                while k < toks.len()
                    && toks[k] != "/"
                    && bi_repeat_keyword(&toks[k]).is_none()
                    && parse_image(&toks[k]).is_none()
                    && !toks[k].eq_ignore_ascii_case("none")
                    && k - start < 4
                {
                    k += 1;
                }
                k
            };
            if toks.get(i).map(String::as_str) == Some("/") {
                let start = i + 1;
                let end = group(start);
                let has_width = end > start;
                if has_width {
                    let parts: Vec<&str> = toks[start..end].iter().map(String::as_str).collect();
                    out.width = parse_bi_width(&parts, ctx)?;
                }
                i = end;
                if toks.get(i).map(String::as_str) == Some("/") {
                    let end = group(i + 1);
                    if end == i + 1 {
                        return None;
                    }
                    let parts: Vec<&str> = toks[i + 1..end].iter().map(String::as_str).collect();
                    out.outset = parse_bi_outset(&parts, ctx)?;
                    i = end;
                } else if !has_width {
                    return None;
                }
            }
            continue;
        }
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------- 级联入口

/// 返回 true 表示本模块已处理（含无效值丢弃）。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !matches!(
        key,
        "object-fit" | "object-position" | "image-rendering" | "aspect-ratio"
    ) && !key.starts_with("border-image")
    {
        return false;
    }
    let v = lower(val);
    let reset = matches!(v.as_str(), "initial" | "unset" | "revert" | "revert-layer");
    let inherit = v == "inherit";
    let img = &mut style.image;
    match key {
        "object-fit" => {
            let fit = match v.as_str() {
                "fill" => ObjectFit::Fill,
                "contain" => ObjectFit::Contain,
                "cover" => ObjectFit::Cover,
                "none" => ObjectFit::None,
                "scale-down" => ObjectFit::ScaleDown,
                _ if reset => ObjectFit::Fill,
                _ if inherit => parent.image.fit,
                _ => return true,
            };
            img.fit = fit;
        }
        "object-position" => {
            if reset {
                img.position = None;
            } else if inherit {
                img.position.clone_from(&parent.image.position);
            } else if let Some(p) =
                css_position::parse(&split_top_level_ws(val), Syntax::Position, ctx)
            {
                img.position = Some(p);
            }
        }
        "image-rendering" => {
            // Chromium 158 接受 auto、-webkit-optimize-contrast、pixelated 与 crisp-edges
            // （css_parser_fast_paths.cc）；smooth / high-quality 声明无效。
            // `ComputedStyle::GetInterpolationQuality`：pixelated 与 crisp-edges 都是最近邻。
            img.rendering = match v.as_str() {
                "auto" | "initial" | "revert" | "revert-layer" => Interpolation::Default,
                "pixelated" | "crisp-edges" => Interpolation::None,
                "-webkit-optimize-contrast" => Interpolation::Low,
                "inherit" | "unset" => parent.image.rendering,
                _ => return true,
            };
        }
        "aspect-ratio" => {
            if reset {
                img.aspect = AspectRatio::default();
            } else if inherit {
                img.aspect = parent.image.aspect;
            } else if let Some(a) = parse_aspect_ratio(&v) {
                img.aspect = a;
            }
        }
        "border-image" => {
            if reset {
                img.border_image = BorderImage::default();
            } else if inherit {
                img.border_image.clone_from(&parent.image.border_image);
            } else if let Some(b) = parse_border_image(val, ctx) {
                img.border_image = b;
            }
        }
        "border-image-source" => {
            if reset || v == "none" {
                img.border_image.source = None;
            } else if inherit {
                img.border_image
                    .source
                    .clone_from(&parent.image.border_image.source);
            } else if let Some(i) = parse_image(val) {
                img.border_image.source = Some(i);
            } else if is_gradient(val) {
                img.border_image.source = None;
            }
        }
        "border-image-slice" => {
            let d = BorderImage::default();
            if reset {
                (img.border_image.slice, img.border_image.fill) = (d.slice, d.fill);
            } else if inherit {
                img.border_image.slice = parent.image.border_image.slice;
                img.border_image.fill = parent.image.border_image.fill;
            } else if let Some((s, f)) = parse_slice(&split_top_level_ws(val)) {
                (img.border_image.slice, img.border_image.fill) = (s, f);
            }
        }
        "border-image-width" => {
            if reset {
                img.border_image.width = BorderImage::default().width;
            } else if inherit {
                img.border_image
                    .width
                    .clone_from(&parent.image.border_image.width);
            } else if let Some(w) = parse_bi_width(&split_top_level_ws(val), ctx) {
                img.border_image.width = w;
            }
        }
        "border-image-outset" => {
            if reset {
                img.border_image.outset = BorderImage::default().outset;
            } else if inherit {
                img.border_image.outset = parent.image.border_image.outset;
            } else if let Some(o) = parse_bi_outset(&split_top_level_ws(val), ctx) {
                img.border_image.outset = o;
            }
        }
        "border-image-repeat" => {
            if reset {
                img.border_image.repeat = BorderImage::default().repeat;
            } else if inherit {
                img.border_image.repeat = parent.image.border_image.repeat;
            } else if let Some(r) = parse_bi_repeat(&split_top_level_ws(val)) {
                img.border_image.repeat = r;
            }
        }
        _ => return false,
    }
    true
}

/// `auto || <ratio>`；`<ratio>` 为 `<number> [/ <number>]?`，任一为 0 时视为退化比例（等同 auto）。
fn parse_aspect_ratio(v: &str) -> Option<AspectRatio> {
    if v == "auto" {
        return Some(AspectRatio::default());
    }
    let mut auto = false;
    let mut rest = v.trim();
    if let Some(r) = rest.strip_prefix("auto") {
        auto = true;
        rest = r.trim();
    } else if let Some(r) = rest.strip_suffix("auto") {
        auto = true;
        rest = r.trim();
    }
    let (a, b) = match rest.split_once('/') {
        Some((a, b)) => (parse_number(a)?, parse_number(b)?),
        None => (parse_number(rest)?, 1.),
    };
    if a < 0. || b < 0. {
        return None;
    }
    // `CSSPrimitiveValue::GetFloatValue`：double 饱和转换为 float。
    let float = |v: f64| v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
    let (a, b) = (float(a), float(b));
    let ratio = (a > 0. && b > 0.).then_some([a, b]);
    Some(AspectRatio { auto, ratio })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 400.,
            viewport_h: 800.,
            percent_base: None,
        }
    }

    #[test]
    fn image_rendering_keywords_follow_blink() {
        let parent = ComputedStyle::root_default(16., super::super::LineHeight::Normal);
        let mut style = parent.clone();
        // Chromium 158 接受 crisp-edges，按最近邻绘制；smooth 仍是无效声明。
        assert!(apply(
            &mut style,
            &parent,
            "image-rendering",
            "crisp-edges",
            ctx()
        ));
        assert_eq!(style.image.rendering, Interpolation::None);
        apply(&mut style, &parent, "image-rendering", "smooth", ctx());
        assert_eq!(style.image.rendering, Interpolation::None);
    }

    #[test]
    fn object_position_uses_the_shared_position_grammar() {
        let parent = ComputedStyle::root_default(16., super::super::LineHeight::Normal);
        let mut style = parent.clone();
        apply(
            &mut style,
            &parent,
            "object-position",
            "right 10px bottom 20%",
            ctx(),
        );
        let p = style.image.object_position();
        assert!(p.x.from_end && p.y.from_end);
        assert_eq!((p.x.resolve(100.), p.y.resolve(100.)), (90., 80.));
        apply(&mut style, &parent, "object-position", "bottom left", ctx());
        let p = style.image.object_position();
        assert_eq!((p.x.resolve(10.), p.y.resolve(10.)), (0., 10.));
        // CfT 158：object-position 不接受 `<bg-position>` 的三值写法，非法声明保留原值。
        apply(
            &mut style,
            &parent,
            "object-position",
            "right 10px bottom",
            ctx(),
        );
        apply(&mut style, &parent, "object-position", "left right", ctx());
        let p = style.image.object_position();
        assert_eq!((p.x.resolve(10.), p.y.resolve(10.)), (0., 10.));
    }

    #[test]
    fn border_image_shorthand() {
        let b = parse_border_image("url(a.png) 30 fill / 2 / 4px round space", ctx()).unwrap();
        assert!(b.fill);
        assert_eq!(b.slice[0], SliceValue::Number(30.));
        assert_eq!(b.width[1], BorderImageWidth::Number(2.));
        assert_eq!(b.outset[2], BorderImageOutset::Length(4.));
        assert_eq!(b.repeat, [RepeatStyle::Round, RepeatStyle::Space]);
        assert!(parse_border_image("url(a.png) 30 / / ", ctx()).is_none());
    }

    #[test]
    fn image_set_picks_by_dpr() {
        let i =
            parse_image("image-set(url(a) 1x, url(b) 2x, url(c) type('image/avif') 3x)").unwrap();
        assert_eq!(i.options.len(), 2);
        assert_eq!(i.pick(1.5), Some(("b", 2.)));
        assert_eq!(i.pick(3.), Some(("b", 2.)));
        assert_eq!(i.pick(1.), Some(("a", 1.)));
    }

    #[test]
    fn image_selection_rejects_invalid_options_and_preserves_first_density() {
        for input in [
            "image-set('a' 1x 2x)",
            "image-set(url(a) type(b))",
            "image-set('a' type('image/png') type('image/webp'))",
            "image-set('a' -1x)",
            "image-set(image-set(url(a) 1x) 2x)",
        ] {
            assert!(parse_image(input).is_none(), "{input}");
        }
        let mixed = parse_image("image-set('a' 96dpi, 'b' calc(2 * 1x), 'c' 2dppx)").unwrap();
        assert_eq!(mixed.pick(3.), Some(("b", 2.)));
        for s in ["0x", "calc(0dppx * -1)"] {
            let image = parse_image(&format!("image-set('not-loaded.png' {s})")).unwrap();
            assert!(image.pick(1.).is_none());
        }
    }

    #[test]
    fn aspect_ratio_values() {
        assert_eq!(parse_aspect_ratio("16 / 9").unwrap().ratio, Some([16., 9.]));
        let a = parse_aspect_ratio("auto 2").unwrap();
        assert!(a.auto);
        assert_eq!(a.ratio, Some([2., 1.]));
        assert_eq!(parse_aspect_ratio("0 / 1").unwrap().ratio, None);
        assert!(parse_aspect_ratio("-1").is_none());
    }
}
