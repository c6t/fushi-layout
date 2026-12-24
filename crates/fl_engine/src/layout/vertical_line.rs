//! 竖排字形、纵中横与注音定位。
use super::*;

/// 竖排同列文本切片的视觉顺序邻接信息，供 `Exact` 模式下为相邻同级专名号/书名号生成断口。
struct VerticalDecorNeighbors<'b> {
    visual_items: &'b [usize],
    col_prev: Option<usize>,
    col_next: Option<usize>,
    pass_sides: [usize; 2],
    justify_space: &'b [(f64, f64)],
}

impl<'a> LayoutContext<'a> {
    /// 竖排 central 主基线下原子盒外边距盒在 over 侧（右侧）的伸展：行内表格取自身首行的
    /// central 基线（Blink 行内表格以首个行组的首行基线参与行内对齐，书写模式相同时可用），
    /// 其余原子盒合成外边距盒中线（伸展为宽度一半）。
    pub(super) fn vertical_atomic_over(
        &self,
        elem: NodeId,
        margin_width: f64,
        wm: WritingMode,
    ) -> f64 {
        let s = self.style(elem);
        if s.table.inline && s.table.role == crate::style::TableRole::Table {
            if let Some(b) = self.vertical_first_baseline(elem, wm) {
                return if wm == WritingMode::VerticalLr {
                    margin_width - (s.margin[3] + b)
                } else {
                    s.margin[1] + b
                };
            }
        }
        margin_width / 2.0
    }

    /// 排布 `vertical-rl` 中的单列（支持直立 CJK、侧转拉丁、纵中横 `tcy` 与竖排 `<ruby>`）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_single_vertical_column(
        &mut self,
        col_items: &[InlineItem],
        para: ParagraphContext<'_>,
        container_style: &ComputedStyle,
        col_x: f64,
        origin_y: f64,
        font_box_width: f64,
        half_leading: f64,
        trim_start: bool,
        compress_end: bool,
        justify_space: &[(f64, f64)],
        visual: &LineVisualOrder,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, Option<(f64, f64)>) {
        let mut marker_slot = None;
        let text_x = snap_layout_unit(col_x + half_leading);
        let justify_at = |i: usize| justify_space.get(i).copied().unwrap_or((0.0, 0.0));
        let box_w = snap_layout_unit(font_box_width);
        let mut cursor_y = origin_y;
        let line_height = self.resolve_line_height(container_style);
        let over_is_right = crate::writing_modes::sideways_over_is_right(container_style);
        let alphabetic_baseline = (crate::writing_modes::font_baseline(container_style)
            == crate::writing_modes::FontBaseline::Alphabetic)
            .then(|| {
                let m = self.resolve_font_metrics(container_style);
                crate::writing_modes::alphabetic_baseline_x(
                    col_x,
                    line_height,
                    m.ascent,
                    m.descent,
                    over_is_right,
                )
            });
        let saved_baseline =
            std::mem::replace(&mut self.vertical_alphabetic_baseline, alphabetic_baseline);

        let pass_sides = vertical_pass_sides(container_style);
        // 按 UAX #9 重排后的视觉顺序沿列方向（排版时自上而下，即行左到行右）摆放：
        // 视觉段依次排列，RTL 段内的项倒序（Blink `BidiReorder` 后的 `LogicalLineItems`）。
        let order = visual.visual_items();
        let mut k: usize = 0;
        while k < order.len() {
            let (i, run_idx) = order[k];
            let rtl = visual.runs[run_idx].rtl;
            let single = (!col_items[i].is_plain_text()).then_some(i);
            if let Some(si) = single {
                cursor_y = self.vertical_inline_edges(
                    &col_items[si],
                    [pass_sides[0], 1],
                    cursor_y,
                    (text_x, box_w),
                    inline_elem_bounds,
                );
            }
            match &col_items[i].payload {
                InlinePayload::Text { .. } => {
                    // 同一视觉段内连续的文字项一起整形；RTL 段的整形输入仍按逻辑顺序。
                    let start = k;
                    while k < order.len()
                        && order[k].1 == run_idx
                        && col_items[order[k].0].is_plain_text()
                    {
                        k += 1;
                    }
                    let prev_col_li = start
                        .checked_sub(1)
                        .map(|p| order[p].0)
                        .filter(|&li| col_items[li].is_plain_text());
                    let next_col_li = order
                        .get(k)
                        .map(|&(li, _)| li)
                        .filter(|&li| col_items[li].is_plain_text());
                    let mut group: Vec<usize> = order[start..k].iter().map(|&(li, _)| li).collect();
                    if rtl {
                        group.reverse();
                    }
                    cursor_y = self.place_vertical_text_slice(
                        col_items,
                        para,
                        container_style,
                        &group,
                        (prev_col_li, next_col_li),
                        rtl,
                        text_x,
                        box_w,
                        cursor_y,
                        trim_start,
                        compress_end,
                        justify_space,
                        inline_elem_bounds,
                    );
                }
                InlinePayload::TextCombine { .. } => {
                    // 纵中横按 U+3042 参与两端对齐（Blink `kTextCombineItemMarker`）。
                    let (before, after) = justify_at(i);
                    // 前一个文本片段的宽度向上吸附，原子项的扩展量则从
                    // 16.16 截断到 LayoutUnit。外盒包含扩展，内部字形仍在 1em 内排版。
                    let origin = ceil_layout_unit(cursor_y);
                    let extra = floor_layout_unit(before + after);
                    let h = self.place_vertical_text_combine(
                        &col_items[i],
                        text_x,
                        box_w,
                        origin,
                        [floor_layout_unit(before), extra],
                        inline_elem_bounds,
                    );
                    cursor_y = origin + h + extra;
                    k += 1;
                }
                InlinePayload::RubyColumn { .. } => {
                    let (before, after) = justify_at(i);
                    cursor_y += before;
                    let m = self.measure_ruby_column(col_items, i, true, para.after);
                    self.place_ruby_column_vertical(
                        &col_items[i],
                        &m,
                        container_style.font_size,
                        text_x,
                        box_w,
                        cursor_y,
                        inline_elem_bounds,
                    );
                    cursor_y += m.advance + after;
                    k += 1;
                }
                InlinePayload::ForcedBreak { elem_id, cluster } => {
                    let rect = Rect {
                        x: text_x,
                        y: snap_layout_unit(cursor_y),
                        width: box_w,
                        height: 0.,
                    };
                    if let Some(idx) = cluster {
                        if let Some(tc) = self.text_clusters.get_mut(elem_id) {
                            tc.rects[*idx].push(rect);
                        }
                    } else {
                        self.box_rects.insert(*elem_id, rect);
                    }
                    k += 1;
                }
                InlinePayload::Atomic { elem_id } => {
                    let a = self.atomic_boxes[elem_id];
                    let r = self.box_rects[elem_id];
                    let margin = self.style(*elem_id).margin;
                    // central 主基线：原子盒以合成的中央基线（外边距盒中线）对齐，背景覆盖整个行盒。
                    // 行的 central 基线距 over 侧（右）为 over 半行距 + 整数字体高的 central 升部
                    // （`FontMetrics::IntAscentInternal`：`Height() - Height() / 2`），换算到左侧即
                    // under 半行距 + `Height() / 2`（整数除法）。
                    // alphabetic 主基线：合成基线是外边距盒的 under 边（CSS Inline 3 §4.1），
                    // 侧转文字的 under 侧在 over 的对侧。
                    let desired_x = match alphabetic_baseline {
                        None => {
                            // 原子盒的 over 侧伸展对齐中央基线：一般取外边距盒中线，行内表格取自身首行
                            // 基线（见 `vertical_atomic_over`）。
                            let over = self.vertical_atomic_over(
                                *elem_id,
                                a.margin_width,
                                container_style.writing_mode,
                            );
                            col_x + half_leading + (font_box_width / 2.0).floor() + over
                                - a.margin_width
                                + margin[3]
                        }
                        Some(baseline) if over_is_right => baseline + margin[3],
                        Some(baseline) => baseline - a.margin_width + margin[3],
                    };
                    let (before, after) = justify_at(i);
                    cursor_y += before;
                    self.shift_subtree_x(*elem_id, desired_x - r.x);
                    self.shift_subtree_y(*elem_id, cursor_y + margin[0] - r.y);
                    cursor_y += a.margin_height + after;
                    k += 1;
                }
                InlinePayload::ListMarker { width } => {
                    let (before, after) = justify_at(i);
                    marker_slot = Some((cursor_y + before, *width));
                    cursor_y += before + width + after;
                    k += 1;
                }
            }
            if let Some(si) = single {
                cursor_y = self.vertical_inline_edges(
                    &col_items[si],
                    [pass_sides[1], 0],
                    cursor_y,
                    (text_x, box_w),
                    inline_elem_bounds,
                );
            }
        }
        self.vertical_alphabetic_baseline = saved_baseline;
        // 列内容在行内轴（y）上的结束位置，供 text-overflow 判断溢出。
        (cursor_y, marker_slot)
    }

    /// `sideways-lr`：行内轴自下而上。整个行内格式化上下文按自上而下排完后，把本次产生的
    /// 文字与装饰线、字素矩形和原子盒沿 y 轴镜像（`y' = sum − y`），等价于从底边起排；
    /// 字形的侧转方向随之变为逆时针（见 [`crate::writing_modes::sideways_linear`]）。
    pub(super) fn mirror_inline_axis(
        &mut self,
        paint_start: usize,
        sum: f64,
        before: &[(NodeId, Vec<usize>)],
        items: &[InlineItem],
    ) {
        self.display_items.mirror_y_from(paint_start, sum);
        for (node, lens) in before {
            // 按实际镜像记录行进方向。后续 CSS 变换若再次翻转 y 轴，两次翻转相消。
            self.caret_mirrors.entry(*node).or_default()[1] = true;
            if let Some(tc) = self.text_clusters.get_mut(node) {
                for (rects, &keep) in tc.rects.iter_mut().zip(lens.iter()) {
                    for r in rects.iter_mut().skip(keep) {
                        r.y = snap_layout_unit(sum - (r.y + r.height));
                    }
                }
            }
        }
        for it in items {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                let Some(r) = self.box_rects.get(&elem_id).copied() else {
                    continue;
                };
                let [mt, _, mb, _] = self.style(elem_id).margin;
                // 镜像外边距盒所占的槽位，物理外边距保持原侧。
                let new_y = sum - (r.y - mt) - r.height - mb;
                self.shift_subtree_y(elem_id, new_y - r.y);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_vertical_text_slice(
        &mut self,
        col_items: &[InlineItem],
        para: ParagraphContext<'_>,
        root_style: &ComputedStyle,
        indices: &[usize],
        col_neighbors: (Option<usize>, Option<usize>),
        rtl: bool,
        text_x: f64,
        box_w: f64,
        start_y: f64,
        trim_line_start: bool,
        compress_line_end: bool,
        justify_space: &[(f64, f64)],
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let justify_at = |i: usize| justify_space.get(i).copied().unwrap_or((0.0, 0.0));
        let emphasis_starts = self.emphasis_starts(col_items);
        let visual_items: Vec<usize> = if rtl {
            indices.iter().rev().copied().collect()
        } else {
            indices.to_vec()
        };
        let mut subruns = self.split_indexed_style_font_runs(col_items, indices, true);
        // RTL 视觉段：子段与段内字素簇都按视觉顺序（逻辑倒序）沿列摆放。
        if rtl {
            subruns.reverse();
        }
        let mut local_y = start_y;
        let col_text_x = text_x;
        let col_box_w = box_w;
        let mut prev_owner: Option<NodeId> = None;
        let pass_sides = vertical_pass_sides(root_style);
        let decor_neighbors = VerticalDecorNeighbors {
            visual_items: &visual_items,
            col_prev: col_neighbors.0,
            col_next: col_neighbors.1,
            pass_sides,
            justify_space,
        };

        for sub in subruns {
            let style = self.style(sub.owner_elem);
            let Some(font) = self.fonts.get(&sub.font_family) else {
                continue;
            };
            // 字号不同的行内盒：文字矩形按自身字体度量落在列主基线上。
            let (text_x, box_w) = self.vertical_text_box(style, root_style, col_text_x, col_box_w);
            let lang = self.dom.effective_lang(sub.owner_elem);
            let effective_font_size = self.subrun_effective_font_size(style, &sub.font_family);
            let first_li = sub.item_indices[0];
            let last_li = *sub.item_indices.last().expect("非空");
            // 视觉上先摆的项：跨元素取整与 `prev_owner` 按摆放顺序判断。
            let lead_li = if rtl { last_li } else { first_li };
            let shape_vert = sub.upright;
            let mut start_feature: Vec<rustybuzz::Feature> = Vec::new();
            if trim_line_start && first_li == 0 {
                start_feature.extend(cjk_spacing_layout::line_start_trim_feature(
                    &sub.text, shape_vert,
                ));
            }
            if compress_line_end && last_li + 1 == col_items.len() {
                start_feature.push(rustybuzz::Feature::new(
                    rustybuzz::ttf_parser::Tag::from_bytes(if shape_vert {
                        b"vhal"
                    } else {
                        b"halt"
                    }),
                    1,
                    sub.local_ranges.last().expect("非空").0..,
                ));
            }
            cjk_spacing_layout::push_kaiming_features(
                style,
                &sub.text,
                shape_vert,
                &mut start_feature,
            );
            // 子段只是整形单位；不能合并的边界两侧和行首尾仍靠段外前后文维持连写。
            let (before, after) = line_shape_context(col_items, first_li, last_li + 1, para);
            let mut shaped = style.font_emoji.shape_context(
                &sub.text,
                font,
                ShapeOptions {
                    font_size: effective_font_size,
                    font_weight: style.font_weight,
                    // 侧转文字按横排整形，RTL 段由 HarfBuzz 输出视觉顺序（Blink 按双向层级
                    // 决定整形方向）；直立文字恒自上而下整形，下面再倒成视觉顺序。
                    rtl: rtl && !shape_vert,
                    vertical: shape_vert,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: sub.upright
                        && cjk_spacing_layout::should_trim_adjacent_for_style(style),
                    prev_char: prev_line_char(col_items, first_li),
                    next_char: next_line_char(col_items, last_li + 1),
                    extra_features: start_feature.as_slice(),
                    font: self.font_context_for_style(style),
                },
                (None, &before, &after),
                Some(&self.face_pool),
            );
            cjk_spacing_layout::apply_kaiming_punctuation(
                style,
                &sub.text,
                font,
                effective_font_size,
                shape_vert,
                &mut shaped,
            );
            self.apply_text_autospace(
                &mut shaped,
                &sub,
                col_items,
                last_li + 1,
                shape_vert,
                rtl && !shape_vert,
            );
            if rtl && shape_vert {
                shaped.glyphs.reverse();
            }
            // 每项的前进量按逻辑顺序；RTL 段的字形是视觉顺序。
            let advs = distribute_glyph_advances(
                |pos| col_items[sub.item_indices[pos]].paint_owner(),
                &shaped.glyphs,
                &sub.local_ranges,
                rtl,
                shape_vert,
            );
            // 摆放顺序：RTL 段逻辑倒序。
            let placed: Vec<(usize, f64)> = if rtl {
                sub.item_indices.iter().copied().zip(advs).rev().collect()
            } else {
                sub.item_indices.iter().copied().zip(advs).collect()
            };
            // 不同 DOM 元素片段边界按 LayoutUnit 向上对齐，同一元素内保持浮点累计（对齐 Blink
            // NGTextFragment）。子段可以跨元素合并整形，所以边界可能落在子段内部：子段起点在此
            // 取整，内部边界由簇矩形循环与 `paint_vertical_run` 按同一规则取整。
            if prev_owner.is_some_and(|p| p != col_items[lead_li].owner_elem) {
                local_y = ceil_layout_unit(local_y);
            }
            // 两端对齐时每个字素簇按（前置，后置）扩展重设笔位置；没有扩展时沿用连续累进。
            // 逐簇原点与下面的簇矩形循环同一累进：跨元素边界先按 LayoutUnit 向上取整，再加前置扩展。
            // 行内盒的行内轴边缘（外边距、边框、内边距）同样打断连续累进。
            let justified = sub
                .item_indices
                .iter()
                .any(|&li| justify_at(li) != (0.0, 0.0) || !col_items[li].edges.is_empty());
            let origins: Option<Vec<f64>> = justified.then(|| {
                let mut origins = vec![0.0; col_items.len()];
                let mut y = local_y;
                let mut owner = prev_owner;
                for &(li, adv) in &placed {
                    let elem = col_items[li].owner_elem;
                    if owner.is_some_and(|p| p != elem) {
                        y = ceil_layout_unit(y);
                    }
                    owner = Some(elem);
                    let (before, after) = justify_at(li);
                    y += col_items[li].edge_width(pass_sides[0]);
                    origins[li] = y + before;
                    y += before + adv + after + col_items[li].edge_width(pass_sides[1]);
                }
                origins
            });
            self.paint_vertical_run_inner(
                col_items,
                &sub,
                &shaped,
                text_x + box_w / 2.0,
                local_y,
                origins.as_deref(),
                Some(&decor_neighbors),
            );
            for (li, adv) in placed {
                let it = &col_items[li];
                if prev_owner.is_some_and(|p| p != it.owner_elem) {
                    local_y = ceil_layout_unit(local_y);
                }
                prev_owner = Some(it.owner_elem);
                let (before, after) = justify_at(li);
                let adv = before + adv + after;
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = it.payload
                {
                    local_y = self.vertical_inline_edges(
                        it,
                        [pass_sides[0], 1],
                        local_y,
                        (text_x, box_w),
                        inline_elem_bounds,
                    );
                    let y0 = floor_layout_unit(local_y);
                    let y1 = ceil_layout_unit(local_y + adv);
                    let rect = Rect {
                        x: text_x,
                        y: y0,
                        width: box_w,
                        height: snap_layout_unit((y1 - y0).max(0.0)),
                    };
                    if emphasis_starts.get(li) == Some(&true) {
                        self.paint_emphasis(it, rect, true);
                    }
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                    // 光标的逻辑起止端：RTL 段的字素簇从行右（排版时的下边）开始、在行左结束。
                    let (caret_start, caret_end) = if rtl {
                        (local_y + adv, local_y)
                    } else {
                        (local_y, local_y + adv)
                    };
                    self.vertical_caret_start
                        .insert((text_node_id, cluster_idx), caret_start);
                    self.cluster_caret_end
                        .insert((text_node_id, cluster_idx), caret_end);
                    self.record_vertical_inline_bounds(
                        inline_elem_bounds,
                        it.owner_elem,
                        rect,
                        root_style,
                        col_text_x,
                        col_box_w,
                    );
                    local_y += adv;
                    local_y = self.vertical_inline_edges(
                        it,
                        [pass_sides[1], 0],
                        local_y,
                        (text_x, box_w),
                        inline_elem_bounds,
                    );
                }
            }
        }
        local_y
    }

    /// 记录竖排文本片段所属行内元素及其外层 `display: inline` 祖先的盒边界。
    fn record_vertical_inline_bounds(
        &self,
        bounds: &mut BTreeMap<NodeId, Rect>,
        owner: NodeId,
        rect: Rect,
        root_style: &ComputedStyle,
        col_text_x: f64,
        col_box_w: f64,
    ) {
        if self.style(owner).display != Display::Contents {
            record_inline_bound(bounds, owner, rect);
        }
        let mut cur = self.dom.node(owner).parent;
        while let Some(elem) = cur {
            let Some(style) = self.styles.get(&elem) else {
                break;
            };
            match style.display {
                Display::Inline => {
                    let (ax, aw) = self.vertical_text_box(style, root_style, col_text_x, col_box_w);
                    record_inline_bound(
                        bounds,
                        elem,
                        Rect {
                            x: ax,
                            y: rect.y,
                            width: aw,
                            height: rect.height,
                        },
                    );
                }
                Display::Contents => {}
                _ => break,
            }
            cur = self.dom.node(elem).parent;
        }
    }

    /// 计算竖排文本片段两端针对相邻兄弟专名号/书名号的内缩断口 `(top_inset, bottom_inset)`。
    ///
    /// 仅在 `Exact` 模式下，当本片段由内层行内元素自身发起 `underline` / `overline`、且上侧或下侧
    /// 紧邻片段（间距 `< 0.05 * font_size`，中间无空白字素）由另一个独立行内元素发起同类装饰
    /// 且不共享公共装饰祖先时，向内缩进 `(0.06 * font_size).min(span_len * 0.2)`。
    fn vertical_sibling_decor_insets(
        &self,
        items: &[InlineItem],
        first_li: usize,
        last_li: usize,
        span_len: f64,
        font_size: f64,
        neighbors: &VerticalDecorNeighbors<'_>,
    ) -> (f64, f64) {
        if crate::glyph_metrics::backend() != crate::glyph_metrics::GlyphMetricsBackend::Exact
            || span_len <= 0.0
            || font_size <= 0.0
        {
            return (0.0, 0.0);
        }
        let is_ws = |li: usize| {
            let it = &items[li];
            it.is_space() || it.shaped_text.chars().all(char::is_whitespace)
        };
        let collect_sources = |owner: NodeId| {
            let boxes = decoration_scope::decorating_boxes(self.dom, self.styles, owner, owner);
            let mut underline: Vec<(NodeId, bool)> = Vec::new();
            let mut overline: Vec<(NodeId, bool)> = Vec::new();
            for b in boxes {
                let s = self.style(b.source);
                let is_inline = matches!(s.display, Display::Inline | Display::Ruby);
                if s.text_underline {
                    underline.push((b.source, is_inline));
                }
                if s.text_overline {
                    overline.push((b.source, is_inline));
                }
            }
            (underline, overline)
        };
        let (cur_u, cur_o) = collect_sources(items[first_li].owner_elem);
        if !cur_u.iter().any(|&(_, inline)| inline) && !cur_o.iter().any(|&(_, inline)| inline) {
            return (0.0, 0.0);
        }
        let needs_gap_kind = |cur_list: &[(NodeId, bool)], adj_list: &[(NodeId, bool)]| -> bool {
            let has_cur_inline = cur_list.iter().any(|&(_, inline)| inline);
            let has_adj_inline = adj_list.iter().any(|&(_, inline)| inline);
            if !has_cur_inline || !has_adj_inline {
                return false;
            }
            !cur_list
                .iter()
                .any(|&(s, _)| adj_list.iter().any(|&(a, _)| a == s))
        };
        let justify_at = |li: usize| {
            neighbors
                .justify_space
                .get(li)
                .copied()
                .unwrap_or((0.0, 0.0))
        };
        let gap_between = |upper_li: usize, lower_li: usize| -> f64 {
            items[upper_li].edge_width(neighbors.pass_sides[1])
                + justify_at(upper_li).1
                + items[lower_li].edge_width(neighbors.pass_sides[0])
                + justify_at(lower_li).0
        };
        let inset = (0.06 * font_size).min(span_len * 0.2);

        let top_inset = if !is_ws(first_li) {
            let upper = neighbors
                .visual_items
                .iter()
                .position(|&li| li == first_li)
                .and_then(|pos| {
                    if pos > 0 {
                        Some(neighbors.visual_items[pos - 1])
                    } else {
                        neighbors.col_prev
                    }
                });
            if let Some(upper_li) = upper.filter(|&u| !is_ws(u)) {
                if gap_between(upper_li, first_li) < 0.05 * font_size {
                    let (adj_u, adj_o) = collect_sources(items[upper_li].owner_elem);
                    if needs_gap_kind(&cur_u, &adj_u) || needs_gap_kind(&cur_o, &adj_o) {
                        inset
                    } else {
                        0.0
                    }
                } else {
                    0.0
                }
            } else {
                0.0
            }
        } else {
            0.0
        };

        let bottom_inset = if !is_ws(last_li) {
            let lower = neighbors
                .visual_items
                .iter()
                .position(|&li| li == last_li)
                .and_then(|pos| {
                    if pos + 1 < neighbors.visual_items.len() {
                        Some(neighbors.visual_items[pos + 1])
                    } else {
                        neighbors.col_next
                    }
                });
            if let Some(lower_li) = lower.filter(|&l| !is_ws(l)) {
                if gap_between(last_li, lower_li) < 0.05 * font_size {
                    let (adj_u, adj_o) = collect_sources(items[lower_li].owner_elem);
                    if needs_gap_kind(&cur_u, &adj_u) || needs_gap_kind(&cur_o, &adj_o) {
                        inset
                    } else {
                        0.0
                    }
                } else {
                    0.0
                }
            } else {
                0.0
            }
        } else {
            0.0
        };

        (top_inset, bottom_inset)
    }

    /// 正文、基文和注音共享竖排字形原点。分散对齐的 ruby 在字素边界重设笔位置，
    /// 字素内仍按整形结果累进；侧转拉丁文字的坐标与轮廓同向旋转。
    ///
    /// `sub` 可以跨无边距的行内元素合并整形（`items` 为其下标所指的项）。整形只做一次，
    /// 绘制命令仍按各自文本节点拆开，颜色与变换取各自元素；没有 `origins` 时，跨进另一
    /// 元素的笔位置按 LayoutUnit 向上取整，与簇矩形的片段边界一致。
    pub(super) fn paint_vertical_run(
        &mut self,
        items: &[InlineItem],
        sub: &StyledFontSubrun,
        shaped: &crate::text::ShapedRun,
        center_x: f64,
        start: f64,
        origins: Option<&[f64]>,
    ) {
        self.paint_vertical_run_inner(items, sub, shaped, center_x, start, origins, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_vertical_run_inner(
        &mut self,
        items: &[InlineItem],
        sub: &StyledFontSubrun,
        shaped: &crate::text::ShapedRun,
        center_x: f64,
        start: f64,
        origins: Option<&[f64]>,
        neighbors: Option<&VerticalDecorNeighbors<'_>>,
    ) {
        let Some(font) = self.fonts.get(&sub.font_family) else {
            return;
        };
        let shape_vert = sub.upright;
        let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(shaped.glyphs.len());
        let mut abs_sizes: Vec<Option<f64>> = Vec::with_capacity(shaped.glyphs.len());
        let mut gy = start;
        let mut previous = None;
        let (over_is_right, baseline_x, size, font_weight) = {
            let style = self.style(sub.owner_elem);
            // 侧转字形上方朝右（顺时针）或朝左（sideways-lr 逆时针）。
            let over_is_right = crate::writing_modes::sideways_over_is_right(style);
            let baseline_x = if shape_vert {
                snap_layout_unit(center_x)
            } else if let Some(x) = self.vertical_alphabetic_baseline {
                // 列的主基线为 alphabetic：所有侧转文字坐落在 strut 的 alphabetic 基线上。
                snap_layout_unit(x)
            } else {
                // central 主基线：侧转文字按自身字体的升降部居中。
                let m = self.resolve_font_metrics(style);
                let half = (m.descent - m.ascent) / 2.0;
                snap_layout_unit(if over_is_right {
                    center_x + half
                } else {
                    center_x - half
                })
            };
            // TrueType 无 VORG 时，竖排原点由墨迹顶端和 vmtx 顶边距合成。
            // rustybuzz 使用默认字重的 glyf 边界，绘制时换成实例化字形的像素上界。
            // 仅替换这段边界，保留整形产生的边距、标点定位和前进量。
            let effective_font_size = self.subrun_effective_font_size(style, &sub.font_family);
            let size = crate::fonts::cached_font_size(effective_font_size);
            (over_is_right, baseline_x, size, style.font_weight)
        };
        // 蒙古文横向整形后侧转。用实际字体 Nirugu 的墨迹中线定位，不让回退字体的
        // ascender / descender 差异在同列造成中脊横移。缺字时保留通用基线。
        let nirugu = (!shape_vert
            && crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
            && sub
                .text
                .chars()
                .any(|c| matches!(c, '\u{1800}'..='\u{18AF}')))
        .then(|| {
            let face = font.ttf_face(font_weight)?;
            let ink = face.glyph_bounding_box(face.glyph_index('\u{180A}')?)?;
            Some(
                (f64::from(ink.y_min) + f64::from(ink.y_max)) * 0.5 * size
                    / f64::from(face.units_per_em()),
            )
        })
        .flatten();
        let baseline_x = nirugu.map_or(baseline_x, |dy| {
            center_x + if over_is_right { -dy } else { dy }
        });
        let vertical_face = (shape_vert && size > 0.0)
            .then(|| font.ttf_face(font_weight))
            .flatten()
            .filter(|face| face.tables().vmtx.is_some() && face.tables().vorg.is_none());
        // 生成的省略号（`overflow_layout`）没有行内项：归属容器本身，不画装饰线。
        let owner_of = |idx: Option<usize>| match idx {
            Some(i) => VerticalOwner {
                owner_elem: items[i].owner_elem,
                paint_owner: items[i].paint_owner(),
                decorated: true,
            },
            None => VerticalOwner {
                owner_elem: sub.owner_elem,
                paint_owner: sub.owner_elem,
                decorated: false,
            },
        };
        // 首个片段归属首个摆放的项：RTL 段的字形是视觉顺序（簇字节递减），从逻辑末项开始。
        let visual_reversed = shaped
            .glyphs
            .first()
            .zip(shaped.glyphs.last())
            .is_some_and(|(first, last)| first.cluster_byte > last.cluster_byte);
        let frag_visual_bounds = |cur: usize| -> (usize, usize) {
            let po = items[cur].paint_owner();
            let Some(pos) = sub.item_indices.iter().position(|&li| li == cur) else {
                return (cur, cur);
            };
            let mut lo = pos;
            while lo > 0 && items[sub.item_indices[lo - 1]].paint_owner() == po {
                lo -= 1;
            }
            let mut hi = pos;
            while hi + 1 < sub.item_indices.len()
                && items[sub.item_indices[hi + 1]].paint_owner() == po
            {
                hi += 1;
            }
            if visual_reversed {
                (sub.item_indices[hi], sub.item_indices[lo])
            } else {
                (sub.item_indices[lo], sub.item_indices[hi])
            }
        };
        let mut fragment = if visual_reversed {
            sub.item_indices.last().copied()
        } else {
            sub.item_indices.first().copied()
        };
        // 当前片段的装饰线覆盖的行内范围；分散对齐会重设笔位置，取片段内全部笔位的包络。
        let (mut pen_min, mut pen_max) = (start, start);
        // 与 `abs_glyphs` 平行：各字形所在字素簇的首字符，供墨迹避让按 skip-ink 取舍。
        let mut ink_chars: Vec<char> = Vec::with_capacity(shaped.glyphs.len());
        // 行内截断以 HarfBuzz 簇为单位：与 `abs_glyphs` 平行记录笔位、前进量与所属簇。
        let mut units: Vec<(f64, f64, usize)> = Vec::with_capacity(shaped.glyphs.len());
        for g in &shaped.glyphs {
            if previous != Some(g.cluster_byte) {
                let i = sub
                    .local_ranges
                    .partition_point(|&(_, end)| end <= g.cluster_byte);
                if let Some(&idx) = sub.item_indices.get(i) {
                    if let Some(cur) =
                        fragment.filter(|&cur| items[idx].paint_owner() != items[cur].paint_owner())
                    {
                        let frag_bottom = vertical_fragment_end(pen_min, pen_max);
                        let insets = neighbors.map_or((0.0, 0.0), |nb| {
                            let (first_li, last_li) = frag_visual_bounds(cur);
                            let frag_fs = self.subrun_effective_font_size(
                                self.style(items[cur].owner_elem),
                                &shaped.font_family,
                            );
                            self.vertical_sibling_decor_insets(
                                items,
                                first_li,
                                last_li,
                                (frag_bottom - pen_min).max(0.0),
                                frag_fs,
                                nb,
                            )
                        });
                        self.emit_vertical_glyphs(
                            owner_of(Some(cur)),
                            &shaped.font_family,
                            shape_vert,
                            baseline_x,
                            VerticalFragment {
                                center_x,
                                top: pen_min,
                                bottom: frag_bottom,
                                glyphs: std::mem::take(&mut abs_glyphs),
                                sizes: std::mem::take(&mut abs_sizes),
                                chars: std::mem::take(&mut ink_chars),
                                units: std::mem::take(&mut units),
                            },
                            insets,
                        );
                        if origins.is_none() && items[idx].owner_elem != items[cur].owner_elem {
                            gy = ceil_layout_unit(gy);
                        }
                        fragment = Some(idx);
                        (pen_min, pen_max) = (gy, gy);
                    }
                    if let Some(offsets) = origins {
                        gy = offsets[idx];
                    }
                }
                previous = Some(g.cluster_byte);
            }
            let adv = g.inline_advance(shape_vert);
            // 合成小型大写的字形按缩小后的字号计算竖排原点。
            let glyph_size = g.synthetic_size.unwrap_or(size);
            let vertical_origin = g.vertical_origin(vertical_face.as_ref(), glyph_size);
            abs_glyphs.push(PositionedGlyph {
                glyph_id: g.glyph_id,
                // 直立字形的横向偏移为半个水平 advance，可能紧邻设备像素相位边界。
                // 和纵向偏移一样保留整形精度，避免先按盒坐标取整。
                x: baseline_x
                    + if shape_vert {
                        g.x_offset
                    } else if over_is_right {
                        g.y_offset
                    } else {
                        -g.y_offset
                    },
                // 原点直到乘以 DPR 后才由绘制器落到像素；提前吸附到 1/64px
                // 会把接近半个物理像素的 vmtx 边距推过舍入边界。
                y: if shape_vert {
                    gy + vertical_origin
                } else {
                    gy + g.x_offset
                },
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            });
            abs_sizes.push(g.synthetic_size);
            ink_chars.push(
                sub.text
                    .get(g.cluster_byte..)
                    .and_then(|rest| rest.chars().next())
                    .unwrap_or(' '),
            );
            pen_min = pen_min.min(gy).min(gy + adv);
            pen_max = pen_max.max(gy).max(gy + adv);
            units.push((gy, adv, g.cluster_byte));
            gy += adv;
        }
        let frag_bottom = vertical_fragment_end(pen_min, pen_max);
        let insets = fragment.zip(neighbors).map_or((0.0, 0.0), |(cur, nb)| {
            let (first_li, last_li) = frag_visual_bounds(cur);
            let frag_fs = self
                .subrun_effective_font_size(self.style(items[cur].owner_elem), &shaped.font_family);
            self.vertical_sibling_decor_insets(
                items,
                first_li,
                last_li,
                (frag_bottom - pen_min).max(0.0),
                frag_fs,
                nb,
            )
        });
        self.emit_vertical_glyphs(
            owner_of(fragment),
            &shaped.font_family,
            shape_vert,
            baseline_x,
            VerticalFragment {
                center_x,
                top: pen_min,
                bottom: frag_bottom,
                glyphs: abs_glyphs,
                sizes: abs_sizes,
                chars: ink_chars,
                units,
            },
            insets,
        );
    }

    /// 竖排字形按实际文本节点归属绘制命令，颜色与变换取该节点所属元素的样式；
    /// 装饰线（含墨迹避让）同样按该元素的装饰盒与字体逐片段求出，包在字形前后。
    /// 合成小型大写的字形以缩小字号绘制，按字号拆成相邻的字形 run。
    fn emit_vertical_glyphs(
        &mut self,
        owner: VerticalOwner,
        family: &str,
        upright: bool,
        baseline_x: f64,
        fragment: VerticalFragment,
        decor_insets: (f64, f64),
    ) {
        let VerticalFragment {
            center_x,
            top,
            bottom,
            glyphs,
            sizes,
            chars,
            units,
        } = fragment;
        if glyphs.is_empty() {
            return;
        }
        let (decorations, runs, run_lens) = {
            let style = self.style(owner.owner_elem);
            let effective_font_size = self.subrun_effective_font_size(style, family);
            let ink: Vec<(PositionedGlyph, char)> = glyphs.iter().cloned().zip(chars).collect();
            let (top_inset, bottom_inset) = decor_insets;
            let decor_top = top + top_inset;
            let decor_bottom = (bottom - bottom_inset).max(decor_top);
            let decorations = if !owner.decorated {
                vertical_decoration::VerticalLines {
                    below: Vec::new(),
                    above: Vec::new(),
                }
            } else {
                self.vertical_decorations(&vertical_decoration::VerticalSpan {
                    owner: owner.owner_elem,
                    center_x,
                    top: decor_top,
                    bottom: decor_bottom,
                    glyphs: &ink,
                    sideways: !upright,
                    font_family: family,
                    size: effective_font_size,
                    weight: style.font_weight,
                })
            };
            let linear = self.glyph_transform(
                style,
                family,
                if upright {
                    IDENTITY
                } else {
                    crate::writing_modes::sideways_linear(style)
                },
            );
            let runs: Vec<(crate::frame::Linear, DisplayItem)> =
                crate::font_features::group_by_size(glyphs, &sizes, effective_font_size)
                    .into_iter()
                    .map(|(run_size, run_glyphs)| {
                        (
                            linear,
                            DisplayItem::GlyphRun {
                                font_family: family.to_owned(),
                                font_size: run_size,
                                font_weight: style.font_weight,
                                color: style.glyph_color(),
                                baseline_y: baseline_x,
                                glyphs: run_glyphs,
                                source: style.glyph_paint().source,
                            },
                        )
                    })
                    .collect();
            let run_lens: Vec<usize> = runs
                .iter()
                .map(|(_, run)| match run {
                    DisplayItem::GlyphRun { glyphs, .. } => glyphs.len(),
                    _ => 0,
                })
                .collect();
            (decorations, runs, run_lens)
        };
        if let Some(first) = self.push_vertical_decorated(owner.paint_owner, decorations, runs) {
            // 截断单元与字形 run 一一对应：按字号拆开的每个 run 各记自己那段。
            let mut start = 0;
            for (k, len) in run_lens.into_iter().enumerate() {
                self.note_glyph_units(first + k, &units[start..start + len]);
                start += len;
            }
        }
    }

    /// 视口固定层不参与文档初始滚动。文字命令可以挂在文本或元素节点上。
    pub(super) fn adjust_vertical_scroll_origin(&mut self, id: NodeId, dx: f64) {
        if self.dom.tag_name(id).is_some()
            && self.style(id).position == crate::style::Position::Fixed
        {
            return;
        }
        self.display_items.transform(id, 1., 1., dx, 0.);
        for &child in &self.dom.node(id).children {
            self.adjust_vertical_scroll_origin(child, dx);
        }
    }

    pub(super) fn place_vertical_text_combine(
        &mut self,
        item: &InlineItem,
        text_x: f64,
        box_w: f64,
        cur_y: f64,
        expansion: [f64; 2],
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let InlinePayload::TextCombine {
            elem_id,
            root,
            children,
        } = &item.payload
        else {
            return 0.0;
        };
        let style = self.style(*elem_id).clone();
        let em = style.font_size;
        let [before, extra] = expansion;
        let y0 = cur_y + before;
        let tcy_rect = Rect {
            x: text_x,
            y: cur_y,
            width: box_w,
            height: snap_layout_unit(em) + extra,
        };
        // 从文本段的父元素到声明纵中横的元素，每层行内盒都包含这个组合盒。
        let mut owner = *elem_id;
        loop {
            if self.style(owner).display != Display::Contents {
                record_inline_bound(inline_elem_bounds, owner, tcy_rect);
            }
            if owner == *root {
                break;
            }
            match self.dom.node(owner).parent {
                Some(parent) => owner = parent,
                None => break,
            }
        }

        if children.is_empty() {
            return em;
        }
        let lang = self.dom.effective_lang(*elem_id);
        // 没有生效的上、下划线时 Blink 允许两侧各多用 0.05em。
        let decorated = crate::style::has_text_combine_decoration(self.dom, self.styles, *elem_id);
        let limit = if decorated { em } else { em * 1.1 };

        // 按字素簇解析字体，若所有簇命中同一字体则走原有单字体整形，否则跨多字体联合压缩，
        // 避免数字/汉字等混排纵中横因单字体查找而出现缺字框。
        let mut child_fonts: Vec<Option<&crate::fonts::LoadedFont>> =
            Vec::with_capacity(children.len());
        for ch in children {
            let f = (!ch.shaped_text.is_empty())
                .then(|| {
                    self.style(ch.owner_elem).pick_cluster(
                        self.fonts,
                        &ch.shaped_text,
                        Some(&self.face_pool),
                    )
                })
                .flatten();
            child_fonts.push(f);
        }
        let Some(first_font) = child_fonts.iter().copied().flatten().next() else {
            return em;
        };
        let single_font = child_fonts
            .iter()
            .copied()
            .flatten()
            .all(|f| std::ptr::eq(f, first_font))
            && children
                .iter()
                .all(|ch| self.style(ch.owner_elem).font_emoji == style.font_emoji);

        let (segments, cluster_widths, total_width, scale_x, primary_font) = if single_font {
            let mut combined_text = String::new();
            let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(children.len());
            for ch in children {
                let s = combined_text.len();
                combined_text.push_str(&ch.shaped_text);
                let e = combined_text.len();
                ranges.push((s, e));
            }
            let font = first_font;
            let (comb, scale_x) = shape_combined_glyphs(
                &combined_text,
                &ranges,
                font,
                crate::ruby::CombinedStyle {
                    font_size: em,
                    font_weight: style.font_weight,
                    lang: lang.as_deref(),
                    limit,
                    emoji: style.font_emoji,
                },
            );
            (
                vec![crate::ruby::CombinedFontSegment {
                    font_family: font.family.clone(),
                    glyphs: comb.glyphs,
                }],
                comb.cluster_widths,
                comb.total_width,
                scale_x,
                font,
            )
        } else {
            struct GroupedRun<'b> {
                emoji: crate::font_features::css::EmojiPreference,
                font: &'b crate::fonts::LoadedFont,
                text: String,
                ranges: Vec<(usize, usize, usize)>,
            }
            let mut grouped: Vec<GroupedRun<'_>> = Vec::new();
            for (idx, (ch, font_opt)) in children.iter().zip(child_fonts.iter()).enumerate() {
                if ch.shaped_text.is_empty() {
                    continue;
                }
                let font = font_opt.unwrap_or(first_font);
                let emoji = self.style(ch.owner_elem).font_emoji;
                let merge = grouped
                    .last()
                    .is_some_and(|last| std::ptr::eq(last.font, font) && last.emoji == emoji);
                if merge {
                    let last = grouped.last_mut().expect("非空分段");
                    let s = last.text.len();
                    last.text.push_str(&ch.shaped_text);
                    last.ranges.push((idx, s, last.text.len()));
                } else {
                    let text = ch.shaped_text.clone();
                    let len = text.len();
                    grouped.push(GroupedRun {
                        emoji,
                        font,
                        text,
                        ranges: vec![(idx, 0, len)],
                    });
                }
            }
            let borrowed: Vec<crate::ruby::CombinedFontInput<'_>> = grouped
                .iter()
                .map(|g| crate::ruby::CombinedFontInput {
                    emoji: g.emoji,
                    font: g.font,
                    text: g.text.as_str(),
                    ranges: &g.ranges,
                })
                .collect();
            let (segs, widths, total, scale_x) = crate::ruby::shape_combined_multi_font(
                &borrowed,
                children.len(),
                em,
                style.font_weight,
                lang.as_deref(),
                limit,
            );
            (segs, widths, total, scale_x, first_font)
        };

        // 被压缩后以组合盒左缘和缩放后的偏移求字素起点，向下落在 LayoutUnit 网格上；
        // 宽度单独量化，避免左右边缘同时向外取整造成的重复误差。
        let compressed = total_width > em;
        let mut gx = text_x + (box_w - total_width) / 2.0;
        // 纵中横在 1em 组合盒中居中横排字体盒，再取字体自身的字母基线。
        let metrics = primary_font.metrics(em);
        // 行盒定位完成后，对横排文字原点吸附到 CSS 像素，再扣除组合盒内部半行距。
        let baseline_y = y0.round() + (em + metrics.ascent - metrics.descent) / 2.0;
        // 绘制时围绕组合盒起点缩放，内缩量先在未压缩的坐标系中落到布局网格，
        // 再随笔位置一起缩放。避免对每个缩放后的字形再单独取整。
        let inset = if scale_x < 1.0 {
            floor_layout_unit((box_w - total_width) / (2.0 * scale_x)) * scale_x
        } else {
            floor_layout_unit((box_w - ceil_layout_unit(total_width)) / 2.0)
        };
        let mut ggx = text_x + inset;
        let mut runs = Vec::with_capacity(segments.len());
        for seg in segments {
            let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(seg.glyphs.len());
            for g in &seg.glyphs {
                abs_glyphs.push(PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: ggx + g.x_offset,
                    y: snap_layout_unit(baseline_y - g.y_offset),
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                });
                ggx += g.x_advance;
            }
            if !abs_glyphs.is_empty() {
                runs.push((
                    self.glyph_transform(&style, &seg.font_family, [scale_x, 0., 0., 1.]),
                    DisplayItem::GlyphRun {
                        font_family: seg.font_family,
                        font_size: em,
                        font_weight: style.font_weight,
                        color: style.glyph_color(),
                        baseline_y,
                        glyphs: abs_glyphs,
                        source: style.glyph_paint().source,
                    },
                ));
            }
        }
        // 纵中横的装饰与着重号按竖排处理：线沿 1em 的组合盒延伸，
        // 着重号只画一个，居中于组合盒（Blink `TextCombinePainter`）。
        let decorations = self.vertical_decorations(&vertical_decoration::VerticalSpan {
            owner: *elem_id,
            center_x: text_x + box_w / 2.0,
            top: y0,
            bottom: y0 + em,
            glyphs: &[],
            sideways: false,
            font_family: &primary_font.family,
            size: em,
            weight: style.font_weight,
        });
        self.push_vertical_decorated(*elem_id, decorations, runs);
        if let Some(first) = children
            .iter()
            .find(|c| matches!(c.payload, InlinePayload::Text { .. }))
        {
            self.paint_emphasis(first, tcy_rect, true);
        }
        for (ch, w) in children.iter().zip(cluster_widths) {
            if let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = ch.payload
            {
                let (x0, width) = if compressed {
                    (floor_layout_unit(gx), snap_layout_unit(w))
                } else {
                    let left = floor_layout_unit(gx);
                    (left, ceil_layout_unit(gx + w) - left)
                };
                let rect = Rect {
                    x: x0,
                    y: y0,
                    width: width.max(0.0),
                    height: snap_layout_unit(em),
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                }
                gx += w;
            }
        }
        em
    }

    /// 在竖排台湾注音专列（CLREQ §3.4.2）中绘制单个注音主体字母或声调字素簇，并登记 `text_clusters` 矩形。
    fn emit_bopomofo_cluster(
        &mut self,
        item: &InlineItem,
        font_size: f64,
        slot_rect: Rect,
        is_tone: bool,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        if let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = item.payload
        {
            if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                tc.rects[cluster_idx].push(slot_rect);
            }
        }
        self.record_ruby_ancestors(
            item.owner_elem,
            slot_rect,
            slot_rect,
            None,
            inline_elem_bounds,
        );
        let style = self.style(item.owner_elem).clone();
        let Some(font) = style.pick_cluster(self.fonts, &item.shaped_text, Some(&self.face_pool))
        else {
            return;
        };
        let lang = self.dom.effective_lang(item.owner_elem);
        let shaped = style.font_emoji.shape_pooled(
            &item.shaped_text,
            font,
            ShapeOptions {
                font_size,
                font_weight: style.font_weight,
                rtl: false,
                vertical: true,
                lang: lang.as_deref(),
                letter_spacing: 0.0,
                word_spacing: 0.0,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
                font: crate::font_features::FontContext::new(&style, self.fonts),
            },
            &self.face_pool,
        );
        if shaped.glyphs.is_empty() {
            return;
        }
        let center_x = slot_rect.x + slot_rect.width * 0.5;
        let center_y = slot_rect.y + slot_rect.height * 0.5;
        let baseline_x = snap_layout_unit(center_x);
        let mut glyphs = Vec::with_capacity(shaped.glyphs.len());
        if is_tone && shaped.glyphs.len() == 1 {
            // 声调符号（ˊ/ˇ/ˋ/˙）在多数 CJK 字体中墨迹偏于字身顶部，按字形真实墨迹包围盒居中到槽位中心，
            // 并保持直立不旋转（避免 `ˊ` 旋转 90° 误成 `ˋ`）。
            let g = &shaped.glyphs[0];
            let placed = font.ttf_face(style.font_weight).and_then(|face| {
                let ink = face.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(g.glyph_id))?;
                let upem = f64::from(face.units_per_em());
                if upem <= 0.0 {
                    return None;
                }
                let scale = crate::fonts::cached_font_size(font_size) / upem;
                let ink_x = (f64::from(ink.x_min) + f64::from(ink.x_max)) * 0.5 * scale;
                let ink_y = (f64::from(ink.y_min) + f64::from(ink.y_max)) * 0.5 * scale;
                Some(PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: center_x - ink_x,
                    y: center_y + ink_y,
                    x_advance: 0.0,
                    y_advance: 0.0,
                })
            });
            if let Some(pg) = placed {
                glyphs.push(pg);
            }
        }
        if glyphs.is_empty() {
            let mut gy = slot_rect.y + (slot_rect.height - shaped.total_advance) * 0.5;
            for g in &shaped.glyphs {
                glyphs.push(PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: baseline_x + g.x_offset,
                    y: gy - g.y_offset,
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                });
                gy += g.inline_advance(true);
            }
        }
        let linear = self.glyph_transform(&style, &shaped.font_family, IDENTITY);
        self.display_items.push_linear(
            item.paint_owner(),
            linear,
            DisplayItem::GlyphRun {
                font_family: shaped.font_family,
                font_size,
                font_weight: style.font_weight,
                color: style.glyph_color(),
                baseline_y: baseline_x,
                glyphs,
                source: style.glyph_paint().source,
            },
        );
    }

    /// 竖排放置单条注音轨道（主 `<rt>` 或副 `<rtc>`，自动识别台湾直排注音符号 Bopomofo 专列与四声副列），
    /// 返回 `(轨道盒矩形, 该侧占用的横向厚度)`。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_vertical_annotation_track(
        &mut self,
        ann_id: NodeId,
        base_items: &[InlineItem],
        ann_items: &[InlineItem],
        ann_run: &RubyRun,
        base_font_size: f64,
        text_x: f64,
        box_w: f64,
        col_start_y: f64,
        col_size: f64,
        under: bool,
        same_side_shift: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (Rect, f64) {
        let ann_style = self.style(ann_id).clone();
        let ann_metrics = self.resolve_font_metrics(&ann_style);
        let vis = visible_ruby_text(ann_items);
        let rt_y0 = snap_layout_unit(col_start_y);
        let rt_y1 = snap_layout_unit(col_start_y + col_size);

        if let Some(syllable) = parse_vertical_bopomofo(base_items, vis) {
            let (base_rt_x, main_w) = vertical_rl_rt_horizontal_span(
                text_x,
                box_w,
                base_font_size,
                ann_style.font_size,
                ann_metrics,
                false,
                under,
            );
            let layout = crate::ruby::layout_bopomofo_vertical(
                &syllable,
                col_size,
                ann_style.font_size,
                main_w,
            );
            // 左侧（under）时整体 `[主列 | 声调副列]` 贴靠基文左侧，声调仍在主列右侧且绝不侵入基文。
            let main_x = if under {
                base_rt_x + main_w - same_side_shift - layout.total_width
            } else {
                base_rt_x + same_side_shift
            };
            let snapped_main_x = snap_layout_unit(main_x);
            let snapped_total_w = snap_layout_unit(layout.total_width);
            for (boundary, y) in [(ann_items.first(), rt_y0), (ann_items.last(), rt_y1)] {
                if let Some(InlineItem {
                    payload:
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            is_space: true,
                            ..
                        },
                    ..
                }) = boundary
                {
                    if let Some(tc) = self.text_clusters.get_mut(text_node_id) {
                        tc.rects[*cluster_idx].push(Rect {
                            x: snapped_main_x,
                            y,
                            width: snapped_total_w,
                            height: 0.0,
                        });
                    }
                }
            }
            for (&item_idx, &(y_off, h)) in syllable.letter_indices.iter().zip(&layout.letter_slots)
            {
                let slot_rect = Rect {
                    x: snapped_main_x,
                    y: snap_layout_unit(col_start_y + y_off),
                    width: snap_layout_unit(main_w),
                    height: snap_layout_unit(h),
                };
                self.emit_bopomofo_cluster(
                    &vis[item_idx],
                    layout.phonetic_font_size,
                    slot_rect,
                    false,
                    inline_elem_bounds,
                );
            }
            if let (Some(tone_idx), Some((y_off, h))) =
                (syllable.tone_index, layout.neutral_tone_slot)
            {
                let slot_rect = Rect {
                    x: snapped_main_x,
                    y: snap_layout_unit(col_start_y + y_off),
                    width: snap_layout_unit(main_w),
                    height: snap_layout_unit(h),
                };
                self.emit_bopomofo_cluster(
                    &vis[tone_idx],
                    layout.tone_font_size,
                    slot_rect,
                    true,
                    inline_elem_bounds,
                );
            }
            if let (Some(tone_idx), Some((x_off, w, y_off, h))) =
                (syllable.tone_index, layout.side_tone_slot)
            {
                let slot_rect = Rect {
                    x: snap_layout_unit(main_x + x_off),
                    y: snap_layout_unit(col_start_y + y_off),
                    width: snap_layout_unit(w),
                    height: snap_layout_unit(h),
                };
                self.emit_bopomofo_cluster(
                    &vis[tone_idx],
                    layout.tone_font_size,
                    slot_rect,
                    true,
                    inline_elem_bounds,
                );
            }
            let rect = Rect {
                x: snapped_main_x,
                y: rt_y0,
                width: snapped_total_w,
                height: snap_layout_unit(col_size),
            };
            record_inline_bound(inline_elem_bounds, ann_id, rect);
            self.record_annotation_extra_bounds(ann_id, rect, vis, inline_elem_bounds);
            return (rect, layout.total_width);
        }

        let (base_rt_x, raw_rt_w) = vertical_rl_rt_horizontal_span(
            text_x,
            box_w,
            base_font_size,
            ann_style.font_size,
            ann_metrics,
            ann_items.is_empty(),
            under,
        );
        let rt_x = snap_layout_unit(if under {
            base_rt_x - same_side_shift
        } else {
            base_rt_x + same_side_shift
        });
        let rt_w = snap_layout_unit(raw_rt_w);
        // 与横排相同：在 ruby 柱内断开时，注音断点处的空格在前列列尾与后列列首各有一个
        // 零高光标矩形。
        for (boundary, y) in [(ann_items.first(), rt_y0), (ann_items.last(), rt_y1)] {
            if let Some(InlineItem {
                payload:
                    InlinePayload::Text {
                        text_node_id,
                        cluster_idx,
                        is_space: true,
                        ..
                    },
                ..
            }) = boundary
            {
                if let Some(tc) = self.text_clusters.get_mut(text_node_id) {
                    tc.rects[*cluster_idx].push(Rect {
                        x: rt_x,
                        y,
                        width: rt_w,
                        height: 0.0,
                    });
                }
            }
        }
        self.place_ruby_run(
            vis,
            ann_run,
            col_start_y,
            rt_x + rt_w / 2.0,
            true,
            inline_elem_bounds,
        );
        // 拆成多列的 `<rt>` 跨列合并包围盒（`getBoundingClientRect`），未拆分时即本列矩形。
        let rect = Rect {
            x: rt_x,
            y: rt_y0,
            width: rt_w,
            height: snap_layout_unit(col_size),
        };
        record_inline_bound(inline_elem_bounds, ann_id, rect);
        self.record_annotation_extra_bounds(ann_id, rect, vis, inline_elem_bounds);
        let thickness = if vis.is_empty() { 0.0 } else { rt_w };
        (rect, thickness)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_ruby_column_vertical(
        &mut self,
        item: &InlineItem,
        m: &MeasuredRuby,
        base_font_size: f64,
        text_x: f64,
        box_w: f64,
        cursor_y: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            rt_elem,
            rt_items,
            rtc_elem,
            rtc_items,
            ..
        } = &item.payload
        else {
            return;
        };

        let col_start_y = cursor_y - m.start_overhang;
        let base_center_x = text_x + box_w / 2.0;
        // 同一 ruby 在本列内的基文共享绘制起点。登记局部偏移，待父块最终定位后
        // 只吸附一次，保留各段内部的探出和均分间距。rt 仍在独立的注音行。
        let base_origin = inline_elem_bounds
            .get(ruby_elem)
            .filter(|rect| rect.x == text_x)
            .map_or(cursor_y, |rect| rect.y);
        let first_run = self.display_items.len();
        let (_, base_origins) = self.place_ruby_run_with_origins(
            base_items,
            &m.base,
            col_start_y,
            base_center_x,
            true,
            inline_elem_bounds,
        );
        self.display_items
            .record_vertical_column(first_run, base_origin);
        let (ruby_start, ruby_size) = self.ruby_inline_span(*ruby_elem, cursor_y, m);
        let ruby_rect = Rect {
            x: text_x,
            y: snap_layout_unit(ruby_start),
            width: box_w,
            height: snap_layout_unit(ruby_size),
        };
        record_inline_bound(inline_elem_bounds, *ruby_elem, ruby_rect);

        let (rt_under, rtc_side) = self.ruby_annotation_sides(*ruby_elem, *rt_elem, *rtc_elem);
        let mut over_shift = 0.0_f64;
        let mut under_shift = 0.0_f64;

        let mut rt_rect = None;
        let mut rt_thickness = 0.0_f64;
        if let Some(rt_id) = rt_elem {
            let (rect, thick) = self.place_vertical_annotation_track(
                *rt_id,
                base_items,
                rt_items,
                &m.rt,
                base_font_size,
                text_x,
                box_w,
                col_start_y,
                m.col_size,
                rt_under,
                0.0,
                inline_elem_bounds,
            );
            rt_rect = Some(rect);
            rt_thickness = thick;
            if rt_under {
                under_shift += thick;
            } else {
                over_shift += thick;
            }
        }

        let mut rtc_rect = None;
        if let (Some(rtc_id), Some((rtc_under, stacked_same_side))) = (rtc_elem, rtc_side) {
            let same_side_shift = if stacked_same_side { rt_thickness } else { 0.0 };
            let (rect, thick) = self.place_vertical_annotation_track(
                *rtc_id,
                base_items,
                rtc_items,
                &m.rtc,
                base_font_size,
                text_x,
                box_w,
                col_start_y,
                m.col_size,
                rtc_under,
                same_side_shift,
                inline_elem_bounds,
            );
            rtc_rect = Some(rect);
            if rtc_under {
                under_shift += thick;
            } else {
                over_shift += thick;
            }
        }

        // JLREQ §3.3.8：为竖排基文绘制着重号，与同侧注音（含注音符号副列与 `<rtc>`）自动分层避让。
        self.paint_ruby_emphasis(
            base_items,
            &m.base,
            &base_origins,
            base_center_x,
            true,
            over_shift,
            under_shift,
        );

        if let Some(parent) = self.dom.node(*ruby_elem).parent {
            self.record_ruby_ancestors(
                parent,
                ruby_rect,
                self.ruby_descendant_rect(*ruby_elem, ruby_rect, rt_rect, rtc_rect),
                None,
                inline_elem_bounds,
            );
        }
    }
}
