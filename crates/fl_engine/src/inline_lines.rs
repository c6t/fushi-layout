//! 行内格式化上下文的逐行规划：`::first-line` 首行样式与首字下沉交给行内内容的状态。
//!
//! 首行与正文按同一份原文字素和占位符收集，统一送入段落图。出边选择
//! 对应的样式和断点，浮动与首字下沉的排除区由 floats.rs 逐轮重排。
use super::{
    decoration_scope, AtomicBox, CollapsedMark, ComputedStyle, InlineItem, InlinePayload,
    LayoutContext, LineInfo, NodeId, Rect,
};
use crate::dom::NodeKind;
use crate::style::Display;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// 收集完毕、尚未断行的一段行内内容。
#[derive(Clone, Default)]
pub(super) struct Collected {
    pub(super) items: Vec<InlineItem>,
    pub(super) buf: String,
    pub(super) collapsed: Vec<CollapsedMark>,
    /// 段内浮动及其后第一个行内项的下标（floats.rs 随行放置）。
    pub(super) anchors: Vec<(NodeId, usize)>,
}

/// 首行替换：排版首行时按节点替换的样式，以及首行盒自身（背景与装饰线）。
#[derive(Clone)]
pub(super) struct FirstLine {
    pub(super) overlay: BTreeMap<NodeId, ComputedStyle>,
    /// 字形文本和断点机会可随 text-transform 改变，原文项号保持不变。
    pub(super) alternate: Option<Rc<Collected>>,
    /// 只有块自身的 `::first-line`（而不是祖先传下来的首行）才绘制首行盒背景。
    pub(super) own_box: bool,
    /// 首行盒样式（`::first-line` 本身），用于背景与装饰线。
    pub(super) pseudo: ComputedStyle,
}

/// 贯穿排版的行级状态。
#[derive(Default)]
pub(super) struct LineState {
    /// 字号改变后由零变为非零的空行内盒，两份收集共用一个原文位置。
    pub(super) reserved: BTreeSet<NodeId>,
    /// 空行内盒的 em 边距和字体高度随首行变化，独立于正文的预排结果。
    pub(super) opening_boxes: BTreeMap<NodeId, (AtomicBox, Rect)>,
    /// 首行断点出边使用伪元素样式，后续出边恢复正文，不能把首行字号延续到整段。
    pub(super) continuation: Option<BTreeMap<NodeId, ComputedStyle>>,
    /// 当前生效的样式替换（`LayoutContext::style` 先查这里）。
    pub(super) overlay: BTreeMap<NodeId, ComputedStyle>,
    /// 字形文本和断点机会可随 text-transform 改变，原文项号保持不变。
    pub(super) alternate: Option<Rc<Collected>>,
    /// 正在放置首行时的首行盒样式，供装饰线链加入首行盒一层。
    pub(super) paint: Option<(NodeId, ComputedStyle)>,
    /// 首字下沉交给紧随其后的行内格式化上下文的状态：首行下移的量。有值时首字下沉占据了
    /// 首行起始处（首行不再另加 text-indent，缩进已含在下沉盒的位置里）。下沉盒的排除区登记在
    /// 块格式化上下文的排除区里，行盒的逐行避让与浮动共用（floats.rs）。
    pub(super) initial_letter: Option<f64>,
}

pub(super) fn has_edges(s: &ComputedStyle) -> bool {
    [1, 3]
        .iter()
        .any(|&side| s.margin[side] != 0. || s.padding[side] != 0. || s.border_width[side] != 0.)
}

/// 行内项在不同样式收集结果之间的对应键。
fn item_key(item: &InlineItem) -> (u8, NodeId, usize) {
    match &item.payload {
        InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } => (0, *text_node_id, *cluster_idx),
        InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            ..
        } => base_items.first().map_or((1, *ruby_elem, 0), item_key),
        InlinePayload::TextCombine { elem_id, .. } => (2, *elem_id, 0),
        InlinePayload::ForcedBreak { elem_id, .. } => (3, *elem_id, 0),
        InlinePayload::Atomic { elem_id } => (4, *elem_id, 0),
        InlinePayload::ListMarker { .. } => (5, 0, 0),
        InlinePayload::WordBreakOpportunity { elem_id } => (6, *elem_id, 0),
    }
}

/// 大小写转换可以让单个原文字素输出多个字符。只有同一来源的项和
/// 注音轨才能按项号切换，不能把 UTF-8 字节位置当成另一份文字的下标。
fn same_sources(normal: &[InlineItem], first: &[InlineItem]) -> bool {
    normal.len() == first.len()
        && normal
            .iter()
            .zip(first)
            .all(|(a, b)| match (&a.payload, &b.payload) {
                (
                    InlinePayload::RubyColumn {
                        base_items: x,
                        rt_items: y,
                        rtc_items: z,
                        ..
                    },
                    InlinePayload::RubyColumn {
                        base_items: u,
                        rt_items: v,
                        rtc_items: w,
                        ..
                    },
                ) => same_sources(x, u) && same_sources(y, v) && same_sources(z, w),
                (
                    InlinePayload::TextCombine {
                        children: a,
                        root: x,
                        ..
                    },
                    InlinePayload::TextCombine {
                        children: b,
                        root: y,
                        ..
                    },
                ) => x == y && same_sources(a, b),
                (InlinePayload::RubyColumn { .. }, _) | (_, InlinePayload::RubyColumn { .. }) => {
                    false
                }
                _ => item_key(a) == item_key(b),
            })
}

fn mark_after(mark: &CollapsedMark) -> Option<usize> {
    match mark {
        CollapsedMark::Space { after_item, .. }
        | CollapsedMark::EmptyInline { after_item, .. }
        | CollapsedMark::OutOfFlow { after_item, .. } => *after_item,
    }
}

fn set_mark_after(mark: &mut CollapsedMark, value: Option<usize>) {
    match mark {
        CollapsedMark::Space { after_item, .. }
        | CollapsedMark::EmptyInline { after_item, .. }
        | CollapsedMark::OutOfFlow { after_item, .. } => *after_item = value,
    }
}

impl LayoutContext<'_> {
    /// 收集行内项并折叠块首尾空白：行内格式化上下文的第一步（行内标记、相邻脱流盒与
    /// 段内浮动的锚点一并收集，锚点不越过块尾折叠后的最后一项）。
    pub(super) fn collect_line_items(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        marker_width: Option<f64>,
    ) -> Collected {
        let mut items: Vec<InlineItem> = Vec::new();
        let mut buf = String::new();
        let mut prev_was_space = true; // CSS Text 3：块首空白折叠。
        if let Some(width) = marker_width {
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: container_id,
                shaped_text: "\u{FFFC}".to_owned(),
                buf_start: 0,
                buf_end: buf.len(),
                payload: InlinePayload::ListMarker { width },
            });
        }
        let saved_log = self.collapse_log.replace(Vec::new());
        let children_with_oof = self.with_adjacent_oof(children);
        let saved_anchors = self.inline_float_anchors.replace(Vec::new());
        self.collect_inline_children(
            container_id,
            &children_with_oof,
            false,
            &mut items,
            &mut buf,
            &mut prev_was_space,
        );
        let mut anchors =
            std::mem::replace(&mut self.inline_float_anchors, saved_anchors).unwrap_or_default();
        let mut collapsed =
            std::mem::replace(&mut self.collapse_log, saved_log).unwrap_or_default();
        // 块尾空白折叠。
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                buf.truncate(popped.buf_start);
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = popped.payload
                {
                    collapsed.push(CollapsedMark::Space {
                        text_node: text_node_id,
                        cluster_idx,
                        owner: popped.owner_elem,
                        after_item: items.len().checked_sub(1),
                    });
                }
            }
        }
        // 块尾空白折叠后，锚点不能越过最后一个行内项。
        for anchor in &mut anchors {
            anchor.1 = anchor.1.min(items.len());
        }
        Collected {
            items,
            buf,
            collapsed,
            anchors,
        }
    }

    /// 首个流内子节点（跳过浮动、绝对定位、display:none 与只含空白的文本）。
    fn first_in_flow(&self, parent: NodeId) -> Option<NodeId> {
        self.dom.node(parent).children.iter().copied().find(|&c| {
            self.participates_in_flow(c)
                && !(matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                    && self.style(c).float != crate::style::FloatSide::None)
        })
    }

    /// CSS Pseudo 4 §2.2 首个格式化行：本行内格式化上下文的首行是否为某个带 `::first-line`
    /// 的祖先块（或自身）的首个格式化行。沿首个流内子盒链向上查找，返回首行替换。
    pub(super) fn first_line_for(
        &self,
        container_id: NodeId,
        children: &[NodeId],
    ) -> Option<FirstLine> {
        let normal = self.styles.get(&container_id)?;
        // 匿名块只有从容器的首个流内子节点开始时才包含容器的首行。
        let lead = children.iter().copied().find(|&c| {
            self.participates_in_flow(c)
                && !(matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                    && self.style(c).float != crate::style::FloatSide::None)
        });
        if lead.is_some() && lead != self.first_in_flow(container_id) {
            return None;
        }
        let mut node = container_id;
        let owner_line = loop {
            let style = self.styles.get(&node)?;
            if let Some(line) = style.first_line_style() {
                break line;
            }
            // 只有流内块级盒把首行交给父块；行内块、浮动与定位盒自成首行。
            if !matches!(style.display, Display::Block | Display::ListItem)
                || style.float != crate::style::FloatSide::None
                || style.position.out_of_flow()
            {
                return None;
            }
            let parent = self.dom.node(node).parent?;
            let parent_style = self.styles.get(&parent)?;
            if self.first_in_flow(parent) != Some(node)
                || !crate::style::first_letter::can_have_first_line_or_letter(
                    parent_style,
                    self.dom.tag_name(parent),
                )
            {
                return None;
            }
            node = parent;
        };
        let own_box = node == container_id;
        let mut overlay = BTreeMap::new();
        let container_line = if own_box {
            normal.with_first_line(owner_line)
        } else {
            let mut variant = normal.first_line_inherited()?.clone();
            variant.marker_ordinal = normal.marker_ordinal;
            variant
        };
        overlay.insert(container_id, container_line);
        // 首行上的行内后代（含生成内容与首字母盒）换成以首行为继承来源的样式。
        let mut stack: Vec<NodeId> = children.to_vec();
        while let Some(n) = stack.pop() {
            if !matches!(self.dom.node(n).kind, NodeKind::Element { .. }) {
                continue;
            }
            let Some(style) = self.styles.get(&n) else {
                continue;
            };
            if let Some(variant) = style.first_line_inherited() {
                overlay.insert(n, variant.clone());
            }
            if matches!(
                style.display,
                Display::Inline | Display::Contents | Display::Ruby | Display::RubyText
            ) {
                stack.extend(self.dom.node(n).children.iter().copied());
            }
        }
        Some(FirstLine {
            overlay,
            alternate: None,
            own_box,
            pseudo: owner_line.clone(),
        })
    }

    /// 以 `overlay` 为样式替换执行 `f`，结束后恢复原有替换（嵌套行内格式化上下文各自保存）。
    pub(super) fn with_overlay<R>(
        &mut self,
        overlay: BTreeMap<NodeId, ComputedStyle>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let saved = std::mem::replace(&mut self.lines.overlay, overlay);
        let result = f(self);
        self.lines.overlay = saved;
        result
    }

    /// 已确定断点后的样式替换。只影响本行度量或绘制，不改变后续断行状态。
    pub(super) fn with_line_style<R>(
        &mut self,
        first: Option<&FirstLine>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        match first {
            Some(line) => self.with_overlay(line.overlay.clone(), f),
            None => f(self),
        }
    }

    /// 首行和正文使用相同的原文项号。不同的字形文本只影响首行出边。
    /// 断行、浮动重排和回溯共享整段路径，避免第二次断行丢失上行状态。
    pub(super) fn with_first_line<R>(
        &mut self,
        first: Option<&FirstLine>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let Some(first) = first else { return f(self) };
        let saved = self.lines.continuation.replace(self.lines.overlay.clone());
        let previous = std::mem::replace(&mut self.lines.alternate, first.alternate.clone());
        let result = self.with_overlay(first.overlay.clone(), f);
        self.lines.alternate = previous;
        self.lines.continuation = saved;
        result
    }

    pub(super) fn collect_vertical_items(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
    ) -> Collected {
        let mut items: Vec<InlineItem> = Vec::new();
        let mut logical_buf = String::new();
        let mut prev_was_space = true;

        let saved_anchors = self.inline_float_anchors.replace(Vec::new());
        self.collect_inline_children(
            container_id,
            children,
            true,
            &mut items,
            &mut logical_buf,
            &mut prev_was_space,
        );
        let mut float_anchors =
            std::mem::replace(&mut self.inline_float_anchors, saved_anchors).unwrap_or_default();

        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                logical_buf.truncate(popped.buf_start);
            }
        }
        for anchor in &mut float_anchors {
            anchor.1 = anchor.1.min(items.len());
        }
        Collected {
            items,
            buf: logical_buf,
            collapsed: Vec::new(),
            anchors: float_anchors,
        }
    }

    /// 两份文字共享 DOM 拓扑。CSS Pseudo §2.1.3 允许后代从首行继承字号，
    /// 因而 calc(1em - 16px) 等边距可能只在其中一份产生实体边缘。
    pub(super) fn collect_paragraph(
        &mut self,
        container: NodeId,
        children: &[NodeId],
        marker: Option<f64>,
        vertical: bool,
        first: Option<&mut FirstLine>,
    ) -> Collected {
        let collect = |ctx: &mut Self| {
            if vertical {
                ctx.collect_vertical_items(container, children)
            } else {
                ctx.collect_line_items(container, children, marker)
            }
        };
        let Some(first) = first else {
            return collect(self);
        };
        let saved = std::mem::take(&mut self.lines.reserved);
        if !vertical {
            for (&id, style) in &first.overlay {
                if style.display == Display::Inline && has_edges(style) != has_edges(self.style(id))
                {
                    self.lines.reserved.insert(id);
                }
            }
        }
        let normal = collect(self);
        let opening = self.with_overlay(first.overlay.clone(), collect);
        self.lines.reserved = saved;
        debug_assert_eq!(normal.anchors, opening.anchors);
        debug_assert!(same_sources(&normal.items, &opening.items));
        if normal.items != opening.items {
            first.alternate = Some(Rc::new(opening));
        }
        normal
    }

    /// 作者选择 stable、禁止折行或使用旧度量后端时，仍须在实际首行
    /// 结束处切回正文字形、字号和缩进。区间从下一行继续，原文字节位置不重置。
    pub(super) fn wrap_unscored_first(
        &mut self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        width: f64,
        vertical: bool,
        collapsed: &mut [CollapsedMark],
    ) -> Vec<LineInfo> {
        let normal = self.lines.continuation.take().expect("首行保存了正文样式");
        let source = self.lines.alternate.take();
        let (mut head, buf) = source.as_ref().map_or_else(
            || (items.clone(), text),
            |s| (s.items.clone(), s.buf.as_str()),
        );
        let first = self
            .break_ruby_lines(container, &mut head, buf, width, width, vertical, &mut [])
            .into_iter()
            .next();
        let Some(line) = first else {
            return Vec::new();
        };
        let end = line.range.end;
        if let Some(offsets) = super::page_reflow::line_start_offset(&head, end).ruby {
            if let Some((left, right)) = super::optimal::resume_ruby(&items[end - 1], offsets) {
                items.splice(end - 1..end, [left, right]);
                for mark in collapsed.iter_mut() {
                    if let Some(i) = mark_after(mark).filter(|&i| i + 1 >= end) {
                        set_mark_after(mark, Some(i + 1));
                    }
                }
            }
        }
        let mut tail = items.split_off(end);
        for (slot, mut styled) in items.iter_mut().zip(head) {
            styled.buf_start = slot.buf_start;
            styled.buf_end = slot.buf_end;
            *slot = styled;
        }
        let mut out = vec![line];
        if tail.is_empty() {
            return out;
        }
        let mut tail_marks = Vec::new();
        let mut indices = Vec::new();
        for (idx, &mark) in collapsed.iter().enumerate() {
            if let Some(at) = mark_after(&mark).and_then(|v| v.checked_sub(end)) {
                let mut relative = mark;
                set_mark_after(&mut relative, Some(at));
                tail_marks.push(relative);
                indices.push(idx);
            }
        }
        self.lines.overlay = normal;
        let slots = self.line_slots.take();
        self.line_slots = slots.as_ref().map(|v| v.iter().skip(1).copied().collect());
        let rest = self.with_overlay(self.without_indent(container), |ctx| {
            ctx.wrap_inline_lines(
                container,
                &mut tail,
                text,
                width,
                vertical,
                &mut tail_marks,
                slots.as_ref().map(|_| width),
            )
        });
        self.line_slots = slots;
        for (index, mark) in indices.into_iter().zip(tail_marks) {
            set_mark_after(&mut collapsed[index], mark_after(&mark).map(|v| v + end));
        }
        out.extend(rest.into_iter().map(|line| LineInfo {
            range: line.range.start + end..line.range.end + end,
            ..line
        }));
        items.extend(tail);
        out
    }

    /// 非首行断行：容器的 text-indent 不适用。
    fn without_indent(&self, container_id: NodeId) -> BTreeMap<NodeId, ComputedStyle> {
        let mut style = self.style(container_id).clone();
        style.text_indent = crate::style::LengthPercentage::Px(0.);
        let mut overlay = self.lines.overlay.clone();
        overlay.insert(container_id, style);
        overlay
    }

    /// 首行盒背景（Blink `LineBoxFragmentPainter::PaintBackgroundBorderShadow`）：横向取行盒，
    /// 纵向取首行字体的 ascent + descent，顶边在基线上方首行字体的 ascent 处。
    pub(super) fn paint_first_line_box(
        &mut self,
        line: &FirstLine,
        owner: NodeId,
        x: f64,
        width: f64,
        baseline: f64,
    ) {
        let color = line.pseudo.background_color;
        if !line.own_box || color[3] == 0 || width <= 0. {
            return;
        }
        let metrics = self.resolve_font_metrics(&line.pseudo);
        self.display_items.push((
            owner,
            crate::display_list::DisplayItem::FillRect {
                rect: crate::fragments::Rect {
                    x,
                    y: baseline - metrics.ascent,
                    width,
                    height: metrics.ascent + metrics.descent,
                },
                color,
            },
        ));
    }

    /// 作用于 `owner` 文字的装饰层，由外到内：`(装饰来源样式, 装饰盒)`（传播规则见
    /// decoration_scope）。放置首行时，首行盒是容器里包住整行的行内盒（Blink
    /// `LineBoxFragmentPainter` 的首行盒装饰）：插在容器自身及其祖先发起的各层之后、
    /// 行内后代发起的各层之前。
    pub(super) fn decoration_layers(
        &self,
        owner: NodeId,
        container_id: NodeId,
    ) -> Vec<(&ComputedStyle, NodeId)> {
        let boxes = decoration_scope::decorating_boxes(self.dom, self.styles, owner, container_id);
        let mut layers: Vec<(&ComputedStyle, NodeId)> = boxes
            .iter()
            .map(|b| (self.style(b.source), b.frame))
            .collect();
        if let Some((block, line)) = &self.lines.paint {
            if *block == container_id && decoration_scope::decorates(line) {
                let at = boxes.iter().take_while(|b| b.frame == container_id).count();
                layers.insert(at, (line, container_id));
            }
        }
        layers
    }
}
