//! 首行文字转换按原文字素项号连到正文的断点图。两种缓冲区各自求
//! CSS Text 断点，大小写扩展和全角转换不能改动后续行或分页记号。
use super::{
    ruby_fragment, BTreeMap, BTreeSet, BreakProbe, Graph, InlineItem, InlinePayload, LayoutContext,
    LineInfo, NodeId, Paragraph, Point, RubyCut, RubyTracks,
};
use crate::layout::inline_lines::Collected;

/// 基文与两条注音都可能因首行转换而获得或失去软断点。
/// 图按两种样式的并集排序，出边只遍历当前样式允许的终点。
pub(super) struct TrackEnds {
    positions: [[Vec<usize>; 3]; 2],
    pub(super) full: [f64; 3],
}

impl TrackEnds {
    pub(super) fn legal(&self, first: bool, k: usize) -> &[usize] {
        &self.positions[usize::from(first)][k]
    }
}

impl RubyTracks {
    pub(super) fn splittable(&self) -> bool {
        self.cuts.iter().all(|v| !v.is_empty())
    }

    fn with_opening(mut self, first: Self) -> Option<Self> {
        if !self.splittable() && !first.splittable() {
            return None;
        }
        let positions = [&self, &first].map(|data| {
            data.cuts
                .each_ref()
                .map(|cuts| cuts.iter().map(|p| p.0).collect::<Vec<_>>())
        });
        for (regular, initial) in self.cuts.iter_mut().zip(first.cuts) {
            if regular != &initial {
                regular.extend(initial);
                regular.sort_by_key(|p| p.0);
                regular.dedup_by_key(|p| p.0);
            }
        }
        self.opening = Some(Box::new(TrackEnds {
            positions,
            full: first.full,
        }));
        self.independent = false;
        Some(self)
    }
}

impl LayoutContext<'_> {
    pub(super) fn graph_tracks(
        &mut self,
        item: &InlineItem,
        at: usize,
        vertical: bool,
    ) -> Option<RubyTracks> {
        if !matches!(item.payload, InlinePayload::RubyColumn { .. }) {
            return None;
        }
        let Some(normal) = self.lines.continuation.take() else {
            return self.ruby_tracks(item, vertical);
        };
        let head = std::mem::replace(&mut self.lines.overlay, normal);
        let regular = self.ruby_data(item, vertical);
        self.lines.continuation = Some(std::mem::replace(&mut self.lines.overlay, head));
        let source = self.lines.alternate.as_ref().map_or(item, |s| &s.items[at]);
        regular?.with_opening(self.ruby_data(source, vertical)?)
    }
}

pub(super) struct Opening {
    first: BTreeMap<usize, Option<NodeId>>,
    regular: BTreeMap<usize, Option<NodeId>>,
    emergency: BTreeSet<usize>,
}

impl<'a> Paragraph<'a> {
    pub(super) fn opening(self, source: &'a Collected) -> Self {
        Self {
            items: &source.items,
            text: &source.buf,
            positions: None,
            ..self
        }
    }
}

impl LayoutContext<'_> {
    pub(super) fn opening_breaks(
        &self,
        para: Paragraph<'_>,
        start: usize,
        end: usize,
        regular: &BTreeMap<usize, Option<NodeId>>,
    ) -> Option<Opening> {
        let source = self.lines.alternate.as_ref().filter(|_| para.base == 0)?;
        let head = para.opening(source);
        let mut probe = BreakProbe::default();
        self.compute_line_breaks_ext(
            head.container,
            head.items,
            head.text,
            self.style(head.container),
            head.width,
            head.width,
            head.vertical,
            false,
            Some(&mut probe),
        );
        let bounds = source
            .items
            .iter()
            .any(|it| self.allows_emergency(it))
            .then(|| crate::akshara::akshara_boundaries(&source.buf));
        let (first, emergency) = self.paragraph_breaks(head, start, end, &probe, bounds.as_deref());
        Some(Opening {
            first,
            regular: regular.clone(),
            emergency,
        })
    }
}

impl Opening {
    pub(super) fn append(&self, at: usize, points: &mut Vec<Point>) {
        if let Some(&owner) = self.first.get(&at) {
            if self.regular.get(&at) != Some(&owner) {
                points.push((at, owner, None));
            }
        }
    }
}

impl Graph {
    pub(super) fn allows_point(&self, index: usize, first: bool) -> bool {
        let (at, hyphen, cut) = self.points[index];
        if let Some(cut) = cut {
            return self.planner.base_allowed(at, cut, first);
        }
        let Some(variants) = &self.opening else {
            return true;
        };
        let allowed = if first {
            &variants.first
        } else {
            &variants.regular
        };
        allowed.get(&at) == Some(&hyphen)
    }

    pub(super) fn emergency_at(&self, at: usize, first: bool) -> bool {
        self.opening
            .as_ref()
            .filter(|_| first)
            .map_or(&self.emergency, |v| &v.emergency)
            .contains(&at)
    }
}

/// 恢复首行显示用的片段，同时保留普通样式下的原文字节区间。
/// 若首行结束于群组注音内部，只有首片使用首行文字。
pub(super) fn publish_opening(
    items: &mut [InlineItem],
    line: &LineInfo,
    source: &Collected,
    cut: Option<RubyCut>,
) {
    for i in line.range.clone() {
        let first = &source.items[i];
        let mut styled = match cut.filter(|_| i + 1 == line.range.end) {
            Some(to) => ruby_fragment(first, None, Some(to)),
            None => first.clone(),
        };
        styled.buf_start = items[i].buf_start;
        styled.buf_end = items[i].buf_end;
        items[i] = styled;
    }
}
