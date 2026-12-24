//! CSS Syntax 3 §4.3。字体与容器的度量代入共用尺寸记号边界。
//! 只换算带目标单位的完整 dimension。保留原声明中的其他字节和 f64 精度。
use std::borrow::Cow;

fn digit(input: &[u8], at: usize) -> bool {
    input.get(at).is_some_and(u8::is_ascii_digit)
}

fn number_end(b: &[u8], mut i: usize) -> Option<usize> {
    if matches!(b[i], b'+' | b'-') {
        i += 1;
    }
    let start = i;
    while digit(b, i) {
        i += 1;
    }
    if b.get(i) == Some(&b'.') && digit(b, i + 1) {
        i += 1;
        while digit(b, i) {
            i += 1;
        }
    }
    if i == start {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let next = if matches!(b.get(i + 1), Some(b'-' | b'+')) {
            i + 2
        } else {
            i + 1
        };
        if digit(b, next) {
            i = next + 1;
            while digit(b, i) {
                i += 1;
            }
        }
    }
    Some(i)
}

fn escape(value: &str, start: usize) -> Option<(char, usize)> {
    let b = value.as_bytes();
    let mut i = start + 1;
    let Some(&first) = b.get(i) else {
        // CSS Syntax 3 §4.3.7：末尾反斜线消费 EOF，置换字符也属于单位名。
        return Some((char::REPLACEMENT_CHARACTER, i));
    };
    if matches!(first, b'\n' | b'\r' | 0x0c) {
        return None;
    }
    if !first.is_ascii_hexdigit() {
        let c = value.get(i..)?.chars().next()?;
        return Some((c, i + c.len_utf8()));
    }
    while i <= start + 6 && b.get(i).is_some_and(u8::is_ascii_hexdigit) {
        i += 1;
    }
    let cp = u32::from_str_radix(&value[start + 1..i], 16).ok()?;
    if b.get(i) == Some(&b'\r') && b.get(i + 1) == Some(&b'\n') {
        i += 2;
    } else if matches!(b.get(i), Some(b' ' | b'\r' | b'\n' | b'\t' | 0x0c)) {
        i += 1;
    }
    let c = char::from_u32(cp)
        .filter(|&c| c != '\0')
        .unwrap_or(char::REPLACEMENT_CHARACTER);
    Some((c, i))
}

// 同时跳过数字开头的哈希名与以连字符开头的标识符，不能从中间拆出一个长度。
fn name(value: &str, start: usize) -> (Cow<'_, str>, usize) {
    let mut i = start;
    let mut literal = start;
    let mut decoded = String::new();
    while let Some(&c) = value.as_bytes().get(i) {
        if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-') || c >= 128 {
            i += 1;
        } else if c == b'\\' {
            let Some((ch, next)) = escape(value, i) else {
                break;
            };
            decoded.push_str(&value[literal..i]);
            decoded.push(ch);
            literal = next;
            i = next;
        } else {
            break;
        }
    }
    let rest = &value[literal..i];
    if literal == start {
        (Cow::Borrowed(rest), i)
    } else {
        decoded.push_str(rest);
        (Cow::Owned(decoded), i)
    }
}

fn quoted(b: &[u8], mut i: usize, end: u8) -> usize {
    while i < b.len() {
        let c = b[i];
        i += 1;
        if c == end {
            break;
        }
        if c == b'\\' {
            i += usize::from(i < b.len());
        } else if end == b')' && matches!(c, b'\'' | b'"') {
            i = quoted(b, i, c);
        }
    }
    i
}

fn skip_token(value: &str, start: usize) -> usize {
    let b = value.as_bytes();
    let first = b[start];
    match first {
        b'\'' | b'"' => return quoted(b, start + 1, first),
        b'/' if b.get(start + 1) == Some(&b'*') => {
            return value[start + 2..]
                .find("*/")
                .map_or(value.len(), |n| start + 4 + n);
        }
        b'#' => return name(value, start + 1).1,
        _ => {}
    }
    let (ident, end) = name(value, start);
    if end == start {
        return start + 1;
    }
    if ident.eq_ignore_ascii_case("url") && b.get(end) == Some(&b'(') {
        quoted(b, end + 1, b')')
    } else {
        end
    }
}

/// 调用方给出换算后的像素数，返回 None 表示保持原记号。
pub(super) fn replace(
    value: &str,
    mut convert: impl FnMut(&str, f64) -> Option<f64>,
) -> Cow<'_, str> {
    use std::fmt::Write;
    let mut out = String::new();
    let mut start = 0;
    let mut i = 0;
    let b = value.as_bytes();
    while i < b.len() {
        let begin = i;
        let Some(end) = number_end(b, i) else {
            i = skip_token(value, i);
            continue;
        };
        let (unit, next) = name(value, end);
        i = next;
        if unit.is_empty() {
            continue;
        }
        let Ok(n) = value[begin..end].parse::<f64>() else {
            continue;
        };
        if !n.is_finite() {
            continue;
        }
        let Some(px) = convert(&unit, n).filter(|p| p.is_finite()) else {
            continue;
        };
        out.push_str(&value[start..begin]);
        write!(out, "{px}px").expect("写字符串");
        start = i;
    }
    if start == 0 {
        return Cow::Borrowed(value);
    }
    out.push_str(&value[start..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(input: &str) -> Cow<'_, str> {
        replace(input, |u, n| {
            u.eq_ignore_ascii_case("cqi").then_some(n * 10.)
        })
    }

    #[test]
    fn replaces_only_whole_dimensions_including_signed_fraction_and_exponent() {
        assert_eq!(
            convert(r"calc(-.5cqi + 2.5E-1CQI) 1e+2cqi 1\63 qi +1cqi"),
            "calc(-5px + 2.5px) 1000px 10px 10px"
        );
        assert_eq!(convert("2cqi\\\n3cqi"), "20px\\\n30px");
        for source in [
            "2.cqi", "1.0cqi2", "1cqi-f", "x-6cqi", "頭2cqi", "2cqi頭", "#2cqi", "--5cqi",
            r"\32 cqi", "1e999cqi",
        ] {
            assert!(matches!(convert(source), Cow::Borrowed(_)), "{source}");
        }
    }

    #[test]
    fn does_not_touch_image_keys_comments_strings_or_escaped_names() {
        let value = r#"url(dir/3cqi.png) u\72l(2cqi\).svg) '1cqi' "2cqi" /* 5cqi */"#;
        assert_eq!(convert(&format!("{value} 2cqi")), format!("{value} 20px"));
        for source in [
            r#""a\"1cqi"#,
            "url(2cqi",
            "/* 3cqi",
            "0 \\",
            "1.0cqi\\",
            "文\\字",
        ] {
            assert!(matches!(convert(source), Cow::Borrowed(_)), "{source}");
        }
    }
}
