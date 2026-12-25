//! 横排注音行与分栏定位。
use super::*;

impl<'a> LayoutContext<'a> {
    /// 注音行的正文、控制项、原子盒与柱共用普通行的祖先边框计算。柱自身
    /// 的几何由基文和注音决定，挂在柱项上的边属于包裹它的行内祖先。
    fn record_ruby_line_edges(
        &self,
        bounds: &mut BTreeMap<NodeId, Rect>,
        item: &InlineItem,
        container: NodeId,
        range: [f64; 2],
        geom: LineGeom,
    ) {
        if item.edges.is_empty() {
            return;
        }
        let owner = if matches!(item.payload, InlinePayload::RubyColumn { .. }) {
            self.box_parent(item.owner_elem).unwrap_or(container)
        } else {
            item.owner_elem
        };
        self.record_inline_ancestors(bounds, owner, container, range, geom, &item.edges);
    }

    /// 排布包含 `<ruby>` 列的水平行（依次处理普通文本片段、原子盒、盒边与 Ruby 列，支持 overhang 与连字符）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_single_line_with_ruby(
        &mut self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        origin_x: f64,
        geom: LineGeom,
        max_width: f64,
        is_last_line: bool,
        trim_start: bool,
        hyphen_owner: Option<NodeId>,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        let relocated = line_items
            .iter()
            .any(|item| !item.edges.is_empty())
            .then(|| {
                let order = self.line_visual_runs(line_items, container_id, container_style);
                self.edges_at_visual_extremes(line_items, &order, container_id)
            })
            .flatten();
        let line_items = relocated.as_deref().unwrap_or(line_items);
        let mut line_width = self.measure_line_inline_size_at(line_items, false, para, trim_start);
        let tab_distances = self.line_tab_distances(line_items, para, trim_start);
        let hyphen = hyphen_owner.map(|owner| (owner, self.shaped_hyphen(owner)));
        if let Some((_, runs)) = &hyphen {
            line_width += ceil_layout_unit(runs.iter().map(|r| r.total_advance).sum::<f64>());
        }
        // 复合柱参与整行调整，柱内字形和注音仍在各自的轨道上独立对齐。
        let exact =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
        let (first, end, body_start, body_end) = if exact {
            self.horizontal_hanging(
                container_id,
                container_style,
                line_items,
                para,
                origin_x,
                max_width,
                line_width,
                is_last_line,
                trim_start,
                hyphen.is_some(),
                |i| {
                    self.shape_ruby_run_with_trim(&line_items[i..=i], false, trim_start && i == 0)
                        .advances[0]
                },
            )
        } else {
            (0., 0., 0, line_items.len())
        };
        self.last_line_hung_inline = first + end;
        line_width = (line_width - first - end).max(0.);
        let align = if exact && is_last_line {
            container_style
                .text_align_last
                .unwrap_or(container_style.text_align)
        } else {
            container_style.text_align
        };
        let justify = exact
            && align == TextAlign::Justify
            && (!is_last_line || container_style.text_align_last.is_some());
        let spacing = self
            .compression_plan(line_items, container_style, line_width - max_width)
            .unwrap_or_else(|| {
                let slots = if justify && max_width.is_finite() && max_width > line_width {
                    let mut slots = self
                        .justification_slots(&line_items[body_start..body_end], hyphen.is_some());
                    for slot in &mut slots {
                        slot.unit = slot.unit.saturating_add(body_start);
                    }
                    slots
                } else {
                    Vec::new()
                };
                cjk_spacing_layout::spread_justification(
                    &slots,
                    max_width - line_width,
                    line_items.len(),
                    container_style.font_size,
                    &|i| i,
                )
            });
        line_width += spacing.iter().map(|(a, b)| a + b).sum::<f64>();
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            line_width,
            align,
            container_style.direction,
        ) - if container_style.direction == Direction::Rtl {
            end
        } else {
            first
        };

        let mut cursor_x = start_x;
        let mut i: usize = 0;
        while i < line_items.len() {
            if tab_stops::is_preserved_tab(&line_items[i]) {
                cursor_x += line_items[i].edge_width(3);
                // 制表符独立成项，按制表位前进，不绘制字形。
                let run = RubyRun {
                    advances: vec![ceil_layout_unit(tab_distances[i])],
                    ..Default::default()
                };
                let end = self.place_ruby_run(
                    &line_items[i..i + 1],
                    &run,
                    cursor_x,
                    geom.baseline,
                    false,
                    inline_elem_bounds,
                );
                let item = &line_items[i];
                self.record_ruby_line_edges(
                    inline_elem_bounds,
                    item,
                    container_id,
                    [cursor_x, end],
                    geom,
                );
                cursor_x = ceil_layout_unit(end) + item.edge_width(1);
                i += 1;
                continue;
            }
            match &line_items[i].payload {
                InlinePayload::Text { .. } => {
                    // 盒边改变相邻正文的起笔位置，必须在这一处推进，不能等到整段文字排完才合计。
                    let start = i;
                    i += 1;
                    while i < line_items.len()
                        && line_items[i].is_plain_text()
                        && !tab_stops::is_preserved_tab(&line_items[i])
                        && line_items[i - 1].edge_width(1) == 0.
                        && line_items[i].edge_width(3) == 0.
                    {
                        i += 1;
                    }
                    let slice = &line_items[start..i];
                    cursor_x += slice[0].edge_width(3);
                    let mut run =
                        self.shape_ruby_run_with_trim(slice, false, trim_start && start == 0);
                    for (k, &(before, after)) in spacing[start..i].iter().enumerate() {
                        if k == 0 {
                            cursor_x += before;
                        } else {
                            run.advances[k - 1] += before;
                        }
                        run.advances[k] += after;
                    }
                    let (end, origins) = self.place_ruby_run_on_line(
                        slice,
                        &run,
                        cursor_x,
                        geom.baseline,
                        Some(geom.top),
                        false,
                        inline_elem_bounds,
                    );
                    self.paint_ruby_emphasis(slice, &run, &origins, geom.baseline, false, 0.0, 0.0);
                    for (k, item) in slice
                        .iter()
                        .enumerate()
                        .filter(|(_, it)| !it.edges.is_empty())
                    {
                        let x = origins[k];
                        self.record_ruby_line_edges(
                            inline_elem_bounds,
                            item,
                            container_id,
                            [x, x + run.advances[k]],
                            geom,
                        );
                    }
                    cursor_x = ceil_layout_unit(end) + slice[slice.len() - 1].edge_width(1);
                }
                InlinePayload::RubyColumn { .. } => {
                    cursor_x += line_items[i].edge_width(3) + spacing[i].0;
                    let m = self.measure_ruby_column(line_items, i, false, para.after);
                    let metrics = self.resolve_font_metrics(self.style(line_items[i].owner_elem));
                    self.place_ruby_column_horizontal(
                        &line_items[i],
                        &m,
                        cursor_x,
                        geom,
                        metrics,
                        inline_elem_bounds,
                    );
                    let item = &line_items[i];
                    self.record_ruby_line_edges(
                        inline_elem_bounds,
                        item,
                        container_id,
                        [cursor_x, cursor_x + m.advance],
                        geom,
                    );
                    cursor_x =
                        snap_layout_unit(cursor_x + m.advance + item.edge_width(1) + spacing[i].1);
                    i += 1;
                }
                InlinePayload::ListMarker { width } => {
                    cursor_x = snap_layout_unit(cursor_x + *width);
                    i += 1;
                }
                InlinePayload::ForcedBreak { .. } => {
                    let item = &line_items[i];
                    cursor_x += item.edge_width(3);
                    self.place_horizontal_break(
                        line_items,
                        i,
                        container_id,
                        container_style,
                        geom,
                        cursor_x,
                    );
                    self.record_ruby_line_edges(
                        inline_elem_bounds,
                        item,
                        container_id,
                        [cursor_x; 2],
                        geom,
                    );
                    cursor_x += item.edge_width(1);
                    i += 1;
                }
                InlinePayload::Atomic { elem_id } => {
                    cursor_x += line_items[i].edge_width(3) + spacing[i].0;
                    if let Some(atom) = self.placing_atomic(elem_id) {
                        let s = self.style(*elem_id);
                        let m = self.resolved_margin(*elem_id);
                        let item_x = cursor_x + m[3];
                        let item_y = if s.align_top {
                            geom.top + m[0]
                        } else if s.align_bottom {
                            geom.bottom - atom.margin_height + m[0]
                        } else {
                            let owner = self.dom.node(*elem_id).parent.unwrap_or(container_id);
                            let shift = self.inline_shift(owner, container_id, None);
                            geom.baseline - atom.baseline - shift + m[0]
                        };
                        if let Some(&r) = self.box_rects.get(elem_id) {
                            let dx = item_x - r.x;
                            let dy = item_y - r.y;
                            if dx.abs() > 1e-9 {
                                self.shift_subtree_x(*elem_id, dx);
                            }
                            if dy.abs() > 1e-9 {
                                self.shift_subtree_y(*elem_id, dy);
                            }
                        }
                        let item = &line_items[i];
                        self.record_ruby_line_edges(
                            inline_elem_bounds,
                            item,
                            container_id,
                            [cursor_x, cursor_x + atom.margin_width],
                            geom,
                        );
                        cursor_x = snap_layout_unit(
                            cursor_x
                                + atom.margin_width
                                + line_items[i].edge_width(1)
                                + spacing[i].1,
                        );
                    }
                    i += 1;
                }
                InlinePayload::TextCombine { .. } => {
                    i += 1;
                }
            }
        }
        if let Some((owner, runs)) = hyphen {
            let style = self.style(owner).clone();
            for run in runs {
                let mut pen = cursor_x;
                let mut glyphs = Vec::with_capacity(run.glyphs.len());
                for g in &run.glyphs {
                    glyphs.push(PositionedGlyph {
                        glyph_id: g.glyph_id,
                        x: pen + g.x_offset,
                        y: geom.baseline - g.y_offset,
                        x_advance: g.x_advance,
                        y_advance: g.y_advance,
                    });
                    pen += g.inline_advance(false);
                }
                if !glyphs.is_empty() {
                    let paint_start = self.display_items.len();
                    let eff_size = self.subrun_effective_font_size(&style, &run.font_family);
                    let linear = self.glyph_transform(&style, &run.font_family, IDENTITY);
                    self.display_items.push_linear(
                        owner,
                        linear,
                        DisplayItem::GlyphRun {
                            font_family: run.font_family,
                            font_size: eff_size,
                            font_weight: style.font_weight,
                            color: style.glyph_color(),
                            baseline_y: geom.baseline,
                            glyphs,
                            source: style.glyph_paint().source,
                        },
                    );
                    self.display_items
                        .record_horizontal(paint_start, geom.baseline - geom.top);
                }
                cursor_x = ceil_layout_unit(cursor_x + run.total_advance);
            }
        }
        (start_x, cursor_x)
    }

    /// `<ruby>` 在本柱内的行内起点与尺寸（`cursor` 为扣除探出前的柱起点）。
    ///
    /// Blink 只在需要时为行内盒生成盒片段；被裁剪（culled）的行内盒的 `getClientRects`
    /// 是其后代片段的并集，注音不在其中，于是取基文片段（含均分内缩、探出后的位置）。
    /// 有盒片段时，起止由首尾 `RubyLinePlaceholder` 的探出边距决定，即扣除首尾探出量。
    pub(super) fn ruby_inline_span(
        &self,
        ruby: NodeId,
        cursor: f64,
        m: &MeasuredRuby,
    ) -> (f64, f64) {
        if m.base.advances.is_empty() || self.inline_has_box_fragment(ruby) {
            (cursor, m.advance)
        } else {
            (
                cursor - m.start_overhang,
                m.base.advances.iter().sum::<f64>(),
            )
        }
    }

    /// 行内盒（`<ruby>` 与包着它的 `<span>` 等）是否生成自己的盒片段，对齐 Blink
    /// `LayoutInline::ComputeInitialShouldCreateBoxFragment` 与
    /// `InlineItemsBuilder::BoxInfo::ShouldCreateBoxFragmentForChild`：自身有背景、边框、
    /// 内外边距或定位 / 变换时生成；子行内盒（`rt`、`rb`、`ruby` 等）有外边距、`vertical-align`
    /// 不是 `baseline`、或字体高度（主字体 ascent + descent）与父盒不同时，父盒同样生成；
    /// 直接含原子行内盒时也生成。默认样式下 `rt` 是 50% 字号，字体高度不同，所以 ruby 通常
    /// 都有盒片段；`rt { font-size: 100% }` 且字体相同的 ruby 被裁剪。
    pub(super) fn inline_has_box_fragment(&self, elem: NodeId) -> bool {
        let style = self.style(elem);
        let any = |v: &[f64; 4]| v.iter().any(|x| *x != 0.0);
        if style.background_color[3] != 0
            || any(&style.border_width)
            || any(&style.padding)
            || any(&style.margin)
            || style.position != crate::style::Position::Static
            || !style.transforms.is_empty()
        {
            return true;
        }
        let height = |s: &ComputedStyle| {
            let metrics = self.resolve_font_metrics(s);
            (metrics.ascent, metrics.descent)
        };
        let own = height(style);
        self.dom.node(elem).children.iter().any(|&child| {
            if self.dom.tag_name(child).is_none() || self.is_out_of_flow(child) {
                return false;
            }
            let cs = self.style(child);
            match cs.display {
                Display::None | Display::Contents => false,
                Display::Inline | Display::Ruby | Display::RubyText => {
                    let shifted = cs.baseline_shift != 0.0
                        || cs.align_middle
                        || cs.align_top
                        || cs.align_bottom
                        || cs.align_text_bottom;
                    any(&cs.margin) || shifted || height(cs) != own
                }
                _ => true,
            }
        })
    }

    /// 把 ruby 柱登记到外层行内盒，向上到最近的非行内祖先为止。
    ///
    /// 有盒片段的祖先取自身字体高度、行内跨度同 `rect`（`<ruby>` 的矩形）。被裁剪的祖先按
    /// Blink `LayoutInline::QuadsForSelfInternal` 取其后代片段的并集
    /// （`InlineCursor::CulledInlineTraversal`）：子行内盒有盒片段时取该片段，被裁剪时再下探到
    /// 孙辈，所以被裁剪的 ruby 的注音片段也在其中。只有 `<ruby>` 自己排除子 `<rt>`
    /// （`IsInChildRubyText`），`descendants` 为这一层的后代片段并集。
    pub(super) fn record_ruby_ancestors(
        &self,
        owner: NodeId,
        rect: Rect,
        descendants: Rect,
        baseline: Option<f64>,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let mut contribution = descendants;
        let mut node = Some(owner);
        while let Some(id) = node {
            match self.style(id).display {
                Display::Inline => {
                    if self.inline_has_box_fragment(id) {
                        contribution = if let Some(y) = baseline {
                            let metrics = self.resolve_font_metrics(self.style(id));
                            Rect {
                                y: y - metrics.ascent,
                                height: metrics.line_height_normal,
                                ..rect
                            }
                        } else {
                            rect
                        };
                    }
                    record_inline_bound(bounds, id, contribution);
                }
                Display::Contents => {}
                _ => break,
            }
            node = self.dom.node(id).parent;
        }
    }

    /// 横排以字母基线、竖排以中央基线为原点。首字形的内缩不应改变首字素的选择范围。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_ruby_run(
        &mut self,
        items: &[InlineItem],
        run: &RubyRun,
        start: f64,
        baseline: f64,
        vertical: bool,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        self.place_ruby_run_with_origins(items, run, start, baseline, vertical, bounds)
            .0
    }

    /// 同 [`Self::place_ruby_run`]，同时返回各字素簇实际字形起笔原点，供基文着重号精确定位。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_ruby_run_with_origins(
        &mut self,
        items: &[InlineItem],
        run: &RubyRun,
        start: f64,
        baseline: f64,
        vertical: bool,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, Vec<f64>) {
        self.place_ruby_run_on_line(items, run, start, baseline, None, vertical, bounds)
    }

    #[allow(clippy::too_many_arguments)]
    fn place_ruby_run_on_line(
        &mut self,
        items: &[InlineItem],
        run: &RubyRun,
        start: f64,
        baseline: f64,
        line_top: Option<f64>,
        vertical: bool,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, Vec<f64>) {
        let mut pen = start;
        let mut origins = Vec::with_capacity(items.len());
        for (i, it) in items[..run.advances.len()].iter().enumerate() {
            // 相邻行内盒可以联合整形（保留字偶距），但 Blink 每个文本项的布局宽度是
            // `SnappedWidth()`（LayoutUnit 上取整），下一个文本节点从取整后的边缘起排，
            // 绘制也从这个边缘起笔。
            if !vertical && i > 0 && items[i - 1].paint_owner() != it.paint_owner() {
                pen = ceil_layout_unit(pen);
            }
            origins.push(pen + if i == 0 { run.inset } else { 0.0 });
            let a = floor_layout_unit(pen);
            pen += run.advances[i];
            let width = ceil_layout_unit(pen) - a;
            if let InlinePayload::Atomic { elem_id } = it.payload {
                // 基文里的原子盒：首项的对齐内缩在盒前（Blink `ApplyLeftAndRightExpansion`），
                // 外边距盒的基线落在基文基线上；所属行内盒按字体高度覆盖该项的行内跨度。
                if let Some(atom) = self.placing_atomic(&elem_id).filter(|_| !vertical) {
                    self.shift_subtree_x(elem_id, origins[i]);
                    self.shift_subtree_y(elem_id, baseline - atom.baseline);
                    let metrics = self.resolve_font_metrics(self.style(it.owner_elem));
                    let rect = Rect {
                        x: a,
                        y: baseline - metrics.ascent,
                        width,
                        height: metrics.line_height_normal,
                    };
                    self.record_ruby_ancestors(it.owner_elem, rect, rect, Some(baseline), bounds);
                }
                continue;
            }
            let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = it.payload
            else {
                continue;
            };
            let metrics = self.resolve_font_metrics(self.style(it.owner_elem));
            let height = metrics.line_height_normal;
            let rect = if vertical {
                Rect {
                    x: baseline - height / 2.0,
                    y: a,
                    width: height,
                    height: width,
                }
            } else {
                Rect {
                    x: a,
                    y: baseline - metrics.ascent,
                    width,
                    height,
                }
            };
            if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                tc.rects[cluster_idx].push(rect);
            }
            self.record_ruby_ancestors(
                it.owner_elem,
                rect,
                rect,
                (!vertical).then_some(baseline),
                bounds,
            );
        }

        for (sub, shaped) in &run.shaped {
            if vertical {
                self.paint_vertical_run(items, sub, shaped, baseline, start, Some(&origins));
                continue;
            }
            let mut glyphs = Vec::with_capacity(shaped.glyphs.len());
            let mut previous = None;
            let mut fragment = &items[sub.item_indices[0]];
            let mut active_font_size = self
                .subrun_effective_font_size(self.style(fragment.owner_elem), &shaped.font_family);
            let mut origin = start;
            for g in &shaped.glyphs {
                if previous != Some(g.cluster_byte) {
                    let i = sub
                        .local_ranges
                        .partition_point(|&(_, end)| end <= g.cluster_byte);
                    if let Some(&idx) = sub.item_indices.get(i) {
                        let next_item = &items[idx];
                        let next_base = self.subrun_effective_font_size(
                            self.style(next_item.owner_elem),
                            &shaped.font_family,
                        );
                        let next_size = g.synthetic_size.unwrap_or(next_base);
                        if fragment.paint_owner() != next_item.paint_owner()
                            || (next_size - active_font_size).abs() > 1e-6
                        {
                            self.emit_ruby_glyphs(
                                fragment,
                                &shaped.font_family,
                                active_font_size,
                                baseline,
                                line_top,
                                std::mem::take(&mut glyphs),
                            );
                            fragment = next_item;
                            active_font_size = next_size;
                        }
                        origin = origins[idx];
                    }
                    previous = Some(g.cluster_byte);
                } else if let Some(sz) = g.synthetic_size {
                    if (sz - active_font_size).abs() > 1e-6 {
                        self.emit_ruby_glyphs(
                            fragment,
                            &shaped.font_family,
                            active_font_size,
                            baseline,
                            line_top,
                            std::mem::take(&mut glyphs),
                        );
                        active_font_size = sz;
                    }
                }
                // 字素簇矩形按 LayoutUnit 量化，字形原点仍须保留整形器的分数精度。
                // 在乘设备像素比之前取整会让字形落到错误的子像素相位。
                glyphs.push(PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: origin + g.x_offset,
                    y: baseline - g.y_offset,
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                });
                origin += g.inline_advance(false);
            }
            self.emit_ruby_glyphs(
                fragment,
                &shaped.font_family,
                active_font_size,
                baseline,
                line_top,
                glyphs,
            );
        }
        (pen, origins)
    }

    /// 按 `RubyRun` 的字形起笔原点与自然前进宽度，为每个带有 `text-emphasis` 的基文或普通文本字素簇
    /// 绘制着重号（JLREQ §3.3.8）；当同侧存在非空注音层时，按 `over_shift` / `under_shift` 向外避让。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_ruby_emphasis(
        &mut self,
        items: &[InlineItem],
        run: &RubyRun,
        origins: &[f64],
        baseline: f64,
        vertical: bool,
        over_shift: f64,
        under_shift: f64,
    ) {
        if !items
            .iter()
            .any(|it| it.is_plain_text() && self.style(it.owner_elem).emphasis_mark().is_some())
        {
            return;
        }
        // 由整形结果还原每个字素簇的自然前进宽度，避免 space-around 均分空隙带偏着重号中心。
        let mut nat_advs = vec![0.0_f64; items.len()];
        for (sub, shaped) in &run.shaped {
            let shape_vert = vertical && sub.upright;
            let advs = distribute_glyph_advances(
                |pos| items[sub.item_indices[pos]].paint_owner(),
                &shaped.glyphs,
                &sub.local_ranges,
                false,
                shape_vert,
            );
            for (&li, adv) in sub.item_indices.iter().zip(advs) {
                if li < nat_advs.len() {
                    nat_advs[li] = adv;
                }
            }
        }
        let emphasis_starts = self.emphasis_starts(items);
        for (i, it) in items.iter().enumerate().take(origins.len()) {
            if !it.is_plain_text() {
                continue;
            }
            let style = self.style(it.owner_elem);
            if style.emphasis_mark().is_none() {
                continue;
            }
            let under = if vertical {
                style.emphasis_left
            } else {
                style.emphasis_under
            };
            let shift = if under { under_shift } else { over_shift };
            let metrics = self.resolve_font_metrics(style);
            let box_cross = metrics.line_height_normal;
            let nat = if nat_advs[i] > 0.0 {
                nat_advs[i]
            } else {
                run.advances.get(i).copied().unwrap_or(0.0)
            };
            let rect = if vertical {
                Rect {
                    x: baseline - box_cross / 2.0,
                    y: origins[i],
                    width: box_cross,
                    height: nat,
                }
            } else {
                Rect {
                    x: origins[i],
                    y: baseline - metrics.ascent,
                    width: nat,
                    height: box_cross,
                }
            };
            if emphasis_starts.get(i) == Some(&true) {
                self.paint_emphasis_with_offset(it, rect, vertical, shift);
            }
        }
    }

    /// 记录注音轨道的父 `<rtc>` 盒以及合并复合柱内次级 `<rt>` 元素的盒边界。
    pub(super) fn record_annotation_extra_bounds(
        &self,
        ann_id: NodeId,
        ann_rect: Rect,
        vis_items: &[InlineItem],
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        if let Some(parent_rtc) = self
            .dom
            .node(ann_id)
            .parent
            .filter(|&p| self.dom.tag_name(p) == Some("rtc"))
        {
            record_inline_bound(inline_elem_bounds, parent_rtc, ann_rect);
        }
        for it in vis_items {
            if it.owner_elem == ann_id || self.dom.tag_name(it.owner_elem).is_none() {
                continue;
            }
            if self.style(it.owner_elem).display == Display::RubyText {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = it.payload
                {
                    if let Some(r) = self
                        .text_clusters
                        .get(&text_node_id)
                        .and_then(|tc| tc.rects.get(cluster_idx))
                        .and_then(|v| v.last())
                        .copied()
                    {
                        record_inline_bound(inline_elem_bounds, it.owner_elem, r);
                        if let Some(parent_rtc) = self
                            .dom
                            .node(it.owner_elem)
                            .parent
                            .filter(|&p| self.dom.tag_name(p) == Some("rtc"))
                        {
                            record_inline_bound(inline_elem_bounds, parent_rtc, r);
                        }
                    }
                }
            }
        }
    }

    /// 以实际文本节点归属与实际整形字号绘制命令，避免共享整形结果或跨字体协调时字号与步进错配。
    pub(super) fn emit_ruby_glyphs(
        &mut self,
        item: &InlineItem,
        family: &str,
        font_size: f64,
        baseline: f64,
        line_top: Option<f64>,
        glyphs: Vec<PositionedGlyph>,
    ) {
        if glyphs.is_empty() {
            return;
        }
        let style = self.style(item.owner_elem);
        let paint_start = self.display_items.len();
        self.display_items.push_linear(
            item.paint_owner(),
            self.glyph_transform(style, family, IDENTITY),
            DisplayItem::GlyphRun {
                font_family: family.to_owned(),
                font_size,
                font_weight: style.font_weight,
                color: style.glyph_color(),
                baseline_y: baseline,
                glyphs,
                source: style.glyph_paint().source,
            },
        );
        let local_baseline = line_top.map_or(0.0, |top| baseline - top);
        self.display_items
            .record_horizontal(paint_start, local_baseline);
    }

    /// 横排放置单条注音轨道（主 `<rt>` 或副 `<rtc>`），返回 `(轨道盒矩形, 轨道基线, 注音 em 盒, 着重号外推高度)`。
    #[allow(clippy::too_many_arguments)]
    fn place_horizontal_annotation_track(
        &mut self,
        ruby_elem: NodeId,
        base_items: &[InlineItem],
        ann_id: NodeId,
        ann_items: &[InlineItem],
        ann_run: &RubyRun,
        col_start_x: f64,
        col_size: f64,
        text_top_y: f64,
        geom: LineGeom,
        base_metrics: FontMetrics,
        under: bool,
        stacked_from: Option<(f64, VExtent)>,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (Rect, f64, VExtent, f64) {
        let ann_style = self.style(ann_id).clone();
        let ann_metrics = self.resolve_font_metrics(&ann_style);
        let vis = visible_ruby_text(ann_items);
        let ann_em = self.ruby_run_extent(vis, ann_id);

        let (ann_y, ann_h, ann_baseline) = if let Some((prev_baseline, prev_em)) = stacked_from {
            let baseline = if under {
                prev_baseline + prev_em.descent + ann_em.ascent
            } else {
                prev_baseline - prev_em.ascent - ann_em.descent
            };
            if ann_items.is_empty() {
                (baseline, 0.0, baseline)
            } else {
                (
                    baseline - ann_metrics.ascent,
                    ann_metrics.line_height_normal,
                    baseline,
                )
            }
        } else if let Some(baseline) = geom.under_rt_baseline.filter(|_| under) {
            if ann_items.is_empty() {
                (baseline, 0.0, baseline)
            } else {
                (
                    baseline - ann_metrics.ascent,
                    ann_metrics.line_height_normal,
                    baseline,
                )
            }
        } else if !under {
            // 上置注音的 em 下沿紧贴基文 em 上沿；同行上置注音共用一条基线（见 `annotation_overflow`）。
            let baseline = geom.over_rt_baseline.unwrap_or_else(|| {
                let base = self.ruby_run_extent(base_items, ruby_elem);
                geom.baseline - base.ascent - ann_em.descent
            });
            if ann_items.is_empty() {
                (baseline, 0.0, baseline)
            } else {
                (
                    baseline - ann_metrics.ascent,
                    ann_metrics.line_height_normal,
                    baseline,
                )
            }
        } else {
            let (y, h) = horizontal_rt_vertical_span(
                text_top_y,
                base_metrics,
                ann_metrics,
                ann_items.is_empty(),
                true,
            );
            let baseline = if ann_items.is_empty() {
                y
            } else {
                y + ann_metrics.ascent
            };
            (y, h, baseline)
        };

        let ann_y = snap_layout_unit(ann_y);
        let ann_h = snap_layout_unit(ann_h);
        let ann_x0 = snap_layout_unit(col_start_x);
        let ann_x1 = snap_layout_unit(col_start_x + col_size);
        // 断行处的注音空格在行尾和下行行首各有一个零宽光标矩形。
        for (boundary, x) in [(ann_items.first(), ann_x0), (ann_items.last(), ann_x1)] {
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
                        x,
                        y: ann_y,
                        width: 0.0,
                        height: ann_h,
                    });
                }
            }
        }
        self.place_ruby_run_on_line(
            vis,
            ann_run,
            col_start_x,
            ann_y + ann_metrics.ascent,
            Some(geom.top),
            false,
            inline_elem_bounds,
        );
        let rect = Rect {
            x: ann_x0,
            y: ann_y,
            width: snap_layout_unit((ann_x1 - ann_x0).max(0.0)),
            height: ann_h,
        };
        record_inline_bound(inline_elem_bounds, ann_id, rect);
        self.record_annotation_extra_bounds(ann_id, rect, vis, inline_elem_bounds);

        // 着重号外推高度与 `annotation_overflow.rs` 中 `rt_height` 对齐；空注音不产生外推。
        let shift = if vis.is_empty() {
            0.0
        } else {
            let em_h = ann_em.ascent + ann_em.descent;
            if stacked_from.is_some() {
                em_h
            } else {
                let base_em = self.ruby_run_extent(base_items, ruby_elem);
                let actual = if under {
                    (ann_baseline + ann_em.descent) - (geom.baseline + base_em.descent)
                } else {
                    (geom.baseline - base_em.ascent) - (ann_baseline - ann_em.ascent)
                };
                actual.max(em_h)
            }
        };
        (rect, ann_baseline, ann_em, shift)
    }

    fn record_empty_base_tail(
        &self,
        ruby_elem: NodeId,
        rt_elem: Option<NodeId>,
        ruby_x1: f64,
        base_baseline: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        // 基文末尾的空行内容器本身仍产生零宽字体盒，脱流后代在这里取得静态位置。
        if let Some(rt) = &rt_elem {
            let siblings = &self.dom.node(ruby_elem).children;
            if let Some(end) = siblings.iter().position(|id| id == rt) {
                for &child in siblings[..end].iter().rev() {
                    if self.is_out_of_flow(child) {
                        continue;
                    }
                    match &self.dom.node(child).kind {
                        NodeKind::Text(t) if t.trim().is_empty() => continue,
                        NodeKind::Element { .. }
                            if self.style(child).display == Display::Inline
                                && self
                                    .dom
                                    .node(child)
                                    .children
                                    .iter()
                                    .all(|&c| self.is_out_of_flow(c)) =>
                        {
                            let metrics = self.resolve_font_metrics(self.style(child));
                            record_inline_bound(
                                inline_elem_bounds,
                                child,
                                Rect {
                                    x: ruby_x1,
                                    y: base_baseline - metrics.ascent,
                                    width: 0.,
                                    height: metrics.ascent + metrics.descent,
                                },
                            );
                        }
                        _ => break,
                    }
                }
            }
        }
    }

    pub(super) fn place_ruby_column_horizontal(
        &mut self,
        item: &InlineItem,
        m: &MeasuredRuby,
        cursor_x: f64,
        geom: LineGeom,
        base_metrics: FontMetrics,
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

        let text_top_y = snap_layout_unit(geom.baseline - base_metrics.ascent);
        let base_h = snap_layout_unit(base_metrics.line_height_normal);
        let col_start_x = cursor_x - m.start_overhang;
        let base_baseline = text_top_y + base_metrics.ascent;

        // 放置基文字素簇。
        let (_, base_origins) = self.place_ruby_run_on_line(
            base_items,
            &m.base,
            col_start_x,
            base_baseline,
            Some(geom.top),
            false,
            inline_elem_bounds,
        );
        // 记录 `<ruby>` 元素的行内占用框：有盒片段时为扣除 overhang 后的行内前进跨度，
        // 被裁剪时为基文片段的并集（见 `ruby_inline_span`）。
        let (ruby_start, ruby_size) = self.ruby_inline_span(*ruby_elem, cursor_x, m);
        let ruby_x0 = snap_layout_unit(ruby_start);
        let ruby_x1 = snap_layout_unit(ruby_start + ruby_size);
        let ruby_rect = Rect {
            x: ruby_x0,
            y: text_top_y,
            width: snap_layout_unit((ruby_x1 - ruby_x0).max(0.0)),
            height: base_h,
        };
        record_inline_bound(inline_elem_bounds, *ruby_elem, ruby_rect);
        self.record_empty_base_tail(
            *ruby_elem,
            *rt_elem,
            ruby_x1,
            base_baseline,
            inline_elem_bounds,
        );
        let (rt_under, rtc_side) = self.ruby_annotation_sides(*ruby_elem, *rt_elem, *rtc_elem);
        let mut over_shift = 0.0_f64;
        let mut under_shift = 0.0_f64;

        // 放置主 `<rt>` 盒与其注音字素簇。
        let mut rt_rect = None;
        let mut rt_layer: Option<(f64, VExtent)> = None;
        if let Some(rt_id) = rt_elem {
            if self
                .inter_character_width(base_items, Some(*rt_id), rt_items)
                .is_some()
            {
                let em = self.style(*ruby_elem).font_size;
                let rt_em = self.style(*rt_id).font_size;
                let main_width = self
                    .resolve_font_metrics(self.style(*rt_id))
                    .line_height_normal;
                // 把专列的实际左边缘定位在基文盒右侧，抵消竖排基线的半行距。
                let x = col_start_x + m.col_size - em / 2. - (em / 2.).ceil() + main_width / 2.
                    - (rt_em / 2.).ceil();
                let top = text_top_y + (base_h - em) / 2.;
                let (rect, _) = self.place_vertical_annotation_track(
                    *rt_id,
                    base_items,
                    rt_items,
                    &m.rt,
                    em,
                    x,
                    em,
                    top,
                    em,
                    false,
                    0.,
                    inline_elem_bounds,
                );
                rt_rect = Some(rect);
            } else {
                let (rect, bl, em, shift) = self.place_horizontal_annotation_track(
                    *ruby_elem,
                    base_items,
                    *rt_id,
                    rt_items,
                    &m.rt,
                    col_start_x,
                    m.col_size,
                    text_top_y,
                    geom,
                    base_metrics,
                    rt_under,
                    None,
                    inline_elem_bounds,
                );
                rt_rect = Some(rect);
                if !visible_ruby_text(rt_items).is_empty() {
                    rt_layer = Some((bl, em));
                    if rt_under {
                        under_shift += shift;
                    } else {
                        over_shift += shift;
                    }
                }
            }
        }
        // 放置副 `<rtc>` 盒与其注音字素簇（默认对侧；显式同侧时向外叠放第二层）。
        let mut rtc_rect = None;
        if let (Some(rtc_id), Some((rtc_under, stacked_same_side))) = (rtc_elem, rtc_side) {
            let stacked_from = rt_layer.filter(|_| stacked_same_side);
            let (rect, _, _, shift) = self.place_horizontal_annotation_track(
                *ruby_elem,
                base_items,
                *rtc_id,
                rtc_items,
                &m.rtc,
                col_start_x,
                m.col_size,
                text_top_y,
                geom,
                base_metrics,
                rtc_under,
                stacked_from,
                inline_elem_bounds,
            );
            rtc_rect = Some(rect);
            if rtc_under {
                under_shift += shift;
            } else {
                over_shift += shift;
            }
        }

        // JLREQ §3.3.8：为基文绘制着重号，与同侧注音自动分层外推避让。
        self.paint_ruby_emphasis(
            base_items,
            &m.base,
            &base_origins,
            base_baseline,
            false,
            over_shift,
            under_shift,
        );

        if let Some(parent) = self.dom.node(*ruby_elem).parent {
            self.record_ruby_ancestors(
                parent,
                ruby_rect,
                self.ruby_descendant_rect(*ruby_elem, ruby_rect, rt_rect, rtc_rect),
                Some(base_baseline),
                inline_elem_bounds,
            );
        }
    }

    /// 外层被裁剪的行内盒从 `<ruby>` 这一层得到的片段并集：ruby 有盒片段时只有该片段；
    /// 被裁剪时为基文片段并集（`ruby_rect`）与主/副注音片段。
    pub(super) fn ruby_descendant_rect(
        &self,
        ruby: NodeId,
        ruby_rect: Rect,
        rt_rect: Option<Rect>,
        rtc_rect: Option<Rect>,
    ) -> Rect {
        if self.inline_has_box_fragment(ruby) {
            return ruby_rect;
        }
        let mut out = ruby_rect;
        if let Some(rt) = rt_rect {
            out = union_rect(out, rt);
        }
        if let Some(rtc) = rtc_rect {
            out = union_rect(out, rtc);
        }
        out
    }
}
