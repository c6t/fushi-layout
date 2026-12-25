//! 行宽、整形上下文、注音度量与双向重排。
use super::*;

pub(super) struct RubyReading<'a> {
    pub items: &'a [InlineItem],
    pub owner: Option<NodeId>,
    pub primary: bool,
    pub natural: f64,
}

impl<'a> LayoutContext<'a> {
    /// 计算文本子段的有效整形与绘制字号（`-fl-font-harmonize: auto` 跨脚本回退字体视觉协调）。
    ///
    /// 仅在 `Exact` 度量后端且元素启用 `font_harmonize` 时生效：若当前子段实际命中的回退字体
    /// 与 `style.font_family` 栈主字体不同，按 [`LoadedFont::harmonized_scale_to`] 温和缩放字号。
    pub(super) fn subrun_effective_font_size(
        &self,
        style: &ComputedStyle,
        sub_font_family: &str,
    ) -> f64 {
        if !style.font_harmonize
            || crate::glyph_metrics::backend() != crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            return style.font_size;
        }
        let Some(primary_font) = self
            .fonts
            .primary_font(&style.font_family)
            .filter(|f| f.ideographic_em_ratio().is_some())
            .or_else(|| style.font_family.iter().find_map(|fam| self.fonts.get(fam)))
        else {
            return style.font_size;
        };
        let Some(sub_font) = self.fonts.get(sub_font_family) else {
            return style.font_size;
        };
        if primary_font.family == sub_font.family {
            return style.font_size;
        }
        style.font_size * sub_font.harmonized_scale_to(primary_font)
    }

    pub(super) fn resolve_line_height(&self, style: &ComputedStyle) -> f64 {
        match style.line_height {
            LineHeight::Normal => self
                .fonts
                .primary_font(&style.font_family)
                .map_or((style.font_size * 1.2).round(), |f| {
                    f.metrics(style.font_size).line_height_normal
                }),
            // 单位为数字的行高先按 LayoutUnit 量化字号，再乘行高倍数并截断。
            // 例如 16.1px × 1.75 对应 16.09375 × 1.75 → 28.15625px。
            LineHeight::Number(n) => {
                let em = snap_layout_unit(style.font_size) as f32;
                floor_layout_unit(f64::from(em * n as f32))
            }
            LineHeight::LengthPx(px) => snap_layout_unit(px),
        }
    }

    /// 整形测量单行（或单列）候选切片的总行进尺寸（水平为宽，竖排为高）。
    pub(super) fn measure_line_inline_size(
        &self,
        line_items: &[InlineItem],
        vertical: bool,
        para: ParagraphContext<'_>,
    ) -> f64 {
        self.measure_line_inline_size_at(line_items, vertical, para, false)
    }

    /// 同 [`Self::measure_line_inline_size`]，`trim_start` 为真时行首开标点按
    /// `text-spacing-trim` 挤压后测量。
    pub(super) fn measure_line_inline_size_at(
        &self,
        line_items: &[InlineItem],
        vertical: bool,
        para: ParagraphContext<'_>,
        trim_start: bool,
    ) -> f64 {
        self.measure_line_with_tabs(line_items, vertical, para, trim_start, None)
    }

    /// 横排一行内各制表符的字形前进量（未取整，见 [`Self::tab_distance`]），按 `line_items`
    /// 下标对齐，非制表符为 0。与 [`Self::measure_line_inline_size_at`] 同一趟从左到右累加。
    pub(super) fn line_tab_distances(
        &self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        trim_start: bool,
    ) -> Vec<f64> {
        let mut tabs = vec![0.0; line_items.len()];
        if !line_items.iter().any(tab_stops::is_preserved_tab) {
            return tabs;
        }
        self.measure_line_with_tabs(line_items, false, para, trim_start, Some(&mut tabs));
        tabs
    }

    /// 测量的实现。制表符的位置对齐 Blink 断行器的 `position_`：从左到右累加此前各项的
    /// 行内尺寸（含盒边），起点为 `para.tab_origin`；每个制表符只求一次，整行线性。
    /// `tabs` 给出时记下各制表符未取整的前进量。
    pub(super) fn measure_line_with_tabs(
        &self,
        line_items: &[InlineItem],
        vertical: bool,
        para: ParagraphContext<'_>,
        trim_start: bool,
        mut tabs: Option<&mut [f64]>,
    ) -> f64 {
        if line_items.is_empty() {
            return 0.0;
        }
        let edges_of = |item: &InlineItem| -> f64 { item.edges.iter().map(|e| e.advance).sum() };
        let edge_total: f64 = line_items.iter().map(edges_of).sum();
        // `total` 只累加内容尺寸；`edge_prefix` 为 `line_items[..edge_upto]` 的盒边之和。
        let mut total = 0.0;
        let (mut edge_prefix, mut edge_upto) = (0.0, 0_usize);
        // 各项之后的下一个制表符下标（横排且行内有制表符时才需要）。
        let next_tab: Vec<Option<usize>> =
            if vertical || !line_items.iter().any(tab_stops::is_preserved_tab) {
                Vec::new()
            } else {
                let mut next = vec![None; line_items.len()];
                let mut upcoming = None;
                for k in (0..line_items.len()).rev() {
                    next[k] = upcoming;
                    if tab_stops::is_preserved_tab(&line_items[k]) {
                        upcoming = Some(k);
                    }
                }
                next
            };
        // 制表符位置不计其前 ruby 探入该制表符（及其后）的末端探出：Blink 断行器量到制表符
        // 时，前面 ruby 的末端探出尚未提交。记下「只看到下一个制表符之前」与「看到整行」
        // 两种量法之差，加到下一个制表符的位置上；整行尺寸仍按后者累加。
        let mut tab_overhang = 0.0;
        let mut i: usize = 0;
        while i < line_items.len() {
            if !vertical && tab_stops::is_preserved_tab(&line_items[i]) {
                while edge_upto < i {
                    edge_prefix += edges_of(&line_items[edge_upto]);
                    edge_upto += 1;
                }
                let position = para.tab_origin
                    + edge_prefix
                    + total
                    + std::mem::take(&mut tab_overhang)
                    + line_items[i].edge_width(3);
                let distance = self.tab_distance(&line_items[i], position);
                if let Some(tabs) = tabs.as_deref_mut() {
                    tabs[i] = distance;
                }
                total += ceil_layout_unit(distance);
                i += 1;
                continue;
            }
            match &line_items[i].payload {
                InlinePayload::Text { .. } | InlinePayload::WordBreakOpportunity { .. } => {
                    let start = i;
                    while i < line_items.len()
                        && line_items[i].is_shape_text()
                        && (vertical || !tab_stops::is_preserved_tab(&line_items[i]))
                    {
                        i += 1;
                    }
                    let indices: Vec<usize> = (start..i).collect();
                    let subruns =
                        self.split_indexed_style_font_runs(line_items, &indices, vertical);
                    // Blink 断行器给每个文本项结果记 `ShapeResultView::SnappedWidth()`
                    // （LayoutUnit 上取整），再与可用宽度 + 1 LayoutUnit 比较。
                    // 跨元素合并整形的子段也要按所属元素分段取整，不能在跨越盒边时合并余数；
                    // 行末的最后一段同样取整。
                    let mut width = 0.0;
                    let mut owner = None;
                    for sub in subruns {
                        // 与最终字形排布一致：相邻标点的压缩取决于该字体/样式子段
                        // 的直接邻字，不能把整段首尾的上下文套到每一个子段。
                        let first = sub.item_indices[0];
                        let end = sub.item_indices.last().expect("子段非空") + 1;
                        let (before, after) = line_shape_context(line_items, first, end, para);
                        let mut shaped = self.measure_subrun(
                            &sub,
                            vertical,
                            prev_line_char(line_items, first),
                            next_line_char(line_items, end),
                            &line_items[sub.item_indices[0]],
                            (before.as_str(), after.as_str()),
                            trim_start && first == 0,
                        );
                        let sub_style = self.style(sub.owner_elem);
                        self.apply_text_autospace(
                            &mut shaped,
                            &sub,
                            line_items,
                            end,
                            vertical && sub.upright,
                            !vertical && sub_style.direction == Direction::Rtl,
                        );
                        if vertical {
                            owner = Some(sub.owner_elem);
                            width += shaped.total_advance;
                            continue;
                        }
                        for g in &shaped.glyphs {
                            let local = sub
                                .local_ranges
                                .partition_point(|&(_, end)| end <= g.cluster_byte);
                            let item_owner = sub
                                .item_indices
                                .get(local)
                                .map_or(sub.owner_elem, |&k| line_items[k].owner_elem);
                            if owner.is_some_and(|id| id != item_owner) {
                                total += ceil_layout_unit(width);
                                width = 0.0;
                            }
                            owner = Some(item_owner);
                            width += g.x_advance;
                        }
                    }
                    total += if vertical {
                        width
                    } else {
                        ceil_layout_unit(width)
                    };
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(line_items, i, vertical, para.after);
                    if let Some(&Some(tab)) = next_tab.get(i) {
                        let before_tab =
                            self.measure_ruby_column(&line_items[..tab], i, vertical, &[]);
                        tab_overhang += before_tab.advance - m.advance;
                    }
                    total += m.advance;
                    i += 1;
                }
                InlinePayload::TextCombine { elem_id, .. } => {
                    total += self.style(*elem_id).font_size;
                    i += 1;
                }
                InlinePayload::ForcedBreak { .. } => i += 1,
                InlinePayload::Atomic { elem_id } => {
                    total += self.line_atomic(elem_id).map_or(0.0, |a| {
                        if vertical {
                            a.margin_height
                        } else {
                            a.margin_width
                        }
                    });
                    i += 1;
                }
                InlinePayload::ListMarker { width } => {
                    total += *width;
                    i += 1;
                }
            }
        }
        edge_total + total
    }

    /// 切分双向段后从原始文本节点回溯首个有明确 Script 的字符，跨越软换行。
    pub(super) fn script_context(&self, first: &InlineItem) -> Option<char> {
        use icu_properties::{maps, Script};
        let script = maps::script();
        let strong = |ch: char| {
            !matches!(
                script.get(ch),
                Script::Common | Script::Inherited | Script::Unknown
            )
        };
        if first.shaped_text.chars().next().is_some_and(strong) {
            return None;
        }
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = first.payload
        else {
            return None;
        };
        let tc = self.text_clusters.get(&text_node_id)?;
        let offset = tc.slices.get(cluster_idx)?.byte_start;
        let NodeKind::Text(raw) = &self.dom.node(text_node_id).kind else {
            return None;
        };
        raw[..offset].chars().rev().find(|&ch| strong(ch))
    }

    /// 断行与后缀下界共用行末压缩后字形，不能假定标点恒为半字宽。
    pub(super) fn trimmed_end_advance(&self, last: &InlineItem, vertical: bool) -> Option<f32> {
        let style = self.style(last.owner_elem);
        let ch = last.shaped_text.chars().next()?;
        if !last.is_plain_text()
            || !should_trim_end(style.text_spacing_trim)
            || style.direction == Direction::Rtl
            || ch.is_ascii()
        {
            return None;
        }
        let font = crate::text::pick_font_for_cluster_with_pool(
            self.fonts,
            &style.font_family,
            &last.shaped_text,
            Some(&self.face_pool),
        )?;
        let lang = self.dom.effective_lang(last.owner_elem);
        let axis_vertical = vertical && is_vertical_upright(ch);
        let effective_font_size = self.subrun_effective_font_size(style, &font.family);
        let opts = ShapeOptions {
            font_size: effective_font_size,
            font_weight: style.font_weight,
            lang: lang.as_deref(),
            rtl: false,
            vertical: axis_vertical,
            letter_spacing: style.letter_spacing,
            word_spacing: style.word_spacing,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: self.font_context_for_style(style),
        };
        if !crate::text::allows_end_trim(ch, font, opts) {
            return None;
        }
        let features = [rustybuzz::Feature::new(
            rustybuzz::ttf_parser::Tag::from_bytes(if axis_vertical { b"vhal" } else { b"halt" }),
            1,
            ..,
        )];
        let compressed = crate::text::shape_run_with_pool(
            &last.shaped_text,
            font,
            ShapeOptions {
                extra_features: &features,
                ..opts
            },
            &self.face_pool,
        )
        .total_advance as f32;
        Some(compressed)
    }

    /// CSS Text 的行末标点压缩。对齐 Blink `ShapingLineBreaker::ShapeLine`：
    /// 用前缀到 `last_safe` 的 `LayoutUnit` 上取整宽度加上行末重整形（施加 `halt` / `vhal`）
    /// 的未取整单精度宽度，与可用空间（含 1/64 px 容差）比较，不在普通全宽标点放得下时触发。
    /// 竖排时直立的收尾标点改用 `vhal`（Blink `HanKerning` 按缓冲区方向选特性）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn end_trim(
        &self,
        items: &[InlineItem],
        para: ParagraphContext<'_>,
        measured: Option<f64>,
        available: f64,
        vertical: bool,
        trim_start: bool,
    ) -> bool {
        let Some(last) = items.last() else {
            return false;
        };
        let style = self.style(last.owner_elem);
        if measured.is_some_and(|width| {
            width <= available + 1. / 64. || width > available + style.font_size
        }) {
            return false;
        }
        let Some(compressed) = self.trimmed_end_advance(last, vertical) else {
            return false;
        };
        let width = measured
            .unwrap_or_else(|| self.measure_line_inline_size_at(items, vertical, para, trim_start));
        if width <= available + 1. / 64. || width > available + style.font_size {
            return false;
        }
        let last_edges: f64 = last.edges.iter().map(|e| e.advance).sum();
        let prefix_width = if items.len() > 1 {
            let prefix_para = ParagraphContext {
                before: para.before,
                after: &items[items.len() - 1..],
                tab_origin: para.tab_origin,
            };
            let w = self.measure_line_inline_size_at(
                &items[..items.len() - 1],
                vertical,
                prefix_para,
                trim_start,
            );
            if vertical {
                ceil_layout_unit(w)
            } else {
                w
            }
        } else {
            0.0
        };
        let available_space = (available + 1. / 64. - last_edges) as f32;
        (prefix_width as f32) + compressed <= available_space
    }

    /// 测量行尾重整形切片的未取整宽度（Blink `ShapeResult::Width()`，单精度 `f32`）。
    pub(super) fn measure_unsnapped_text_slice(
        &self,
        slice: &[InlineItem],
        para: ParagraphContext<'_>,
        trim_start: bool,
    ) -> f32 {
        if slice.is_empty() {
            return 0.0;
        }
        let indices: Vec<usize> = (0..slice.len()).collect();
        let mut total = 0.0;
        for sub in self.split_indexed_style_font_runs(slice, &indices, false) {
            let first = sub.item_indices[0];
            let end = *sub.item_indices.last().expect("子段非空") + 1;
            let (before, after) = line_shape_context(slice, first, end, para);
            let mut shaped = self.measure_subrun(
                &sub,
                false,
                prev_line_char(slice, first),
                next_line_char(slice, end),
                &slice[first],
                (&before, &after),
                trim_start && first == 0,
            );
            self.apply_text_autospace(
                &mut shaped,
                &sub,
                slice,
                end,
                false,
                self.style(sub.owner_elem).direction == Direction::Rtl,
            );
            total += shaped.total_advance;
        }
        total as f32
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn measure_subrun(
        &self,
        sub: &StyledFontSubrun,
        vertical: bool,
        prev_char: Option<char>,
        next_char: Option<char>,
        first: &InlineItem,
        context: (&str, &str),
        trim_line_start: bool,
    ) -> crate::text::ShapedRun {
        let style = self.style(sub.owner_elem);
        let start_feature = trim_line_start
            .then(|| {
                cjk_spacing_layout::line_start_trim_feature(&sub.text, vertical && sub.upright)
            })
            .flatten();
        let Some(font) = self.fonts.get(&sub.font_family) else {
            return crate::text::ShapedRun {
                font_family: sub.font_family.clone(),
                total_advance: 0.0,
                glyphs: Vec::new(),
            };
        };
        let lang = self.dom.effective_lang(sub.owner_elem);
        let shape_vert = vertical && sub.upright;
        let effective_font_size = self.subrun_effective_font_size(style, &sub.font_family);
        let script = if vertical {
            None
        } else {
            self.script_context(first)
        };
        let shape = |text: &str,
                     rtl: bool,
                     prev_char: Option<char>,
                     next_char: Option<char>,
                     before: &str,
                     after: &str,
                     base_features: &[rustybuzz::Feature]| {
            let mut feat_buf: Vec<rustybuzz::Feature> = Vec::new();
            let features = if style.punctuation_style == crate::style::PunctuationStyle::Kaiming {
                feat_buf.extend_from_slice(base_features);
                cjk_spacing_layout::push_kaiming_features(style, text, shape_vert, &mut feat_buf);
                feat_buf.as_slice()
            } else {
                base_features
            };
            let mut shaped = crate::text::shape_context_run_within_with_pool(
                text,
                font,
                ShapeOptions {
                    font_size: effective_font_size,
                    font_weight: style.font_weight,
                    rtl,
                    vertical: shape_vert,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: (!vertical || sub.upright)
                        && cjk_spacing_layout::should_trim_adjacent_for_style(style),
                    prev_char,
                    next_char,
                    extra_features: features,
                    font: self.font_context_for_style(style),
                },
                script,
                before,
                after,
                Some(&self.face_pool),
            );
            cjk_spacing_layout::apply_kaiming_punctuation(
                style,
                text,
                font,
                effective_font_size,
                shape_vert,
                &mut shaped,
            );
            shaped
        };
        let base_rtl = style.direction == Direction::Rtl;
        // 直立文字恒自上而下整形，与双向层级无关；侧转文字与横排一样按层级方向整形
        // （竖排列排布时按视觉段整形，见 `place_vertical_text_slice`）。
        if shape_vert {
            return shape(
                &sub.text,
                false,
                prev_char,
                next_char,
                context.0,
                context.1,
                start_feature.as_slice(),
            );
        }
        // 横排纯 LTR 文本免去 `bidi_visual_runs` 分配与 UAX #9 扫描。
        if !base_rtl && crate::text::is_pure_ltr_text(&sub.text) {
            return shape(
                &sub.text,
                false,
                prev_char,
                next_char,
                context.0,
                context.1,
                start_feature.as_slice(),
            );
        }
        // 横排按 UAX #9 解析出的方向逐段整形（Blink `InlineItemsBuilder` 在双向层级边界切分
        // 文本项，每项按自身层级的方向整形，断行器累加各项宽度），与排布时的视觉段一致；
        // 不能把 rtl 段落里的 LTR 文字整段按 RTL 整形。
        let mut runs = crate::text::bidi_visual_runs(&sub.text, style.direction);
        if runs.len() <= 1 {
            let rtl = runs.first().map_or(base_rtl, |r| r.rtl);
            return shape(
                &sub.text,
                rtl,
                prev_char,
                next_char,
                context.0,
                context.1,
                start_feature.as_slice(),
            );
        }
        runs.sort_by_key(|r| r.byte_start);
        let mut out = crate::text::ShapedRun {
            font_family: font.family.clone(),
            total_advance: 0.0,
            glyphs: Vec::new(),
        };
        for run in runs {
            let (a, b) = (run.byte_start, run.byte_end);
            let text = &sub.text[a..b];
            let prev = if a == 0 {
                prev_char
            } else {
                sub.text[..a].chars().next_back()
            };
            let next = if b == sub.text.len() {
                next_char
            } else {
                sub.text[b..].chars().next()
            };
            let before = if a == 0 { context.0 } else { &sub.text[..a] };
            let after = if b == sub.text.len() {
                context.1
            } else {
                &sub.text[b..]
            };
            let features: &[rustybuzz::Feature] = if a == 0 {
                start_feature.as_slice()
            } else {
                &[]
            };
            let mut part = shape(text, run.rtl, prev, next, before, after, features);
            for g in &mut part.glyphs {
                g.cluster_byte += a;
            }
            out.total_advance += part.total_advance;
            out.glyphs.extend(part.glyphs);
        }
        out
    }

    /// 基文、注音与同行普通文本复用整形结果，布局与绘制使用同一批字形。
    pub(super) fn shape_ruby_run(&self, items: &[InlineItem], vertical: bool) -> RubyRun {
        let mut out = RubyRun {
            advances: vec![0.0; items.len()],
            ..Default::default()
        };
        if items.is_empty() {
            return out;
        }
        // 原子盒不整形，按外边距盒宽度前进。
        let mut indices: Vec<usize> = Vec::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                out.advances[i] = self.line_atomic(&elem_id).map_or(0.0, |a| a.margin_width);
            } else {
                indices.push(i);
            }
        }
        let subruns = self.split_indexed_style_font_runs(items, &indices, vertical);
        self.shape_ruby_subruns(items, subruns, vertical, false, out)
    }

    pub(super) fn shape_ruby_run_with_trim(
        &self,
        items: &[InlineItem],
        vertical: bool,
        trim_start: bool,
    ) -> RubyRun {
        let mut out = RubyRun {
            advances: vec![0.0; items.len()],
            ..Default::default()
        };
        if items.is_empty() {
            return out;
        }
        let mut indices: Vec<usize> = Vec::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                out.advances[i] = self.line_atomic(&elem_id).map_or(0.0, |a| a.margin_width);
            } else {
                indices.push(i);
            }
        }
        let subruns = self.split_indexed_style_font_runs(items, &indices, vertical);
        self.shape_ruby_subruns(items, subruns, vertical, trim_start, out)
    }

    fn shape_ruby_subruns(
        &self,
        items: &[InlineItem],
        subruns: Vec<StyledFontSubrun>,
        vertical: bool,
        trim_start: bool,
        mut out: RubyRun,
    ) -> RubyRun {
        for sub in subruns {
            let style = self.style(sub.owner_elem);
            let Some(font) = self.fonts.get(&sub.font_family) else {
                continue;
            };
            let lang = self.dom.effective_lang(sub.owner_elem);
            let shape_vert = vertical && sub.upright;
            let effective_font_size = self.subrun_effective_font_size(style, &sub.font_family);
            let first_li = sub.item_indices[0];
            let last_li = *sub.item_indices.last().unwrap_or(&first_li);
            let mut features: Vec<rustybuzz::Feature> = Vec::new();
            if trim_start && first_li == 0 {
                features.extend(cjk_spacing_layout::line_start_trim_feature(
                    &sub.text, shape_vert,
                ));
            }
            cjk_spacing_layout::push_kaiming_features(style, &sub.text, shape_vert, &mut features);
            let has_rtl_script = !shape_vert
                && (style.direction == Direction::Rtl
                    || sub.text.chars().any(|ch| {
                        matches!(
                            ch,
                            '\u{0590}'..='\u{08FF}'
                                | '\u{FB1D}'..='\u{FDFF}'
                                | '\u{FE70}'..='\u{FEFF}'
                        )
                    }));
            let mut shaped = crate::text::shape_run_with_pool(
                &sub.text,
                font,
                ShapeOptions {
                    font_size: effective_font_size,
                    font_weight: style.font_weight,
                    rtl: has_rtl_script,
                    vertical: shape_vert,
                    lang: lang.as_deref(),
                    letter_spacing: style.letter_spacing,
                    word_spacing: style.word_spacing,
                    han_kerning: (!vertical || sub.upright)
                        && cjk_spacing_layout::should_trim_adjacent_for_style(style),
                    prev_char: super::prev_line_char(items, first_li),
                    next_char: super::next_line_char(items, last_li + 1),
                    extra_features: features.as_slice(),
                    font: self.font_context_for_style(style),
                },
                &self.face_pool,
            );
            cjk_spacing_layout::apply_kaiming_punctuation(
                style,
                &sub.text,
                font,
                effective_font_size,
                shape_vert,
                &mut shaped,
            );
            self.apply_text_autospace(&mut shaped, &sub, items, last_li + 1, shape_vert, false);
            let advs = distribute_glyph_advances(
                |pos| items[sub.item_indices[pos]].paint_owner(),
                &shaped.glyphs,
                &sub.local_ranges,
                has_rtl_script,
                shape_vert,
            );
            for (&li, adv) in sub.item_indices.iter().zip(advs) {
                out.advances[li] = adv;
            }
            out.shaped.push((sub, shaped));
        }
        out
    }

    /// 台湾横排注音也可采用直立字间专列，显式 over/under 保持普通上下轨道。
    pub(super) fn inter_character_enabled(&self, id: NodeId) -> bool {
        let st = self.style(id);
        !st.writing_mode.is_vertical()
            && st.ruby_inter_character.unwrap_or_else(|| {
                self.dom.effective_lang(id).is_some_and(|lang| {
                    let lang = lang.to_ascii_lowercase();
                    lang == "zh-tw" || lang.starts_with("zh-tw-") || lang.starts_with("zh-hant")
                })
            })
    }

    pub(super) fn inter_character_width(
        &self,
        base: &[InlineItem],
        ann_id: Option<NodeId>,
        ann: &[InlineItem],
    ) -> Option<f64> {
        let id = ann_id?;
        let st = self.style(id);
        if !self.inter_character_enabled(id) {
            return None;
        }
        let syl = parse_vertical_bopomofo(base, visible_ruby_text(ann))?;
        let width = self.resolve_font_metrics(st).line_height_normal;
        Some(
            crate::ruby::layout_bopomofo_vertical(
                &syl,
                self.style(base[0].owner_elem).font_size,
                st.font_size,
                width,
            )
            .total_width,
        )
    }

    /// 柱内候选和正式排版都按实际音节决定是否改用注音专列。
    /// 返回行内占位、横排专列额外宽度、是否使用竖排注音布局。
    pub(super) fn ruby_reading_size(
        &self,
        base: &[InlineItem],
        base_width: f64,
        reading: RubyReading<'_>,
        vertical: bool,
    ) -> (f64, Option<f64>, bool) {
        let RubyReading {
            items: ann,
            owner,
            primary,
            natural,
        } = reading;
        if !vertical && primary {
            if let Some(side) = self.inter_character_width(base, owner, ann) {
                return (0., Some(side), false);
            }
        }
        if vertical {
            if let (Some(syl), Some(id)) = (parse_vertical_bopomofo(base, ann), owner) {
                let style = self.style(id);
                let track = self.resolve_font_metrics(style).line_height_normal;
                let h = if base_width > 0. {
                    base_width
                } else {
                    self.style(base[0].owner_elem).font_size
                };
                let size = crate::ruby::layout_bopomofo_vertical(&syl, h, style.font_size, track);
                return (size.total_height, None, true);
            }
        }
        (natural, None, false)
    }

    // 显式块尺寸也参与列宽。嵌套块内部按自己的 text-align 排列文字。
    fn ruby_block_width(&self, id: NodeId, vertical: bool) -> Option<f64> {
        if self.dom.tag_name(id).is_none() || !self.is_block_level(id) {
            return None;
        }
        let style = self.style(id);
        self.resolve_length_raw(if vertical { style.height } else { style.width }, None)
    }
    pub(super) fn ruby_block_extents(
        &self,
        ruby_elem: NodeId,
        rt_elem: Option<NodeId>,
        rtc_elem: Option<NodeId>,
        vertical: bool,
    ) -> (f64, f64, f64) {
        let block_width = |id| self.ruby_block_width(id, vertical);
        let base_extent = self
            .dom
            .node(ruby_elem)
            .children
            .iter()
            .copied()
            .filter(|&id| self.dom.tag_name(id) == Some("rb"))
            .flat_map(|id| self.dom.node(id).children.iter().copied())
            .filter_map(block_width)
            .fold(0.0, f64::max);
        let child_extent = |elem: Option<NodeId>| {
            elem.map_or(0.0, |id| {
                self.dom
                    .node(id)
                    .children
                    .iter()
                    .copied()
                    .filter_map(block_width)
                    .fold(0.0, f64::max)
            })
        };
        let rt_extent = child_extent(rt_elem);
        let rtc_extent = child_extent(rtc_elem);
        (base_extent, rt_extent, rtc_extent)
    }

    /// 测量 `line_items[idx]` 对应的 `RubyColumn` 的基文/注音宽度、space-around 分配与探出量。
    ///
    /// `following` 是本行之后的段落内容（含行尾被裁掉的空格）。Blink 处理 ruby 柱之后的
    /// 第一个文本项时就提交末端探出（`CommitPendingEndOverhang`），即使该文本随后折到下一行，
    /// 所以位于行末的 ruby 柱仍按其后的文本计算末端探出。
    pub(super) fn measure_ruby_column(
        &self,
        line_items: &[InlineItem],
        idx: usize,
        vertical: bool,
        following: &[InlineItem],
    ) -> MeasuredRuby {
        self.measure_ruby_column_with(line_items, idx, vertical, following, true)
    }

    /// 同 [`Self::measure_ruby_column`]；`with_start` 为假时不求首端探出（见 `ruby_overhang`）。
    pub(super) fn measure_ruby_column_with(
        &self,
        line_items: &[InlineItem],
        idx: usize,
        vertical: bool,
        following: &[InlineItem],
        with_start: bool,
    ) -> MeasuredRuby {
        let InlinePayload::RubyColumn {
            ruby_elem,
            is_first_in_ruby,
            is_last_in_ruby,
            base_items,
            rt_elem,
            rt_items,
            rtc_elem,
            rtc_items,
            ..
        } = &line_items[idx].payload
        else {
            return MeasuredRuby::empty();
        };

        // 基文末尾可折叠的空格在行内保留，只有该列实际位于行尾时才折叠。
        let base_items = if line_items[idx + 1..].iter().all(|it| it.is_forced_break()) {
            &base_items[..trim_trailing_spaces(base_items, 0, base_items.len())]
        } else {
            base_items.as_slice()
        };
        let rt_items = visible_ruby_text(rt_items);
        let rtc_items = visible_ruby_text(rtc_items);
        let mut base = self.shape_ruby_run(base_items, vertical);
        let mut rt = self.shape_ruby_run(rt_items, vertical);
        let mut rtc = self.shape_ruby_run(rtc_items, vertical);
        let base_nat = base.advances.iter().sum::<f64>();
        let base_fs = self.style(*ruby_elem).font_size;
        let rt_fs = rt_elem.map_or(base_fs * 0.5, |id| self.style(id).font_size);
        let rtc_fs = rtc_elem.map_or(base_fs * 0.5, |id| self.style(id).font_size);

        // CLREQ §3.4.2 台湾直排注音符号（Bopomofo）：竖排单字注音自动按基文高度缩放排布在 1em 内，
        // 纵向占用不超过单字基文高，绝不撑开单个汉字的字距。
        let reading = |ann: &[InlineItem], id, primary, run: &RubyRun| {
            self.ruby_reading_size(
                base_items,
                base_nat,
                RubyReading {
                    items: ann,
                    owner: id,
                    primary,
                    natural: run.advances.iter().sum(),
                },
                vertical,
            )
        };
        let (rt_nat, side_width, bopomofo_rt) = reading(rt_items, *rt_elem, true, &rt);
        let (rtc_nat, _, bopomofo_rtc) = reading(rtc_items, *rtc_elem, false, &rtc);
        let block_width = |id| self.ruby_block_width(id, vertical);
        let (base_extent, rt_extent, rtc_extent) =
            self.ruby_block_extents(*ruby_elem, *rt_elem, *rtc_elem, vertical);
        let col_size = ceil_layout_unit(
            base_nat
                .max(rt_nat)
                .max(rtc_nat)
                .max(rt_extent)
                .max(rtc_extent)
                .max(base_extent),
        );
        let align = self.style(*ruby_elem).ruby_align;
        let block_align = |items: &[InlineItem], default| {
            let Some(first) = items
                .first()
                .filter(|it| block_width(it.owner_elem).is_some())
            else {
                return default;
            };
            let style = self.style(first.owner_elem);
            use crate::style::RubyAlign;
            match style.text_align_last.unwrap_or(style.text_align) {
                TextAlign::Center => RubyAlign::Center,
                TextAlign::Justify => RubyAlign::SpaceBetween,
                _ => RubyAlign::Start,
            }
        };
        base.justify(base_items, col_size, block_align(base_items, align), None);
        // Blink `ApplyJustificationInternal`：注音首尾合计内缩不超过两个注音字号。
        let rt_inset_cap = rt_elem.map(|id| floor_layout_unit(2.0 * self.style(id).font_size));
        rt.justify(
            rt_items,
            col_size,
            block_align(
                rt_items,
                rt_elem.map_or(align, |id| self.style(id).ruby_align),
            ),
            rt_inset_cap,
        );
        let rtc_inset_cap = rtc_elem.map(|id| floor_layout_unit(2.0 * self.style(id).font_size));
        rtc.justify(
            rtc_items,
            col_size,
            block_align(
                rtc_items,
                rtc_elem.map_or(align, |id| self.style(id).ruby_align),
            ),
            rtc_inset_cap,
        );

        let max_ann_nat = rt_nat.max(rtc_nat);
        let overhang_rt_items = if rtc_nat > rt_nat {
            rtc_items
        } else {
            rt_items
        };
        let overhang_fs = if rtc_nat > rt_nat { rtc_fs } else { rt_fs };

        // Blink `GetOverhang` / `CanApplyStartOverhang` / `CommitPendingEndOverhang`，见 `ruby_overhang`。
        let (start_overhang, end_overhang) = if max_ann_nat > base_nat {
            self.ruby_column_overhang(&ruby_overhang::RubyOverhangQuery {
                line_items,
                idx,
                vertical,
                following,
                ruby_elem: *ruby_elem,
                is_first_in_ruby: *is_first_in_ruby,
                is_last_in_ruby: *is_last_in_ruby,
                base_items,
                rt_items: overhang_rt_items,
                space: col_size - ceil_layout_unit(base_nat),
                align,
                rt_font_size: overhang_fs,
                with_start,
            })
        } else {
            (0.0, 0.0)
        };

        // 精确模式的基文和注音均按三轨外包尺寸占位。
        let exact =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
        let base_width = if exact
            || base_items.is_empty()
            || rt_extent > 0.0
            || rtc_extent > 0.0
            || base_extent > 0.0
            || align == crate::style::RubyAlign::Start
        {
            col_size
        } else {
            ceil_layout_unit(base.advances.iter().sum()).min(col_size)
        };
        let measured_col_size = if exact
            || side_width.is_some()
            || (rt_items.is_empty() && rtc_items.is_empty())
            || rt_extent > 0.0
            || rtc_extent > 0.0
            || bopomofo_rt
            || bopomofo_rtc
        {
            col_size
        } else if rtc_items.is_empty() {
            ceil_layout_unit(rt.advances.iter().sum()).min(col_size)
        } else {
            let rt_sum: f64 = rt.advances.iter().sum();
            let rtc_sum: f64 = rtc.advances.iter().sum();
            ceil_layout_unit(rt_sum.max(rtc_sum)).min(col_size)
        };
        MeasuredRuby {
            col_size: measured_col_size,
            start_overhang,
            end_overhang,
            advance: (base_width - start_overhang - end_overhang).max(0.0)
                + side_width.unwrap_or_default(),
            base,
            rt,
            rtc,
        }
    }

    /// 按 Blink `InlineItemsBuilder::EnterBlock` / `EnterInline` 把块容器与行内祖先的
    /// `direction` / `unicode-bidi` 注入为双向控制符后运行 UAX #9。没有任何上下文时与直接对
    /// 行文本运行等价，走原来的快速路径。
    pub(super) fn line_bidi_runs(
        &self,
        line_items: &[InlineItem],
        item_byte_ranges: &[(usize, usize)],
        line_str: &str,
        container_id: NodeId,
        container_style: &ComputedStyle,
    ) -> Vec<crate::text::VisualBidiRun> {
        use crate::writing_modes::{block_contexts, inline_contexts, BidiContext};
        let block = block_contexts(container_id, container_style);
        let mut any = !block.is_empty();
        let mut chains: Vec<Vec<BidiContext>> = Vec::with_capacity(line_items.len());
        for it in line_items {
            let mut ancestors: Vec<NodeId> = Vec::new();
            let mut cur = Some(it.owner_elem);
            while let Some(id) = cur {
                if id == container_id {
                    break;
                }
                // 只有行内盒（Blink `LayoutInline`）注入控制符；原子盒与块盒不参与。
                if self
                    .styles
                    .get(&id)
                    .is_some_and(|s| s.display == Display::Inline)
                {
                    ancestors.push(id);
                }
                cur = self.dom.node(id).parent;
            }
            let mut chain = block.clone();
            for &id in ancestors.iter().rev() {
                inline_contexts(id, &self.styles[&id], &mut chain);
            }
            any |= chain.len() > block.len();
            chains.push(chain);
        }
        if !any {
            return bidi_visual_runs(line_str, container_style.direction);
        }
        let pieces: Vec<((usize, usize), &[BidiContext])> = item_byte_ranges
            .iter()
            .copied()
            .zip(chains.iter().map(Vec::as_slice))
            .collect();
        crate::writing_modes::bidi_runs_with_contexts(line_str, &pieces, container_style.direction)
    }

    /// 一行（竖排为一列）按 UAX #9 重排后的视觉顺序（Blink `LogicalLineBuilder::BidiReorder`）：
    /// 视觉段从行左到行右排列，各段内的行内项保持逻辑顺序，`rtl` 段由调用方倒序摆放。
    /// 横排的行左是左边；竖排的行左是排版时的上边（Blink 行内排版恒以 LTR 的书写方向换算物理
    /// 坐标，`sideways-lr` 先自上而下排再镜像）。
    pub(super) fn line_visual_runs(
        &self,
        line_items: &[InlineItem],
        container_id: NodeId,
        container_style: &ComputedStyle,
    ) -> LineVisualOrder {
        // 1. 拼出单行逻辑字符串，并建立字符字节偏移 → line_items 下标映射。
        let mut line_str = String::new();
        let mut item_byte_ranges: Vec<(usize, usize)> = Vec::with_capacity(line_items.len());
        for it in line_items {
            let s = line_str.len();
            line_str.push_str(&it.shaped_text);
            let e = line_str.len();
            item_byte_ranges.push((s, e));
        }

        // 2. UAX #9 双向视觉重排（只有零长度项，如单独的 `<br>`，时按基础方向成一段）。
        let mut bidi_runs = self.line_bidi_runs(
            line_items,
            &item_byte_ranges,
            &line_str,
            container_id,
            container_style,
        );
        let has_rtl = bidi_runs.iter().any(|run| run.rtl);
        if bidi_runs.is_empty() {
            bidi_runs.push(crate::text::VisualBidiRun {
                byte_start: 0,
                byte_end: 0,
                rtl: container_style.direction == Direction::Rtl,
            });
        }
        let line_str_len = line_str.len();
        // UAX #9 L1：行尾的 `<br>`（Blink 文本内容里的换行符，段落分隔符）重置为段落嵌入层级，
        // 自成一段落在基础方向的视觉行尾；不能并入行尾那个逻辑段（例如 RTL 段落末尾的拉丁文）。
        let trailing_break = (line_str_len > 0)
            .then(|| line_items.len().checked_sub(1))
            .flatten()
            .filter(|&last| {
                line_items[last].is_forced_break() && item_byte_ranges[last].0 == line_str_len
            });
        let break_run = trailing_break.map(|_| {
            let rtl = container_style.direction == Direction::Rtl;
            let run = crate::text::VisualBidiRun {
                byte_start: line_str_len,
                byte_end: line_str_len,
                rtl,
            };
            if rtl {
                bidi_runs.insert(0, run);
                0
            } else {
                bidi_runs.push(run);
                bidi_runs.len() - 1
            }
        });

        let mut runs: Vec<LineVisualRun> = Vec::with_capacity(bidi_runs.len());
        for (run_idx, bidi_run) in bidi_runs.into_iter().enumerate() {
            let mut items: Vec<usize> = Vec::new();
            for (idx, &(bs, be)) in item_byte_ranges.iter().enumerate() {
                let in_range = if trailing_break == Some(idx) {
                    Some(run_idx) == break_run
                } else if Some(run_idx) == break_run {
                    false
                } else if bs < be {
                    // 项按首字节归段：跨段的项（例如层级不同的字符合成的 ruby 柱）不会被丢掉。
                    bs >= bidi_run.byte_start && bs < bidi_run.byte_end
                } else {
                    // 零长度项（`<br>` 等）归入其逻辑位置所在的段；位于行尾时归入以行尾结束的段。
                    bs >= bidi_run.byte_start
                        && (bs < bidi_run.byte_end
                            || (bs == line_str_len && bidi_run.byte_end == line_str_len))
                };
                if in_range {
                    items.push(idx);
                }
            }
            if !items.is_empty() {
                runs.push(LineVisualRun {
                    rtl: bidi_run.rtl,
                    items,
                });
            }
        }
        LineVisualOrder { runs, has_rtl }
    }

    /// `unicode-bidi: plaintext` 块容器中一行的基础方向（Blink `LineBreaker::ComputeBaseDirection`）：
    /// 段落以强制断行（`<br>`、保留的换行）分隔，取段首到段尾首个强字符，没有时为 LTR；
    /// 首段按 UAX #9 P2 跳过隔离内容。非 plaintext 容器返回 `None`。
    ///
    /// `paragraph` 记住上一次求得的段 `[start, end]` 与方向：同一段的后续行直接复用，不再
    /// 每行回扫到段首、重拼整段文本（行数 × 段长）。
    pub(super) fn plaintext_line_direction(
        &self,
        items: &[InlineItem],
        line_start: usize,
        container_style: &ComputedStyle,
        paragraph: &mut Option<(usize, usize, Direction)>,
    ) -> Option<Direction> {
        if container_style.unicode_bidi != crate::writing_modes::UnicodeBidi::Plaintext {
            return None;
        }
        if let Some((start, end, dir)) = *paragraph {
            if (start..=end).contains(&line_start) {
                return Some(dir);
            }
        }
        let is_break = |it: &InlineItem| it.is_forced_break() || it.shaped_text.contains('\n');
        let start = items[..line_start.min(items.len())]
            .iter()
            .rposition(is_break)
            .map_or(0, |i| i + 1);
        let end = items[start..]
            .iter()
            .position(is_break)
            .map_or(items.len(), |i| start + i);
        let text: String = items[start..end]
            .iter()
            .map(|it| it.shaped_text.as_str())
            .collect();
        let dir = crate::writing_modes::first_strong_direction(&text, start == 0)
            .unwrap_or(Direction::Ltr);
        *paragraph = Some((start, end, dir));
        Some(dir)
    }

    /// 排布一行（不含注音列）：UAX #9 视觉重排、逐段整形、对齐与两端对齐、原子盒与 `<br>`、
    /// 行内盒在一行上的水平盒边（外边距、边框、内边距）按物理方向挂到该盒在**视觉顺序**里
    /// 最左（line-left，物理左边 3）或最右（line-right，物理右边 1）的后代项上。
    ///
    /// 行内项构建时盒边按逻辑顺序挂在盒的首项 / 末项上，对应的物理侧按盒的 `direction` 取。
    /// 双向重排后逻辑首末项不一定在视觉两端：`direction: rtl` 的盒里只有一段 LTR 文字时，
    /// 起始边（右）挂在逻辑首项上，而它在视觉上是最左的字，盒边就落到了字之间。Blink
    /// `InlineLayoutStateStack`（inline_box_state.cc）在重排之后按盒的视觉范围放盒边：
    /// `BoxData` 的 line-left 边在盒最左的子项之前，line-right 边在最右的子项之后。
    /// 没有需要移动的盒边时返回 `None`。
    pub(super) fn edges_at_visual_extremes(
        &self,
        line_items: &[InlineItem],
        order: &LineVisualOrder,
        container: NodeId,
    ) -> Option<Vec<InlineItem>> {
        if line_items.iter().all(|it| it.edges.is_empty()) {
            return None;
        }
        let visual = order.visual_items();
        let mut rank = vec![usize::MAX; line_items.len()];
        for (pos, &(li, _)) in visual.iter().enumerate() {
            if li < rank.len() {
                rank[li] = pos;
            }
        }
        let mut moves: Vec<(usize, usize, usize)> = Vec::new();
        for (from, item) in line_items.iter().enumerate() {
            if rank[from] == usize::MAX {
                continue;
            }
            for (k, edge) in item.edges.iter().enumerate() {
                let inside = visual
                    .iter()
                    .map(|&(li, _)| li)
                    .filter(|&li| self.item_inside(&line_items[li], edge.elem, container));
                let target = match edge.side {
                    3 => inside.min_by_key(|&li| rank[li]),
                    1 => inside.max_by_key(|&li| rank[li]),
                    _ => None,
                };
                if let Some(to) = target.filter(|&to| to != from) {
                    moves.push((from, k, to));
                }
            }
        }
        if moves.is_empty() {
            return None;
        }
        let mut out = line_items.to_vec();
        let mut taken: Vec<Vec<usize>> = vec![Vec::new(); out.len()];
        for &(from, k, to) in &moves {
            let edge = line_items[from].edges[k];
            out[to].edges.push(edge);
            taken[from].push(k);
        }
        for (i, ks) in taken.into_iter().enumerate() {
            if ks.is_empty() {
                continue;
            }
            let kept: Vec<InlineEdge> = line_items[i]
                .edges
                .iter()
                .enumerate()
                .filter(|(k, _)| !ks.contains(k))
                .map(|(_, e)| *e)
                .collect();
            // 本项原有的盒边在前，移来的盒边追加在后。
            let moved_in: Vec<InlineEdge> = out[i].edges[line_items[i].edges.len()..].to_vec();
            out[i].edges = kept.into_iter().chain(moved_in).collect();
        }
        Some(out)
    }
}
