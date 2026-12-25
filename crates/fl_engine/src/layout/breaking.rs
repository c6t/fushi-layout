//! 断行机会、断字符号与折行空格。
use super::cjk_spacing_layout::CompressionIndex;
use super::*;

impl<'a> LayoutContext<'a> {
    /// 容器禁止软换行时，行内后代仍可用自己的 white-space 恢复换行。
    pub(super) fn has_wrappable_child(&self, items: &[InlineItem]) -> bool {
        items.iter().any(|it| self.item_allows_wrap(it))
    }

    pub(super) fn item_allows_wrap(&self, item: &InlineItem) -> bool {
        !matches!(
            self.style(item.owner_elem).white_space,
            WhiteSpace::Nowrap | WhiteSpace::Pre
        )
    }

    pub(super) fn resolve_font_metrics(&self, style: &ComputedStyle) -> FontMetrics {
        self.fonts.primary_font(&style.font_family).map_or_else(
            || {
                let asc = (style.font_size * 0.8).round();
                let desc = (style.font_size * 0.2).round();
                FontMetrics {
                    ascent: asc,
                    descent: desc,
                    line_gap: 0.0,
                    line_height_normal: (style.font_size * 1.2).round(),
                    typo_ascent: asc,
                    typo_descent: desc,
                }
            },
            |f| f.metrics(style.font_size),
        )
    }

    /// 通用断行算法（水平/竖排共用 ICU4X 词典断行与真实整形测量）。
    ///
    /// 断点来源：UAX #14 断行机会、`<br>` 强制断行、软连字符，以及 `hyphens: auto` 的断字点
    /// （后两者在行尾插入连字符，其宽度计入本行）。贪心取能放下的最后一个断点（与 Blink
    /// `ShapingLineBreaker` 一致：断字点只在溢出的词内才会晚于最后一个空格断点）。
    /// `for_min_content` 为真时只把 `overflow-wrap: anywhere` 视为词内可断（CSS Text 3 §5.5）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn compute_line_breaks(
        &self,
        container_id: NodeId,
        items: &[InlineItem],
        logical_buf: &str,
        container_style: &ComputedStyle,
        max_inline_size: f64,
        vertical: bool,
        for_min_content: bool,
    ) -> Vec<LineInfo> {
        self.compute_line_breaks_ext(
            container_id,
            items,
            logical_buf,
            container_style,
            max_inline_size,
            max_inline_size,
            vertical,
            for_min_content,
            None,
        )
    }

    /// [`Self::compute_line_breaks`] 的完整形式。
    ///
    /// - `indent_base`：解析 `text-indent` 百分比的行内尺寸。`text-wrap: balance` 以缩窄后的
    ///   可用宽度断行时（Blink `OverrideAvailableWidth`），缩进仍相对原可用宽度；
    /// - `probe`：出版模式在试排前记录全段断点表，复用整形数据。归档后端记录贪心断行经过的
    ///   机会与溢出行，供二分平衡与兼容打分使用（见 `text_wrap.rs`）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn compute_line_breaks_ext(
        &self,
        container_id: NodeId,
        items: &[InlineItem],
        logical_buf: &str,
        container_style: &ComputedStyle,
        max_inline_size: f64,
        indent_base: f64,
        vertical: bool,
        for_min_content: bool,
        mut probe: Option<&mut BreakProbe>,
    ) -> Vec<LineInfo> {
        // `max-content` 查询（可用宽为正无穷且无需记录打分探针）永远不会因超宽软折行，
        // 只在强制换行或注音内显式换行处分行。
        let has_wrappable_child = self.has_wrappable_child(items);
        // 只有行内子项都不可折行时才跳过软断点分析。
        let no_soft_wrap = matches!(
            container_style.white_space,
            WhiteSpace::Nowrap | WhiteSpace::Pre
        ) && !has_wrappable_child;
        if no_soft_wrap || (max_inline_size == f64::INFINITY && probe.is_none()) {
            let mut lines: Vec<LineInfo> = Vec::new();
            let mut s: usize = 0;
            while s < items.len() {
                while s < items.len() && items[s].is_space() {
                    s += 1;
                }
                if s >= items.len() {
                    break;
                }
                let mut e = s;
                while e < items.len() {
                    let forced = items[e].is_forced_break() || items[e].ends_line_in_ruby();
                    e += 1;
                    if forced {
                        break;
                    }
                }
                lines.push(LineInfo {
                    range: s..e,
                    trim_start: self.line_start_trim(items, s),
                    hyphen_owner: None,
                });
                s = e;
            }
            return lines;
        }
        let lang = self.dom.effective_lang(container_id);
        let exact =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
        // quirks 下 auto 宽单元格求内容尺寸时图片与相邻文字粘连（sticky_images.rs）。
        let sticky_images =
            for_min_content && self.is_sticky_images_quirk_for_content_size(container_id);
        let sticky_text =
            sticky_images.then(|| self.text_content_for_sticky_images(items, logical_buf));
        let logical_buf: &str = sticky_text.as_deref().unwrap_or(logical_buf);
        // CSS Text 的 word-break 适用于行内内容。保留整个段落的字符上下文，每种用到的取值
        // 各求一份整段断点底稿（逐元素过滤之前，容器取值排第一），再按各行内元素的样式
        // 过滤。行首重切词典段时只改底稿，再对受影响的区间重新过滤，过滤规则只有一处。
        use crate::style::WordBreak;
        let effective_ws = if matches!(
            container_style.white_space,
            WhiteSpace::Nowrap | WhiteSpace::Pre
        ) && has_wrappable_child
        {
            if items
                .iter()
                .any(|it| self.style(it.owner_elem).white_space == WhiteSpace::BreakSpaces)
            {
                WhiteSpace::BreakSpaces
            } else {
                WhiteSpace::Normal
            }
        } else {
            container_style.white_space
        };
        let opportunities = |mode: WordBreak| {
            line_break_opportunities_with_white_space(
                logical_buf,
                container_style.line_break,
                mode,
                effective_ws,
                lang.as_deref(),
            )
        };
        let mut drafts = vec![(
            container_style.word_break,
            opportunities(container_style.word_break),
        )];
        for mode in [WordBreak::Normal, WordBreak::KeepAll, WordBreak::BreakAll] {
            if mode != container_style.word_break
                && items
                    .iter()
                    .any(|item| self.style(item.owner_elem).word_break == mode)
            {
                drafts.push((mode, opportunities(mode)));
            }
        }
        let mut break_bytes = BTreeSet::new();
        self.apply_inline_break_styles(
            items,
            container_style,
            &drafts,
            0,
            0..=logical_buf.len(),
            &mut break_bytes,
        );
        let hyphen_points = if vertical && !exact {
            BTreeMap::new()
        } else {
            self.hyphenation_opportunities(items, logical_buf, &break_bytes)
        };
        let shape_data = (!for_min_content && max_inline_size.is_finite())
            .then(|| self.paragraph_shape_data(items, vertical));
        // 末行检查只查找本强制区间的尾端，不对每个断字点重复扫描整段。
        let mut ends = Vec::new();
        if exact
            && !for_min_content
            && container_style.hyphenate.limit_last == crate::style::HyphenateLimitLast::Always
        {
            for (i, item) in items.iter().enumerate() {
                if item.is_forced_break() {
                    ends.push((i, i));
                } else if item.ends_line_in_ruby() {
                    ends.push((i, i + 1));
                }
            }
        }
        // 检查 CSS Text 4 `hyphenate-limit-lines` 与 `hyphenate-limit-last` 是否允许在 `idx` 后断字。
        let hyphen_allowed = |owner: NodeId,
                              idx: usize,
                              last_word_of_paragraph: bool,
                              consecutive_hyphens: u16,
                              next_line: usize|
         -> bool {
            // CSS Text 4 §6.3.5 的连续行与末行限制作用于块容器，
            // 断字符号和断字词典仍取文字所属元素。
            let hyph_style = if exact {
                &container_style.hyphenate
            } else {
                &self.style(owner).hyphenate
            };
            if let Some(limit) = hyph_style.limit_lines {
                if limit == 0 || (!for_min_content && consecutive_hyphens >= limit) {
                    return false;
                }
            }
            if !for_min_content && hyph_style.limit_last == crate::style::HyphenateLimitLast::Always
            {
                if !exact && last_word_of_paragraph {
                    return false;
                }
                if exact && max_inline_size.is_finite() {
                    let mut next_start = idx + 1;
                    while next_start < items.len() && items[next_start].is_space() {
                        next_start += 1;
                    }
                    if next_start >= items.len() {
                        return false;
                    }
                    let para_end = ends
                        .get(ends.partition_point(|&(i, _)| i < next_start))
                        .map_or(items.len(), |&(_, end)| end);
                    let tail_end = trim_trailing_spaces(items, next_start, para_end);
                    if next_start >= tail_end {
                        return false;
                    }
                    // 后续元素可换字号、字距，不能用断字处的字号推算剩余行数。
                    let cloned = if vertical {
                        0.
                    } else {
                        self.cloned_start_size(container_id, items, next_start)
                    };
                    let origin = if vertical {
                        0.
                    } else {
                        cloned
                            + self.line_float_offset(
                                next_line,
                                max_inline_size,
                                container_style.direction == Direction::Rtl,
                            )
                    };
                    let avail = (self.line_width_at(next_line, max_inline_size) - cloned).max(0.);
                    let trim = self.line_start_trim(items, next_start);
                    let rem_w = shape_data
                        .as_ref()
                        .filter(|_| !vertical && !trim)
                        .and_then(|data| data.safe_width(next_start, tail_end))
                        .unwrap_or_else(|| {
                            self.measure_line_inline_size_at(
                                &items[next_start..tail_end],
                                vertical,
                                ParagraphContext::around(items, next_start, tail_end)
                                    .with_tab_origin(origin),
                                trim,
                            )
                        });
                    if rem_w <= avail + 1. / 64.
                        || self.fits_adjusted_end(
                            items,
                            shape_data.as_ref(),
                            container_style,
                            next_start,
                            tail_end,
                            vertical,
                            origin,
                            trim,
                            rem_w,
                            avail,
                            None,
                            para_end < items.len(),
                            true,
                            false,
                        )
                    {
                        return false;
                    }
                }
            }
            true
        };
        // 断在 `idx` 之后时若需插入连字符，返回连字符的样式元素。
        let hyphen_after = |line_start: usize,
                            idx: usize,
                            consecutive_hyphens: u16,
                            next_line: usize|
         -> Option<NodeId> {
            if idx + 1 >= items.len() || (exact && !self.item_allows_wrap(&items[idx])) {
                return None;
            }
            if items[idx].is_soft_hyphen() {
                let owner = items[idx].owner_elem;
                return (self.style(owner).hyphens != Hyphens::None
                    && hyphen_allowed(owner, idx, false, consecutive_hyphens, next_line))
                .then_some(owner);
            }
            let point = hyphen_points.get(&items[idx].buf_end)?;
            // Blink `ShouldHyphenate`：段落最后一个词只有在它是行首词（或整段只有这一个词）时才断字。
            if point.last_word_of_paragraph && items[line_start].buf_start < point.word_start {
                return None;
            }
            if !hyphen_allowed(
                point.owner,
                idx,
                point.last_word_of_paragraph,
                consecutive_hyphens,
                next_line,
            ) {
                return None;
            }
            Some(point.owner)
        };
        // Blink `AppendCandidates` 对每个词列出全部断字点，不套用 `ShouldHyphenate` 的段末词规则。
        let hyphen_candidate = |idx: usize| -> Option<NodeId> {
            if idx + 1 >= items.len() || (exact && !self.item_allows_wrap(&items[idx])) {
                return None;
            }
            if items[idx].is_soft_hyphen() {
                let owner = items[idx].owner_elem;
                return (self.style(owner).hyphens != Hyphens::None).then_some(owner);
            }
            hyphen_points
                .get(&items[idx].buf_end)
                .map(|point| point.owner)
        };

        let mut lines: Vec<LineInfo> = Vec::new();
        let mut line_start: usize = 0;
        // CSS Text 的原子行内盒边界有独立断行机会；UAX #14 在 U+FFFC 与标点
        // 相邻时会漏掉它们。空行内盒边距的占位项不属于原子对象。
        let atomic = |item: &InlineItem| {
            matches!(item.payload, InlinePayload::Atomic { .. }) && item.shaped_text == "\u{fffc}"
        };
        // UAX #14 LB11 / LB12 / LB12a：词连接符（WJ）与不断行粘连符（GL）两侧不断行，
        // 优先于原子盒边界的断行机会。
        let glue = |ch: Option<char>| {
            use icu_properties::{maps, LineBreak};
            ch.is_some_and(|ch| {
                matches!(
                    maps::line_break().get(ch),
                    LineBreak::WordJoiner | LineBreak::Glue
                )
            })
        };
        let atomic_break = |left: &InlineItem, right: &InlineItem| {
            if exact && !self.item_allows_wrap(left) && !self.item_allows_wrap(right) {
                return false;
            }
            if sticky_images {
                if let Some(can) = self.sticky_atomic_break(left, right, atomic) {
                    return can;
                }
            }
            (atomic(left) && !glue(right.shaped_text.chars().next()))
                || (atomic(right) && !glue(left.shaped_text.chars().next_back()))
        };

        // UAX #14 也会在 U+00AD 后给出断点。该位置必须经过断字限制，
        // 不能在禁止断字时再作为普通断点使用。hyphens:none 的空项不占缓冲区。
        let ordinary_break =
            |it: &InlineItem| !exact || !it.is_soft_hyphen() || it.buf_start == it.buf_end;
        // 出版模式在整段底稿上直接建图。不能只收集贪心路径经过的断点，
        // 也不能让它的连续断字数、越界快进或行首重切覆盖其他路径的候选。
        let mut publication = if exact { probe.take() } else { None };

        if let Some(record) = publication.as_deref_mut() {
            for (idx, pair) in items.windows(2).enumerate() {
                let hyphen = hyphen_candidate(idx);
                if (ordinary_break(&pair[0]) && break_bytes.contains(&pair[0].buf_end))
                    || atomic_break(&pair[0], &pair[1])
                    || hyphen.is_some()
                {
                    record.candidates.insert(idx + 1, hyphen);
                }
            }
        }
        while line_start < items.len() {
            while line_start < items.len() && items[line_start].is_space() {
                line_start += 1;
            }
            if line_start >= items.len() {
                break;
            }
            // Blink 在每行开头重设 ICU 断行器的起点，行首所在的词典段从这里重新切分。
            // 重切的是各 word-break 底稿，受影响的区间再经同样的逐元素过滤。
            if !lines.is_empty() {
                let at = items[line_start].buf_start;
                let mut changed: Option<(usize, usize)> = None;
                for (mode, draft) in &mut drafts {
                    if let Some(range) = crate::text::resegment_dictionary_at_line_start(
                        logical_buf,
                        at,
                        container_style.line_break,
                        *mode,
                        lang.as_deref(),
                        draft,
                    ) {
                        changed = Some(changed.map_or((range.start, range.end), |(lo, hi)| {
                            (lo.min(range.start), hi.max(range.end))
                        }));
                    }
                }
                if let Some((lo, hi)) = changed {
                    self.apply_inline_break_styles(
                        items,
                        container_style,
                        &drafts,
                        line_start,
                        lo..=hi,
                        &mut break_bytes,
                    );
                }
            }

            // 本行起点之后记下的断行机会来自上一行越界后的试探，按本行的行首状态重新求。
            if let Some(probe) = probe.as_deref_mut() {
                probe.candidates.retain(|&offset, _| offset <= line_start);
            }
            // 统计紧邻本行之前的连续连字符行数（供 `hyphenate-limit-lines` 使用）。
            let consecutive_hyphens = u16::try_from(
                lines
                    .iter()
                    .rev()
                    .take_while(|line| line.hyphen_owner.is_some())
                    .count(),
            )
            .unwrap_or(u16::MAX);
            let next_line = lines.len() + 1;
            let indent = line_indent(container_style, indent_base, lines.is_empty());
            // 浮动逐行排除区给出的本行宽度（缩进百分比仍相对整个内容宽度）。
            let line_size = if for_min_content {
                max_inline_size
            } else {
                // 竖排同样经由逐行区间读取本列的可用高度（vertical_floats.rs）。
                self.line_width_at(lines.len(), max_inline_size)
            };
            // 制表位原点：缩进 + 浮动让出的偏移（Blink `position_` 从缩进起算，见 `tab_stops`）。
            let float_offset = if for_min_content || vertical {
                0.
            } else {
                self.line_float_offset(
                    lines.len(),
                    max_inline_size,
                    container_style.direction == Direction::Rtl,
                )
            };
            let max_inline_size = (line_size - indent).max(0.);
            // `box-decoration-break: clone`：续行开头先放下仍开着的行内盒的起始边
            // （Blink `RecalcClonedBoxDecorations` 把它计入 position_）。
            let cloned_start = if vertical || lines.is_empty() {
                0.
            } else {
                self.cloned_start_size(container_id, items, line_start)
            };
            let max_inline_size = (max_inline_size - cloned_start).max(0.);
            let tab_origin = indent + float_offset + cloned_start;
            let fits = |w: f64| w <= max_inline_size + (1.0 / 64.0);
            // 行首开标点挤压会改变整行宽度，候选测量与最终排布使用同一判定。
            let trim_start = self.line_start_trim(items, line_start);
            let mut best: Option<(usize, Option<NodeId>)> = None;
            let mut first_overflow: Option<(usize, Option<NodeId>)> = None;
            // 是否因后一个断行机会放不下而结束本行（区别于到段尾或强制换行）。
            let mut overflowed = false;
            // 行内项 `idx` 之后是否为（未被连字符推迟的）断行机会。
            let soft_break_after = |idx: usize| {
                ordinary_break(&items[idx])
                    && break_bytes.contains(&items[idx].buf_end)
                    && !(idx == line_start
                        && self.style(items[idx].owner_elem).word_break == WordBreak::BreakAll
                        && container_style.line_break != crate::style::LineBreak::Anywhere
                        && crate::text::joins_initial_hyphen(
                            &items[idx].shaped_text,
                            &logical_buf[items[idx].buf_end..],
                        ))
            };
            let forced_after = |idx: usize| {
                let next_idx = idx + 1;
                items[idx].is_forced_break()
                    || items[idx].ends_line_in_ruby()
                    // 接续排版在上一段排版的行首处断行（固有尺寸的测量不受影响）。
                    || (max_inline_size.is_finite()
                        && !for_min_content
                        && self.resumes_line_at(container_id, items, next_idx))
            };
            let prev_line_forced = lines
                .last()
                .is_some_and(|l| l.range.end > 0 && items[l.range.end - 1].is_forced_break());
            if let Some(shape_data) = shape_data
                .as_ref()
                .filter(|_| !vertical && !lines.is_empty() && !prev_line_forced)
            {
                if let Some(bo) = self.unsafe_line_start_break(
                    items,
                    shape_data,
                    line_start,
                    max_inline_size,
                    tab_origin,
                    trim_start,
                    |idx| {
                        let next_idx = idx + 1;
                        let hyphen = hyphen_after(line_start, idx, consecutive_hyphens, next_line);
                        let is_break = next_idx == items.len()
                            || atomic_break(&items[idx], &items[next_idx])
                            || soft_break_after(idx)
                            || hyphen.is_some();
                        is_break.then_some(hyphen)
                    },
                    forced_after,
                ) {
                    if let Some(probe) = probe.as_deref_mut() {
                        for idx in line_start..bo {
                            let next_idx = idx + 1;
                            let hyphen =
                                hyphen_after(line_start, idx, consecutive_hyphens, next_line);
                            let is_break = next_idx == items.len()
                                || atomic_break(&items[idx], &items[next_idx])
                                || soft_break_after(idx)
                                || hyphen.is_some();
                            let candidate_hyphen = hyphen.or_else(|| hyphen_candidate(idx));
                            if is_break || candidate_hyphen.is_some() {
                                probe.candidates.insert(next_idx, candidate_hyphen);
                            }
                        }
                    }
                    best = Some((bo, None));
                    overflowed = true;
                }
            }
            let compute_fit_end = |next_idx: usize, forced: bool| -> usize {
                self.candidate_fit_end(items, logical_buf, line_start, next_idx, forced)
            };
            let evaluate_candidate =
                |next_idx: usize, forced: bool, hyphen: Option<NodeId>| -> bool {
                    let fit_end = compute_fit_end(next_idx, forced);
                    let mut w = self.measure_line_inline_size_at(
                        &items[line_start..fit_end],
                        vertical,
                        ParagraphContext::around(items, line_start, fit_end)
                            .with_tab_origin(tab_origin),
                        trim_start,
                    );
                    if let Some(owner) = hyphen {
                        w += self.hyphen_advance(owner);
                    }
                    let mut candidate_fits = fits(w);
                    // 对齐 Blink `ShapingLineBreaker::ShapeLine` 的不安全行尾重整形校验：
                    // 断点落在同一文本节点内部且后一项带 `unsafe_to_break` 时，回退到前一个安全点，
                    // 检查 `safe_width(LayoutUnit) + reshaped_tail(f32) <= available_space`。
                    if candidate_fits
                        && !vertical
                        && !forced
                        && hyphen.is_none()
                        && fit_end == next_idx
                        && next_idx < items.len()
                        && !items[fit_end - 1].is_space()
                        && same_text_node(&items[fit_end - 1], &items[fit_end])
                    {
                        if let Some(shape_data) = shape_data.as_ref() {
                            let safe = &shape_data.safe_before;
                            if !safe[fit_end] {
                                let mut last_safe = fit_end;
                                while last_safe > line_start && !safe[last_safe] {
                                    last_safe -= 1;
                                }
                                if last_safe > line_start {
                                    let safe_width = self.measure_line_inline_size_at(
                                        &items[line_start..last_safe],
                                        false,
                                        ParagraphContext {
                                            before: &items[..line_start],
                                            after: &items[last_safe..],
                                            tab_origin,
                                        },
                                        trim_start,
                                    );
                                    let tail_width = self.measure_unsnapped_text_slice(
                                        &items[last_safe..fit_end],
                                        ParagraphContext {
                                            before: &items[..last_safe],
                                            after: &[],
                                            tab_origin: 0.0,
                                        },
                                        false,
                                    );
                                    let tail_edges: f64 = items[last_safe..fit_end]
                                        .iter()
                                        .flat_map(|it| it.edges.iter())
                                        .map(|e| e.advance)
                                        .sum();
                                    let available_space =
                                        max_inline_size + (1.0 / 64.0) - tail_edges;
                                    candidate_fits =
                                        tail_width <= (available_space - safe_width) as f32;
                                }
                            }
                        }
                    }
                    candidate_fits
                        || self.fits_adjusted_end(
                            items,
                            shape_data.as_ref(),
                            container_style,
                            line_start,
                            fit_end,
                            vertical,
                            tab_origin,
                            trim_start,
                            w,
                            max_inline_size,
                            hyphen,
                            forced,
                            exact,
                            for_min_content,
                        )
                };
            // O(L) 快进：基于整段一次整形得到的前缀和，跳过远低于可用行宽的前缀断点，
            // 只在逼近行宽边界时做精确整形复核，消除 CJK / 多断点文本上的 O(L²) 重复整形。
            // 存在负间距、制表符或 `line-break: anywhere` 时退回逐点扫描，保证边界条件完全等价。
            let mut idx = if best.is_some() {
                items.len()
            } else {
                line_start
            };
            let mut known_overflow: Option<usize> = None;
            if best.is_none()
                && container_style.line_break != crate::style::LineBreak::Anywhere
                && items.len().saturating_sub(line_start) > 2
            {
                if let Some(sd) = shape_data
                    .as_ref()
                    .filter(|s| !s.has_negative && !s.has_tab)
                {
                    let base_margin = (if sd.has_rtl_or_complex { 3.0 } else { 1.5 })
                        * sd.max_font_size
                        + sd.max_ruby_overhang
                        + 2.0;
                    let mut safe_cand: Option<(usize, usize)> = None;
                    let mut safe_breaks: usize = 0;
                    let mut target_cand: Option<(usize, usize)> = None;
                    let mut target_breaks: usize = 0;
                    let mut scan = line_start;
                    while scan < items.len() {
                        let next_idx = scan + 1;
                        if forced_after(scan) {
                            break;
                        }
                        let hyphen = hyphen_after(line_start, scan, consecutive_hyphens, next_line);
                        if hyphen.is_some() {
                            break;
                        }
                        let is_break = next_idx == items.len()
                            || atomic_break(&items[scan], &items[next_idx])
                            || soft_break_after(scan);
                        if is_break {
                            let fit_end = compute_fit_end(next_idx, false);
                            let est = sd.prefix_adv[fit_end] - sd.prefix_adv[line_start];
                            let owner_slack = (sd.owner_change_prefix[fit_end]
                                - sd.owner_change_prefix[line_start]
                                + 1) as f64
                                / 64.0;
                            if est + base_margin + owner_slack <= max_inline_size {
                                safe_cand = Some((scan, next_idx));
                                safe_breaks += 1;
                            }
                            if est <= max_inline_size + (1.0 / 64.0) {
                                target_cand = Some((scan, next_idx));
                                target_breaks += 1;
                            } else {
                                break;
                            }
                        }
                        scan = next_idx;
                    }
                    let mut jumped = false;
                    // 非复杂双向段落直接试探前缀和跨越行宽前的最后一个断点：命中时每行仅需 1~2 次
                    // 精确整形（而非停在安全余量后再逐字试探 4~5 次）；若因边界调整溢出则记录
                    // `known_overflow` 并回退到保守安全断点。
                    if !sd.has_rtl_or_complex && target_breaks >= 2 {
                        if let Some((t_idx, t_next)) = target_cand {
                            if evaluate_candidate(t_next, false, None) {
                                if let Some(probe) = probe.as_deref_mut() {
                                    for p_idx in line_start..=t_idx {
                                        let p_next = p_idx + 1;
                                        let p_break = p_next == items.len()
                                            || atomic_break(&items[p_idx], &items[p_next])
                                            || soft_break_after(p_idx);
                                        let p_cand_hyphen = hyphen_candidate(p_idx);
                                        if p_break || p_cand_hyphen.is_some() {
                                            probe.candidates.insert(p_next, p_cand_hyphen);
                                        }
                                    }
                                }
                                best = Some((t_next, None));
                                idx = t_next;
                                jumped = true;
                            } else {
                                known_overflow = Some(t_next);
                            }
                        }
                    }
                    if !jumped && safe_breaks >= 2 {
                        if let Some((skip_idx, skip_next)) = safe_cand {
                            if evaluate_candidate(skip_next, false, None) {
                                if let Some(probe) = probe.as_deref_mut() {
                                    for p_idx in line_start..=skip_idx {
                                        let p_next = p_idx + 1;
                                        let p_break = p_next == items.len()
                                            || atomic_break(&items[p_idx], &items[p_next])
                                            || soft_break_after(p_idx);
                                        let p_cand_hyphen = hyphen_candidate(p_idx);
                                        if p_break || p_cand_hyphen.is_some() {
                                            probe.candidates.insert(p_next, p_cand_hyphen);
                                        }
                                    }
                                }
                                best = Some((skip_next, None));
                                idx = skip_next;
                            }
                        }
                    }
                }
            }
            while idx < items.len() {
                let next_idx = idx + 1;
                let forced = forced_after(idx);
                let hyphen = hyphen_after(line_start, idx, consecutive_hyphens, next_line);
                // anywhere 可在 SHY 前断行，但已有更早合法断点时，应先把连字符的
                // 宽度计入当前候选。放不下就退回前一断点，不把零宽 SHY 推到行首。
                let defer_to_hyphen = best.is_some()
                    && container_style.line_break == crate::style::LineBreak::Anywhere
                    && items.get(next_idx).is_some_and(|next| {
                        next.is_soft_hyphen()
                            && self.style(next.owner_elem).hyphens != Hyphens::None
                    });
                let is_break_after = next_idx == items.len()
                    || forced
                    || atomic_break(&items[idx], &items[next_idx])
                    || (!defer_to_hyphen && soft_break_after(idx))
                    || hyphen.is_some();
                if let Some(probe) = probe.as_deref_mut() {
                    let candidate_hyphen = hyphen.or_else(|| hyphen_candidate(idx));
                    if !forced && (is_break_after || candidate_hyphen.is_some()) {
                        probe.candidates.insert(next_idx, candidate_hyphen);
                    }
                }
                if is_break_after {
                    let fits_cand =
                        if !forced && hyphen.is_none() && known_overflow == Some(next_idx) {
                            false
                        } else {
                            evaluate_candidate(next_idx, forced, hyphen)
                        };
                    if fits_cand {
                        best = Some((next_idx, hyphen));
                        if forced {
                            break;
                        }
                    } else {
                        if best.is_none() {
                            first_overflow = Some((next_idx, hyphen));
                        }
                        overflowed = true;
                        break;
                    }
                }
                idx = next_idx;
            }

            let (end, hyphen_owner) = match best {
                Some((end, None)) if overflowed => (
                    break_at_non_hangable_run_end(items, logical_buf, line_start, end),
                    None,
                ),
                Some(b) => b,
                None => {
                    // Blink `HandleOverflow` 让本行溢出或以词内断行重试，二者都关闭打分断行与
                    // 二分平衡（`disable_score_line_break_` / `disable_bisect_line_break_`）。
                    if let Some(probe) = probe.as_deref_mut() {
                        probe.overflow_starts.insert(line_start);
                    }
                    // 第一个合法断点就超宽：`overflow-wrap: break-word / anywhere` 时在词内
                    // 按字素簇截断（同时尊重行内子元素覆盖的 `overflow-wrap`），否则整个不可断词放进本行。
                    let item_wrap = items.get(line_start).map_or(OverflowWrap::Normal, |it| {
                        self.style(it.owner_elem).overflow_wrap
                    });
                    let effective_wrap = match (container_style.overflow_wrap, item_wrap) {
                        (OverflowWrap::Anywhere, _) | (_, OverflowWrap::Anywhere) => {
                            OverflowWrap::Anywhere
                        }
                        (OverflowWrap::BreakWord, _) | (_, OverflowWrap::BreakWord) => {
                            OverflowWrap::BreakWord
                        }
                        _ => OverflowWrap::Normal,
                    };
                    let allow_midword = match effective_wrap {
                        OverflowWrap::Anywhere => true,
                        OverflowWrap::BreakWord => !for_min_content,
                        OverflowWrap::Normal => false,
                    };
                    // Blink `ShapingLineBreaker::ShapeLine`：溢出时从候选断点
                    // `max(candidate_break, start + 1)` 起找下一个断行机会，候选断点之前（与行首
                    // 同在一个字形簇里）的机会被跳过。min-content 走 Blink
                    // `HandleTextForFastMinContent`，逐个断行机会量词宽，不经过这一步。
                    let (legal_end, legal_hyphen) = match first_overflow {
                        Some((end, hyphen)) if !vertical && !for_min_content => {
                            let floor =
                                self.overflow_break_floor(items, line_start, end, max_inline_size);
                            if end > floor {
                                (end, hyphen)
                            } else {
                                (floor..items.len())
                                    .find_map(|idx| {
                                        let next_idx = idx + 1;
                                        let hyphen = hyphen_after(
                                            line_start,
                                            idx,
                                            consecutive_hyphens,
                                            next_line,
                                        );
                                        (next_idx == items.len()
                                            || items[idx].is_forced_break()
                                            || items[idx].ends_line_in_ruby()
                                            || atomic_break(&items[idx], &items[next_idx])
                                            || soft_break_after(idx)
                                            || hyphen.is_some())
                                        .then_some((next_idx, hyphen))
                                    })
                                    .unwrap_or((items.len(), None))
                            }
                        }
                        other => other.unwrap_or((items.len(), None)),
                    };
                    if allow_midword && legal_end > line_start + 1 {
                        // `Exact` 模式下词内应急截断必须按完整 Akshara 音节簇步进，
                        // 绝不拆碎婆罗米系/缅/高棉/泰/老挝/藏文正字法音节。
                        let word_has_non_ascii = exact
                            && items[line_start..legal_end]
                                .iter()
                                .any(|it| !it.shaped_text.is_ascii());
                        let akshara_bounds = word_has_non_ascii
                            .then(|| crate::akshara::akshara_boundaries(logical_buf));
                        let inside_akshara = |idx: usize| -> bool {
                            if exact
                                && (!self.item_allows_wrap(&items[idx - 1])
                                    || !self.item_allows_wrap(&items[idx])
                                    || self.joins_japanese_digits(items, idx))
                            {
                                return true;
                            }
                            let Some(bounds) = akshara_bounds.as_deref() else {
                                return false;
                            };
                            let pos = items[idx].buf_start;
                            pos > 0
                                && pos < logical_buf.len()
                                && (bounds.binary_search(&pos).is_err()
                                    || crate::text::protected_script_boundary(
                                        logical_buf,
                                        pos,
                                        container_style.line_break
                                            == crate::style::LineBreak::Loose,
                                    ))
                        };
                        let mut fit_end = line_start + 1;
                        while fit_end < legal_end && inside_akshara(fit_end) {
                            fit_end += 1;
                        }
                        while fit_end < legal_end {
                            let mut next_end = fit_end + 1;
                            while next_end < legal_end && inside_akshara(next_end) {
                                next_end += 1;
                            }
                            let w = self.measure_line_inline_size_at(
                                &items[line_start..next_end],
                                vertical,
                                ParagraphContext::around(items, line_start, next_end)
                                    .with_tab_origin(tab_origin),
                                trim_start,
                            );
                            if fits(w) {
                                fit_end = next_end;
                            } else {
                                break;
                            }
                        }
                        if fit_end >= legal_end {
                            (legal_end, legal_hyphen)
                        } else {
                            (fit_end, None)
                        }
                    } else {
                        (legal_end, legal_hyphen)
                    }
                }
            };

            lines.push(LineInfo {
                range: line_start..end,
                trim_start,
                hyphen_owner,
            });
            line_start = end;
        }
        if let Some(record) = publication {
            record.shape = shape_data;
        }
        lines
    }

    pub(super) fn candidate_fit_end(
        &self,
        items: &[InlineItem],
        logical_buf: &str,
        line_start: usize,
        next_idx: usize,
        forced: bool,
    ) -> usize {
        let mut fit_end = hang_trailing_white_space(items, logical_buf, line_start, next_idx);
        // CSS Text §4.1.3：pre-wrap 软折行时，行尾保留的空格悬挂；
        // 它们仍然在当前行生成矩形，break-spaces 则必须占用可用宽度。
        if next_idx < items.len() && !forced {
            while fit_end > line_start {
                let tail = &items[fit_end - 1];
                if tail.shaped_text != " "
                    || self.style(tail.owner_elem).white_space != WhiteSpace::PreWrap
                {
                    break;
                }
                fit_end -= 1;
            }
        }
        fit_end
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn fits_adjusted_end(
        &self,
        items: &[InlineItem],
        measured: Option<&ParagraphShapeData>,
        container_style: &ComputedStyle,
        line_start: usize,
        fit_end: usize,
        vertical: bool,
        tab_origin: f64,
        trim_start: bool,
        w: f64,
        max_inline_size: f64,
        hyphen: Option<NodeId>,
        forced: bool,
        exact: bool,
        for_min_content: bool,
    ) -> bool {
        // JLREQ §3.8.2 ぶら下がり / CSS Text 4 §9.2 `hanging-punctuation: allow-end | force-end`：
        // `Exact` 模式下，行末单个可见句读（`force-end` 含闭标点）扣除后若前缀放得下，
        // 允许该标点悬挂于本行行尾外缘（总宽不超过可用宽 + 1em）。
        if exact
            && !for_min_content
            && (container_style.hanging_punctuation.allow_end
                || container_style.hanging_punctuation.force_end)
            && !forced
            && hyphen.is_none()
            && fit_end > line_start
        {
            let last = &items[fit_end - 1];
            if last.is_plain_text() && !last.is_space() && !last.is_soft_hyphen() {
                if let Some(ch) = last.shaped_text.chars().next() {
                    let hangable = crate::text::cjk_spacing::is_hanging_stop_or_comma(ch)
                        || (container_style.hanging_punctuation.force_end
                            && crate::text::cjk_spacing::is_hanging_close_punct(ch));
                    let font_size = self.style(last.owner_elem).font_size;
                    if hangable && w <= max_inline_size + font_size + (1.0 / 64.0) {
                        let w_without_hang = self.measure_line_inline_size_at(
                            &items[line_start..fit_end - 1],
                            vertical,
                            ParagraphContext::around(items, line_start, fit_end - 1)
                                .with_tab_origin(tab_origin),
                            trim_start,
                        );
                        if w_without_hang <= max_inline_size + 1. / 64. {
                            return true;
                        }
                    }
                }
            }
        }
        let need = w - max_inline_size;
        if exact && !for_min_content && CompressionIndex::enabled(container_style, need) {
            let fresh = || {
                self.compression_plan(&items[line_start..fit_end], container_style, need)
                    .is_some()
            };
            let fits = if let Some(data) = measured {
                let index = data
                    .compression
                    .get_or_init(|| self.compression_index(items));
                let fits = index.fits(line_start, fit_end, need);
                debug_assert_eq!(fits, fresh(), "追込区间 {line_start}..{fit_end}");
                fits
            } else {
                fresh()
            };
            if fits {
                return true;
            }
        }
        !for_min_content
            && hyphen.is_none()
            && self.end_trim(
                &items[line_start..fit_end],
                ParagraphContext::around(items, line_start, fit_end).with_tab_origin(tab_origin),
                Some(w),
                max_inline_size,
                vertical,
                trim_start,
            )
    }

    /// 计算非普通文本项的前进量，并保留注音借宽和纵中横字号对剪枝的约束。
    fn measure_shape_object(
        &self,
        items: &[InlineItem],
        i: usize,
        vertical: bool,
        max_font_size: &mut f64,
        max_ruby_overhang: &mut f64,
    ) -> (f64, bool) {
        let mut width = 0.;
        let mut borrows = false;
        match &items[i].payload {
            InlinePayload::RubyColumn { .. } => {
                let m = self.measure_ruby_column(items, i, vertical, &items[i + 1..]);
                borrows = m.start_overhang != 0. || m.end_overhang != 0.;
                width = m.advance;
                *max_ruby_overhang = max_ruby_overhang.max(m.start_overhang);
            }
            InlinePayload::TextCombine { elem_id, .. } => {
                let fs = self.style(*elem_id).font_size;
                width = fs;
                *max_font_size = max_font_size.max(fs);
            }
            InlinePayload::Atomic { elem_id } => {
                width = self.line_atomic(elem_id).map_or(0.0, |a| {
                    if vertical {
                        a.margin_height
                    } else {
                        a.margin_width
                    }
                });
            }
            InlinePayload::ListMarker { width: marker } => {
                width = *marker;
            }
            InlinePayload::ForcedBreak { .. } | InlinePayload::Text { .. } => {}
        }
        (width, borrows)
    }

    /// 整段不折行时的字符位置、安全断行表与前缀行进和（对齐 Blink `ShapeResult::ComputePositionData`）。
    pub(super) fn paragraph_shape_data(
        &self,
        items: &[InlineItem],
        vertical: bool,
    ) -> ParagraphShapeData {
        let mut widths = WidthMeasurements::new(items.len(), vertical);
        let mut cluster_advances = Vec::new();
        let mut has_negative = false;
        let mut has_tab = false;
        let mut has_rtl_or_complex = false;
        let mut max_font_size = 0.0_f64;
        let mut max_ruby_overhang = 0.0_f64;
        let mut runs: Vec<TextNodePositions> = Vec::new();
        let mut open: Option<TextNodePositions> = None;

        let para = ParagraphContext::around(items, 0, items.len());
        let mut i = 0;
        while i < items.len() {
            let style_i = self.style(items[i].owner_elem);
            max_font_size = max_font_size.max(style_i.font_size);
            if style_i.letter_spacing < 0.0 || style_i.word_spacing < 0.0 {
                has_negative = true;
            }
            if !vertical && tab_stops::is_preserved_tab(&items[i]) {
                has_tab = true;
                flush_positions(&mut open, &mut runs);
                i += 1;
                continue;
            }
            if !items[i].is_plain_text() {
                flush_positions(&mut open, &mut runs);
                (widths.item_adv[i], widths.unsafe_items[i]) = self.measure_shape_object(
                    items,
                    i,
                    vertical,
                    &mut max_font_size,
                    &mut max_ruby_overhang,
                );
                i += 1;
                continue;
            }
            let start = i;
            while i < items.len()
                && items[i].is_plain_text()
                && (vertical || !tab_stops::is_preserved_tab(&items[i]))
            {
                let st = self.style(items[i].owner_elem);
                max_font_size = max_font_size.max(st.font_size);
                if st.letter_spacing < 0.0 || st.word_spacing < 0.0 {
                    has_negative = true;
                }
                i += 1;
            }
            let indices: Vec<usize> = (start..i).collect();
            for sub in self.split_indexed_style_font_runs(items, &indices, vertical) {
                let first = sub.item_indices[0];
                let end = *sub.item_indices.last().expect("子段非空") + 1;
                let (before, after) = line_shape_context(items, first, end, para);
                let mut shaped = self.measure_subrun(
                    &sub,
                    vertical,
                    prev_line_char(items, first),
                    next_line_char(items, end),
                    &items[first],
                    (&before, &after),
                    first == 0 && self.line_start_trim(items, 0),
                );
                let is_rtl = !vertical && self.style(sub.owner_elem).direction == Direction::Rtl;
                has_rtl_or_complex |= is_rtl;

                let joined = widths.record(self, &sub, &mut shaped, items, is_rtl);
                if vertical || is_rtl {
                    flush_positions(&mut open, &mut runs);
                    continue;
                }
                if joined {
                    let advances = distribute_glyph_advances(
                        |pos| items[sub.item_indices[pos]].paint_owner(),
                        &shaped.glyphs,
                        &sub.local_ranges,
                        false,
                        false,
                    );
                    cluster_advances.extend(
                        sub.item_indices
                            .iter()
                            .copied()
                            .zip(advances)
                            .filter(|&(i, advance)| widths.item_adv[i] != advance),
                    );
                }
                has_rtl_or_complex |= !record_positions(items, &sub, &shaped, &mut open, &mut runs);
            }
        }
        flush_positions(&mut open, &mut runs);
        let WidthMeasurements {
            safe_before,
            unsafe_items,
            mut boundaries,
            autospace_after,
            mut item_adv,
            vertical_groups,
            mut negative_advance,
        } = widths;
        let ShapePrefixes {
            advances: prefix_adv,
            owners: owner_change_prefix,
            objects,
            fractional,
            negative,
        } = shape_prefixes(items, &item_adv, &unsafe_items, &mut boundaries);
        // 断行用原始字形的前缀和。词距位置则与绘制一样逐簇相加，
        // 包括 fi、ffi 等连字的各个分量，避免加法次序改变词距交集。
        for (i, advance) in cluster_advances {
            item_adv[i] = advance;
        }
        negative_advance |= negative;
        ParagraphShapeData {
            compression: std::cell::OnceCell::new(),
            item_adv,
            vertical_groups,
            objects,
            boundaries,
            fractional,
            safe_before,
            autospace_after,
            runs,
            prefix_adv,
            owner_change_prefix,
            owners: std::cell::OnceCell::new(),
            has_negative: has_negative || negative_advance,
            negative_advance,
            has_tab,
            has_rtl_or_complex,
            max_font_size,
            max_ruby_overhang,
        }
    }

    /// 对齐 Blink `ShapingLineBreaker::ShapeLine` 的不安全行首短路路径：
    /// 折行后的行首若不在安全断行点（`first_safe > line_start`），Blink 会先重整形
    /// `line_start..first_safe`，按前后宽度差修正可用宽度，再在整段字符位置表上取
    /// `candidate_break` 与不大于它的最后一个合法断点 `break_opportunity`；若
    /// `first_safe >= break_opportunity`，则不逐个检验行尾重整形宽度，直接在该处断行。
    #[allow(clippy::too_many_arguments)]
    fn unsafe_line_start_break(
        &self,
        items: &[InlineItem],
        shape_data: &ParagraphShapeData,
        line_start: usize,
        max_inline_size: f64,
        tab_origin: f64,
        trim_start: bool,
        is_break_after: impl Fn(usize) -> Option<Option<NodeId>>,
        is_forced_after: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        if shape_data.safe_before[line_start] || items[line_start].is_space() {
            return None;
        }
        let run = shape_data.run_containing(line_start)?;
        if line_start <= run.range.start {
            return None;
        }
        let mut first_safe = line_start + 1;
        while first_safe < run.range.end && !shape_data.safe_before[first_safe] {
            first_safe += 1;
        }
        if items[line_start..first_safe]
            .iter()
            .any(|it| !it.edges.is_empty() || it.is_space() || it.is_soft_hyphen())
        {
            return None;
        }
        let start_x = run.item_x[line_start - run.range.start];
        let first_safe_x = run.item_x[first_safe - run.range.start];
        let old_width = first_safe_x - start_x;
        let line_start_width = self.measure_line_inline_size_at(
            &items[line_start..first_safe],
            false,
            ParagraphContext::around(items, line_start, first_safe).with_tab_origin(tab_origin),
            trim_start,
        );
        let diff = old_width - line_start_width;
        let available = (max_inline_size + 1.0 / 64.0 + diff).max(0.0);
        let end_position = start_x + available;
        if end_position >= run.total_advance {
            return None;
        }
        let mut candidate_item = run
            .chars
            .iter()
            .rev()
            .find(|&&(_, _, x)| x <= end_position)
            .map_or(run.range.start, |&(item, _, _)| item)
            .max(line_start);
        // 对齐 Blink `ShapingLineBreaker::ShapeLine` + `ShapeResult::AdjustOffsetForAutoSpacing`：
        // 候选断点处带有行内自动间距时，折行会移除行尾自动间距；若去掉该间距后该字符
        // 仍可放下，则将候选断点前移一项。
        if candidate_item < run.range.end {
            let spacing = shape_data.autospace_after[candidate_item];
            if spacing > 0.0 {
                let next_x = run.item_x[candidate_item + 1 - run.range.start];
                if next_x <= end_position + spacing {
                    candidate_item += 1;
                }
            }
        }
        if candidate_item >= run.range.end || items[candidate_item].is_space() {
            return None;
        }
        if self.end_trim(
            &items[line_start..=candidate_item],
            ParagraphContext::around(items, line_start, candidate_item + 1)
                .with_tab_origin(tab_origin),
            None,
            max_inline_size,
            false,
            trim_start,
        ) {
            return None;
        }
        // `PreviousBreakOpportunity(candidate_break, start)`：找不超过 `candidate_item`
        // 的最后一个合法断行机会（断在 `idx` 之后，即 `next_idx = idx + 1 <= candidate_item`）。
        let mut break_opportunity: Option<usize> = None;
        for idx in (line_start..candidate_item).rev() {
            if is_forced_after(idx) {
                return None;
            }
            if let Some(hyphen) = is_break_after(idx) {
                if hyphen.is_some() {
                    return None;
                }
                break_opportunity = Some(idx + 1);
                break;
            }
        }
        let bo = break_opportunity?;
        if bo > first_safe || (line_start..bo).any(&is_forced_after) {
            return None;
        }
        Some(bo)
    }
}

/// 整段不折行时的字符位置、安全断行表与前缀行进和（对齐 Blink `ShapeResult::ComputePositionData`）。
pub(super) struct ParagraphShapeData {
    /// 首次试排超宽时才提取压缩机会，后续起止点与正式段落图共用。
    compression: std::cell::OnceCell<CompressionIndex>,
    item_adv: Vec<f64>,
    vertical_groups: Option<Vec<Option<VerticalGroup>>>,
    objects: Vec<usize>,
    boundaries: Vec<WidthBoundary>,
    fractional: Vec<usize>,
    /// 每一行内项起点处是否可安全断行（`ShapeResultCharacterData::safe_to_break_before`）。
    safe_before: Vec<bool>,
    /// 每一行内项后方因 `text-autospace` 附加的行内间距（`HasAutoSpacingAfter`）。
    autospace_after: Vec<f64>,
    /// 各从左到右 DOM 文本节点的字符 x 位置表。
    runs: Vec<TextNodePositions>,
    /// 整段一次整形得到的逐项前缀行进和（含行内盒边，用于 O(L) 断行快进）。
    prefix_adv: Vec<f64>,
    /// 元素归属切换次数的累计前缀和（用于界定 `ceil_layout_unit` 累计误差上界）。
    owner_change_prefix: Vec<usize>,
    /// 仅在横排候选行跨元素且存在非整数布局单位时建立。
    owners: std::cell::OnceCell<Vec<OwnerPrefix>>,
    /// 是否存在负字距、负词距、负盒边或负字形前进。
    has_negative: bool,
    /// 小于零的 CSS 字距不一定产生负前进量。实际前进量单调时仍可逐元素取整。
    negative_advance: bool,
    /// 横排是否包含保留制表符。
    has_tab: bool,
    /// 是否包含 RTL 或非单调重排文本段。
    has_rtl_or_complex: bool,
    /// 段内最大计算字号（用于界定段首/段尾重整形的保守安全余量）。
    max_font_size: f64,
    /// 段内最大注音首端探出量。
    max_ruby_overhang: f64,
}

impl ParagraphShapeData {
    /// 同元素的单向文字按字簇推进。保留原始前进量，避免前缀差的浮点消减影响词距交集。
    pub(super) fn simple_advances(&self, start: usize, end: usize) -> Option<&[f64]> {
        if self.has_negative
            || self.owner_change_prefix[end] != self.owner_change_prefix[start + 1]
            || self.autospace_after[end - 1] != 0.
        {
            return None;
        }
        self.candidate_width(start, end, false)?;
        Some(&self.item_adv[start..end])
    }

    /// 同一行内的前进量既要在整形边界上安全，也要与逐元素取整的次序一致。
    pub(super) fn candidate_width(&self, start: usize, end: usize, vertical: bool) -> Option<f64> {
        if start == end {
            return Some(0.);
        }
        if self.boundaries[end].blocked != self.boundaries[start].blocked
            || self.boundaries[start].reshape_start
            || self.boundaries[end].reshape_end
            || self.has_rtl_or_complex
            || !self.safe_before[start]
            || !self.safe_before.get(end).copied().unwrap_or(true)
        {
            return None;
        }
        if !vertical
            && self.owner_change_prefix[end] != self.owner_change_prefix[start + 1]
            && self.fractional[end] != self.fractional[start]
        {
            return self.width_across_owners(start, end);
        }
        let w = self.prefix_adv[end] - self.prefix_adv[start] - self.autospace_after[end - 1];
        if !vertical {
            return self.round_width(start, end, w);
        }
        if self.fractional[end] == 0 {
            return Some(w);
        }
        self.vertical_width(start, end)
    }

    /// 注音的借宽取决于本行左右邻字。只重算有上下文的柱，
    /// 正文继续取各自的安全前缀差，逐项加法与正式测量保持一致。
    pub(super) fn with_ruby_width(
        &self,
        ctx: &LayoutContext<'_>,
        start: usize,
        line: &[InlineItem],
        vertical: bool,
        after: &[InlineItem],
    ) -> Option<f64> {
        let end = start + line.len();
        let objects = &self.objects[self.boundaries[start].objects..self.boundaries[end].objects];
        if objects.is_empty() || objects.len() == line.len() {
            return None;
        }
        let mut total = 0.;
        let mut text_start = start;
        for &pos in objects {
            let index = pos - start;
            let item = &line[index];
            if !matches!(item.payload, InlinePayload::RubyColumn { .. }) || !item.edges.is_empty() {
                return None;
            }
            total += self.candidate_width(text_start, pos, vertical)?;
            total += ctx
                .measure_ruby_column(line, index, vertical, after)
                .advance;
            text_start = pos + 1;
        }
        Some(total + self.candidate_width(text_start, end, vertical)?)
    }

    /// 竖排不做 LayoutUnit 上取整。小数前进量直接相减会改变尾数，
    /// 按整形时的字形、文字系统、字体子段三级顺序累加，保留每一位。
    fn vertical_width(&self, start: usize, end: usize) -> Option<f64> {
        let groups = self.vertical_groups.as_ref()?;
        let (mut width, mut run, mut part) = (0., 0., 0.);
        let mut script = None;
        for (i, &group) in groups.iter().enumerate().take(end).skip(start) {
            let item = group?;
            if self.autospace_after[i] != 0. {
                return None;
            }
            if item.new_run {
                width += run + part;
                run = 0.;
                part = 0.;
                script = None;
            }
            if let Some(sc) = item.script {
                if script.is_some_and(|old| old != sc) {
                    run += part;
                    part = 0.;
                }
                script = Some(sc);
            }
            part += self.item_adv[i];
        }
        Some(width + (run + part))
    }

    /// 逐元素向上取整后保存前缀和。完整的中间元素可以相减，
    /// 行首和行尾各自只取候选行覆盖的部分。没有字形的元素不构成
    /// 绘制分界，遇到它或无法证明取整方向时按原始字形重新测量。
    fn width_across_owners(&self, start: usize, end: usize) -> Option<f64> {
        if self.boundaries[end].objects != self.boundaries[start].objects {
            return None;
        }
        let runs = self.owners.get_or_init(|| self.owner_prefixes());
        let a = &runs[self.owner_change_prefix[start + 1] + 1];
        let b = &runs[self.owner_change_prefix[end]];
        if a.uncertain != b.uncertain {
            return None;
        }
        let first = self.prefix_adv[a.start] - self.prefix_adv[start];
        let last = self.prefix_adv[end] - self.prefix_adv[b.start] - self.autospace_after[end - 1];
        Some(
            self.round_width(start, a.start, first)?
                + (b.width - a.width)
                + self.round_width(b.start, end, last)?,
        )
    }

    fn owner_prefixes(&self) -> Vec<OwnerPrefix> {
        let mut runs = vec![OwnerPrefix::default()];
        let mut prev = 0;
        let mut width = 0.;
        let mut uncertain = 0;
        for i in 1..self.item_adv.len() {
            if self.owner_change_prefix[i + 1] == self.owner_change_prefix[i] {
                continue;
            }
            let advance = self.prefix_adv[i] - self.prefix_adv[prev];
            match self.round_width(prev, i, advance) {
                Some(w) if w > 0. => width += w,
                _ => uncertain += 1,
            }
            runs.push(OwnerPrefix {
                start: i,
                width,
                uncertain,
            });
            prev = i;
        }
        runs
    }

    /// 前缀相减可能把恰好落在布局单位上的行推进下一格。若累加和
    /// 与逐行重算的舍入区间可能跨格，交回原始字形和片段测量。
    fn round_width(&self, start: usize, end: usize, w: f64) -> Option<f64> {
        if self.fractional[end] != 0 {
            if self.negative_advance {
                return None;
            }
            let magnitude = self.prefix_adv[end].abs() + self.prefix_adv[start].abs() + w.abs();
            let radius = (end + 2) as f64 * f64::EPSILON * magnitude;
            if (w - snap_layout_unit(w)).abs() <= radius {
                if self.fractional[start] == self.fractional[end] && radius < 1. / 128. {
                    return Some(snap_layout_unit(w));
                }
                return None;
            }
        }
        Some(ceil_layout_unit(w))
    }

    /// 同一文本元素内的安全边界可复用一次整形的前进量，行尾不继承下一字的自动间距。
    pub(super) fn safe_width(&self, start: usize, end: usize) -> Option<f64> {
        if start == end {
            return Some(0.);
        }
        if self.has_tab || self.owner_change_prefix[end] != self.owner_change_prefix[start + 1] {
            return None;
        }
        self.candidate_width(start, end, false)
    }

    fn run_containing(&self, item_idx: usize) -> Option<&TextNodePositions> {
        let idx = self.runs.partition_point(|r| r.range.end <= item_idx);
        let run = self.runs.get(idx)?;
        (run.range.start <= item_idx && item_idx < run.range.end).then_some(run)
    }
}

fn flush_positions(open: &mut Option<TextNodePositions>, runs: &mut Vec<TextNodePositions>) {
    if let Some(cur) = open.as_ref() {
        let advance = cur.total_advance;
        finish_open(open, runs, advance);
    }
}

fn finish_open(
    open: &mut Option<TextNodePositions>,
    runs: &mut Vec<TextNodePositions>,
    end_advance: f64,
) {
    if let Some(mut cur) = open.take() {
        cur.total_advance = end_advance;
        cur.item_x.push(ceil_layout_unit(end_advance));
        runs.push(cur);
    }
}
pub(super) fn mark_safe_boundaries(
    sub: &StyledFontSubrun,
    shaped: &crate::text::ShapedRun,
    safe_before: &mut [bool],
) -> bool {
    // Blink `ShapeResult::ApplyTextAutoSpacing` 只记录 `has_auto_spacing_after`，
    // 不把后一项标为 `safe_to_break_before = false`（折行时由 `UnapplyAutoSpacing`
    // 去掉行尾间距，不触发行尾重整形校验），因此 `safe_before` 在加自动间距前采样。
    let mut has_start_glyph = vec![false; sub.item_indices.len()];
    for g in &shaped.glyphs {
        let local = sub
            .local_ranges
            .partition_point(|&(_, hi)| hi <= g.cluster_byte);
        if let (Some(&li), Some(&(lo, _))) =
            (sub.item_indices.get(local), sub.local_ranges.get(local))
        {
            if g.cluster_byte == lo {
                has_start_glyph[local] = true;
                if g.unsafe_to_break {
                    safe_before[li] = false;
                }
            }
        }
    }
    let mut joined = false;
    for (local, &has_glyph) in has_start_glyph.iter().enumerate() {
        let (lo, hi) = sub.local_ranges[local];
        if lo < hi && !has_glyph {
            safe_before[sub.item_indices[local]] = false;
            joined = true;
        }
    }
    joined
}

fn record_positions(
    items: &[InlineItem],
    sub: &StyledFontSubrun,
    shaped: &crate::text::ShapedRun,
    open: &mut Option<TextNodePositions>,
    runs: &mut Vec<TextNodePositions>,
) -> bool {
    let first = sub.item_indices[0];
    let continues = open.as_ref().is_some_and(|cur| {
        cur.range.end == first && same_text_node(&items[cur.range.start], &items[first])
    });
    let mut total = if continues {
        open.as_ref().map_or(0.0, |cur| cur.total_advance)
    } else {
        if let Some(cur) = open.as_ref() {
            let end_adv = cur.total_advance;
            finish_open(open, runs, end_adv);
        }
        0.0
    };
    let starts: Vec<usize> = sub.text.char_indices().map(|(at, _)| at).collect();
    let mut xs = vec![0.0_f64; starts.len()];
    let mut last_x = ceil_layout_unit(total);
    let mut next = 0usize;
    let mut monotonic = true;
    for glyph in &shaped.glyphs {
        let ci = starts.partition_point(|&at| at < glyph.cluster_byte);
        if ci >= starts.len() {
            return false;
        }
        if ci + 1 < next {
            monotonic = false;
            break;
        }
        if next <= ci {
            for x in &mut xs[next..ci] {
                *x = last_x;
            }
            last_x = ceil_layout_unit(total);
            xs[ci] = last_x;
        }
        total += glyph.x_advance;
        next = ci + 1;
    }
    if !monotonic {
        if let Some(cur) = open.as_ref() {
            let end_adv = cur.total_advance;
            finish_open(open, runs, end_adv);
        }
        return false;
    }
    for x in xs.iter_mut().skip(next) {
        *x = last_x;
    }
    store_positions(items, sub, open, runs, &starts, &xs, total, last_x);
    true
}
#[allow(clippy::too_many_arguments)]
fn store_positions(
    items: &[InlineItem],
    sub: &StyledFontSubrun,
    open: &mut Option<TextNodePositions>,
    runs: &mut Vec<TextNodePositions>,
    starts: &[usize],
    xs: &[f64],
    total: f64,
    last_x: f64,
) {
    // 把本子段的字符与行内项起点 x 写入对应 DOM 文本节点的位置表。
    let mut char_cursor = 0usize;
    for (local, &item_idx) in sub.item_indices.iter().enumerate() {
        let (lo, hi) = sub.local_ranges[local];
        while char_cursor < starts.len() && starts[char_cursor] < lo {
            char_cursor += 1;
        }
        let item_start_x = if char_cursor < starts.len() && starts[char_cursor] < hi {
            xs[char_cursor]
        } else if let Some(cur) = open.as_ref() {
            cur.item_x.last().copied().unwrap_or(last_x)
        } else {
            last_x
        };
        if let Some(cur) = open.as_ref() {
            if cur.range.end != item_idx
                || !same_text_node(&items[cur.range.start], &items[item_idx])
            {
                finish_open(open, runs, item_start_x);
            }
        }
        let cur = open.get_or_insert_with(|| TextNodePositions {
            range: item_idx..item_idx,
            item_x: Vec::new(),
            chars: Vec::new(),
            total_advance: total,
        });
        cur.range.end = item_idx + 1;
        cur.item_x.push(item_start_x);
        while char_cursor < starts.len() && starts[char_cursor] < hi {
            cur.chars
                .push((item_idx, starts[char_cursor] - lo, xs[char_cursor]));
            char_cursor += 1;
        }
        cur.total_advance = total;
    }
}
/// 逐子段保存可复用的前进量和边界依据。快路径和逐行重算都使用
/// 同一组字形；这里不更改整形器本身的安全断行标记。
struct WidthMeasurements {
    safe_before: Vec<bool>,
    unsafe_items: Vec<bool>,
    boundaries: Vec<WidthBoundary>,
    autospace_after: Vec<f64>,
    item_adv: Vec<f64>,
    vertical_groups: Option<Vec<Option<VerticalGroup>>>,
    negative_advance: bool,
}

impl WidthMeasurements {
    fn new(len: usize, vertical: bool) -> Self {
        Self {
            safe_before: vec![true; len],
            unsafe_items: vec![false; len],
            boundaries: vec![WidthBoundary::default(); len + 1],
            autospace_after: vec![0.; len],
            item_adv: vec![0.; len],
            vertical_groups: vertical.then(|| vec![None; len]),
            negative_advance: false,
        }
    }

    fn record(
        &mut self,
        ctx: &LayoutContext<'_>,
        sub: &StyledFontSubrun,
        shaped: &mut crate::text::ShapedRun,
        items: &[InlineItem],
        is_rtl: bool,
    ) -> bool {
        let style = ctx.style(sub.owner_elem);
        let vertical = self.vertical_groups.is_some();
        // 侧转段用横排字形，只有纯 LTR 且方向不变时才可沿逻辑次序计算。
        if vertical
            && !sub.upright
            && (style.direction != Direction::Ltr || !crate::text::is_pure_ltr_text(&sub.text))
        {
            for &k in &sub.item_indices {
                self.unsafe_items[k] = true;
            }
        }
        let inherit_script =
            !vertical && style.font_variant.caps == crate::font_features::Caps::Normal;
        record_script_edges(&mut self.boundaries, items, sub, inherit_script);
        let joined = mark_safe_boundaries(sub, shaped, &mut self.safe_before);
        let axis_vert = vertical && sub.upright;
        let end = sub.item_indices.last().expect("子段非空") + 1;
        // 直立竖排的间距在纵轴，侧转和横排在横轴。候选行末
        // 没有后一项，必须去掉段内按后一项分配的自动间距。
        let advance_offset = |g: &crate::text::ShapedGlyph| {
            (
                g.inline_advance(axis_vert),
                if axis_vert { g.y_offset } else { g.x_offset },
            )
        };
        let track_autospace =
            !is_rtl && style.text_autospace == crate::style::TextAutospace::Normal;
        let before_autospace: Vec<(f64, f64)> = if track_autospace {
            shaped.glyphs.iter().map(advance_offset).collect()
        } else {
            Vec::new()
        };
        ctx.apply_text_autospace(shaped, sub, items, end, axis_vert, is_rtl);
        if let Some(groups) = &mut self.vertical_groups {
            record_vertical_groups(groups, sub, shaped, style);
        }
        for (index, g) in shaped.glyphs.iter().enumerate() {
            let (advance, offset) = advance_offset(g);
            self.negative_advance |= advance < 0.;
            let local = sub
                .local_ranges
                .partition_point(|&(_, hi)| hi <= g.cluster_byte);
            let item = sub
                .item_indices
                .get(local)
                .copied()
                .unwrap_or(sub.item_indices[0]);
            self.item_adv[item] += advance;
            if let Some(&(old_adv, old_off)) = before_autospace.get(index) {
                self.record_autospace(item, advance - old_adv, offset == old_off);
            }
        }
        joined
    }

    fn record_autospace(&mut self, item: usize, delta: f64, at_end: bool) {
        if delta <= 0. {
            return;
        }
        if at_end {
            self.autospace_after[item] += delta;
        } else {
            // 跨绘制节点分配到字首的间距依赖该行更早的边界。
            self.unsafe_items[item] = true;
        }
    }
}

#[derive(Clone, Copy)]
struct VerticalGroup {
    new_run: bool,
    script: Option<icu_properties::Script>,
}

/// 簇严格递增、每项只有一个标量时，字形次序与项次序相同。
/// 连字只在首项记录前进量，内部边界仍由 safe_before 保护。
fn record_vertical_groups(
    groups: &mut [Option<VerticalGroup>],
    sub: &StyledFontSubrun,
    shaped: &crate::text::ShapedRun,
    style: &ComputedStyle,
) {
    if shaped
        .glyphs
        .windows(2)
        .any(|pair| pair[0].cluster_byte >= pair[1].cluster_byte)
        || style.font_variant != crate::font_features::FontVariantStyle::NORMAL
        || style.punctuation_style == crate::style::PunctuationStyle::Kaiming
    {
        return;
    }
    for (&i, &(lo, hi)) in sub.item_indices.iter().zip(&sub.local_ranges) {
        let mut chars = sub.text[lo..hi].chars();
        let Some(ch) = chars.next() else { continue };
        if chars.next().is_some() {
            continue;
        }
        groups[i] = Some(VerticalGroup {
            new_run: lo == 0,
            script: strong_script(ch),
        });
    }
}

#[derive(Default)]
struct OwnerPrefix {
    start: usize,
    width: f64,
    uncertain: usize,
}

/// 整形器给出的安全边界不包含由排版器在断行后补上的开标点挤压。
/// 区分影响区间内部的内容（盒边、制表位等）和只需在首尾重算的标点。
#[derive(Default, Clone)]
struct WidthBoundary {
    blocked: usize,
    objects: usize,
    reshape_start: bool,
    reshape_end: bool,
}

/// 横排行首可回溯同一文本节点的强字符，竖排则从当前子段重新判定。
/// 小型大写会按大小写分段，后续子段的弱字符也可能重新选择文字系统。
/// 跨节点借用的文字系统在截断后不一定相同。只禁止从相关的弱字符
/// 开始复用，段首还没有强字符时也不能截走其后的文字系统依据。
fn record_script_edges(
    edges: &mut [WidthBoundary],
    items: &[InlineItem],
    sub: &StyledFontSubrun,
    inherit_script: bool,
) {
    let mut node_strong = None;
    let mut has_strong = false;
    let first = sub.item_indices[0];
    for &i in &sub.item_indices {
        let item = &items[i];
        if i != first {
            edges[i].reshape_end |= !has_strong;
            edges[i].reshape_start |= (!inherit_script || node_strong != Some(item.paint_owner()))
                && item
                    .shaped_text
                    .chars()
                    .next()
                    .and_then(strong_script)
                    .is_none();
        }
        if item
            .shaped_text
            .chars()
            .any(|ch| strong_script(ch).is_some())
        {
            has_strong = true;
            node_strong = Some(item.paint_owner());
        }
    }
}

fn strong_script(ch: char) -> Option<icu_properties::Script> {
    use icu_properties::{maps, Script};
    let sc = maps::script().get(ch);
    (!matches!(sc, Script::Common | Script::Inherited | Script::Unknown)).then_some(sc)
}

/// 句读、冒号和分号可由字体判作闭标点，与后字一起挤压。
/// 它们虽不能主动压缩行末，截去后字仍可能使全宽恢复。
fn han_end_depends_on_next(last: char, next: Option<char>) -> bool {
    use crate::text::cjk_spacing::{han_kerning_char_type as kind, HanKerningCharType as P};
    if crate::text::maybe_han_kerning_close(last) {
        return true;
    }
    matches!(kind(last), P::Dot | P::Colon | P::Semicolon)
        && matches!(
            next.map(kind),
            Some(
                P::Middle
                    | P::Close
                    | P::CloseNarrow
                    | P::CloseQuote
                    | P::Dot
                    | P::Colon
                    | P::Semicolon
            )
        )
}

fn simple_width(text: &str) -> bool {
    use icu_properties::{maps, GeneralCategory, GeneralCategoryGroup as Group};
    if text.is_ascii() {
        return !text.bytes().any(|b| b.is_ascii_control());
    }
    (crate::text::is_pure_ltr_text(text) || matches!(text, "\u{202f}" | "\u{2009}"))
        && text.chars().all(|c| {
            let kind = maps::general_category().get(c);
            Group::Letter.contains(kind)
                || Group::Mark.contains(kind)
                || Group::Punctuation.contains(kind)
                || Group::Number.contains(kind)
                || kind == GeneralCategory::SpaceSeparator
        })
}

struct ShapePrefixes {
    advances: Vec<f64>,
    owners: Vec<usize>,
    objects: Vec<usize>,
    fractional: Vec<usize>,
    negative: bool,
}
fn shape_prefixes(
    items: &[InlineItem],
    item_adv: &[f64],
    unsafe_items: &[bool],
    boundaries: &mut [WidthBoundary],
) -> ShapePrefixes {
    let mut has_negative = false;
    let mut prefix_adv = Vec::with_capacity(items.len() + 1);
    prefix_adv.push(0.0);
    let mut owner_change_prefix = Vec::with_capacity(items.len() + 1);
    owner_change_prefix.push(0);
    let mut acc = 0.0_f64;
    let mut changes = 0usize;
    for (k, item) in items.iter().enumerate() {
        let mut edges = 0.0_f64;
        for e in &item.edges {
            if e.advance < 0.0 {
                has_negative = true;
            }
            edges += e.advance;
        }
        if item_adv[k] < 0.0 {
            has_negative = true;
        }
        acc += item_adv[k] + edges;
        prefix_adv.push(acc);
        if k > 0 && items[k - 1].owner_elem != item.owner_elem {
            changes += 1;
        }
        owner_change_prefix.push(changes);
    }
    let mut objects = Vec::new();
    let mut fractional = vec![0usize];
    for (k, it) in items.iter().enumerate() {
        let safe_text = it.is_plain_text() && !unsafe_items[k] && simple_width(&it.shaped_text);
        let safe_ruby = matches!(it.payload, InlinePayload::RubyColumn { .. }) && !unsafe_items[k];
        let unsafe_item = !it.edges.is_empty() || !(safe_text || safe_ruby);
        let text = it.shaped_text.as_str();
        boundaries[k].reshape_start |= text
            .chars()
            .next()
            .is_some_and(crate::text::maybe_han_kerning_open);
        if !it.is_plain_text() {
            objects.push(k);
        }
        boundaries[k + 1].objects = objects.len();
        boundaries[k + 1].blocked = boundaries[k].blocked + usize::from(unsafe_item);
        boundaries[k + 1].reshape_end |= text
            .chars()
            .next_back()
            .is_some_and(|last| han_end_depends_on_next(last, next_line_char(items, k + 1)));
        fractional.push(fractional[k] + usize::from((item_adv[k] * 64.).fract() != 0.));
    }
    ShapePrefixes {
        advances: prefix_adv,
        owners: owner_change_prefix,
        objects,
        fractional,
        negative: has_negative,
    }
}

struct TextNodePositions {
    range: std::ops::Range<usize>,
    item_x: Vec<f64>,
    chars: Vec<(usize, usize, f64)>,
    total_advance: f64,
}

/// 两项是否属于同一 DOM 文本节点（对应 Blink 单个文本 `InlineItem` 的 `range_start..range_end`）。
fn same_text_node(a: &InlineItem, b: &InlineItem) -> bool {
    matches!(
        (&a.payload, &b.payload),
        (
            InlinePayload::Text {
                text_node_id: lhs,
                ..
            },
            InlinePayload::Text {
                text_node_id: rhs,
                ..
            },
        ) if lhs == rhs
    )
}

impl<'a> LayoutContext<'a> {
    /// Blink `ShapingLineBreaker::ShapeLine` 溢出时的断点下限：返回允许在其后断行的最小行内项下标。
    ///
    /// Blink 先取候选断点 `candidate_break = ShapeResult::CachedOffsetForPosition(行首 x + 可用宽度)`，
    /// 即 x 位置不超过该值的最后一个字符；首个合法断点放不下（溢出）时改从
    /// `max(candidate_break, start + 1)` 起找下一个断行机会。字符的 x 位置按
    /// `ShapeResult::ComputePositionData`：同一字形簇（HarfBuzz cluster）的字符共用簇首 x，
    /// 没有自己字形的字符沿用前一个字形的 x，均取 LayoutUnit 上取整。于是可用宽度很小时，与行首
    /// 同在一个字形簇里（或其后紧跟零宽字形）的字符都不超过阈值，簇内更早的断行机会被跳过；行从
    /// 簇中间开始时行首 x 仍是簇首 x。break-all 下 SA 字素簇内每个标量前都是断行机会，窄行里
    /// 实际取用哪一个由此决定，结果取决于字体的整形。
    ///
    /// x 位置取自与行首同元素、不含空格的连续文本（Blink 的 `ShapeResult` 覆盖整个文本项，字形簇
    /// 不会跨过空格）：向前最多回溯 [`OVERFLOW_CLUSTER_WINDOW`] 项找到簇首，向后整形到首个溢出断点
    /// 之后同样多项。`overflow_end` 是首个溢出的合法断点（断在 `overflow_end - 1` 之后）。从右到左
    /// 的文字与竖排不在此建模，返回 `line_start`（不加限制）。
    pub(super) fn overflow_break_floor(
        &self,
        items: &[InlineItem],
        line_start: usize,
        overflow_end: usize,
        available: f64,
    ) -> usize {
        let first = &items[line_start];
        if !first.is_plain_text() || first.is_space() {
            return line_start;
        }
        let owner = first.owner_elem;
        if self.style(owner).direction == Direction::Rtl {
            return line_start;
        }
        let same_text = |item: &InlineItem| {
            item.is_plain_text() && !item.is_space() && item.owner_elem == owner
        };
        let mut window_start = line_start;
        while window_start > 0
            && line_start - window_start < OVERFLOW_CLUSTER_WINDOW
            && same_text(&items[window_start - 1])
        {
            window_start -= 1;
        }
        let limit = (overflow_end + OVERFLOW_CLUSTER_WINDOW).min(items.len());
        let mut window_end = line_start + 1;
        while window_end < limit && same_text(&items[window_end]) {
            window_end += 1;
        }
        let indices: Vec<usize> = (window_start..window_end).collect();
        let subruns = self.split_indexed_style_font_runs(items, &indices, false);

        // (行内项下标, 字符在行内项文本中的字节偏移, x 位置)，按逻辑顺序。
        let mut chars: Vec<(usize, usize, f64)> = Vec::new();
        let mut total = 0.0_f64;
        let mut last_x = 0.0_f64;
        for sub in &subruns {
            let first_idx = sub.item_indices[0];
            let end_idx = sub.item_indices.last().map_or(first_idx, |&last| last) + 1;
            // `items` 是整段行内项：段内两侧的文字就是整形前后文（与断行测量同一机制）。
            let (before, after) = line_shape_context(
                items,
                first_idx,
                end_idx,
                ParagraphContext::around(items, 0, items.len()),
            );
            let shaped = self.measure_subrun(
                sub,
                false,
                prev_line_char(items, first_idx),
                next_line_char(items, end_idx),
                &items[first_idx],
                (before.as_str(), after.as_str()),
                false,
            );
            let starts: Vec<usize> = sub.text.char_indices().map(|(at, _)| at).collect();
            let mut xs = vec![0.0_f64; starts.len()];
            let mut next = 0usize;
            for glyph in &shaped.glyphs {
                let ci = starts.partition_point(|&at| at < glyph.cluster_byte);
                if ci >= starts.len() {
                    continue;
                }
                // 字形簇顺序倒退（双向重排等）时不按从左到右的位置表求值。
                if ci + 1 < next {
                    return line_start;
                }
                if next <= ci {
                    for x in &mut xs[next..ci] {
                        *x = last_x;
                    }
                    last_x = ceil_layout_unit(total);
                    xs[ci] = last_x;
                }
                total += glyph.x_advance;
                next = ci + 1;
            }
            for x in xs.iter_mut().skip(next) {
                *x = last_x;
            }
            for (&at, &x) in starts.iter().zip(&xs) {
                let local = sub.local_ranges.partition_point(|&(_, end)| end <= at);
                if let (Some(&item), Some(&(item_start, _))) =
                    (sub.item_indices.get(local), sub.local_ranges.get(local))
                {
                    chars.push((item, at - item_start, x));
                }
            }
        }
        let Some(start_x) = chars
            .iter()
            .find(|&&(item, _, _)| item == line_start)
            .map(|&(_, _, x)| x)
        else {
            return line_start;
        };
        // Blink `AvailableWidthToFit()` 另加 1 个 LayoutUnit 的容差。
        let threshold = start_x + available + 1.0 / 64.0;
        // 整个窗口都放得下时不是字形簇造成的溢出，不加限制。
        if threshold >= total {
            return line_start;
        }
        let Some(&(item, offset, _)) = chars.iter().rev().find(|&&(_, _, x)| x <= threshold) else {
            return line_start;
        };
        // 候选断点是字符 `offset` 之前的位置：它是行内项首字符时可断在前一项之后。
        let floor = if offset == 0 {
            item.saturating_sub(1)
        } else {
            item
        };
        floor.max(line_start)
    }

    /// 行内语种可覆盖容器语种。普通与应急断点都不能割开日文连数字。
    pub(super) fn joins_japanese_digits(&self, items: &[InlineItem], at: usize) -> bool {
        let left = &items[at - 1];
        if !left.is_plain_text()
            || !items[at].is_plain_text()
            || !crate::text::numeric_boundary(
                items[..at]
                    .iter()
                    .rev()
                    .map_while(|it| it.shaped_text.chars().next_back()),
                items[at..]
                    .iter()
                    .map_while(|it| it.shaped_text.chars().next()),
            )
        {
            return false;
        }
        let st = self.style(left.owner_elem);
        crate::text::keep_japanese_digits(
            self.dom.effective_lang(left.owner_elem).as_deref(),
            st.line_break,
            st.word_break,
        )
    }

    /// 按各行内元素的样式过滤整段断点底稿，结果写入 `out` 在 `span` 内的部分。
    ///
    /// `drafts` 是各 word-break 取值的整段断点（容器取值排第一）。断点只按其左侧元素的样式
    /// 选用对应底稿，不能把 span 边界直接当成可断位置；容器允许换行时，相邻两项都禁止换行
    /// （`nowrap` / `pre`）的边界不可断。`first` 是 `buf_end` 可能落在 `span` 内的第一个行内项
    /// （行内项按逻辑顺序排列，`buf_end` 单调不减）。
    pub(super) fn apply_inline_break_styles(
        &self,
        items: &[InlineItem],
        container_style: &ComputedStyle,
        drafts: &[(crate::style::WordBreak, BTreeSet<usize>)],
        first: usize,
        span: std::ops::RangeInclusive<usize>,
        out: &mut BTreeSet<usize>,
    ) {
        let (lo, hi) = (*span.start(), *span.end());
        let stale: Vec<usize> = out.range(span.clone()).copied().collect();
        for b in stale {
            out.remove(&b);
        }
        out.extend(drafts[0].1.range(span.clone()).copied());
        let end = first
            + items[first..]
                .iter()
                .take_while(|item| item.buf_end <= hi)
                .count();
        let affected = &items[first..end];
        for (mode, draft) in &drafts[1..] {
            for item in affected {
                if item.buf_end < lo || self.style(item.owner_elem).word_break != *mode {
                    continue;
                }
                if draft.contains(&item.buf_end) {
                    out.insert(item.buf_end);
                } else {
                    out.remove(&item.buf_end);
                }
            }
        }
        if matches!(
            container_style.white_space,
            WhiteSpace::Nowrap | WhiteSpace::Pre
        ) && !self.has_wrappable_child(items)
        {
            return;
        }
        for (offset, pair) in items[first..(end + 1).min(items.len())]
            .windows(2)
            .enumerate()
        {
            if pair[0].buf_end < lo || pair[0].buf_end > hi {
                continue;
            }
            if self.joins_japanese_digits(items, first + offset + 1)
                || !self.has_wrappable_child(pair)
            {
                out.remove(&pair[0].buf_end);
            }
        }
    }

    /// `hyphens: auto` 的断字点：按 UAX #14 断行机会切出「词」，交给对应语言的断字器
    /// （Blink `ShapingLineBreaker::Hyphenate` → `Hyphenation::HyphenLocations`）。
    /// 返回「在该逻辑字节偏移之前可断开」→ 连字符样式元素。
    pub(super) fn hyphenation_opportunities(
        &self,
        items: &[InlineItem],
        logical_buf: &str,
        break_bytes: &BTreeSet<usize>,
    ) -> BTreeMap<usize, HyphenPoint> {
        let mut out: BTreeMap<usize, HyphenPoint> = BTreeMap::new();
        if !items
            .iter()
            .any(|it| it.is_plain_text() && self.style(it.owner_elem).hyphens == Hyphens::Auto)
        {
            return out;
        }
        let mut bounds: Vec<usize> = vec![0];
        bounds.extend(break_bytes.iter().copied());
        if bounds.last() != Some(&logical_buf.len()) {
            bounds.push(logical_buf.len());
        }
        let starts: BTreeMap<usize, usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.buf_start < it.buf_end)
            .map(|(i, it)| (it.buf_start, i))
            .collect();
        for w in bounds.windows(2) {
            let (s, e) = (w[0], w[1]);
            if s >= e {
                continue;
            }
            let seg_items: Vec<&InlineItem> = items
                .iter()
                .filter(|it| it.buf_start >= s && it.buf_end <= e && it.buf_start < it.buf_end)
                .collect();
            let Some(first) = seg_items.iter().find(|it| !it.is_space()) else {
                continue;
            };
            if !seg_items.iter().all(|it| it.is_plain_text()) {
                continue;
            }
            let owner = first.owner_elem;
            if self.style(owner).hyphens != Hyphens::Auto {
                continue;
            }
            let lang = self.dom.effective_lang(owner);
            let Some(hyphenator) = self.hyphenation.for_lang(lang.as_deref()) else {
                continue;
            };
            // Blink `GetHyphenationWithLimits`：按元素的 `hyphenate-limit-chars` 设置长度限制。
            let hyphenator = hyphenator.with_limits(self.style(owner).hyphenate.limits());
            let is_space = |c: char| c.is_whitespace();
            let word_start = first.buf_start;
            let last_word_of_paragraph = logical_buf[e..].chars().all(is_space)
                && !logical_buf[..word_start].chars().all(is_space);
            for loc in hyphenator.hyphen_locations(&logical_buf[s..e]) {
                let abs = s + loc;
                let Some(&item_idx) = starts.get(&abs) else {
                    continue;
                };
                if item_idx == 0 {
                    continue;
                }
                let before = &items[item_idx - 1];
                if self.style(before.owner_elem).hyphens == Hyphens::Auto {
                    out.insert(
                        abs,
                        HyphenPoint {
                            owner: before.owner_elem,
                            word_start,
                            last_word_of_paragraph,
                        },
                    );
                }
            }
        }
        out
    }

    /// Blink `ComputedStyle::HyphenString`：`hyphenate-character` 给了字符串就用它；
    /// 否则主字体有 U+2010 则用它，没有用 U+002D。
    pub(super) fn hyphen_text<'s>(
        &self,
        style: &'s ComputedStyle,
    ) -> (&'s str, Option<&'a LoadedFont>) {
        let primary = self.fonts.primary_font(&style.font_family);
        let has_hyphen = primary.is_some_and(|f| f.has_glyph('\u{2010}'));
        (style.hyphenate.hyphen_string(has_hyphen), primary)
    }

    /// 字形局部先按基线倾斜，再应用纵中横压缩或侧写旋转。字形原点和 L1 前进量不变。
    pub(super) fn glyph_transform(
        &self,
        style: &ComputedStyle,
        family: &str,
        mut linear: crate::frame::Linear,
    ) -> crate::frame::Linear {
        // 已完成字体匹配的样式：是否合成斜体由所选实例决定（Blink
        // `CSSSegmentedFontFace` + `FontCustomPlatformData`），切变量固定为 Skia 的 1/4。
        if style.font_match.bound {
            if self
                .fonts
                .get(family)
                .is_some_and(|font| font.synthetic_italic())
            {
                let skew = crate::fonts::font_match::SYNTHETIC_ITALIC_SKEW;
                linear[2] -= linear[0] * skew;
                linear[3] -= linear[1] * skew;
            }
            return linear;
        }
        if style.synthesize_style && style.font_skew != 0. {
            let slanted = self
                .fonts
                .get(family)
                .and_then(|font| font.ttf_face(style.font_weight))
                .is_some_and(|face| face.is_italic() || face.is_oblique());
            if !slanted {
                linear[2] -= linear[0] * style.font_skew;
                linear[3] -= linear[1] * style.font_skew;
            }
        }
        linear
    }

    pub(super) fn record_hyphen_ends(&mut self, container: NodeId, lines: &[LineInfo]) {
        self.tracks.hyphen_ends.remove(&container);
        for (idx, line) in lines.iter().enumerate() {
            if let Some(owner) = line.hyphen_owner {
                let block = crate::glyph_metrics::backend()
                    == crate::glyph_metrics::GlyphMetricsBackend::Exact;
                let limit = self
                    .style(if block { container } else { owner })
                    .hyphenate
                    .limit_last;
                if limit != crate::style::HyphenateLimitLast::None {
                    self.tracks
                        .hyphen_ends
                        .entry(container)
                        .or_default()
                        .insert(idx + 1, limit);
                }
            }
        }
    }

    /// 行尾连字符的行进宽度。
    pub(super) fn hyphen_advance(&self, owner: NodeId) -> f64 {
        self.shaped_hyphen(owner)
            .iter()
            .map(|run| run.total_advance)
            .sum()
    }

    /// Blink `HyphenResult::Shape`：按元素字体整形连字符串。主字体能覆盖整串时只用主字体
    /// （默认的 U+2010 / U+002D 走这条）；否则按字素簇沿 font-family 回退栈分段整形，
    /// 对应 HarfBuzzShaper 的逐段字体回退。空串（`hyphenate-character: ""`）返回空。
    pub(super) fn shaped_hyphen(&self, owner: NodeId) -> Vec<crate::text::ShapedRun> {
        let style = self.style(owner);
        let (text, primary) = self.hyphen_text(style);
        let lang = self.dom.effective_lang(owner);
        let opts = ShapeOptions {
            font_size: style.font_size,
            font_weight: style.font_weight,
            rtl: false,
            vertical: false,
            lang: lang.as_deref(),
            letter_spacing: 0.0,
            word_spacing: 0.0,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: crate::font_features::FontContext::new(style, self.fonts),
        };
        let segments = crate::style::hyphenate_style::font_segments(text, primary, |ch| {
            self.fonts.resolve_for_char(&style.font_family, ch)
        });
        segments
            .into_iter()
            .map(|(range, font)| {
                crate::text::shape_run_with_pool(&text[range], font, opts, &self.face_pool)
            })
            .collect()
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_wrapped_space_rects(
        &mut self,
        items: &[InlineItem],
        lines: &[LineInfo],
        line_edges: &[(f64, f64)],
        geoms: &[LineGeom],
        container_style: &ComputedStyle,
        origin_x: f64,
        max_width: f64,
        first_line: Option<&BTreeMap<NodeId, ComputedStyle>>,
    ) {
        let line_count = lines.len();
        for (line_idx, line) in lines.iter().enumerate() {
            if line_idx + 1 == line_count {
                continue;
            }
            let range = &line.range;
            let trim_end = trim_trailing_spaces(items, range.start, range.end);
            if trim_end >= range.end {
                continue;
            }
            let (line_start_x, line_end_x) = line_edges[line_idx];
            // 折行空格从上一个逻辑字素簇的末端开始。双向文本中这个位置
            // 可能在行中间，且方向未必与容器相同。
            let end_x = trim_end
                .checked_sub(1)
                .filter(|&i| i >= range.start)
                .and_then(|i| {
                    let InlinePayload::Text {
                        text_node_id,
                        cluster_idx,
                        ..
                    } = items[i].payload
                    else {
                        return None;
                    };
                    let tc = self.text_clusters.get(&text_node_id)?;
                    let r = tc.rects.get(cluster_idx)?.last()?;
                    let content: String = items[range.start..trim_end]
                        .iter()
                        .map(|it| it.shaped_text.as_str())
                        .collect();
                    let rtl = bidi_visual_runs(&content, container_style.direction)
                        .iter()
                        .any(|run| run.rtl && run.byte_end == content.len());
                    Some(if rtl {
                        r.x
                    } else {
                        floor_layout_unit(
                            *self.cluster_caret_end.get(&(text_node_id, cluster_idx))?,
                        )
                    })
                })
                .unwrap_or(match container_style.direction {
                    Direction::Ltr => line_end_x,
                    Direction::Rtl => line_start_x,
                });
            let next_start_x = self.next_line_logical_caret_x(
                items,
                &lines[line_idx + 1].range,
                origin_x,
                max_width,
                container_style.direction,
            );

            // Range 只会与本 DOM 文本节点的片段相交。空格在节点边界时，不能
            // 把前一个或下一个节点的光标当成它自己的零宽矩形。
            let text_node = |item: &InlineItem| match item.payload {
                InlinePayload::Text { text_node_id, .. } => Some(text_node_id),
                _ => None,
            };
            let previous = items[range.start..trim_end].last().and_then(text_node);
            let next = items
                .get(lines[line_idx + 1].range.start)
                .and_then(text_node);
            let next_first =
                items
                    .get(lines[line_idx + 1].range.start)
                    .and_then(|it| match it.payload {
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            ..
                        } => Some((text_node_id, cluster_idx)),
                        _ => None,
                    });
            for ws in &items[trim_end..range.end] {
                if let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    is_space: true,
                    ..
                } = ws.payload
                {
                    // 行尾的零宽矩形属于本行：首行按首行样式（`::first-line`）取字体度量；
                    // 下一行行首的矩形取普通样式。
                    let line_style = first_line
                        .filter(|_| line_idx == 0)
                        .and_then(|o| o.get(&ws.owner_elem))
                        .unwrap_or_else(|| self.style(ws.owner_elem));
                    let m = self.resolve_font_metrics(line_style);
                    let height = snap_layout_unit(m.ascent + m.descent);
                    let m_next = self.resolve_font_metrics(self.style(ws.owner_elem));
                    let height_next = snap_layout_unit(m_next.ascent + m_next.descent);
                    // 单独包裹在行内元素里的折行空白不产生文本矩形，但行内盒本身
                    // 仍在上一行的逻辑光标处有零宽片段。非空片段会在定位结束时覆盖它。
                    if previous != Some(text_node_id)
                        && next != Some(text_node_id)
                        && self.style(ws.owner_elem).display == Display::Inline
                    {
                        // 前一个文字片段的右边框和内边距也在此空元素之前。
                        let x = if previous.is_some() {
                            self.caret_after_item(
                                items,
                                trim_end.checked_sub(1),
                                container_style.direction,
                                Some(ws.owner_elem),
                            )
                            .map_or(end_x, |(x, _)| x)
                        } else {
                            end_x
                        };
                        self.box_rects.entry(ws.owner_elem).or_insert(Rect {
                            x,
                            y: snap_layout_unit(geoms[line_idx].baseline - m.ascent),
                            width: 0.,
                            height,
                        });
                    }
                    if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                        if previous == Some(text_node_id) {
                            tc.rects[cluster_idx].push(Rect {
                                x: end_x,
                                y: snap_layout_unit(geoms[line_idx].baseline - m.ascent),
                                width: 0.0,
                                height,
                            });
                        }
                        if next == Some(text_node_id) {
                            let rect = Rect {
                                x: next_start_x,
                                y: snap_layout_unit(geoms[line_idx + 1].baseline - m_next.ascent),
                                width: 0.0,
                                height: height_next,
                            };
                            tc.rects[cluster_idx].push(rect);
                            // 下一行首个文字子项被省略号截断时另有一份截断副本片段，
                            // 它同样从这个位置开始（见 `copy_truncated_child_rects`）。
                            if next_first
                                .is_some_and(|k| self.overflow.truncated_copy_starts.contains(&k))
                            {
                                tc.rects[cluster_idx].push(rect);
                            }
                        }
                    }
                }
            }
        }
    }

    /// 计算下一行首个逻辑非空字素簇的逻辑起点 x（LTR 取左边界，RTL 取右边界）。
    pub(super) fn next_line_logical_caret_x(
        &self,
        items: &[InlineItem],
        next_range: &std::ops::Range<usize>,
        origin_x: f64,
        max_width: f64,
        base_direction: Direction,
    ) -> f64 {
        let fallback = match base_direction {
            Direction::Ltr => snap_layout_unit(origin_x),
            Direction::Rtl => snap_layout_unit(origin_x + max_width),
        };
        let Some(first) = items[next_range.clone()]
            .iter()
            .find(|it| !it.is_space() && !it.shaped_text.is_empty())
        else {
            return fallback;
        };
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = first.payload
        else {
            return fallback;
        };
        let Some(rect) = self
            .text_clusters
            .get(&text_node_id)
            .and_then(|tc| tc.rects.get(cluster_idx))
            .and_then(|rs| rs.first())
        else {
            return fallback;
        };
        // 按下一行文本运行 UAX #9 判断首个字符的解析方向。
        let trim_end = trim_trailing_spaces(items, next_range.start, next_range.end);
        let next_str: String = items[next_range.start..trim_end]
            .iter()
            .map(|it| it.shaped_text.as_str())
            .collect();
        let first_rtl = bidi_visual_runs(&next_str, base_direction)
            .into_iter()
            .find(|r| r.byte_start == 0)
            .map_or(base_direction == Direction::Rtl, |r| r.rtl);
        if first_rtl {
            floor_layout_unit(
                self.cluster_caret_end
                    .get(&(text_node_id, cluster_idx))
                    .copied()
                    .unwrap_or(rect.x + rect.width),
            )
        } else {
            snap_layout_unit(rect.x)
        }
    }
}
