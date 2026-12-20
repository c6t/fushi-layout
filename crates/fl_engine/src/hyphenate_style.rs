//! `hyphenate-character` / `-webkit-hyphenate-character`、`hyphenate-limit-chars`、
//! `hyphenate-limit-lines` 与 `hyphenate-limit-last`（CSS Text 4 §6）。
//!
//! - `css_properties.json5`：四者均为继承属性；`-webkit-hyphenate-character` 是
//!   `hyphenate-character` 的别名（`alias_for`），共用同一字段。
//! - `HyphenateCharacter::ParseSingleValue`：`auto` | `<string>`（只收一个字符串记号）；计算值
//!   `auto` 存为空 `AtomicString`，空字符串 `""` 是合法值，表示断字处不插入任何字符。
//! - `ConsumeHyphenateLimitChars`：1–3 个 `auto` | 正整数（≥ 1），多于 3 个记号整条声明无效；
//!   `ConvertHyphenateLimitChars` 把 `auto` 记为 0，缺省项补 0，值按 `uint8_t` 饱和存放
//!   （`StyleHyphenateLimitChars`）。
//! - `hyphenate-limit-lines`（CSS Text 4 §6.3）：`no-limit`（`None`）或非负整数 `<integer [0,∞]>`，
//!   按 `u16` 饱和；`Some(0)` 表示完全禁止断字行，供段落最优断行器限制连续断字阶梯。
//! - `hyphenate-limit-last`（CSS Text 4 §6.4）：`none | always | column | page | spread`。
//! - `ComputedStyle::HyphenString`：给了字符串就用它，否则主字体有 U+2010 用 U+2010，没有用 U+002D。
//! - `ComputedStyle::GetHyphenationWithLimits` → `Hyphenation::SetLimits`：见
//!   [`crate::hyphenation::HyphenLimits::from_css`]。

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::ComputedStyle;
use crate::fonts::LoadedFont;
use crate::hyphenation::HyphenLimits;

/// CSS Text 4 §6.4 `hyphenate-limit-last`（继承属性）：限制片段末行断字。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HyphenateLimitLast {
    #[default]
    None,
    Always,
    Column,
    Page,
    Spread,
}

/// 断字相关的继承样式。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Hyphenate {
    /// `hyphenate-character` 的计算值；`None` 为 `auto`。
    pub(crate) character: Option<String>,
    /// `hyphenate-limit-chars` 的 `[词长, 前, 后]`，0 为 `auto`。
    pub(crate) limit_chars: [u8; 3],
    /// `hyphenate-limit-lines` 的计算值；`None` 为 `no-limit`，`Some(0)` 表示完全禁止断字行。
    pub(crate) limit_lines: Option<u16>,
    /// `hyphenate-limit-last` 的计算值（初始值 `None`）。
    pub(crate) limit_last: HyphenateLimitLast,
}

impl Hyphenate {
    /// Blink `ComputedStyle::HyphenString`。`primary_has_hyphen`：主字体是否有 U+2010 的字形。
    pub(crate) fn hyphen_string(&self, primary_has_hyphen: bool) -> &str {
        match &self.character {
            Some(s) => s.as_str(),
            None if primary_has_hyphen => "\u{2010}",
            None => "-",
        }
    }

    /// 交给断字器的长度限制。
    pub(crate) fn limits(&self) -> HyphenLimits {
        let [word, before, after] = self.limit_chars;
        HyphenLimits::from_css(u32::from(word), u32::from(before), u32::from(after))
    }
}

/// 连字符串的字体分段：`primary` 覆盖整串时整串一段；否则逐个字素簇按首字符沿回退栈取字体，
/// 相邻同字体的簇合并。找不到任何字体的簇丢弃（与正文缺字时一样不出字形）。
pub(crate) fn font_segments<'f>(
    text: &str,
    primary: Option<&'f LoadedFont>,
    resolve: impl Fn(char) -> Option<&'f LoadedFont>,
) -> Vec<(Range<usize>, &'f LoadedFont)> {
    if text.is_empty() {
        return Vec::new();
    }
    if let Some(p) = primary {
        if text.chars().all(|c| p.has_glyph(c)) {
            return vec![(0..text.len(), p)];
        }
    }
    let mut out: Vec<(Range<usize>, &'f LoadedFont)> = Vec::new();
    for (start, cluster) in text.grapheme_indices(true) {
        let Some(first) = cluster.chars().next() else {
            continue;
        };
        let Some(font) = resolve(first).or(primary) else {
            continue;
        };
        let end = start + cluster.len();
        match out.last_mut() {
            Some((range, f)) if std::ptr::eq(*f, font) && range.end == start => range.end = end,
            _ => out.push((start..end, font)),
        }
    }
    out
}

/// 处理本模块的属性，返回 `key` 是否属于本类。无效值保持原值（整条声明丢弃）。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    if !key.starts_with("hyphenate-") && key != "-webkit-hyphenate-character" {
        return false;
    }
    let lower = val.trim().to_ascii_lowercase();
    // 本模块全部属性均继承：`unset` 等同 `inherit`。
    let inherit = matches!(lower.as_str(), "inherit" | "unset");
    let initial = lower == "initial";
    match key {
        "hyphenate-character" | "-webkit-hyphenate-character" => {
            if inherit {
                style
                    .hyphenate
                    .character
                    .clone_from(&parent.hyphenate.character);
            } else if initial || lower == "auto" {
                style.hyphenate.character = None;
            } else if let Some(s) = parse_single_string(val) {
                style.hyphenate.character = Some(s);
            }
        }
        "hyphenate-limit-chars" => {
            if inherit {
                style.hyphenate.limit_chars = parent.hyphenate.limit_chars;
            } else if initial {
                style.hyphenate.limit_chars = [0; 3];
            } else if let Some(v) = parse_limit_chars(&lower) {
                style.hyphenate.limit_chars = v;
            }
        }
        "hyphenate-limit-lines" => {
            if inherit {
                style.hyphenate.limit_lines = parent.hyphenate.limit_lines;
            } else if initial {
                style.hyphenate.limit_lines = None;
            } else if let Some(v) = parse_limit_lines(&lower) {
                style.hyphenate.limit_lines = v;
            }
        }
        "hyphenate-limit-last" => {
            if inherit {
                style.hyphenate.limit_last = parent.hyphenate.limit_last;
            } else if initial {
                style.hyphenate.limit_last = HyphenateLimitLast::None;
            } else if let Some(v) = parse_limit_last(&lower) {
                style.hyphenate.limit_last = v;
            }
        }
        _ => return false,
    }
    true
}

/// 解析 `hyphenate-limit-lines`：`no-limit | <integer [0,∞]>`。
///
/// 返回 `Some(None)` 表示 `no-limit`，`Some(Some(n))` 表示按 `u16` 饱和后的非负整数，
/// 负数、小数、多记号或未知关键字返回 `None`。
pub(super) fn parse_limit_lines(val: &str) -> Option<Option<u16>> {
    let tok = val.trim();
    if tok == "no-limit" {
        return Some(None);
    }
    let digits = tok.strip_prefix('+').unwrap_or(tok);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = digits.parse::<u64>().unwrap_or(u64::MAX);
    Some(Some(u16::try_from(n).unwrap_or(u16::MAX)))
}

/// 解析 `hyphenate-limit-last`：`none | always | column | page | spread`。
pub(super) fn parse_limit_last(val: &str) -> Option<HyphenateLimitLast> {
    match val.trim() {
        "none" => Some(HyphenateLimitLast::None),
        "always" => Some(HyphenateLimitLast::Always),
        "column" => Some(HyphenateLimitLast::Column),
        "page" => Some(HyphenateLimitLast::Page),
        "spread" => Some(HyphenateLimitLast::Spread),
        _ => None,
    }
}

/// `[ auto | <integer [1,∞]> ]{1,3}`；`auto` 记 0，缺省项补 0，按 `uint8_t` 饱和。
fn parse_limit_chars(val: &str) -> Option<[u8; 3]> {
    let tokens: Vec<&str> = val.split_ascii_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 3 {
        return None;
    }
    let mut out = [0u8; 3];
    for (slot, tok) in out.iter_mut().zip(&tokens) {
        *slot = if *tok == "auto" {
            0
        } else {
            let digits = tok.strip_prefix('+').unwrap_or(tok);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            // 全是数字：超出 u64 也按饱和处理。
            let n = digits.parse::<u64>().unwrap_or(u64::MAX);
            if n == 0 {
                return None;
            }
            u8::try_from(n).unwrap_or(u8::MAX)
        };
    }
    Some(out)
}

/// 恰好一个 CSS 字符串记号（CSS Syntax 3 §4.3.5，含转义）。不是单个字符串返回 `None`。
fn parse_single_string(val: &str) -> Option<String> {
    let mut chars = val.trim().chars().peekable();
    let quote = chars.next().filter(|c| matches!(c, '"' | '\''))?;
    let mut out = String::new();
    // 未闭合的字符串在声明末尾按 EOF 闭合（CSS Syntax：parse error, return the string）。
    while let Some(c) = chars.next() {
        if c == quote {
            break;
        }
        match c {
            // 字符串里的裸换行使记号变成 bad-string。
            '\n' | '\r' | '\u{c}' => return None,
            '\\' => match chars.peek().copied() {
                None => {}
                Some('\n' | '\u{c}') => {
                    chars.next();
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                Some(h) if h.is_ascii_hexdigit() => {
                    let mut code: u32 = 0;
                    let mut n = 0;
                    while n < 6 {
                        match chars.peek().and_then(|c| c.to_digit(16)) {
                            Some(d) => {
                                code = code * 16 + d;
                                chars.next();
                                n += 1;
                            }
                            None => break,
                        }
                    }
                    if matches!(chars.peek(), Some(' ' | '\t' | '\n')) {
                        chars.next();
                    }
                    let ch = if code == 0 || (0xD800..=0xDFFF).contains(&code) {
                        '\u{FFFD}'
                    } else {
                        char::from_u32(code).unwrap_or('\u{FFFD}')
                    };
                    out.push(ch);
                }
                Some(other) => {
                    chars.next();
                    out.push(other);
                }
            },
            _ => out.push(c),
        }
    }
    if chars.any(|c| !c.is_whitespace()) {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{
        apply, parse_limit_chars, parse_limit_last, parse_limit_lines, parse_single_string,
        Hyphenate, HyphenateLimitLast,
    };
    use crate::style::{ComputedStyle, LineHeight};

    #[test]
    fn hyphenate_character_takes_exactly_one_string() {
        assert_eq!(parse_single_string("\"=\""), Some("=".to_owned()));
        assert_eq!(parse_single_string("'\\2010'"), Some("\u{2010}".to_owned()));
        assert_eq!(parse_single_string("\"\""), Some(String::new()));
        assert_eq!(parse_single_string("\"a\" \"b\""), None);
        assert_eq!(parse_single_string("auto"), None);
        assert_eq!(parse_single_string("attr(x)"), None);
    }

    #[test]
    fn hyphenate_limit_chars_grammar() {
        assert_eq!(parse_limit_chars("auto"), Some([0, 0, 0]));
        assert_eq!(parse_limit_chars("6"), Some([6, 0, 0]));
        assert_eq!(parse_limit_chars("6 auto 3"), Some([6, 0, 3]));
        assert_eq!(parse_limit_chars("auto 2"), Some([0, 2, 0]));
        assert_eq!(parse_limit_chars("1000 1 1"), Some([255, 1, 1]));
        assert_eq!(parse_limit_chars("0"), None);
        assert_eq!(parse_limit_chars("-1"), None);
        assert_eq!(parse_limit_chars("2.5"), None);
        assert_eq!(parse_limit_chars("1 2 3 4"), None);
    }

    #[test]
    fn hyphenate_limit_lines_grammar() {
        assert_eq!(parse_limit_lines("no-limit"), Some(None));
        assert_eq!(parse_limit_lines("0"), Some(Some(0)));
        assert_eq!(parse_limit_lines("+0"), Some(Some(0)));
        assert_eq!(parse_limit_lines("2"), Some(Some(2)));
        assert_eq!(parse_limit_lines("+3"), Some(Some(3)));
        assert_eq!(parse_limit_lines("100000"), Some(Some(u16::MAX)));
        assert_eq!(
            parse_limit_lines("9999999999999999999999999"),
            Some(Some(u16::MAX))
        );
        assert_eq!(parse_limit_lines("-1"), None);
        assert_eq!(parse_limit_lines("1.5"), None);
        assert_eq!(parse_limit_lines("2 3"), None);
        assert_eq!(parse_limit_lines("auto"), None);
        assert_eq!(parse_limit_lines(""), None);
    }

    #[test]
    fn hyphenate_limit_last_grammar() {
        assert_eq!(parse_limit_last("none"), Some(HyphenateLimitLast::None));
        assert_eq!(parse_limit_last("always"), Some(HyphenateLimitLast::Always));
        assert_eq!(parse_limit_last("column"), Some(HyphenateLimitLast::Column));
        assert_eq!(parse_limit_last("page"), Some(HyphenateLimitLast::Page));
        assert_eq!(parse_limit_last("spread"), Some(HyphenateLimitLast::Spread));
        assert_eq!(parse_limit_last("auto"), None);
        assert_eq!(parse_limit_last("page spread"), None);
    }

    #[test]
    fn hyphenate_limit_lines_and_last_cascade_and_inherit() {
        let mut parent = ComputedStyle::root_default(16.0, LineHeight::Normal);
        let root = parent.clone();
        assert!(apply(&mut parent, &root, "hyphenate-limit-lines", "2"));
        assert!(apply(&mut parent, &root, "hyphenate-limit-last", "spread"));
        assert_eq!(parent.hyphenate.limit_lines, Some(2));
        assert_eq!(parent.hyphenate.limit_last, HyphenateLimitLast::Spread);

        // 继承属性：先改写再通过 inherit / unset 恢复父值，initial 恢复初始值。
        let mut child = ComputedStyle::inherit_from(&parent);
        assert_eq!(child.hyphenate.limit_lines, Some(2));
        assert_eq!(child.hyphenate.limit_last, HyphenateLimitLast::Spread);

        assert!(apply(&mut child, &parent, "hyphenate-limit-lines", "0"));
        assert!(apply(&mut child, &parent, "hyphenate-limit-last", "column"));
        assert_eq!(child.hyphenate.limit_lines, Some(0));
        assert_eq!(child.hyphenate.limit_last, HyphenateLimitLast::Column);

        // 无效声明不覆盖原值。
        assert!(apply(&mut child, &parent, "hyphenate-limit-lines", "-3"));
        assert!(apply(&mut child, &parent, "hyphenate-limit-last", "bogus"));
        assert_eq!(child.hyphenate.limit_lines, Some(0));
        assert_eq!(child.hyphenate.limit_last, HyphenateLimitLast::Column);

        assert!(apply(&mut child, &parent, "hyphenate-limit-lines", "unset"));
        assert!(apply(
            &mut child,
            &parent,
            "hyphenate-limit-last",
            "inherit"
        ));
        assert_eq!(child.hyphenate.limit_lines, Some(2));
        assert_eq!(child.hyphenate.limit_last, HyphenateLimitLast::Spread);

        assert!(apply(
            &mut child,
            &parent,
            "hyphenate-limit-lines",
            "initial"
        ));
        assert!(apply(
            &mut child,
            &parent,
            "hyphenate-limit-last",
            "initial"
        ));
        assert_eq!(child.hyphenate.limit_lines, None);
        assert_eq!(child.hyphenate.limit_last, HyphenateLimitLast::None);
    }

    #[test]
    fn hyphen_string_follows_computed_style() {
        let auto = Hyphenate::default();
        assert_eq!(auto.hyphen_string(true), "\u{2010}");
        assert_eq!(auto.hyphen_string(false), "-");
        let custom = Hyphenate {
            character: Some("=".to_owned()),
            limit_chars: [0; 3],
            limit_lines: None,
            limit_last: HyphenateLimitLast::None,
        };
        assert_eq!(custom.hyphen_string(true), "=");
    }
}
