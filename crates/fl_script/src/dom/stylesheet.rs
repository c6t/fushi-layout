//! 脚本的过渡和计算样式共用同一份活动规则。条件交给当前布局环境判断。
//! 在样式表中按源码次序向前走，进入活动条件组时不重新扫描其全部子规则。
use super::{parse_declarations, CssRule, Poller};
use crate::LayoutProvider;
use std::borrow::Cow;

pub(super) fn media(query: &str, provider: Option<&dyn LayoutProvider>) -> bool {
    let query = query.trim();
    query.is_empty()
        || query.eq_ignore_ascii_case("all")
        || provider.map_or_else(
            || query.eq_ignore_ascii_case("screen"),
            |p| p.match_media(query),
        )
}

fn active(header: &str, provider: Option<&dyn LayoutProvider>) -> bool {
    let end = header
        .find(|c: char| c.is_ascii_whitespace() || c == '(')
        .unwrap_or(header.len());
    let (group, condition) = header.split_at(end);
    let condition = condition.trim();
    if group.eq_ignore_ascii_case("@media") {
        return media(condition, provider);
    }
    group.eq_ignore_ascii_case("@supports")
        && provider.is_some_and(|p| p.supports_condition(condition))
}

pub(super) fn without_comments(raw: &str) -> Cow<'_, str> {
    if !raw.contains("/*") {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut first = 0;
    let mut quoted = None;
    let mut it = raw.char_indices().peekable();
    while let Some((pos, ch)) = it.next() {
        if ch == '\\' {
            it.next();
            continue;
        }
        if let Some(quote) = quoted {
            if quote == ch {
                quoted = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quoted = Some(ch);
        } else if ch == '/' && it.peek().is_some_and(|(_, x)| *x == '*') {
            out.push_str(&raw[first..pos]);
            out.push(' ');
            it.next();
            first = raw.len();
            while let Some((_, x)) = it.next() {
                if x == '*' && it.peek().is_some_and(|(_, x)| *x == '/') {
                    if let Some((end, _)) = it.next() {
                        first = end + 1;
                    }
                    break;
                }
            }
        }
    }
    out.push_str(&raw[first..]);
    Cow::Owned(out)
}

/// 引号、转义、函数、属性选择器中的分隔符属于值。所有切片都落在 UTF-8 边界。
fn delimiters(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut quote = None;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut poll = Poller::new();
    text.char_indices()
        .take_while(move |_| !poll.tick())
        .filter(move |&(_, ch)| {
            if escaped {
                escaped = false;
                return false;
            }
            if ch == '\\' {
                escaped = true;
                return false;
            }
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                return false;
            }
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                ';' | '{' | '}' => return depth == 0,
                _ => {}
            }
            false
        })
}

pub(super) fn declarations(raw: &str) -> impl Iterator<Item = &str> {
    let mut start = 0;
    let mut depth = 0usize;
    delimiters(raw)
        .chain(std::iter::once((raw.len(), ';')))
        .filter_map(move |(pos, ch)| {
            match ch {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                ';' if depth == 0 => {
                    let entry = &raw[start..pos];
                    start = pos + 1;
                    return Some(entry);
                }
                _ => {}
            }
            None
        })
}

pub(super) fn parse(css: &str, provider: Option<&dyn LayoutProvider>, out: &mut Vec<CssRule>) {
    let text = without_comments(css);
    let mut first = 0;
    let mut depth = 0usize;
    let mut selector = None;
    for (pos, ch) in delimiters(&text) {
        match (depth, ch) {
            (0, '{') => {
                let header = text[first..pos].trim();
                first = pos + 1;
                if header.starts_with('@') && active(header, provider) {
                    continue;
                }
                if !header.is_empty() && !header.starts_with('@') {
                    selector = Some(header);
                }
                depth = 1;
            }
            (0, _) => first = pos + 1,
            (_, '{') => depth += 1,
            (1, '}') => {
                if let Some(header) = selector.take() {
                    let decls = parse_declarations(&text[first..pos]);
                    if !decls.is_empty() {
                        out.push(CssRule {
                            selector: header.to_owned(),
                            decls,
                        });
                    }
                }
                first = pos + 1;
                depth = 0;
            }
            (_, '}') => depth -= 1,
            _ => {}
        }
    }
}
