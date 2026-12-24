//! KLREQ §6.1.2–6.1.3。按实际排版方向选择韩文句读和引号，
//! 仅修改排版用缓冲区。源字素、文本节点、UTF-16 范围与空白折叠不变。
use crate::glyph_metrics::{backend, GlyphMetricsBackend};
use crate::layout::{next_line_char, prev_line_char, InlineItem, LayoutContext};
use crate::style::TextTransform;
use crate::writing_modes::TextOrientation;
use icu_properties::{maps, Script};

fn counterpart(mark: &str, vertical: bool) -> Option<&'static str> {
    Some(match (mark, vertical) {
        ("," | "，", true) => "、",
        ("." | "．", true) => "。",
        ("‘", true) => "「",
        ("’", true) => "」",
        ("“", true) => "『",
        ("”", true) => "』",
        ("、", false) => ",",
        ("。", false) => ".",
        ("「", false) => "‘",
        ("」", false) => "’",
        ("『", false) => "“",
        ("』", false) => "”",
        _ => return None,
    })
}

fn east_asian(c: char) -> bool {
    !c.is_ascii() && matches!(maps::script().get(c), Script::Hangul | Script::Han)
}

// 跨行内标签读取相邻字。小数、分组符、缩写、域名、撇号和连续点不按句读替换。
fn in_word(mark: &str, left: Option<char>, right: Option<char>) -> bool {
    let western = |c: char| c.is_alphanumeric() && !east_asian(c);
    match mark {
        "." | "．" => {
            left.is_some_and(|c| matches!(c, '.' | '．'))
                || right.is_some_and(|c| matches!(c, '.' | '．') || western(c))
                || left.is_some_and(|c| western(c) && c.is_alphabetic())
        }
        "," | "，" => left.is_some_and(char::is_numeric) && right.is_some_and(char::is_numeric),
        "’" => left.is_some_and(western) && right.is_some_and(western),
        _ => false,
    }
}

impl LayoutContext<'_> {
    fn korean_mark(&self, items: &[InlineItem], at: usize, vertical: bool) -> Option<&'static str> {
        let item = &items[at];
        let mark = item.shaped_text.as_str();
        let replacement = counterpart(mark, vertical)?;
        if !item.is_plain_text() || !self.korean_language(item.owner_elem) {
            return None;
        }
        // CSS 生成内容在解析 quotes / content 时已确定字符。不能二次转换作者
        // 指定的引号对、字面串和列表编号。::first-letter 的字仍来自原文。
        if matches!(
            self.dom.tag_name(item.owner_elem),
            Some("::before" | "::after" | "::marker" | "::placeholder")
        ) {
            return None;
        }
        let style = self.style(item.owner_elem);
        if style.sideways
            || (vertical && style.text_orientation == TextOrientation::Sideways)
            || style.text_transform == TextTransform::FullWidth
        {
            return None;
        }
        let left = prev_line_char(items, at);
        let right = next_line_char(items, at + 1);
        (!in_word(mark, left, right)).then_some(replacement)
    }

    pub(in crate::layout) fn korean_punctuation(
        &self,
        items: &mut [InlineItem],
        vertical: bool,
        buffer: Option<&mut String>,
    ) {
        if backend() != GlyphMetricsBackend::Exact {
            return;
        }
        let mut changes = Vec::new();
        for at in 0..items.len() {
            if let Some(mark) = self.korean_mark(items, at, vertical) {
                changes.push((at, mark));
            }
        }
        if changes.is_empty() {
            return;
        }
        // 一次性应用，避免上一处替换改变下一处的词内判定。
        let original = buffer.as_deref().map(String::as_str);
        let mut text = String::with_capacity(original.map_or(0, str::len));
        let mut changes = changes.into_iter().peekable();
        let mut end = 0;
        for (i, item) in items.iter_mut().enumerate() {
            if let Some(buf) = original {
                text.push_str(&buf[end..item.buf_start]);
            }
            let source = item.buf_start..item.buf_end;
            end = source.end;
            item.buf_start = text.len();
            if let Some((_, mark)) = changes.next_if(|(at, _)| *at == i) {
                item.shaped_text = mark.into();
                text.push_str(mark);
            } else if let Some(buf) = original {
                // 保留软连字符、纵中横和非文本盒在断行缓冲区中的原始占位。
                text.push_str(&buf[source]);
            } else {
                // 注音轨可能由多段独立收集的子行合成，重新从轨首累计位置。
                text.push_str(&item.shaped_text);
            }
            item.buf_end = text.len();
        }
        if let Some(buf) = buffer {
            text.push_str(&buf[end..]);
            *buf = text;
        }
    }
}
