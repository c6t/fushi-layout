//! 正交书写模式与竖排块级布局。
use super::*;

impl<'a> LayoutContext<'a> {
    /// 收集子树中所有文本节点的字素簇矩形快照（供正交子盒试排版后无副作用恢复）。
    pub(super) fn collect_subtree_text_rects(
        &self,
        root: NodeId,
        out: &mut Vec<(NodeId, Vec<Vec<Rect>>)>,
    ) {
        let children = &self.dom.node(root).children;
        for &c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.collect_subtree_text_rects(c, out),
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get(&c) {
                        out.push((c, tc.rects.clone()));
                    }
                }
                _ => {}
            }
        }
    }

    /// 按 CSS Writing Modes 3 §7.3.1 与 CSS Sizing 3 §5 解析竖排父盒中正交横排子盒的内容宽度。
    ///
    /// 子盒的行内轴（物理宽度）对应竖排包含块的块轴。包含块宽度确定时直接用它；不确定时按
    /// §7.3.1 以初始包含块（视口）宽度作为可用空间：百分比宽度相对它解析（Chromium 实测
    /// `width: 50%` 在 360px 视口下得 180px），`auto` 时扣除自身水平 margin / border / padding
    /// 后按 `fit-content` 收缩包裹。
    pub(super) fn resolve_orthogonal_horizontal_content_width(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
    ) -> f64 {
        let avail_space = self
            .containing_block_definite_width(id)
            .unwrap_or(self.viewport_width);
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let resolved = style.has_inline_keywords().then(|| {
            let mut copy = style.clone();
            self.resolve_inline_keywords(id, &mut copy, Some(avail_space));
            copy
        });
        let style = resolved.as_ref().unwrap_or(style);
        let preferred = match self.resolve_length_raw(style.width, Some(avail_space)) {
            Some(w) => Self::to_content_size(w, hp, style.box_sizing),
            // aspect-ratio：正交盒的行内轴（宽度）auto 按 fit-content；块尺寸（高度）确定时取比例
            // 换算值（同竖排正交盒 `layout_orthogonal_vertical_block`）。
            None => {
                match self.aspect_auto_inline_size(id, style, InlineSpace::fit_content(avail_space))
                {
                    Some(w) => w,
                    None => {
                        let avail_content_w =
                            (avail_space - hp - style.margin[1] - style.margin[3]).max(0.0);
                        let (min_c, max_c) = self.intrinsic_widths(id);
                        max_c.min(min_c.max(avail_content_w))
                    }
                }
            }
        };
        // 实排通过 width_override 传入内容宽度，逻辑 min/max 必须在这里先约束。
        self.clamp_content_width(preferred, style, avail_space, hp)
    }

    /// 复用实际排版路径测量正交子盒的边框盒。试排时只写临时几何表，
    /// 不复制已经排好的兄弟子树，父级指定的尺寸仍由原来的 override 表提供。
    pub(super) fn measure_orthogonal_block(&mut self, id: NodeId) -> Rect {
        let style = self.style(id).clone();
        let saved_boxes = std::mem::take(&mut self.box_rects);
        let saved_atomics = std::mem::take(&mut self.atomic_boxes);
        let saved_carets = std::mem::take(&mut self.cluster_caret_end);
        let saved_caret_starts = std::mem::take(&mut self.vertical_caret_start);
        let saved_log = self.collapse_log.take();
        let saved_markers = std::mem::take(&mut self.marker_edges);
        let saved_splits = std::mem::take(&mut self.split_inlines);
        let saved_text_items = self.text_items.clone();
        let saved_split_lines = self.split_lines.clone();
        let saved_display_len = self.display_items.len();
        let mut saved_text_rects = Vec::new();
        self.collect_subtree_text_rects(id, &mut saved_text_rects);

        if style.writing_mode == WritingMode::HorizontalTb {
            self.layout_orthogonal_horizontal_block(id, 0.0, 0.0, &style);
        } else {
            self.layout_orthogonal_vertical_block(id, 0.0, 0.0, &style, true);
        }
        let rect = self.box_rects[&id];
        self.collapse_log = saved_log;
        self.marker_edges = saved_markers;
        self.split_inlines = saved_splits;
        self.text_items = saved_text_items;
        self.split_lines = saved_split_lines;
        self.box_rects = saved_boxes;
        self.atomic_boxes = saved_atomics;
        self.cluster_caret_end = saved_carets;
        self.vertical_caret_start = saved_caret_starts;
        self.tracks.rollback(saved_display_len);
        self.display_items.truncate(saved_display_len);
        for (tid, rects) in saved_text_rects {
            if let Some(tc) = self.text_clusters.get_mut(&tid) {
                tc.rects = rects;
            }
        }
        rect
    }

    /// 竖排容器内的 `writing-mode: horizontal-tb` 正交块盒（建立独立横排 BFC）。
    pub(super) fn layout_orthogonal_horizontal_block(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        style: &ComputedStyle,
    ) -> VerticalBlockResult {
        let [mt, mr, _, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        // 父级（网格 / 弹性的拉伸）已给出行内尺寸时照用：Blink 以拉伸尺寸作固定行内尺寸
        // 建约束空间，不再按 fit-content 收缩。
        let content_w = match self.width_override.get(&id) {
            Some(&w) => w,
            None => self.resolve_orthogonal_horizontal_content_width(id, style),
        };
        let prev_override = self.width_override.insert(id, content_w);
        let _ = self.layout_block(id, origin_x, avail_y + mt, content_w + hp + ml + mr, true);
        match prev_override {
            Some(v) => {
                self.width_override.insert(id, v);
            }
            None => {
                self.width_override.remove(&id);
            }
        }
        let border_w = self.box_rects.get(&id).map_or(0.0, |r| r.width);
        VerticalBlockResult {
            border_width: border_w,
            margin_right: mr,
            margin_left: ml,
        }
    }

    /// 竖排（`vertical-rl`）元素内容区的 `(min-content, max-content)` 行内尺寸（物理高度），
    /// 对应 CSS Sizing 3 §5 与 CSS Writing Modes 3 §7.3.1。
    ///
    /// 含自身行内轴两端（上下）的滚动条与稳定槽：Blink `ComputeMinMaxSizes` 的结果加上
    /// `BorderScrollbarPadding`，调用方只再加边框与内边距；排版时
    /// `layout_vertical_block_flow` 从给定尺寸里扣回。表格不计槽（见 table_layout.rs）。
    pub(super) fn vertical_intrinsic_heights(&mut self, id: NodeId) -> (f64, f64) {
        let style = self.style(id).clone();
        if style.display == Display::None {
            return (0.0, 0.0);
        }
        if style.table.role == crate::style::TableRole::Table && style.writing_mode.is_vertical() {
            return self.table_vertical_intrinsic(id);
        }
        let (min_c, max_c) = self.vertical_intrinsic_content_heights(id, &style);
        let scrollbar = if style.writing_mode.is_vertical() {
            let strut = self.scrollbar_strut(id, &style);
            strut[0] + strut[2]
        } else {
            0.0
        };
        (min_c + scrollbar, max_c + scrollbar)
    }

    /// [`Self::vertical_intrinsic_heights`] 的内容部分（不含滚动条与槽）。
    pub(super) fn vertical_intrinsic_content_heights(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
    ) -> (f64, f64) {
        // 竖排替换元素：行内尺寸（物理高度）取替换尺寸，同横排 `intrinsic_widths_flow`。
        if style.writing_mode.is_vertical() && crate::images::is_replaced(self.dom.tag_name(id)) {
            let h = self
                .replaced_content_size(id, style, self.viewport_height)
                .1;
            return (h, h);
        }
        if style.grid.active {
            return self.vertical_intrinsic_grid(id, style);
        }
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        if matches!(style.display, Display::Flex | Display::InlineFlex) && !style.grid.active {
            return self.vertical_flex_intrinsic_heights(id, style, &children);
        }
        let has_block_child = children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && matches!(self.style(c).display, Display::Block | Display::Flex)
        });
        if !has_block_child {
            return self.vertical_inline_intrinsic(id, &children);
        }
        let mut min_h: f64 = 0.0;
        let mut max_h: f64 = 0.0;
        for entry in self.flow_entries(&children) {
            let (mn, mx) = match entry {
                FlowEntry::Block(c) => self.vertical_outer_intrinsic_contribution(c),
                FlowEntry::Anonymous(nodes) => self.vertical_inline_intrinsic(id, &nodes),
            };
            min_h = min_h.max(mn);
            max_h = max_h.max(mx);
        }
        (min_h, max_h)
    }

    /// 竖排子盒对父盒行内方向（物理高度）内在尺寸的外边距盒贡献。
    ///
    /// 子盒与竖排父盒正交（`writing-mode: horizontal-tb`）时，按 CSS Writing Modes 3 §7.3 的要求
    /// 先完成子盒的尺寸阶段：按其宽度排版求出块尺寸（物理高度），以它（加上下外边距）作为对
    /// 父盒行内方向 min-content / max-content 的贡献（CSS Sizing 3 §5.1 的内在尺寸贡献），
    /// 而不是把它的文字按竖排行内方向累加。
    pub(super) fn vertical_outer_intrinsic_contribution(&mut self, c: NodeId) -> (f64, f64) {
        let cs = self.style(c).clone();
        if cs.display == Display::None {
            return (0.0, 0.0);
        }
        let vp = cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
        let outer = cs.margin[0] + cs.margin[2] + vp;
        if cs.writing_mode.is_vertical() && cs.has_inline_keywords() {
            let (min, max) = self.keyword_contribution(c, &cs, vp);
            return (min + outer, max + outer);
        }
        let (mn, mx) = match self.resolve_length_raw(cs.height, None) {
            Some(h) => {
                let h = Self::to_content_size(h, vp, cs.box_sizing);
                (h, h)
            }
            None if cs.writing_mode == WritingMode::HorizontalTb => {
                let h = (self.measure_orthogonal_block(c).height - vp).max(0.0);
                (h, h)
            }
            // aspect-ratio：比例盒的贡献按逻辑行内轴求（同横排 `aspect_contribution_widths`）。
            None => self
                .aspect_contribution_inline(c)
                .unwrap_or_else(|| self.vertical_intrinsic_heights(c)),
        };
        (
            self.clamp_content_height(mn, &cs, None, vp) + outer,
            self.clamp_content_height(mx, &cs, None, vp) + outer,
        )
    }

    /// 竖排行内内容的 `(min-content, max-content)` 行内尺寸（物理高度）：
    /// 分别在 0 高与无限高下断列取最长列。
    pub(super) fn vertical_inline_intrinsic(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
    ) -> (f64, f64) {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut buf = String::new();
        let mut prev_ws = true;
        self.collect_inline_children(
            container_id,
            children,
            true,
            &mut items,
            &mut buf,
            &mut prev_ws,
        );
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                buf.truncate(popped.buf_start);
            }
        }
        if items.is_empty() {
            return (0.0, 0.0);
        }
        // 竖排原子行内盒（含 `<ruby>` 基文内原子盒）的行内贡献为外边距盒物理高度。
        let mut contributions: Vec<(NodeId, (f64, f64))> = Vec::new();
        for item in &items {
            match &item.payload {
                InlinePayload::Atomic { elem_id } => {
                    contributions.push((
                        *elem_id,
                        self.vertical_outer_intrinsic_contribution(*elem_id),
                    ));
                }
                InlinePayload::RubyColumn { base_items, .. } => {
                    for b in base_items {
                        if let InlinePayload::Atomic { elem_id } = b.payload {
                            contributions.push((
                                elem_id,
                                self.vertical_outer_intrinsic_contribution(elem_id),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut tallest = |use_min: bool| -> f64 {
            for &(id, (mn, mx)) in &contributions {
                self.atomic_boxes.insert(
                    id,
                    AtomicBox {
                        margin_width: 0.,
                        margin_height: if use_min { mn } else { mx },
                        baseline: 0.,
                    },
                );
            }
            let limit = if use_min { 0.0 } else { f64::INFINITY };
            let lines = self.compute_line_breaks(
                container_id,
                &items,
                &buf,
                &container_style,
                limit,
                true,
                use_min,
            );
            let mut h: f64 = 0.0;
            for line in &lines {
                let end = trim_trailing_spaces(&items, line.range.start, line.range.end);
                let indent = line_indent(&container_style, limit, line.range.start == 0);
                let para = if use_min {
                    ParagraphContext {
                        before: &[],
                        after: &[],
                        tab_origin: 0.0,
                    }
                } else {
                    ParagraphContext::around(&items, line.range.start, end)
                };
                let mut lh = self.measure_line_inline_size_at(
                    &items[line.range.start..end],
                    true,
                    para,
                    line.trim_start,
                );
                lh += indent;
                if let Some(o) = line.hyphen_owner {
                    lh += self.hyphen_advance(o);
                }
                h = h.max(ceil_layout_unit(lh));
            }
            h
        };
        let min_c = tallest(true);
        let max_c = tallest(false);
        (min_c, max_c.max(min_c))
    }

    /// 水平父容器内的竖排（`vertical-rl` / `vertical-lr`）正交块盒（建立独立竖排 BFC）。
    ///
    /// 按 CSS Writing Modes Level 3 §7.3.1 与 CSS Sizing Level 3 §5：当正交块盒的物理高度
    /// （行内尺寸）为 `auto` 时，先求内容区 `(min-content, max-content)`，再以包含块确定高度
    /// （未定时回退到视口高度）减去自身行内方向 margin / border / padding 得到可用空间，
    /// 取 `min(max-content, max(min-content, 可用空间))` 作为确定的内容区高度排版子元素。
    pub(super) fn layout_orthogonal_vertical_block(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        style: &ComputedStyle,
        is_bfc_root: bool,
    ) -> BlockResult {
        let mt = style.margin[0];
        let mb = style.margin[2];
        let ml = style.margin[3];
        let pt = style.padding[0];
        let pb = style.padding[2];
        let bt = style.border_width[0];
        let bb = style.border_width[2];
        let box_x = avail_x + ml;
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let definite_cb_h = self.containing_block_definite_height(id);
        // 正交盒可用空间受父盒的 min/max 约束。父盒高度不确定时，max-height 只约束
        // fit-content 的可用空间，不能用作百分比高度的基准。确定时
        // containing_block_definite_height 已给出父盒内容盒高度（border-box 已扣边框与内边距）。
        let mut avail_space = definite_cb_h.unwrap_or(self.viewport_height);
        if let Some(parent) = self.dom.node(id).parent {
            if !self.height_override.contains_key(&parent) {
                let parent_style = self.style(parent);
                let vp = parent_style.padding[0]
                    + parent_style.padding[2]
                    + parent_style.border_width[0]
                    + parent_style.border_width[2];
                avail_space = self.clamp_content_height(
                    avail_space,
                    parent_style,
                    self.containing_block_definite_height(parent),
                    vp,
                );
            }
        }
        // 替换元素按自身逻辑轴求替换尺寸，行内轴的可用尺寸即上面的可用空间。
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            let fixed = self.height_override.get(&id).copied();
            let _ = self.layout_vertical_block(
                id,
                box_x,
                box_y,
                avail_space,
                true,
                false,
                fixed,
                style.writing_mode,
            );
            let rect = self.box_rects[&id];
            return BlockResult {
                border_height: rect.height,
                margin_top: MarginStrut::from_margin(mt),
                margin_bottom: MarginStrut::from_margin(mb),
                collapsed_through: false,
                first_baseline: None,
                last_baseline: None,
            };
        }
        let resolved = style.has_inline_keywords().then(|| {
            let mut copy = style.clone();
            self.resolve_inline_keywords(id, &mut copy, Some(avail_space));
            copy
        });
        let style = resolved.as_ref().unwrap_or(style);
        let resolved_content_h = match self.resolve_length_raw(style.height, definite_cb_h) {
            Some(h) => Self::to_content_size(h, bt + bb + pt + pb, style.box_sizing),
            // aspect-ratio：正交盒的行内轴（高度）auto 按 fit-content；块尺寸（宽度）确定时
            // 取比例换算值（Blink `ComputeInlineSizeForFragmentInternal`）。
            None => {
                match self.aspect_auto_inline_size(id, style, InlineSpace::fit_content(avail_space))
                {
                    Some(h) => h,
                    None => {
                        let avail_content_h = (avail_space - mt - mb - bt - bb - pt - pb).max(0.0);
                        let (min_c, max_c) = self.vertical_intrinsic_heights(id);
                        max_c.min(min_c.max(avail_content_h))
                    }
                }
            }
        };
        let resolved_content_h = self
            .height_override
            .get(&id)
            .copied()
            .unwrap_or(resolved_content_h);
        let _ = self.layout_vertical_block(
            id,
            box_x,
            box_y,
            resolved_content_h,
            true,
            false,
            Some(resolved_content_h),
            style.writing_mode,
        );
        let rect = self.box_rects[&id];
        BlockResult {
            border_height: rect.height,
            margin_top: MarginStrut::from_margin(mt),
            margin_bottom: MarginStrut::from_margin(mb),
            collapsed_through: false,
            first_baseline: None,
            last_baseline: None,
        }
    }

    /// 竖排替换元素的边框盒（Blink `ComputeReplacedSize` 在子盒书写模式下求解）。
    /// `containing_height` 是行内轴的可用尺寸与百分比基准；`fixed_inline` 是父级给定的内容区
    /// 行内尺寸（弹性主尺寸、网格拉伸等），与 `width_override` 给定的块尺寸一样按固定尺寸处理。
    pub(super) fn layout_vertical_replaced(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        containing_height: f64,
        is_bfc_root: bool,
        fixed_inline: Option<f64>,
    ) -> VerticalBlockResult {
        let mut style = self.style(id).clone();
        style.resolve_box_percentages(containing_height);
        self.record_resolved_insets(id, &style);
        let saved = fixed_inline.map(|h| self.height_override.insert(id, h));
        let (content_w, content_h) = self.replaced_content_size(id, &style, containing_height);
        match saved {
            Some(Some(prev)) => {
                self.height_override.insert(id, prev);
            }
            Some(None) => {
                self.height_override.remove(&id);
            }
            None => {}
        }
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let vp =
            style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2];
        let box_y = if is_bfc_root {
            avail_y
        } else {
            avail_y + style.margin[0]
        };
        let border_width = snap_layout_unit(content_w + hp);
        self.box_rects.insert(
            id,
            Rect {
                x: snap_layout_unit(origin_x),
                y: snap_layout_unit(box_y),
                width: border_width,
                height: snap_layout_unit(content_h + vp),
            },
        );
        self.vertical_baselines.remove(&id);
        VerticalBlockResult {
            border_width,
            margin_right: style.margin[1],
            margin_left: style.margin[3],
        }
    }

    /// 竖排（`vertical-rl` / `vertical-lr`）块格式化上下文布局：
    /// `vertical-rl` 从右向左推进，`vertical-lr` 从左向右推进并折叠水平外边距，行内方向自上而下排布列。
    /// 本函数为排版本体；入口为 `overflow_layout` 中的 `layout_vertical_block`（line-clamp）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_vertical_block_flow(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        containing_height: f64,
        is_bfc_root: bool,
        is_root_html: bool,
        content_height_override: Option<f64>,
        parent_wm: WritingMode,
    ) -> VerticalBlockResult {
        let mut style = self.style(id).clone();
        style.resolve_box_percentages(containing_height);
        self.record_resolved_insets(id, &style);
        if style.display == Display::None {
            self.box_rects.insert(
                id,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                },
            );
            return VerticalBlockResult {
                border_width: 0.0,
                margin_right: 0.0,
                margin_left: 0.0,
            };
        }

        // 若竖排父盒内的子块为正交横排流（horizontal-tb），建立独立横排 BFC 排版。
        if !is_root_html && style.writing_mode == WritingMode::HorizontalTb {
            return self.layout_orthogonal_horizontal_block(id, origin_x, avail_y, &style);
        }
        // 竖排替换元素：按自身书写模式的逻辑轴求替换尺寸（行内轴为物理高度），不做块流排版。
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            return self.layout_vertical_replaced(
                id,
                origin_x,
                avail_y,
                containing_height,
                is_bfc_root,
                content_height_override,
            );
        }

        let effective_wm = if is_root_html {
            parent_wm
        } else {
            style.writing_mode
        };
        // 独立格式化上下文内的注解空白从零开始，排完后恢复外层兄弟之间正在传递的值。
        let saved_v_annot = is_bfc_root.then(|| {
            (
                std::mem::take(&mut self.vertical_annotation_space),
                std::mem::take(&mut self.vertical_annotation_end),
            )
        });
        let mt = style.margin[0];
        let mr = style.margin[1];
        let mb = style.margin[2];
        let ml = style.margin[3];
        let pt = style.padding[0];
        let pr = style.padding[1];
        let pb = style.padding[2];
        let pl = style.padding[3];
        let bt = style.border_width[0];
        let br = style.border_width[1];
        let bb = style.border_width[2];
        let bl = style.border_width[3];

        // 竖排行内轴对应物理高度。先按盒模型解析首选尺寸，再应用逻辑 min/max，
        // 使断行、后代百分比、最终边框盒三者使用相同的内容高度。
        let vp = bt + bb + pt + pb;
        let height_base = if content_height_override.is_some() {
            self.containing_block_definite_height(id)
        } else {
            Some(containing_height)
        };
        self.resolve_inline_keywords(id, &mut style, height_base.or(Some(containing_height)));
        let preferred_h = content_height_override
            .or_else(|| {
                self.resolve_length_raw(style.height, height_base)
                    .map(|h| Self::to_content_size(h, vp, style.box_sizing))
            })
            // aspect-ratio：行内轴（高度）auto 隐式拉伸，块轴（宽度）确定时由比例换算。
            .or_else(|| {
                self.aspect_vertical_auto_height(id, &style, height_base, containing_height)
            })
            .unwrap_or(containing_height - mt - mb - vp);
        let intrinsic_h = self.size_intrinsic.get(&id).copied();
        // Blink `BorderScrollbarPadding`：滚动条与 `scrollbar-gutter` 位于边框与内边距之间（物理
        // 上、右、下、左）。竖排的行内轴是物理竖直方向，稳定槽落在上下两侧
        // （`ComputeScrollbarsInternal` 的横向滚动条一侧），指定 / 拉伸 / 适应内容得到的尺寸
        // 都含槽，经 min / max 约束后再扣掉，余下的才是排内容的行内尺寸；左右只有真实滚动条。
        let scrollbar = self.scrollbar_strut(id, &style);
        let scrollbar_inline = scrollbar[0] + scrollbar[2];
        let scrollbar_block = scrollbar[1] + scrollbar[3];
        // 定位和弹性布局交付的是已经施加过 min/max 的内容高度。再次按整个包含块
        // 求约束会丢掉定位偏移等缩小可用空间的因素，同横排的 width_override。
        let content_h = self.height_override.get(&id).copied().unwrap_or_else(|| {
            self.clamp_content_height_with(preferred_h, &style, height_base, vp, intrinsic_h)
        });
        let avail_content_h = (content_h - scrollbar_inline).max(0.0);
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let content_y = box_y + bt + pt + scrollbar[0];

        // CSS Multi-column Layout 1 §2：流内内容以列盒为包含块。竖排的列盒行内尺寸是物理高度，
        // 各栏沿行内方向排开（向下；`direction: rtl` 时首栏贴内容区底边）。外边距不穿过列盒折叠。
        let multicol = style.columns.active();
        let (flow_y, flow_h) = if multicol {
            let column = style.columns.inline_size(avail_content_h, style.font_size);
            let offset = if style.direction == Direction::Rtl {
                avail_content_h - column
            } else {
                0.
            };
            (content_y + offset, column)
        } else {
            (content_y, avail_content_h)
        };

        let has_right_barrier = is_bfc_root || multicol || pr > 0.0 || br > 0.0;
        let has_left_barrier = is_bfc_root || multicol || pl > 0.0 || bl > 0.0;

        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        // 浮动不算块级子盒：只有浮动与行内内容时仍按行内列排版，浮动由断列逐列放置。
        let has_block_child = children.iter().any(|&c| {
            matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && !self.is_float_box(c)
                && matches!(
                    self.style(c).display,
                    Display::Block | Display::ListItem | Display::Flex
                )
        });
        // 建立独立格式化上下文的竖排盒子使用自己的浮动排除区（vertical_floats.rs）。
        let owns_vertical_space = is_bfc_root || self.establishes_independent_fc(id);
        let saved_vertical_space = self.enter_vertical_bfc(owns_vertical_space);

        let hp = bl + br + pl + pr;
        let width_base = if is_root_html {
            Some(self.viewport_width)
        } else {
            self.containing_block_definite_width(id)
        };
        // 竖排单元格的块尺寸（物理宽度）同横排：单元格自身的块布局不看 CSS 块尺寸属性
        // （Blink `ComputeMinimumRowBlockSize`），指定宽度只经 `cell_block_size` 参与行高。
        let is_table_cell = style.is_in_flow_table_cell();
        let (min_w, max_w) = if is_table_cell {
            (0.0, f64::INFINITY)
        } else {
            (
                self.resolve_min_size_content(
                    style.min_width,
                    width_base,
                    hp,
                    style.box_sizing,
                    None,
                )
                .unwrap_or(0.0),
                self.resolve_max_size_content(
                    style.max_width,
                    width_base,
                    hp,
                    style.box_sizing,
                    None,
                )
                .unwrap_or(f64::INFINITY),
            )
        };
        // 块尺寸的上下限按含滚动条的尺寸约束，内容宽度再扣掉左右的滚动条。
        let constrain =
            |w: f64| ((w + scrollbar_block).min(max_w).max(min_w) - scrollbar_block).max(0.0);
        let explicit_w = self
            .width_override
            .get(&id)
            .copied()
            .or_else(|| {
                if is_table_cell {
                    return None;
                }
                self.resolve_length_raw(style.width, width_base)
                    .map(|w| Self::to_content_size(w, hp, style.box_sizing))
            })
            .map(constrain);
        // 供后代解析百分比：使用已扣除边框和内边距的确定尺寸，不把 auto 块轴当作确定值。
        let saved_width = explicit_w.and_then(|w| self.width_override.insert(id, w));
        let saved_height = self.height_override.insert(id, flow_h);
        let content_x = origin_x + bl + pl + scrollbar[3];

        // 本盒自身的竖排基线由行内排版或竖排弹性布局写入；块级子盒分支在查询时递归求取。
        self.vertical_baselines.remove(&id);
        let is_vertical_flex =
            matches!(style.display, Display::Flex | Display::InlineFlex) && !style.grid.active;
        let (mut resolved_content_w, mut natural_content_w, eff_mr, eff_ml) = if style.grid.active {
            // 竖排网格容器：行内轴为物理竖直方向（见 grid.rs）。
            let natural_w = self.layout_vertical_grid(
                id,
                &style,
                content_x,
                content_y,
                avail_content_h,
                explicit_w,
            );
            (explicit_w.unwrap_or(natural_w), natural_w, mr, ml)
        } else if is_vertical_flex {
            // 竖排弹性容器：外边距不与项目折叠（独立格式化上下文）。
            let (w, natural) = self.layout_vertical_flex(
                id,
                &style,
                content_x,
                content_y,
                avail_content_h,
                explicit_w,
                min_w,
                max_w,
                effective_wm,
            );
            (w, natural, mr, ml)
        } else if has_block_child {
            self.layout_vertical_block_children(
                id,
                &children,
                content_x,
                flow_y,
                flow_h,
                explicit_w,
                mr,
                ml,
                has_right_barrier,
                has_left_barrier,
                effective_wm,
            )
        } else {
            let natural_w = self.layout_inline_vertical(
                id,
                content_x,
                flow_y,
                flow_h,
                explicit_w,
                effective_wm,
            );
            (explicit_w.unwrap_or(natural_w), natural_w, mr, ml)
        };
        // 竖排 BFC 根的自动块尺寸包含其中全部浮动；rl 的块起始在右缘，内容随右缘右移。
        if owns_vertical_space && explicit_w.is_none() {
            if let Some(extent) = self.vertical_floats_extent() {
                if extent > natural_content_w {
                    let grow = extent - resolved_content_w;
                    natural_content_w = extent;
                    resolved_content_w = extent;
                    if grow > 0. && effective_wm != WritingMode::VerticalLr {
                        self.shift_subtree_x(id, grow);
                    }
                }
            }
        }
        // aspect-ratio：块轴（宽度）auto 时由边框盒高度按比例换算，自动最小尺寸为内容宽度；
        // rl 的块起点在右侧，内容随之右移。
        if explicit_w.is_none() {
            if let Some(w) =
                self.aspect_vertical_auto_width(id, &style, avail_content_h + vp, natural_content_w)
            {
                if w != resolved_content_w && effective_wm != WritingMode::VerticalLr {
                    self.shift_subtree_x(id, w - resolved_content_w);
                }
                resolved_content_w = w;
            }
        }
        // 竖排多栏的列平衡（同横排 `layout_block_box`）：块向尺寸是物理宽度。
        if multicol && self.tracks.enabled && style.columns.balances(explicit_w.is_none()) {
            let laid = explicit_w.unwrap_or(natural_content_w);
            let block_start = if effective_wm == WritingMode::VerticalLr {
                content_x
            } else {
                -(content_x + laid)
            };
            let height = self.balance_columns(
                id,
                effective_wm,
                avail_content_h,
                block_start,
                block_start + natural_content_w,
                explicit_w.unwrap_or(max_w),
            );
            self.tracks.balanced.insert(id, height);
            if explicit_w.is_none() {
                if effective_wm != WritingMode::VerticalLr && height != natural_content_w {
                    // rl 的块起点在右侧：内容按自然宽度贴右排好，换成平衡后的栏高时整体平移。
                    self.shift_subtree_x(id, height - natural_content_w);
                }
                resolved_content_w = height;
            }
        }
        // 本盒块轴结束侧（rl 为左、lr 为右）：边框隔断；显式或受限宽度在流内内容之后
        // 留下的内容区余量与结束侧内边距并入留给后继兄弟的注解空白（同横排）。
        let (end_pad, end_border) = if effective_wm == WritingMode::VerticalLr {
            (pr, br)
        } else {
            (pl, bl)
        };
        // 块轴起始侧（rl 为右、lr 为左）的边框与内边距，见 `block_end_annotation_space`。
        let start_edge = if effective_wm == WritingMode::VerticalLr {
            pl + bl
        } else {
            pr + br
        };
        self.vertical_annotation_end = if end_border > 0.0 {
            0.0
        } else {
            block_end_annotation_space(
                self.vertical_annotation_end,
                constrain(resolved_content_w) - natural_content_w,
                end_pad,
                start_edge,
            )
        };
        if let Some(prev) = saved_v_annot {
            (self.vertical_annotation_space, self.vertical_annotation_end) = prev;
        }

        if explicit_w.is_some() {
            if let Some(w) = saved_width {
                self.width_override.insert(id, w);
            } else {
                self.width_override.remove(&id);
            }
        }
        if let Some(h) = saved_height {
            self.height_override.insert(id, h);
        } else {
            self.height_override.remove(&id);
        }
        // auto 块轴在内容排完后才能应用上下限。竖排 rl 保持右侧块起点不变，lr 保持左侧。
        let constrained_w = constrain(resolved_content_w);
        if constrained_w != resolved_content_w && effective_wm != WritingMode::VerticalLr {
            self.shift_subtree_x(id, constrained_w - resolved_content_w);
        }
        let border_height =
            snap_layout_unit(avail_content_h + scrollbar_inline + bt + bb + pt + pb);
        let border_width = snap_layout_unit(constrained_w + scrollbar_block + hp);
        let rect = Rect {
            x: snap_layout_unit(origin_x),
            y: snap_layout_unit(box_y),
            width: border_width,
            height: border_height,
        };
        self.box_rects.insert(id, rect);
        // 基线从内容块起点换算到边框盒块起点；块级子盒分支里匿名行写入的值不代表本盒。
        if is_vertical_flex || !has_block_child {
            let start_bp = if effective_wm == WritingMode::VerticalLr {
                bl + pl + scrollbar[3]
            } else {
                br + pr + scrollbar[1]
            };
            if let Some(b) = self.vertical_baselines.get_mut(&id) {
                b.0 += start_bp;
                b.1 += start_bp;
            }
        } else {
            self.vertical_baselines.remove(&id);
        }
        self.leave_vertical_bfc(saved_vertical_space);

        VerticalBlockResult {
            border_width,
            margin_right: eff_mr,
            margin_left: eff_ml,
        }
    }

    /// 排竖排块级子盒，返回（解析后的内容宽度、子盒自然撑开的内容宽度、右外边距、左外边距）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_vertical_block_children(
        &mut self,
        parent: NodeId,
        children: &[NodeId],
        content_x: f64,
        content_y: f64,
        content_height: f64,
        explicit_w: Option<f64>,
        self_mr: f64,
        self_ml: f64,
        has_right_barrier: bool,
        has_left_barrier: bool,
        writing_mode: WritingMode,
    ) -> (f64, f64, f64, f64) {
        // `vertical-rl` 块轴从右向左推进，`vertical-lr` 从左向右；按块轴起、止两侧统一处理外边距折叠。
        let is_lr = writing_mode == WritingMode::VerticalLr;
        let rtl = self.style(parent).direction == Direction::Rtl;
        let (self_start, self_end) = order_vertical_sides(is_lr, self_mr, self_ml);
        let (has_start_barrier, has_end_barrier) =
            order_vertical_sides(is_lr, has_right_barrier, has_left_barrier);

        let columns = &self.style(parent).columns;
        let balance = columns.active() && !columns.sequential();
        let inherited_space = if !has_start_barrier && explicit_w.is_none() {
            self.vertical_annotation_space.inherited()
        } else {
            AnnotationSpace::default()
        };
        let mut first_child_start: Option<f64> = None;
        let mut prev_end: f64 = 0.0;
        let mut cursor_b: f64 = 0.0;
        let mut placed: Vec<(NodeId, f64, f64)> = Vec::new();
        let mut placed_anon: Vec<(Vec<NodeId>, f64, f64)> = Vec::new();
        // 本容器内容区块起始边在竖排 BFC 中的偏移，以及这里放下的浮动（平行流，不推进 cursor）。
        let base = self.vertical_flow_base;
        let mut floats_placed: Vec<(NodeId, f64, f64)> = Vec::new();

        // 与横排 `layout_block_children` 及 `vertical_intrinsic_content_heights` 一致：
        // 将混合块级容器内的连续直接文本 / 行内子节点编组为匿名竖排行内流，绝不静默丢弃裸文本。
        for entry in self.flow_entries(children) {
            let child = match entry {
                FlowEntry::Block(c) => c,
                FlowEntry::Anonymous(nodes) => {
                    let has_visible = nodes.iter().any(|&n| match &self.dom.node(n).kind {
                        NodeKind::Text(t) => !t.trim().is_empty(),
                        NodeKind::Element { .. } => {
                            let s = self.style(n);
                            s.display != Display::None
                                && !s.position.out_of_flow()
                                && !self.is_float_box(n)
                        }
                        _ => false,
                    });
                    if !has_visible {
                        for &n in &nodes {
                            if matches!(self.dom.node(n).kind, NodeKind::Element { .. })
                                && self.is_float_box(n)
                            {
                                let rel = if placed.is_empty() && placed_anon.is_empty() {
                                    0.
                                } else {
                                    cursor_b + prev_end
                                };
                                let (start, size) = self.place_vertical_float(
                                    n,
                                    base + rel,
                                    content_y,
                                    content_height,
                                    writing_mode,
                                );
                                floats_placed.push((n, start - base, size));
                            }
                        }
                        continue;
                    }
                    let offset = if placed.is_empty() && placed_anon.is_empty() {
                        first_child_start = Some(0.0);
                        0.0
                    } else {
                        cursor_b + prev_end.max(0.0)
                    };
                    self.vertical_annotation_space = if balance {
                        AnnotationSpace::default()
                    } else if placed.is_empty() && placed_anon.is_empty() {
                        inherited_space
                    } else {
                        AnnotationSpace {
                            trailing: self.vertical_annotation_end,
                            margin: prev_end.max(0.0),
                        }
                    };
                    self.vertical_annotation_end = 0.0;
                    self.vertical_flow_base = base + offset;
                    let anon_w = self.layout_inline_vertical_nodes(
                        parent,
                        &nodes,
                        0.0,
                        content_y,
                        content_height,
                        None,
                        writing_mode,
                    );
                    self.vertical_flow_base = base;
                    cursor_b = offset + anon_w;
                    prev_end = 0.0;
                    placed_anon.push((nodes, offset, anon_w));
                    continue;
                }
            };
            if !matches!(self.dom.node(child).kind, NodeKind::Element { .. }) {
                continue;
            }
            if self.is_float_box(child) {
                // 浮动的外边距盒从下一条边框边（已有内容之后加上待折叠的外边距）开始
                // （Blink `HandleFloat` 的 `NextBorderEdge`）。
                let rel = if placed.is_empty() && placed_anon.is_empty() {
                    0.
                } else {
                    cursor_b + prev_end
                };
                let (start, size) = self.place_vertical_float(
                    child,
                    base + rel,
                    content_y,
                    content_height,
                    writing_mode,
                );
                floats_placed.push((child, start - base, size));
                continue;
            }
            let is_none = self.style(child).display == Display::None;
            // 子盒的预期块向位置（排版前）：供其内部浮动与列在 BFC 坐标中求交，并处理 clear。
            let (expected, cleared) = if is_none {
                (cursor_b, false)
            } else {
                let cs = self.style(child);
                let (child_start, _) = order_vertical_sides(
                    is_lr,
                    cs.resolved_margin(1, content_height),
                    cs.resolved_margin(3, content_height),
                );
                let start_bp = if is_lr {
                    cs.border_width[3] + cs.resolved_padding(3, content_height)
                } else {
                    cs.border_width[1] + cs.resolved_padding(1, content_height)
                };
                let offset = if placed.is_empty() && placed_anon.is_empty() {
                    if has_start_barrier {
                        child_start
                    } else {
                        0.0
                    }
                } else {
                    cursor_b + collapse_margins(prev_end, child_start)
                };
                // CSS 2.1 §9.5.2：边框盒块起始低于被清除浮动的块结束边时产生清除间隙。
                let clearance = self
                    .vertical_clearance(child)
                    .map(|c| c - base)
                    .filter(|&c| c > offset + 1e-9);
                let offset = clearance.unwrap_or(offset);
                self.vertical_flow_base = base + offset + start_bp;
                (offset, clearance.is_some())
            };
            // 前一兄弟留下的块轴结束侧空白加上二者之间的折叠外边距，只供本子块自身的
            // 首列借用；首个子块的空白来自祖先外边距（见 `line_annotations`）。
            let saved_end = self.vertical_annotation_end;
            if !is_none {
                let child_style = self.style(child);
                let (child_start, _) = order_vertical_sides(
                    is_lr,
                    child_style.resolved_margin(1, content_height),
                    child_style.resolved_margin(3, content_height),
                );
                // 独立格式化上下文同样不借用外部空白（同横排 `layout_block_children`）。
                self.vertical_annotation_space =
                    if balance || self.establishes_independent_fc(child) {
                        AnnotationSpace::default()
                    } else if placed.is_empty() && placed_anon.is_empty() {
                        inherited_space
                    } else {
                        AnnotationSpace {
                            trailing: self.vertical_annotation_end,
                            margin: collapse_margins(prev_end, child_start).max(0.),
                        }
                    };
                self.vertical_annotation_end = 0.0;
            }
            let res = self.layout_vertical_block(
                child,
                0.0,
                content_y,
                content_height,
                false,
                false,
                None,
                writing_mode,
            );
            if is_none {
                self.vertical_annotation_end = saved_end;
                continue;
            }
            if self.establishes_independent_fc(child) {
                self.vertical_annotation_end = 0.0;
            }
            self.vertical_flow_base = base;
            let (child_start, child_end) =
                order_vertical_sides(is_lr, res.margin_right, res.margin_left);
            let offset = if placed.is_empty() && placed_anon.is_empty() {
                first_child_start = Some(child_start);
                if has_start_barrier {
                    child_start
                } else {
                    0.0
                }
            } else {
                cursor_b + collapse_margins(prev_end, child_start)
            };
            // 有清除间隙时边框盒块起始固定在被清除浮动之后。
            let offset = if cleared {
                offset.max(expected)
            } else {
                offset
            };
            cursor_b = offset + res.border_width;
            prev_end = child_end;
            placed.push((child, offset, res.border_width));
        }

        let has_any_placed = !placed.is_empty() || !placed_anon.is_empty();
        // 末子的结束侧外边距被本盒结束侧内边距挡在盒内时，同样是后继可借用的空白。
        if has_end_barrier && has_any_placed {
            self.vertical_annotation_end += prev_end.max(0.0);
        }
        self.vertical_annotation_space = Default::default();
        let eff_start = if has_start_barrier {
            self_start
        } else {
            first_child_start.map_or(self_start, |cs| collapse_margins(self_start, cs))
        };
        let (natural_w, eff_end) = resolve_vertical_end_margin(
            has_any_placed,
            has_end_barrier,
            cursor_b,
            prev_end,
            self_end,
        );
        let resolved_w = explicit_w.unwrap_or(natural_w);
        if rtl {
            // 竖排 RTL 的行内起点在下方：子块贴住内容区底边。
            for &(child, _, _) in &placed {
                let rect = self.box_rects[&child];
                let dy = content_y + content_height
                    - rect.height
                    - self.style(child).resolved_margin(2, content_height)
                    - rect.y;
                if dy.abs() > 1e-6 {
                    self.shift_subtree_y(child, dy);
                }
            }
        }
        self.align_vertical_block_children(&placed, content_x, resolved_w, is_lr);
        self.align_vertical_block_children(&floats_placed, content_x, resolved_w, is_lr);
        let content_right_x = content_x + resolved_w;
        for (nodes, offset, anon_w) in placed_anon {
            let desired_x = if is_lr {
                content_x + offset
            } else {
                content_right_x - offset - anon_w
            };
            if desired_x.abs() > 1e-6 {
                for n in nodes {
                    match self.dom.node(n).kind {
                        NodeKind::Element { .. } => self.shift_subtree_x(n, desired_x),
                        NodeKind::Text(_) => {
                            self.display_items.transform(n, 1., 1., desired_x, 0.);
                            if let Some(tc) = self.text_clusters.get_mut(&n) {
                                for r in tc.rects.iter_mut().flatten() {
                                    r.x = snap_layout_unit(r.x + desired_x);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let (eff_mr, eff_ml) = order_vertical_sides(is_lr, eff_start, eff_end);
        (resolved_w, natural_w, eff_mr, eff_ml)
    }

    pub(super) fn align_vertical_block_children(
        &mut self,
        placed: &[(NodeId, f64, f64)],
        content_x: f64,
        resolved_w: f64,
        is_lr: bool,
    ) {
        let content_right_x = content_x + resolved_w;
        for &(child, offset, child_bw) in placed {
            let desired_x = if is_lr {
                content_x + offset
            } else {
                content_right_x - offset - child_bw
            };
            let dx = desired_x - self.box_rects[&child].x;
            if dx.abs() > 1e-6 {
                self.shift_subtree_x(child, dx);
            }
        }
    }
}
