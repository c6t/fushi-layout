//! CSS Syntax 3 的标识符、字符串与转义（§4.3.7 / §4.3.11 / §4.3.12）。

/// 字符游标。选择器文本很短，按 `char` 向量处理最直接。
pub(crate) struct Cursor {
    chars: Vec<char>,
    pub(crate) pos: usize,
}

impl Cursor {
    pub(crate) fn new(s: &str) -> Self {
        Cursor {
            chars: s.chars().collect(),
            pos: 0,
        }
    }

    pub(crate) fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    pub(crate) fn peek_at(&self, off: usize) -> Option<char> {
        self.chars.get(self.pos + off).copied()
    }

    pub(crate) fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    pub(crate) fn at_end(&self) -> bool {
        self.pos >= self.chars.len()
    }

    /// 跳过空白，返回是否跳过了至少一个。
    pub(crate) fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while self.peek().is_some_and(is_ws) {
            self.pos += 1;
        }
        self.pos > start
    }

    /// 从 `from` 到当前位置的原文。
    pub(crate) fn slice(&self, from: usize, to: usize) -> String {
        self.chars[from..to].iter().collect()
    }

    /// 当前位置是否开始一个合法转义（`\` 后不是换行）。
    fn starts_escape_at(&self, off: usize) -> bool {
        self.peek_at(off) == Some('\\') && self.peek_at(off + 1).is_some_and(|c| c != '\n')
    }

    /// 当前位置是否开始一个标识符（§4.3.10）。
    pub(crate) fn starts_ident(&self) -> bool {
        match self.peek() {
            Some('-') => match self.peek_at(1) {
                Some(c) if is_name_start(c) || c == '-' => true,
                Some('\\') => self.starts_escape_at(1),
                _ => false,
            },
            Some(c) if is_name_start(c) => true,
            Some('\\') => self.starts_escape_at(0),
            _ => false,
        }
    }

    /// 消费一个标识符（调用前须确认 [`Cursor::starts_ident`]）。
    pub(crate) fn consume_ident(&mut self) -> String {
        let mut out = String::new();
        loop {
            match self.peek() {
                Some(c) if is_name(c) => {
                    out.push(c);
                    self.pos += 1;
                }
                Some('\\') if self.starts_escape_at(0) => {
                    self.pos += 1;
                    out.push(self.consume_escape());
                }
                _ => break,
            }
        }
        out
    }

    /// 若当前位置开始标识符则消费并返回。
    pub(crate) fn try_ident(&mut self) -> Option<String> {
        self.starts_ident().then(|| self.consume_ident())
    }

    /// 消费 `\` 之后的转义（§4.3.7）。
    fn consume_escape(&mut self) -> char {
        let Some(c) = self.bump() else {
            return '\u{FFFD}';
        };
        if !c.is_ascii_hexdigit() {
            return c;
        }
        let mut v = c.to_digit(16).unwrap_or(0);
        let mut n = 1;
        while n < 6 {
            match self.peek() {
                Some(h) if h.is_ascii_hexdigit() => {
                    v = v * 16 + h.to_digit(16).unwrap_or(0);
                    self.pos += 1;
                    n += 1;
                }
                _ => break,
            }
        }
        if self.peek().is_some_and(is_ws) {
            self.pos += 1;
        }
        if v == 0 || (0xD800..=0xDFFF).contains(&v) {
            return '\u{FFFD}';
        }
        char::from_u32(v).unwrap_or('\u{FFFD}')
    }

    /// 消费引号字符串（当前位置是 `"` 或 `'`）。未闭合到结尾按规范视为闭合；遇裸换行失败。
    pub(crate) fn consume_string(&mut self) -> Option<String> {
        let quote = self.bump()?;
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Some(out),
                Some(c) if c == quote => return Some(out),
                Some('\n') => return None,
                Some('\\') => match self.peek() {
                    None => {}
                    Some('\n') => {
                        self.pos += 1;
                    }
                    Some(_) => out.push(self.consume_escape()),
                },
                Some(c) => out.push(c),
            }
        }
    }
}

pub(crate) fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '-'
}

/// CSS 值中允许的两种名称写法，保留引号区别以便调用者识别关键字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CssName {
    Quoted(String),
    Identifiers(Vec<String>),
}

/// 非空的逗号分隔名称列表。使用和选择器相同的 CSS Syntax 3 字符串、
/// 标识符及转义规则。转义的逗号、空格或引号都是名称的一部分。
pub fn parse_name_list(text: &str) -> Option<Vec<CssName>> {
    let mut cur = Cursor::new(text);
    let mut names = Vec::new();
    loop {
        cur.skip_ws();
        let name = if matches!(cur.peek(), Some('"' | '\'')) {
            CssName::Quoted(cur.consume_string()?)
        } else {
            let mut parts = vec![cur.try_ident()?];
            while cur.skip_ws() && cur.starts_ident() {
                parts.push(cur.consume_ident());
            }
            CssName::Identifiers(parts)
        };
        names.push(name);
        cur.skip_ws();
        match cur.bump() {
            Some(',') => {}
            None => return Some(names),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;
    #[test]
    fn commas_and_identifier_escapes_follow_css_syntax() {
        assert_eq!(
            parse_name_list(r#"\31 23 abc, 'A\'B,C', \,x"#),
            Some(vec![
                CssName::Identifiers(vec!["123".into(), "abc".into()]),
                CssName::Quoted("A'B,C".into()),
                CssName::Identifiers(vec![",x".into()]),
            ])
        );
        for name in ["", "1a", "a,", "a,,b", "'a' b", "x#", "a / b", "'a\nb'"] {
            assert!(parse_name_list(name).is_none(), "{name}");
        }
    }
}
