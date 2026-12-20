//! 容器查询（CSS Conditional 5 §6、CSS Containment 3，对齐 Blink `ContainerQueryEvaluator`，
//! Chrome 158）。
//!
//! - `container-type: normal | size | inline-size`（可与 `scroll-state` 组合）、
//!   `container-name: none | <custom-ident>+`、简写 `container: <name> [/ <type>]`；
//! - `@container [<name>] <query>`：尺寸特性 `width` / `height` / `inline-size` / `block-size` /
//!   `aspect-ratio` / `orientation`（含范围语法与 `and` / `or` / `not`），样式特性
//!   `style(--x: v)` / `style(--x)`（Chrome 158 只支持自定义属性，其余为 unknown），
//!   `scroll-state()` 在静态排版中为 unknown；
//! - 查询容器是满足名字过滤、且容器类型能回答查询里全部尺寸特性的最近祖先（元素本身不算；
//!   伪元素可以以宿主为容器）；只含样式特性时每个元素都是样式容器；
//! - 容器查询单位 `cqw` / `cqh` / `cqi` / `cqb` / `cqmin` / `cqmax` 取能提供该轴的最近容器的
//!   内容盒尺寸，`cqi` / `cqb` 按使用该单位的元素自身书写模式取轴；没有容器时取视口尺寸。
//!
//! 尺寸来自上一轮排版（见 `pipeline.rs` 的多轮循环）：尺寸未知的容器让查询为 unknown，
//! 让容器单位保持原文（`cqw` 由排版时的容器宽度兜底），并记下「用到了容器」以触发下一轮。

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::query_cond::{
    compare_range, function_parts, paren_inner, parse_feature, parse_ratio, parse_tokens, Cond,
    Feature, Kleene,
};
use super::{split_top_level_ws, ComputedStyle, Display};
use crate::css_math::{eval_length_px, LengthContext};
use crate::dom::{DomTree, NodeId, NodeKind};

/// `container-type`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ContainerKind {
    #[default]
    Normal,
    InlineSize,
    Size,
}

/// 元素的容器属性（计算值，不继承）。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Container {
    pub(crate) kind: ContainerKind,
    pub(crate) names: Vec<String>,
}

fn parse_kind(v: &str) -> Option<ContainerKind> {
    let mut kind = None;
    let mut scroll_state = false;
    for t in v.split_ascii_whitespace() {
        match t.to_ascii_lowercase().as_str() {
            "normal" if kind.is_none() && !scroll_state => kind = Some(ContainerKind::Normal),
            "size" if kind.is_none() => kind = Some(ContainerKind::Size),
            "inline-size" if kind.is_none() => kind = Some(ContainerKind::InlineSize),
            "scroll-state" if !scroll_state => scroll_state = true,
            _ => return None,
        }
    }
    if kind == Some(ContainerKind::Normal) && v.split_ascii_whitespace().count() > 1 {
        return None;
    }
    kind.or(scroll_state.then_some(ContainerKind::Normal))
}

fn parse_names(v: &str) -> Option<Vec<String>> {
    let v = v.trim();
    if v.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for t in v.split_ascii_whitespace() {
        let lower = t.to_ascii_lowercase();
        if !super::query_cond::is_ident(t)
            || matches!(
                lower.as_str(),
                "none"
                    | "and"
                    | "or"
                    | "not"
                    | "default"
                    | "initial"
                    | "inherit"
                    | "unset"
                    | "revert"
                    | "revert-layer"
            )
        {
            return None;
        }
        out.push(t.to_owned());
    }
    (!out.is_empty()).then_some(out)
}

/// 应用 `container-type` / `container-name` / `container`。返回 `key` 是否属于本类。
pub(super) fn apply(style: &mut ComputedStyle, key: &str, val: &str) -> bool {
    if !matches!(key, "container-type" | "container-name" | "container") {
        return false;
    }
    let v = val.trim();
    let lower = v.to_ascii_lowercase();
    let reset = matches!(lower.as_str(), "initial" | "unset" | "inherit");
    match key {
        "container-type" => {
            if reset {
                style.container.kind = ContainerKind::Normal;
            } else if let Some(k) = parse_kind(v) {
                style.container.kind = k;
            }
        }
        "container-name" => {
            if reset {
                style.container.names.clear();
            } else if let Some(n) = parse_names(v) {
                style.container.names = n;
            }
        }
        "container" => {
            if reset {
                style.container = Container::default();
            } else {
                let (names, kind) = match v.split_once('/') {
                    Some((n, k)) => (n.trim(), Some(k.trim())),
                    None => (v, None),
                };
                let kind = match kind {
                    Some(k) => parse_kind(k),
                    None => Some(ContainerKind::Normal),
                };
                if let (Some(n), Some(k)) = (parse_names(names), kind) {
                    style.container = Container { kind: k, names: n };
                }
            }
        }
        _ => return false,
    }
    // 排版里 `cqw` 的兜底依据。
    style.container_inline_size = style.container.kind != ContainerKind::Normal;
    true
}

/// `style()` 里的一项：`--x: value` 或 `--x`。`None` 为 Chrome 158 不支持的标准属性（unknown）。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct StyleTest {
    name: String,
    value: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Leaf {
    Size(Feature),
    Style(Cond<StyleTest>),
}

/// 一条 `@container` 前导。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ContainerQuery {
    name: Option<String>,
    cond: Option<Cond<Leaf>>,
}

fn style_leaf(token: &str) -> Option<Option<StyleTest>> {
    let Some(inner) = paren_inner(token) else {
        return Some(None);
    };
    let inner = inner.trim();
    let (name, value) = match super::find_top_level_byte(inner, b':') {
        Some(c) => (inner[..c].trim(), Some(inner[c + 1..].trim().to_owned())),
        None => (inner, None),
    };
    if !name.starts_with("--") || name.len() < 3 || name.contains(char::is_whitespace) {
        return Some(None);
    }
    Some(Some(StyleTest {
        name: name.to_owned(),
        value,
    }))
}

fn container_leaf(token: &str) -> Option<Option<Leaf>> {
    if let Some((name, arg)) = function_parts(token) {
        if name == "style" {
            let tokens = split_top_level_ws(arg.trim());
            // `style(--x: 1)` 本身就是一项；`style((--a: 1) and (--b: 2))` 是组合条件。
            let combined = arg.trim_start().starts_with('(')
                || tokens
                    .first()
                    .is_some_and(|t| t.eq_ignore_ascii_case("not"));
            let cond = if combined {
                parse_tokens(&tokens, true, &mut style_leaf, 0)
            } else {
                style_leaf(&format!("({})", arg.trim()))
                    .map(|l| l.map_or(Cond::Unknown, Cond::Leaf))
            };
            return Some(cond.map(Leaf::Style));
        }
        return Some(None);
    }
    let inner = paren_inner(token)?;
    Some(parse_feature(inner).filter(is_size_feature).map(Leaf::Size))
}

fn is_size_feature(f: &Feature) -> bool {
    matches!(
        f.name.as_str(),
        "width" | "height" | "inline-size" | "block-size" | "aspect-ratio" | "orientation"
    )
}

impl ContainerQuery {
    /// 解析 `@container` 的前导。非法时返回 `None`（整条规则丢弃）。
    pub(super) fn parse(prelude: &str) -> Option<Self> {
        let tokens = split_top_level_ws(prelude.trim());
        let (name, rest) = match tokens.first() {
            Some(first)
                if super::query_cond::is_ident(first)
                    && !first.eq_ignore_ascii_case("not")
                    && !first.contains('(') =>
            {
                let lower = first.to_ascii_lowercase();
                if matches!(lower.as_str(), "none" | "and" | "or" | "default") {
                    return None;
                }
                (Some((*first).to_owned()), &tokens[1..])
            }
            _ => (None, &tokens[..]),
        };
        let cond = if rest.is_empty() {
            // 只有名字：按名字找容器。
            name.as_ref()?;
            None
        } else {
            Some(parse_tokens(rest, true, &mut container_leaf, 0)?)
        };
        Some(ContainerQuery { name, cond })
    }

    /// 查询里的尺寸特性需要容器提供的物理轴：(宽, 高)。`inline-size` / `block-size` 依容器
    /// 书写模式换算，这里先记逻辑需求。
    fn requirements(&self) -> (bool, bool, bool, bool) {
        // (需要内联轴, 需要块轴, 需要宽, 需要高)
        let mut req = (false, false, false, false);
        if let Some(c) = &self.cond {
            c.for_each_leaf(&mut |l| {
                if let Leaf::Size(f) = l {
                    match f.name.as_str() {
                        "inline-size" => req.0 = true,
                        "block-size" => req.1 = true,
                        "width" => req.2 = true,
                        "height" => req.3 = true,
                        _ => {
                            req.2 = true;
                            req.3 = true;
                        }
                    }
                }
            });
        }
        req
    }
}

/// 级联时压栈的容器祖先。
#[derive(Debug, Clone)]
pub(super) struct Frame {
    id: NodeId,
    kind: ContainerKind,
    names: Vec<String>,
    horizontal: bool,
    font_size: f64,
    /// 能否作尺寸容器（`display: none` / `contents` / 非原子行内盒不能建立尺寸包含）。
    size_capable: bool,
    custom_props: std::sync::Arc<BTreeMap<String, String>>,
}

impl Frame {
    fn supports(&self, need_w: bool, need_h: bool) -> bool {
        if (need_w || need_h) && !self.size_capable {
            return false;
        }
        let (has_w, has_h) = match self.kind {
            ContainerKind::Normal => (false, false),
            ContainerKind::Size => (true, true),
            ContainerKind::InlineSize => (self.horizontal, !self.horizontal),
        };
        (!need_w || has_w) && (!need_h || has_h)
    }
}

/// 上一轮排版测得的容器内容盒尺寸 `(宽, 高)`。
pub type ContainerSizes = BTreeMap<NodeId, (f64, f64)>;

/// 一次级联里容器查询的可变上下文。
pub(super) struct CascadeContainers<'a> {
    sizes: &'a ContainerSizes,
    stack: RefCell<Vec<Frame>>,
    /// 本轮级联是否用到了容器（查询或容器单位）。
    pub(super) used: Cell<bool>,
    root_fs: Cell<f64>,
    viewport: (f64, f64),
}

impl<'a> CascadeContainers<'a> {
    pub(super) fn new(sizes: &'a ContainerSizes, viewport_w: f64, viewport_h: f64) -> Self {
        CascadeContainers {
            sizes,
            stack: RefCell::new(Vec::new()),
            used: Cell::new(false),
            root_fs: Cell::new(16.),
            viewport: (viewport_w, viewport_h),
        }
    }

    /// 元素的样式算完、处理子孙与伪元素之前调用；返回是否压了栈（调用方据此出栈）。
    pub(super) fn push(&self, id: NodeId, style: &ComputedStyle, is_root: bool) -> bool {
        if is_root {
            self.root_fs.set(style.font_size);
        }
        if style.container.kind == ContainerKind::Normal && style.container.names.is_empty() {
            return false;
        }
        self.stack.borrow_mut().push(Frame {
            id,
            kind: style.container.kind,
            names: style.container.names.clone(),
            horizontal: !style.writing_mode.is_vertical(),
            font_size: style.font_size,
            size_capable: !matches!(
                style.display,
                Display::None | Display::Contents | Display::Inline
            ),
            custom_props: style.custom_props.clone(),
        });
        true
    }

    pub(super) fn pop(&self) {
        self.stack.borrow_mut().pop();
    }

    /// 求值一条容器查询。`parent_props` 是父元素（伪元素为宿主）的自定义属性，供不带名字的
    /// 纯样式查询使用。
    pub(super) fn matches(
        &self,
        q: &ContainerQuery,
        parent_props: &BTreeMap<String, String>,
    ) -> bool {
        self.used.set(true);
        let (need_i, need_b, need_w, need_h) = q.requirements();
        let has_size = need_i || need_b || need_w || need_h;
        let stack = self.stack.borrow();
        let container = stack.iter().rev().find(|f| {
            let named = q
                .name
                .as_ref()
                .is_none_or(|n| f.names.iter().any(|x| x == n));
            let (iw, ih) = if f.horizontal {
                (need_i, need_b)
            } else {
                (need_b, need_i)
            };
            named && (!has_size || f.supports(need_w || iw, need_h || ih))
        });
        let Some(cond) = &q.cond else {
            return container.is_some();
        };
        // 不带名字的纯样式查询：最近祖先（父元素）就是样式容器。
        // 每个元素都是样式容器，所以它总是父元素（伪元素为宿主），不论父元素是不是尺寸容器。
        let props = if q.name.is_none() && !has_size {
            parent_props
        } else {
            match container {
                Some(f) => f.custom_props.as_ref(),
                None => return false,
            }
        };
        let size = container.and_then(|f| self.sizes.get(&f.id).map(|s| (f, *s)));
        let root_fs = self.root_fs.get();
        let (vw, vh) = self.viewport;
        cond.eval(&mut |leaf| match leaf {
            Leaf::Size(f) => {
                let Some((frame, (w, h))) = size else {
                    return Kleene::Unknown;
                };
                let ctx = LengthContext {
                    em: frame.font_size,
                    root_fs,
                    viewport_w: vw,
                    viewport_h: vh,
                    percent_base: None,
                };
                let mut len = |v: &str| eval_length_px(v, ctx);
                let (inline, block) = if frame.horizontal { (w, h) } else { (h, w) };
                match f.name.as_str() {
                    "width" => compare_range(w, f, &mut len),
                    "height" => compare_range(h, f, &mut len),
                    "inline-size" => compare_range(inline, f, &mut len),
                    "block-size" => compare_range(block, f, &mut len),
                    "aspect-ratio" => {
                        let r = if h == 0. { f64::INFINITY } else { w / h };
                        compare_range(r, f, &mut parse_ratio)
                    }
                    "orientation" => super::query_cond::compare_discrete(
                        f,
                        &["portrait", "landscape"],
                        if h >= w { "portrait" } else { "landscape" },
                        "",
                    ),
                    _ => Kleene::Unknown,
                }
            }
            Leaf::Style(c) => c.eval(&mut |t: &StyleTest| style_test(t, props)),
        })
        .is_true()
    }

    /// 把值里的容器查询单位换成 px。`horizontal` 为使用单位的元素是否横排。
    pub(super) fn resolve_units<'s>(
        &self,
        value: &'s str,
        horizontal: bool,
    ) -> std::borrow::Cow<'s, str> {
        if !has_cq_unit(value) {
            return std::borrow::Cow::Borrowed(value);
        }
        self.used.set(true);
        let stack = self.stack.borrow();
        let axis = |want_w: bool| -> Option<f64> {
            let f = stack.iter().rev().find(|f| f.supports(want_w, !want_w));
            match f {
                // 有合格容器但尺寸未知：保持原文，等下一轮。
                Some(f) => self
                    .sizes
                    .get(&f.id)
                    .map(|&(w, h)| if want_w { w } else { h }),
                None => Some(if want_w {
                    self.viewport.0
                } else {
                    self.viewport.1
                }),
            }
        };
        let w = axis(true);
        let h = axis(false);
        let (i, b) = if horizontal { (w, h) } else { (h, w) };
        std::borrow::Cow::Owned(replace_units(value, |unit| match unit {
            "cqw" => w,
            "cqh" => h,
            "cqi" => i,
            "cqb" => b,
            "cqmin" => i.zip(b).map(|(i, b)| i.min(b)),
            "cqmax" => i.zip(b).map(|(i, b)| i.max(b)),
            _ => None,
        }))
    }
}

fn style_test(t: &StyleTest, props: &BTreeMap<String, String>) -> Kleene {
    let actual = props.get(&t.name);
    match &t.value {
        None => Kleene::from_bool(actual.is_some()),
        Some(v) => {
            // 期望值里的 var() 按容器的自定义属性替换。
            let expected = super::resolve_vars(v, props);
            Kleene::from_bool(actual.is_some_and(|a| normalize(a) == normalize(&expected)))
        }
    }
}

/// 按记号比较：折叠空白。
fn normalize(v: &str) -> String {
    v.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

const CQ_UNITS: [&str; 6] = ["cqmin", "cqmax", "cqw", "cqh", "cqi", "cqb"];

pub(super) fn has_cq_unit(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("cq")
        && CQ_UNITS.iter().any(|u| {
            lower.match_indices(u).any(|(i, _)| {
                i > 0
                    && (lower.as_bytes()[i - 1].is_ascii_digit() || lower.as_bytes()[i - 1] == b'.')
            })
        })
}

/// 把 `数字+单位` 记号换成 px；`factor` 返回 `None` 的单位保持原文。跳过字符串与 `url()`。
fn replace_units(value: &str, factor: impl Fn(&str) -> Option<f64>) -> String {
    let b = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if matches!(b[i], b'"' | b'\'') {
            let q = b[i];
            i += 1;
            while i < b.len() && b[i] != q {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        if !(b[i].is_ascii_digit() || b[i] == b'.') {
            i += 1;
            continue;
        }
        let begin = i;
        // 标识符中间的数字（`a5cqw`、`--x1cqw`）不是数值记号。
        let in_ident = begin > 0
            && (b[begin - 1].is_ascii_alphabetic()
                || b[begin - 1] == b'_'
                || (b[begin - 1] == b'-' && begin > 1 && b[begin - 2].is_ascii_alphanumeric()));
        if in_ident {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                i += 1;
            }
            continue;
        }
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
            i += 1;
        }
        // 允许指数部分之外的普通数字；单位是紧随的字母串。
        let unit_start = i;
        while i < b.len() && b[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = value[unit_start..i].to_ascii_lowercase();
        if !CQ_UNITS.contains(&unit.as_str()) {
            continue;
        }
        let (Ok(n), Some(f)) = (value[begin..unit_start].parse::<f64>(), factor(&unit)) else {
            continue;
        };
        // 负号保留在原文里（`-5cqw` → `-` + `Npx`）。
        out.push_str(&value[start..begin]);
        out.push_str(&format!("{}px", n * f / 100.));
        start = i;
    }
    out.push_str(&value[start..]);
    out
}

/// 从排版结果量出全部尺寸容器的内容盒尺寸。转储路径与 [`crate::export`] 相同：只数元素子节点，
/// 跳过矩阵层序标记元素。
pub(crate) fn measure(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    root: &fl_tree::BoxNode,
) -> ContainerSizes {
    let mut out = ContainerSizes::new();
    if let Some(id) = dom.document_element() {
        walk(dom, styles, id, root, &mut out);
    }
    out
}

fn walk(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    id: NodeId,
    node: &fl_tree::BoxNode,
    out: &mut ContainerSizes,
) {
    if let Some(s) = styles.get(&id) {
        if s.container.kind != ContainerKind::Normal && s.display != Display::None {
            let w = node.rect.width
                - s.border_width[1]
                - s.border_width[3]
                - s.padding[1]
                - s.padding[3];
            let h = node.rect.height
                - s.border_width[0]
                - s.border_width[2]
                - s.padding[0]
                - s.padding[2];
            out.insert(id, (w.max(0.), h.max(0.)));
        }
    }
    let mut boxes = node.children.iter();
    for &child in &dom.node(id).children {
        if !matches!(dom.node(child).kind, NodeKind::Element { .. })
            || dom
                .attr(child, crate::script_layout::MATRIX_LAYER_MARKER)
                .is_some()
        {
            continue;
        }
        let Some(b) = boxes.next() else {
            return;
        };
        walk(dom, styles, child, b, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_properties() {
        assert_eq!(parse_kind("inline-size"), Some(ContainerKind::InlineSize));
        assert_eq!(parse_kind("size scroll-state"), Some(ContainerKind::Size));
        assert_eq!(parse_kind("normal size"), None);
        assert_eq!(parse_kind("bogus"), None);
        assert_eq!(parse_names("a b"), Some(vec!["a".into(), "b".into()]));
        assert_eq!(parse_names("none"), Some(vec![]));
        assert_eq!(parse_names("a none"), None);
    }

    #[test]
    fn preludes() {
        let q = ContainerQuery::parse("card (min-width: 300px) and style(--x: 1)").unwrap();
        assert_eq!(q.name.as_deref(), Some("card"));
        assert!(ContainerQuery::parse("(400px < width <= 800px)").is_some());
        assert!(ContainerQuery::parse("not (orientation: portrait)").is_some());
        assert!(ContainerQuery::parse("style((--a: 1) or (--b))").is_some());
        assert!(ContainerQuery::parse("none (width > 0)").is_none());
        assert!(ContainerQuery::parse("card").is_some());
        assert!(ContainerQuery::parse("").is_none());
        assert!(ContainerQuery::parse("(width > 0) and").is_none());
    }

    #[test]
    fn unit_replacement() {
        assert!(has_cq_unit("calc(50cqi - 1px)"));
        assert!(!has_cq_unit("url(cqw.png)"));
        let r = replace_units("calc(50cqw + 10cqh) 'x5cqw'", |u| match u {
            "cqw" => Some(200.),
            "cqh" => Some(100.),
            _ => None,
        });
        assert_eq!(r, "calc(100px + 10px) 'x5cqw'");
        assert_eq!(replace_units("3cqb", |_| None), "3cqb");
    }
}
