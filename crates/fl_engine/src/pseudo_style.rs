//! 不生成普通盒的伪元素样式：`::first-line`、`::first-letter`、`::placeholder`、`::selection`，
//! 以及 `::marker` 的可用属性子集。
//!
//! 可用属性对齐 Blink css_properties.json5（分支 refs/branch-heads/8127）的
//! `valid_for_first_letter` / `valid_for_first_line` / `valid_for_marker` / `valid_for_highlight`
//! 与 `ValidPropertyFilter`：目标是这些伪元素的规则里，子集以外的声明在级联时整体丢弃；
//! 自定义属性始终保留。简写按其展开的长写是否在子集里判定。
//!
//! 继承链对齐 Blink：
//! - `::first-line` 以块自身为继承来源；首行上的行内后代以首行样式为继承来源重新级联
//!   （Blink `kPseudoIdFirstLineInherited`），记在各后代样式里供排版首行时替换。
//! - `::first-letter` 以首字母文本父盒的首行样式为继承来源（`FirstLetterPseudoElement::
//!   CustomStyleForLayoutObject` 的 `FirstLineStyleRef()`），选择器仍对块匹配。
//! - `::placeholder` 以控件为继承来源；UA 规则对齐 Chrome html.css。
//! - `::selection` 静态渲染没有选区：规则被接受并保留在规则表里，但从不计算或绘制。
use super::generated::{self, Pseudo};
use super::{CascadeTree, ComputedStyle, Display, FirstLinePass, FloatSide, NodeId, StyleEngine};
use std::collections::BTreeMap;

/// Blink `StyleInitialLetter`：`initial-letter: <size> [<sink>]`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InitialLetter {
    /// 字母跨越的行数（可为小数，至少 1）。
    pub(crate) size: f32,
    /// 下沉的行数：整数直接给出；`drop` 或省略为 floor(size)；`raise` 为 1。
    pub(crate) sink: i32,
}

/// CSS Inline 3 §7.2 / Blink `ConsumeInitialLetter`。`Some(None)` 为 `normal`。
pub(super) fn parse_initial_letter(raw: &str) -> Option<Option<InitialLetter>> {
    let lower = raw.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "normal" | "initial" | "unset" | "inherit" | "revert" | "revert-layer"
    ) {
        // 非继承属性：::first-letter 的继承来源不是首字母盒，继承同样得到 normal。
        return Some(None);
    }
    let number = |t: &str| -> Option<f32> { t.parse::<f32>().ok().filter(|v| v.is_finite()) };
    // 下沉值只能是不小于 1 的整数。
    let integer = |t: &str| -> Option<i32> {
        if t.contains(['.', 'e', 'E']) {
            return None;
        }
        t.parse::<i32>().ok().filter(|&v| v >= 1)
    };
    let tokens: Vec<&str> = lower.split_ascii_whitespace().collect();
    let (size, sink) = match tokens.as_slice() {
        [n] => (number(n)?, None),
        [k @ ("drop" | "raise"), n] | [n, k @ ("drop" | "raise")] => {
            let size = number(n)?;
            (size, (*k == "raise").then_some(1))
        }
        [n, s] => (number(n)?, Some(integer(s)?)),
        _ => return None,
    };
    if size < 1. {
        return None;
    }
    let sink = sink.unwrap_or(libm::floorf(size) as i32);
    Some(Some(InitialLetter { size, sink }))
}

/// 简写 → 是否展开出至少一个可用长写（只列本引擎会处理的简写）。
fn shorthand_of(key: &str) -> &'static [&'static str] {
    match key {
        "font" => &[
            "font-family",
            "font-size",
            "font-weight",
            "font-style",
            "line-height",
        ],
        "font-variant" => &["font-variant-caps", "font-variant-numeric"],
        "font-synthesis" => &["font-synthesis-weight", "font-synthesis-style"],
        "background" | "background-position" => &["background-color", "background-image"],
        "text-decoration" => &["text-decoration-line", "text-decoration-color"],
        "margin" | "margin-inline" | "margin-block" => &["margin-top"],
        "padding" => &["padding-top"],
        "border"
        | "border-top"
        | "border-right"
        | "border-bottom"
        | "border-left"
        | "border-width"
        | "border-style"
        | "border-color"
        | "border-inline"
        | "border-block"
        | "border-inline-start"
        | "border-inline-end"
        | "border-block-start"
        | "border-block-end"
        | "border-inline-width"
        | "border-inline-style"
        | "border-inline-color"
        | "border-block-width"
        | "border-block-style"
        | "border-block-color" => &["border-top-width"],
        "border-radius" => &["border-top-left-radius"],
        "border-image" => &["border-image-source"],
        "white-space" | "text-wrap" => &["white-space-collapse", "text-wrap-mode"],
        "text-emphasis" => &["text-emphasis-style"],
        "text-spacing" => &["text-spacing-trim", "text-autospace"],
        "word-wrap" => &["overflow-wrap"],
        _ => &[],
    }
}

const FONT: &[&str] = &[
    "color",
    "font-family",
    "font-kerning",
    "font-optical-sizing",
    "font-palette",
    "font-size",
    "font-size-adjust",
    "-fl-font-harmonize",
    "font-stretch",
    "font-style",
    "font-variant-ligatures",
    "font-variant-caps",
    "font-variant-east-asian",
    "font-variant-numeric",
    "font-variant-alternates",
    "font-weight",
    "font-synthesis-weight",
    "font-synthesis-style",
    "font-synthesis-small-caps",
    "font-feature-settings",
    "font-variation-settings",
    "font-variant-emoji",
    "font-variant-position",
];

/// `valid_for_first_letter` 与 `valid_for_first_line` 共有的背景、装饰与文字属性。
const LINE_COMMON: &[&str] = &[
    "-webkit-font-smoothing",
    "background-attachment",
    "background-blend-mode",
    "background-clip",
    "background-color",
    "background-image",
    "background-origin",
    "background-position-x",
    "background-position-y",
    "background-repeat",
    "background-size",
    "box-shadow",
    "letter-spacing",
    "line-height",
    "opacity",
    "text-decoration-color",
    "text-decoration-line",
    "text-decoration-inset",
    "text-decoration-skip-ink",
    "text-decoration-skip-spaces",
    "text-decoration-style",
    "text-decoration-thickness",
    "text-justify",
    "-fl-punctuation-style",
    "text-shadow",
    "text-transform",
    "text-underline-offset",
    "text-underline-position",
    "vertical-align",
    "visibility",
    "word-spacing",
];

/// `valid_for_first_letter` 独有：盒模型、浮动与首字下沉。
const FIRST_LETTER_ONLY: &[&str] = &[
    "border-bottom-color",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-bottom-style",
    "border-bottom-width",
    "border-image-outset",
    "border-image-repeat",
    "border-image-slice",
    "border-image-source",
    "border-image-width",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-top-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-top-style",
    "border-top-width",
    "corner-bottom-left-shape",
    "corner-bottom-right-shape",
    "corner-top-left-shape",
    "corner-top-right-shape",
    "float",
    "initial-letter",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "-webkit-border-horizontal-spacing",
    "-webkit-border-image",
    "-webkit-border-vertical-spacing",
    "margin-inline-start",
    "margin-inline-end",
    "margin-block-start",
    "margin-block-end",
    "border-inline-start-width",
    "border-inline-start-style",
    "border-inline-start-color",
    "border-inline-end-width",
    "border-inline-end-style",
    "border-inline-end-color",
    "border-block-start-width",
    "border-block-start-style",
    "border-block-start-color",
    "border-block-end-width",
    "border-block-end-style",
    "border-block-end-color",
    "border-start-start-radius",
    "border-start-end-radius",
    "border-end-start-radius",
    "border-end-end-radius",
];

/// `valid_for_first_line` 独有。
const FIRST_LINE_ONLY: &[&str] = &["ruby-position", "hanging-punctuation", "line-snap"];

/// `valid_for_marker`（不含动画与过渡，它们不影响静态渲染）。
const MARKER: &[&str] = &[
    "direction",
    "text-orientation",
    "-webkit-text-orientation",
    "content",
    "cursor",
    "hanging-punctuation",
    "hyphens",
    "hyphenate-character",
    "hyphenate-limit-chars",
    "hyphenate-limit-lines",
    "hyphenate-limit-last",
    "letter-spacing",
    "line-height",
    "line-snap",
    "overflow-wrap",
    "quotes",
    "tab-size",
    "text-combine-upright",
    "text-decoration-skip-ink",
    "text-decoration-skip-spaces",
    "text-shadow",
    "text-transform",
    "unicode-bidi",
    "line-break",
    "text-emphasis-color",
    "text-emphasis-position",
    "text-emphasis-style",
    "text-spacing-trim",
    "text-autospace",
    "-fl-punctuation-style",
    "white-space-collapse",
    "text-wrap-mode",
    "text-wrap-style",
    "word-break",
    "word-spacing",
];

/// `valid_for_highlight`（`::selection`）。
const HIGHLIGHT: &[&str] = &[
    "color",
    "background-color",
    "fill",
    "stroke",
    "stroke-width",
    "text-decoration-color",
    "text-decoration-line",
    "text-decoration-inset",
    "text-decoration-skip-ink",
    "text-decoration-skip-spaces",
    "text-decoration-style",
    "text-decoration-thickness",
    "text-shadow",
    "text-underline-offset",
    "text-emphasis-color",
];

fn longhand_allowed(pseudo: Pseudo, key: &str) -> bool {
    match pseudo {
        Pseudo::FirstLetter => {
            FONT.contains(&key) || LINE_COMMON.contains(&key) || FIRST_LETTER_ONLY.contains(&key)
        }
        Pseudo::FirstLine => {
            FONT.contains(&key) || LINE_COMMON.contains(&key) || FIRST_LINE_ONLY.contains(&key)
        }
        Pseudo::Marker => FONT.contains(&key) || MARKER.contains(&key),
        Pseudo::Selection => HIGHLIGHT.contains(&key),
        Pseudo::Before
        | Pseudo::After
        | Pseudo::FileSelectorButton
        | Pseudo::Placeholder
        | Pseudo::FirstLineInherited => true,
    }
}

/// 伪元素规则里的声明是否参与级联（Blink `ValidPropertyFilter`）。
pub(super) fn allows(pseudo: Pseudo, key: &str) -> bool {
    // 逻辑方向长写按 Blink 各自的标记判定：例如 margin-inline-start 可用于 ::first-letter，
    // padding-inline-start 却不行。
    if key.starts_with("--") || longhand_allowed(pseudo, key) {
        return true;
    }
    shorthand_of(key)
        .iter()
        .any(|longhand| longhand_allowed(pseudo, longhand))
}

impl ComputedStyle {
    fn pseudo_entry(&self, kind: Pseudo) -> Option<&ComputedStyle> {
        self.generated
            .iter()
            .find(|(k, _, _)| *k == kind)
            .map(|(_, _, s)| s)
    }

    /// 本块自身的 `::first-line` 样式（以块为继承来源）。
    pub(crate) fn first_line_style(&self) -> Option<&ComputedStyle> {
        self.pseudo_entry(Pseudo::FirstLine)
    }

    /// 祖先有 `::first-line` 时，本元素在首行上的样式（Blink `FirstLineStyle()`）。
    pub(crate) fn first_line_inherited(&self) -> Option<&ComputedStyle> {
        self.pseudo_entry(Pseudo::FirstLineInherited)
    }

    /// 本块的 `::first-letter` 样式。
    pub(crate) fn first_letter_style(&self) -> Option<&ComputedStyle> {
        self.pseudo_entry(Pseudo::FirstLetter)
    }

    /// 首字下沉参数（只在 `::first-letter` 样式上出现）。
    pub(crate) fn initial_letter(&self) -> Option<InitialLetter> {
        self.initial_letter
    }

    /// 首行替换块自身样式时只换掉首行能改变的继承值；块的盒模型、背景与装饰不变
    /// （首行的背景和装饰由排版按首行盒另画，见 inline_lines.rs）。
    pub(crate) fn with_first_line(&self, line: &ComputedStyle) -> ComputedStyle {
        let mut s = self.clone();
        s.font_family = line.font_family.clone();
        s.font_size = line.font_size;
        s.font_weight = line.font_weight;
        s.font_skew = line.font_skew;
        s.synthesize_style = line.synthesize_style;
        s.font_size_adjust = line.font_size_adjust;
        s.font_harmonize = line.font_harmonize;
        s.weight_axis = line.weight_axis;
        s.line_height = line.line_height;
        s.letter_spacing = line.letter_spacing;
        s.word_spacing = line.word_spacing;
        s.text_transform = line.text_transform;
        s.color = line.color;
        s.text_fill = line.text_fill;
        s.ruby_position = line.ruby_position;
        s.ruby_inter_character = line.ruby_inter_character;
        s.hanging_punctuation = line.hanging_punctuation;
        s.hanging_punctuation_specified = line.hanging_punctuation_specified;
        s.line_snap = line.line_snap;
        s.punctuation_style = line.punctuation_style;
        s
    }
}

/// `::first-line` / `::first-letter` 只适用于块容器；Blink 对 `::first-letter` 浮动或首字下沉时
/// 按块级盒处理（`FirstLetterPseudoElement::CreateLayoutObject`、StyleAdjuster 的浮动块化）。
fn adjust_first_letter(style: &mut ComputedStyle, writing_rtl: bool) {
    if style.initial_letter.is_some() && style.float == FloatSide::None {
        // 首字下沉盒放在行首一侧，由排版按 Blink 的 initial letter 算法定位（见 inline_lines.rs）。
        style.float = if writing_rtl {
            FloatSide::Right
        } else {
            FloatSide::Left
        };
    } else if style.float != FloatSide::None {
        // 浮动优先，initial-letter 不再生效。
        style.initial_letter = None;
    }
    if style.float != FloatSide::None && style.display == Display::Inline {
        style.display = Display::Block;
    }
}

impl StyleEngine {
    /// 是否有命中宿主的 `kind` 伪元素规则；媒体 / 容器 / `@scope` 条件统一经 `rule_applies` 判定。
    pub(super) fn has_pseudo_rule(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        kind: Pseudo,
        props: &BTreeMap<String, String>,
    ) -> bool {
        let mut matched = false;
        self.visit_candidate_rules(tree.dom, id, Some(kind), |rule| {
            if self.rule_applies(tree, id, rule, props).is_some() {
                matched = true;
                false
            } else {
                true
            }
        });
        matched
    }

    /// 在 `compute_branch` 计算完元素自身与子树之后调用：补上 `::placeholder`、`::first-line`
    /// （含首行上各后代的派生样式）与 `::first-letter`。
    pub(super) fn compute_line_pseudos(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        style: &mut ComputedStyle,
        root_fs: f64,
        out: &mut BTreeMap<NodeId, ComputedStyle>,
    ) {
        let dom = tree.dom;
        if style.display == Display::None {
            return;
        }
        let tag = dom.tag_name(id);
        if matches!(tag, Some("input" | "textarea"))
            && fl_selectors::tree::is_placeholder_shown(dom, id)
            && self.has_pseudo_rule(tree, id, Pseudo::Placeholder, &style.custom_props)
        {
            if let Some((_, mut placeholder)) =
                self.compute_pseudo(tree, id, style, root_fs, Pseudo::Placeholder)
            {
                // Blink 以内联 `display: block !important` 显示占位元素。
                if placeholder.display != Display::None {
                    placeholder.display = Display::Block;
                }
                style.generated.push((
                    Pseudo::Placeholder,
                    generated::Text::default(),
                    placeholder,
                ));
            }
        }
        if !super::first_letter::can_have_first_line_or_letter(style, tag) {
            return;
        }
        let first_line = if self.has_pseudo_rule(tree, id, Pseudo::FirstLine, &style.custom_props) {
            self.compute_pseudo(tree, id, style, root_fs, Pseudo::FirstLine)
                .map(|(_, s)| s)
        } else {
            None
        };
        let first_line = match first_line {
            Some(mut line) => {
                // CSS Pseudo §2.1.3：后代自定义属性仍从普通父元素继承。
                // 首行自身已经完成 var() 求值，不能再让它改变子树盒结构。
                line.custom_props.clone_from(&style.custom_props);
                // 块自身的 ::before / ::after 在首行上以首行样式为继承来源（expand 取用）。
                for kind in [Pseudo::Before, Pseudo::After] {
                    if style.pseudo_entry(kind).is_some() {
                        if let Some((text, variant)) =
                            self.compute_pseudo(tree, id, &line, root_fs, kind)
                        {
                            line.generated.push((kind, text, variant));
                        }
                    }
                }
                Some(line)
            }
            None => None,
        };
        if let Some(line) = &first_line {
            // 首行上的后代以首行样式为继承来源整棵重新级联；排版只取首行行内内容用到的那部分。
            // 只走首行可达的部分（行内后代与首个流内块子盒链），不再处理后代的行伪元素。
            let mut variants = BTreeMap::new();
            let pass = CascadeTree {
                first_line: FirstLinePass::Open,
                ..*tree
            };
            self.compute_children(&pass, id, line, root_fs, &mut variants);
            for (node, variant) in variants {
                if let Some(target) = out.get_mut(&node) {
                    // 嵌套的首行容器先处理，内层的派生样式优先。
                    if target.first_line_inherited().is_none() {
                        target.generated.push((
                            Pseudo::FirstLineInherited,
                            generated::Text::default(),
                            variant,
                        ));
                    }
                }
            }
            style
                .generated
                .push((Pseudo::FirstLine, generated::Text::default(), line.clone()));
        }
        if !self.has_pseudo_rule(tree, id, Pseudo::FirstLetter, &style.custom_props) {
            return;
        }
        use super::first_letter::{locate, Cascade, Virtual};
        let view = Cascade {
            dom,
            out: &*out,
            block: id,
            block_style: &*style,
        };
        let Some((_, parent)) = locate(&view, Virtual::Dom(id)) else {
            return;
        };
        // 继承来源：首字母文本父盒的首行样式。
        let inherit: ComputedStyle = match parent {
            Virtual::Dom(p) if p == id => first_line.clone().unwrap_or_else(|| style.clone()),
            Virtual::Dom(p) => {
                let normal = out.get(&p).cloned().unwrap_or_else(|| style.clone());
                if first_line.is_some() {
                    normal.first_line_inherited().cloned().unwrap_or(normal)
                } else {
                    normal
                }
            }
            Virtual::Gen(host, before) | Virtual::GenText(host, before) => {
                let kind = if before {
                    Pseudo::Before
                } else {
                    Pseudo::After
                };
                let host_style = if host == id {
                    style.clone()
                } else {
                    out.get(&host).cloned().unwrap_or_else(|| style.clone())
                };
                let source = if first_line.is_some() {
                    host_style
                        .first_line_inherited()
                        .cloned()
                        .or_else(|| (host == id).then(|| first_line.clone()).flatten())
                        .unwrap_or(host_style)
                } else {
                    host_style
                };
                source
                    .pseudo_entry(kind)
                    .cloned()
                    .unwrap_or_else(|| style.clone())
            }
        };
        if let Some((_, mut letter)) =
            self.compute_pseudo(tree, id, &inherit, root_fs, Pseudo::FirstLetter)
        {
            adjust_first_letter(&mut letter, style.direction == super::Direction::Rtl);
            style
                .generated
                .push((Pseudo::FirstLetter, generated::Text::default(), letter));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_letter_values() {
        let il = |s: &str| parse_initial_letter(s);
        assert_eq!(il("normal"), Some(None));
        assert_eq!(il("3"), Some(Some(InitialLetter { size: 3., sink: 3 })));
        assert_eq!(il("3.5"), Some(Some(InitialLetter { size: 3.5, sink: 3 })));
        assert_eq!(il("3 2"), Some(Some(InitialLetter { size: 3., sink: 2 })));
        assert_eq!(
            il("3 raise"),
            Some(Some(InitialLetter { size: 3., sink: 1 }))
        );
        assert_eq!(
            il("drop 2"),
            Some(Some(InitialLetter { size: 2., sink: 2 }))
        );
        assert_eq!(il("0.5"), None);
        assert_eq!(il("3 0"), None);
        assert_eq!(il("3 1.5"), None);
    }

    #[test]
    fn property_subsets_follow_blink() {
        assert!(allows(Pseudo::FirstLetter, "float"));
        assert!(allows(Pseudo::FirstLetter, "margin"));
        assert!(allows(Pseudo::FirstLetter, "border-inline-start"));
        assert!(allows(Pseudo::FirstLetter, "margin-inline-start"));
        assert!(!allows(Pseudo::FirstLetter, "padding-inline-start"));
        assert!(!allows(Pseudo::FirstLetter, "display"));
        assert!(!allows(Pseudo::FirstLetter, "position"));
        assert!(allows(Pseudo::FirstLine, "font"));
        assert!(allows(Pseudo::FirstLine, "background"));
        assert!(!allows(Pseudo::FirstLine, "margin-left"));
        assert!(!allows(Pseudo::FirstLine, "float"));
        assert!(allows(Pseudo::Marker, "content"));
        assert!(allows(Pseudo::Marker, "white-space"));
        assert!(!allows(Pseudo::Marker, "background-color"));
        assert!(!allows(Pseudo::Marker, "margin"));
        assert!(allows(Pseudo::Selection, "background-color"));
        assert!(!allows(Pseudo::Selection, "font-size"));
        assert!(allows(Pseudo::Placeholder, "margin"));
        assert!(allows(Pseudo::FirstLine, "--x"));
        assert!(allows(Pseudo::FirstLine, "hanging-punctuation"));
        assert!(allows(Pseudo::FirstLine, "line-snap"));
        assert!(allows(Pseudo::FirstLine, "-fl-font-harmonize"));
        assert!(allows(Pseudo::FirstLine, "-fl-punctuation-style"));
        assert!(!allows(Pseudo::FirstLine, "line-grid"));
        assert!(allows(Pseudo::Marker, "hanging-punctuation"));
        assert!(allows(Pseudo::Marker, "line-snap"));
        assert!(allows(Pseudo::Marker, "-fl-font-harmonize"));
        assert!(allows(Pseudo::Marker, "-fl-punctuation-style"));
        assert!(allows(Pseudo::Marker, "hyphenate-limit-lines"));
        assert!(allows(Pseudo::Marker, "hyphenate-limit-last"));
        assert!(!allows(Pseudo::Marker, "line-grid"));
        assert!(allows(Pseudo::Before, "line-grid"));
    }
}
