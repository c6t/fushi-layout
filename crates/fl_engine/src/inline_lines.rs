//! 行内格式化上下文的逐行规划：`::first-line` 首行样式与首字下沉交给行内内容的状态。
//!
//! 对齐 Blink LayoutNG 的做法：
//! - 首行（`InlineNode` 的 first-line items）用首行样式收集、整形并断行，第二行起用普通样式
//!   从首行断点继续断行（Blink `LineBreaker` 对 `is_first_formatted_line_` 的处理）；
//! - 每一行按其块方向范围在本 BFC 的排除区（floats.rs 的 `ExclusionSpace`，浮动与首字下沉
//!   共用）里取布局机会，放好后若行高使重叠范围变化，按新的可用宽度重断这一行；
//! - 首字下沉（`initial-letter`）的盒在块布局阶段放置并登记排除区，向紧随其后的行内格式化
//!   上下文交出首行下移量（见 initial_letter.rs）。
//!
//! 没有首行样式的段落走 layout.rs / floats.rs 的常规断行。
use super::floats::LineSlot;
use super::{
    decoration_scope, trim_trailing_spaces, CollapsedMark, ComputedStyle, InlineItem,
    InlinePayload, LayoutContext, LineInfo, NodeId,
};
use crate::dom::NodeKind;
use crate::style::Display;
use std::collections::BTreeMap;

/// 收集完毕、尚未断行的一段行内内容。
#[derive(Default)]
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
    /// 只有块自身的 `::first-line`（而不是祖先传下来的首行）才绘制首行盒背景。
    pub(super) own_box: bool,
    /// 首行盒样式（`::first-line` 本身），用于背景与装饰线。
    pub(super) pseudo: ComputedStyle,
}

/// 贯穿排版的行级状态。
#[derive(Default)]
pub(super) struct LineState {
    /// 首行断点出边使用伪元素样式，后续出边恢复正文，不能把首行字号延续到整段。
    pub(super) continuation: Option<BTreeMap<NodeId, ComputedStyle>>,
    /// 当前生效的样式替换（`LayoutContext::style` 先查这里）。
    pub(super) overlay: BTreeMap<NodeId, ComputedStyle>,
    /// 正在放置首行时的首行盒样式，供装饰线链加入首行盒一层。
    pub(super) paint: Option<(NodeId, ComputedStyle)>,
    /// 首字下沉交给紧随其后的行内格式化上下文的状态：首行下移的量。有值时首字下沉占据了
    /// 首行起始处（首行不再另加 text-indent，缩进已含在下沉盒的位置里）。下沉盒的排除区登记在
    /// 块格式化上下文的排除区里，行盒的逐行避让与浮动共用（floats.rs）。
    pub(super) initial_letter: Option<f64>,
}

/// 首行样式的逐行规划结果。
pub(super) struct Plan {
    pub(super) collected: Collected,
    pub(super) lines: Vec<LineInfo>,
    /// 每行相对内容区行首的可用区间。
    pub(super) slots: Vec<LineSlot>,
    pub(super) first_line: FirstLine,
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
    }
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

impl Collected {
    /// 从第 `k` 项起的后缀，缓冲区与折叠标记一并改为相对后缀起点。
    fn suffix(&self, k: usize) -> Collected {
        let base = self.items.get(k).map_or(self.buf.len(), |it| it.buf_start);
        let items = self.items[k..]
            .iter()
            .cloned()
            .map(|mut it| {
                it.buf_start -= base;
                it.buf_end -= base;
                it
            })
            .collect();
        // 落在第 k 项之前的折叠标记（含恰在其前、属于上一行行尾的）留在前缀。
        let collapsed = self
            .collapsed
            .iter()
            .filter(|m| match mark_after(m) {
                Some(a) => a >= k,
                None => k == 0,
            })
            .map(|m| {
                let mut m = *m;
                let after = mark_after(&m).map(|a| a - k);
                set_mark_after(&mut m, after);
                m
            })
            .collect();
        Collected {
            items,
            buf: self.buf[base..].to_owned(),
            collapsed,
            anchors: Vec::new(),
        }
    }

    /// 把 `part` 的前 `end` 项（及属于它们的折叠标记）接到末尾。
    fn append(&mut self, part: &Collected, end: usize) {
        let offset = self.items.len();
        let shift = self.buf.len();
        let end_byte = part
            .items
            .get(end)
            .map_or(part.buf.len(), |it| it.buf_start);
        self.buf.push_str(&part.buf[..end_byte]);
        for it in &part.items[..end] {
            let mut it = it.clone();
            it.buf_start += shift;
            it.buf_end += shift;
            self.items.push(it);
        }
        for mark in &part.collapsed {
            let after = mark_after(mark);
            let belongs = match after {
                None => true,
                Some(a) => a < end,
            };
            if belongs {
                let mut m = *mark;
                set_mark_after(
                    &mut m,
                    match after {
                        Some(a) => Some(a + offset),
                        None => offset.checked_sub(1),
                    },
                );
                self.collapsed.push(m);
            }
        }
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

    /// 非首行断行：容器的 text-indent 不适用。
    fn without_indent(&self, container_id: NodeId) -> BTreeMap<NodeId, ComputedStyle> {
        let mut style = self.style(container_id).clone();
        style.text_indent = crate::style::LengthPercentage::Px(0.);
        let mut overlay = self.lines.overlay.clone();
        overlay.insert(container_id, style);
        overlay
    }

    /// 规划整个剩余区间，只提交当前行。首行按 `overlay` 收集，其余行不计缩进。
    fn break_one(
        &mut self,
        container_id: NodeId,
        part: &mut Collected,
        width: f64,
        overlay: Option<BTreeMap<NodeId, ComputedStyle>>,
    ) -> Option<LineInfo> {
        let previous = self.lines.continuation.take();
        self.lines.continuation = overlay.as_ref().map(|_| self.lines.overlay.clone());
        let overlay = overlay.unwrap_or_else(|| self.without_indent(container_id));
        let lines = self.with_overlay(overlay, |ctx| {
            ctx.wrap_inline_lines(
                container_id,
                &mut part.items,
                &part.buf,
                width,
                false,
                &mut part.collapsed,
                None,
            )
        });
        self.lines.continuation = previous;
        lines.into_iter().next()
    }

    /// 一行的块方向高度（与正式放置时的行高求法相同，不含 ruby 注解空白）。
    fn planned_height(&self, container_id: NodeId, part: &Collected, line: &LineInfo) -> f64 {
        let trim_end = trim_trailing_spaces(&part.items, line.range.start, line.range.end);
        let merged = super::rejoin_cluster_fragments(&part.items[line.range.start..trim_end]);
        let style = self.style(container_id).clone();
        let ext = self.line_extent(merged.as_ref(), container_id, &style, line.hyphen_owner);
        ext.ascent + ext.descent
    }

    /// 行 `[top, top + height)` 在本 BFC 排除区里的可用区间（Blink `LineLayoutOpportunity`），
    /// 偏移相对内容区行首。与浮动、首字下沉重叠时让开。
    fn plan_slot(&self, (left, top, width): (f64, f64, f64), height: f64) -> LineSlot {
        let (l, r) = self
            .exclusions
            .line_band(top, top + height.max(0.), left, left + width);
        LineSlot {
            offset: l - left,
            width: (r - l).max(0.),
            skip: 0.,
        }
    }

    /// `::first-line` 的逐行规划：首行用首行样式重新收集、整形并断行，第二行起用普通样式
    /// 从首行断点继续断行（Blink `LineBreaker` 对 `is_first_formatted_line_` 的处理）。
    /// 每一行按其块方向范围在本 BFC 的排除区里取可用区间（与浮动、首字下沉共用，floats.rs）；
    /// 放好后若行高使重叠范围变化，按新的可用宽度重断这一行。`normal` 为普通样式收集的
    /// 行内项（已量好原子行内盒），`area` 为 `(行首, 首行顶边, 内容区宽度)`。
    /// 首行样式改变了无法对应的结构时返回 `None`，由调用方按普通样式排版全部行。
    pub(super) fn plan_first_line(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        marker_width: Option<f64>,
        normal: (&[InlineItem], &str, &[CollapsedMark]),
        area: (f64, f64, f64),
        line_style: FirstLine,
    ) -> Option<Plan> {
        let (_, top, max_width) = area;
        let below_exclusions = |ctx: &Self, y: f64| {
            ctx.exclusions
                .max_bottom()
                .is_none_or(|bottom| top + y >= bottom)
        };
        let at = |y: f64| (area.0, top + y, max_width);
        let strut = {
            let style = self.style(container_id).clone();
            self.resolve_line_height(&style)
        };
        let overlay = line_style.overlay.clone();
        let collect = |ctx: &mut Self| {
            ctx.with_overlay(overlay.clone(), |ctx| {
                let collected = ctx.collect_line_items(container_id, children, marker_width);
                ctx.measure_atomics(&collected.items, max_width);
                collected
            })
        };

        // 首行。
        let mut first = collect(self);
        let width = self.plan_slot(at(0.), strut).width;
        let mut line0 = self.break_one(container_id, &mut first, width, Some(overlay.clone()))?;
        let height = self.with_overlay(overlay.clone(), |ctx| {
            ctx.planned_height(container_id, &first, &line0)
        });
        let width2 = self.plan_slot(at(0.), height).width;
        if (width2 - width).abs() > 1e-9 {
            first = collect(self);
            line0 = self.break_one(container_id, &mut first, width2, Some(overlay.clone()))?;
        }
        if first.items.is_empty() {
            return None;
        }
        let height = self.with_overlay(overlay.clone(), |ctx| {
            ctx.planned_height(container_id, &first, &line0)
        });
        let mut out = Collected::default();
        let end = line0.range.end.max(1).min(first.items.len());
        out.append(&first, end);
        let mut lines = vec![LineInfo {
            range: 0..end,
            ..line0
        }];
        let mut slots = vec![self.plan_slot(at(0.), height)];
        let mut y = height;
        let mut rest = Collected {
            items: normal.0.to_vec(),
            buf: normal.1.to_owned(),
            collapsed: normal.2.to_vec(),
            anchors: Vec::new(),
        };
        if end >= first.items.len() {
            rest = Collected::default();
        } else if let Some(offsets) = super::page_reflow::line_start_offset(&first.items, end).ruby
        {
            let key = item_key(&first.items[end - 1]);
            let k = rest.items.iter().position(|it| item_key(it) == key)?;
            let (_, right) = super::optimal::resume_ruby(&rest.items[k], offsets)?;
            rest.items[k] = right;
            rest = rest.suffix(k);
        } else {
            let key = item_key(&first.items[end]);
            let k = rest.items.iter().position(|it| item_key(it) == key)?;
            rest = rest.suffix(k);
        }

        // 其余各行：与排除区重叠时逐行断，越过全部排除区后按普通样式一次断完
        // （`text-wrap-style` 的重排同样适用）。
        while !rest.items.is_empty() {
            if below_exclusions(self, y) {
                let mut tail = rest;
                let overlay = self.without_indent(container_id);
                let all = self.with_overlay(overlay, |ctx| {
                    ctx.wrap_inline_lines(
                        container_id,
                        &mut tail.items,
                        &tail.buf,
                        max_width,
                        false,
                        &mut tail.collapsed,
                        None,
                    )
                });
                let base = out.items.len();
                out.append(&tail, tail.items.len());
                for line in all {
                    slots.push(LineSlot {
                        offset: 0.,
                        width: max_width,
                        skip: 0.,
                    });
                    lines.push(LineInfo {
                        range: line.range.start + base..line.range.end + base,
                        ..line
                    });
                }
                break;
            }
            let width = self.plan_slot(at(y), strut).width;
            let mut part = rest;
            let Some(mut line) = self.break_one(container_id, &mut part, width, None) else {
                break;
            };
            let height = self.planned_height(container_id, &part, &line);
            let width2 = self.plan_slot(at(y), height).width;
            if (width2 - width).abs() > 1e-9 {
                if let Some(again) = self.break_one(container_id, &mut part, width2, None) {
                    line = again;
                }
            }
            let height = self.planned_height(container_id, &part, &line);
            let end = line.range.end.max(1).min(part.items.len());
            let base = out.items.len();
            out.append(&part, end);
            lines.push(LineInfo {
                range: base..base + end,
                ..line
            });
            slots.push(self.plan_slot(at(y), height));
            y += height;
            rest = part.suffix(end);
        }
        Some(Plan {
            collected: out,
            lines,
            slots,
            first_line: line_style,
        })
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
