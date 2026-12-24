//! SVG 绘制属性（SVG 2 §13 / §11 / CSS Fill and Stroke 3）的层叠与继承。
//!
//! 对照 Blink：SVG 元素的呈现属性（`fill="red"`）在 `SVGElement::CollectStyleForPresentationAttribute`
//! 里映射成作者层、特异性 0、排在全部作者规则之前的声明；作者样式表与 `style` 属性照常覆盖。
//! 这里把呈现属性注入同一条声明流（见 [`presentation`]），值按 Blink 的属性解析规则校验，
//! 解析失败的声明整条丢弃（CSS Syntax 3 §8），所以无效值不会落到 usvg 的宽松解析里。
//!
//! 计算值保存为规范化后的字符串：颜色转成 `rgba()`，绝对长度转成 px（百分比保留，
//! 相对最近 SVG 视口在 usvg 里解析），关键字小写。序列化见 `inline_svg.rs`。
use super::{parse_color, ComputedStyle};
use crate::css_math::{eval_length_px, LengthContext};
use crate::dom::{DomTree, NodeId, NodeKind};
use std::collections::{BTreeMap, BTreeSet};

/// 值的语法类别，决定校验与规范化方式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// `<paint>`：none | currentColor | <color> | <url> [none | <color>]? | context-fill | context-stroke。
    Paint,
    /// `<color>` 或 currentColor（stop-color）。
    Color,
    /// `<number> | <percentage>`，计算值钳到 [0, 1]。
    Alpha,
    /// 非负 `<length-percentage>`。
    NonNegLength,
    /// 任意 `<length-percentage>`。
    Length,
    /// `rx` / `ry`：auto | 非负 `<length-percentage>`。
    Radius,
    /// none | 非负 `<length-percentage>` 列表（逗号或空白分隔）。
    DashArray,
    /// 非负 `<number>`。
    NonNegNumber,
    /// none | `<url>`。
    Marker,
    /// none | path(<string>)。
    PathData,
    /// 关键字集合。
    Keyword(&'static [&'static str]),
    /// normal | [fill || stroke || markers]。
    PaintOrder,
    /// none | `<url>` | CSS 滤镜函数列表（usvg 自行解析函数）。
    Filter,
}

struct Prop {
    name: &'static str,
    kind: Kind,
    inherited: bool,
    /// 初始值的规范化字符串；`initial` 与无父值的 `inherit` 都取它。
    initial: &'static str,
    /// 是否是呈现属性（SVG 2 §6.6 表格 + Blink `SVGElement::CssPropertyIdForSVGAttributeName`）。
    presentation: bool,
}

const fn p(
    name: &'static str,
    kind: Kind,
    inherited: bool,
    initial: &'static str,
    presentation: bool,
) -> Prop {
    Prop {
        name,
        kind,
        inherited,
        initial,
        presentation,
    }
}

/// 本模块负责的属性。几何属性（cx 等）只接收 CSS 声明，呈现属性形式由序列化原样转交。
const PROPS: &[Prop] = &[
    p("fill", Kind::Paint, true, "rgba(0,0,0,1)", true),
    p("fill-opacity", Kind::Alpha, true, "1", true),
    p(
        "fill-rule",
        Kind::Keyword(&["nonzero", "evenodd"]),
        true,
        "nonzero",
        true,
    ),
    p("stroke", Kind::Paint, true, "none", true),
    p("stroke-width", Kind::NonNegLength, true, "1", true),
    p("stroke-opacity", Kind::Alpha, true, "1", true),
    p("stroke-dasharray", Kind::DashArray, true, "none", true),
    p("stroke-dashoffset", Kind::Length, true, "0", true),
    // Blink 不接受 SVG 2 的 miter-clip 与 arcs（css_properties.json5 的 stroke-linejoin）。
    p(
        "stroke-linecap",
        Kind::Keyword(&["butt", "round", "square"]),
        true,
        "butt",
        true,
    ),
    p(
        "stroke-linejoin",
        Kind::Keyword(&["miter", "round", "bevel"]),
        true,
        "miter",
        true,
    ),
    p("stroke-miterlimit", Kind::NonNegNumber, true, "4", true),
    p("marker-start", Kind::Marker, true, "none", true),
    p("marker-mid", Kind::Marker, true, "none", true),
    p("marker-end", Kind::Marker, true, "none", true),
    p("paint-order", Kind::PaintOrder, true, "normal", true),
    p(
        "shape-rendering",
        Kind::Keyword(&["auto", "optimizeSpeed", "crispEdges", "geometricPrecision"]),
        true,
        "auto",
        true,
    ),
    p(
        "visibility",
        Kind::Keyword(&["visible", "hidden", "collapse"]),
        true,
        "visible",
        true,
    ),
    p(
        "vector-effect",
        Kind::Keyword(&["none", "non-scaling-stroke"]),
        false,
        "none",
        true,
    ),
    p("stop-color", Kind::Color, false, "rgba(0,0,0,1)", true),
    p("stop-opacity", Kind::Alpha, false, "1", true),
    // 资源引用与滤镜相关的绘制属性（Filter Effects 1 §16、CSS Masking 1 §6 / §7）。
    p("filter", Kind::Filter, false, "none", true),
    p("mask", Kind::Marker, false, "none", true),
    p("clip-path", Kind::Marker, false, "none", true),
    p(
        "clip-rule",
        Kind::Keyword(&["nonzero", "evenodd"]),
        true,
        "nonzero",
        true,
    ),
    p(
        "mask-type",
        Kind::Keyword(&["luminance", "alpha"]),
        false,
        "luminance",
        true,
    ),
    p("flood-color", Kind::Color, false, "rgba(0,0,0,1)", true),
    p("flood-opacity", Kind::Alpha, false, "1", true),
    p(
        "lighting-color",
        Kind::Color,
        false,
        "rgba(255,255,255,1)",
        true,
    ),
    p(
        "color-interpolation-filters",
        Kind::Keyword(&["auto", "sRGB", "linearRGB"]),
        true,
        "linearRGB",
        true,
    ),
    // SVG 2 几何属性（Blink 只对 CSS 声明生效，呈现属性形式由 usvg 读原始属性）。
    p("cx", Kind::Length, false, "0", false),
    p("cy", Kind::Length, false, "0", false),
    p("r", Kind::NonNegLength, false, "0", false),
    p("rx", Kind::Radius, false, "auto", false),
    p("ry", Kind::Radius, false, "auto", false),
    p("x", Kind::Length, false, "0", false),
    p("y", Kind::Length, false, "0", false),
    p("d", Kind::PathData, false, "none", false),
];

/// 与 HTML 盒共用的属性：本模块记录 SVG 计算值后仍交给后续处理器
/// （fx_style 的 `filter`、clip_path 的 `clip-path`），不截断级联链。
pub(crate) const SHARED: &[&str] = &["filter", "mask", "clip-path"];

/// 几何属性名：序列化时写成 XML 属性，其余写进 `style`。
pub(crate) const GEOMETRY: &[&str] = &["cx", "cy", "r", "rx", "ry", "x", "y", "d"];

fn prop(name: &str) -> Option<&'static Prop> {
    PROPS.iter().find(|p| p.name == name)
}

/// 一个元素的 SVG 绘制属性。`computed` 含继承来的值；`declared` 记录本元素自己的
/// 级联结果（包括呈现属性），序列化内层元素时只写这些，继承交给 SVG 树本身。
#[derive(Debug, Clone, Default)]
pub(crate) struct SvgStyle {
    computed: BTreeMap<&'static str, String>,
    declared: BTreeSet<&'static str>,
}

impl SvgStyle {
    /// 子元素起点：只带可继承属性，本元素声明集合清空。
    pub(crate) fn inherit_from(parent: &SvgStyle) -> Self {
        Self {
            computed: parent
                .computed
                .iter()
                .filter(|(k, _)| prop(k).is_some_and(|p| p.inherited))
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            declared: BTreeSet::new(),
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.computed.get(name).map(String::as_str)
    }

    /// 本元素自己声明过的属性及计算值（按属性名排序，输出稳定）。
    pub(crate) fn declared(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.declared
            .iter()
            .filter_map(|&k| self.computed.get(k).map(|v| (k, v.as_str())))
    }

    /// 最外层 svg 需要的全部值：从 HTML 祖先继承来的可继承属性加上本元素声明。
    pub(crate) fn effective(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.computed
            .iter()
            .filter(|(k, _)| self.declared.contains(*k) || prop(k).is_some_and(|p| p.inherited))
            .map(|(k, v)| (*k, v.as_str()))
    }
}

/// 级联入口：`key` 属于本模块时返回 true（值无效也算已处理，按 CSS 丢弃整条声明）。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) -> bool {
    if key == "marker" {
        // CSS Fill and Stroke / SVG 2 §11.6.1：`marker` 简写同时设置三个方向。
        for name in ["marker-start", "marker-mid", "marker-end"] {
            assign(style, parent, prop(name).unwrap(), value, ctx);
        }
        return true;
    }
    let Some(p) = prop(key) else {
        return false;
    };
    assign(style, parent, p, value, ctx);
    !SHARED.contains(&p.name)
}

fn assign(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    p: &'static Prop,
    value: &str,
    ctx: LengthContext,
) {
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    let computed = match lower.as_str() {
        "inherit" => parent
            .svg
            .get(p.name)
            .map_or_else(|| p.initial.to_owned(), str::to_owned),
        "initial" => p.initial.to_owned(),
        "unset" | "revert" | "revert-layer" if p.inherited => parent
            .svg
            .get(p.name)
            .map_or_else(|| p.initial.to_owned(), str::to_owned),
        "unset" | "revert" | "revert-layer" => p.initial.to_owned(),
        _ => match normalize(p.kind, v, ctx) {
            Some(s) => s,
            None => return,
        },
    };
    style.svg.computed.insert(p.name, computed);
    style.svg.declared.insert(p.name);
}

/// 按属性语法校验并规范化；无效返回 None。
fn normalize(kind: Kind, raw: &str, ctx: LengthContext) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    match kind {
        Kind::Paint => paint(raw),
        Kind::Color => color(raw),
        Kind::Alpha => alpha(raw),
        Kind::NonNegLength => length(raw, ctx).filter(|s| !s.starts_with('-')),
        Kind::Length => length(raw, ctx),
        Kind::Radius => {
            if lower == "auto" {
                Some(lower)
            } else {
                length(raw, ctx).filter(|s| !s.starts_with('-'))
            }
        }
        Kind::DashArray => dash_array(raw, ctx),
        Kind::NonNegNumber => number(raw).filter(|n| *n >= 0.).map(fmt_num),
        Kind::Marker => {
            if lower == "none" {
                Some(lower)
            } else {
                url(raw).map(|id| format!("url(#{id})"))
            }
        }
        Kind::PathData => path_data(raw),
        // 关键字大小写不敏感；输出用 SVG 的规范写法（usvg 按原样匹配 `crispEdges` 等）。
        Kind::Keyword(set) => set
            .iter()
            .find(|k| k.eq_ignore_ascii_case(raw.trim()))
            .map(|k| (*k).to_owned()),
        Kind::PaintOrder => paint_order(&lower),
        Kind::Filter => {
            if lower.trim() == "none" {
                Some("none".into())
            } else if let Some(id) = url(raw) {
                Some(format!("url(#{id})"))
            } else if raw.contains('(') && !raw.contains(['<', '>', '"', ';']) {
                // 滤镜函数原样交给 usvg（svgtypes 解析 blur() / drop-shadow() 等）。
                Some(raw.trim().to_owned())
            } else {
                None
            }
        }
    }
}

fn number(raw: &str) -> Option<f64> {
    let t = raw.trim();
    // CSS <number> 不接受 `1.` 与十六进制等 Rust 能解析的写法之外的形式；这里只拒绝 inf / nan。
    if t.is_empty()
        || t.chars()
            .any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
    {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// f32 精度输出：Blink 的 SVG 长度与 usvg 都按 f32 保存，避免双精度尾差改变取整。
fn fmt_num(v: f64) -> String {
    let f = v as f32;
    if f == 0. {
        "0".into()
    } else {
        format!("{f}")
    }
}

fn alpha(raw: &str) -> Option<String> {
    let t = raw.trim();
    let v = if let Some(pct) = t.strip_suffix('%') {
        number(pct)? / 100.
    } else {
        number(t)?
    };
    Some(fmt_num(v.clamp(0., 1.)))
}

/// 绝对长度换算为 px 数字；百分比原样保留（相对 SVG 视口，由 usvg 解析）。
fn length(raw: &str, ctx: LengthContext) -> Option<String> {
    let t = raw.trim();
    if let Some(pct) = t.strip_suffix('%') {
        return number(pct).map(|n| format!("{}%", fmt_num(n)));
    }
    eval_length_px(t, ctx)
        .filter(|v| v.is_finite())
        .map(fmt_num)
}

fn dash_array(raw: &str, ctx: LengthContext) -> Option<String> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    let mut out = Vec::new();
    for item in t
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
    {
        let v = length(item, ctx)?;
        if v.starts_with('-') {
            return None;
        }
        out.push(v);
    }
    (!out.is_empty()).then(|| out.join(","))
}

fn rgba(c: [u8; 4]) -> String {
    let [r, g, b, a] = c;
    format!("rgba({r},{g},{b},{})", fmt_num(f64::from(a) / 255.))
}

fn color(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("currentcolor") {
        return Some("currentColor".into());
    }
    parse_color(t).map(rgba)
}

/// `url(#id)`、`url("#id")`、`url('#id')` 里的片段标识。只认同文档引用，外部 URL 一律无效。
pub(crate) fn url(raw: &str) -> Option<&str> {
    let t = raw.trim();
    let inner = t
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("url("))
        .and(t.get(4..))?
        .strip_suffix(')')?
        .trim();
    let inner = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(inner);
    let id = inner.strip_prefix('#')?;
    (!id.is_empty() && !id.contains(|c: char| c.is_whitespace() || c == ')')).then_some(id)
}

fn paint(raw: &str) -> Option<String> {
    let t = raw.trim();
    let lower = t.to_ascii_lowercase();
    if matches!(lower.as_str(), "none" | "context-fill" | "context-stroke") {
        return Some(lower);
    }
    if lower.starts_with("url(") {
        let close = t.find(')')?;
        let id = url(&t[..=close])?;
        let rest = t[close + 1..].trim();
        let fallback = if rest.is_empty() {
            String::new()
        } else if rest.eq_ignore_ascii_case("none") {
            " none".into()
        } else {
            format!(" {}", color(rest)?)
        };
        return Some(format!("url(#{id}){fallback}"));
    }
    color(t)
}

fn paint_order(lower: &str) -> Option<String> {
    if lower == "normal" {
        return Some(lower.into());
    }
    let words: Vec<&str> = lower.split_ascii_whitespace().collect();
    let mut seen = BTreeSet::new();
    for w in &words {
        if !matches!(*w, "fill" | "stroke" | "markers") || !seen.insert(*w) {
            return None;
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// CSS `d: path("…")`。路径语法本身交给 usvg（svgtypes）按 SVG 规则容错解析。
fn path_data(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    let inner = t
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("path("))
        .and(t.get(5..))?
        .strip_suffix(')')?
        .trim();
    let s = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))?;
    Some(s.to_owned())
}

/// 元素是否属于 SVG 内容：最近的 svg / foreignObject 祖先（含自身）是 svg。
/// html5ever 已按命名空间建树，这里只按标签判断，foreignObject 里的 HTML 不算。
pub(crate) fn in_svg(dom: &DomTree, id: NodeId) -> bool {
    let mut cur = Some(id);
    let mut depth = 0;
    while let Some(n) = cur {
        match dom.tag_name(n) {
            Some("svg") => return true,
            Some("foreignobject") if n != id => return false,
            _ => {}
        }
        depth += 1;
        if depth > 512 {
            return false;
        }
        cur = dom.node(n).parent;
    }
    false
}

/// 是否为最外层 svg（父元素不在 SVG 内容里）。
pub(crate) fn is_outermost_svg(dom: &DomTree, id: NodeId) -> bool {
    dom.tag_name(id) == Some("svg")
        && dom.node(id).parent.is_none_or(|p| {
            !matches!(dom.node(p).kind, NodeKind::Element { .. }) || !in_svg(dom, p)
        })
}

/// SVG 呈现属性（SVG 2 §6.6）：返回 (CSS 属性名, 规范化前的声明值)。值按属性模式解析，
/// 所以无单位数字可作长度（Blink `kSVGAttributeMode` 允许 unitless）：这里补成 px 交给 CSS 解析。
///
/// 另含两类 HTML 层面的映射：`color` / `display` / `opacity` 呈现属性（交给既有 CSS 处理器），
/// 以及最外层 svg 的 `width` / `height`（Blink `SVGSVGElement::CollectStyleForPresentationAttribute`
/// 只对 outermost svg 把它们映射成 CSS 尺寸）。
pub(crate) fn presentation(dom: &DomTree, id: NodeId) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let NodeKind::Element { attrs, .. } = &dom.node(id).kind else {
        return out;
    };
    if !in_svg(dom, id) {
        return out;
    }
    for (name, value) in attrs {
        let unitless = |v: &str| {
            let t = v.trim();
            if number(t).is_some() {
                format!("{t}px")
            } else {
                t.to_owned()
            }
        };
        if let Some(p) = prop(name).filter(|p| p.presentation) {
            let v = match p.kind {
                Kind::NonNegLength | Kind::Length => unitless(value),
                Kind::DashArray => value
                    .split(|c: char| c == ',' || c.is_ascii_whitespace())
                    .filter(|s| !s.is_empty())
                    .map(unitless)
                    .collect::<Vec<_>>()
                    .join(","),
                _ => value.trim().to_owned(),
            };
            out.push((p.name, v));
        } else if let Some(key) = match name.as_str() {
            "color" => Some("color"),
            "display" => Some("display"),
            "opacity" => Some("opacity"),
            "pointer-events" => Some("pointer-events"),
            _ => None,
        } {
            out.push((key, value.trim().to_owned()));
        }
    }
    if is_outermost_svg(dom, id) {
        for key in ["width", "height"] {
            if let Some(v) = attrs.get(key) {
                let t = v.trim();
                // 负值与无法解析的值在 CSS 解析阶段失效，保持 auto。
                if !t.starts_with('-') {
                    let v = if number(t).is_some() {
                        format!("{t}px")
                    } else {
                        t.to_owned()
                    };
                    out.push((key, v));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(dom: &DomTree, id: NodeId, tag: &str) -> Option<NodeId> {
        if dom.tag_name(id) == Some(tag) {
            return Some(id);
        }
        dom.node(id)
            .children
            .iter()
            .find_map(|&c| find(dom, c, tag))
    }

    fn ctx() -> LengthContext {
        LengthContext {
            em: 10.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
        }
    }

    #[test]
    fn values_follow_blink_property_grammar() {
        let c = ctx();
        assert_eq!(
            normalize(Kind::Paint, "#f00", c).as_deref(),
            Some("rgba(255,0,0,1)")
        );
        assert_eq!(
            normalize(Kind::Paint, "url('#p') red", c).as_deref(),
            Some("url(#p) rgba(255,0,0,1)")
        );
        assert_eq!(normalize(Kind::Paint, "url(a.svg#p)", c), None);
        assert_eq!(
            normalize(Kind::Paint, "CurrentColor", c).as_deref(),
            Some("currentColor")
        );
        assert_eq!(
            normalize(Kind::NonNegLength, "2em", c).as_deref(),
            Some("20")
        );
        assert_eq!(normalize(Kind::NonNegLength, "-1px", c), None);
        assert_eq!(normalize(Kind::NonNegLength, "3", c), None);
        assert_eq!(
            normalize(Kind::DashArray, "4px, 1em 50%", c).as_deref(),
            Some("4,10,50%")
        );
        assert_eq!(normalize(Kind::Alpha, "150%", c).as_deref(), Some("1"));
        let join = Kind::Keyword(&["miter", "round", "bevel"]);
        assert_eq!(normalize(join, "miter-clip", c), None);
        assert_eq!(
            normalize(Kind::PaintOrder, "stroke fill", c).as_deref(),
            Some("stroke fill")
        );
        assert_eq!(normalize(Kind::PaintOrder, "stroke stroke", c), None);
        assert_eq!(
            normalize(Kind::PathData, "path('M0 0H4')", c).as_deref(),
            Some("M0 0H4")
        );
    }

    #[test]
    fn presentation_attributes_accept_unitless_lengths() {
        let dom = DomTree::parse(
            r#"<svg width="120" height="50%"><path stroke-width="3" stroke-dasharray="2 1" fill="red" opacity=".5"/></svg>"#,
        );
        let top = dom.document_element().unwrap();
        let svg = find(&dom, top, "svg").unwrap();
        let path = find(&dom, top, "path").unwrap();
        let hints = presentation(&dom, path);
        assert!(hints.contains(&("stroke-width", "3px".into())));
        assert!(hints.contains(&("stroke-dasharray", "2px,1px".into())));
        assert!(hints.contains(&("opacity", ".5".into())));
        let root = presentation(&dom, svg);
        assert!(root.contains(&("width", "120px".into())));
        assert!(root.contains(&("height", "50%".into())));
    }
}
