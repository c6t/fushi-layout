//! CSSOM §4.1 的媒体查询列表。匹配和序列化共用语法，只有交给脚本的数字才舍入。
//! Media Queries 4 §3 要求未知条件保留三值语义，不能将其变成普通的 false。
use super::super::query_cond::{split_range, MAX_DEPTH};
use super::{
    eval_feature, function_parts, media_leaf, paren_inner, parse_feature, parse_query,
    parse_tokens, split_top_level, split_top_level_ws, Feature, Kleene, LengthContext, MediaEnv,
};
use std::borrow::Cow;

#[path = "media_value.rs"]
pub(super) mod value;

pub(super) fn group(t: &str) -> bool {
    t.starts_with('(') || function_parts(t).is_some()
}

// CSS Syntax 3 §4.3.7。转义产生的标点不能被下游误当成括号、冒号或查询分隔符。
fn escape(s: &str) -> (usize, char) {
    let tail = &s[1..];
    let digits = tail
        .bytes()
        .take(6)
        .take_while(u8::is_ascii_hexdigit)
        .count();
    if digits == 0 {
        let Some(c) = tail.chars().next() else {
            return (1, '\u{fffd}');
        };
        return (1 + c.len_utf8(), c);
    }
    let scalar = u32::from_str_radix(&tail[..digits], 16)
        .ok()
        .and_then(char::from_u32)
        .filter(|&c| c != '\0')
        .unwrap_or('\u{fffd}');
    let rest = &tail[digits..];
    let gap = if rest.starts_with("\r\n") {
        2
    } else {
        usize::from(rest.starts_with([' ', '\r', '\n', '\t', '\x0c']))
    };
    (1 + digits + gap, scalar)
}

/// 媒体类型可以含转义的数字、空格和标点。先按标识符记号检查，再解码。
pub(super) fn media_type(token: &str) -> Option<String> {
    if !token.contains('\\') {
        return (token != "-" && super::super::query_cond::is_ident(token))
            .then(|| token.to_ascii_lowercase());
    }
    let mut rest = token;
    let mut out = String::new();
    while let Some(c) = rest.chars().next() {
        if c == '\\' {
            let (n, v) = escape(rest);
            if rest.len() == 1 || (matches!(v, '\r' | '\n' | '\x0c') && rest.len() <= 2) {
                return None;
            }
            out.push(v.to_ascii_lowercase());
            rest = &rest[n..];
        } else {
            if c.is_ascii()
                && !(c.is_ascii_alphabetic()
                    || matches!(c, '-' | '_')
                    || (c.is_ascii_digit() && !out.is_empty() && out != "-"))
            {
                return None;
            }
            out.push(c.to_ascii_lowercase());
            rest = &rest[c.len_utf8()..];
        }
    }
    Some(out)
}

/// CSSOM §2.1，确保转义出来的标点不会在下次解析时成为列表逗号或组合符。
fn identifier(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        let leading_digit = c.is_ascii_digit() && (i == 0 || i == 1 && name.starts_with('-'));
        if leading_digit || c.is_ascii_control() {
            out.push_str(&format!("\\{:x} ", c as u32));
        } else {
            if name == "-"
                || (c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
            {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

/// 编辑点保存标准化文本与原文的边界。未识别的 general-enclosed 按原文回传，
/// 不改内部大小写、注释或转义。普通输入共享借用切片。
pub(super) struct Source<'a> {
    raw: &'a str,
    cooked: Cow<'a, str>,
    edits: Vec<(usize, usize)>,
    separators: Vec<usize>,
}

// CSS Syntax 3 §4.3.7。数字、标点和独立的连字符仍须有转义标记，否则会
// 改变相邻数字、单位或运算符的边界。换行前的反斜线不是有效的转义。
fn normalized_escape(s: &str, i: usize) -> (usize, String) {
    let tail = &s[i..];
    let (size, c) = escape(tail);
    let end = i + size;
    if tail
        .as_bytes()
        .get(1)
        .is_some_and(|c| matches!(c, b'\r' | b'\n' | b'\x0c'))
    {
        return (end, "\\\n".to_owned());
    }
    let after_letter = i > 0 && s.as_bytes()[i - 1].is_ascii_alphabetic();
    let next_letter = s.as_bytes().get(end).is_some_and(u8::is_ascii_alphabetic);
    let text = match c {
        '\0' => "\u{fffd}".to_owned(),
        '_' | 'A'..='Z' | 'a'..='z' => c.to_string(),
        '0'..='9' if after_letter => c.to_string(),
        '-' if after_letter || next_letter => c.to_string(),
        _ if !c.is_ascii() => c.to_string(),
        _ => format!("\\{:06x}", c as u32),
    };
    (end, text)
}

// 引号内的转义和注释不会影响列表。文件末尾缺少引号时只补解析流中的闭合符。
fn string_end(s: &str, quote: char, pending: &mut Vec<char>) -> usize {
    let mut chars = s.char_indices().skip(1);
    while let Some((index, c)) = chars.next() {
        if c == quote {
            return index + c.len_utf8();
        }
        if c == '\\' && chars.next().is_none() {
            pending.push(quote);
            pending.push('\\');
            return s.len();
        }
    }
    pending.push(quote);
    s.len()
}

impl<'a> Source<'a> {
    pub(super) fn new(s: &'a str) -> Self {
        let mut out = Self {
            raw: s,
            cooked: Cow::Borrowed(s),
            edits: Vec::new(),
            separators: Vec::new(),
        };
        let mut pending = Vec::new();
        let mut i = 0;
        while i < s.len() {
            i = out.consume(i, &mut pending);
        }
        if let Cow::Owned(ref mut cooked) = out.cooked {
            cooked.push_str(&s[out.edits.last().unwrap().1..]);
        }
        if !pending.is_empty() {
            out.cooked.to_mut().extend(pending.into_iter().rev());
        }
        out
    }

    fn consume(&mut self, i: usize, pending: &mut Vec<char>) -> usize {
        let t = &self.raw[i..];
        let c = t.chars().next().unwrap();
        let next = i + c.len_utf8();
        match c {
            '"' | '\'' => return i + string_end(t, c, pending),
            '/' if t.starts_with("/*") => {
                let end = t[2..].find("*/").map_or(self.raw.len(), |k| i + k + 4);
                return self.replace(i, end, " ");
            }
            '\0' => return self.replace(i, next, "\u{fffd}"),
            '\\' => {
                let (end, value) = normalized_escape(self.raw, i);
                return self.replace(i, end, &value);
            }
            ',' if pending.is_empty() => {
                let &(new, old) = self.edits.last().unwrap_or(&(0, 0));
                self.separators.push(new + (i - old));
            }
            '(' => pending.push(')'),
            '[' => pending.push(']'),
            '{' => pending.push('}'),
            ')' | ']' | '}' if pending.last() == Some(&c) => {
                pending.pop();
                // 右括号已终止前一个词法记号，后接 and / or 不要求额外空白。
                if c == ')'
                    && self
                        .raw
                        .as_bytes()
                        .get(next)
                        .is_some_and(|&b| b == b'\\' || b.is_ascii_alphabetic())
                {
                    self.replace(next, next, " ");
                }
            }
            _ => {}
        }
        next
    }

    fn replace(&mut self, start: usize, end: usize, value: &str) -> usize {
        if matches!(self.cooked, Cow::Borrowed(_)) {
            self.cooked = Cow::Owned(String::with_capacity(self.raw.len()));
        }
        let start_of_copy = self.edits.last().map_or(0, |p| p.1);
        let out = self.cooked.to_mut();
        out.push_str(&self.raw[start_of_copy..start]);
        out.push_str(value);
        self.edits.push((out.len(), end));
        end
    }

    pub(super) fn queries(&self) -> impl Iterator<Item = &str> {
        let mut start = 0;
        let s = &self.cooked;
        self.separators
            .iter()
            .copied()
            .chain((!s.trim_ascii().is_empty()).then_some(s.len()))
            .map(move |end| {
                let text = &s[start..end];
                start = end + 1;
                text
            })
    }

    fn original(&self, token: &str) -> &str {
        // token 是 queries() 输出的子切片。只按两端边界映射，末尾补的闭合符不回写原文。
        let start = token.as_ptr().addr() - self.cooked.as_ptr().addr();
        let locate = |pos| {
            let n = self.edits.partition_point(|(new, _)| *new <= pos);
            let &(new, old) = self.edits[..n].last().unwrap_or(&(0, 0));
            (old + (pos - new)).min(self.raw.len())
        };
        &self.raw[locate(start)..locate(start + token.len())]
    }

    fn query(&self, text: &str, env: &MediaEnv) -> String {
        let Some(query) = parse_query(text) else {
            return "not all".into();
        };
        let tokens = split_top_level_ws(text.trim_ascii());
        let Some(ty) = query.media_type else {
            return self.condition(&tokens, 0, env);
        };
        let ty = identifier(&ty);
        let only = tokens[0].eq_ignore_ascii_case("only");
        let offset = usize::from(query.negated || only);
        let prefix = if query.negated {
            "not "
        } else if only {
            "only "
        } else {
            ""
        };
        if query.condition.is_none() {
            return format!("{prefix}{ty}");
        }
        let condition = self.condition(&tokens[offset + 2..], 0, env);
        if ty == "all" && prefix.is_empty() {
            condition
        } else {
            format!("{prefix}{ty} and {condition}")
        }
    }

    fn condition(&self, tokens: &[&str], depth: usize, env: &MediaEnv) -> String {
        tokens
            .iter()
            .map(|&t| {
                if group(t) {
                    self.enclosed(t, depth, env)
                        .unwrap_or_else(|| self.original(t).to_owned())
                } else {
                    t.to_ascii_lowercase()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn enclosed(&self, token: &str, depth: usize, env: &MediaEnv) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let inner = paren_inner(token)?.trim();
        let parts = split_top_level_ws(inner);
        if parts
            .first()
            .is_some_and(|s| group(s) || s.eq_ignore_ascii_case("not"))
        {
            parse_tokens(&parts, true, &mut media_leaf, depth + 1)?;
            return Some(format!("({})", self.condition(&parts, depth + 1, env)));
        }
        let f = parse_feature(inner)?;
        if eval_feature(&f, env) == Kleene::Unknown {
            return None;
        }
        Some(format!("({})", feature_text(&f, inner, env.length_ctx())?))
    }
}

fn feature_text(f: &Feature, inner: &str, ctx: LengthContext) -> Option<String> {
    if f.cmps.is_empty() {
        return Some(f.name.clone());
    }
    if !f.range_syntax {
        let (key, raw) = inner.split_once(':')?;
        return Some(format!(
            "{}: {}",
            key.trim().to_ascii_lowercase(),
            value::serialize(f, raw.trim(), ctx)?
        ));
    }
    let tokens = split_range(inner);
    let words = tokens
        .into_iter()
        .enumerate()
        .map(|(i, piece)| {
            if i % 2 == 1 {
                Some(piece.to_owned())
            } else if piece.eq_ignore_ascii_case(&f.name) {
                Some(f.name.clone())
            } else {
                value::serialize(f, piece, ctx)
            }
        })
        .collect::<Option<Vec<_>>>()?;
    Some(words.join(" "))
}

pub(super) fn serialize(text: &str, env: &MediaEnv) -> String {
    let source = Source::new(text);
    source
        .queries()
        .map(|q| source.query(q, env))
        .collect::<Vec<_>>()
        .join(", ")
}
