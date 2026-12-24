//! 块级布局、浮动与折叠容器。
use super::*;

impl<'a> LayoutContext<'a> {
    /// CSS 2 §9.2.1.1：流内块中断所在的整条行内祖先链，块前后的文本仍须
    /// 和旁边的兄弟一起断行。只展开无实体边缘的水平行内盒，保留原节点供样式和命中使用。
    fn collect_interrupted_inline(
        &self,
        id: NodeId,
        flow: &mut Vec<NodeId>,
        split: &mut Vec<NodeId>,
    ) -> bool {
        if !matches!(self.dom.node(id).kind, NodeKind::Element { .. }) {
            flow.push(id);
            return false;
        }
        let style = self.style(id);
        if style.display != Display::Inline
            || style.writing_mode != WritingMode::HorizontalTb
            || style.float != FloatSide::None
            || style.position != crate::style::Position::Static
            || crate::images::is_replaced(self.dom.tag_name(id))
            || style
                .margin
                .iter()
                .chain(&style.padding)
                .chain(&style.border_width)
                .any(|&v| v != 0.)
            || style.margin_pct.iter().any(Option::is_some)
            || style.padding_pct.iter().any(Option::is_some)
        {
            flow.push(id);
            return self.is_block_box(id) && self.participates_in_flow(id);
        }
        let start = flow.len();
        let mut interrupted = false;
        for &child in &self.dom.node(id).children {
            if !self.is_out_of_flow(child) {
                interrupted |= self.collect_interrupted_inline(child, flow, split);
            }
        }
        if interrupted {
            split.push(id);
        } else {
            flow.truncate(start);
            flow.push(id);
        }
        interrupted
    }

    /// 布局块级元素，返回其 border-box 高度与向上/下暴露的折叠外边距。
    pub(super) fn layout_block(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        // 建立新块格式化上下文的盒子使用自己的浮动排除区，外层浮动不进入、内部浮动不外泄。
        let outer_space = (is_bfc_root || self.establishes_independent_fc(id))
            .then(|| std::mem::take(&mut self.exclusions));
        // 不可在内部断开的盒（行内块、表格、替换元素等）整体参与碎片化，其内部不按栏排版。
        let outer_fragmentainer = (self.fragmentainer.is_some()
            && self.is_monolithic(id, WritingMode::HorizontalTb))
        .then(|| self.fragmentainer.take())
        .flatten();
        let result = if !is_bfc_root {
            self.layout_block_box(id, avail_x, avail_y, containing_width, false)
        } else {
            // 独立格式化上下文（浮动、弹性项目、原子行内盒等）内部的注解空白自成一体，
            // 排完后恢复外层兄弟之间正在传递的值。
            let saved_annot = (
                std::mem::take(&mut self.horizontal_annotation_space),
                std::mem::take(&mut self.horizontal_annotation_end),
            );
            let result = self.layout_block_box(id, avail_x, avail_y, containing_width, true);
            (
                self.horizontal_annotation_space,
                self.horizontal_annotation_end,
            ) = saved_annot;
            result
        };
        if let Some(space) = outer_space {
            self.exclusions = space;
        }
        if outer_fragmentainer.is_some() {
            self.fragmentainer = outer_fragmentainer;
        }
        result
    }

    /// 子树里有没有参与排版的浮动（决定分栏是否需要在排版期按栏坐标排行盒）。
    pub(super) fn contains_float(&self, id: NodeId) -> bool {
        self.dom.node(id).children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && self.style(c).display != Display::None
                && (self.is_float_box(c) || self.contains_float(c))
        })
    }

    /// 块盒的流式排版本体；入口为 `overflow_layout` 中的 `layout_block_box`。
    pub(super) fn layout_block_box_flow(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let mut style = self.style(id).clone();
        style.resolve_box_percentages(containing_width);
        self.record_resolved_insets(id, &style);
        if style.display == Display::None {
            self.box_rects.insert(id, zero_rect());
            return BlockResult::empty();
        }
        if style.display == Display::Contents {
            self.box_rects.insert(id, zero_rect());
            return BlockResult::empty();
        }
        if style.writing_mode == WritingMode::HorizontalTb {
            self.prepare_size_keywords(id);
        }

        // 若本块建立了正交竖排流（水平父级中的 vertical-rl / vertical-lr 容器），建立独立竖排 BFC 排版。
        if style.writing_mode != WritingMode::HorizontalTb {
            let result =
                self.layout_orthogonal_vertical_block(id, avail_x, avail_y, &style, is_bfc_root);
            // 正交子盒在水平方向也须按父级的行内起始边对齐。
            if !is_bfc_root
                && self
                    .dom
                    .node(id)
                    .parent
                    .and_then(|p| self.styles.get(&p))
                    .is_some_and(|parent| parent.direction == Direction::Rtl)
            {
                let r = self.box_rects[&id];
                let dx = avail_x + containing_width - style.margin[1] - r.width - r.x;
                if dx != 0. {
                    self.shift_subtree_x(id, dx);
                }
            }
            return result;
        }
        if style.table.role == crate::style::TableRole::Table {
            // 表格单元格按默认基线算法排版（kInlineBlock 不传进单元格）。
            let inline_block = std::mem::replace(&mut self.inline_block_baseline, false);
            let result = self.layout_table(id, avail_x, avail_y, containing_width, is_bfc_root);
            self.inline_block_baseline = inline_block;
            return result;
        }
        if style.grid.active || matches!(style.display, Display::Flex | Display::InlineFlex) {
            // Blink `BlockLayoutAlgorithm::PropagateBaselineFromBlockChild`：求行内块基线
            // （kInlineBlock）时，块流容器从子盒取的「末基线」是子盒的行内基线——块容器取末基线，
            // 弹性 / 网格容器取首基线（`PhysicalBoxFragment::UseLastBaselineForInlineBaseline`
            // 只对块容器为真）。项目按默认基线算法排版。
            let inline_block = std::mem::replace(&mut self.inline_block_baseline, false);
            let mut result =
                self.layout_flex_container(id, avail_x, avail_y, containing_width, is_bfc_root);
            self.inline_block_baseline = inline_block;
            if inline_block {
                result.last_baseline = result.first_baseline;
            }
            return result;
        }

        let [mt, _, mb, _] = style.margin;
        let [pt, pr, pb, pl] = style.padding;
        let [bt, br, bb, bl] = style.border_width;
        let vp = bt + bb + pt + pb;

        // `<svg>` 等替换元素按固有/指定尺寸排版，不对内部图形子元素做 HTML 流排版。
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            let (content_w, content_h) = self.replaced_content_size(id, &style, containing_width);
            let border_w = content_w + bl + br + pl + pr;
            let border_h = snap_layout_unit(content_h + vp);
            let (_, eff_ml, _) = self.resolve_block_width_and_margins(id, &style, containing_width);
            let box_x = avail_x + eff_ml;
            let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
            let rect = Rect {
                x: snap_layout_unit(box_x),
                y: snap_layout_unit(box_y),
                width: snap_layout_unit(border_w),
                height: border_h,
            };
            self.box_rects.insert(id, rect);

            return BlockResult {
                border_height: border_h,
                margin_top: MarginStrut::from_margin(mt),
                margin_bottom: MarginStrut::from_margin(mb),
                collapsed_through: false,
                first_baseline: None,
                last_baseline: None,
            };
        }

        // 内在宽度使用内容盒度量，边框和内边距只在最终边框盒中加一次。
        if let Some(kw) = style.width_keyword {
            let hp = pl + pr + bl + br;
            let (min_w, max_w) = self.intrinsic_widths(id);
            let content_w = match kw {
                crate::style::IntrinsicSize::MinContent => min_w,
                crate::style::IntrinsicSize::MaxContent => max_w,
                crate::style::IntrinsicSize::FitContent => {
                    let ml = if style.margin_auto[3] {
                        0.0
                    } else {
                        style.margin[3]
                    };
                    let mr = if style.margin_auto[1] {
                        0.0
                    } else {
                        style.margin[1]
                    };
                    let avail = (containing_width - hp - ml - mr).max(0.0);
                    max_w.min(avail.max(min_w))
                }
            };
            style.width = LengthOrAuto::Px(
                content_w
                    + if style.box_sizing == BoxSizing::BorderBox {
                        hp
                    } else {
                        0.
                    },
            );
        }
        // aspect-ratio：width 为 auto 时可由确定高度反推，或被转移的 min/max 约束。
        self.aspect_resolve_block_width(id, &mut style, containing_width);
        let (content_width, eff_ml, eff_mr) =
            self.resolve_block_width_and_margins(id, &style, containing_width);
        let border_width = content_width + bl + br + pl + pr;
        // 滚动条与 scrollbar-gutter 占用边框与内边距之间的空间，从内容盒中扣除。
        let scrollbar = self.scrollbar_strut(id, &style);
        let content_width = (content_width - scrollbar[1] - scrollbar[3]).max(0.);

        // RTL 容器里没有 auto 外边距的块盒过度约束时忽略行内结束侧（左）外边距，盒子贴行内起始
        // 侧（右）摆放（CSS 2.1 §10.3.3；Blink `ResolveInlineMargins`）。这对显式宽度与
        // fit-content（表单控件不拉伸、max-width 收缩）都成立；拉伸的 auto 宽度结果与靠左相同。
        let parent_dir = self
            .dom
            .node(id)
            .parent
            .and_then(|p| self.styles.get(&p))
            .map_or(style.direction, |s| s.direction);
        let box_x = if !is_bfc_root
            && parent_dir == Direction::Rtl
            && !style.margin_auto[1]
            && !style.margin_auto[3]
        {
            avail_x + (containing_width - border_width - eff_mr)
        } else {
            avail_x + eff_ml
        };

        // 表格单元格自身的块布局不看 CSS 块尺寸属性（Blink `ComputeMinimumRowBlockSize`：
        // 「Cell's block layout ignores CSS block size properties」；测量时约束空间的
        // `is_initial_block_size_indefinite` 使 `ComputeBlockSizeForFragment` 直接取内在块尺寸）。
        // 指定高度只经 `cell_block_size` 参与行高，内容按内在高度对齐。
        let is_table_cell = style.is_in_flow_table_cell();
        let explicit_height = match self.height_override.get(&id).copied() {
            Some(ov) => Some(ov),
            None if is_table_cell => None,
            None => self
                .resolve_length_raw(style.height, self.containing_block_definite_height(id))
                .map(|v| Self::to_content_size(v, vp, style.box_sizing))
                // 表单控件 height: auto 时取控件的默认内容高度。
                .or_else(|| self.control_block_size(id, &style)),
        };
        // CSS 2.1 §8.3.1：只有解析为正值的 min-height 才使盒子不能穿透、末子外边距不与本盒折叠；
        // `min-height: 0` 与不确定百分比都等同 auto。
        let has_min_h = self
            .resolve_min_size_content(
                style.min_height,
                self.containing_block_definite_height(id),
                vp,
                style.box_sizing,
                None,
            )
            .is_some_and(|m| m > 0.);
        let no_top_edge = pt == 0.0 && bt == 0.0;
        let no_bottom_edge = pb == 0.0 && bb == 0.0;
        // CSS Multi-column Layout 1 §2：即使只容得下一栏，内外边距也不穿过列盒折叠。
        let multicol = style.columns.active();
        // CSS Overflow：可滚动的值建立独立格式化上下文；clip 单独使用时仍折叠。
        let scroll_container = [style.overflow_x, style.overflow_y].iter().any(|v| {
            use crate::style::Overflow;
            matches!(v, Overflow::Auto | Overflow::Hidden | Overflow::Scroll)
        });
        // 建立独立块格式化上下文（`display: flow-root`、layout / paint 包含等，见
        // `finish_overflow_extras`）的盒与子盒之间不折叠外边距（Blink `IsNewFormattingContext`）。
        // `establishes_independent_fc` 已含 `flow_root`。
        let independent = self.establishes_independent_fc(id);
        let flow_root = style.flow_root;
        let has_top_barrier =
            is_bfc_root || independent || multicol || scroll_container || !no_top_edge;
        // 末子元素下外边距只在本盒 `height: auto`（且无 min-height 撑高）时与本盒下外边距折叠。
        let has_bottom_barrier = is_bfc_root
            || independent
            || multicol
            || scroll_container
            || flow_root
            || !no_bottom_edge
            || explicit_height.is_some()
            || has_min_h;

        let content_x = box_x + bl + pl + scrollbar[3];

        let saved_container_w = self.container_inline_width;
        if style.container_inline_size {
            self.container_inline_width = content_width;
        }

        // 非定位内容的包含块是列盒。此处只切换排版的起点和可用宽度，外框和查询容器仍取全宽。
        let mut column_available = 0.;
        let (content_x, content_width) = if multicol {
            let inner = (snap_layout_unit(border_width)
                - floor_layout_unit(pl)
                - floor_layout_unit(pr)
                - scrollbar[1]
                - scrollbar[3]
                - bl
                - br)
                .max(0.);
            column_available = inner;
            let width = style.columns.inline_size(inner, style.font_size);
            let offset = if style.direction == Direction::Rtl {
                inner - width
            } else {
                0.
            };
            (
                snap_layout_unit(box_x) + bl + floor_layout_unit(pl) + scrollbar[3] + offset,
                width,
            )
        } else {
            (content_x, content_width)
        };

        let is_details = self.dom.tag_name(id) == Some("details");
        let is_fieldset = self.is_fieldset_container(id);
        let mut legend_size = 0.;
        let is_button =
            self.dom.tag_name(id) == Some("button") || crate::style::forms::centers_content(&style);
        let raw_children = self.dom.node(id).children.clone();
        let mut children = self.flatten_display_contents(&raw_children);
        let mut interrupted = Vec::new();
        if !is_details
            && !is_fieldset
            && !is_button
            && style.display != Display::Inline
            && style.writing_mode == WritingMode::HorizontalTb
        {
            let mut expanded = Vec::new();
            for &child in &children {
                if matches!(self.dom.node(child).kind, NodeKind::Element { .. })
                    && self.style(child).display == Display::Inline
                    && !self.is_block_level(child)
                {
                    self.collect_interrupted_inline(child, &mut expanded, &mut interrupted);
                } else {
                    expanded.push(child);
                }
            }
            if !interrupted.is_empty() {
                children = expanded;
            }
        }

        let flow = if is_fieldset {
            let frame = fieldset_layout::FieldsetFrame {
                box_x,
                border_width,
                content_x,
                content_width,
                avail_y,
                is_bfc_root,
            };
            let (flow, legend) = self.layout_fieldset_children(id, &style, &children, &frame);
            legend_size = legend;
            flow
        } else if is_details {
            self.layout_details_children(
                id,
                &raw_children,
                avail_y,
                content_x,
                content_width,
                mt,
                mb,
                bt + pt,
                has_top_barrier,
                has_bottom_barrier,
                is_bfc_root,
            )
        } else {
            let joins = self.floats_joining_inline(&children);
            let has_block_child = children
                .iter()
                .enumerate()
                .any(|(i, &c)| self.is_block_level(c) && !joins[i]);
            // 顺序填充、定高的分栏：交给块流 / 行内排版当前栏的高度（不可拆分浮动断在栏前）。
            let column_height = (style.columns.sequential()
                && style.writing_mode == WritingMode::HorizontalTb
                && (!matches!(style.height, LengthOrAuto::Auto) || self.sized_column_line(id)))
            .then_some(explicit_height)
            .flatten()
            .filter(|h| *h > 0.);
            if has_block_child {
                self.pending_column_height = column_height;
                self.layout_block_children(
                    id,
                    &children,
                    avail_y,
                    content_x,
                    content_width,
                    mt,
                    mb,
                    bt + pt,
                    has_top_barrier,
                    has_bottom_barrier,
                    is_bfc_root,
                )
            } else {
                let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
                let content_y = box_y + bt + pt;
                let marker_w = self.inside_marker_width(id);
                let saved_frag = column_height.map(|height| {
                    let align_lines = self.contains_float(id);
                    if align_lines {
                        self.tracks.aligned.insert(id);
                    }
                    self.fragmentainer.replace(floats::Fragmentainer {
                        top: content_y,
                        height,
                        align_lines,
                    })
                });
                let r = self.layout_inline_children_with_marker(
                    id,
                    &children,
                    content_x,
                    content_y,
                    content_width,
                    marker_w,
                );
                if let Some(saved) = saved_frag {
                    self.fragmentainer = saved;
                }
                FlowResult {
                    box_y,
                    content_height: r.height,
                    margin_top: MarginStrut::from_margin(mt),
                    margin_bottom: MarginStrut::from_margin(mb),
                    end_strut: MarginStrut::default(),
                    content_collapsible: r.line_count == 0,
                    first_baseline: r.first_baseline,
                    last_baseline: r.last_baseline,
                }
            }
        };

        self.container_inline_width = saved_container_w;

        // 文本框的内部编辑区可编辑，Blink 对它 `SetHasLineIfEmpty`：没有内容时仍按一行空行排版，
        // 高度取行高、基线取该空行的基线（`InlineNode` 为空时的 `LineHeight` 与字体基线）。
        // 弹性容器（number 的装饰容器）从这里取首项目基线，而不是按项目边框盒底合成。
        let mut flow = flow;
        if flow.last_baseline.is_none() && flow.content_height == 0.0 && self.has_line_if_empty(id)
        {
            let lh = self.resolve_line_height(&style);
            let metrics = self.resolve_font_metrics(&style);
            let half_leading = floor_layout_unit((lh - metrics.ascent - metrics.descent) / 2.);
            let baseline = flow.box_y + bt + pt + half_leading + metrics.ascent;
            flow.content_height = lh;
            flow.content_collapsible = false;
            flow.first_baseline = Some(baseline);
            flow.last_baseline = Some(baseline);
        }
        self.intrinsic_content_heights
            .insert(id, flow.content_height);

        // aspect-ratio（CSS Sizing 4 §5）：高度为 auto 时由整个盒的宽度换算（多栏时不取列宽）；
        // min-height: auto 的自动最小尺寸让可见溢出的内容继续撑高盒子。
        let ratio_height =
            self.aspect_auto_block_size(id, &style, border_width, flow.content_height);
        let fixed_height = explicit_height.or(ratio_height);
        let mut raw_content_h = fixed_height.unwrap_or_else(|| {
            // quirks：`height: auto` 的 html / body 至少填满可用块尺寸（quirky_sizing.rs）。
            self.quirky_fill_viewport_content_height(
                id,
                flow.content_height,
                vp,
                is_bfc_root,
                flow.box_y,
                avail_y,
                flow.margin_bottom,
            )
        });
        // CSS Multi-column Layout 1 §7.1：`column-fill: balance`，或块向尺寸不受限时，
        // 按列平衡求栏高；自动高度的多栏容器取平衡后的栏高。碎片化阶段按同一栏高切栏。
        if multicol && self.tracks.enabled && style.columns.balances(fixed_height.is_none()) {
            let top = flow.box_y + bt + pt;
            let cap = fixed_height.unwrap_or_else(|| {
                self.resolve_max_size_content(style.max_height, None, vp, style.box_sizing, None)
                    .unwrap_or(f64::INFINITY)
            });
            let height = self.balance_columns(
                id,
                WritingMode::HorizontalTb,
                column_available,
                top,
                top + flow.content_height,
                cap,
            );
            self.tracks.balanced.insert(id, height);
            if fixed_height.is_none() {
                raw_content_h = height;
            }
        }
        // min / max-height 的百分比按包含块的确定块尺寸解析（Blink `ComputeMinMaxBlockSizes`
        // 经 `ResolveMinBlockLength` / `ResolveMaxBlockLength` 取 `PercentageResolutionBlockSize`），
        // 不确定时按 auto / none。单元格自身排版不读块尺寸属性（Blink
        // `ComputeMinimumRowBlockSize`：指定值只参与行高）。
        // FieldsetLayoutAlgorithm：legend 占去的块起始空间不受显式高度压缩，边框盒至少容下它。
        let resolved_content_h = if is_table_cell {
            raw_content_h
        } else {
            self.clamp_content_height(
                raw_content_h,
                &style,
                self.containing_block_definite_height(id),
                vp,
            )
        }
        .max(legend_size);

        // 本盒块轴结束侧：边框隔断；显式或受限高度在流内内容之后留下的内容区余量、
        // 以及结束侧内边距，都并入留给后继兄弟的注解空白。内容溢出内容区时余量为负，
        // 抵扣末行留下的空白但不低于零。
        self.horizontal_annotation_end = if multicol || scroll_container || bb > 0.0 {
            0.0
        } else {
            block_end_annotation_space(
                self.horizontal_annotation_end,
                resolved_content_h - flow.content_height,
                pb,
                bt + pt,
            )
        };

        // HTML Living Standard §15.5.4 / Blink `LayoutButton`：`<button>` 内部流内容在内容区垂直居中。
        let mut first_baseline = flow.first_baseline;
        let mut last_baseline = flow.last_baseline;
        if is_button && resolved_content_h > flow.content_height + 1e-9 {
            let dy = (resolved_content_h - flow.content_height) / 2.0;
            self.shift_nodes_y(&children, dy);
            first_baseline = first_baseline.map(|b| b + dy);
            if let Some(ref mut b) = last_baseline {
                *b += dy;
            }
        }

        // 自动高度把横向滚动条计入边框盒；显式高度时滚动条占用内容盒。
        let scrollbar_block = if explicit_height.is_none() {
            scrollbar[0] + scrollbar[2]
        } else {
            0.
        };
        let border_height = snap_layout_unit(resolved_content_h + vp + scrollbar_block);
        let rect = Rect {
            x: snap_layout_unit(box_x),
            y: snap_layout_unit(flow.box_y),
            width: snap_layout_unit(border_width),
            height: border_height,
        };
        // 流内布局仍按匿名块的完整高度推进，绘制和导出才改用实际片段并集。
        if style.display == Display::Inline
            && children.iter().any(|&c| self.is_block_level(c))
            && children.iter().any(|&c| {
                self.participates_in_flow(c) && !self.is_block_level(c) && !self.is_empty_inline(c)
            })
        {
            self.split_inlines.insert(id);
        }
        self.box_rects.insert(id, rect);
        // 只包着块的行内盒（块包在行内）：Blink 在块前后各有一行放起始 / 结束标签，
        // 两行都是空行（没有行高），`getClientRects()` 为「块起点的零尺寸段、块、块终点的零尺寸段」。
        if style.display == Display::Inline
            && style.writing_mode == crate::style::WritingMode::HorizontalTb
            && !crate::images::is_replaced(self.dom.tag_name(id))
            && !self.split_inlines.contains(&id)
        {
            let flow_children: Vec<NodeId> = children
                .iter()
                .copied()
                .filter(|&c| self.participates_in_flow(c) && !self.is_empty_inline(c))
                .collect();
            if !flow_children.is_empty() && flow_children.iter().all(|&c| self.is_block_level(c)) {
                let empty_line = |y: f64| Rect {
                    x: rect.x,
                    y,
                    width: 0.,
                    height: 0.,
                };
                // 结束标签所在的空行跟在末个块的外边距之后（块的下外边距与空行穿透折叠，
                // 空行位置取「假设有下边框」时的上边框边，CSS 2.1 §8.3.1）。
                let end_y = flow_children
                    .last()
                    .and_then(|last| self.box_rects.get(last))
                    .map_or(rect.y + rect.height, |last| {
                        snap_layout_unit(last.y + last.height + flow.end_strut.value())
                    });
                self.tracks
                    .fragments
                    .insert(id, vec![empty_line(rect.y), rect, empty_line(end_y)]);
                self.tracks.block_slots.insert(id, BTreeSet::from([1]));
            }
        }

        for wrapper in interrupted {
            self.resolve_interrupted_inline(wrapper, content_x, content_width);
        }

        if style.display == Display::ListItem
            && style.list_style_position == ListStylePosition::Outside
        {
            if let Some(baseline) = first_baseline {
                self.marker_edges
                    .insert(id, (0., baseline - flow.box_y - bt - pt));
            }
        }
        let collapsed_through = !is_bfc_root
            && !independent
            && !multicol
            && !scroll_container
            && !is_button
            && !is_details
            && !is_fieldset
            && no_top_edge
            && no_bottom_edge
            && explicit_height.is_none_or(|h| h == 0.0)
            && !has_min_h
            // quirks 下填满视口的空 body 有块尺寸，不再穿透折叠。
            && resolved_content_h == 0.0
            && flow.content_collapsible;

        BlockResult {
            border_height,
            margin_top: flow.margin_top,
            margin_bottom: flow.margin_bottom,
            collapsed_through,
            first_baseline: first_baseline.map(|b| b - flow.box_y),
            last_baseline: last_baseline.map(|b| b - flow.box_y),
        }
    }

    /// HTML Living Standard §15.3.4 & CSS Containment 2 §4.2（`::details-content`）双槽排版：
    /// 槽 1 为首个直接子 `<summary>`（缺失时合成单行 UA 默认 summary 占位）；
    /// 槽 2 为其余子节点组成的 `::details-content` 块盒：
    /// - `open` 时正常参与块流与外边距折叠；
    /// - 未 `open` 时按 `content-visibility: hidden`（尺寸/布局隔离，高 0、不外露外边距、不入显示列表），
    ///   但仍执行强制布局以写入后代 `box_rects` / `text_clusters`，对齐 Chromium `getBoundingClientRect()`。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_details_children(
        &mut self,
        details_id: NodeId,
        raw_children: &[NodeId],
        avail_y: f64,
        content_x: f64,
        content_width: f64,
        self_mt: f64,
        self_mb: f64,
        top_inset: f64,
        has_top_barrier: bool,
        has_bottom_barrier: bool,
        is_bfc_root: bool,
    ) -> FlowResult {
        let is_open = self.dom.attr(details_id, "open").is_some();
        let first_summary = raw_children
            .iter()
            .copied()
            .find(|&c| self.dom.tag_name(c) == Some("summary"));
        let rest_raw: Vec<NodeId> = raw_children
            .iter()
            .copied()
            .filter(|&c| Some(c) != first_summary)
            .collect();
        let rest_children = self.flatten_display_contents(&rest_raw);
        // 双槽内容不参与兄弟之间的注解空白传递，首行只借用祖先外边距。
        self.horizontal_annotation_space = Default::default();

        let temp_origin_y = avail_y + top_inset;
        let mut strut = MarginStrut::default();
        let mut top_strut = MarginStrut::default();
        let mut leading = true;
        let mut cursor: f64 = 0.0;
        let mut first_baseline_rel: Option<f64> = None;
        let mut last_baseline_rel: Option<f64> = None;
        let mut placed_nodes: Vec<NodeId> = Vec::new();

        // 槽 1：summary 槽（首个直接子 `<summary>`，或缺失时的 UA 默认单行 summary）。
        if let Some(sum_id) = first_summary {
            let sum_display = self.style(sum_id).display;
            if sum_display == Display::None {
                self.box_rects.insert(sum_id, zero_rect());
            } else {
                let start_guess = temp_origin_y + cursor;
                let (res, actual_top) = if self.is_block_level(sum_id) {
                    let r = self.layout_block(sum_id, content_x, start_guess, content_width, false);
                    let top = self.box_rects[&sum_id].y;
                    (r, top)
                } else {
                    let r = self.layout_anonymous_block(
                        details_id,
                        &[sum_id],
                        content_x,
                        start_guess,
                        content_width,
                    );
                    (r, start_guess)
                };
                let pending = strut.joined(res.margin_top);
                let rel_y = if res.collapsed_through {
                    let y = if leading && !has_top_barrier {
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    strut = pending.joined(res.margin_bottom);
                    y
                } else {
                    let y = if leading && !has_top_barrier {
                        top_strut = pending;
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    cursor = y + res.border_height;
                    strut = res.margin_bottom;
                    leading = false;
                    first_baseline_rel =
                        first_baseline_rel.or_else(|| res.first_baseline.map(|b| y + b));
                    if let Some(b) = res.last_baseline {
                        last_baseline_rel = Some(y + b);
                    }
                    y
                };
                let dy = temp_origin_y + rel_y - actual_top;
                if dy.abs() > 1e-9 {
                    self.shift_nodes_y(&[sum_id], dy);
                }
                placed_nodes.push(sum_id);
            }
        } else {
            // 无 `<summary>` 时 UA 生成默认 "Details" 单行块（高 = 正常行高）。
            let ua_sum_h = self.resolve_line_height(self.style(details_id));
            cursor = snap_layout_unit(ua_sum_h);
            leading = false;
        }

        // 槽 2：`::details-content` 槽。
        if is_open {
            // 展开态：`display: block; content-visibility: visible`，外边距自由穿透折叠。
            let has_block = rest_children.iter().any(|&c| self.is_block_level(c));
            let entries = if has_block {
                self.flow_entries(&rest_children)
            } else if !rest_children.is_empty() {
                vec![FlowEntry::Anonymous(rest_children.clone())]
            } else {
                Vec::new()
            };
            for entry in entries {
                let start_guess = temp_origin_y + cursor;
                let (res, actual_top, nodes) = match entry {
                    FlowEntry::Block(child) => {
                        let r =
                            self.layout_block(child, content_x, start_guess, content_width, false);
                        let top = self.box_rects[&child].y;
                        (r, top, vec![child])
                    }
                    FlowEntry::Anonymous(nodes) => {
                        let r = self.layout_anonymous_block(
                            details_id,
                            &nodes,
                            content_x,
                            start_guess,
                            content_width,
                        );
                        (r, start_guess, nodes)
                    }
                };
                let pending = strut.joined(res.margin_top);
                let rel_y = if res.collapsed_through {
                    let y = if leading && !has_top_barrier {
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    strut = pending.joined(res.margin_bottom);
                    y
                } else {
                    let y = if leading && !has_top_barrier {
                        top_strut = pending;
                        0.0
                    } else {
                        cursor + pending.value()
                    };
                    cursor = y + res.border_height;
                    strut = res.margin_bottom;
                    leading = false;
                    first_baseline_rel =
                        first_baseline_rel.or_else(|| res.first_baseline.map(|b| y + b));
                    if let Some(b) = res.last_baseline {
                        last_baseline_rel = Some(y + b);
                    }
                    y
                };
                let dy = temp_origin_y + rel_y - actual_top;
                if dy.abs() > 1e-9 {
                    self.shift_nodes_y(&nodes, dy);
                }
                placed_nodes.extend(nodes);
            }
        } else {
            // 折叠态：`::details-content` 为 `content-visibility: hidden`（建立 BFC 与 size containment）。
            // 它吸收前驱 summary 的下外边距、自身高 0、不可穿透，并对后代执行离屏强制布局（不绘入显示列表）。
            let slot_rel_y = if leading && !has_top_barrier {
                top_strut = strut;
                0.0
            } else {
                cursor + strut.value()
            };
            cursor = slot_rel_y;
            strut = MarginStrut::default();
            leading = false;

            if !rest_children.is_empty() {
                let saved_dl_len = self.display_items.len();
                let saved_floats = self.exclusions.len();
                let slot_y = temp_origin_y + slot_rel_y;
                let has_block = rest_children.iter().any(|&c| self.is_block_level(c));
                if has_block {
                    let _ = self.layout_block_children(
                        details_id,
                        &rest_children,
                        slot_y,
                        content_x,
                        content_width,
                        0.0,
                        0.0,
                        0.0,
                        true,
                        true,
                        true,
                    );
                } else {
                    let _ = self.layout_inline_children(
                        details_id,
                        &rest_children,
                        content_x,
                        slot_y,
                        content_width,
                    );
                }
                self.tracks.rollback(saved_dl_len);
                self.display_items.truncate(saved_dl_len);
                self.exclusions.truncate(saved_floats);
                placed_nodes.extend(rest_children);
            }
        }

        let self_top = MarginStrut::from_margin(self_mt);
        let self_bottom = MarginStrut::from_margin(self_mb);
        let (eff_mt, eff_mb, content_height) = if leading {
            if !has_top_barrier {
                (self_top.joined(strut), self_bottom, 0.0)
            } else if !has_bottom_barrier {
                (self_top, self_bottom.joined(strut), 0.0)
            } else {
                (self_top, self_bottom, strut.value().max(0.0))
            }
        } else {
            let mt = if has_top_barrier {
                self_top
            } else {
                self_top.joined(top_strut)
            };
            if has_bottom_barrier {
                (mt, self_bottom, (cursor + strut.value()).max(0.0))
            } else {
                (mt, self_bottom.joined(strut), cursor)
            }
        };

        let box_y = if is_bfc_root {
            avail_y
        } else {
            avail_y + eff_mt.value()
        };
        let shift_y = (box_y + top_inset) - temp_origin_y;
        if shift_y.abs() > 1e-9 {
            self.shift_nodes_y(&placed_nodes, shift_y);
        }

        FlowResult {
            box_y,
            content_height,
            margin_top: eff_mt,
            margin_bottom: eff_mb,
            end_strut: if leading {
                MarginStrut::default()
            } else {
                strut
            },
            content_collapsible: leading,
            first_baseline: first_baseline_rel.map(|b| box_y + top_inset + b),
            last_baseline: last_baseline_rel.map(|b| box_y + top_inset + b),
        }
    }
}
