//! 弹性项目与包含块的尺寸。
use super::*;

impl<'a> LayoutContext<'a> {
    /// 收集弹性项目：先展平 `display: contents`，每个流内子元素一项（块化），
    /// 连续的非空白文本合成匿名项目，最后按 CSS Flexbox §5.4 `order` 稳定排序。
    pub(super) fn flex_items(
        &mut self,
        children: &[NodeId],
        flex_inline: Option<f64>,
    ) -> Vec<FlexItem> {
        let flat = self.flatten_display_contents(children);
        for &c in &flat {
            // 网格的内在轨道贡献须在给定新区域宽度之前试算，不能读取上次试排的边距。
            self.item_styles.remove(&c);
            if self.dom.tag_name(c).is_some() && self.style(c).display == Display::None {
                self.box_rects.insert(c, zero_rect());
            }
        }
        let items = self.flex_items_from_flat(&flat);
        if let Some(inline) = flex_inline {
            for item in &items {
                self.resolve_item_insets(item, inline);
            }
        }
        items
    }

    /// Flexbox 1 §4.2 取容器内容盒，Grid 1 §6.4 取项目实际跨越的网格区域。
    pub(super) fn resolve_item_insets(&mut self, item: &FlexItem, inline: f64) {
        if let FlexItemKind::Element(id) = item.kind {
            self.resolve_item_box(id, inline);
        }
    }

    /// 未被块化时是行内级的流内元素（行内、行内块、行内弹性、ruby）。
    pub(super) fn is_inline_level_in_flow(&self, id: NodeId) -> bool {
        let s = self.style(id);
        matches!(
            s.display,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::Ruby
        ) && s.float == crate::style::FloatSide::None
            && !s.position.out_of_flow()
    }

    /// 内在尺寸试算与实际布局必须生成相同的匿名项目，试算不写盒矩形。
    pub(super) fn flex_items_from_flat(&self, flat: &[NodeId]) -> Vec<FlexItem> {
        let mut out: Vec<FlexItem> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        // `display: -webkit-box` 不块化子元素（Blink `ComputedStyle::BlockifiesChildren` 只认
        // flex / grid 等标准显示类型），行内级子元素与相邻文本一起进入匿名块项目。
        let legacy = flat
            .first()
            .and_then(|&c| self.dom.node(c).parent)
            .is_some_and(|p| self.style(p).overflow_ext.legacy_flex);
        let flush = |run: &mut Vec<NodeId>, out: &mut Vec<FlexItem>, dom: &DomTree| {
            let has_text = run.iter().any(|&n| match &dom.node(n).kind {
                NodeKind::Text(t) => t
                    .chars()
                    .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')),
                NodeKind::Element { .. } => true,
                _ => false,
            });
            if has_text {
                out.push(FlexItem::new(
                    FlexItemKind::Anonymous(std::mem::take(run)),
                    0,
                ));
            } else {
                run.clear();
            }
        };
        for &c in flat {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } if legacy && self.is_inline_level_in_flow(c) => {
                    run.push(c);
                }
                NodeKind::Element { .. } => {
                    flush(&mut run, &mut out, self.dom);
                    if self.style(c).display != Display::None {
                        let order = self.style(c).order;
                        out.push(FlexItem::new(FlexItemKind::Element(c), order));
                    }
                }
                NodeKind::Text(_) => run.push(c),
                _ => {}
            }
        }
        flush(&mut run, &mut out, self.dom);
        out.sort_by_key(|it| it.order);
        out
    }

    /// CSS Flexbox 1：`flex-direction`、`flex-wrap`、`order`、`flex-grow / shrink / basis`
    /// （§9.7 冻结迭代，含 `box-sizing`、自动最小尺寸、`min/max` 尺寸约束）、`margin: auto`（§8.1）、
    /// `justify-content`、`align-items / align-self`、`align-content: stretch`、`gap`。
    pub(super) fn layout_flex_container(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let mut style = self.style(id).clone();
        style.resolve_box_percentages(containing_width);
        self.aspect_resolve_block_width(id, &mut style, containing_width);
        let [mt, _, mb, _] = style.margin;
        let [pt, pr, pb, pl] = style.padding;
        let [bt, br, bb, bl] = style.border_width;
        let vp = pt + pb + bt + bb;
        let (content_width, eff_ml, _) =
            self.resolve_block_width_and_margins(id, &style, containing_width);
        // Blink `BorderScrollbarPadding`：滚动条与 `scrollbar-gutter` 位于边框与内边距之间，
        // 弹性 / 网格容器同块容器一样从内容盒中扣除（物理上、右、下、左）。
        let scrollbar = self.scrollbar_strut(id, &style);
        let scrollbar_inline = scrollbar[1] + scrollbar[3];
        let scrollbar_block = scrollbar[0] + scrollbar[2];
        let content_width = (content_width - scrollbar_inline).max(0.);
        let box_x = avail_x + eff_ml;
        let box_y = if is_bfc_root { avail_y } else { avail_y + mt };
        let content_x = box_x + bl + pl + scrollbar[3];
        let content_y = box_y + bt + pt + scrollbar[0];
        // Blink `ComputeDefiniteBlockSize`：height / min-height / max-height 的百分比都以
        // 同一个包含块确定块尺寸为基准，判定只在 containing_block_definite_height 一处
        // （含 quirks 的百分比高度穿透）。指定高度含滚动条占位，项目可用的内容高度要再扣除
        // 横向滚动条。
        let cb_h = self.containing_block_definite_height(id);
        let outer_explicit_height = match self.height_override.get(&id).copied() {
            Some(ov) => Some(ov),
            None => self
                .resolve_length_raw(style.height, cb_h)
                .map(|v| Self::to_content_size(v, vp, style.box_sizing)),
        };
        let explicit_height = outer_explicit_height.map(|h| (h - scrollbar_block).max(0.));
        let min_content_h = self
            .resolve_min_size_content(style.min_height, cb_h, vp, style.box_sizing, None)
            .map(|h| (h - scrollbar_block).max(0.));
        let max_content_h = self
            .resolve_max_size_content(style.max_height, cb_h, vp, style.box_sizing, None)
            .map(|h| (h - scrollbar_block).max(0.));

        let saved_container_w = self.container_inline_width;
        if style.container_inline_size {
            self.container_inline_width = content_width;
        }

        let children = self.dom.node(id).children.clone();
        let mut items = self.flex_items(&children, (!style.grid.active).then_some(content_width));

        let is_row = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let outcome = if style.grid.active {
            let (size, baseline) = self.layout_grid(
                id,
                &style,
                &mut items,
                (content_x, content_y),
                content_width,
                explicit_height,
            );
            flex_layout::FlexOutcome {
                size,
                first_baseline: baseline,
                last_baseline: baseline,
            }
        } else if is_row {
            self.layout_flex_row(
                id,
                &style,
                &mut items,
                content_x,
                content_y,
                content_width,
                explicit_height,
                min_content_h,
                max_content_h,
            )
        } else {
            self.layout_flex_column(
                id,
                &style,
                &mut items,
                content_x,
                content_y,
                content_width,
                explicit_height,
                min_content_h,
                max_content_h,
            )
        };
        let content_height = outcome.size;

        self.container_inline_width = saved_container_w;

        let border_width = content_width + scrollbar_inline + pl + pr + bl + br;
        // 自动高度把横向滚动条计入；min / max 约束作用在含滚动条的尺寸上。aspect-ratio 换算的
        // 是边框盒，减去边框与内边距后同样含滚动条。
        let raw_h = outer_explicit_height
            .or_else(|| {
                self.aspect_auto_block_size(
                    id,
                    &style,
                    border_width,
                    content_height + scrollbar_block,
                )
            })
            .unwrap_or(content_height + scrollbar_block);
        let resolved_h = self.clamp_content_height(raw_h, &style, cb_h, vp);
        let border_height = snap_layout_unit(resolved_h + vp);
        let rect = Rect {
            x: snap_layout_unit(box_x),
            y: snap_layout_unit(box_y),
            width: snap_layout_unit(border_width),
            height: border_height,
        };
        self.box_rects.insert(id, rect);

        BlockResult {
            border_height,
            margin_top: MarginStrut::from_margin(mt),
            margin_bottom: MarginStrut::from_margin(mb),
            collapsed_through: false,
            // CSS Flexbox §8.5：向父级暴露首 / 末行的共享基线，或首个 / 末个项目的基线；
            // 横向滚动条与 scrollbar-gutter 在边框与内边距之后（BorderScrollbarPadding）。
            first_baseline: outcome.first_baseline.map(|b| bt + pt + scrollbar[0] + b),
            last_baseline: outcome.last_baseline.map(|b| bt + pt + scrollbar[0] + b),
        }
    }

    /// 项目外边距、`margin_auto` 标记与水平 / 垂直边框+内边距。
    pub(super) fn flex_item_mbp(&self, item: &FlexItem) -> ([f64; 4], [bool; 4], f64, f64) {
        match item.kind {
            FlexItemKind::Element(c) => {
                let s = self.style(c);
                let h = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
                let v = s.padding[0] + s.padding[2] + s.border_width[0] + s.border_width[2];
                (s.margin, s.margin_auto, h, v)
            }
            FlexItemKind::Anonymous(_) => ([0.0; 4], [false; 4], 0.0, 0.0),
        }
    }

    pub(super) fn flex_item_intrinsic(
        &mut self,
        container_id: NodeId,
        item: &FlexItem,
    ) -> (f64, f64) {
        match &item.kind {
            FlexItemKind::Element(c) if self.is_orthogonal_vertical_auto_width(*c) => {
                // aspect-ratio：单行拉伸时以拉伸后的交叉尺寸为行内尺寸，块尺寸由比例换算。
                if let Some(w) = self.aspect_orthogonal_flex_main(container_id, *c) {
                    return (w, w);
                }
                // 与 `outer_intrinsic_contribution` 同一机制：正交竖排项目的内在宽度取其块尺寸。
                let s = self.style(*c);
                let h = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
                let border_w = self.measure_orthogonal_block(*c).width;
                let content_w = (border_w - h).max(0.0);
                (content_w, content_w)
            }
            FlexItemKind::Element(c) => self
                .aspect_flex_item_intrinsic(container_id, *c)
                .unwrap_or_else(|| self.intrinsic_widths(*c)),
            FlexItemKind::Anonymous(nodes) => {
                let nodes = nodes.clone();
                self.inline_intrinsic(container_id, &nodes)
            }
        }
    }

    /// 以给定内容宽度把项目排在 (x, y)（外边距盒左上角），返回边框盒高度和首行基线。
    pub(super) fn layout_flex_item_at(
        &mut self,
        container_id: NodeId,
        item: &FlexItem,
        x: f64,
        y: f64,
        content_w: f64,
    ) -> (f64, Option<f64>) {
        let (h, first, _) = self.layout_flex_item_measured(container_id, item, x, y, content_w);
        (h, first)
    }

    /// CSS Flexbox §9.7：解析可伸缩长度（冻结迭代 + 最小 / 最大尺寸违例修正）。返回各项目内容区主尺寸。
    /// 按 Blink `LineFlexer`：每轮重算未冻结项目的伸缩系数和与剩余空间（不做减法累计），
    /// 各项目记下「自身系数 / 截至自身的系数和」；分配时从最后一个项目倒序，每个项目取
    /// 当前剩余空间乘该比例（取整到 LayoutUnit）后从剩余空间扣除，首个项目拿走余数，
    /// 舍入误差不会累积到行尾。
    pub(super) fn resolve_flexible_lengths(items: &mut [FlexItem], inner_main: f64, gaps: f64) {
        let outer = |it: &FlexItem, size: f64| size + it.main_mbp;
        let round_lu = |v: f64| (v * 64.).round() / 64.;
        let used: f64 = items
            .iter()
            .map(|it| outer(it, it.hypothetical))
            .sum::<f64>()
            + gaps;
        let growing = used < inner_main;
        for it in items.iter_mut() {
            it.target = it.hypothetical;
            it.violation = 0.0;
            let factor = if growing { it.grow } else { it.shrink };
            it.frozen = factor == 0.0
                || (growing && it.base > it.hypothetical)
                || (!growing && it.base < it.hypothetical);
        }
        // `FreezeItems`：返回 (剩余空间, 系数和)，并写入各未冻结项目的分配比例。
        let recompute = |items: &mut [FlexItem], fractions: &mut Vec<f64>| -> (f64, f64) {
            let mut total_factor = 0.0_f64;
            let mut total_weighted = 0.0_f64;
            let mut free = inner_main - gaps;
            fractions.clear();
            for it in items.iter_mut() {
                if it.frozen {
                    free -= outer(it, it.target);
                    fractions.push(0.0);
                    continue;
                }
                it.target = it.hypothetical;
                let factor = if growing { it.grow } else { it.shrink };
                total_factor += factor;
                let fraction = if growing {
                    factor / total_factor
                } else {
                    let weighted = factor * it.base;
                    total_weighted += weighted;
                    weighted / total_weighted
                };
                fractions.push(fraction);
                free -= outer(it, it.base);
            }
            (free, total_factor)
        };
        let mut fractions: Vec<f64> = Vec::with_capacity(items.len());
        let (initial_free, _) = recompute(items, &mut fractions);
        for _ in 0..(items.len() + 1) {
            let (mut free, total_factor) = recompute(items, &mut fractions);
            if total_factor > 0.0 && total_factor < 1.0 {
                // LayoutUnit(double) 向零截断。
                let fractional = (initial_free * total_factor * 64.).trunc() / 64.;
                if fractional.abs() < free.abs() {
                    free = fractional;
                }
            }
            if (growing && free <= 0.0) || (!growing && free >= 0.0) {
                break;
            }
            let mut total_violation = 0.0_f64;
            for (it, &fraction) in items.iter_mut().zip(fractions.iter()).rev() {
                if it.frozen {
                    continue;
                }
                let extra = if fraction == 1.0 {
                    free
                } else {
                    let e = free * fraction;
                    if e.is_finite() {
                        round_lu(e)
                    } else {
                        0.0
                    }
                };
                free -= extra;
                let size = it.base + extra;
                let upper = it.max_main.max(it.min_main);
                let clamped = size.clamp(it.min_main, upper).max(0.0);
                it.target = clamped;
                it.violation = clamped - size;
                total_violation += it.violation;
            }
            if total_violation.abs() < 1e-9 {
                break;
            }
            for it in items.iter_mut().filter(|it| !it.frozen) {
                if (total_violation > 0.0 && it.violation > 0.0)
                    || (total_violation < 0.0 && it.violation < 0.0)
                {
                    it.frozen = true;
                }
            }
        }
        for it in items.iter_mut() {
            // 弹性长度在冻结前就转成 LayoutUnit。否则盒矩形取整而后代仍按
            // 未取整的主轴偏移平移，缩放后会落入相邻的字形缓存相位。
            it.target = snap_layout_unit(it.target);
            it.frozen = true;
        }
    }

    /// 查询包含块是否具有确定内容高度（CSS Writing Modes 3 §7.3.1）。
    pub(super) fn containing_block_definite_height(&self, id: NodeId) -> Option<f64> {
        let parent = self.dom.node(id).parent?;
        if self.dom.tag_name(parent).is_none() {
            return Some(self.viewport_height);
        }
        // 网格项目的包含块是其网格区域（CSS Grid 1 §6.1；Blink 以区域尺寸作项目的
        // 包含块尺寸）：区域块尺寸在行轨道定下之前不确定，百分比按 auto 处理。
        if let Some(&h) = self.grid_area_heights.get(&id) {
            return Some(h);
        }
        if self.style(parent).grid.active && !self.is_out_of_flow(id) {
            return None;
        }
        if let Some(&h) = self.height_override.get(&parent) {
            return Some(h);
        }
        // 百分比相对包含块的内容盒；父盒 `box-sizing: border-box` 时指定值含内边距与边框，要扣掉。
        let ps = self.style(parent);
        let [pt, _, pb, _] = ps.padding;
        let [bt, _, bb, _] = ps.border_width;
        let specified = match ps.height {
            LengthOrAuto::Px(h) => Some(h),
            LengthOrAuto::Percent(p) => self
                .containing_block_definite_height(parent)
                .map(|ph| ph * p / 100.0),
            LengthOrAuto::Calc { percent, px } => self
                .containing_block_definite_height(parent)
                .map(|ph| (ph * percent / 100.0 + px).max(0.0)),
            // quirks：填满视口的 html / body 与百分比高度穿透（quirky_sizing.rs）。
            LengthOrAuto::Auto => return self.quirky_auto_height_percentage_base(parent),
            length => self.resolve_length_raw(length, None),
        };
        specified.map(|h| Self::to_content_size(h, pt + pb + bt + bb, ps.box_sizing))
    }

    /// 单行文本框（text / number / password）影子里的内部编辑区（`TextControlInnerEditorElement`，
    /// 可编辑，`HasLineIfEmpty` 为真）。
    pub(super) fn has_line_if_empty(&self, id: NodeId) -> bool {
        if self.dom.tag_name(id) != Some("::-internal-inner") {
            return false;
        }
        let mut cur = self.dom.node(id).parent;
        while let Some(p) = cur {
            if let Some(control) = self.styles.get(&p).and_then(|s| s.control) {
                return control.kind.text_like();
            }
            cur = self.dom.node(p).parent;
        }
        false
    }

    /// 查询包含块是否具有确定内容宽度（CSS Writing Modes 3 §7.3.1）。
    pub(super) fn containing_block_definite_width(&self, id: NodeId) -> Option<f64> {
        let parent = self.dom.node(id).parent?;
        if self.dom.tag_name(parent).is_none() {
            return Some(self.viewport_width);
        }
        if let Some(&w) = self.width_override.get(&parent) {
            return Some(w);
        }
        // 百分比相对包含块的内容盒（Blink `ContainingBlockLogicalWidthForContent` 取父盒的
        // `ContentLogicalWidth`）；父盒 `box-sizing: border-box` 时指定值含内边距与边框，要扣掉，
        // 与 containing_block_definite_height 同一规则。
        let ps = self.style(parent);
        let [_, pr, _, pl] = ps.padding;
        let [_, br, _, bl] = ps.border_width;
        let specified = match ps.width {
            LengthOrAuto::Px(w) => Some(w),
            LengthOrAuto::Percent(p) => self
                .containing_block_definite_width(parent)
                .map(|pw| pw * p / 100.0),
            LengthOrAuto::Calc { percent, px } => self
                .containing_block_definite_width(parent)
                .map(|pw| (pw * percent / 100.0 + px).max(0.0)),
            length => self.resolve_length_raw(length, None),
        };
        specified.map(|w| Self::to_content_size(w, pl + pr + bl + br, ps.box_sizing))
    }
}
