//! CSS Ruby 1 §3.5。基文与各注音轨独立执行 UAX #9，隔离外侧文本。
//! 视觉顺序只用于分段整形、分配空隙和摆放。断点与 DOM 偏移始终按逻辑顺序。
use super::{
    ceil_layout_unit, client_rects, record_inline_bound, BTreeMap, Direction, Display, InlineItem,
    InlinePayload, LayoutContext, LineVisualOrder, NodeId, Rect, RubyRun, StyledFontSubrun,
};

pub(super) struct VisualTrack {
    pub(super) order: LineVisualOrder,
    slots: Vec<usize>,
    right_start: bool,
}

impl LayoutContext<'_> {
    fn track_container(&self, mut id: NodeId) -> NodeId {
        while matches!(self.style(id).display, Display::Inline | Display::Contents)
            && !matches!(self.dom.tag_name(id), Some("rb" | "rt" | "rtc" | "ruby"))
        {
            let Some(parent) = self
                .dom
                .node(id)
                .parent
                .filter(|p| self.styles.contains_key(p))
            else {
                break;
            };
            id = parent;
        }
        id
    }

    pub(super) fn ruby_font_runs(
        &self,
        items: &[InlineItem],
        indices: &[usize],
        vertical: bool,
        track: &mut RubyRun,
    ) -> Vec<(StyledFontSubrun, bool)> {
        let root = self.track_container(items[0].owner_elem);
        let style = self.style(root);
        let right_start = style.direction == Direction::Rtl;
        // 单一来源且没有内层方向控制的普通轨，与正文共用已验证的 LTR 判定。
        // 任何内层样式都可能改变嵌入层级，按完整上下文解算。
        if !right_start
            && items
                .iter()
                .all(|i| i.owner_elem == root && crate::text::is_pure_ltr_text(&i.shaped_text))
        {
            return self
                .split_indexed_style_font_runs(items, indices, vertical)
                .into_iter()
                .map(|s| (s, false))
                .collect();
        }
        let order = self.line_visual_runs(items, root, style);
        let mut runs = Vec::new();
        for run in &order.runs {
            let text: Vec<_> = run
                .items
                .iter()
                .copied()
                .filter(|&i| !matches!(items[i].payload, InlinePayload::Atomic { .. }))
                .collect();
            let mut pieces = self.split_indexed_style_font_runs(items, &text, vertical);
            if run.rtl {
                pieces.reverse();
            }
            runs.extend(pieces.into_iter().map(|s| (s, run.rtl)));
        }
        let slots = order
            .visual_items()
            .into_iter()
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        debug_assert_eq!(slots.len(), items.len());
        track.visual = Some(VisualTrack {
            order,
            slots,
            right_start,
        });
        runs
    }
}

impl RubyRun {
    pub(super) fn slot_item(&self, slot: usize) -> usize {
        self.visual.as_ref().map_or(slot, |v| v.slots[slot])
    }

    pub(super) fn justify(
        &mut self,
        items: &[InlineItem],
        size: f64,
        align: crate::style::RubyAlign,
        inset_cap: Option<f64>,
    ) {
        let Some(v) = self.visual.take() else {
            self.justify_in_visual_order(items, size, align, inset_cap, &[]);
            return;
        };
        if v.right_start && align == crate::style::RubyAlign::Start {
            let extra = (size - ceil_layout_unit(self.advances.iter().sum())).max(0.);
            self.inset = extra;
            self.advances[v.slots[0]] += extra;
        } else {
            let mut logical = std::mem::take(&mut self.advances);
            self.advances = v.slots.iter().map(|&i| logical[i]).collect();
            self.justify_in_visual_order(items, size, align, inset_cap, &v.slots);
            for (&i, &advance) in v.slots.iter().zip(&self.advances) {
                logical[i] = advance;
            }
            self.advances = logical;
        }
        self.visual = Some(v);
    }
}

// 与普通行共用视觉槽的连续性判定。不能用一个包围盒跨过另一节点的文字。
impl LayoutContext<'_> {
    pub(super) fn ruby_slot(
        &self,
        owner: NodeId,
        rect: Rect,
        baseline: Option<f64>,
        bounds: &mut BTreeMap<NodeId, Rect>,
        fragments: &mut Option<client_rects::LineFragments>,
    ) {
        let Some(frags) = fragments else {
            self.record_ruby_ancestors(owner, rect, rect, baseline, bounds);
            return;
        };
        let mut slot = BTreeMap::new();
        self.record_ruby_ancestors(owner, rect, rect, baseline, &mut slot);
        let chain = slot.keys().copied().collect::<Vec<_>>();
        frags.enter_slot(&chain, false);
        for (id, part) in slot {
            record_inline_bound(bounds, id, part);
            frags.record_box(id, part);
        }
    }

    pub(super) fn visual_box_parts(
        &mut self,
        bounds: BTreeMap<NodeId, Rect>,
    ) -> Vec<(NodeId, Rect)> {
        let mut output = Vec::with_capacity(bounds.len());
        for (id, rect) in bounds {
            if let Some(parts) = self.ruby_fragments.remove(&id) {
                output.extend(parts.into_iter().map(|part| (id, part)));
            } else {
                output.push((id, rect));
            }
        }
        output
    }
}
