//! CSS Text 3 §4.1.3、§5 与 §8.2。悬挂只改变参与测量的宽度，原字素留在行中。
use super::inline_clone::CloneWidths;
use super::{trim_trailing_spaces, InlineItem, LayoutContext, WhiteSpace};
use crate::glyph_metrics::{backend, GlyphMetricsBackend};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hanging {
    Always,
    Conditional,
}

fn is_separator(text: &str) -> bool {
    // Unicode 通用类别 Zs 中除普通空格和不可断空格以外的字符。
    let mut chars = text.chars();
    chars.next().is_some_and(|c| {
        c > '\u{a0}'
            && chars.next().is_none()
            && icu_properties::maps::general_category().get(c)
                == icu_properties::GeneralCategory::SpaceSeparator
    })
}

pub(super) struct SpaceHang {
    /// 悬挂字素之前的边界。部分悬挂时保留该字素。
    pub(super) end: usize,
    /// 对齐时从整行实际前进宽度扣除的量。
    pub(super) advance: f64,
}

impl LayoutContext<'_> {
    // 普通边与克隆边在收集时已经标记了逻辑首尾，不能按物理方向重算一次。
    fn has_barrier(&self, item: &InlineItem, start: bool) -> bool {
        item.edges
            .iter()
            .any(|e| e.start == start && e.blocks_hanging(self.style(e.elem)))
    }

    fn space_hanging(&self, item: &InlineItem, forced: bool) -> Option<Hanging> {
        if !item.is_plain_text() {
            return None;
        }
        let text = item.shaped_text.as_str();
        let ordinary = matches!(text, " " | "\t");
        if !ordinary && !is_separator(text) {
            return None;
        }
        match self.style(item.owner_elem).white_space {
            WhiteSpace::Pre | WhiteSpace::BreakSpaces => None,
            WhiteSpace::PreWrap if forced => Some(Hanging::Conditional),
            WhiteSpace::PreWrap => Some(Hanging::Always),
            _ if item.is_space() || !ordinary => Some(Hanging::Always),
            _ => None,
        }
    }

    /// 按行尾到行首的顺序处理。断行及 min-content 不计条件悬挂字素，
    /// max-content 计入；对齐仅扣掉放不下的部分。遇到仍留在行内的字素就停止。
    fn visit_hanging_spaces(
        &self,
        items: &[InlineItem],
        forced: bool,
        mut take: impl FnMut(usize, Hanging) -> bool,
    ) -> usize {
        let end = items.len();
        let br = items.last().is_some_and(InlineItem::is_forced_break);
        let mut at = end - usize::from(br);
        let mut kept = end;
        while at > 0 {
            let item = &items[at - 1];
            let Some(kind) = self.space_hanging(item, forced || br) else {
                break;
            };
            if self.has_barrier(item, false) || !take(at - 1, kind) {
                break;
            }
            at -= 1;
            kept = at;
            if self.has_barrier(item, true) {
                break;
            }
        }
        kept
    }

    /// 软换行处，克隆出来的行末边与真实结束边同样会阻止空白跨边悬挂。
    /// 吞掉的折叠空格本身不计宽，其携带的盒边仍可能隔开分隔符和行末。
    fn hanging_limit(
        &self,
        items: &[InlineItem],
        start: usize,
        end: usize,
        clones: &CloneWidths,
        minimum: bool,
    ) -> usize {
        let trimmed = trim_trailing_spaces(items, start, end);
        if clones.blocks_hanging(end)
            || items[trimmed..end]
                .iter()
                .flat_map(|it| &it.edges)
                .any(|edge| edge.blocks_hanging(self.style(edge.elem)))
        {
            return trimmed;
        }
        start
            + self.visit_hanging_spaces(&items[start..trimmed], end == items.len(), |_, kind| {
                minimum || kind == Hanging::Always
            })
    }

    pub(super) fn space_fit_end(
        &self,
        items: &[InlineItem],
        start: usize,
        end: usize,
        clones: &CloneWidths,
    ) -> usize {
        if backend() != GlyphMetricsBackend::Exact {
            return trim_trailing_spaces(items, start, end);
        }
        self.hanging_limit(items, start, end, clones, true)
    }

    pub(super) fn intrinsic_space_end(
        &self,
        items: &[InlineItem],
        start: usize,
        end: usize,
        minimum: bool,
        clones: &CloneWidths,
    ) -> (usize, f64, f64) {
        if backend() != GlyphMetricsBackend::Exact {
            return (trim_trailing_spaces(items, start, end), 0., 0.);
        }
        let kept = self.hanging_limit(items, start, end, clones, minimum);
        (
            kept,
            clones.opening(start, false),
            clones.ending(items, kept, end, false),
        )
    }

    /// 按正文片段重新计量，不能从已向上取整的整行宽度直接减去未取整的空格前进。
    /// 连续同类空白只求一次边界，保留制表位、字体切换和行内盒分段的取整方式。
    pub(super) fn space_hang(
        &self,
        items: &[InlineItem],
        last: bool,
        total: f64,
        limit: f64,
        measure: impl Fn(usize) -> f64,
    ) -> SpaceHang {
        let mut result = SpaceHang {
            end: items.len(),
            advance: 0.,
        };
        if backend() != GlyphMetricsBackend::Exact {
            return result;
        }
        let mut runs = Vec::new();
        self.visit_hanging_spaces(items, last, |index, kind| {
            match runs.last_mut() {
                Some((at, prev)) if *prev == kind => *at = index,
                _ => runs.push((index, kind)),
            }
            true
        });
        // 有条件悬挂的空白只探出行宽之外的部分。若仍有空白占据行内宽度，
        // 它前面的分隔符不再处于行尾，不能继续悬挂（§8.2）。
        for (end, kind) in runs {
            let body = measure(end) + hanging_edges(items, end, items.len());
            if kind == Hanging::Conditional && body < limit {
                result.advance = result.advance.max(total - limit);
                break;
            }
            result.end = end;
            result.advance = total - body;
        }
        result
    }
}

/// 参与断行的测量片段没有尾随空格，但不能一并丢弃附着在它们上的盒边宽度。
pub(super) fn hanging_edges(items: &[InlineItem], fit: usize, end: usize) -> f64 {
    if fit >= end {
        return 0.;
    }
    items[fit..end]
        .iter()
        .flat_map(|it| &it.edges)
        .map(|e| e.advance)
        .sum()
}
