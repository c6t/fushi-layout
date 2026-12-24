//! 页面上下文的层叠（css-page-3 §2–§5），对齐 Blink `PageRuleCollector` 与
//! `StyleResolver::StyleForPage` / `StyleForPageMargins`。
//!
//! - 页面选择器照 Blink `CSSParserImpl::ParsePageSelector`：可选的一个页名，后接可选的**一个**
//!   `:first` / `:left` / `:right`，此外不能再有别的记号（`ConsumeEndOfPreludeForAtRuleWithBlock`
//!   要求紧接着就是 `{`）。所以逗号分隔的选择器列表、叠加多个伪类、`:blank`
//!   （`UpdatePseudoPage` 只认前三个伪类）都让整条 `@page` 规则无效。
//! - 特指度与 Blink `CSSSelector::SpecificityForPage` 相同：页名 4、`:first` 2、`:left` / `:right` 1。
//! - 排序：来源与 `!important` 分带，带内按层、特指度、出现顺序（Blink 在每个规则集内按层与特指度
//!   稳定排序，再按来源层叠）。
//! - 页面上下文继承根元素的计算样式；页边距盒继承页面上下文，UA 样式表给出各盒的
//!   `text-align` 与 `vertical-align`（Blink html.css 的 `@page`）。
use super::{
    apply_declaration, parse_declarations, parse_font_size, resolve_vars, ComputedStyle,
    Declaration, Display, LengthContext, StyleEngine,
};
use crate::page_margins::{content_alignment, MarginSlot};
use crate::paged::{MarginBoxSpec, PageEntry, PageKey, PageModel, PageOptions, PageSetup};
use std::collections::{BTreeMap, BTreeSet};

/// 页面伪类（Blink `kPseudoFirstPage` / `kPseudoLeftPage` / `kPseudoRightPage`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PagePseudo {
    First,
    Left,
    Right,
}

/// 一个页面选择器：`[ <ident> ]? [ ':' ( first | left | right ) ]?`（Blink 支持的子集）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PageSelector {
    name: Option<String>,
    pseudo: Option<PagePseudo>,
}

impl PageSelector {
    /// Blink `SpecificityForPage`：页名 4，`:first` 2，`:left` / `:right` 1。
    fn specificity(&self) -> u32 {
        let name = if self.name.is_some() { 4 } else { 0 };
        name + match self.pseudo {
            Some(PagePseudo::First) => 2,
            Some(PagePseudo::Left | PagePseudo::Right) => 1,
            None => 0,
        }
    }

    /// Blink `CheckPageSelectorComponents`：页名区分大小写地比较，伪类按页序号与左右页判断。
    fn matches(&self, key: &PageKey) -> bool {
        if self.name.is_some() && self.name != key.name {
            return false;
        }
        match self.pseudo {
            Some(PagePseudo::First) => key.first,
            Some(PagePseudo::Left) => key.left,
            Some(PagePseudo::Right) => !key.left,
            None => true,
        }
    }
}

/// 解析 `@page` 与 `{` 之间的前导（Blink `ParsePageSelector`）。空串是匹配所有页的空选择器；
/// 非法时返回 `None`，整条规则丢弃。Blink 的 `@page` 规则只有一个选择器，这里返回单元素列表。
pub(super) fn parse_page_selectors(prelude: &str) -> Option<Vec<PageSelector>> {
    parse_page_selector(prelude.trim()).map(|s| vec![s])
}

/// CSS 标识符记号的开头：字母、下划线、非 ASCII，或 `-` 后接这些字符或第二个 `-`。
fn ident_len(text: &str) -> usize {
    let name_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-' || !c.is_ascii();
    let start_char = |c: char| c.is_alphabetic() || c == '_' || !c.is_ascii();
    let mut chars = text.chars();
    let valid = match chars.next() {
        Some('-') => chars.next().is_some_and(|c| c == '-' || start_char(c)),
        Some(c) => start_char(c),
        None => false,
    };
    if !valid {
        return 0;
    }
    text.char_indices()
        .find(|&(_, c)| !name_char(c))
        .map_or(text.len(), |(i, _)| i)
}

fn parse_page_selector(text: &str) -> Option<PageSelector> {
    let mut rest = text;
    // 可选的类型选择器（页名）。与 Blink 相同，`auto` 也按页名接受；`page: auto` 的页没有页名，
    // 所以它永远不匹配。
    let name_len = ident_len(rest);
    let name = (name_len > 0).then(|| rest[..name_len].to_owned());
    rest = &rest[name_len..];
    // 可选的一个页面伪类：冒号后必须紧跟标识符（`: first` 非法），只认 first / left / right。
    let mut pseudo = None;
    if let Some(after) = rest.strip_prefix(':') {
        let len = ident_len(after);
        if len == 0 {
            return None;
        }
        pseudo = Some(match after[..len].to_ascii_lowercase().as_str() {
            "first" => PagePseudo::First,
            "left" => PagePseudo::Left,
            "right" => PagePseudo::Right,
            _ => return None,
        });
        rest = &after[len..];
    }
    // 其后只允许空白（调用方已去掉首尾空白）；逗号、第二个伪类、页名与伪类之间的空白都非法。
    if !rest.trim().is_empty() {
        return None;
    }
    Some(PageSelector { name, pseudo })
}

/// 把 `@page` 的声明块拆成顶层声明与嵌套的页边距规则（`@top-center { ... }` 等）。
/// 返回（顶层声明原文，[(页边距规则名, 规则体)]）。
pub(super) fn split_page_body(body: &str) -> (String, Vec<(String, String)>) {
    let mut decls = String::with_capacity(body.len());
    let mut nested = Vec::new();
    let mut rest = body;
    loop {
        // 找到下一个顶层的 `@`；它之前的内容是顶层声明。
        let Some(at) = top_level_at(rest) else {
            decls.push_str(rest);
            break;
        };
        decls.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let Some(open) = after.find('{') else {
            break;
        };
        // 不是块规则（如误写的 `@foo;`）：跳到分号。
        if let Some(semi) = after.find(';') {
            if semi < open {
                rest = &after[semi + 1..];
                continue;
            }
        }
        let name = after[..open].trim().to_ascii_lowercase();
        let inner = &after[open + 1..];
        let mut depth = 1usize;
        let mut close = inner.len();
        for (i, ch) in inner.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        nested.push((name, inner[..close].to_owned()));
        rest = inner.get(close + 1..).unwrap_or("");
    }
    (decls, nested)
}

/// 顶层（不在括号、字符串里）的第一个 `@` 的位置。
fn top_level_at(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (i, ch) in s.char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, '@') if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// 解析页边距规则列表：未知名字的规则丢弃。
pub(super) fn margin_rules(nested: Vec<(String, String)>) -> Vec<(MarginSlot, Vec<Declaration>)> {
    nested
        .into_iter()
        .filter_map(|(name, body)| Some((MarginSlot::from_name(&name)?, parse_declarations(&body))))
        .collect()
}

/// 页规则的每一项保留原始声明，资源相对路径由声明所在的样式表决定。
type PageDecl<'a> = (PageDeclKey, &'a Declaration);

/// 层叠排序键：(来源与重要性分带, 层序, 特指度, 出现顺序, 声明序号)。
type PageDeclKey = (u8, u32, u32, usize, usize);

impl StyleEngine {
    /// 页面上下文 `key` 的声明（`slot` 为 `None`）或某个页边距盒的声明，按层叠优先级从低到高排列，
    /// 后者覆盖前者。`@media` 条件按调用方视口求值。
    fn page_cascade(
        &self,
        key: &PageKey,
        slot: Option<MarginSlot>,
        viewport_w: f64,
        viewport_h: f64,
    ) -> Vec<PageDecl<'_>> {
        let mut stream: Vec<PageDecl<'_>> = Vec::new();
        let media_ok = self.media_results(&self.media_env(viewport_w, viewport_h));
        let ranks = self.layers.ranks();
        for rule in &self.page_rules {
            if !rule.conds.iter().all(|&c| media_ok[c]) {
                continue;
            }
            let Some(specificity) = rule
                .selectors
                .iter()
                .filter(|s| s.matches(key))
                .map(PageSelector::specificity)
                .max()
            else {
                continue;
            };
            let decls: Vec<&Declaration> = match slot {
                None => rule.decls.iter().collect(),
                Some(slot) => rule
                    .margins
                    .iter()
                    .filter(|(s, _)| *s == slot)
                    .flat_map(|(_, d)| d.iter())
                    .collect(),
            };
            for (i, d) in decls.into_iter().enumerate() {
                let rank = super::cascade_layers::LayerTree::rank_of(&ranks, rule.layer);
                let (band, layer_rank) = super::rule_band(rule.origin, d.important, rank);
                stream.push(((band, layer_rank, specificity, rule.order, i), d));
            }
        }
        stream.sort_by_key(|(key, _)| *key);
        stream
    }

    /// 页上下文继承根的自定义属性，页边距盒再继承页上下文。保留来源带与层序以处理回滚。
    fn page_base(&self, parent: &ComputedStyle, decls: &[PageDecl<'_>]) -> ComputedStyle {
        let mut style = ComputedStyle::anonymous_block(parent);
        let custom: Vec<_> = decls
            .iter()
            .filter(|(_, d)| d.key.starts_with("--"))
            .map(|((band, layer, ..), d)| (*band, *layer, d.key.as_str(), d.value.as_str()))
            .collect();
        super::custom_props::cascade(
            &custom,
            &parent.custom_props,
            &self.registry,
            &mut style.custom_props,
        );
        style
    }

    /// 为文档里可能出现的全部页面上下文层叠出页盒与页边距盒（Blink 每页调用 `StyleForPage` 与
    /// `StyleForPageMargins`；这里按页名 × `:first` × 左右预先求出，供碎片化查表）。
    /// `root` 是根元素的计算样式，`names` 是文档里 `page` 属性用到的页名。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn page_model(
        &self,
        root: &ComputedStyle,
        names: &BTreeSet<String>,
        default_size: [f64; 2],
        font_size: f64,
        options: &PageOptions,
        viewport_w: f64,
        viewport_h: f64,
    ) -> PageModel {
        let mut entries = BTreeMap::new();
        let all_names = std::iter::once(None).chain(names.iter().cloned().map(Some));
        for name in all_names {
            for bits in 0u8..4 {
                let key = PageKey {
                    name: name.clone(),
                    first: bits & 1 != 0,
                    left: bits & 2 != 0,
                };
                let decls = self.page_cascade(&key, None, viewport_w, viewport_h);
                let mut page_style = self.page_base(root, &decls);
                let properties: Vec<_> = decls
                    .iter()
                    .map(|(_, d)| {
                        (
                            d.key.clone(),
                            resolve_vars(&d.value, &page_style.custom_props).into_owned(),
                        )
                    })
                    .collect();
                let setup = PageSetup::resolve(&properties, default_size, font_size, options);
                apply_all(
                    self,
                    &mut page_style,
                    root,
                    &decls,
                    setup.size,
                    &[
                        "size",
                        "margin",
                        "margin-top",
                        "margin-right",
                        "margin-bottom",
                        "margin-left",
                    ],
                );
                let margins = MarginSlot::ALL
                    .into_iter()
                    .filter_map(|slot| {
                        let decls = self.page_cascade(&key, Some(slot), viewport_w, viewport_h);
                        margin_box(self, slot, &page_style, &decls, setup.size)
                    })
                    .collect();
                entries.insert(key, PageEntry { setup, margins });
            }
        }
        // 无名、非首页、右页总会随 entries 的第一组生成。
        let fallback = entries[&PageKey::default()].setup;
        PageModel {
            entries,
            fallback,
            image_bytes_left: None,
        }
    }
}

impl ComputedStyle {
    /// 继承 `parent` 的匿名块盒样式（页边距盒排版树的根）。
    pub(crate) fn anonymous_block(parent: &ComputedStyle) -> Self {
        let mut style = Self::inherit_from(parent);
        style.display = Display::Block;
        style
    }
}

/// 按书写顺序应用一组声明：先求字号与字体（`em` 依赖它们），再应用其余属性。
/// `skip` 中的属性由调用方另行处理。
fn apply_all(
    engine: &StyleEngine,
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    decls: &[PageDecl<'_>],
    page_size: [f64; 2],
    skip: &[&str],
) {
    let early = LengthContext {
        em: parent.font_size,
        root_fs: parent.font_size,
        viewport_w: page_size[0],
        viewport_h: page_size[1],
        percent_base: None,
    };
    for (_, d) in decls {
        let (key, raw) = (&d.key, &d.value);
        let value = resolve_vars(raw, &style.custom_props);
        match key.as_str() {
            "font-size" => {
                if value.trim().eq_ignore_ascii_case("inherit") {
                    style.font_size = parent.font_size;
                } else if let Some(px) = parse_font_size(value.trim(), parent.font_size, early) {
                    style.font_size = f64::from(px as f32);
                }
            }
            "font-family" | "font-weight" | "color" => {
                apply_declaration(style, parent, key, &value, early);
            }
            _ => {}
        }
    }
    let ctx = LengthContext {
        em: style.font_size,
        root_fs: parent.font_size,
        viewport_w: page_size[0],
        viewport_h: page_size[1],
        percent_base: None,
    };
    for ((_, _, _, order, _), d) in decls {
        let (key, raw) = (&d.key, &d.value);
        if matches!(
            key.as_str(),
            "font-size" | "font-family" | "font-weight" | "color"
        ) || skip.contains(&key.as_str())
            || key.starts_with("--")
        {
            continue;
        }
        let value = resolve_vars(raw, &style.custom_props);
        apply_declaration(style, parent, key, &value, ctx);
        if super::host_images::uses_images(key) && engine.resource_root.host_images() {
            engine.bind_image_source(style, *order);
        }
    }
}

/// 一个页边距盒的样式与内容。`content` 计算为 `none` / `normal` 时不生成盒（Blink
/// `CreateBlockNodeIfNeeded`）。`vertical-align` 不作为行内对齐，而是盒内内容的块轴对齐。
fn margin_box(
    engine: &StyleEngine,
    slot: MarginSlot,
    page_style: &ComputedStyle,
    decls: &[PageDecl<'_>],
    page_size: [f64; 2],
) -> Option<MarginBoxSpec> {
    let ((_, _, _, order, _), d) = decls
        .iter()
        .rev()
        .find(|(_, d)| d.key == "content" && super::generated::supported(&d.value))?;
    let mut style = engine.page_base(page_style, decls);
    let value = resolve_vars(&d.value, &style.custom_props);
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("normal") {
        return None;
    }
    let ctx = LengthContext {
        em: style.font_size,
        root_fs: page_style.font_size,
        viewport_w: page_size[0],
        viewport_h: page_size[1],
        percent_base: None,
    };
    let content = super::generated::PageContent::new(trimmed, engine.image_source(*order), ctx)?;
    let (ua_text_align, ua_vertical_align) = slot.ua_alignment();
    if let Some(align) = super::parse_text_align(ua_text_align) {
        style.text_align = align;
    }
    let vertical_align = decls
        .iter()
        .rev()
        .find(|(_, d)| d.key == "vertical-align")
        .map_or_else(
            || ua_vertical_align.to_owned(),
            |(_, d)| resolve_vars(&d.value, &style.custom_props).into_owned(),
        );
    apply_all(
        engine,
        &mut style,
        page_style,
        decls,
        page_size,
        &["content", "vertical-align", "display", "position", "float"],
    );
    Some(MarginBoxSpec {
        slot,
        style,
        content,
        align: content_alignment(&vertical_align),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: Option<&str>, first: bool, left: bool) -> PageKey {
        PageKey {
            name: name.map(str::to_owned),
            first,
            left,
        }
    }

    #[test]
    fn selectors_parse_match_and_rank_like_blink() {
        let named = parse_page_selectors("chapter:first").unwrap();
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].specificity(), 6);
        assert!(named[0].matches(&key(Some("chapter"), true, false)));
        assert!(!named[0].matches(&key(Some("chapter"), false, false)));
        assert!(!named[0].matches(&key(None, true, false)));
        let left = parse_page_selectors(" :LEFT ").unwrap();
        assert_eq!(left[0].specificity(), 1);
        assert!(left[0].matches(&key(Some("chapter"), false, true)));
        assert!(!left[0].matches(&key(None, false, false)));
        assert_eq!(parse_page_selectors("").unwrap()[0].specificity(), 0);
        assert_eq!(parse_page_selectors("-x").unwrap()[0].specificity(), 4);
        // Blink 不支持的写法都让整条规则无效（ParsePageSelector / UpdatePseudoPage）。
        for invalid in [
            ":blank",
            "chapter:first:left",
            ":first:left",
            "chapter, :left",
            ":left, :right",
            "chapter :first",
            ": first",
            ":nth(2)",
            "a b",
            "1x",
        ] {
            assert!(parse_page_selectors(invalid).is_none(), "{invalid}");
        }
        // `auto` 按页名接受，但没有页名为 auto 的页。
        let auto = parse_page_selectors("auto").unwrap();
        assert!(!auto[0].matches(&key(None, true, false)));
    }

    #[test]
    fn page_body_splits_declarations_and_margin_rules() {
        let (decls, nested) = split_page_body(
            "margin: 1in; @top-center { content: \"a{b}\" } size: a5; @bottom-right{content:counter(page)}",
        );
        assert!(decls.contains("margin: 1in;"));
        assert!(decls.contains("size: a5;"));
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].0, "top-center");
        assert_eq!(nested[1].1, "content:counter(page)");
        let rules = margin_rules(nested);
        assert_eq!(rules[0].0, MarginSlot::TopCenter);
        assert_eq!(rules[1].0, MarginSlot::BottomRight);
    }
}
