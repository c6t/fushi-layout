//! 页面上下文的层叠（CSS Paged Media 3 §4）。
//!
//! - 选择器列表中的任一选择器匹配即可，取匹配项的最高特指度。
//! - 来源与 `!important` 分带，带内按层、特指度与出现顺序层叠。
//! - 页面上下文继承根元素的计算样式；页边距盒继承页面上下文，UA 样式表给出各盒的
//!   `text-align` 与 `vertical-align`。
use super::{
    apply_declaration, parse_declarations, parse_font_size, resolve_vars, ComputedStyle,
    Declaration, Display, LengthContext, StyleEngine,
};
use crate::page_margins::{content_alignment, MarginSlot};
use crate::paged::{MarginBoxSpec, PageEntry, PageKey, PageModel, PageOptions, PageSetup};
use std::collections::{BTreeMap, BTreeSet};

use fl_selectors::page::Specificity;
pub(super) use fl_selectors::page::{parse_page_selectors, PageSelector};

fn matches(selector: &PageSelector, key: &PageKey) -> bool {
    (selector.name.is_none() || selector.name == key.name)
        && (!selector.first || key.first)
        && (!selector.blank || key.blank)
        && (!selector.left || key.left)
        && (!selector.right || !key.left)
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

/// 层叠排序键：(来源与重要性分带, 层序, 特指度, 出现顺序, 声明序号)。
type PageDeclKey = (u8, u32, Specificity, usize, usize);

impl StyleEngine {
    /// 页面上下文 `key` 的声明（`slot` 为 `None`）或某个页边距盒的声明，按层叠优先级从低到高排列，
    /// 后者覆盖前者。`@media` 条件按调用方视口求值。
    fn page_cascade(
        &self,
        key: &PageKey,
        slot: Option<MarginSlot>,
        viewport_w: f64,
        viewport_h: f64,
    ) -> Vec<(String, String)> {
        let mut stream: Vec<(PageDeclKey, &Declaration)> = Vec::new();
        let media_ok = self.media_results(&self.media_env(viewport_w, viewport_h));
        let ranks = self.layers.ranks();
        for rule in &self.page_rules {
            if !rule.conds.iter().all(|&c| media_ok[c]) {
                continue;
            }
            let Some(specificity) = rule
                .selectors
                .iter()
                .filter(|s| matches(s, key))
                .map(|s| s.specificity)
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
            .into_iter()
            .map(|(_, d)| (d.key.clone(), d.value.clone()))
            .collect()
    }

    /// 页面上下文的声明（无页边距盒）。
    pub(crate) fn page_declarations(
        &self,
        key: &PageKey,
        viewport_w: f64,
        viewport_h: f64,
    ) -> Vec<(String, String)> {
        self.page_cascade(key, None, viewport_w, viewport_h)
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
            // 插入的空白页没有首个内容，不带页名，首页之前的空页不输出。
            let blank = name.is_none()
                && self
                    .page_rules
                    .iter()
                    .any(|r| r.selectors.iter().any(|s| s.blank));
            for bits in 0u8..if blank { 6 } else { 4 } {
                let key = PageKey {
                    name: name.clone(),
                    first: bits & 2 != 0,
                    left: bits & 1 != 0,
                    blank: bits & 4 != 0,
                };
                let decls = self.page_declarations(&key, viewport_w, viewport_h);
                let setup = PageSetup::resolve(&decls, default_size, font_size, options);
                let page_style = page_context_style(root, &decls, setup.size);
                let margins = MarginSlot::ALL
                    .into_iter()
                    .filter_map(|slot| {
                        let decls = self.page_cascade(&key, Some(slot), viewport_w, viewport_h);
                        margin_box(slot, &page_style, &decls, setup.size)
                    })
                    .collect();
                entries.insert(key, PageEntry { setup, margins });
            }
        }
        let fallback = PageSetup::resolve(
            &self.page_declarations(&PageKey::default(), viewport_w, viewport_h),
            default_size,
            font_size,
            options,
        );
        PageModel { entries, fallback }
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
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    decls: &[(String, String)],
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
    for (key, raw) in decls {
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
    for (key, raw) in decls {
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
    }
}

/// 页面上下文的样式：继承根元素（Blink `StyleForPage` 以根元素样式为父样式），页盒是块盒。
/// 只用于向页边距盒继承；`size`、`margin` 等页盒属性由 `PageSetup` 求值。
fn page_context_style(
    root: &ComputedStyle,
    decls: &[(String, String)],
    page_size: [f64; 2],
) -> ComputedStyle {
    let mut style = ComputedStyle::inherit_from(root);
    style.display = Display::Block;
    apply_all(
        &mut style,
        root,
        decls,
        page_size,
        &[
            "size",
            "margin",
            "margin-top",
            "margin-right",
            "margin-bottom",
            "margin-left",
        ],
    );
    style
}

/// 一个页边距盒的样式与内容。`content` 计算为 `none` / `normal` 时不生成盒（Blink
/// `CreateBlockNodeIfNeeded`）。`vertical-align` 不作为行内对齐，而是盒内内容的块轴对齐。
fn margin_box(
    slot: MarginSlot,
    page_style: &ComputedStyle,
    decls: &[(String, String)],
    page_size: [f64; 2],
) -> Option<MarginBoxSpec> {
    let content = decls
        .iter()
        .rev()
        .find(|(k, _)| k == "content")
        .map(|(_, v)| resolve_vars(v, &page_style.custom_props))?;
    let trimmed = content.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("normal") {
        return None;
    }
    let (ua_text_align, ua_vertical_align) = slot.ua_alignment();
    let mut all = vec![("text-align".to_owned(), ua_text_align.to_owned())];
    all.extend(decls.iter().cloned());
    let vertical_align = decls
        .iter()
        .rev()
        .find(|(k, _)| k == "vertical-align")
        .map_or(ua_vertical_align.to_owned(), |(_, v)| v.clone());
    let mut style = ComputedStyle::inherit_from(page_style);
    style.display = Display::Block;
    apply_all(
        &mut style,
        page_style,
        &all,
        page_size,
        &["content", "vertical-align", "display", "position", "float"],
    );
    Some(MarginBoxSpec {
        slot,
        style,
        content: content.trim().to_owned(),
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
            blank: false,
        }
    }

    #[test]
    fn selectors_match_and_rank_by_component() {
        let named = parse_page_selectors("chapter:first").unwrap();
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].specificity, (1, 1, 0));
        assert!(matches(&named[0], &key(Some("chapter"), true, false)));
        assert!(!matches(&named[0], &key(Some("chapter"), false, false)));
        assert!(!matches(&named[0], &key(None, true, false)));
        let left = parse_page_selectors(" :LEFT ").unwrap();
        assert_eq!(left[0].specificity, (0, 0, 1));
        assert!(matches(&left[0], &key(Some("chapter"), false, true)));
        assert!(!matches(&left[0], &key(None, false, false)));
        assert_eq!(parse_page_selectors("").unwrap()[0].specificity, (0, 0, 0));
        assert_eq!(
            parse_page_selectors("-x").unwrap()[0].specificity,
            (1, 0, 0)
        );
        let group =
            parse_page_selectors(r"chapter:first:left, :blank:LEFT:left, a\,b:\72 ight").unwrap();
        assert_eq!(group.len(), 3);
        assert!(matches(&group[0], &key(Some("chapter"), true, true)));
        assert!(!matches(&group[0], &key(Some("chapter"), true, false)));
        let blank = PageKey {
            blank: true,
            ..key(None, false, true)
        };
        assert!(matches(&group[1], &blank));
        assert!(!matches(&group[1], &key(None, false, true)));
        assert_eq!(group[1].specificity, (0, 1, 2));
        assert!(matches(&group[2], &key(Some("a,b"), false, false)));
        for invalid in [
            ":left,",
            ":first,,:right",
            "chapter:first :left",
            ":left, unknown:no",
            ",:right",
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
        assert!(!matches(&auto[0], &key(None, true, false)));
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
