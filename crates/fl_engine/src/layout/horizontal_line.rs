//! 横排行的字形定位与祖先片段。
use super::*;

enum PieceKind {
    Text {
        owner: NodeId,
        font_family: String,
        font_size: f64,
        font_weight: u16,
        color: [u8; 4],
        glyphs: Vec<(PositionedGlyph, char)>,
        /// 与 `glyphs` 同序：每个字形所属的 `line_items` 下标（两端对齐按项分配间距）。
        glyph_items: Vec<usize>,
        /// 与 `glyphs` 一一对应：合成小型大写字形的绘制字号（`None` 用 `font_size`）。
        glyph_sizes: Vec<Option<f64>>,
        /// 每个字形的 HarfBuzz cluster（`sub.text` 内的字节偏移），供行内截断按簇处理。
        clusters: Vec<usize>,
    },
    Atomic(NodeId, usize),
    /// 换行项在 `line_items` 中的下标。
    Break(usize),
    ListMarker,
}
struct PlacedVisualPiece {
    kind: PieceKind,
    edges: [f64; 2],
    /// 本段内按视觉从左到右排列的 `(line_item_idx, advance_width)`。
    cluster_advances: Vec<(usize, f64)>,
    total_advance: f64,
}

/// 在视觉顺序中按行内项消费两侧的间距。一个项可能有多个字形，
/// 也可能被前项的连字覆盖。后者的间距必须带到下一个有字形的项。
struct GlyphSpacing<'a> {
    remaining: &'a [(usize, f64)],
    spaces: &'a [(f64, f64)],
}

impl GlyphSpacing<'_> {
    fn before(&mut self, item: usize) -> f64 {
        let mut gap = 0.;
        while let Some((&(li, _), rest)) = self.remaining.split_first() {
            self.remaining = rest;
            let (before, after) = self.spaces[li];
            gap += before;
            if li == item {
                break;
            }
            gap += after;
        }
        gap
    }

    fn apply(&mut self, glyph: &mut PositionedGlyph, item: usize, first: bool, last: bool) {
        // 前置间距移动整个字素，后置间距只在最后一个字形之后生效。
        if first {
            let before = self.before(item);
            glyph.x += before;
            glyph.x_advance += before;
        }
        if last {
            glyph.x_advance += self.spaces[item].1;
        }
    }

    fn trailing(self) -> f64 {
        self.remaining
            .iter()
            .map(|&(li, _)| {
                let (before, after) = self.spaces[li];
                before + after
            })
            .sum()
    }
}

type VisualPiece = (bool, bool, PlacedVisualPiece);

struct PreparedLine {
    relocated: Option<Vec<InlineItem>>,
    pieces: Vec<VisualPiece>,
    hyphen: Option<(NodeId, Vec<crate::text::ShapedRun>)>,
    has_rtl: bool,
    hung: f64,
    effective_align: TextAlign,
    start_x: f64,
    total_justify_extra: f64,
    justify_space: Vec<(f64, f64)>,
    kashida_before: Vec<f64>,
}

impl<'a> LayoutContext<'a> {
    /// 普通行与含注音行共用悬挂判定和可扩展正文范围，避免柱外标点改变对齐宽度。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn horizontal_hanging(
        &self,
        container_id: NodeId,
        container_style: &ComputedStyle,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        origin_x: f64,
        max_width: f64,
        line_width: f64,
        is_last_line: bool,
        has_hyphen: bool,
        item_advance: impl Fn(usize) -> f64,
    ) -> (f64, f64, usize, usize) {
        let hang = container_style.hanging_punctuation;
        let is_para_start = para
            .before
            .iter()
            .rev()
            .find(|it| !it.is_space())
            .is_none_or(InlineItem::is_forced_break);
        let is_para_end =
            is_last_line || line_items.last().is_some_and(InlineItem::is_forced_break);
        let (hang_start_clear, hang_end_clear) = self.active_hang_clearance.unwrap_or_else(|| {
            self.compute_hang_clearance(container_id, origin_x, max_width, false)
        });
        let hang_first = if hang.first
            && is_para_start
            && line_items.first().is_some_and(|it| {
                it.is_plain_text()
                    && it
                        .shaped_text
                        .chars()
                        .next()
                        .is_some_and(crate::text::cjk_spacing::is_hanging_open_punct)
            }) {
            let adv = item_advance(0);
            if adv > 0. && adv <= hang_start_clear + 0.5 {
                adv
            } else {
                0.
            }
        } else {
            0.
        };
        let hang_first_idx = (hang_first > 0.).then_some(0usize);
        let body = usize::from(hang_first_idx.is_some());
        let no_end = (hang_first, 0., body, line_items.len());
        if has_hyphen || !(hang.last || hang.force_end || hang.allow_end) {
            return no_end;
        }
        let Some(last) = line_items
            .iter()
            .rposition(|it| !it.is_forced_break())
            .filter(|&idx| line_items[idx].is_plain_text() && Some(idx) != hang_first_idx)
        else {
            return no_end;
        };
        let Some(ch) = line_items[last].shaped_text.chars().next() else {
            return no_end;
        };
        let stop = crate::text::cjk_spacing::is_hanging_stop_or_comma(ch);
        let close = crate::text::cjk_spacing::is_hanging_close_punct(ch);
        let should_hang = ((is_para_end && hang.last) || hang.force_end) && (close || stop)
            || hang.allow_end && (line_width - hang_first).max(0.) > max_width && stop;
        if !should_hang {
            return no_end;
        }
        let advance = item_advance(last);
        if advance > 0. && advance <= hang_end_clear + 0.5 {
            (hang_first, advance, body, last)
        } else {
            no_end
        }
    }

    /// 显式换行在含注音与普通行使用同一个零宽光标盒，随所在行参与碎片化。
    pub(super) fn place_horizontal_break(
        &mut self,
        line_items: &[InlineItem],
        li: usize,
        container_id: NodeId,
        container_style: &ComputedStyle,
        geom: LineGeom,
        piece_start_x: f64,
    ) {
        let InlinePayload::ForcedBreak {
            elem_id: br_id,
            cluster,
        } = line_items[li].payload
        else {
            unreachable!()
        };
        let owner = line_items[li].owner_elem;
        let box_baseline = geom.baseline - self.inline_shift(owner, container_id, Some(geom));
        // quirk 下所在盒没有文字度量时，片段是盒基线上的空矩形（line_height_quirk.rs）。
        let (ascent, descent) =
            if self.control_without_text_metrics(line_items, li, container_id, container_style) {
                (0.0, 0.0)
            } else {
                let m = self.resolve_font_metrics(self.style(owner));
                (m.ascent, m.descent)
            };
        let rect = Rect {
            x: snap_layout_unit(piece_start_x),
            y: snap_layout_unit(box_baseline - ascent),
            width: 0.0,
            height: snap_layout_unit(ascent + descent),
        };
        if let Some(idx) = cluster {
            if let Some(tc) = self.text_clusters.get_mut(&br_id) {
                tc.rects[idx].push(rect);
            }
        } else {
            self.box_rects.insert(br_id, rect);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_horizontal_text(
        &self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        trim_start: bool,
        compress_end: bool,
        rtl: bool,
        group: &mut Vec<usize>,
        out: &mut Vec<PlacedVisualPiece>,
    ) {
        if group.is_empty() {
            return;
        }
        let subruns = self.split_indexed_style_font_runs(line_items, group, false);
        group.clear();
        for sub in subruns {
            let style = self.style(sub.owner_elem);
            let Some(font) = self.fonts.get(&sub.font_family) else {
                continue;
            };
            let lang = self.dom.effective_lang(sub.owner_elem);
            let effective_font_size = self.subrun_effective_font_size(style, &sub.font_family);
            let first_li = sub.item_indices[0];
            let last_li = *sub.item_indices.last().expect("非空");
            let mut feature: Vec<rustybuzz::Feature> = Vec::new();
            if trim_start && first_li == 0 {
                feature.extend(cjk_spacing_layout::line_start_trim_feature(
                    &sub.text, false,
                ));
            }
            if compress_end && last_li + 1 == line_items.len() {
                feature.push(rustybuzz::Feature::new(
                    rustybuzz::ttf_parser::Tag::from_bytes(b"halt"),
                    1,
                    sub.local_ranges.last().expect("非空").0..,
                ));
            }
            cjk_spacing_layout::push_kaiming_features(style, &sub.text, false, &mut feature);
            let (before, after) = line_shape_context(line_items, first_li, last_li + 1, para);
            let mut shaped = style.font_emoji.shape_context(
                &sub.text,
                font,
                ShapeOptions {
                    font_size: effective_font_size,
                    font_weight: style.font_weight,
                    rtl,
                    vertical: false,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: cjk_spacing_layout::should_trim_adjacent_for_style(style),
                    prev_char: prev_line_char(line_items, first_li),
                    next_char: next_line_char(line_items, last_li + 1),
                    extra_features: feature.as_slice(),
                    font: self.font_context_for_style(style),
                },
                (self.script_context(&line_items[first_li]), &before, &after),
                Some(&self.face_pool),
            );
            cjk_spacing_layout::apply_kaiming_punctuation(
                style,
                &sub.text,
                font,
                effective_font_size,
                false,
                &mut shaped,
            );
            self.apply_text_autospace(&mut shaped, &sub, line_items, last_li + 1, false, rtl);
            let item_advs = distribute_glyph_advances(
                |pos| line_items[sub.item_indices[pos]].paint_owner(),
                &shaped.glyphs,
                &sub.local_ranges,
                rtl,
                false,
            );
            self.paint_subrun_pieces(
                line_items,
                rtl,
                &sub,
                shaped,
                item_advs,
                effective_font_size,
                style.font_weight,
                out,
            );
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn paint_subrun_pieces(
        &self,
        line_items: &[InlineItem],
        rtl: bool,
        sub: &StyledFontSubrun,
        shaped: crate::text::ShapedRun,
        item_advs: Vec<f64>,
        effective_font_size: f64,
        font_weight: u16,
        out: &mut Vec<PlacedVisualPiece>,
    ) {
        // 整形跨越无边距的行内边界，绘制仍按各自的颜色和装饰拆分。
        // 连字只绘一次，字素几何继续由整段的 cluster 分配。
        let mut start = 0;
        let mut glyphs = shaped.glyphs;
        if rtl {
            glyphs.reverse();
        }
        let mut glyphs = glyphs.into_iter().peekable();
        while start < sub.item_indices.len() {
            let owner = line_items[sub.item_indices[start]].owner_elem;
            let text_owner = line_items[sub.item_indices[start]].paint_owner();
            let mut end = start + 1;
            while end < sub.item_indices.len()
                && line_items[sub.item_indices[end]].paint_owner() == text_owner
            {
                end += 1;
            }
            let mut cluster_advances: Vec<_> = sub.item_indices[start..end]
                .iter()
                .copied()
                .zip(item_advs[start..end].iter().copied())
                .collect();
            let mut painted = Vec::new();
            let mut glyph_items = Vec::new();
            let mut glyph_sizes = Vec::new();
            let mut painted_clusters = Vec::new();
            let byte_end = sub.local_ranges[end - 1].1;
            while let Some(g) = glyphs.next_if(|g| g.cluster_byte < byte_end) {
                glyph_sizes.push(g.synthetic_size);
                painted_clusters.push(g.cluster_byte);
                let ch = sub
                    .text
                    .get(g.cluster_byte..)
                    .and_then(|text| text.chars().next())
                    .unwrap_or_default();
                let local = sub
                    .local_ranges
                    .partition_point(|&(_, end)| end <= g.cluster_byte);
                glyph_items.push(
                    sub.item_indices
                        .get(local)
                        .copied()
                        .unwrap_or(sub.item_indices[start]),
                );
                painted.push((
                    PositionedGlyph {
                        glyph_id: g.glyph_id,
                        x: g.x_offset,
                        y: g.y_offset,
                        x_advance: g.x_advance,
                        y_advance: g.y_advance,
                    },
                    ch,
                ));
            }
            if rtl {
                cluster_advances.reverse();
                painted.reverse();
                glyph_items.reverse();
                glyph_sizes.reverse();
                painted_clusters.reverse();
            }
            let paint_style = self.style(owner);
            let mut edges = [0.0; 2];
            for &(j, _) in &cluster_advances {
                edges[0] += line_items[j].edge_width(3);
                edges[1] += line_items[j].edge_width(1);
            }
            out.push(PlacedVisualPiece {
                edges,
                kind: PieceKind::Text {
                    owner,
                    font_family: sub.font_family.clone(),
                    font_size: effective_font_size,
                    font_weight,
                    color: paint_style.glyph_color(),
                    glyphs: painted,
                    glyph_items,
                    glyph_sizes,
                    clusters: painted_clusters,
                },
                cluster_advances,
                total_advance: item_advs[start..end].iter().sum(),
            });
            start = end;
        }
    }

    fn kashida_targets(
        &self,
        line_items: &[InlineItem],
        pieces: &[VisualPiece],
        body_start: usize,
        body_end: usize,
    ) -> Vec<(usize, f64)> {
        // 确认在视觉从左到右字形流中 `after_li` 紧贴于 `target_li` 左侧（RTL 连写接缝），
        // 避开跨字体/样式边界与合字内部。
        let has_rtl_seam = |after_li: usize, target_li: usize| -> bool {
            pieces.iter().any(|(_, _, p)| match &p.kind {
                PieceKind::Text { glyph_items, .. } => glyph_items
                    .windows(2)
                    .any(|w| w[0] == after_li && w[1] == target_li),
                _ => false,
            })
        };
        let is_word_item = |it: &InlineItem| {
            it.is_plain_text()
                && !it.is_space()
                && !it.shaped_text.is_empty()
                && !it
                    .shaped_text
                    .chars()
                    .any(|c| c.is_whitespace() || c == '\u{00A0}')
        };
        let mut kashida_targets: Vec<(usize, f64)> = Vec::new();
        let mut idx = body_start;
        while idx < body_end {
            if !is_word_item(&line_items[idx]) {
                idx += 1;
                continue;
            }
            let owner = line_items[idx].owner_elem;
            let w_start = idx;
            let mut word_str = String::new();
            let mut ranges: Vec<(usize, usize, usize)> = Vec::new();
            while idx < body_end
                && line_items[idx].owner_elem == owner
                && is_word_item(&line_items[idx])
            {
                let bs = word_str.len();
                word_str.push_str(&line_items[idx].shaped_text);
                let be = word_str.len();
                ranges.push((idx, bs, be));
                idx += 1;
            }
            if idx - w_start < 2
                || !word_str
                    .chars()
                    .any(|ch| ('\u{0600}'..='\u{06FF}').contains(&ch))
            {
                continue;
            }
            let Some(opp) = crate::akshara::find_arabic_kashida_opportunity(&word_str) else {
                continue;
            };
            let Some(pair) = ranges.windows(2).find(|pair| pair[1].1 == opp.byte_offset) else {
                continue;
            };
            if has_rtl_seam(pair[1].0, pair[0].0) {
                kashida_targets.push((pair[0].0, self.style(owner).font_size));
            }
        }
        kashida_targets
    }
    fn spread_kashida(
        kashida_targets: &[(usize, f64)],
        container_style: &ComputedStyle,
        has_slots: bool,
        total_extra: f64,
        kashida_before: &mut [f64],
    ) -> f64 {
        let mut kashida_total = 0.;
        if !kashida_targets.is_empty() {
            let n = kashida_targets.len();
            if container_style.text_justify == crate::style::TextJustify::Kashida {
                let budget = if has_slots {
                    total_extra * 0.85
                } else {
                    total_extra
                };
                let mut prev = 0.0_f64;
                for (i, &(target_li, _)) in kashida_targets.iter().enumerate() {
                    let next = if i + 1 == n {
                        budget
                    } else {
                        budget * ((i + 1) as f64 / n as f64)
                    };
                    let w = (next - prev)
                        .max(0.0)
                        .min((total_extra - kashida_total).max(0.0));
                    prev = next;
                    if w > 0.0 {
                        kashida_before[target_li] += w;
                        kashida_total += w;
                    }
                }
            } else {
                let budget = total_extra * 0.6;
                let share = budget / n as f64;
                for &(target_li, font_size) in kashida_targets {
                    let cap = 0.75 * font_size;
                    let w = share
                        .min(cap)
                        .max(0.0)
                        .min((total_extra - kashida_total).max(0.0));
                    if w > 0.0 {
                        kashida_before[target_li] += w;
                        kashida_total += w;
                    }
                }
            }
        }
        kashida_total
    }

    fn visual_spacing(
        pieces: &[VisualPiece],
        justify_slots: &[crate::text::cjk_spacing::JustifySlot],
        extra: f64,
        count: usize,
        em: f64,
    ) -> Vec<(f64, f64)> {
        let mut visual_rank = vec![0_usize; count];
        let mut rank = 0_usize;
        for (_, _, piece) in pieces {
            if let PieceKind::Atomic(_, li) = piece.kind {
                visual_rank[li] = rank;
                rank += 1;
            }
            for &(li, _) in &piece.cluster_advances {
                visual_rank[li] = rank;
                rank += 1;
            }
        }
        cjk_spacing_layout::spread_justification(justify_slots, extra, count, em, &|li| {
            visual_rank[li]
        })
    }
    fn horizontal_pieces(
        &self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        max_width: f64,
        trim_start: bool,
        visual_runs: Vec<LineVisualRun>,
    ) -> (Vec<VisualPiece>, f64) {
        // 3. 按视觉段 × 样式/字体分段并整形，得到每个可见项的前进宽度与字形。
        let compress_end = self.end_trim(line_items, para, None, max_width, false, trim_start);
        // 制表符前进量随行内位置变化，整行一趟求齐。
        let tab_distances = self.line_tab_distances(line_items, para, trim_start);
        let mut pieces: Vec<VisualPiece> = Vec::new();
        let mut line_width: f64 = 0.0;

        for bidi_run in visual_runs {
            let run_indices = bidi_run.items;

            // 文本项按样式/字体分段；原子盒与 `<br>` 各自成段（逻辑顺序）。
            let mut run_pieces: Vec<PlacedVisualPiece> = Vec::new();
            let mut text_group: Vec<usize> = Vec::new();
            let flush_text =
                |ctx: &Self, group: &mut Vec<usize>, out: &mut Vec<PlacedVisualPiece>| {
                    ctx.flush_horizontal_text(
                        line_items,
                        para,
                        trim_start,
                        compress_end,
                        bidi_run.rtl,
                        group,
                        out,
                    );
                };
            for &li in &run_indices {
                match line_items[li].payload {
                    InlinePayload::Atomic { elem_id } => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        let w = self.line_atomic(&elem_id).map_or(0.0, |a| a.margin_width);
                        run_pieces.push(PlacedVisualPiece {
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::Atomic(elem_id, li),
                            cluster_advances: Vec::new(),
                            total_advance: w,
                        });
                    }
                    InlinePayload::ForcedBreak { .. } => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        run_pieces.push(PlacedVisualPiece {
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::Break(li),
                            cluster_advances: Vec::new(),
                            total_advance: 0.0,
                        });
                    }
                    InlinePayload::ListMarker { width } => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        run_pieces.push(PlacedVisualPiece {
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::ListMarker,
                            cluster_advances: Vec::new(),
                            total_advance: width,
                        });
                    }
                    // 保留的制表符：按制表位前进，不绘制字形（见 `tab_stops`）。
                    _ if tab_stops::is_preserved_tab(&line_items[li]) => {
                        flush_text(self, &mut text_group, &mut run_pieces);
                        let owner = line_items[li].owner_elem;
                        let style = self.style(owner);
                        let font_family = self
                            .fonts
                            .primary_font(&style.font_family)
                            .map(|f| f.family.clone())
                            .unwrap_or_default();
                        let (font_size, font_weight, color) =
                            (style.font_size, style.font_weight, style.glyph_color());
                        let w = ceil_layout_unit(tab_distances[li]);
                        run_pieces.push(PlacedVisualPiece {
                            edges: [line_items[li].edge_width(3), line_items[li].edge_width(1)],
                            kind: PieceKind::Text {
                                owner,
                                font_family,
                                font_size,
                                font_weight,
                                color,
                                glyphs: Vec::new(),
                                glyph_items: Vec::new(),
                                glyph_sizes: Vec::new(),
                                clusters: Vec::new(),
                            },
                            cluster_advances: vec![(li, w)],
                            total_advance: w,
                        });
                    }
                    _ => text_group.push(li),
                }
            }
            flush_text(self, &mut text_group, &mut run_pieces);
            if bidi_run.rtl {
                run_pieces.reverse();
            }
            // 同一文本片段内部的字体回退不产生新的布局盒；累加未取整的
            // 前进宽度，到片段末端再转为 LayoutUnit，避免多次回退持续右移。
            let mut run_pieces = run_pieces.into_iter().peekable();
            let mut fragment_width = 0.0;
            let run_start = pieces.len();
            while let Some(mut p) = run_pieces.next() {
                let mut ends_fragment = false;
                if let PieceKind::Text { .. } = &p.kind {
                    fragment_width += p.total_advance;
                    // 同一元素内的两个文本节点也会被折叠为空的 span 分隔。
                    // 保持整形连续，但各自持有独立的行内片段原点。
                    // 制表符是独立的文本项（Blink `kControl`），前后各自取整。
                    let text_node = |part: &PlacedVisualPiece| {
                        part.cluster_advances.first().map(|&(li, _)| {
                            (
                                line_items[li].paint_owner(),
                                tab_stops::is_preserved_tab(&line_items[li]),
                            )
                        })
                    };
                    if run_pieces.peek().and_then(text_node) != text_node(&p) {
                        ends_fragment = true;
                        p.total_advance += ceil_layout_unit(fragment_width) - fragment_width;
                        fragment_width = 0.0;
                    }
                }
                line_width += p.edges[0] + p.total_advance + p.edges[1];
                pieces.push((pieces.len() == run_start, ends_fragment, p));
            }
        }

        (pieces, line_width)
    }

    fn body_slots(
        &self,
        line_items: &[InlineItem],
        body_start: usize,
        body_end: usize,
        hyphen: bool,
    ) -> Vec<crate::text::cjk_spacing::JustifySlot> {
        let mut slots = self.justification_slots(&line_items[body_start..body_end], hyphen);
        if body_start > 0 {
            for slot in &mut slots {
                if slot.unit != usize::MAX {
                    slot.unit += body_start;
                }
            }
        }
        slots
    }

    /// 候选行与最终绘制共享双向重排、整形、标点悬挂及 Kashida 分配。
    #[allow(clippy::too_many_arguments)]
    fn prepare_horizontal_line(
        &self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        origin_x: f64,
        max_width: f64,
        is_last_line: bool,
        trim_start: bool,
        hyphen_owner: Option<NodeId>,
    ) -> PreparedLine {
        // 1–2. UAX #9 双向视觉重排：按视觉段（从左到右）列出各段的行内项。
        let order = self.line_visual_runs(line_items, container_id, container_style);
        // 行内盒的 line-left / line-right 盒边挂到该盒在视觉顺序里最左 / 最右的项上。
        let relocated = self.edges_at_visual_extremes(line_items, &order, container_id);
        let line_items: &[InlineItem] = relocated.as_deref().unwrap_or(line_items);
        let LineVisualOrder {
            runs: visual_runs,
            has_rtl,
        } = order;

        let (pieces, mut line_width) =
            self.horizontal_pieces(line_items, para, max_width, trim_start, visual_runs);
        // 断字片段由断点决定。空连字符串没有字形，仍需向两侧范围
        // 暴露零宽矩形；未找到字体的非空串不能据此伪造片段。
        let hyphen = hyphen_owner
            .map(|owner| (owner, self.shaped_hyphen(owner)))
            .filter(|(owner, runs)| {
                !runs.is_empty() || self.hyphen_text(self.style(*owner)).0.is_empty()
            });
        if let Some((_, runs)) = &hyphen {
            line_width += ceil_layout_unit(runs.iter().map(|r| r.total_advance).sum::<f64>());
        }

        // 4. 悬挂标点视觉定位（CSS Text 4 §9.2 / JLREQ §3.8.2）：段首开标点与行尾句读 / 段末闭标点
        //    不计入版心有效对齐宽度，使正文边缘精确贴齐版心边界。
        let item_advance = |target_li: usize| -> f64 {
            pieces
                .iter()
                .find_map(|(_, _, p)| {
                    p.cluster_advances
                        .iter()
                        .find(|&&(li, _)| li == target_li)
                        .map(|&(_, adv)| adv)
                })
                .unwrap_or(0.0)
        };
        let (hang_first, hang_end, body_start, body_end) = self.horizontal_hanging(
            container_id,
            container_style,
            line_items,
            para,
            origin_x,
            max_width,
            line_width,
            is_last_line,
            hyphen.is_some(),
            item_advance,
        );
        let hung = hang_first + hang_end;
        let effective_line_width = (line_width - hang_first - hang_end).max(0.0);

        // 计算水平对齐起始 x 与两端对齐额外词距（支持 `text-align-last` 与 ALREQ Kashida 拉伸）。
        let effective_align = if is_last_line {
            container_style
                .text_align_last
                .unwrap_or(container_style.text_align)
        } else {
            container_style.text_align
        };
        let should_justify = effective_align == TextAlign::Justify
            && (!is_last_line || container_style.text_align_last == Some(TextAlign::Justify));
        // 扩展机会按 `text-justify` 与 Blink `JustificationContext` 求出（auto 时空白与 CJK
        // 表意文字 / 符号前后都有机会）。悬挂标点本身排除在两端对齐区间之外，避免标点与正文脱节。
        let justify_slots = if should_justify && body_start < body_end {
            self.body_slots(
                line_items,
                body_start,
                body_end,
                hyphen.as_ref().is_some_and(|(_, runs)| !runs.is_empty()),
            )
        } else {
            Vec::new()
        };
        let total_extra =
            if should_justify && max_width.is_finite() && max_width > effective_line_width {
                max_width - effective_line_width
            } else {
                0.0
            };
        // ALREQ 阿拉伯语 Kashida（Tatweel）书法基线拉伸：在 Exact 后端下，当 `text-justify: kashida`
        // 或 `text-justify: auto` 且行内存在 RTL 阿拉伯文字段时，优先在合法连写连接点平滑延展基线。
        let mut kashida_before = vec![0.0_f64; line_items.len()];
        let mut kashida_total = 0.0_f64;
        if should_justify
            && total_extra > 0.5
            && body_start < body_end
            && crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            let has_arabic_rtl = has_rtl
                && line_items[body_start..body_end].iter().any(|it| {
                    it.is_plain_text()
                        && it
                            .shaped_text
                            .chars()
                            .any(|ch| ('\u{0600}'..='\u{06FF}').contains(&ch))
                });
            let enable_kashida = container_style.text_justify == crate::style::TextJustify::Kashida
                || (container_style.text_justify == crate::style::TextJustify::Auto
                    && has_arabic_rtl);
            if enable_kashida {
                let kashida_targets =
                    self.kashida_targets(line_items, &pieces, body_start, body_end);
                kashida_total = Self::spread_kashida(
                    &kashida_targets,
                    container_style,
                    !justify_slots.is_empty(),
                    total_extra,
                    &mut kashida_before,
                );
            }
        }
        let extra = if !justify_slots.is_empty() && total_extra > kashida_total {
            (total_extra - kashida_total).max(0.0)
        } else {
            0.0
        };
        let justify_space = Self::visual_spacing(
            &pieces,
            &justify_slots,
            extra,
            line_items.len(),
            container_style.font_size,
        );
        let compression = effective_line_width - max_width;
        let plan = self.compression_plan(line_items, container_style, compression);
        let total_justify_extra = if plan.is_some() {
            -compression
        } else {
            kashida_total + extra
        };
        let justify_space = plan.unwrap_or(justify_space);
        let aligned_width = effective_line_width + total_justify_extra;
        let visual_hang_left = if container_style.direction == Direction::Rtl {
            hang_end
        } else {
            hang_first
        };
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            aligned_width,
            effective_align,
            container_style.direction,
        ) - visual_hang_left;

        PreparedLine {
            relocated,
            pieces,
            hyphen,
            has_rtl,
            hung,
            effective_align,
            start_x,
            total_justify_extra,
            justify_space,
            kashida_before,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn visual_word_gaps(
        &self,
        items: &[InlineItem],
        para: ParagraphContext<'_>,
        container: NodeId,
        origin: f64,
        avail: f64,
        last: bool,
        trim: bool,
        hyphen: Option<NodeId>,
    ) -> Vec<(f64, f64)> {
        let plan = self.prepare_horizontal_line(
            items,
            para,
            container,
            self.style(container),
            origin,
            avail,
            last,
            trim,
            hyphen,
        );
        let mut x = plan.start_x;
        let mut gaps = Vec::new();
        for (_, ends, piece) in plan.pieces {
            x += piece.edges[0];
            match piece.kind {
                PieceKind::Text { owner, .. } => {
                    let preserve = self.style(owner).white_space == WhiteSpace::PreWrap;
                    let first = preserve
                        .then(|| items.iter().position(|it| it.shaped_text != " "))
                        .flatten();
                    let last = preserve
                        .then(|| items.iter().rposition(|it| it.shaped_text != " "))
                        .flatten();
                    for (i, adv) in piece.cluster_advances {
                        if i > 0 && (first == Some(i) || last == Some(i - 1)) {
                            x = ceil_layout_unit(x);
                        }
                        if items[i].is_soft_hyphen() {
                            continue;
                        }
                        let (before, after) = plan.justify_space[i];
                        let end = x + adv + before + after + plan.kashida_before[i];
                        if i > 0
                            && i + 1 < items.len()
                            && items[i].is_space()
                            && before + after > 0.
                            && end > x
                        {
                            gaps.push((x, end));
                        }
                        x = end;
                    }
                    if ends && plan.total_justify_extra != 0. {
                        x = ceil_layout_unit(x);
                    }
                }
                PieceKind::Atomic(_, i) => {
                    let (before, after) = plan.justify_space[i];
                    x += piece.total_advance + before + after;
                }
                PieceKind::ListMarker => x += piece.total_advance,
                PieceKind::Break(_) => {}
            }
            x += piece.edges[1];
        }
        gaps
    }

    /// 行尾连字符；每个字素簇的矩形取其所属行内盒主字体的 ascent / descent（Blink 文本片段高度）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_single_line(
        &mut self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        next_item: Option<&InlineItem>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        origin_x: f64,
        geom: LineGeom,
        max_width: f64,
        is_last_line: bool,
        trim_start: bool,
        hyphen_owner: Option<NodeId>,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
        line_frags: &mut client_rects::LineFragments,
    ) -> (f64, f64) {
        let emphasis_starts = self.emphasis_starts(line_items);
        let PreparedLine {
            relocated,
            pieces,
            hyphen,
            has_rtl,
            hung,
            effective_align,
            start_x,
            total_justify_extra,
            justify_space,
            kashida_before,
        } = self.prepare_horizontal_line(
            line_items,
            para,
            container_id,
            container_style,
            origin_x,
            max_width,
            is_last_line,
            trim_start,
            hyphen_owner,
        );
        self.last_line_hung_inline = hung;
        let line_items = relocated.as_deref().unwrap_or(line_items);
        // CLREQ §2.2.3 专名号 / 书名号防粘连断口预扫描（仅 `Exact` 模式生效）：
        // 记录同行视觉顺序上各文本片段的盒边、首尾空白与装饰层，避免相邻同级行内装饰线粘连。
        struct DecorNeighborInfo {
            edges: [f64; 2],
            starts_with_space: bool,
            ends_with_space: bool,
            underline_frames: Vec<(NodeId, bool)>,
            overline_frames: Vec<(NodeId, bool)>,
        }
        impl DecorNeighborInfo {
            fn needs_gap_with(
                &self,
                adj: &Self,
                frame_id: NodeId,
                kind: decoration_geometry::LineKind,
                font_size: f64,
                is_left: bool,
            ) -> bool {
                if is_left {
                    if adj.ends_with_space || self.starts_with_space {
                        return false;
                    }
                } else if self.ends_with_space || adj.starts_with_space {
                    return false;
                }
                let gap = if is_left {
                    adj.edges[1] + self.edges[0]
                } else {
                    self.edges[1] + adj.edges[0]
                };
                if gap >= 0.05 * font_size {
                    return false;
                }
                let (cur_frames, adj_frames) = match kind {
                    decoration_geometry::LineKind::Underline => {
                        (&self.underline_frames, &adj.underline_frames)
                    }
                    decoration_geometry::LineKind::Overline => {
                        (&self.overline_frames, &adj.overline_frames)
                    }
                    decoration_geometry::LineKind::LineThrough => return false,
                };
                if cur_frames
                    .iter()
                    .any(|&(f, _)| adj_frames.iter().any(|&(af, _)| af == f))
                {
                    return false;
                }
                adj_frames
                    .iter()
                    .any(|&(af, inline)| inline && af != frame_id)
            }
        }
        let exact_backend =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
        let piece_decor_meta: Vec<Option<DecorNeighborInfo>> = if exact_backend {
            pieces
                .iter()
                .map(|(_, _, p)| {
                    let PieceKind::Text { owner, .. } = &p.kind else {
                        return None;
                    };
                    if p.cluster_advances.is_empty() {
                        return None;
                    }
                    let is_ws = |li: usize| {
                        let it = &line_items[li];
                        it.is_space()
                            || tab_stops::is_preserved_tab(it)
                            || it.shaped_text.chars().all(char::is_whitespace)
                    };
                    let starts_with_space = is_ws(p.cluster_advances[0].0);
                    let ends_with_space = is_ws(p.cluster_advances.last().expect("非空").0);
                    let layers = self.decoration_layers(*owner, container_id);
                    let mut underline_frames = Vec::new();
                    let mut overline_frames = Vec::new();
                    for (source, frame_id) in layers {
                        let inline_frame = frame_id != container_id;
                        if source.text_underline {
                            underline_frames.push((frame_id, inline_frame));
                        }
                        if source.text_overline {
                            overline_frames.push((frame_id, inline_frame));
                        }
                    }
                    Some(DecorNeighborInfo {
                        edges: p.edges,
                        starts_with_space,
                        ends_with_space,
                        underline_frames,
                        overline_frames,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        // 5. 写入每个字素簇的矩形、行内元素包围盒及显示列表字形 run。
        let visual_start = self.display_items.len();
        let mut cursor_x = start_x;
        // CSS 居中时剩余行宽以 LayoutUnit 做整数除法。只对齐片段原点，
        // 片段内部字形保持整形精度，避免每个字形再次舍入。
        let paint_dx = if effective_align == TextAlign::Center {
            floor_layout_unit(start_x - origin_x) - (start_x - origin_x)
        } else {
            0.0
        };
        let mut paint_pen: Option<(NodeId, NodeId, f64, f64)> = None;
        let mut previous_face = None;
        let mut previous_item: Option<usize> = None;
        for (piece_idx, (starts_run, ends_fragment, piece)) in pieces.into_iter().enumerate() {
            // 视觉槽所在的行内盒链：不在链上的盒在视觉顺序里被隔断（bidi 切段）。
            let slot_owner = match &piece.kind {
                PieceKind::Text { owner, .. } => *owner,
                PieceKind::Atomic(elem_id, _) => {
                    self.dom.node(*elem_id).parent.unwrap_or(container_id)
                }
                PieceKind::Break(li) => line_items[*li].owner_elem,
                PieceKind::ListMarker => container_id,
            };
            line_frags.enter_slot(&self.inline_chain(slot_owner, container_id), starts_run);
            if starts_run || piece.edges[0] != 0.0 || !matches!(piece.kind, PieceKind::Text { .. })
            {
                paint_pen = None;
            }
            let piece_start_x = cursor_x + piece.edges[0];
            // 制表符是独立的控制项（Blink `kControl`），不绘制字形；其后的文字另起片段原点，
            // 不能沿用制表符之前的笔尖（笔尖只随字形前进，跨过制表符会丢掉它的宽度）。
            let is_tab_piece = piece
                .cluster_advances
                .first()
                .is_some_and(|&(li, _)| tab_stops::is_preserved_tab(&line_items[li]));
            match piece.kind {
                PieceKind::Atomic(elem_id, li) => {
                    let a = self.placing_atomic(&elem_id);
                    // 两端对齐的前置扩展把原子盒向后推，后置扩展留在其后（Blink `spacing_before`）。
                    let (justify_before, justify_after) = justify_space[li];
                    let piece_start_x = piece_start_x + justify_before;
                    if let Some(a) = a {
                        // 原子盒在 (0, 0) 处按外边距盒排过一次，这里整体平移到行内位置。
                        self.shift_subtree_x(elem_id, piece_start_x);
                        let y = if self.style(elem_id).align_top {
                            geom.top
                        } else if self.style(elem_id).align_bottom {
                            geom.bottom - a.margin_height
                        } else {
                            // 随所在行内盒的基线偏移一起移动。
                            let owner = self.dom.node(elem_id).parent.unwrap_or(container_id);
                            geom.baseline
                                - self.inline_shift(owner, container_id, Some(geom))
                                - a.baseline
                        };
                        self.shift_subtree_y(elem_id, y);
                        let owner = self.dom.node(elem_id).parent.unwrap_or(container_id);
                        self.record_line_ancestors(
                            inline_elem_bounds,
                            line_frags,
                            owner,
                            container_id,
                            [piece_start_x, piece_start_x + a.margin_width],
                            geom,
                            &line_items[li].edges,
                        );
                    }
                    cursor_x = piece_start_x + piece.total_advance + justify_after + piece.edges[1];
                    continue;
                }
                PieceKind::Break(li) => {
                    self.place_horizontal_break(
                        line_items,
                        li,
                        container_id,
                        container_style,
                        geom,
                        piece_start_x,
                    );
                    continue;
                }
                PieceKind::ListMarker => {
                    cursor_x = piece_start_x + piece.total_advance + piece.edges[1];
                    continue;
                }
                PieceKind::Text { .. } => {}
            }
            let PieceKind::Text {
                owner,
                font_family,
                font_size,
                font_weight,
                color,
                glyphs,
                glyph_items,
                glyph_sizes,
                clusters,
            } = piece.kind
            else {
                continue;
            };

            // 文字片段的样式属于元素；绘制项跟随文本节点移动。匿名块平移不能将文本节点当作样式所有者。
            let paint_owner = piece
                .cluster_advances
                .first()
                .map_or(owner, |&(li, _)| line_items[li].paint_owner());
            let baseline_y = snap_layout_unit(
                geom.baseline - self.inline_shift(owner, container_id, Some(geom)),
            );
            let mut abs_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(glyphs.len());
            // 每个视觉片段从自己的布局原点起笔，前一段未量化的尾数不能带入
            // 下一个双向段。片段内部和同一段的字体回退则保留完整整形精度。
            // 注释和脱流后代可以把一个元素的文字分成多个 DOM 节点。
            // 它们没有占用行内空间，同一视觉段应沿用原点与笔尖，避免重复量化。
            let face = self
                .fonts
                .get(&font_family)
                .map(|font| font.family.as_str());
            let (mut gx, piece_origin) = paint_pen
                .filter(|&(prev, previous_node, _, _)| {
                    // 装饰的起止点也会分割绘制片段。整形仍连续，但下一个片段
                    // 应从自身的布局边缘起笔，避免累积前一装饰段的分数尾差。
                    // 生成内容中的计数器、后继字符串及宿主文字各有独立布局片段。
                    // 整形仍可连续，跨片段渲染则从各自量化后的起点开始。
                    if previous_node != paint_owner
                        && (crate::style::generated::is_generated(self.dom, owner)
                            || crate::style::generated::is_generated(self.dom, prev))
                    {
                        return false;
                    }
                    // 字体回退本身不截断笔尖；但在 DOM 片段边界同时切换
                    // 文字系统时，下一段整形有独立的 LayoutUnit 起点。
                    if previous_node != paint_owner && previous_face != face {
                        if let (Some(left), Some(&(right, _))) =
                            (previous_item, piece.cluster_advances.first())
                        {
                            if crosses_script_boundary(&line_items[left], &line_items[right]) {
                                return false;
                            }
                        }
                    }
                    // 跨元素边界一律从本片段的布局起点重启，与两侧是否同一字体无关。
                    // Blink 的每个 `InlineItem` 各自产生一个文本 `FragmentItem`：断行器以
                    // `ShapeResultView::SnappedWidth()`（LayoutUnit 上取整）累加行内位置，
                    // `TextFragmentPainter` 再从该片段的 LayoutUnit 原点起笔。字体回退只在
                    // 同一 `InlineItem` 内（`HarfBuzzShaper` 按 `FontFallbackList` /
                    // `SegmentedFontData` 的 unicode-range 分段）保留连续笔尖；
                    // `This <span>&amp;</span> That` 的符号与后文各有独立的量化原点，
                    // 而单个文本节点 `This &amp; That` 中的回退段沿用精确笔尖。
                    prev == owner && self.uninterrupted_text(owner, previous_node, paint_owner)
                })
                .map_or(
                    (piece_start_x + paint_dx, piece_start_x + paint_dx),
                    |(_, _, origin, x)| (x, origin),
                );
            previous_item = piece.cluster_advances.last().map(|&(li, _)| li);
            // pre-wrap 保留的行首空格是一段独立的缩进。使正文起笔与下方
            // 字素簇的片段边界一致，不能把空格的分数尾差带入后续文字。
            let mut indent = self.style(owner).white_space == WhiteSpace::PreWrap
                && piece.cluster_advances.first().is_some_and(|&(li, _)| {
                    line_items[li].shaped_text == " "
                        && line_items[..li].iter().all(|it| it.shaped_text == " ")
                });
            // 行内截断以 HarfBuzz 簇为单位：记录每个字形的笔位、前进量与所属簇。
            let mut unit_pens: Vec<(f64, f64, usize)> = Vec::with_capacity(glyphs.len());
            // 本片段中需补绘的阿拉伯语 Kashida 接缝 `(target_li, seam_x, kashida_w)`。
            let mut kashida_seams: Vec<(usize, f64, f64)> = Vec::new();
            let mut expansion =
                (exact_backend && total_justify_extra != 0.).then_some(GlyphSpacing {
                    remaining: &piece.cluster_advances,
                    spaces: &justify_space,
                });
            for (k, ((glyph, ch), &cluster)) in glyphs.iter().zip(&clusters).enumerate() {
                let mut g = glyph.clone();
                let space = *ch == ' ';
                if indent && !space {
                    gx = ceil_layout_unit(gx - piece_start_x) + piece_start_x;
                    indent = false;
                }
                let li = glyph_items[k];
                let first = k == 0 || glyph_items[k - 1] != li;
                // RTL 视觉从左到右扫描时，在首次进入目标右侧字母字素簇之前插入 Kashida 接缝，
                // 使该簇的全部基字形与附标整体右移 `kashida_w`、左侧后继字母留在原位。
                if kashida_before[li] > 0.0
                    && first
                    && !kashida_seams.iter().any(|&(used_li, _, _)| used_li == li)
                {
                    let kw = kashida_before[li];
                    kashida_seams.push((li, gx, kw));
                    gx += kw;
                }
                let last = glyph_items.get(k + 1) != Some(&li);
                if let Some(spacing) = &mut expansion {
                    spacing.apply(&mut g, li, first, last);
                } else if last && !exact_backend {
                    // 归档度量保留 Blink 在末字形一次施加两侧扩展的做法。
                    let (before, after) = justify_space[li];
                    g.x += before;
                    g.x_advance += before + after;
                }
                // `Exact` 默认度量后端保留完整双精度笔尖累计；归档浏览器后端模拟 Blink
                // 将片段内累计前进量截断为单精度 float。
                let pen = if crate::glyph_metrics::backend()
                    == crate::glyph_metrics::GlyphMetricsBackend::Exact
                {
                    gx
                } else {
                    piece_origin + f64::from((gx - piece_origin) as f32)
                };
                unit_pens.push((pen, g.x_advance, cluster));
                g.x += pen;
                g.y = baseline_y - g.y;
                gx += g.x_advance;
                abs_glyphs.push(g);
            }

            if let Some(spacing) = expansion {
                gx += spacing.trailing();
            }
            let mut local_x = piece_start_x;
            // pre-wrap 保留的行首缩进、正文、软断行的行尾空格分别形成文本片段。
            let preserve = self.style(owner).white_space == WhiteSpace::PreWrap;
            let first_ink = preserve
                .then(|| line_items.iter().position(|it| it.shaped_text != " "))
                .flatten();
            let last_ink = preserve
                .then(|| line_items.iter().rposition(|it| it.shaped_text != " "))
                .flatten();

            for (li, adv) in piece.cluster_advances {
                if li > 0 && (first_ink == Some(li) || last_ink == Some(li - 1)) {
                    local_x = ceil_layout_unit(local_x);
                }
                let it = &line_items[li];
                let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    is_soft_hyphen,
                    ..
                } = it.payload
                else {
                    continue;
                };
                let m = self.resolve_font_metrics(self.style(it.owner_elem));
                let text_top_y = snap_layout_unit(baseline_y - m.ascent);
                let text_h = snap_layout_unit(m.ascent + m.descent);
                if is_soft_hyphen {
                    let rect = Rect {
                        x: floor_layout_unit(local_x),
                        y: text_top_y,
                        width: 0.0,
                        height: text_h,
                    };
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                    continue;
                }
                let (justify_before, justify_after) = justify_space[li];
                let width = adv + justify_before + justify_after + kashida_before[li];
                let x0 = floor_layout_unit(local_x);
                let x1 = ceil_layout_unit(local_x + width);
                let rect = Rect {
                    x: x0,
                    y: text_top_y,
                    width: snap_layout_unit((x1 - x0).max(0.0)),
                    height: text_h,
                };
                if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                    tc.rects[cluster_idx].push(rect);
                    line_frags.record_text(
                        text_node_id,
                        cluster_idx,
                        tc.rects[cluster_idx].len() - 1,
                    );
                }
                let before_mark = self.display_items.len();
                if emphasis_starts.get(li) == Some(&true) {
                    self.paint_emphasis(it, rect, false);
                }
                if self.display_items.len() > before_mark {
                    let offset =
                        self.horizontal_paint_offset(owner, container_id, geom, baseline_y);
                    self.display_items
                        .record_mark(before_mark, baseline_y - offset);
                }
                self.cluster_caret_end
                    .insert((text_node_id, cluster_idx), local_x + width);
                self.record_line_ancestors(
                    inline_elem_bounds,
                    line_frags,
                    it.owner_elem,
                    container_id,
                    [x0, x1],
                    geom,
                    &it.edges,
                );
                local_x += width;
            }
            // 在扩展后的片段末端再取整，不能先把原宽度上取整再加小数间距。
            // 同一片段内的字体回退不单独量化。
            cursor_x = if total_justify_extra != 0.0 {
                let end = if ends_fragment {
                    ceil_layout_unit(local_x)
                } else {
                    local_x
                };
                end + piece.edges[1]
            } else {
                piece_start_x + piece.total_advance + piece.edges[1]
            };
            previous_face = face;
            paint_pen = (piece.edges[1] == 0.0 && !is_tab_piece).then_some((
                owner,
                paint_owner,
                piece_origin,
                gx,
            ));

            let mut decorations = decoration_paint::Lines::default();
            // 装饰由发起元素决定，后代声明 none 不会取消祖先的线；传播规则见 decoration_scope。
            // 由外到内绘制。分别保留每层的颜色、粗细和装饰盒，不能直接把样式并入最内层。
            // 首行上在容器（及其祖先）各层之后、行内后代之前插入首行盒一层（inline_lines.rs）。
            let boxes = self.decoration_layers(owner, container_id);
            if !boxes.is_empty() {
                // 避让墨迹取目标文字自己的 text-decoration-skip-ink（Blink 用 TargetStyle）。
                // 只过滤参与求交的字形，完整文字绘制与 DOM 几何不变。
                let target = self.style(owner);
                let skip = target.decoration.skip;
                let filtered;
                let ink_glyphs = if glyphs.iter().any(|(_, ch)| skip.excludes(*ch)) {
                    filtered = abs_glyphs
                        .iter()
                        .zip(&glyphs)
                        .filter(|(_, (_, ch))| !skip.excludes(*ch))
                        .map(|(g, _)| g.clone())
                        .collect::<Vec<_>>();
                    filtered.as_slice()
                } else {
                    &abs_glyphs
                };
                let span_len = cursor_x - piece.edges[1] - piece_start_x;
                let glyph_font = self.fonts.get(&font_family);
                // 上划线与删除线相对文字片段的顶边，下划线相对装饰盒的顶边。
                let target_top = baseline_y - self.resolve_font_metrics(target).ascent;
                for &(source, frame_id) in &boxes {
                    let frame = self.style(frame_id);
                    let metrics = self.resolve_font_metrics(frame);
                    let font = decoration_geometry::FontFrame::new(
                        self.fonts.primary_font(&frame.font_family),
                        frame.font_size,
                        frame.font_weight,
                        metrics,
                    );
                    let box_top = snap_layout_unit(
                        geom.baseline - self.inline_shift(frame_id, container_id, Some(geom)),
                    ) - metrics.ascent;
                    let lines = decoration_geometry::compute_lines(
                        &decoration_geometry::LineInput {
                            decoration: source.decoration,
                            placement_style: frame.decoration,
                            font: &font,
                            vertical: false,
                            prefers_over: false,
                            underline_shift: 0.,
                        },
                        source.text_underline,
                        source.text_overline,
                        source.text_line_through,
                    );
                    let paint = source.decoration_paint();
                    for line in &lines {
                        let origin = if line.kind == decoration_geometry::LineKind::Underline {
                            box_top
                        } else {
                            target_top
                        };
                        let (mut run_x, mut run_w) = (piece_start_x, span_len);
                        if exact_backend
                            && frame_id != container_id
                            && span_len > 0.0
                            && matches!(
                                line.kind,
                                decoration_geometry::LineKind::Underline
                                    | decoration_geometry::LineKind::Overline
                            )
                        {
                            if let Some(cur) =
                                piece_decor_meta.get(piece_idx).and_then(Option::as_ref)
                            {
                                let inset = (0.06 * font_size).min(span_len * 0.2);
                                if piece_idx > 0
                                    && piece_decor_meta[piece_idx - 1].as_ref().is_some_and(|adj| {
                                        cur.needs_gap_with(
                                            adj, frame_id, line.kind, font_size, true,
                                        )
                                    })
                                {
                                    run_x += inset;
                                    run_w -= inset;
                                }
                                if piece_idx + 1 < piece_decor_meta.len()
                                    && piece_decor_meta[piece_idx + 1].as_ref().is_some_and(|adj| {
                                        cur.needs_gap_with(
                                            adj, frame_id, line.kind, font_size, false,
                                        )
                                    })
                                {
                                    run_w -= inset;
                                }
                            }
                        }
                        let run = decoration_paint::Run {
                            ink: &self.ink,
                            x: run_x,
                            width: run_w,
                            glyphs: ink_glyphs,
                            font: glyph_font,
                            size: font_size,
                            weight: font_weight,
                        };
                        run.decorate(line, origin, paint, skip, &mut decorations);
                    }
                }
            }
            let paint_start = self.display_items.len();
            decorations
                .below
                .enqueue(&mut self.display_items, paint_owner);
            // 合成小型大写的字形以缩小字号绘制，按字号把同一片段拆成相邻的字形 run。
            let mut unit_start = 0;
            for (run_size, run_glyphs) in
                crate::font_features::group_by_size(abs_glyphs, &glyph_sizes, font_size)
            {
                let unit_end = unit_start + run_glyphs.len();
                self.note_glyph_units(self.display_items.len(), &unit_pens[unit_start..unit_end]);
                unit_start = unit_end;
                self.display_items.push_linear(
                    paint_owner,
                    self.glyph_transform(self.style(owner), &font_family, IDENTITY),
                    DisplayItem::GlyphRun {
                        font_family: font_family.clone(),
                        font_size: run_size,
                        font_weight,
                        color,
                        baseline_y,
                        glyphs: run_glyphs,
                        // 片段颜色取自 owner 的样式；两者一致时附上光栅流水线源色。
                        source: Some(self.style(owner))
                            .filter(|st| st.glyph_color() == color)
                            .and_then(|st| st.glyph_paint().source),
                    },
                );
            }
            if !kashida_seams.is_empty() {
                self.emit_kashida_seams(
                    paint_owner,
                    owner,
                    &font_family,
                    font_size,
                    font_weight,
                    color,
                    baseline_y,
                    &kashida_seams,
                );
            }
            decorations
                .above
                .enqueue(&mut self.display_items, paint_owner);
            let offset = self.horizontal_paint_offset(owner, container_id, geom, baseline_y);
            self.display_items.record_horizontal(paint_start, offset);
        }

        // 6. 行尾连字符：Blink 把它作为生成的文本片段放在断点处；
        //    断点前后两个字素簇的 `Range.getClientRects()` 都会包含它。
        if let Some((owner, runs)) = hyphen {
            let total_advance: f64 = runs.iter().map(|r| r.total_advance).sum();
            let w = ceil_layout_unit(total_advance);
            // 取 `'a` 生命周期的样式引用：循环里要多次可变借用 `self.display_items`。
            let styles = self.styles;
            let style = &styles[&owner];
            let m = self.resolve_font_metrics(style);
            let baseline_y = snap_layout_unit(
                geom.baseline - self.inline_shift(owner, container_id, Some(geom)),
            );
            let mut x = cursor_x;
            let paint_start = self.display_items.len();
            // 回退分段时每段一个字形串，笔位接续（Blink 是一个多字体 ShapeResult）。
            for run in runs {
                let glyphs = run
                    .glyphs
                    .into_iter()
                    .map(|g| {
                        let result = PositionedGlyph {
                            glyph_id: g.glyph_id,
                            x: snap_layout_unit(x + g.x_offset),
                            y: snap_layout_unit(baseline_y - g.y_offset),
                            x_advance: g.x_advance,
                            y_advance: g.y_advance,
                        };
                        x += g.x_advance;
                        result
                    })
                    .collect();
                self.display_items.push_linear(
                    line_items.last().map_or(owner, InlineItem::paint_owner),
                    self.glyph_transform(style, &run.font_family, IDENTITY),
                    DisplayItem::GlyphRun {
                        font_family: run.font_family,
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        color: style.glyph_color(),
                        baseline_y,
                        glyphs,
                        source: style.glyph_paint().source,
                    },
                );
            }
            let offset = self.horizontal_paint_offset(owner, container_id, geom, baseline_y);
            self.display_items.record_horizontal(paint_start, offset);
            let rect = Rect {
                x: snap_layout_unit(cursor_x),
                y: snap_layout_unit(geom.baseline - m.ascent),
                width: snap_layout_unit(total_advance),
                height: snap_layout_unit(m.ascent + m.descent),
            };
            let targets = [line_items.last(), next_item];
            for it in targets.into_iter().flatten() {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = it.payload
                {
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        tc.rects[cluster_idx].push(rect);
                    }
                }
            }
            line_frags.enter_slot(&self.inline_chain(owner, container_id), false);
            self.record_line_ancestors(
                inline_elem_bounds,
                line_frags,
                owner,
                container_id,
                [cursor_x, cursor_x + w],
                geom,
                &[],
            );
            cursor_x += w;
        }
        if has_rtl {
            self.display_items.record_visual_line(visual_start);
        }
        (start_x, cursor_x)
    }

    // 普通行内文字随行框绘制。有自己的盒边、背景或定位的行内片段，以及
    // 直接包裹原子盒或有外边距子盒的片段，会以自身文字盒为绘制原点。
    // 盒内基线相对自身文字顶边的距离是整数字体 ascent。
    pub(super) fn horizontal_paint_offset(
        &self,
        mut owner: NodeId,
        container: NodeId,
        geom: LineGeom,
        baseline: f64,
    ) -> f64 {
        let offset = baseline - geom.top;
        while owner != container {
            let style = self.style(owner);
            if style.display == Display::Inline
                && (style.position != crate::style::Position::Static
                    || style.background_color[3] != 0
                    || style.margin != [0.; 4]
                    || style.padding != [0.; 4]
                    || style.border_width != [0.; 4]
                    || self.dom.node(owner).children.iter().any(|&child| {
                        self.styles.get(&child).is_some_and(|s| {
                            !s.position.out_of_flow()
                                && (matches!(s.display, Display::InlineBlock | Display::InlineFlex)
                                    || s.display == Display::Inline
                                        && (s.margin != [0.; 4] || s.font_size != style.font_size))
                        })
                    }))
            {
                let origin = geom.baseline - self.inline_shift(owner, container, Some(geom));
                // 背景和边框使行内盒独立绘制。上方边距以内的偏移应在对齐
                // 边框盒顶边后加回；直接取整文字基线会丢失小数内边距。
                return baseline - origin + style.padding[0] + style.border_width[0];
            }
            let Some(parent) = self.dom.node(owner).parent else {
                break;
            };
            owner = parent;
        }
        offset
    }

    /// 行内元素 `getBoundingClientRect`：从 `owner` 到容器（不含）的每个行内盒，
    /// 水平取所含内容的范围，竖直取该盒自身主字体的 ascent / descent。
    pub(super) fn record_inline_ancestors(
        &self,
        bounds: &mut BTreeMap<NodeId, Rect>,
        owner: NodeId,
        container_id: NodeId,
        [mut x0, mut x1]: [f64; 2],
        geom: LineGeom,
        edges: &[InlineEdge],
    ) {
        let mut cur = Some(owner);
        let mut child_bounds: Option<Rect> = None;
        while let Some(e) = cur {
            if e == container_id {
                break;
            }
            let style = self.style(e);
            if style.display == Display::Contents {
                cur = self.box_parent(e);
                continue;
            }
            let m = self.resolve_font_metrics(style);
            let has_left = edges.iter().any(|edge| edge.elem == e && edge.side == 3);
            let has_right = edges.iter().any(|edge| edge.elem == e && edge.side == 1);
            if has_left {
                x0 -= style.padding[3] + style.border_width[3];
            }
            if has_right {
                x1 += style.padding[1] + style.border_width[1];
            }
            let top = style.padding[0] + style.border_width[0];
            let bottom = style.padding[2] + style.border_width[2];
            let rect = Rect {
                x: snap_layout_unit(x0),
                y: snap_layout_unit(
                    geom.baseline - self.inline_shift(e, container_id, Some(geom)) - m.ascent - top,
                ),
                width: snap_layout_unit((x1 - x0).max(0.0)),
                height: snap_layout_unit(m.ascent + m.descent + top + bottom),
            };
            // 普通行内祖先没有独立装饰时，用子片段补足超出垂直范围的边缘。
            // 兄弟之间带外边距时需要独立行内盒，外盒高度由自己的字体决定。
            let rect = if let Some(child) = child_bounds.filter(|child| {
                child.height > rect.height
                    && style.margin[1] == 0.
                    && style.margin[3] == 0.
                    && style.font_size == self.style(owner).font_size
                    && top == 0.
                    && bottom == 0.
                    && style.background_color[3] == 0
                    && !has_left
                    && !has_right
                    && !self.box_children(e).iter().any(|id| {
                        self.styles.get(id).is_some_and(|child| {
                            child.display == Display::Inline
                                && (child.margin[1] != 0. || child.margin[3] != 0.)
                        })
                    })
            }) {
                union_rect(rect, child)
            } else {
                rect
            };
            child_bounds = Some(rect);
            record_inline_bound(bounds, e, rect);
            if has_left {
                x0 -= style.margin[3];
            }
            if has_right {
                x1 += style.margin[1];
            }
            cur = self.box_parent(e);
        }
    }

    /// 在阿拉伯语 RTL 连写接缝 `[seam_x, seam_x + kashida_w]` 处绘制无缝 Kashida 基线连接带。
    ///
    /// - 若当前字体含 `U+0640`（Tatweel）且前进宽度 `tat_adv > 0.5`：
    ///   - 当 `kashida_w >= tat_adv` 且 Tatweel 两侧无多余空隙时，沿接缝重叠平铺真实 Tatweel 字形；
    ///   - 否则读取 `face.glyph_bounding_box(tatweel_gid)` 换算出精确基线带 `[y_top, y_bottom]`
    ///     绘制 `DisplayItem::FillRect`，保证任意小数宽度下厚度、高度与颜色与字体主干严丝合缝。
    #[allow(clippy::too_many_arguments)]
    fn emit_kashida_seams(
        &mut self,
        paint_owner: NodeId,
        owner: NodeId,
        font_family: &str,
        font_size: f64,
        font_weight: u16,
        color: [u8; 4],
        baseline_y: f64,
        seams: &[(usize, f64, f64)],
    ) {
        if seams.is_empty() || font_size <= 0.0 {
            return;
        }
        #[derive(Clone, Copy)]
        struct TatweelMetrics {
            gid: u16,
            advance: f64,
            x_offset: f64,
            y_offset: f64,
            can_tile: bool,
            band: Option<(f64, f64)>,
        }
        let lang = self.dom.effective_lang(owner);
        let style = self.style(owner);
        let tatweel = self
            .fonts
            .get(font_family)
            .filter(|font| font.has_glyph('\u{0640}'))
            .and_then(|font| {
                let shaped = style.font_emoji.shape_pooled(
                    "\u{0640}",
                    font,
                    ShapeOptions {
                        font_size,
                        font_weight,
                        rtl: true,
                        vertical: false,
                        lang: lang.as_deref(),
                        letter_spacing: 0.0,
                        word_spacing: 0.0,
                        han_kerning: false,
                        prev_char: None,
                        next_char: None,
                        extra_features: &[],
                        font: crate::font_features::FontContext::new(style, self.fonts),
                    },
                    &self.face_pool,
                );
                let g = shaped.glyphs.first()?;
                if g.glyph_id == 0 || g.x_advance <= 0.5 {
                    return None;
                }
                let face = font.rustybuzz_face(font_weight)?;
                let upem = f64::from(face.units_per_em()).max(1.0);
                let scale = crate::fonts::cached_font_size(font_size) / upem;
                let bbox = face.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(g.glyph_id));
                let can_tile = bbox.is_some_and(|b| {
                    f64::from(b.x_min) * scale <= 0.5
                        && f64::from(b.x_max) * scale >= g.x_advance - 0.5
                });
                let band = bbox.filter(|b| b.y_max > b.y_min).map(|b| {
                    let y_top = baseline_y - g.y_offset - f64::from(b.y_max) * scale;
                    let height = ((f64::from(b.y_max) - f64::from(b.y_min)) * scale).max(0.5);
                    (y_top, height)
                });
                Some(TatweelMetrics {
                    gid: g.glyph_id,
                    advance: g.x_advance,
                    x_offset: g.x_offset,
                    y_offset: g.y_offset,
                    can_tile,
                    band,
                })
            });

        let source = (style.glyph_color() == color)
            .then(|| style.glyph_paint().source)
            .flatten();
        // 半透明文字（alpha < 1）下若以重叠步长平铺 U+0640 字形或外扩 bleed，SrcOver 会在重叠处
        // 双重叠加变暗；改走无重叠的连续基线带并完整保留广色域 `source`。
        let opaque = color[3] == 255 && source.is_none_or(|s| s[3] >= 1.0);
        let mut tiled_glyphs: Vec<PositionedGlyph> = Vec::new();
        let bleed = if opaque {
            (font_size * 0.015).min(0.35)
        } else {
            0.0
        };
        for &(_, seam_x, kashida_w) in seams {
            if !kashida_w.is_finite() || kashida_w <= 0.0 {
                continue;
            }
            if opaque {
                if let Some(m) = tatweel {
                    if m.can_tile && kashida_w >= m.advance {
                        let step = (m.advance * 0.85).max(0.5);
                        let mut pos = seam_x;
                        while pos + m.advance < seam_x + kashida_w - 1e-6 {
                            tiled_glyphs.push(PositionedGlyph {
                                glyph_id: m.gid,
                                x: pos + m.x_offset,
                                y: baseline_y - m.y_offset,
                                x_advance: step,
                                y_advance: 0.0,
                            });
                            pos += step;
                        }
                        let end_pos = seam_x + kashida_w - m.advance;
                        tiled_glyphs.push(PositionedGlyph {
                            glyph_id: m.gid,
                            x: end_pos + m.x_offset,
                            y: baseline_y - m.y_offset,
                            x_advance: m.advance,
                            y_advance: 0.0,
                        });
                        continue;
                    }
                }
            }
            let (band_y, band_h) = tatweel.and_then(|m| m.band).unwrap_or_else(|| {
                let h = (font_size * 0.085).max(0.75);
                (baseline_y - h, h)
            });
            let idx = self.display_items.len();
            self.display_items.push_linear(
                paint_owner,
                IDENTITY,
                DisplayItem::FillRect {
                    rect: Rect {
                        x: seam_x - bleed,
                        y: band_y,
                        width: kashida_w + 2.0 * bleed,
                        height: band_h,
                    },
                    color,
                },
            );
            if let Some(src) = source {
                self.display_items.record_fill_source(idx, src);
            }
        }

        if !tiled_glyphs.is_empty() {
            let linear = self.glyph_transform(self.style(owner), font_family, IDENTITY);
            self.display_items.push_linear(
                paint_owner,
                linear,
                DisplayItem::GlyphRun {
                    font_family: font_family.to_owned(),
                    font_size,
                    font_weight,
                    color,
                    baseline_y,
                    glyphs: tiled_glyphs,
                    source,
                },
            );
        }
    }
}
