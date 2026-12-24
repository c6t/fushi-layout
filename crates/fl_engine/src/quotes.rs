//! CSS Generated Content 3 §2.4：`quotes` 属性与 open-quote / close-quote 的引号深度。
//! https://drafts.csswg.org/css-content-3/#quotes
//!
//! 出版模式按 CLREQ §5.2 与 KLREQ §6.1.3 选择东亚语种的外、内引号。
//! 归档度量和其他语言对齐 Blink `LayoutQuote` 与 `LayoutLocale::GetQuotesData`：
//! - `quotes: auto` 按元素的内容语言取 CLDR 引号；语言标签把 `-` 换成 `_` 后大小写不敏感地匹配，
//!   匹配不到就逐段去掉末尾子标签再试（`zh_Hant_TW` → `zh_Hant` → `zh`），最终回退 “ ” ‘ ’；
//! - 深度超过引号对数时用最后一对；深度为 0 的 close-quote 不输出也不减深度；
//! - no-open-quote / no-close-quote 只改深度不输出。

use super::ComputedStyle;

/// `quotes` 的计算值（继承属性）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Quotes {
    #[default]
    Auto,
    MatchParent,
    None,
    Pairs(Vec<(String, String)>),
}

/// `content` 中的四种引号关键字。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuoteKind {
    Open,
    Close,
    NoOpen,
    NoClose,
}

impl QuoteKind {
    pub(crate) fn parse(token: &str) -> Option<QuoteKind> {
        Some(match token.to_ascii_lowercase().as_str() {
            "open-quote" => QuoteKind::Open,
            "close-quote" => QuoteKind::Close,
            "no-open-quote" => QuoteKind::NoOpen,
            "no-close-quote" => QuoteKind::NoClose,
            _ => return None,
        })
    }
}

/// 处理 `quotes` 声明；不是该属性时返回 `false`。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    if key != "quotes" {
        return false;
    }
    match val.trim().to_ascii_lowercase().as_str() {
        "auto" | "initial" => style.quotes = Quotes::Auto,
        "match-parent" => style.quotes = Quotes::MatchParent,
        "none" => style.quotes = Quotes::None,
        "inherit" | "unset" => style.quotes = parent.quotes.clone(),
        _ => {
            if let Some(pairs) = parse_pairs(val) {
                style.quotes = Quotes::Pairs(pairs);
            }
        }
    }
    true
}

/// `[<string> <string>]+`；字符串个数为奇数或含其他 token 时整条声明无效。
fn parse_pairs(val: &str) -> Option<Vec<(String, String)>> {
    let mut strings = Vec::new();
    let mut rest = val.trim();
    while !rest.is_empty() {
        let (s, tail) = super::generated::leading_string(rest)?;
        strings.push(s);
        rest = tail.trim_start();
    }
    if strings.is_empty() || strings.len() % 2 != 0 {
        return None;
    }
    let mut it = strings.into_iter();
    let mut out = Vec::new();
    while let (Some(a), Some(b)) = (it.next(), it.next()) {
        out.push((a, b));
    }
    Some(out)
}

/// CLDR `delimiters`（quotationStart/End、alternateQuotationStart/End），按 ICU 区域名。
/// 只收录 Chromium 词典与 EPUB 场景常见的语言；未收录的语言回退基本引号。
const CLDR: &[(&str, [&str; 4])] = &[
    ("af", ["“", "”", "‘", "’"]),
    ("ar", ["”", "“", "’", "‘"]),
    ("be", ["«", "»", "„", "“"]),
    ("bg", ["„", "“", "„", "“"]),
    ("ca", ["«", "»", "“", "”"]),
    ("cs", ["„", "“", "‚", "‘"]),
    ("da", ["“", "”", "‘", "’"]),
    ("de", ["„", "“", "‚", "‘"]),
    ("el", ["«", "»", "“", "”"]),
    ("en", ["“", "”", "‘", "’"]),
    ("es", ["«", "»", "“", "”"]),
    ("et", ["„", "“", "‚", "‘"]),
    ("fa", ["«", "»", "‹", "›"]),
    ("fi", ["”", "”", "’", "’"]),
    ("fr", ["«", "»", "«", "»"]),
    ("fr_ch", ["«", "»", "‹", "›"]),
    ("hr", ["„", "“", "‚", "‘"]),
    ("hu", ["„", "”", "»", "«"]),
    ("hy", ["«", "»", "«", "»"]),
    ("id", ["“", "”", "‘", "’"]),
    ("it", ["«", "»", "“", "”"]),
    ("ja", ["「", "」", "『", "』"]),
    ("ka", ["„", "“", "«", "»"]),
    ("kk", ["«", "»", "„", "“"]),
    ("ko", ["“", "”", "‘", "’"]),
    ("lt", ["„", "“", "„", "“"]),
    ("nb", ["«", "»", "‘", "’"]),
    ("pl", ["„", "”", "«", "»"]),
    ("pt", ["“", "”", "‘", "’"]),
    ("pt_pt", ["«", "»", "“", "”"]),
    ("ro", ["„", "”", "«", "»"]),
    ("ru", ["«", "»", "„", "“"]),
    ("sk", ["„", "“", "‚", "‘"]),
    ("sl", ["„", "“", "‚", "‘"]),
    ("sr", ["„", "“", "‘", "’"]),
    ("sv", ["”", "”", "’", "’"]),
    ("th", ["“", "”", "‘", "’"]),
    ("tr", ["“", "”", "‘", "’"]),
    ("uk", ["«", "»", "„", "“"]),
    ("vi", ["“", "”", "‘", "’"]),
    ("zh", ["“", "”", "‘", "’"]),
    ("zh_hant", ["「", "」", "『", "』"]),
];

const BASIC: [&str; 4] = ["“", "”", "‘", "’"];

/// Blink `LayoutLocale::GetQuotesData`：逐段去掉末尾子标签查表。
pub(crate) fn for_lang(lang: Option<&str>) -> [&'static str; 4] {
    let Some(lang) = lang else {
        return BASIC;
    };
    let mut key = lang.trim().replace('-', "_").to_ascii_lowercase();
    loop {
        if let Some((_, q)) = CLDR.iter().find(|(k, _)| *k == key) {
            return *q;
        }
        match key.rfind('_') {
            Some(at) => key.truncate(at),
            None => return BASIC,
        }
    }
}

pub(super) fn vertical(style: &ComputedStyle) -> bool {
    style.writing_mode.is_vertical()
        && !style.sideways
        && style.text_orientation != crate::writing_modes::TextOrientation::Sideways
}

pub(super) fn supported(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "none" | "auto" | "match-parent"
    ) || parse_pairs(value).is_some()
}

fn automatic(lang: Option<&str>, vertical: bool) -> [&'static str; 4] {
    use crate::glyph_metrics::{backend, GlyphMetricsBackend};
    use crate::text::east_asian::Locale;

    if backend() == GlyphMetricsBackend::Exact {
        match lang.and_then(Locale::parse) {
            Some(Locale::Traditional | Locale::HongKong | Locale::Macao | Locale::Japanese) => {
                return ["「", "」", "『", "』"]
            }
            Some(Locale::Simplified | Locale::Korean) => {
                return if vertical {
                    ["『", "』", "「", "」"]
                } else {
                    BASIC
                }
            }
            None => {}
        }
    }
    for_lang(lang)
}

// CSS Content 3 §2.4.1。match-parent 要冻结父元素实际使用的引号系统。
// 后代继续继承这些引号，不应因后代改用另一语言或另一排版方向而再次选取。
pub(super) fn compute_parent(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    dom: &crate::dom::DomTree,
    id: crate::dom::NodeId,
    pseudo: bool,
) {
    if style.quotes != Quotes::MatchParent {
        return;
    }
    if parent.quotes != Quotes::Auto {
        style.quotes = parent.quotes.clone();
        return;
    }
    let origin = if pseudo || dom.document_element() == Some(id) {
        id
    } else {
        dom.node(id).parent.unwrap_or(id)
    };
    let [outer, end_outer, inner, end_inner] =
        automatic(dom.effective_lang(origin).as_deref(), vertical(parent));
    style.quotes = Quotes::Pairs(vec![
        (outer.to_owned(), end_outer.to_owned()),
        (inner.to_owned(), end_inner.to_owned()),
    ]);
}

impl Quotes {
    pub(crate) fn serialize(&self) -> String {
        match self {
            Self::None => "none".to_owned(),
            Self::Auto => "auto".to_owned(),
            Self::MatchParent => "match-parent".to_owned(),
            Self::Pairs(pairs) => pairs
                .iter()
                .flat_map(|(open, close)| [open, close])
                .map(|s| css_string(s))
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}

fn css_string(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\u{1}'..='\u{1f}' | '\u{7f}' => {
                let _ = write!(out, "\\{:x} ", c as u32);
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 文档顺序上的引号深度（跨越整棵树，不随元素作用域恢复）。
#[derive(Debug, Default)]
pub(crate) struct QuoteDepth(usize);

impl QuoteDepth {
    /// 输出一个引号关键字的文字并更新深度。
    pub(crate) fn emit(
        &mut self,
        kind: QuoteKind,
        quotes: &Quotes,
        lang: Option<&str>,
        vertical: bool,
    ) -> String {
        let pick = |index: usize, open: bool| -> String {
            match quotes {
                Quotes::None => String::new(),
                Quotes::Pairs(pairs) => {
                    let pair = &pairs[index.min(pairs.len() - 1)];
                    if open {
                        pair.0.clone()
                    } else {
                        pair.1.clone()
                    }
                }
                Quotes::Auto | Quotes::MatchParent => {
                    let q = automatic(lang, vertical);
                    let level = if index == 0 { 0 } else { 2 };
                    q[level + usize::from(!open)].to_owned()
                }
            }
        };
        match kind {
            QuoteKind::Open => {
                let text = pick(self.0, true);
                self.0 += 1;
                text
            }
            QuoteKind::NoOpen => {
                self.0 += 1;
                String::new()
            }
            QuoteKind::Close => {
                if self.0 == 0 {
                    return String::new();
                }
                self.0 -= 1;
                pick(self.0, false)
            }
            QuoteKind::NoClose => {
                self.0 = self.0.saturating_sub(1);
                String::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialization_preserves_control_codes_backslashes_and_strings() {
        let values = vec![
            ("a\"b\n".to_owned(), "\\''".to_owned()),
            ("".to_owned(), "\u{7f}".to_owned()),
        ];
        let css = Quotes::Pairs(values.clone()).serialize();
        assert_eq!(css, r#""a\"b\a " "\\''" "" "\7f ""#);
        assert_eq!(parse_pairs(&css), Some(values));
    }

    #[test]
    fn language_lookup_strips_subtags() {
        assert_eq!(for_lang(Some("ja-JP"))[0], "「");
        assert_eq!(for_lang(Some("zh-Hant-TW"))[0], "「");
        // ICU 不收录 zh_TW 这个别名，逐段截断落到 zh。
        assert_eq!(for_lang(Some("zh-TW"))[0], "“");
        // CfT 158 所带 ICU 的 de_CH 引号与 de 相同（实测 de-CH 与 de 的各级引号宽度一致），截断落到 de。
        assert_eq!(for_lang(Some("de-CH"))[2], "‚");
        assert_eq!(for_lang(Some("xx")), BASIC);
        assert_eq!(for_lang(None), BASIC);
    }

    #[test]
    fn depth_rules() {
        let mut d = QuoteDepth::default();
        let q = Quotes::Auto;
        assert_eq!(d.emit(QuoteKind::Close, &q, Some("ja"), false), "");
        assert_eq!(d.emit(QuoteKind::Open, &q, Some("ja"), false), "「");
        assert_eq!(d.emit(QuoteKind::Open, &q, Some("ja"), false), "『");
        assert_eq!(d.emit(QuoteKind::Open, &q, Some("ja"), false), "『");
        assert_eq!(d.emit(QuoteKind::NoClose, &q, Some("ja"), false), "");
        assert_eq!(d.emit(QuoteKind::Close, &q, Some("ja"), false), "』");
        assert_eq!(d.emit(QuoteKind::Close, &q, Some("ja"), false), "」");
        let pairs = Quotes::Pairs(vec![("<".into(), ">".into())]);
        assert_eq!(d.emit(QuoteKind::NoOpen, &pairs, None, false), "");
        assert_eq!(d.emit(QuoteKind::Open, &pairs, None, false), "<");
        assert_eq!(d.emit(QuoteKind::Close, &Quotes::None, None, false), "");
        assert!(parse_pairs("'a' 'b' 'c'").is_none());
        assert_eq!(
            parse_pairs(r#""«" "»" '\2039' '\203A'"#),
            Some(vec![("«".into(), "»".into()), ("‹".into(), "›".into())])
        );
    }
}
