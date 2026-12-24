//! CSS Paged Media 3 §4.2、§4.4 的页面选择器。
//! 与普通选择器和 page 属性共用 CSS Syntax 的标识符和转义。

use crate::ident::Cursor;

/// 独立比较三项，重复的伪类各自计数，不向高位进位。
pub type Specificity = (u8, usize, usize);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageSelector {
    pub name: Option<String>,
    pub first: bool,
    pub blank: bool,
    pub left: bool,
    pub right: bool,
    pub specificity: Specificity,
}

impl PageSelector {
    fn parse(cur: &mut Cursor) -> Option<Self> {
        let mut selector = Self::default();
        if cur.peek() != Some(':') {
            selector.name = Some(cur.try_ident()?);
            selector.specificity.0 = 1;
        }
        while cur.peek() == Some(':') {
            cur.bump();
            let pseudo = cur.try_ident()?;
            let (flag, count) = match pseudo.to_ascii_lowercase().as_str() {
                "first" => (&mut selector.first, &mut selector.specificity.1),
                "blank" => (&mut selector.blank, &mut selector.specificity.1),
                "left" => (&mut selector.left, &mut selector.specificity.2),
                "right" => (&mut selector.right, &mut selector.specificity.2),
                _ => return None,
            };
            *flag = true;
            *count += 1;
        }
        Some(selector)
    }
}

/// 省略列表时匹配全部页。列表内不接受空项或成分间的空白，任一非法项使整条规则无效。
pub fn parse_page_selectors(prelude: &str) -> Option<Vec<PageSelector>> {
    let mut cur = Cursor::new(prelude);
    cur.skip_ws();
    if cur.at_end() {
        return Some(vec![PageSelector::default()]);
    }
    let mut selectors = Vec::new();
    loop {
        selectors.push(PageSelector::parse(&mut cur)?);
        cur.skip_ws();
        match cur.bump() {
            None => return Some(selectors),
            Some(',') => cur.skip_ws(),
            _ => return None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_identifier_stops_only_at_unescaped_delimiters() {
        for (input, expected) in [
            (r"\31 \,\:页", "1,:页"),
            ("\\4e00\r\n章", "一章"),
            (r"abc\110000\0", "abc��"),
        ] {
            let selectors = parse_page_selectors(&format!("{input}:first")).unwrap();
            assert_eq!(selectors[0].name.as_deref(), Some(expected));
            assert!(selectors[0].first);
            assert_eq!(crate::parse_identifier(input).as_deref(), Some(expected));
        }
        for invalid in ["-", "-1", "9x", "\\\n", "\\\r", "\\\x0c", "x\\"] {
            assert!(parse_page_selectors(invalid).is_none(), "{invalid:?}");
            assert_eq!(crate::parse_identifier(invalid), None);
        }
    }
}
