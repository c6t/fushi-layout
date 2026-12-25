//! CSS Syntax 3 §4.3.5–§4.3.8。先解开 CSS 字符串或 URL 记号中的转义，再按 URL
//! 规则处理百分号、片段与查询。不能对 var() 所在的整条声明预先去掉反斜线。
use std::str::Chars;

fn whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn skip_lf(c: char, chars: &mut Chars<'_>) {
    if c == '\r' && chars.as_str().starts_with('\n') {
        chars.next();
    }
}

/// 调用方已消费反斜线并排除换行。十六进制后可有一个空白，CRLF 算一个。
fn escaped(chars: &mut Chars<'_>) -> Option<char> {
    let first = chars.next()?;
    let Some(mut code) = first.to_digit(16) else {
        return Some(if first == '\0' {
            char::REPLACEMENT_CHARACTER
        } else {
            first
        });
    };
    for _ in 1..6 {
        let Some(digit) = chars.clone().next().and_then(|c| c.to_digit(16)) else {
            break;
        };
        chars.next();
        code = code * 16 + digit;
    }
    if let Some(c) = chars.clone().next().filter(|c| whitespace(*c)) {
        chars.next();
        skip_lf(c, chars);
    }
    Some(
        char::from_u32(code)
            .filter(|c| *c != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER),
    )
}

/// 属性名允许转义和 CSS 全局关键字。只读开头的 ident，余下的类型单独验证。
pub(super) fn leading_ident(value: &str) -> Option<(String, &str)> {
    // 字面负号不能单独作名称或直接后接数字。转义出的负号是普通名称字符。
    let started = |name: &str| !(name.is_empty() || name == "-" && value.starts_with('-'));
    let mut chars = value.chars();
    let mut out = String::new();
    while let Some(c) = chars.clone().next() {
        if c == '\\' {
            chars.next();
            if matches!(chars.clone().next()?, '\n' | '\r' | '\x0c') {
                return None;
            }
            out.push(escaped(&mut chars)?);
        } else if c.is_ascii_alphabetic()
            || matches!(c, '-' | '_')
            || !c.is_ascii()
            || c.is_ascii_digit() && started(&out)
        {
            out.push(chars.next()?);
        } else {
            break;
        }
    }
    started(&out).then_some((out, chars.as_str()))
}

/// 读开头的一个 CSS 字符串，返回内容和未消费的后缀。
pub(super) fn leading_string(value: &str) -> Option<(String, &str)> {
    let mut chars = value.chars();
    let quote = chars.next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let mut out = String::new();
    loop {
        match chars.next()? {
            c if c == quote => return Some((out, chars.as_str())),
            '\\' => match chars.clone().next()? {
                c @ ('\n' | '\r' | '\x0c') => {
                    chars.next();
                    skip_lf(c, &mut chars);
                }
                _ => out.push(escaped(&mut chars)?),
            },
            '\n' | '\r' | '\x0c' => return None,
            '\0' => out.push(char::REPLACEMENT_CHARACTER),
            c => out.push(c),
        }
    }
}

pub(super) fn string(token: &str) -> Option<String> {
    let (value, tail) = leading_string(token)?;
    tail.trim_matches(whitespace).is_empty().then_some(value)
}

/// url() 参数。无引号时非结尾空白、裸括号、引号和不可打印字符使整个记号无效。
pub(super) fn argument(input: &str) -> Option<String> {
    let input = input.trim_start_matches(whitespace);
    if input.starts_with(['"', '\'']) {
        return string(input);
    }
    let mut chars = input.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if chars.as_str().starts_with(['\n', '\r', '\x0c']) {
                    return None;
                }
                out.push(escaped(&mut chars)?)
            }
            c if whitespace(c) => {
                return chars
                    .as_str()
                    .trim_matches(whitespace)
                    .is_empty()
                    .then_some(out)
            }
            '\0' => out.push(char::REPLACEMENT_CHARACTER),
            '"' | '\'' | '(' | ')' | '\x01'..='\x08' | '\x0b' | '\x0e'..='\x1f' | '\x7f' => {
                return None
            }
            c => out.push(c),
        }
    }
    Some(out)
}

pub(super) fn parse_url(token: &str) -> Option<String> {
    argument(super::strip_prefix_ci(token.trim(), "url(")?.strip_suffix(')')?)
}

/// @import 和 image-set() 同时接受字符串与 url()。
pub(super) fn url_or_string(token: &str) -> Option<String> {
    parse_url(token).or_else(|| string(token.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_and_bare_urls_have_different_whitespace_and_escape_rules() {
        assert_eq!(
            parse_url(r#"URL(a\ b\)c.png)"#).as_deref(),
            Some("a b)c.png")
        );
        assert_eq!(
            parse_url("url(a\\000020\r\nb.png)").as_deref(),
            Some("a b.png")
        );
        assert_eq!(url_or_string("'x\\\r\ny\\20 z'").as_deref(), Some("xy z"));
        assert_eq!(
            parse_url(r#"url('\D800 \110000 \0 ')"#).as_deref(),
            Some("���")
        );
        assert_eq!(
            parse_url(r#"url(\6f ne%20two.png)"#).as_deref(),
            Some("one%20two.png")
        );
        for bad in [
            "url(a b)",
            "url(foo(bar))",
            "url(foo\\\nbar)",
            "url('a'b)",
            "url(a\x07)",
            "url(a\\)",
        ] {
            assert!(parse_url(bad).is_none(), "{bad}");
        }
    }
}
