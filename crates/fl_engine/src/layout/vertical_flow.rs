//! 竖排行布局与空白矩形。
use super::*;

impl<'a> LayoutContext<'a> {
    /// 在 `vertical-rl` 行内格式化上下文中排版元素 `container_id` 的所有列，返回自然总宽度。
    /// 竖排（`vertical-rl` / `vertical-lr`）行内格式化上下文排版，返回内容自然总宽度。
    pub(super) fn layout_inline_vertical(
        &mut self,
        container_id: NodeId,
        content_x: f64,
        content_y: f64,
        max_height: f64,
        explicit_width: Option<f64>,
        writing_mode: WritingMode,
    ) -> f64 {
        if self.style(container_id).display == Display::None {
            self.box_rects.insert(container_id, zero_rect());
            return 0.0;
        }
        let children = self.dom.node(container_id).children.clone();
        self.layout_inline_vertical_nodes(
            container_id,
            &children,
            content_x,
            content_y,
            max_height,
            explicit_width,
            writing_mode,
        )
    }

    /// 竖排行内格式化上下文：排版 `container_id` 的一组子节点（整个块容器或竖排弹性容器的一个匿名项目）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_inline_vertical_nodes(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        content_x: f64,
        mut content_y: f64,
        mut max_height: f64,
        explicit_width: Option<f64>,
        writing_mode: WritingMode,
    ) -> f64 {
        let container_style = self.style(container_id).clone();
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
        let is_lr = writing_mode == WritingMode::VerticalLr;
        if items.is_empty() {
            // 只有浮动：都是前导浮动，从本容器的块起始边放置。
            let base = self.vertical_flow_base;
            let mut floats = Vec::new();
            for &(f, _) in &float_anchors {
                let (start, size) =
                    self.place_vertical_float(f, base, content_y, max_height, writing_mode);
                floats.push((f, start - base, size));
            }
            // 自然宽度为 0；建立 BFC 的容器随后按浮动范围加宽（见 `layout_vertical_block`）。
            let total = explicit_width.unwrap_or(0.0);
            self.align_vertical_block_children(&floats, content_x, total, is_lr);
            return 0.0;
        }

        // JLREQ §2.2 / §4.2 东亚基本版面（`line-grid: create kihon-hanmen`）：
        // 竖排将有限可用列高收紧至正文全角字高的整数倍，剩余零碎像素对称分摊到列顶与列底。
        if max_height.is_finite() && self.uses_kihon_hanmen(container_id, &container_style) {
            let fullwidth_advance = self.kihon_hanmen_fullwidth_advance(&container_style, true);
            let grid_step = self
                .resolve_line_height(&container_style)
                .max(container_style.font_size);
            if let Some(kh) =
                crate::line_grid::compute_kihon_hanmen(max_height, fullwidth_advance, grid_step)
            {
                if kh.line_length > 0.0 {
                    content_y += kh.inline_margin_adjust;
                    max_height = kh.line_length;
                }
            }
        }

        // 实际布局前以确定的可用高度排版原子子树。断行和最终定位共享这次排版结果。
        let saved_hang_clearance = self
            .active_hang_clearance
            .replace(self.compute_hang_clearance(container_id, content_y, max_height, true));
        for item in &items {
            if let InlinePayload::Atomic { elem_id } = item.payload {
                let mut style = self.style(elem_id).clone();
                style.resolve_box_percentages(max_height);
                self.record_resolved_insets(elem_id, &style);
                let [mt, mr, mb, ml] = style.margin;
                if style.writing_mode == WritingMode::HorizontalTb {
                    self.layout_orthogonal_horizontal_block(elem_id, 0., 0., &style);
                } else {
                    self.layout_orthogonal_vertical_block(elem_id, 0., 0., &style, false);
                }
                let rect = self.box_rects[&elem_id];
                self.atomic_boxes.insert(
                    elem_id,
                    AtomicBox {
                        margin_width: ml + rect.width + mr,
                        margin_height: mt + rect.height + mb,
                        baseline: 0.,
                    },
                );
            }
        }

        let line_height = self.resolve_line_height(&container_style);
        let font_metrics = self.resolve_font_metrics(&container_style);
        let font_box_width = font_metrics.line_height_normal;
        // 行距按 `CalculateLeadingSpace` 分配：over 侧取向下取整的半行距，余数（包括不足
        // 1px 的部分）给 under 侧。over 侧通常在右（左侧是 under 半行距）；`sideways-lr` 的
        // over 侧在左。
        let leading = line_height - font_box_width;
        let left_half_leading = if crate::writing_modes::sideways_over_is_right(&container_style) {
            leading - (leading / 2.0).floor()
        } else {
            (leading / 2.0).floor()
        };

        // 与竖排 BFC 中的浮动相交，或行内内容中间有浮动时，逐列求可用高度断列。
        let base = self.vertical_flow_base;
        let (lines, slots, column_floats) = if max_height.is_finite()
            && (!float_anchors.is_empty()
                || self.vertical_floats_extent().is_some_and(|end| end > base))
        {
            let widths =
                |this: &Self, lines: &[LineInfo], items: &[InlineItem]| -> Vec<(f64, f64)> {
                    let (annotations, _) =
                        this.line_annotations(container_id, lines, items, true, is_lr, false);
                    this.vertical_column_widths(lines, items, line_height)
                        .into_iter()
                        .enumerate()
                        .map(|(i, w)| (annotations.get(i).map_or(0., |a| a.gap_before), w))
                        .collect()
                };
            self.break_columns_around_floats(
                container_id,
                &mut items,
                &logical_buf,
                &container_style,
                content_y,
                max_height,
                line_height,
                writing_mode,
                &float_anchors,
                &widths,
            )
        } else {
            // 竖排与横排共用同一套断行：贪心断行、Blink `HandleRuby` 的 ruby 柱跨行拆分与
            // `text-wrap-style` 重排。竖排没有折叠空白标记。
            let lines = self.wrap_inline_lines(
                container_id,
                &mut items,
                &logical_buf,
                max_height,
                true,
                &mut [],
                None,
            );
            // 行内向尺寸不定时没有逐列区间可言：段内浮动都从本容器的块起始边放置。
            let mut floats = Vec::new();
            for &(f, _) in &float_anchors {
                let (start, size) =
                    self.place_vertical_float(f, base, content_y, max_height, writing_mode);
                floats.push((f, start - base, size));
            }
            (lines, Vec::new(), floats)
        };
        let col_count = lines.len();
        let (mut annotations, annot_end) =
            self.line_annotations(container_id, &lines, &items, true, is_lr, false);
        self.vertical_annotation_end = annot_end;
        let mut extra = 0.0;
        // 每列的行盒伸展（Blink `InlineBoxState` 行盒度量，见 vertical_line_box.rs）：
        // 主基线 central 或 alphabetic，计入各层行内盒的字号与行高、`line-height: normal`
        // 时实际用到的字体，以及原子行内盒。
        let ifc_baseline = crate::writing_modes::font_baseline(&container_style);
        let over_is_right = crate::writing_modes::sideways_over_is_right(&container_style);
        let mut column_extents: Vec<vertical_line_box::ColumnExtent> = lines
            .iter()
            .map(|line| {
                // 行高 quirk：只含原子盒的列不放根盒支柱（line_height_quirk.rs）。
                let strut_size = self.vertical_column_strut(
                    &items[line.range.clone()],
                    &container_style,
                    line_height,
                );
                self.vertical_column_extent(
                    &items[line.range.clone()],
                    container_id,
                    &container_style,
                    strut_size > 0.0,
                )
            })
            .collect();
        // CSS Line Grid 1 / JLREQ §3.3.3：竖排列盒吸附至行网格，使含注音 / 着重号列的
        // 列中心基线步进与普通正文列完全一致，消除竖排行間ムラ。
        if container_style.line_snap != crate::style::LineSnap::None {
            let grid_step = self.resolve_line_grid_step(container_id, &container_style);
            if grid_step > 0.0 {
                // 竖排中央基线下，表意文字字面高即 `font_size`（`±0.5em`）；`hhea` 的额外升/降部
                // 属于内置行间留白而非实心字面，`<rt>` 应落入该行间空白（JLREQ §3.3.3）。
                let text_em_extent = |st: &ComputedStyle| match ifc_baseline {
                    crate::writing_modes::FontBaseline::Central => {
                        (st.font_size * 0.5, st.font_size * 0.5)
                    }
                    crate::writing_modes::FontBaseline::Alphabetic => {
                        self.vertical_text_height(st, ifc_baseline)
                    }
                };
                let mut shifts = Vec::with_capacity(col_count);
                for (col_idx, line) in lines.iter().enumerate() {
                    let (mut nat_over, mut nat_under) = text_em_extent(&container_style);
                    let mut ann_over = 0.0_f64;
                    let mut ann_under = 0.0_f64;
                    let mut seen_boxes: BTreeSet<NodeId> = BTreeSet::new();
                    for it in &items[line.range.clone()] {
                        match &it.payload {
                            InlinePayload::Text { is_space, .. } => {
                                if *is_space || it.shaped_text.is_empty() {
                                    continue;
                                }
                                let mut cur = it.owner_elem;
                                while cur != container_id {
                                    if seen_boxes.insert(cur) {
                                        let (o, u) = text_em_extent(self.style(cur));
                                        nat_over = nat_over.max(o);
                                        nat_under = nat_under.max(u);
                                    }
                                    match self.dom.node(cur).parent {
                                        Some(p) => cur = p,
                                        None => break,
                                    }
                                }
                                let base = self.style(it.owner_elem);
                                if base.emphasis_mark().is_some()
                                    && it.shaped_text.chars().next().is_some_and(
                                        crate::style::emphasis_style::can_receive_emphasis,
                                    )
                                {
                                    let em_span = base.font_size * 0.5;
                                    if base.emphasis_left {
                                        ann_under = ann_under.max(em_span);
                                    } else {
                                        ann_over = ann_over.max(em_span);
                                    }
                                }
                            }
                            InlinePayload::RubyColumn {
                                ruby_elem,
                                base_items,
                                rt_elem,
                                rt_items,
                                rtc_elem,
                                rtc_items,
                                ..
                            } => {
                                let (ro, ru) = text_em_extent(self.style(*ruby_elem));
                                nat_over = nat_over.max(ro);
                                nat_under = nat_under.max(ru);
                                let (rt_under, rtc_side) =
                                    self.ruby_annotation_sides(*ruby_elem, *rt_elem, *rtc_elem);
                                // 计入基文自身字号与同侧着重号，与 `vertical_annotation_overflow` 保持一致。
                                let mut base_emp_over = 0.0_f64;
                                let mut base_emp_under = 0.0_f64;
                                for base in base_items {
                                    if !base.is_plain_text() || base.shaped_text.is_empty() {
                                        continue;
                                    }
                                    let mut cur = base.owner_elem;
                                    while cur != container_id {
                                        if seen_boxes.insert(cur) {
                                            let (o, u) = text_em_extent(self.style(cur));
                                            nat_over = nat_over.max(o);
                                            nat_under = nat_under.max(u);
                                        }
                                        match self.dom.node(cur).parent {
                                            Some(p) => cur = p,
                                            None => break,
                                        }
                                    }
                                    let bs = self.style(base.owner_elem);
                                    if bs.emphasis_mark().is_some()
                                        && base.shaped_text.chars().next().is_some_and(
                                            crate::style::emphasis_style::can_receive_emphasis,
                                        )
                                    {
                                        let em_span = bs.font_size * 0.5;
                                        if bs.emphasis_left {
                                            base_emp_under = base_emp_under.max(em_span);
                                        } else {
                                            base_emp_over = base_emp_over.max(em_span);
                                        }
                                    }
                                }
                                let ann_span = |elem: NodeId, ann_items: &[InlineItem]| -> f64 {
                                    let vis = visible_ruby_text(ann_items);
                                    if vis.is_empty() {
                                        return 0.0;
                                    }
                                    let ann_style = self.style(elem);
                                    let mut span = ann_style.font_size;
                                    if let Some(syl) = parse_vertical_bopomofo(base_items, vis) {
                                        if syl
                                            .tone
                                            .is_some_and(crate::ruby::BopomofoTone::is_side_column)
                                        {
                                            span *=
                                                1.0 + crate::ruby::BOPOMOFO_SIDE_TONE_WIDTH_RATIO;
                                        }
                                    }
                                    span
                                };
                                let mut col_over = base_emp_over;
                                let mut col_under = base_emp_under;
                                if let Some(rt) = rt_elem {
                                    let span = ann_span(*rt, rt_items);
                                    if rt_under {
                                        col_under += span;
                                    } else {
                                        col_over += span;
                                    }
                                }
                                if let (Some(rtc), Some((rtc_under, _))) = (rtc_elem, rtc_side) {
                                    let span = ann_span(*rtc, rtc_items);
                                    if rtc_under {
                                        col_under += span;
                                    } else {
                                        col_over += span;
                                    }
                                }
                                ann_over = ann_over.max(col_over);
                                ann_under = ann_under.max(col_under);
                            }
                            InlinePayload::TextCombine { elem_id, .. } => {
                                let (o, u) = text_em_extent(self.style(*elem_id));
                                nat_over = nat_over.max(o);
                                nat_under = nat_under.max(u);
                            }
                            InlinePayload::Atomic { elem_id } => {
                                if let Some(atom) = self.atomic_boxes.get(elem_id) {
                                    let w = atom.margin_width;
                                    let (o, u) = match ifc_baseline {
                                        crate::writing_modes::FontBaseline::Central => {
                                            let o = self.vertical_atomic_over(
                                                *elem_id,
                                                w,
                                                container_style.writing_mode,
                                            );
                                            (o, w - o)
                                        }
                                        crate::writing_modes::FontBaseline::Alphabetic => (w, 0.0),
                                    };
                                    nat_over = nat_over.max(o);
                                    nat_under = nat_under.max(u);
                                }
                            }
                            _ => {}
                        }
                    }
                    let (snapped_over, snapped_under) = crate::line_grid::snap_line_box_to_grid(
                        nat_over,
                        nat_under,
                        ann_over,
                        ann_under,
                        grid_step,
                        container_style.line_snap,
                    );
                    // 网格已按两侧注音总宽取整。记录基线在格内可移动的范围，
                    // 不把半行留白以外的注音再次加到列宽上。
                    let min_shift = nat_over + ann_over - snapped_over;
                    let max_shift = (snapped_under - nat_under - ann_under).max(min_shift);
                    shifts.push((min_shift, max_shift));
                    column_extents[col_idx] = vertical_line_box::ColumnExtent {
                        over: snapped_over,
                        under: snapped_under,
                    };
                    annotations[col_idx].fragment_lead = 0.0;
                    annotations[col_idx].gap_before = 0.0;
                }
                // 整段共用离居中最近的偏移，令有注音和无注音的列保持等距。
                // 两侧约束不可兼容时才分别调整，保证每列的字面与注音都在格内。
                if container_style.line_snap == crate::style::LineSnap::Baseline {
                    let lower = shifts.iter().map(|s| s.0).fold(f64::NEG_INFINITY, f64::max);
                    let upper = shifts.iter().map(|s| s.1).fold(f64::INFINITY, f64::min);
                    let common = if lower <= upper {
                        0.0_f64.clamp(lower, upper)
                    } else {
                        0.0
                    };
                    for (extent, (lo, hi)) in column_extents.iter_mut().zip(shifts) {
                        let shift = common.clamp(lo, hi);
                        extent.over += shift;
                        extent.under -= shift;
                    }
                }
                if let Some(last) = annotations.get_mut(col_count) {
                    last.gap_before = 0.0;
                    last.fragment_lead = 0.0;
                }
                self.vertical_annotation_end = 0.0;
            }
        }
        let column_widths: Vec<f64> = column_extents.iter().map(|e| e.width()).collect();
        // 容器自身（根行内盒）的伸展：列内容以它的行高盒为参照定位（`col_x`）。
        let (root_over, root_under) = self.vertical_box_height(&container_style, ifc_baseline);
        // `sideways-lr` 的行内方向自下而上：先按自上而下排，最后整体沿 y 轴镜像。
        let reversed = crate::writing_modes::is_inline_reversed(&container_style);
        let mirror_sum = 2.0 * content_y + max_height;
        let mirror_start = self.display_items.len();
        let mirror_snapshot = if reversed {
            let mut nodes = BTreeSet::new();
            collect_item_text_nodes(&items, &mut nodes);
            nodes
                .into_iter()
                .filter_map(|n| {
                    self.text_clusters
                        .get(&n)
                        .map(|tc| (n, tc.rects.iter().map(Vec::len).collect::<Vec<usize>>()))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        // 浮动逐列区间：列被推过浮动时的块向下移量也计入自然宽度。
        let natural_w = column_widths.iter().sum::<f64>()
            + annotations.iter().map(|a| a.gap_before).sum::<f64>()
            + slots.iter().take(col_count).map(|s| s.skip).sum::<f64>();
        let total_w = explicit_width.unwrap_or(natural_w);
        // 首 / 末列的 central 基线（Blink 竖排 `GetFontBaseline` 为 central）：列内 em 盒中线，
        // 记为距内容块起点（rl 为右缘、lr 为左缘）的物理距离。
        let mut column_baselines: Option<(f64, f64)> = None;

        // 竖排每列各是一个行盒：跨列的行内盒每列一个片段（与横排跨行相同）。
        let mut column_parts: BTreeMap<NodeId, Vec<Rect>> = BTreeMap::new();
        self.reset_text_items(&items);
        // 与横排相同，记录每个行盒的逻辑块起点（相对块起始侧的内容边）和首个绘制项，
        // 供竖排分栏按行盒断开。
        let mut track = Vec::new();
        let mut track_starts = Vec::new();
        for (col_idx, line) in lines.iter().enumerate() {
            let range = &line.range;
            let width = column_widths[col_idx];
            let slot = slots.get(col_idx).copied();
            extra += annotations[col_idx].gap_before + width + slot.map_or(0., |s| s.skip);
            if self.tracks.enabled {
                track.push((extra - width, self.display_items.len()));
                track_starts.push(line_start_offset(&items, range.start));
            }
            // rl 从右侧累计列宽；lr 从左侧累计。
            let col_offset = if is_lr {
                extra - width
            } else {
                total_w - extra
            };
            // 列主基线距 over 侧为本列 over 伸展；`col_x` 是根行内盒行高盒的左边。
            let extent = column_extents[col_idx];
            let col_x = if over_is_right {
                content_x + col_offset + extent.under - root_under
            } else {
                content_x + col_offset + extent.over - root_over
            };
            let trim_end = trim_trailing_spaces(&items, range.start, range.end);
            let mut merged = rejoin_cluster_fragments(&items[range.start..trim_end]);
            // 断字仅修改当前列的整形副本，保留原文、命中簇及续排位置。
            if let Some(owner) = line.hyphen_owner {
                let mark = self.hyphen_text(self.style(owner)).0;
                if let Some(last) = merged.to_mut().last_mut() {
                    if let InlinePayload::Text { is_soft_hyphen, .. } = &mut last.payload {
                        if *is_soft_hyphen {
                            last.shaped_text.clear();
                            *is_soft_hyphen = false;
                        }
                        last.shaped_text.push_str(mark);
                    }
                }
            }
            let col_items = merged.as_ref();
            if col_items.is_empty() {
                continue;
            }
            let central_x = col_x + left_half_leading + font_box_width / 2.0;
            let central = if is_lr {
                central_x - content_x
            } else {
                content_x + total_w - central_x
            };
            let first = column_baselines.map_or(central, |(f, _)| f);
            column_baselines = Some((first, central));
            // 竖排的行内方向沿 y 轴。强制换列前一列和末列都按 text-align-last 处理。
            let is_last = col_idx + 1 == col_count
                || col_items.last().is_some_and(InlineItem::is_forced_break);
            let align = if is_last {
                container_style
                    .text_align_last
                    .unwrap_or(container_style.text_align)
            } else {
                container_style.text_align
            };
            let indent = line_indent(&container_style, max_height, col_idx == 0);
            // 浮动逐列排除区：本列在自己的可用高度内对齐。
            let (content_y, max_height) = match slot {
                Some(s) => (content_y + s.offset, s.width),
                None => (content_y, max_height),
            };
            let content_y = if container_style.direction == Direction::Ltr {
                content_y + indent
            } else {
                content_y
            };
            let max_height = (max_height - indent).max(0.);
            // 列内各项按 UAX #9 重排后的视觉顺序沿列摆放（与横排 `place_single_line` 同一重排）。
            let visual = self.line_visual_runs(col_items, container_id, &container_style);
            let relocated = self.place_vertical_edges_visually(
                col_items,
                &visual,
                container_id,
                vertical_pass_sides(&container_style)[0],
            );
            let col_items = relocated.as_ref();
            // 竖排同样两端对齐与悬挂标点：扩展机会与横排共用 `JustificationContext`，按逻辑顺序求出，
            // 与横排一样按视觉顺序领取余数；段首/列尾悬挂标点不计入有效列高。
            let should_justify = align == TextAlign::Justify
                && (!is_last || container_style.text_align_last == Some(TextAlign::Justify));
            let col_para = ParagraphContext::around(&items, range.start, trim_end);
            let col_height =
                self.measure_line_inline_size_at(col_items, true, col_para, line.trim_start);
            let compress_end = self.end_trim(
                col_items,
                col_para,
                Some(col_height),
                max_height,
                true,
                line.trim_start,
            );
            let hang = container_style.hanging_punctuation;
            let is_para_start = col_para
                .before
                .iter()
                .rev()
                .find(|it| !it.is_space())
                .is_none_or(InlineItem::is_forced_break);
            let measure_vertical_item_advance = |target_idx: usize, compress_last: bool| -> f64 {
                let it = &col_items[target_idx];
                let style = self.style(it.owner_elem);
                let Some(font) = crate::text::pick_font_for_cluster_with_pool(
                    self.fonts,
                    &style.font_family,
                    &it.shaped_text,
                    Some(&self.face_pool),
                ) else {
                    return 0.0;
                };
                let upright = it
                    .shaped_text
                    .chars()
                    .find(|c| !c.is_control())
                    .is_some_and(|c| crate::writing_modes::is_upright_in_vertical(style, c));
                let mut features: Vec<rustybuzz::Feature> = Vec::new();
                if line.trim_start && target_idx == 0 {
                    features.extend(cjk_spacing_layout::line_start_trim_feature(
                        &it.shaped_text,
                        upright,
                    ));
                }
                if compress_last && target_idx + 1 == col_items.len() {
                    features.push(rustybuzz::Feature::new(
                        rustybuzz::ttf_parser::Tag::from_bytes(if upright {
                            b"vhal"
                        } else {
                            b"halt"
                        }),
                        1,
                        ..,
                    ));
                }
                let lang = self.dom.effective_lang(it.owner_elem);
                let effective_font_size = self.subrun_effective_font_size(style, &font.family);
                cjk_spacing_layout::push_kaiming_features(
                    style,
                    &it.shaped_text,
                    upright,
                    &mut features,
                );
                let (before, after) =
                    line_shape_context(col_items, target_idx, target_idx + 1, col_para);
                let mut shaped = crate::text::shape_context_run_within_with_pool(
                    &it.shaped_text,
                    font,
                    ShapeOptions {
                        font_size: effective_font_size,
                        font_weight: style.font_weight,
                        rtl: container_style.direction == Direction::Rtl && !upright,
                        vertical: upright,
                        lang: lang.as_deref(),
                        letter_spacing: style.letter_spacing,
                        word_spacing: style.word_spacing,
                        han_kerning: upright
                            && cjk_spacing_layout::should_trim_adjacent_for_style(style),
                        prev_char: prev_line_char(col_items, target_idx),
                        next_char: next_line_char(col_items, target_idx + 1),
                        extra_features: features.as_slice(),
                        font: self.font_context_for_style(style),
                    },
                    None,
                    &before,
                    &after,
                    Some(&self.face_pool),
                );
                cjk_spacing_layout::apply_kaiming_punctuation(
                    style,
                    &it.shaped_text,
                    font,
                    effective_font_size,
                    upright,
                    &mut shaped,
                );
                shaped.total_advance
            };
            let (hang_start_clear, hang_end_clear) =
                self.active_hang_clearance.unwrap_or_else(|| {
                    self.compute_hang_clearance(container_id, content_y, max_height, true)
                });
            let mut hang_first = 0.0_f64;
            let mut hang_first_idx: Option<usize> = None;
            if hang.first && is_para_start {
                if let Some(first) = col_items.first() {
                    if first.is_plain_text()
                        && first
                            .shaped_text
                            .chars()
                            .next()
                            .is_some_and(crate::text::cjk_spacing::is_hanging_open_punct)
                    {
                        let adv = measure_vertical_item_advance(0, false);
                        if adv > 0.0 && adv <= hang_start_clear + 0.5 {
                            hang_first = adv;
                            hang_first_idx = Some(0);
                        }
                    }
                }
            }
            let mut hang_end = 0.0_f64;
            let mut hang_end_idx: Option<usize> = None;
            if hang.last || hang.force_end || hang.allow_end {
                if let Some(last_li) = col_items
                    .iter()
                    .rposition(|it| !it.is_forced_break())
                    .filter(|&idx| col_items[idx].is_plain_text() && Some(idx) != hang_first_idx)
                {
                    if let Some(ch) = col_items[last_li].shaped_text.chars().next() {
                        let height_without_first = (col_height - hang_first).max(0.0);
                        let should_hang = if is_last
                            && hang.last
                            && (crate::text::cjk_spacing::is_hanging_close_punct(ch)
                                || crate::text::cjk_spacing::is_hanging_stop_or_comma(ch))
                        {
                            true
                        } else if hang.force_end {
                            crate::text::cjk_spacing::is_hanging_stop_or_comma(ch)
                                || crate::text::cjk_spacing::is_hanging_close_punct(ch)
                        } else {
                            hang.allow_end
                                && height_without_first > max_height
                                && crate::text::cjk_spacing::is_hanging_stop_or_comma(ch)
                        };
                        if should_hang {
                            let adv = measure_vertical_item_advance(last_li, compress_end);
                            if adv > 0.0 && adv <= hang_end_clear + 0.5 {
                                hang_end = adv;
                                hang_end_idx = Some(last_li);
                            }
                        }
                    }
                }
            }
            let effective_col_height = (col_height - hang_first - hang_end).max(0.0);
            let body_start = if hang_first_idx == Some(0) { 1 } else { 0 };
            let body_end = hang_end_idx.unwrap_or(col_items.len());
            let justify_slots = if should_justify && body_start < body_end {
                let mut slots = self.justification_slots(&col_items[body_start..body_end], false);
                if body_start > 0 {
                    for slot in &mut slots {
                        if slot.unit != usize::MAX {
                            slot.unit += body_start;
                        }
                    }
                }
                slots
            } else {
                Vec::new()
            };
            let justify_extra = if !justify_slots.is_empty()
                && max_height.is_finite()
                && max_height > effective_col_height
            {
                max_height - effective_col_height
            } else {
                0.0
            };
            let mut visual_rank = vec![0_usize; col_items.len()];
            for (rank, (li, _)) in visual.visual_items().into_iter().enumerate() {
                visual_rank[li] = rank;
            }
            let justify_space = cjk_spacing_layout::spread_justification(
                &justify_slots,
                justify_extra,
                col_items.len(),
                container_style.font_size,
                &|li| visual_rank[li],
            );
            let compression = effective_col_height - max_height;
            let plan = self.compression_plan(col_items, &container_style, compression);
            let justify_extra = if plan.is_some() {
                -compression
            } else {
                justify_extra
            };
            let justify_space = plan.unwrap_or(justify_space);
            let visual_hang_top = if container_style.direction == Direction::Rtl {
                hang_end
            } else {
                hang_first
            };
            let col_y = if align == TextAlign::Start && container_style.direction == Direction::Ltr
            {
                content_y - visual_hang_top
            } else {
                let height = ceil_layout_unit(effective_col_height + justify_extra);
                snap_layout_unit(
                    compute_horizontal_start_x(
                        content_y,
                        max_height,
                        height,
                        align,
                        container_style.direction,
                    ) - visual_hang_top,
                )
            };
            let paint_start = self.display_items.len();
            let mut inline_elem_bounds: BTreeMap<NodeId, Rect> = BTreeMap::new();
            let before = self.cluster_rect_counts(col_items);
            let col_end = self.place_single_vertical_column(
                col_items,
                ParagraphContext::around(&items, range.start, trim_end),
                &container_style,
                col_x,
                col_y,
                font_box_width,
                left_half_leading,
                line.trim_start,
                compress_end,
                &justify_space,
                &visual,
                &mut inline_elem_bounds,
            );
            if visual.has_rtl {
                self.display_items.record_visual_line(paint_start);
            }
            self.record_texts_since(col_items, &before);
            // text-overflow 与 -webkit-line-clamp 的截断：竖排的行内轴为 y，块轴结束侧
            // 在 rl 为列的左缘、lr 为列的右缘。
            let col_left = content_x + col_offset;
            self.finish_line_overflow(overflow_layout::LineOverflow {
                container_id,
                style: &container_style,
                paint_start,
                line_left: content_y,
                line_width: max_height,
                edges: (col_y, col_end),
                hung_inline: hang_first + hang_end,
                line_items: col_items,
                more_lines: col_idx + 1 < col_count,
                last_child: self.dom.node(container_id).children.last().copied(),
                block_end: if is_lr { col_left + width } else { col_left },
                axis: overflow_layout::LineAxis::Vertical {
                    center_x: snap_layout_unit(col_x + left_half_leading)
                        + snap_layout_unit(font_box_width) / 2.0,
                },
            });
            // 自下而上的列在镜像后起点在底边，不按列顶吸附基线。
            if !reversed {
                self.display_items
                    .record_vertical_column(paint_start, col_y);
            }
            for (elem_id, rect) in inline_elem_bounds {
                if elem_id != container_id {
                    // 行内方向自下而上时，片段沿列方向镜像（与绘制项的 mirror_inline_axis 同一镜像和）。
                    let rect = if reversed {
                        Rect {
                            y: snap_layout_unit(mirror_sum - (rect.y + rect.height)),
                            ..rect
                        }
                    } else {
                        rect
                    };
                    // 竖排行内盒的块轴（物理左右）边框与内边距计入盒片段，与横排盒片段的块向
                    // 尺寸包含上下边框与内边距同理（Blink `InlineBoxState` 的盒片段块向尺寸 =
                    // 文字度量 + 块轴两侧的边框与内边距，书写模式无关）。外边距不计入。
                    let rect = match self.styles.get(&elem_id) {
                        Some(style)
                            if style.display == Display::Inline
                                && !crate::images::is_replaced(self.dom.tag_name(elem_id)) =>
                        {
                            let left =
                                style.resolved_padding(3, max_height) + style.border_width[3];
                            let right =
                                style.resolved_padding(1, max_height) + style.border_width[1];
                            Rect {
                                x: snap_layout_unit(rect.x - left),
                                width: snap_layout_unit(rect.width + left + right),
                                ..rect
                            }
                        }
                        _ => rect,
                    };
                    column_parts.entry(elem_id).or_default().push(rect);
                }
            }
        }
        if !track.is_empty() {
            track.push((natural_w, self.display_items.len()));
            self.tracks.record_leads(
                container_id,
                &mut track,
                annotations
                    .iter()
                    .take(col_count)
                    .map(|a| (a.fragment_lead, a.gap_before)),
            );
            self.record_hyphen_ends(container_id, &lines);
            self.tracks.lines.insert(container_id, track);
            self.tracks.line_starts.insert(container_id, track_starts);
        }

        for (elem_id, parts) in column_parts {
            let bounds = parts
                .iter()
                .copied()
                .reduce(union_rect)
                .expect("竖排行内片段非空");
            self.box_rects.insert(elem_id, bounds);
            if matches!(
                self.style(elem_id).display,
                Display::Inline | Display::Ruby | Display::RubyText
            ) {
                if parts.len() > 1 {
                    self.tracks.fragments.insert(elem_id, parts);
                } else {
                    self.tracks.fragments.remove(&elem_id);
                }
            }
        }
        // 段内浮动的块向位置在总宽确定后换算成物理 x（与块级子盒同一公式）。
        self.align_vertical_block_children(&column_floats, content_x, total_w, is_lr);

        self.emit_vertical_space_rects(&items);
        if reversed {
            self.mirror_inline_axis(mirror_start, mirror_sum, &mirror_snapshot, &items);
        }
        match column_baselines {
            Some(b) => {
                self.vertical_baselines.insert(container_id, b);
            }
            None => {
                self.vertical_baselines.remove(&container_id);
            }
        }
        self.active_hang_clearance = saved_hang_clearance;
        natural_w
    }

    /// 折叠空白仍有 DOM Range。列内折叠到相邻光标，换列处跨越两个文本片段，
    /// 只有属于同一 DOM 文本节点的列末、列首才能产生对应的零高度矩形。
    pub(super) fn emit_vertical_space_rects(&mut self, items: &[InlineItem]) {
        let text_nodes: BTreeSet<_> = items
            .iter()
            .filter_map(|item| match item.payload {
                InlinePayload::Text { text_node_id, .. } => Some(text_node_id),
                _ => None,
            })
            .collect();
        for node in text_nodes {
            let Some(tc) = self.text_clusters.get_mut(&node) else {
                continue;
            };
            let mut start = 0;
            while start < tc.rects.len() {
                if !tc.rects[start].is_empty() {
                    start += 1;
                    continue;
                }
                let mut end = start + 1;
                while end < tc.rects.len() && tc.rects[end].is_empty() {
                    end += 1;
                }
                let before = start.checked_sub(1).and_then(|i| {
                    let r = *tc.rects[i].last()?;
                    let y = self
                        .cluster_caret_end
                        .get(&(node, i))
                        .copied()
                        .unwrap_or(r.y + r.height);
                    Some(Rect {
                        y: floor_layout_unit(y),
                        height: 0.0,
                        ..r
                    })
                });
                let after = tc.rects.get(end).and_then(|rs| rs.first()).map(|&r| {
                    let y = self
                        .vertical_caret_start
                        .get(&(node, end))
                        .copied()
                        .unwrap_or(r.y);
                    Rect {
                        y: floor_layout_unit(y),
                        height: 0.0,
                        ..r
                    }
                });
                for i in start..end {
                    if !tc.slices[i]
                        .text
                        .chars()
                        .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
                    {
                        continue;
                    }
                    // 连续空白只有首个占据换列断点；其余已折叠到下一列的起点。
                    if let Some(r) = before.filter(|previous| {
                        i == start || after.is_none_or(|next| previous.x == next.x)
                    }) {
                        tc.rects[i].push(r);
                    }
                    if let Some(r) = after {
                        if before.is_none_or(|prev| prev.x != r.x) {
                            tc.rects[i].push(r);
                        }
                    }
                }
                start = end;
            }
        }
    }
}
