//! §3.1.8、§3.5。校验时忽略元素边界，连续 XML 空白折为一个空格。
//! 只接受无歧义的文本纠正；同段重复用词不能成为静默跳转到另一处的理由。
use super::syntax::Assertion;
use crate::Error;

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

struct Collapsed {
    value: String,
    // 各折叠后字符的原始 UTF-16 起点与折叠后的 UTF-8 字节序号，末尾另有一个终点。
    boundaries: Vec<(usize, usize)>,
}

impl Collapsed {
    fn new(s: &str) -> Self {
        let mut value = String::new();
        let mut boundaries = Vec::new();
        let mut unit = 0;
        for c in s.chars() {
            let c = if space(c) { ' ' } else { c };
            if c != ' ' || !value.ends_with(' ') {
                boundaries.push((unit, value.len()));
                value.push(c);
            }
            unit += c.len_utf16();
        }
        boundaries.push((unit, value.len()));
        Self { value, boundaries }
    }

    fn at(&self, unit: usize, before: &str, after: &str) -> bool {
        let i = self.boundaries.partition_point(|&(n, _)| n < unit);
        let Some(&(_, at)) = self.boundaries.get(i) else {
            return false;
        };
        self.value[..at].ends_with(before) && self.value[at..].starts_with(after)
    }

    fn correct(&self, before: &str, after: &str) -> Option<usize> {
        let query = format!("{before}{after}");
        let start = self.value.find(&query)?;
        // 反向查找同样能识别重叠的两处匹配。
        if start != self.value.rfind(&query)? {
            return None;
        }
        let at = start + before.len();
        let i = self.boundaries.binary_search_by_key(&at, |v| v.1).ok()?;
        Some(self.boundaries[i].0)
    }
}

pub(super) fn resolve(
    text: &str,
    position: Option<usize>,
    assertion: &Assertion,
) -> Result<usize, Error> {
    if assertion.before.is_empty() && assertion.after.is_empty() {
        return position.ok_or(Error::InvalidRange);
    }
    let source = Collapsed::new(text);
    let before = Collapsed::new(&assertion.before).value;
    let after = Collapsed::new(&assertion.after).value;
    position
        .filter(|&n| source.at(n, &before, &after))
        .or_else(|| source.correct(&before, &after))
        .ok_or(Error::InvalidRange)
}
