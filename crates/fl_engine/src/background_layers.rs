//! CSS Backgrounds 3 的多层背景：background-image / size / position / repeat /
//! origin / clip / attachment 的列表值与 `background` 简写，以及每层的定位区、
//! 图块尺寸、平铺相位、间距与绘制区（Blink `BackgroundImageGeometry`）。
//! 全仓 background-* 的解析只在这里。渐变层与 `url()` / `image-set()` 图片层走同一套几何：
//! 渐变层按层栅格化（gradient.rs），图片层输出 `image_rect` / `image_pattern`（见 [`paint_image`]）。
//! https://www.w3.org/TR/css-backgrounds-3/#backgrounds
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/core/paint/background_image_geometry.cc
use super::super::css_position::{self, Edge, Keyword, Position, Syntax};
use super::super::{
    image_style::{parse_with_context, ImageValue},
    parse_length_percentage, split_top_level, split_top_level_ws, CascadedColor, LengthContext,
    LengthPercentage,
};
use super::syntax::Gradient;
use crate::{
    fragments::Rect,
    frame::{Clip, Command, Interpolation, Radii, Scene},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoxArea {
    Border,
    Padding,
    Content,
    /// `background-clip: text` 需要字形蒙版，本层不绘制。
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SizeAxis {
    Auto,
    Length(LengthPercentage),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BgSize {
    Cover,
    Contain,
    Explicit(SizeAxis, SizeAxis),
}

/// 平铺方式。背景与 `border-image-repeat` 共用（全仓只此一份）；`Stretch` 只出现在
/// `border-image-repeat`，背景解析不会产生它，几何上按不重复处理。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RepeatStyle {
    #[default]
    Repeat,
    Space,
    Round,
    NoRepeat,
    Stretch,
}

/// `background-attachment`。本引擎的渲染单元不滚动：`local` 等同 `scroll`，
/// `fixed` 以视口为定位区。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Attachment {
    #[default]
    Scroll,
    Fixed,
    Local,
}

/// 一层背景图片：渐变，或 `url()` / `image-set()` 引用的内嵌图片。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum LayerImage {
    Gradient(Box<Gradient>),
    Url(ImageValue),
}

/// 各背景属性的列表值。层数由 background-image 决定，其余列表循环补齐。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Backgrounds {
    /// `None` 为 `none` 或暂不绘制的图片函数（`cross-fade()` 等），仍占据层位置。
    pub(crate) images: Vec<Option<LayerImage>>,
    pub(crate) sizes: Vec<BgSize>,
    pub(crate) x: Vec<Edge>,
    pub(crate) y: Vec<Edge>,
    pub(crate) repeats: Vec<[RepeatStyle; 2]>,
    pub(crate) origins: Vec<BoxArea>,
    pub(crate) clips: Vec<BoxArea>,
    pub(crate) attachments: Vec<Attachment>,
}

impl Default for Backgrounds {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            sizes: vec![BgSize::Explicit(SizeAxis::Auto, SizeAxis::Auto)],
            x: vec![Edge::start()],
            y: vec![Edge::start()],
            repeats: vec![[RepeatStyle::Repeat; 2]],
            origins: vec![BoxArea::Padding],
            clips: vec![BoxArea::Border],
            attachments: vec![Attachment::Scroll],
        }
    }
}

fn nth<T>(list: &[T], i: usize) -> &T {
    &list[i % list.len()]
}

impl Backgrounds {
    /// 是否有需要绘制的图片层（渐变或 url）。
    pub(crate) fn paints(&self) -> bool {
        self.images.iter().any(Option::is_some)
    }

    /// 背景色的裁剪区取最底层（列表末项）的 background-clip。
    pub(crate) fn color_clip(&self) -> BoxArea {
        let n = self.images.len().max(1);
        *nth(&self.clips, n - 1)
    }
}

fn image(token: &str, ctx: LengthContext) -> Option<Option<LayerImage>> {
    let lower = token.trim().to_ascii_lowercase();
    if lower == "none" {
        return Some(None);
    }
    if let Some(g) = Gradient::parse(token, ctx) {
        return Some(Some(LayerImage::Gradient(Box::new(g))));
    }
    if let Some(v) = parse_with_context(token, Some(ctx)) {
        return Some(v.has_candidates().then_some(LayerImage::Url(v)));
    }
    // 其他图片函数暂不绘制，但仍是合法的层。无效的 url 和 image-set 则整条丢弃。
    for prefix in ["cross-fade(", "image("] {
        if lower.starts_with(prefix) && lower.ends_with(')') {
            return Some(None);
        }
    }
    None
}

fn box_area(token: &str, clip: bool) -> Option<BoxArea> {
    Some(match token.to_ascii_lowercase().as_str() {
        "border-box" => BoxArea::Border,
        "padding-box" => BoxArea::Padding,
        "content-box" => BoxArea::Content,
        "text" if clip => BoxArea::Text,
        _ => return None,
    })
}

pub(crate) fn repeat_keyword(token: &str) -> Option<RepeatStyle> {
    Some(match token.to_ascii_lowercase().as_str() {
        "repeat" => RepeatStyle::Repeat,
        "space" => RepeatStyle::Space,
        "round" => RepeatStyle::Round,
        "no-repeat" => RepeatStyle::NoRepeat,
        _ => return None,
    })
}

fn repeat_style(tokens: &[&str]) -> Option<[RepeatStyle; 2]> {
    match tokens {
        [one] => match one.to_ascii_lowercase().as_str() {
            "repeat-x" => Some([RepeatStyle::Repeat, RepeatStyle::NoRepeat]),
            "repeat-y" => Some([RepeatStyle::NoRepeat, RepeatStyle::Repeat]),
            _ => repeat_keyword(one).map(|r| [r, r]),
        },
        [a, b] => Some([repeat_keyword(a)?, repeat_keyword(b)?]),
        _ => None,
    }
}

fn size_axis(token: &str, ctx: LengthContext) -> Option<SizeAxis> {
    if token.eq_ignore_ascii_case("auto") {
        return Some(SizeAxis::Auto);
    }
    let v = parse_length_percentage(token, ctx)?;
    if matches!(v, LengthPercentage::Px(n) | LengthPercentage::Percent(n) if n < 0.) {
        return None;
    }
    Some(SizeAxis::Length(v))
}

fn bg_size(tokens: &[&str], ctx: LengthContext) -> Option<BgSize> {
    match tokens {
        [one] if one.eq_ignore_ascii_case("cover") => Some(BgSize::Cover),
        [one] if one.eq_ignore_ascii_case("contain") => Some(BgSize::Contain),
        [one] => Some(BgSize::Explicit(size_axis(one, ctx)?, SizeAxis::Auto)),
        [a, b] => Some(BgSize::Explicit(size_axis(a, ctx)?, size_axis(b, ctx)?)),
        _ => None,
    }
}

/// 按空白与顶层 `/` 切分（`/` 单独成为一个记号）。
fn tokens(layer: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for word in split_top_level_ws(layer) {
        let parts = split_top_level(word, b'/');
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                out.push("/");
            }
            if !p.is_empty() {
                out.push(p);
            }
        }
    }
    out
}

fn attachment(token: &str) -> Option<Attachment> {
    Some(match token.to_ascii_lowercase().as_str() {
        "scroll" => Attachment::Scroll,
        "fixed" => Attachment::Fixed,
        "local" => Attachment::Local,
        _ => return None,
    })
}

fn position_like(token: &str, ctx: LengthContext) -> bool {
    Keyword::parse(token).is_some() || parse_length_percentage(token, ctx).is_some()
}

#[derive(Default)]
struct ShorthandLayer {
    image: Option<Option<LayerImage>>,
    position: Option<Position>,
    size: Option<BgSize>,
    repeat: Option<[RepeatStyle; 2]>,
    attachment: Option<Attachment>,
    origin: Option<BoxArea>,
    clip: Option<BoxArea>,
    color: Option<CascadedColor>,
}

fn shorthand_layer(layer: &str, last: bool, ctx: LengthContext) -> Option<ShorthandLayer> {
    let toks = tokens(layer);
    let mut out = ShorthandLayer::default();
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        if out.image.is_none() {
            if let Some(img) = image(t, ctx) {
                out.image = Some(img);
                i += 1;
                continue;
            }
        }
        if out.position.is_none() && position_like(t, ctx) {
            let mut end = i;
            while end < toks.len() && end - i < 4 && position_like(toks[end], ctx) {
                end += 1;
            }
            out.position = Some(css_position::parse(&toks[i..end], Syntax::BgPosition, ctx)?);
            i = end;
            if toks.get(i) == Some(&"/") {
                let mut end = i + 1;
                while end < toks.len() && end - i <= 2 {
                    let s = toks[end];
                    if s.eq_ignore_ascii_case("auto")
                        || s.eq_ignore_ascii_case("cover")
                        || s.eq_ignore_ascii_case("contain")
                        || parse_length_percentage(s, ctx).is_some()
                    {
                        end += 1;
                    } else {
                        break;
                    }
                }
                out.size = Some(bg_size(&toks[i + 1..end], ctx)?);
                i = end;
            }
            continue;
        }
        if out.repeat.is_none() {
            let two = toks.get(i + 1).and_then(|n| repeat_style(&[t, *n]));
            if let Some(r) = two {
                out.repeat = Some(r);
                i += 2;
                continue;
            }
            if let Some(r) = repeat_style(&[t]) {
                out.repeat = Some(r);
                i += 1;
                continue;
            }
        }
        if out.attachment.is_none() {
            if let Some(a) = attachment(t) {
                out.attachment = Some(a);
                i += 1;
                continue;
            }
        }
        if let Some(b) = box_area(t, true) {
            if out.origin.is_none() && b != BoxArea::Text {
                out.origin = Some(b);
            } else if out.clip.is_none() {
                out.clip = Some(b);
            } else {
                return None;
            }
            i += 1;
            continue;
        }
        if last && out.color.is_none() {
            if let Some(c) = CascadedColor::parse(t) {
                out.color = Some(c);
                i += 1;
                continue;
            }
        }
        return None;
    }
    Some(out)
}

/// 返回 `None` 表示声明无效。成功时同时给出底色。
pub(super) fn parse_shorthand(
    val: &str,
    ctx: LengthContext,
) -> Option<(Backgrounds, CascadedColor)> {
    let layers = split_top_level(val, b',');
    let mut bg = Backgrounds {
        images: Vec::new(),
        sizes: Vec::new(),
        x: Vec::new(),
        y: Vec::new(),
        repeats: Vec::new(),
        origins: Vec::new(),
        clips: Vec::new(),
        attachments: Vec::new(),
    };
    let mut color = CascadedColor::Absolute([0; 4]);
    let n = layers.len();
    for (i, layer) in layers.iter().enumerate() {
        if layer.trim().is_empty() {
            return None;
        }
        let l = shorthand_layer(layer, i + 1 == n, ctx)?;
        bg.images.push(l.image.unwrap_or(None));
        let p = l.position.unwrap_or_else(Position::origin);
        bg.x.push(p.x);
        bg.y.push(p.y);
        bg.sizes.push(
            l.size
                .unwrap_or(BgSize::Explicit(SizeAxis::Auto, SizeAxis::Auto)),
        );
        bg.repeats
            .push(l.repeat.unwrap_or([RepeatStyle::Repeat; 2]));
        bg.attachments.push(l.attachment.unwrap_or_default());
        let origin = l.origin.unwrap_or(BoxArea::Padding);
        bg.origins.push(origin);
        bg.clips.push(l.clip.unwrap_or(match l.origin {
            Some(o) => o,
            None => BoxArea::Border,
        }));
        if let Some(c) = l.color {
            color = c;
        }
    }
    // 全部为 none 时不保留层，避免无意义的绘制判定。
    if bg.images.iter().all(Option::is_none) {
        bg.images.clear();
    }
    Some((bg, color))
}

/// 单项属性（逗号列表）。返回 `false` 表示声明无效而被忽略。
pub(crate) fn apply_longhand(
    bg: &mut Backgrounds,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    let items = split_top_level(val, b',');
    if items.iter().any(|s| s.trim().is_empty()) {
        return false;
    }
    let each = |f: &dyn Fn(&[&str]) -> bool| items.iter().all(|s| f(&split_top_level_ws(s)));
    match key {
        "background-image" => {
            let mut out = Vec::new();
            for s in &items {
                match image(s, ctx) {
                    Some(img) => out.push(img),
                    None => return false,
                }
            }
            if out.iter().all(Option::is_none) {
                out.clear();
            }
            bg.images = out;
        }
        "background-size" | "-webkit-background-size" => {
            if !each(&|t| bg_size(t, ctx).is_some()) {
                return false;
            }
            bg.sizes = items
                .iter()
                .filter_map(|s| bg_size(&split_top_level_ws(s), ctx))
                .collect();
        }
        "background-position" => {
            let mut xs = Vec::new();
            let mut ys = Vec::new();
            for s in &items {
                let Some(p) = css_position::parse(&split_top_level_ws(s), Syntax::BgPosition, ctx)
                else {
                    return false;
                };
                xs.push(p.x);
                ys.push(p.y);
            }
            bg.x = xs;
            bg.y = ys;
        }
        "background-position-x" | "background-position-y" => {
            let horizontal = key.ends_with('x');
            let mut out = Vec::new();
            for s in &items {
                let Some(e) = axis_position(&split_top_level_ws(s), horizontal, ctx) else {
                    return false;
                };
                out.push(e);
            }
            if horizontal {
                bg.x = out;
            } else {
                bg.y = out;
            }
        }
        "background-repeat" => {
            if !each(&|t| repeat_style(t).is_some()) {
                return false;
            }
            bg.repeats = items
                .iter()
                .filter_map(|s| repeat_style(&split_top_level_ws(s)))
                .collect();
        }
        "background-origin"
        | "-webkit-background-origin"
        | "background-clip"
        | "-webkit-background-clip" => {
            let clip = key.ends_with("clip");
            let mut out = Vec::new();
            for s in &items {
                match box_area(s.trim(), clip) {
                    Some(b) if clip || b != BoxArea::Text => out.push(b),
                    _ => return false,
                }
            }
            if clip {
                bg.clips = out;
            } else {
                bg.origins = out;
            }
        }
        "background-attachment" => {
            let mut out = Vec::new();
            for s in &items {
                match attachment(s.trim()) {
                    Some(a) => out.push(a),
                    None => return false,
                }
            }
            bg.attachments = out;
        }
        _ => return false,
    }
    true
}

fn axis_position(tokens: &[&str], horizontal: bool, ctx: LengthContext) -> Option<Edge> {
    // `[ center | [ <边关键字> <length-percentage>? ] | <length-percentage> ]`：
    // 关键字的计算值与偏移的量法同 `<position>`（Blink `ConsumePositionLonghand`）。
    let side = |t: &str| {
        Keyword::parse(t).filter(|k| match k {
            Keyword::Center => true,
            Keyword::Left | Keyword::Right => horizontal,
            Keyword::Top | Keyword::Bottom => !horizontal,
        })
    };
    match tokens {
        [one] => match Keyword::parse(one) {
            Some(_) => side(one).map(Keyword::edge),
            None => Some(Edge {
                from_end: false,
                offset: parse_length_percentage(one, ctx)?,
            }),
        },
        [k, v] => match side(k)? {
            Keyword::Center => None,
            k => Some(k.edge_with(parse_length_percentage(v, ctx)?)),
        },
        _ => None,
    }
}

// ---------------- 几何 ----------------

/// 一层渐变的绘制方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// 单个图块即可覆盖绘制区：直接在设备坐标上着色。
    Single,
    /// 图块尺寸与相位都落在对齐网格上：按坐标取模平铺，抖动仍用设备坐标。
    Wrap,
    /// 其余平铺（分数尺寸、space 间距）：先栅格化图块，再按像素中心双线性取样。
    Texture,
}

#[derive(Clone, Debug)]
pub(crate) struct LayerGeometry {
    /// 一个图块（原点即平铺相位），CSS px。
    pub(crate) tile: Rect,
    /// 相邻图块之间的间距（background-repeat: space）。
    pub(crate) space: [f64; 2],
    /// 绘制区：裁剪盒与 no-repeat 轴上图块范围的交集。
    pub(crate) dest: Rect,
    /// 裁剪盒与其圆角。
    pub(crate) clip: Rect,
    pub(crate) radii: Radii,
    pub(crate) mode: Mode,
}

fn inset(r: Rect, [t, right, b, l]: [f64; 4]) -> Rect {
    Rect {
        x: r.x + l,
        y: r.y + t,
        width: (r.width - l - right).max(0.),
        height: (r.height - t - b).max(0.),
    }
}

fn snap_rect(r: Rect, snap: &dyn Fn(f64) -> f64) -> Rect {
    let x = snap(r.x);
    let y = snap(r.y);
    Rect {
        x,
        y,
        width: snap(r.x + r.width) - x,
        height: snap(r.y + r.height) - y,
    }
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

/// 盒的输入：边框盒（未对齐）、边框宽、内边距、外圆角，以及边框中线截断量
/// （不透明边框遮盖的圆角在中线结束，见 gradient.rs）。
pub(crate) struct BoxInput {
    pub(crate) border_box: Rect,
    pub(crate) border: [f64; 4],
    pub(crate) padding: [f64; 4],
    pub(crate) radii: Radii,
    pub(crate) trim: [f64; 4],
    pub(crate) transformed: bool,
    /// 视口（CSS px）：`background-attachment: fixed` 的定位区。
    pub(crate) viewport: Rect,
    /// 画布背景（根元素背景传播到画布，CSS Backgrounds 3 §2.11.2）：绘制区为整个画布、
    /// 不受 background-clip 与圆角约束；图片仍按根元素的盒定位。
    pub(crate) canvas: Option<Rect>,
}

/// 图片的固有尺寸（CSS px，已除以 image-set 分辨率）与固有比例。渐变两者皆无。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Natural {
    pub(crate) size: [Option<f64>; 2],
    pub(crate) ratio: Option<f64>,
}

/// CSS Backgrounds 3 §3.9 图块尺寸（Blink `CalculateFillTileSize`）。`area` 为定位区尺寸。
/// 没有固有尺寸与比例的图片（渐变）在 auto、cover、contain 下都取定位区尺寸。
fn tile_size(size: &BgSize, [aw, ah]: [f64; 2], natural: Natural) -> [f64; 2] {
    let ratio = natural.ratio.filter(|r| r.is_finite() && *r > 0.);
    let fit = |cover: bool| match ratio {
        Some(r) => {
            let by_width = if cover { aw / r >= ah } else { aw / r <= ah };
            if by_width {
                [aw, aw / r]
            } else {
                [ah * r, ah]
            }
        }
        None => [aw, ah],
    };
    match size {
        BgSize::Cover => fit(true),
        BgSize::Contain => fit(false),
        BgSize::Explicit(x, y) => {
            let res = |a: &SizeAxis, full: f64| match a {
                SizeAxis::Auto => None,
                SizeAxis::Length(l) => Some(l.resolve(Some(full))),
            };
            let [nw, nh] = natural.size;
            match (res(x, aw), res(y, ah)) {
                (Some(w), Some(h)) => [w, h],
                (Some(w), None) => [w, ratio.map_or(nh.unwrap_or(ah), |r| w / r)],
                (None, Some(h)) => [ratio.map_or(nw.unwrap_or(aw), |r| h * r), h],
                // 两轴 auto：固有尺寸；缺一轴时由比例补全，都缺时按 contain。
                (None, None) => match (nw, nh, ratio) {
                    (Some(w), Some(h), _) => [w, h],
                    (Some(w), None, Some(r)) => [w, w / r],
                    (None, Some(h), Some(r)) => [h * r, h],
                    (None, None, Some(_)) => fit(false),
                    (w, h, None) => [w.unwrap_or(aw), h.unwrap_or(ah)],
                },
            }
        }
    }
}

fn clip_box(input: &BoxInput, area: BoxArea, snap: &dyn Fn(f64) -> f64) -> (Rect, Radii) {
    if let Some(canvas) = input.canvas {
        return (canvas, [[0.; 2]; 4]);
    }
    let outer = snap_rect(input.border_box, snap);
    match area {
        BoxArea::Border | BoxArea::Text => (
            inset(outer, input.trim),
            super::super::inset_radii(input.radii, input.trim),
        ),
        BoxArea::Padding => (
            snap_rect(inset(input.border_box, input.border), snap),
            super::super::inset_radii(input.radii, input.border),
        ),
        BoxArea::Content => {
            let total: [f64; 4] = std::array::from_fn(|i| input.border[i] + input.padding[i]);
            (
                snap_rect(inset(input.border_box, total), snap),
                super::super::inset_radii(input.radii, total),
            )
        }
    }
}

/// 裁剪盒（背景色也用它），供 layout 绘制底色。
pub(crate) fn color_box(input: &BoxInput, area: BoxArea) -> (Rect, Radii) {
    let snap = |p: f64| {
        if input.transformed {
            p
        } else {
            (p + 0.5).floor()
        }
    };
    clip_box(input, area, &snap)
}

/// 第 `i` 层的几何；零尺寸或完全被裁掉时返回 `None`。`natural` 为图片的固有尺寸与比例
/// （渐变为缺省值）。
pub(crate) fn layer(
    bg: &Backgrounds,
    i: usize,
    input: &BoxInput,
    natural: Natural,
) -> Option<LayerGeometry> {
    let snap = |p: f64| {
        if input.transformed {
            p
        } else {
            (p + 0.5).floor()
        }
    };
    let clip_area = *nth(&bg.clips, i);
    if clip_area == BoxArea::Text {
        return None;
    }
    // fixed 以视口为定位区（变换下 Blink 按 scroll 处理）。
    let fixed = *nth(&bg.attachments, i) == Attachment::Fixed && !input.transformed;
    let origin_box = match nth(&bg.origins, i) {
        _ if fixed => input.viewport,
        BoxArea::Border | BoxArea::Text => input.border_box,
        BoxArea::Padding => inset(input.border_box, input.border),
        BoxArea::Content => inset(
            input.border_box,
            std::array::from_fn(|k| input.border[k] + input.padding[k]),
        ),
    };
    let area = snap_rect(origin_box, &snap);
    let (aw, ah) = (area.width, area.height);
    if !(aw > 0. && ah > 0.) {
        return None;
    }
    let mut tile = tile_size(nth(&bg.sizes, i), [aw, ah], natural);
    if !tile.iter().all(|v| v.is_finite()) {
        return None;
    }
    let height_auto = matches!(
        nth(&bg.sizes, i),
        BgSize::Explicit(_, SizeAxis::Auto) | BgSize::Cover | BgSize::Contain
    );
    let width_auto = matches!(
        nth(&bg.sizes, i),
        BgSize::Explicit(SizeAxis::Auto, _) | BgSize::Cover | BgSize::Contain
    );
    let repeat = *nth(&bg.repeats, i);
    // round：调整图块使整数个恰好铺满；另一轴为 auto 且不是 round 时保持比例。
    if repeat[0] == RepeatStyle::Round && tile[0] > 0. {
        let n = (aw / tile[0]).round().max(1.);
        let w = aw / n;
        if height_auto && repeat[1] != RepeatStyle::Round {
            tile[1] *= w / tile[0];
        }
        tile[0] = w;
    }
    if repeat[1] == RepeatStyle::Round && tile[1] > 0. {
        let n = (ah / tile[1]).round().max(1.);
        let h = ah / n;
        if width_auto && repeat[0] != RepeatStyle::Round {
            tile[0] *= h / tile[1];
        }
        tile[1] = h;
    }
    if !(tile[0] > 0. && tile[1] > 0.) {
        return None;
    }
    let (clip, radii) = clip_box(input, clip_area, &snap);
    let mut dest = clip;
    let mut origin = [0.; 2];
    let mut space = [0.; 2];
    let edges = [nth(&bg.x, i), nth(&bg.y, i)];
    let starts = [area.x, area.y];
    let extents = [aw, ah];
    for axis in 0..2 {
        let positioned = starts[axis] + edges[axis].resolve(extents[axis] - tile[axis]);
        let mut mode = match repeat[axis] {
            RepeatStyle::Stretch => RepeatStyle::NoRepeat,
            m => m,
        };
        if mode == RepeatStyle::Space {
            let n = (extents[axis] / tile[axis]).floor();
            if n > 1. {
                // Blink 把间距四舍五入到 1/64 px（LayoutUnit）。
                let gap = (extents[axis] - n * tile[axis]) / (n - 1.);
                space[axis] = (gap * 64.).round() / 64.;
                origin[axis] = starts[axis];
                continue;
            }
            mode = RepeatStyle::NoRepeat;
        }
        origin[axis] = positioned;
        if mode == RepeatStyle::NoRepeat {
            let (lo, hi) = (positioned, positioned + tile[axis]);
            let (d0, d1) = if axis == 0 {
                (dest.x, dest.x + dest.width)
            } else {
                (dest.y, dest.y + dest.height)
            };
            let (n0, n1) = (d0.max(lo), d1.min(hi));
            if n1 <= n0 {
                return None;
            }
            if axis == 0 {
                dest.x = n0;
                dest.width = n1 - n0;
            } else {
                dest.y = n0;
                dest.height = n1 - n0;
            }
        }
    }
    let tile_rect = Rect {
        x: origin[0],
        y: origin[1],
        width: tile[0],
        height: tile[1],
    };
    let single = intersect(tile_rect, dest) == Some(dest);
    // 定位区未对齐的尺寸大于对齐后的尺寸时，Chromium 以独立图块平铺。
    let unsnapped_larger = origin_box.width > aw + 1e-9 || origin_box.height > ah + 1e-9;
    let aligned = tile.iter().all(|v| snap(*v) == *v)
        && origin.iter().all(|v| snap(*v) == *v)
        && space == [0.; 2]
        && !unsnapped_larger;
    let mode = if single {
        Mode::Single
    } else if aligned {
        Mode::Wrap
    } else {
        Mode::Texture
    };
    Some(LayerGeometry {
        tile: tile_rect,
        space,
        dest,
        clip,
        radii,
        mode,
    })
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

/// 第 `i` 层的图片（`url()` / `image-set()`）：与渐变层同一套几何，单个图块即覆盖绘制区时
/// 输出 `image_rect`（源矩形为绘制区在图块里的部分），否则输出以图块定相位、按 space 间距
/// 平铺的 `image_pattern`。裁剪盒带圆角时外包一层圆角裁剪。
pub(crate) fn paint_image(
    scene: &mut Scene,
    bg: &Backgrounds,
    i: usize,
    input: &BoxInput,
    value: &ImageValue,
    rendering: Interpolation,
) {
    let Some(picked) = value.resolve(scene.dpr()) else {
        return;
    };
    let natural = Natural {
        size: picked.natural,
        ratio: picked.ratio,
    };
    let Some(geo) = layer(bg, i, input, natural) else {
        return;
    };
    let tile = geo.tile;
    // SVG 写入具体对象尺寸（图块尺寸，CSS Images 3 §5.2），源坐标即 CSS px。
    let (url, pixels) = if picked.svg {
        match crate::images::sized_svg(&picked.url, [tile.width, tile.height]) {
            Some(u) => (u, [tile.width, tile.height]),
            None => return,
        }
    } else {
        (picked.url, picked.pixels)
    };
    let rounded = geo.radii.iter().any(|c| c[0] > 0. && c[1] > 0.);
    if rounded {
        scene.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(Clip {
                rect: geo.clip,
                radii: geo.radii,
                transform: None,
            }),
            fold: false,
            transformed: false,
        });
    }
    if geo.mode == Mode::Single {
        let full = Rect {
            x: 0.,
            y: 0.,
            width: pixels[0],
            height: pixels[1],
        };
        let source = (geo.dest != tile).then(|| map_rect(geo.dest, tile, full));
        scene.image_rect(&url, geo.dest, source, rendering);
    } else {
        scene.image_pattern(&url, geo.dest, tile, geo.space, None, rendering);
    }
    if rounded {
        scene.commands.push(Command::Pop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 200.,
            viewport_h: 100.,
            percent_base: None,
        }
    }

    fn input(w: f64, h: f64, border: f64) -> BoxInput {
        BoxInput {
            border_box: Rect {
                x: 0.,
                y: 0.,
                width: w,
                height: h,
            },
            border: [border; 4],
            padding: [0.; 4],
            radii: [[0.; 2]; 4],
            trim: [0.; 4],
            transformed: false,
            viewport: Rect {
                x: 0.,
                y: 0.,
                width: 300.,
                height: 200.,
            },
            canvas: None,
        }
    }

    #[test]
    fn shorthand_reads_every_component() {
        let (bg, color) = parse_shorthand(
            "linear-gradient(red, blue) right 10px top / 20px 50% no-repeat content-box padding-box, radial-gradient(red, blue) repeat-x fixed green",
            ctx(),
        )
        .unwrap();
        assert_eq!(bg.images.len(), 2);
        assert!(bg.x[0].from_end);
        assert_eq!(bg.repeats[0], [RepeatStyle::NoRepeat; 2]);
        assert_eq!(bg.origins[0], BoxArea::Content);
        assert_eq!(bg.clips[0], BoxArea::Padding);
        assert_eq!(bg.repeats[1], [RepeatStyle::Repeat, RepeatStyle::NoRepeat]);
        assert_eq!(color, CascadedColor::Absolute([0, 128, 0, 255]));
        assert!(parse_shorthand("red, linear-gradient(red, blue)", ctx()).is_none());
        assert!(parse_shorthand("url(a.png) center/cover", ctx()).is_some());
    }

    #[test]
    fn default_layer_wraps_into_the_border_area() {
        let (bg, _) = parse_shorthand("linear-gradient(red, blue)", ctx()).unwrap();
        let g = layer(&bg, 0, &input(40., 30., 5.), Natural::default()).unwrap();
        assert_eq!(g.mode, Mode::Wrap);
        assert_eq!((g.tile.x, g.tile.width), (5., 30.));
        let g = layer(&bg, 0, &input(40., 30., 0.), Natural::default()).unwrap();
        assert_eq!(g.mode, Mode::Single);
    }

    #[test]
    fn space_and_round_adjust_tiles() {
        let mut bg = Backgrounds::default();
        assert!(apply_longhand(
            &mut bg,
            "background-image",
            "linear-gradient(red, blue)",
            ctx()
        ));
        assert!(apply_longhand(
            &mut bg,
            "background-size",
            "30px 10px",
            ctx()
        ));
        assert!(apply_longhand(
            &mut bg,
            "background-repeat",
            "space round",
            ctx()
        ));
        let g = layer(&bg, 0, &input(100., 25., 0.), Natural::default()).unwrap();
        assert_eq!(g.space[0], 5.);
        assert!((g.tile.height - 25. / 3.).abs() < 1e-9);
        assert_eq!(g.mode, Mode::Texture);
    }

    #[test]
    fn no_repeat_limits_the_destination() {
        let mut bg = Backgrounds::default();
        apply_longhand(
            &mut bg,
            "background-image",
            "linear-gradient(red, blue)",
            ctx(),
        );
        apply_longhand(&mut bg, "background-size", "10px 10px", ctx());
        apply_longhand(&mut bg, "background-repeat", "no-repeat", ctx());
        apply_longhand(&mut bg, "background-position", "center", ctx());
        let g = layer(&bg, 0, &input(50., 30., 0.), Natural::default()).unwrap();
        assert_eq!((g.dest.x, g.dest.y, g.dest.width), (20., 10., 10.));
        assert_eq!(g.mode, Mode::Single);
    }

    /// 16×12 的 PNG（与回归语料 images-background-tiling 同一张）。
    const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAMCAYAAABr5z2BAAABiUlEQVR4nF3SPUgWUBQG4Ee4qTkUoSBoFEFE5JBDRA5Ki3wOETYV1NIQQTUJtQlCNBjRVEGDm0ENGUSDQVC0KBFiZPYNDv0JUYnk4M/nYBw7g3jhDuee956f933rnn7q2jhkSptOO12wps9P7easm7Hko5qqet/tsmSHYl6LcQeM6jCtaJ3BJVzDXrzHQ0ziB9bQkLkTOIWL6MU9RdNlXMcKhvAIf3EQx7E74yoeZP58NhxUrEeBGm5msgO3UMEebKAOi3iJ+5ud/8dDij/tGMEYjuA2uvAGz/AN+3AG57A/Jw58p+JLjPcWqzide47jBn7lhwm8zuKVxA1v/iuqy1hIoqJTnA9J4FncxQCe5HslcYFfUMw2oTnZjnHjHE3WY4UpfM043iUu8M2Kz8FyD17hObrRh8YtHMRawcHJXCdwke8JDubRj+lUIXa/mqPGh60qPE4VZlPKfsXvME2wOpiyRZHQOHxweJsP5jKOfNx6RS0KhALxEEYKp71IJ77b5sQrmT+WJN/xD/mlcPLJU1D3AAAAAElFTkSuQmCC";

    #[test]
    fn url_layers_share_the_list_values_and_shorthand() {
        let (bg, color) = parse_shorthand(
            &format!("url({PNG}) center / 50% auto no-repeat fixed content-box, linear-gradient(red, blue)"),
            ctx(),
        )
        .unwrap();
        assert!(matches!(bg.images[0], Some(LayerImage::Url(_))));
        assert!(matches!(bg.images[1], Some(LayerImage::Gradient(_))));
        assert!(parse_shorthand(&format!("url({PNG}) red, none"), ctx()).is_none());
        let (bg, color2) = parse_shorthand(
            &format!("url({PNG}) center / 50% auto no-repeat fixed content-box red"),
            ctx(),
        )
        .unwrap();
        assert_eq!(color, CascadedColor::Absolute([0; 4]));
        assert_eq!(color2, CascadedColor::Absolute([255, 0, 0, 255]));
        assert_eq!(bg.repeats[0], [RepeatStyle::NoRepeat; 2]);
        assert_eq!(bg.attachments[0], Attachment::Fixed);
        assert_eq!(
            (bg.origins[0], bg.clips[0]),
            (BoxArea::Content, BoxArea::Content)
        );
        assert!(matches!(
            bg.sizes[0],
            BgSize::Explicit(SizeAxis::Length(_), SizeAxis::Auto)
        ));
        // image-set 只留可用的候选；没有可用候选时仍是合法但不绘制的层。
        let mut bg = Backgrounds::default();
        assert!(apply_longhand(
            &mut bg,
            "background-image",
            "image-set(url(a.png) type('image/avif') 1x), none",
            ctx()
        ));
        assert!(bg.images.is_empty());
        assert!(apply_longhand(
            &mut bg,
            "background-attachment",
            "local, fixed",
            ctx()
        ));
        assert_eq!(bg.attachments, [Attachment::Local, Attachment::Fixed]);
        assert!(!apply_longhand(
            &mut bg,
            "background-attachment",
            "sticky",
            ctx()
        ));
    }

    #[test]
    fn tile_size_follows_natural_size_and_ratio() {
        let natural = Natural {
            size: [Some(16.), Some(12.)],
            ratio: Some(16. / 12.),
        };
        let auto = BgSize::Explicit(SizeAxis::Auto, SizeAxis::Auto);
        assert_eq!(tile_size(&auto, [70., 46.], natural), [16., 12.]);
        assert_eq!(tile_size(&BgSize::Cover, [70., 46.], natural), [70., 52.5]);
        let contain = tile_size(&BgSize::Contain, [70., 46.], natural);
        assert_eq!(contain[1], 46.);
        assert!((contain[0] - 46. * 16. / 12.).abs() < 1e-12);
        let half = BgSize::Explicit(SizeAxis::Length(LengthPercentage::Px(20.)), SizeAxis::Auto);
        assert_eq!(tile_size(&half, [70., 46.], natural), [20., 15.]);
        // 渐变没有固有尺寸：auto、cover、contain 都取定位区。
        for size in [auto, BgSize::Cover, BgSize::Contain] {
            assert_eq!(tile_size(&size, [70., 46.], Natural::default()), [70., 46.]);
        }
    }

    #[test]
    fn fixed_layers_are_positioned_against_the_viewport() {
        let mut bg = Backgrounds::default();
        apply_longhand(
            &mut bg,
            "background-image",
            "linear-gradient(red, blue)",
            ctx(),
        );
        apply_longhand(&mut bg, "background-attachment", "fixed", ctx());
        let mut boxed = input(40., 30., 0.);
        boxed.border_box.x = 50.;
        let g = layer(&bg, 0, &boxed, Natural::default()).unwrap();
        assert_eq!((g.tile.x, g.tile.width, g.tile.height), (0., 300., 200.));
        assert_eq!((g.dest.x, g.dest.width), (50., 40.));
        // 变换下按 scroll 处理。
        boxed.transformed = true;
        let g = layer(&bg, 0, &boxed, Natural::default()).unwrap();
        assert_eq!((g.tile.x, g.tile.width), (50., 40.));
    }

    #[test]
    fn canvas_layers_cover_the_canvas_but_position_against_the_root() {
        let (bg, _) =
            parse_shorthand("linear-gradient(red, blue) no-repeat content-box", ctx()).unwrap();
        let mut root = input(100., 50., 4.);
        root.border_box.x = 8.;
        root.canvas = Some(Rect {
            x: 0.,
            y: 0.,
            width: 300.,
            height: 200.,
        });
        let g = layer(&bg, 0, &root, Natural::default()).unwrap();
        assert_eq!((g.tile.x, g.tile.y, g.tile.width), (12., 4., 92.));
        assert_eq!(g.clip.width, 300.);
        assert_eq!((g.dest.x, g.dest.width), (12., 92.));
    }

    #[test]
    fn url_layers_emit_image_rect_or_pattern() {
        let scene_for = |val: &str, border: f64| {
            let (bg, _) = parse_shorthand(val, ctx()).unwrap();
            let mut scene = Scene::new(1., crate::frame::RasterMode::Portable);
            let Some(LayerImage::Url(v)) = bg.images[0].as_ref() else {
                panic!("不是 url 层");
            };
            paint_image(
                &mut scene,
                &bg,
                0,
                &input(40., 30., border),
                v,
                Interpolation::Default,
            );
            scene.commands
        };
        let cmds = scene_for(&format!("url({PNG}) no-repeat 30px 0"), 0.);
        // 定位在 30px，绘制区被裁剪盒截到 10px 宽：源矩形取图块左侧 10 像素。
        assert!(matches!(
            cmds.as_slice(),
            [Command::ImageRect { rect, source: Some(src), .. }]
                if (rect.x, rect.width, rect.height) == (30., 10., 12.)
                    && (src.x, src.width, src.height) == (0., 10., 12.)
        ));
        let cmds = scene_for(&format!("url({PNG}) space"), 2.);
        // space：40 − 4 = 36 放 2 块，间距 4；纵向 26 放 2 块，间距 2。
        assert!(matches!(
            cmds.as_slice(),
            [Command::ImagePattern { area, tile, gap, source: None, .. }]
                if (area.x, area.width) == (0., 40.)
                    && (tile.x, tile.y, tile.width) == (2., 2., 16.)
                    && *gap == [4., 2.]
        ));
    }
}
