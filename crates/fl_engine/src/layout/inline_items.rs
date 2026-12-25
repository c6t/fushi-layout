//! 行内项目收集、注音分组与纵中横。
use super::*;

/// 固定溢出最小且余白最少的前片宽度，按后片宽度递增扫描。
/// 每轨只需记住已入场的首选断点以及其中恰好达到前片宽度的首选断点。
/// 这样即使注音有负字距或重复前进量，也不必遍历三轨断点直积。
fn best_ruby_prefix(
    tracks: [&[(usize, f64)]; 3],
    full: [f64; 3],
    next_width: f64,
) -> Option<(usize, usize, usize, f64, f64)> {
    let used = tracks
        .iter()
        .flat_map(|t| t.iter().map(|c| c.1))
        .reduce(f64::max)?;
    let size = full.into_iter().fold(0., f64::max);
    let mut events = Vec::new();
    for (k, track) in tracks.iter().enumerate() {
        for (i, &(_, width)) in track.iter().enumerate() {
            events.push((full[k] - width, k, i));
        }
    }
    events.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut first = [usize::MAX; 3];
    let mut widest = first;
    let mut best = None;
    for &(rest, k, i) in &events {
        first[k] = first[k].min(i);
        if tracks[k][i].1 == used {
            widest[k] = widest[k].min(i);
        }
        let tail = (next_width - rest).max(0.);
        let waste = (used + rest - size).max(0.);
        let cost = tail * tail + waste * waste;
        // 当前事件提供后片最大值。前片最大值可由同轨或另外两轨提供。
        for driver in 0..3 {
            let mut index = first;
            index[k] = i;
            if driver != k {
                index[driver] = widest[driver];
            }
            if index.contains(&usize::MAX) || tracks[driver][index[driver]].1 != used {
                continue;
            }
            if best.is_none_or(|prev| (cost, index) < prev) {
                best = Some((cost, index));
            }
        }
    }
    let (_, [b, a, c]) = best?;
    Some((
        tracks[0][b].0,
        tracks[1][a].0,
        tracks[2][c].0,
        tracks[0][b].1,
        used,
    ))
}

/// 顺序断行在前片宽度、后片代价都相等时，优先使各轨按整柱的同一比例前进。
/// 直接按断点顺序破平局会把短轨的大半注音挤到最后一行。仅给单轨候选排序，
/// 不展开轨道组合。等距时维持源顺序，也适用于负字距使宽度不单调的情况。
fn aligned_ruby_prefix(
    mut tracks: [Vec<(usize, f64)>; 3],
    full: [f64; 3],
    next_width: f64,
) -> Option<(usize, usize, usize, f64, f64)> {
    let used = tracks.iter().flatten().map(|cut| cut.1).reduce(f64::max)?;
    let size = full.into_iter().fold(0., f64::max);
    for (row, width) in tracks.iter_mut().zip(full) {
        let gap = |part: f64| (part * size - used * width).abs();
        row.sort_by(|a, b| gap(a.1).total_cmp(&gap(b.1)));
    }
    best_ruby_prefix(tracks.each_ref().map(Vec::as_slice), full, next_width)
}

/// 柱一分为二后，原来锚在整柱或其后项目上的折叠空白、空行内盒与脱流盒
/// 都随右片后移。顺序断行和按页续排在同一个步骤更新项目与锚点。
pub(super) fn publish_ruby_pair(
    items: &mut Vec<InlineItem>,
    index: usize,
    pair: [InlineItem; 2],
    collapsed: &mut [CollapsedMark],
) {
    items.splice(index..=index, pair);
    for mark in collapsed {
        let (CollapsedMark::Space { after_item, .. }
        | CollapsedMark::EmptyInline { after_item, .. }
        | CollapsedMark::OutOfFlow { after_item, .. }) = mark;
        if let Some(after) = after_item.as_mut().filter(|after| **after >= index) {
            *after += 1;
        }
    }
}

#[derive(Clone, Copy)]
struct AnnotationBlanks {
    normal: f64,
    before: f64,
    after: f64,
    start: f64,
    end: f64,
}

impl<'a> LayoutContext<'a> {
    fn collect_inline_items_raw(
        &mut self,
        elem_id: NodeId,
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        if self.style(elem_id).display == Display::None {
            self.box_rects.insert(elem_id, zero_rect());
            return;
        }
        let children = self.dom.node(elem_id).children.clone();
        self.collect_inline_children_raw(elem_id, &children, vertical, items, buf, prev_was_space);
    }

    /// 原子盒在断行缓冲区只占一个 U+FFFC，词首判断却需要它的最后一个可见文本字符。
    pub(super) fn trailing_text_char(&self, id: NodeId) -> Option<char> {
        let node = self.dom.node(id);
        match &node.kind {
            NodeKind::Text(text) => text.chars().next_back(),
            NodeKind::Element { .. } if self.style(id).display == Display::None => None,
            NodeKind::Element { tag, .. } if tag == "br" => Some('\n'),
            NodeKind::Element { .. } => node
                .children
                .iter()
                .rev()
                .find_map(|&child| self.trailing_text_char(child)),
            _ => None,
        }
    }

    /// 把 `elem_id` 的一组子节点收集为逻辑行内项（空白折叠、`text-transform`、原子盒、`<br>`），
    /// 竖排模式下在顶层收集结束后统一执行 `text-combine-upright: digits` 自动数字纵中横合并。
    pub(super) fn collect_inline_children(
        &mut self,
        elem_id: NodeId,
        children: &[NodeId],
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        self.collect_inline_children_raw(elem_id, children, vertical, items, buf, prev_was_space);
        // 所有调用者都会折叠块尾空白。先把仍属于正文的结束边交给最后的行内项，
        // 让固有尺寸、正交测量与正式排版取到同一份边界。
        let end = trim_trailing_spaces(items, 0, items.len());
        if end > 0 && end < items.len() {
            let (ink, tail) = items.split_at_mut(end);
            let last = &mut ink[end - 1];
            for edge in tail.iter().flat_map(|item| &item.edges) {
                if !edge.start && self.item_inside(last, edge.elem, elem_id) {
                    last.edges.push(*edge);
                }
            }
        }
        if vertical {
            self.combine_vertical_digits(items);
        }
    }

    fn collect_inline_children_raw(
        &mut self,
        elem_id: NodeId,
        children: &[NodeId],
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        let (text_transform, white_space, word_break, line_break, hyphens) = {
            let s = self.style(elem_id);
            (
                s.text_transform,
                s.white_space,
                s.word_break,
                s.line_break,
                s.hyphens,
            )
        };
        let lang = (text_transform != TextTransform::None)
            .then(|| self.dom.effective_lang(elem_id))
            .flatten();
        for &child in children {
            if self.is_out_of_flow(child) {
                if !vertical && self.style(child).original_display_inline {
                    if let Some(log) = self.collapse_log.as_mut() {
                        log.push(CollapsedMark::OutOfFlow {
                            elem: child,
                            after_item: items.len().checked_sub(1),
                        });
                    }
                }
                continue;
            }
            // 行内内容中间的浮动：记下它之前的行内项数，由断行逐行放置（floats.rs）。
            // 浮动对空白折叠透明，前后的空格照常折叠。
            if self.is_float_box(child) {
                if let Some(anchors) = self.inline_float_anchors.as_mut() {
                    anchors.push((child, items.len()));
                }
                continue;
            }
            match &self.dom.node(child).kind {
                NodeKind::Element { tag, .. } => {
                    let is_br = tag == "br";
                    let is_replaced = crate::images::is_replaced(Some(tag.as_str()));
                    let (c_display, c_tcu, c_horiz_typo) = {
                        let cs = self.style(child);
                        (
                            cs.display,
                            cs.text_combine_upright,
                            crate::writing_modes::is_horizontal_typographic(cs),
                        )
                    };
                    if c_display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                    } else if c_display == Display::Contents {
                        self.box_rects.insert(child, zero_rect());
                        let grand = self.dom.node(child).children.clone();
                        self.collect_inline_children_raw(
                            elem_id,
                            &grand,
                            vertical,
                            items,
                            buf,
                            prev_was_space,
                        );
                    } else if is_br {
                        // 强制断行前可折叠的空格没有字宽，整个尾串映射到行末。
                        // 保留带边缘的行内项，避免丢失盒的边距和装饰。
                        if !vertical
                            && items
                                .last()
                                .is_some_and(|it| it.is_space() && it.edges.is_empty())
                        {
                            let tail = items.pop().unwrap();
                            buf.truncate(tail.buf_start);
                            if let (
                                Some(log),
                                InlinePayload::Text {
                                    text_node_id,
                                    cluster_idx,
                                    ..
                                },
                            ) = (self.collapse_log.as_mut(), tail.payload)
                            {
                                let before = items.len().checked_sub(1);
                                for mark in log.iter_mut().rev() {
                                    let (CollapsedMark::Space { after_item, .. }
                                    | CollapsedMark::EmptyInline { after_item, .. }
                                    | CollapsedMark::OutOfFlow { after_item, .. }) = mark;
                                    if *after_item != Some(items.len()) {
                                        break;
                                    }
                                    *after_item = before;
                                }
                                log.push(CollapsedMark::Space {
                                    text_node: text_node_id,
                                    cluster_idx,
                                    owner: tail.owner_elem,
                                    after_item: before,
                                });
                            }
                        }
                        // `<br>`：强制断行（UAX #14 BK），其后的行首空白照常折叠。
                        let buf_start = buf.len();
                        buf.push('\n');
                        items.push(InlineItem {
                            edges: Vec::new(),
                            owner_elem: elem_id,
                            shaped_text: String::new(),
                            buf_start,
                            buf_end: buf.len(),
                            payload: InlinePayload::ForcedBreak {
                                elem_id: child,
                                cluster: None,
                            },
                        });
                        *prev_was_space = true;
                    } else if matches!(c_display, Display::InlineBlock | Display::InlineFlex)
                        || is_replaced
                        || (!vertical && self.ruby_base_depth > 0 && self.is_block_box(child))
                    {
                        // 原子行内盒：整体参与断行，按 U+FFFC 参与 UAX #14 / UAX #9。
                        let buf_start = buf.len();
                        buf.push('\u{FFFC}');
                        items.push(InlineItem {
                            edges: Vec::new(),
                            owner_elem: elem_id,
                            shaped_text: "\u{FFFC}".to_owned(),
                            buf_start,
                            buf_end: buf.len(),
                            payload: InlinePayload::Atomic { elem_id: child },
                        });
                        *prev_was_space = false;
                    } else if c_display == Display::Ruby {
                        let before = items.len();
                        self.collect_ruby_columns(child, vertical, items, buf, prev_was_space);
                        if items.len() == before {
                            // 没有任何 ruby 柱的 `<ruby>` 与空行内盒一样只留开闭标签（Blink 为空
                            // 行内盒生成盒片段），它和其中同样为空的 `<rb>` 等取光标位置。
                            self.log_empty_inline_tree(child, before.checked_sub(1));
                        }
                    } else if vertical && c_tcu == TextCombineUpright::All && !c_horiz_typo {
                        // Blink `LayoutTextCombine::IsSupportedMode`：sideways-* 是横排排版模式，不做纵中横。
                        self.collect_text_combine(child, items, buf, prev_was_space);
                    } else {
                        let before = items.len();
                        self.collect_inline_items_raw(child, vertical, items, buf, prev_was_space);
                        if c_display == Display::Inline && items.len() > before {
                            let style = self.style(child);
                            let end = items.len() - 1;
                            for edge in inline_clone::logical_edges(child, style, vertical) {
                                if edge.advance != 0. || style.margin[edge.side] != 0. {
                                    items[if edge.start { before } else { end }]
                                        .edges
                                        .push(edge);
                                }
                            }
                        }
                        if !vertical
                            && items.len() == before
                            && c_display == Display::Inline
                            && (inline_lines::has_edges(self.style(child))
                                || self.lines.reserved.contains(&child))
                        {
                            // 空行内盒也有两个实体边缘。用无断点的占位符参与行内测量，
                            // 保留原始 DOM 文本和跨边界空白折叠状态。
                            let start = buf.len();
                            buf.push('\u{2060}');
                            items.push(InlineItem {
                                owner_elem: elem_id,
                                edges: Vec::new(),
                                payload: InlinePayload::Atomic { elem_id: child },
                                shaped_text: "\u{2060}".into(),
                                buf_start: start,
                                buf_end: buf.len(),
                            });
                        }
                        if items.len() == before {
                            if let Some(log) = self.collapse_log.as_mut() {
                                log.push(CollapsedMark::EmptyInline {
                                    elem: child,
                                    after_item: before.checked_sub(1),
                                });
                            }
                        }
                    }
                }
                NodeKind::Text(text) => {
                    // 盒树展平不能改变直接文本的计算样式。匿名块里的文字仍使用
                    // 原行内父盒；无盒祖先的文字在两种书写方向都需要恢复其继承来源。
                    if let Some(parent) = self.dom.node(child).parent.filter(|&p| {
                        p != elem_id
                            && self.styles.get(&p).is_some_and(|s| {
                                s.display == Display::Contents
                                    || !vertical && s.display == Display::Inline
                            })
                    }) {
                        self.collect_inline_children_raw(
                            parent,
                            &[child],
                            vertical,
                            items,
                            buf,
                            prev_was_space,
                        );
                        continue;
                    }
                    let boundaries = (text_transform == TextTransform::Capitalize).then(|| {
                        let previous = match items.last().map(|item| &item.payload) {
                            Some(InlinePayload::Atomic { elem_id }) => {
                                self.trailing_text_char(*elem_id)
                            }
                            _ => buf.chars().next_back(),
                        };
                        capitalize_boundaries(text, previous)
                    });
                    let Some(tc) = self.text_clusters.get_mut(&child) else {
                        continue;
                    };
                    // 每次重新排版前清空上一轮（如内在尺寸测量）留下的矩形。
                    tc.rects.iter_mut().for_each(Vec::clear);
                    let slices = &tc.slices;
                    // 大小写映射有跨字素簇的上下文（Final_Sigma、希腊语大写），按整个文本节点映射。
                    // 无大小写变换时直接借用原始字素文本，省去整节点 Vec<String> 分配。
                    let mut mapped =
                        if boundaries.is_some() || text_transform == TextTransform::None {
                            Vec::new()
                        } else {
                            transform_text_node(slices, text_transform, lang.as_deref())
                        };
                    for (cluster_idx, slice) in slices.iter().enumerate() {
                        let is_ws = slice
                            .text
                            .chars()
                            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
                        if is_ws
                            && slice.text == "\n"
                            && !matches!(white_space, WhiteSpace::Normal | WhiteSpace::Nowrap)
                        {
                            // 保留换行符本身的零宽 Range；连续换行各自占一行。
                            let buf_start = buf.len();
                            buf.push('\n');
                            items.push(InlineItem {
                                edges: Vec::new(),
                                owner_elem: elem_id,
                                shaped_text: String::new(),
                                buf_start,
                                buf_end: buf.len(),
                                payload: InlinePayload::ForcedBreak {
                                    elem_id: child,
                                    cluster: Some(cluster_idx),
                                },
                            });
                            *prev_was_space = true;
                            continue;
                        }
                        // 保留的空格作为普通字素整形，不能被块首、行首和行末的折叠逻辑吞掉。
                        if is_ws
                            && matches!(
                                white_space,
                                WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
                            )
                        {
                            if *prev_was_space {
                                let after_item = items.len().checked_sub(1);
                                if let Some(log) = self.collapse_log.as_mut() {
                                    log.push(CollapsedMark::Space {
                                        text_node: child,
                                        cluster_idx,
                                        owner: elem_id,
                                        after_item,
                                    });
                                }
                                continue;
                            }
                            *prev_was_space = true;
                            let buf_start = buf.len();
                            buf.push(' ');
                            let buf_end = buf.len();
                            items.push(InlineItem {
                                edges: Vec::new(),
                                owner_elem: elem_id,
                                shaped_text: " ".to_owned(),
                                buf_start,
                                buf_end,
                                payload: InlinePayload::Text {
                                    text_node_id: child,
                                    cluster_idx,
                                    is_space: true,
                                    is_soft_hyphen: false,
                                },
                            });
                            continue;
                        }
                        *prev_was_space = false;
                        let is_shy = slice.text == "\u{00AD}";
                        let transformed: std::borrow::Cow<'_, str> =
                            if let Some(starts) = &boundaries {
                                let is_start = starts.contains(&slice.byte_start)
                                    || crate::case_map::is_dutch_ij_second(
                                        slices,
                                        cluster_idx,
                                        starts,
                                        lang.as_deref(),
                                    );
                                std::borrow::Cow::Owned(capitalize_cluster(
                                    &slice.text,
                                    !is_start,
                                    lang.as_deref(),
                                ))
                            } else if text_transform == TextTransform::None {
                                std::borrow::Cow::Borrowed(slice.text.as_str())
                            } else {
                                std::borrow::Cow::Owned(std::mem::take(&mut mapped[cluster_idx]))
                            };
                        // break-all 下 SA 字素簇内每个标量前都是断行机会（Blink 类对表）。
                        // 拆成多个行内项，同一行上的片段仍合并整形；窄行里取用哪一个由
                        // `overflow_break_floor` 按字形簇判定。
                        let split = if !vertical
                            && word_break == crate::style::WordBreak::BreakAll
                            && line_break != crate::style::LineBreak::Anywhere
                        {
                            crate::text::complex_break_offsets(&transformed)
                        } else {
                            Vec::new()
                        };
                        let text = if is_shy { "" } else { &transformed };
                        let mut from = 0;
                        for to in split.into_iter().chain(std::iter::once(text.len())) {
                            let buf_start = buf.len();
                            let fragment = &text[from..to];
                            // U+00AD 本身没有墨迹，但断行算法必须看见它。抹掉它会使前一个字母
                            // 与软连字符共用 buf_end，从而凭空多出一个不计连字符宽度的断点。
                            // hyphens:none 仍按未插入过软连字符的单词断行。
                            if is_shy && hyphens != Hyphens::None {
                                buf.push('\u{00ad}');
                            } else {
                                buf.push_str(fragment);
                            }
                            items.push(InlineItem {
                                edges: Vec::new(),
                                owner_elem: elem_id,
                                shaped_text: fragment.to_owned(),
                                buf_start,
                                buf_end: buf.len(),
                                payload: InlinePayload::Text {
                                    text_node_id: child,
                                    cluster_idx,
                                    is_space: false,
                                    is_soft_hyphen: is_shy,
                                },
                            });
                            from = to;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 对齐 Blink `LineBreaker::HandleRuby` 与 `HandleOverflow` 对 ruby 柱的重试：先按完整列
    /// 试排，再逐行检查被推到下一行行首、或在行首仍放不下的 ruby 柱。非整块（见
    /// [`RubySubLine::is_monolithic`]）的列在基文与注音两条子行里分别截断：前半列排入当前行并
    /// 结束该行，后半列成为下一行行首的新列，可以再次拆分。只在基文与注音都是纯文本时拆分。
    ///
    /// 横排与竖排共用：`vertical` 时按竖排前进量测量行内尺寸与基文、注音子行。`indent_base`
    /// 是解析 `text-indent` 百分比的原可用宽度（`text-wrap: balance` 缩窄 `width` 时不变）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn break_ruby_lines(
        &self,
        container: NodeId,
        items: &mut Vec<InlineItem>,
        text: &str,
        width: f64,
        indent_base: f64,
        vertical: bool,
        collapsed: &mut [CollapsedMark],
    ) -> Vec<LineInfo> {
        let style = self.style(container);
        let layout = |items: &[InlineItem]| {
            self.compute_line_breaks_ext(
                container,
                items,
                text,
                style,
                width,
                indent_base,
                vertical,
                false,
                None,
            )
        };
        let mut lines = layout(items);
        if !width.is_finite() {
            return lines;
        }
        let is_ruby = |item: &InlineItem| matches!(item.payload, InlinePayload::RubyColumn { .. });
        if !items.iter().any(is_ruby) {
            return lines;
        }
        let mut clones = self.clone_widths(container, items, vertical);
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i].range.clone();
            // Blink `AvailableWidthToFit()`：可用宽度另加 1 个 LayoutUnit 的容差。
            let indent = line_indent(style, indent_base, line.start == 0);
            let opening = clones.opening(line.start, false);
            let tab_origin = indent
                + opening
                + if vertical {
                    0.
                } else {
                    self.line_float_offset(i, width, style.direction == Direction::Rtl)
                };
            let available = (self.line_width_at(i, width) - indent - opening).max(0.0) + 1.0 / 64.0;
            // 柱内断点保留柱前的原始起始边，并在柱的内部补上祖先的结束边。
            // 柱后的原始结束边只属于最后一片。
            let column_room = |at: usize| {
                let start: f64 = items[at]
                    .edges
                    .iter()
                    .filter(|e| e.start)
                    .map(|e| e.advance)
                    .sum();
                available - start - clones.closing(at, true)
            };
            let next_room = |at: usize| {
                let end_edge = items[at]
                    .edges
                    .iter()
                    .filter(|e| !e.start)
                    .map(|e| e.advance)
                    .sum::<f64>();
                let width = self.line_width_at(i + 1, width) - end_edge;
                let whole = width
                    - clones.opening(at, false)
                    - clones.closing(at + 1, false)
                    - items[at]
                        .edges
                        .iter()
                        .filter(|e| e.start)
                        .map(|e| e.advance)
                        .sum::<f64>();
                // 保持顺序断行的局部性。若后片能和试排的后文共用一行，计算余额时
                // 要给这些正文留位，否则会主动扩大注音后片，把同一行的正文挤出去。
                let bound = if items[line.end - 1].is_forced_break() {
                    line.end
                } else {
                    lines.get(i + 1).map_or(line.end, |l| l.range.end)
                };
                let end = self.space_fit_end(items, at + 1, bound, &clones);
                let suffix = self.measure_line_inline_size(
                    &items[at + 1..end],
                    vertical,
                    ParagraphContext::around(items, at + 1, end),
                );
                let tail = width
                    - clones.opening(at, true)
                    - clones.ending(items, end, bound, false)
                    - suffix;
                (whole, tail)
            };
            let mut split: Option<(usize, InlineItem, InlineItem)> = None;
            // 行首 ruby 柱：自身比整行宽，或其后不可断开的内容使本行溢出。
            if is_ruby(&items[line.start]) {
                let end = self.space_fit_end(items, line.start, line.end, &clones);
                let used = self.measure_line_inline_size(
                    &items[line.start..end],
                    vertical,
                    ParagraphContext::around(items, line.start, end).with_tab_origin(tab_origin),
                );
                split = self
                    .split_ruby_column(
                        &items[line.start],
                        column_room(line.start),
                        0.0,
                        next_room(line.start),
                        used + clones.ending(items, end, line.end, false) > available,
                        true,
                        vertical,
                    )
                    .map(|(left, right)| (line.start, left, right));
            }
            // 行末：下一行以 ruby 柱开头，且本行不是因强制断行或在 ruby 柱内断开而结束。
            let next_start = lines.get(i + 1).map(|l| l.range.start);
            if split.is_none()
                && line.end > line.start
                && next_start == Some(line.end)
                && is_ruby(&items[line.end])
                && !items[line.end - 1].is_forced_break()
                && !items[line.end - 1].ends_line_in_ruby()
            {
                // Blink `RemainingAvailableWidth()`：行内已有内容（含其后的空格）之后的剩余宽度。
                let remaining = column_room(line.end)
                    - self.measure_line_inline_size_at(
                        &items[line.clone()],
                        vertical,
                        ParagraphContext::around(items, line.start, line.end)
                            .with_tab_origin(tab_origin),
                        lines[i].trim_start,
                    );
                if remaining > 0.0 {
                    let pair = [items[line.end - 1].clone(), items[line.end].clone()];
                    let start_overhang = self
                        .measure_ruby_column(&pair, 1, vertical, &[])
                        .start_overhang;
                    split = self
                        .split_ruby_column(
                            &items[line.end],
                            remaining,
                            start_overhang,
                            next_room(line.end),
                            true,
                            false,
                            vertical,
                        )
                        .map(|(left, right)| (line.end, left, right));
                }
            }
            if let Some((index, left, right)) = split {
                publish_ruby_pair(items, index, [left, right], collapsed);
                lines = layout(items);
                clones = self.clone_widths(container, items, vertical);
            }
            i += 1;
        }
        lines
    }

    /// 按 Blink `HandleRuby` 拆分一个 ruby 柱，返回（排入当前行的前半列, 后半列）。
    ///
    /// - `available`：放置该列时的剩余宽度（已含 1 个 LayoutUnit 容差）；
    /// - `start_overhang`：该列可探入前方文字的量，整列放得下时才计入；
    /// - `pushed`：整列放得下时，其后不可断开的内容仍使本行溢出（Blink 回退到该列并以
    ///   `retry_size` 重试）；
    /// - `first_on_line`：该列是行内首项，重试也缩不短时不能再向前回退，接受拆分结果；
    /// - `vertical`：竖排时基文与注音子行按竖排前进量整形（Blink 断行器只看行内尺寸，与书写
    ///   方向无关）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn split_ruby_column(
        &self,
        item: &InlineItem,
        available: f64,
        start_overhang: f64,
        (next_width, tail_room): (f64, f64),
        pushed: bool,
        first_on_line: bool,
        vertical: bool,
    ) -> Option<(InlineItem, InlineItem)> {
        let InlinePayload::RubyColumn {
            ruby_elem,
            is_first_in_ruby,
            is_last_in_ruby,
            base_items,
            rt_elem: Some(rt_elem),
            rt_items,
            rtc_elem,
            rtc_items,
            ..
        } = &item.payload
        else {
            return None;
        };
        let exact =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact;
        if !base_items
            .iter()
            .chain(rt_items)
            .chain(rtc_items)
            .all(|it| {
                it.is_plain_text() || exact && matches!(it.payload, InlinePayload::Atomic { .. })
            })
        {
            return None;
        }
        let ruby_style = self.style(*ruby_elem);
        // Blink `IsMonolithicRuby`：不自动换行（`auto_wrap_` 为假）时整列不可拆。
        if matches!(ruby_style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre) {
            return None;
        }
        let base = self.ruby_sub_line(base_items, *ruby_elem, 0, vertical);
        // 注音子行以 `WhitespaceState::kLeading` 开始：行首空格折叠，不占宽度、不作断点。
        let lead = rt_items.iter().take_while(|it| it.is_space()).count();
        let ann = self.ruby_sub_line(rt_items, *rt_elem, lead, vertical);
        let rtc_lead = rtc_items.iter().take_while(|it| it.is_space()).count();
        let rtc_sub = rtc_elem
            .filter(|_| !rtc_items.is_empty())
            .map(|id| self.ruby_sub_line(rtc_items, id, rtc_lead, vertical));
        if !exact
            && base.is_monolithic(&ann)
            && rtc_sub.as_ref().is_none_or(|r| base.is_monolithic(r))
        {
            return None;
        }
        let (base_size, ann_size) = (base.width(base.len()), ann.width(ann.len()));
        let rtc_size = rtc_sub.as_ref().map_or(0.0, |r| r.width(r.len()));
        let ruby_size = base_size.max(ann_size).max(rtc_size);
        // 以 LayoutUnit 定点整数复现 Blink 的 `a * b / c`（乘、除各自向零截断）。
        let lu = |v: f64| (v * 64.0).round() as i64;
        let scale = |a: f64, b: f64, c: f64| -> f64 {
            if lu(c) <= 0 {
                return 0.0;
            }
            (64 * (lu(a) * lu(b) / 64) / lu(c)) as f64 / 64.0
        };
        // 一次截断：基文按 `base_target` 断行；基文被截断时主/副注音按比例断行，
        // 基文完整放下时注音也完整放下。返回（基文项数, 主注音项数, 副注音项数, 基文宽, 列宽）。
        let attempt = |base_target: f64,
                       annotation_limit: &dyn Fn(f64) -> f64,
                       rtc_limit: &dyn Fn(f64) -> f64| {
            let kb = base.break_at(base_target);
            let base_width = base.width(kb);
            let ka = if kb < base.len() {
                ann.break_at(annotation_limit(base_width))
            } else {
                ann.len()
            };
            let (kc, rtc_w) = match &rtc_sub {
                Some(r) => {
                    let k = if kb < base.len() {
                        r.break_at(rtc_limit(base_width))
                    } else {
                        r.len()
                    };
                    (k, r.width(k))
                }
                None => (0, 0.0),
            };
            (
                kb,
                ka,
                kc,
                base_width,
                base_width.max(ann.width(ka)).max(rtc_w),
            )
        };
        // `HandleOverflow` 回退到该列时以已排基文宽 `retry_size` 重试：基文目标比它少 1px，
        // 注音按新基文宽占原基文宽的比例截断。
        let retry = |retry_size: f64| {
            attempt(
                retry_size - 1.0,
                &|width| scale(ann_size, width, base_size),
                &|width| scale(rtc_size, width, base_size),
            )
        };
        // 重试缩短了基文即结束本行；缩不短时只有行内首项接受拆分（无法再向前回退）。
        let accept_retry = |retry_size: f64| {
            let r = retry(retry_size);
            ((r.3 > 0.0 && r.3 != retry_size) || (first_on_line && r.0 < base.len())).then_some(r)
        };
        let chosen = if exact {
            if !pushed && ruby_size <= available + start_overhang {
                return None;
            }
            // 同时比较基文、主注音和副注音的合法断点。每条轨道必须留下可显示的
            // 下一段，不能把一整条注音耗在基文的前半段，也不能截断原子盒。
            let limit = available + start_overhang;
            // 注音本身无需拆分，且整柱能移到下一行时，优先保持这一组的对应关系。
            if !first_on_line && ann_size.max(rtc_size) <= limit && ruby_size <= next_width {
                return None;
            }
            let cuts = |track: &RubySubLine| {
                let mut cuts = Vec::new();
                let mut width = 0.;
                let mut ink = 0.;
                let last = track
                    .items
                    .iter()
                    .rposition(|it| !it.is_space())
                    .unwrap_or(0);
                for (i, item) in track.items.iter().enumerate().take(last) {
                    width += track.advances[i];
                    if !item.is_space() {
                        ink = width;
                    }
                    if track.breaks[i] && ink > 0. {
                        cuts.push((track.lead + i + 1, ink));
                    }
                }
                cuts
            };
            let bases = cuts(&base);
            let readings = cuts(&ann);
            let secondary = rtc_sub.as_ref().map(cuts).unwrap_or_else(|| vec![(0, 0.)]);
            // 三轨最大宽度的最小值等于各轨最短合法前缀中的最大值。
            // 只枚举达到最小溢出的前缀，避免长双轨注音遍历整段的笛卡尔积。
            let shortest = |cuts: &[(usize, f64)]| cuts.iter().map(|c| c.1).reduce(f64::min);
            let minimum = shortest(&bases)?
                .max(shortest(&readings)?)
                .max(shortest(&secondary)?);
            if minimum > limit && !first_on_line {
                return None;
            }
            let bound = minimum.max(limit);
            let feasible = |cuts: Vec<(usize, f64)>| {
                cuts.into_iter()
                    .filter(|c| c.1 <= bound)
                    .collect::<Vec<_>>()
            };
            let bases = feasible(bases);
            let readings = feasible(readings);
            let secondary = feasible(secondary);
            aligned_ruby_prefix(
                [bases, readings, secondary],
                [base_size, ann_size, rtc_size],
                tail_room,
            )
        } else if ruby_size <= available + start_overhang {
            if !pushed {
                return None;
            }
            accept_retry(base_size)
        } else {
            let first = attempt(
                scale(available, base_size, ruby_size),
                &|_| scale(available, ann_size, ruby_size),
                &|_| scale(available, rtc_size, ruby_size),
            );
            if first.0 < base.len() && first.4 <= available {
                Some(first)
            } else {
                // 整列（基文未被截断）或前半列仍超出可用宽度：`HandleOverflowIfNeeded` 回退重试。
                accept_retry(first.3)
            }
        }?;
        let (kb, ka, kc, _, _) = chosen;
        if kb == 0 || kb >= base.len() {
            return None;
        }
        // 注音断点前的折叠空格在两行各留一个零宽矩形：前半列保留到断点，后半列从空格起。
        let space_start = (lead..ka)
            .rev()
            .take_while(|&j| rt_items[j].is_space())
            .last()
            .unwrap_or(ka);
        let rtc_space_start = if rtc_sub.is_some() {
            (rtc_lead..kc)
                .rev()
                .take_while(|&j| rtc_items[j].is_space())
                .last()
                .unwrap_or(kc)
        } else {
            0
        };
        let byte = base_items[kb].buf_start - base_items[0].buf_start;
        if !item.shaped_text.is_char_boundary(byte) {
            return None;
        }
        let mut left = item.clone();
        let mut right = item.clone();
        left.edges.retain(|edge| edge.start);
        right.edges.retain(|edge| !edge.start);
        right.shaped_text = left.shaped_text.split_off(byte);
        left.buf_end = left.buf_start + byte;
        right.buf_start = left.buf_end;
        let (left_rtc_elem, left_rtc_items, right_rtc_elem, right_rtc_items) =
            if let Some(id) = rtc_elem.filter(|_| !rtc_items.is_empty()) {
                (
                    (kc > 0).then_some(id),
                    rtc_items[..kc].to_vec(),
                    (rtc_space_start < rtc_items.len()).then_some(id),
                    rtc_items[rtc_space_start..].to_vec(),
                )
            } else {
                (None, Vec::new(), None, Vec::new())
            };
        left.payload = InlinePayload::RubyColumn {
            ruby_elem: *ruby_elem,
            is_first_in_ruby: *is_first_in_ruby,
            is_last_in_ruby: false,
            base_items: base_items[..kb].to_vec(),
            rt_elem: Some(*rt_elem),
            rt_items: rt_items[..ka].to_vec(),
            rtc_elem: left_rtc_elem,
            rtc_items: left_rtc_items,
            ends_line: true,
        };
        right.payload = InlinePayload::RubyColumn {
            ruby_elem: *ruby_elem,
            is_first_in_ruby: false,
            is_last_in_ruby: *is_last_in_ruby,
            base_items: base_items[kb..].to_vec(),
            rt_elem: Some(*rt_elem),
            rt_items: rt_items[space_start..].to_vec(),
            rtc_elem: right_rtc_elem,
            rtc_items: right_rtc_items,
            ends_line: false,
        };
        Some((left, right))
    }

    /// 以 max-content 方式整形 ruby 基文或注音子行（Blink `CreateSubLineInfo`），记录各项前进宽度、
    /// 字形数与按该元素样式求得的断行机会。`lead` 之前的项是已折叠的行首空格。
    pub(super) fn ruby_sub_line(
        &self,
        items: &[InlineItem],
        elem: NodeId,
        lead: usize,
        vertical: bool,
    ) -> RubySubLine {
        let style = self.style(elem);
        let run = self.shape_ruby_run(&items[lead..], vertical);
        let mut text = String::new();
        let mut ends = Vec::with_capacity(items.len() - lead);
        for it in &items[lead..] {
            text.push_str(&it.shaped_text);
            ends.push(text.len());
        }
        let opportunities = line_break_opportunities_with_white_space(
            &text,
            style.line_break,
            style.word_break,
            style.white_space,
            self.dom.effective_lang(elem).as_deref(),
        );
        RubySubLine {
            independent: run
                .shaped
                .iter()
                .all(|(_, s)| s.glyphs.iter().all(|g| !g.unsafe_to_break)),
            lead,
            breaks: ends.iter().map(|end| opportunities.contains(end)).collect(),
            glyphs: run.shaped.iter().map(|(_, s)| s.glyphs.len()).sum(),
            items: items[lead..].to_vec(),
            advances: run.advances,
        }
    }

    fn annotation_blanks(&self, style: &ComputedStyle, vertical: bool) -> AnnotationBlanks {
        let fm = self.resolve_font_metrics(style);
        let lh = self.resolve_line_height(style);
        // 横排半行距与行盒一致，按 ascent + descent 计算（不含行间距 line gap）；
        // 竖排列宽取 `line-height: normal` 的字体盒。
        let font_box = if vertical {
            fm.line_height_normal
        } else {
            fm.ascent + fm.descent
        };
        let leading = lh - font_box;
        let before = (leading / 2.0).floor();
        let after = leading - before;
        let (start_blank, end_blank) = if vertical {
            let pad = ((fm.line_height_normal - style.font_size) / 2.0).floor();
            (pad + before, pad + after)
        } else {
            (
                (fm.ascent - fm.typo_ascent - 1.0).max(0.0) + before,
                (fm.descent - fm.typo_descent - 1.0).max(0.0) + after,
            )
        };
        AnnotationBlanks {
            normal: fm.line_height_normal,
            before,
            after,
            start: start_blank,
            end: end_blank,
        }
    }

    /// 两个逻辑侧的额外厚度。网格按实际 em 盒占格，普通行盒还要
    /// 避让取整后的着重号和同侧注音的字体盒。
    pub(super) fn vertical_marks(&self, item: &InlineItem, grid: bool) -> [f64; 2] {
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
            return self.emphasis_spans(std::slice::from_ref(item), grid);
        };
        let emphasis = self.emphasis_spans(base_items, grid);
        let (under, other) = self.ruby_annotation_sides(*ruby_elem, *rt_elem, *rtc_elem);
        let mut out = emphasis;
        for (element, text, side) in [
            (*rt_elem, rt_items, Some(under)),
            (*rtc_elem, rtc_items, other.map(|p| p.0)),
        ] {
            let (Some(id), Some(side)) = (element, side) else {
                continue;
            };
            let visible = visible_ruby_text(text);
            if visible.is_empty() {
                continue;
            }
            let index = usize::from(side);
            let tone = parse_vertical_bopomofo(base_items, visible)
                .and_then(|s| s.tone)
                .is_some_and(crate::ruby::BopomofoTone::is_side_column);
            let style = self.style(id);
            let mut width = style.font_size;
            if !grid {
                width = 2. * (width / 2.).ceil();
                if tone || emphasis[index] > 0. {
                    width = width.max(self.resolve_font_metrics(style).line_height_normal);
                }
            }
            if tone {
                width *= 1. + crate::ruby::BOPOMOFO_SIDE_TONE_WIDTH_RATIO;
            }
            out[index] += width;
        }
        out
    }

    fn emphasis_spans(&self, items: &[InlineItem], grid: bool) -> [f64; 2] {
        let mut out = [0.0_f64; 2];
        for item in items.iter().filter(|it| it.is_plain_text()) {
            let style = self.style(item.owner_elem);
            if style.emphasis_mark().is_some()
                && item
                    .shaped_text
                    .chars()
                    .next()
                    .is_some_and(crate::style::emphasis_style::can_receive_emphasis)
            {
                let index = usize::from(style.emphasis_left);
                let half = style.font_size * 0.5;
                out[index] = out[index].max(if grid { half } else { half.ceil() });
            }
        }
        out
    }

    fn annotation_edges(
        &self,
        container: NodeId,
        line: &LineInfo,
        items: &[InlineItem],
        vertical: bool,
        blanks: AnnotationBlanks,
        row: &mut LineAnnotations,
    ) -> ((f64, bool), (f64, bool)) {
        let style = self.style(container);
        let AnnotationBlanks {
            normal,
            before,
            after,
            start: start_blank,
            end: end_blank,
        } = blanks;
        let slice = &items[line.range.clone()];
        if !vertical {
            let line_box = self.line_extent(slice, container, style, line.hyphen_owner);
            let overflow =
                self.horizontal_annotation_overflow(slice, container, line_box, style.font_size);
            row.over_offset = overflow.over_offset;
            row.under_offset = overflow.under_offset;
            return (
                (overflow.start, overflow.has_over),
                (overflow.end, overflow.has_under),
            );
        }
        let mut start = start_blank;
        let mut end = end_blank;
        let mut has_over = false;
        let mut has_under = false;
        for item in slice {
            let [over, under] = self.vertical_marks(item, false);
            let blank = |ordinary, lead| {
                if item.is_plain_text() {
                    ordinary
                } else {
                    normal / 2. + lead - (style.font_size / 2.).ceil()
                }
            };
            if over > 0. {
                has_over = true;
                start = start.min(blank(start_blank, before) - over);
            }
            if under > 0. {
                has_under = true;
                end = end.min(blank(end_blank, after) - under);
            }
        }
        ((start, has_over), (end, has_under))
    }

    fn has_previous_flow_content(&self, parent: NodeId, cur: NodeId) -> bool {
        self.dom
            .node(parent)
            .children
            .iter()
            .take_while(|&&id| id != cur)
            .any(|&id| match &self.dom.node(id).kind {
                NodeKind::Text(text) => !text.trim().is_empty(),
                NodeKind::Element { .. } => {
                    self.style(id).display != Display::None && !self.is_out_of_flow(id)
                }
                _ => false,
            })
    }

    fn inherited_annotation_space(
        &self,
        container: NodeId,
        vertical: bool,
        lr: bool,
        after_sibling: bool,
    ) -> f64 {
        let style = self.style(container);
        let edge = match (vertical, lr) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 3,
        };
        // 前一流内兄弟末行下侧的富余、其结束侧内边距与二者之间的折叠外边距相加后
        // 也可借用（块排版传入）；本盒起始边有边框时隔断。
        let carried = if vertical {
            self.vertical_annotation_space.total()
        } else {
            self.horizontal_annotation_space.total()
        };
        // 匿名块没有自己的内边距与边框：前面已有兄弟时首行只借用传入的空白，父盒的
        // 起始内边距、外边距与边框都在前一兄弟之前，不再计入也不隔断。
        let mut previous = if after_sibling {
            carried
        } else {
            // 首行可用包含块起始边的折叠外边距；末行则需要把注音计入自身高度。
            let mut previous = style.padding[edge] + style.margin[edge].max(0.0);
            let mut cur = container;
            while let Some(parent) = self.dom.node(cur).parent {
                if self.dom.tag_name(parent).is_none() {
                    break;
                }
                // 只有首个流内子盒能借用祖先的起始外边距，后续兄弟不能跨过已有内容。
                if self.has_previous_flow_content(parent, cur) {
                    break;
                }
                let parent_style = self.style(parent);
                if parent_style.padding[edge] > 0.0 || parent_style.border_width[edge] > 0.0 {
                    break;
                }
                previous = previous.max(style.padding[edge] + parent_style.margin[edge]);
                cur = parent;
            }
            if style.border_width[edge] == 0.0 {
                previous = previous.max(carried + style.padding[edge]);
            }
            previous
        };
        // 平衡分栏先独立测量每个块。栏高未定时，块首不能用相邻块的剩余空间压低行高。
        if !after_sibling
            && self.dom.node(container).parent.is_some_and(|parent| {
                if self.dom.tag_name(parent).is_none() {
                    return false;
                }
                let cols = &self.style(parent).columns;
                cols.active() && !cols.sequential()
            })
        {
            previous = style.padding[edge];
        }
        previous
    }

    /// 求各行之间为注解（注音、着重号）留出的间距与末行留给后继的空白：注解超出行盒的
    /// 部分可以借用相邻行的空白，剩余部分才会推开两行。返回每行之前的附加间距（末项为末行
    /// 之后），以及末行在块轴结束侧留下、可供后继兄弟块首行借用的空白（不含本盒内边距，
    /// 由块盒排版并入）。空注音不参与避让。
    ///
    /// `vertical_lr` 横排为 None，竖排为是否从左到右推进：块轴从物理左侧（line-under）推进到右侧（line-over）。
    /// `after_sibling` 表示这些行属于前面已有流内兄弟的匿名块（`container` 是其父盒）。
    pub(super) fn line_annotations(
        &mut self,
        container: NodeId,
        lines: &[LineInfo],
        items: &[InlineItem],
        vertical_lr: Option<bool>,
        after_sibling: bool,
        first_line: Option<&inline_lines::FirstLine>,
    ) -> (Vec<LineAnnotations>, f64) {
        let mut rows = vec![LineAnnotations::default(); lines.len() + 1];
        let style = self.style(container);
        let vertical = vertical_lr.is_some();
        let lr = vertical_lr.unwrap_or(false);
        let blanks = self.annotation_blanks(style, vertical);
        if first_line.is_none()
            && !items.iter().any(|it| {
                matches!(it.payload, InlinePayload::RubyColumn { .. })
                    || (it.is_plain_text() && self.style(it.owner_elem).emphasis_mark().is_some())
            })
        {
            let end = if lines.is_empty() { 0.0 } else { blanks.end };
            return (rows, end);
        }
        let mut previous = self.inherited_annotation_space(container, vertical, lr, after_sibling);
        let mut prev_has_under = false;
        for (i, line) in lines.iter().enumerate() {
            let active = first_line.filter(|_| i == 0);
            let ((start, has_over), (end, has_under)) = self.with_line_style(active, |ctx| {
                let spaces = if active.is_some() {
                    ctx.annotation_blanks(ctx.style(container), vertical)
                } else {
                    blanks
                };
                ctx.annotation_edges(container, line, items, vertical, spaces, &mut rows[i])
            });
            // over / under 是物理侧；按块轴推进方向换成「先遇到的一侧」与「后遇到的一侧」。
            let (lead, lead_has, trail, trail_has) = if lr {
                (end, has_under, start, has_over)
            } else {
                (start, has_over, end, has_under)
            };
            if lead_has {
                rows[i].fragment_lead = (-lead).max(0.);
            }
            if prev_has_under || lead_has {
                rows[i].gap_before = (-previous - lead).max(0.0);
            }
            previous = trail;
            prev_has_under = trail_has;
        }
        if prev_has_under {
            rows[lines.len()].gap_before = (-previous).max(0.0);
        }
        (rows, previous.max(0.0))
    }

    /// 将 `<ruby>` 内部子节点成对收集为 `RubyColumn`（基文 + 可选 `<rt>`，跳过 `<rp>`）。
    /// 为不产生任何行内项的元素及其流内后代元素记下 [`CollapsedMark::EmptyInline`]
    /// （先后代后自身，与 `collect_inline_items` 递归时的顺序一致）。
    pub(super) fn log_empty_inline_tree(&mut self, elem: NodeId, after_item: Option<usize>) {
        let children = self.dom.node(elem).children.clone();
        for child in children {
            if self.dom.tag_name(child).is_some()
                && !self.is_out_of_flow(child)
                && self.style(child).display != Display::None
            {
                self.log_empty_inline_tree(child, after_item);
            }
        }
        if let Some(log) = self.collapse_log.as_mut() {
            log.push(CollapsedMark::EmptyInline { elem, after_item });
        }
    }

    pub(super) fn collect_ruby_columns(
        &mut self,
        ruby_id: NodeId,
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        // Ruby 列内部有独立的项序列，其折叠空白不进当前行内格式化上下文的记录。
        let saved_log = self.collapse_log.take();
        self.collect_ruby_columns_inner(ruby_id, vertical, items, buf, prev_was_space);
        self.collapse_log = saved_log;
    }

    /// 检查元素（或其直接父 `<rtc>`）的行内 `style` 属性是否显式声明了 `ruby-position`。
    fn has_explicit_inline_ruby_position(&self, elem: NodeId) -> bool {
        let check = |id: NodeId| -> bool {
            let NodeKind::Element { attrs, .. } = &self.dom.node(id).kind else {
                return false;
            };
            let Some(inline_css) = attrs.get("style") else {
                return false;
            };
            inline_css.split(';').any(|decl| {
                decl.split_once(':')
                    .is_some_and(|(prop, _)| prop.trim().eq_ignore_ascii_case("ruby-position"))
            })
        };
        if check(elem) {
            return true;
        }
        self.dom
            .node(elem)
            .parent
            .filter(|&p| self.dom.tag_name(p) == Some("rtc"))
            .is_some_and(check)
    }

    /// 判定一个 `RubyColumn` 中主注音（`rt`）与副注音（`rtc`）分别位于哪一侧（`true` 表示 `under` /
    /// 竖排左侧），以及副注音是否显式声明与主注音同侧叠放（`stacked_same_side`）。
    pub(super) fn ruby_annotation_sides(
        &self,
        ruby_elem: NodeId,
        rt_elem: Option<NodeId>,
        rtc_elem: Option<NodeId>,
    ) -> (bool, Option<(bool, bool)>) {
        let Some(rt_id) = rt_elem else {
            let rtc_side = rtc_elem.map(|rtc_id| {
                (
                    self.style(rtc_id).ruby_position == RubyPosition::Under,
                    false,
                )
            });
            return (
                self.style(ruby_elem).ruby_position == RubyPosition::Under,
                rtc_side,
            );
        };
        let rt_pos = self.style(rt_id).ruby_position;
        let rt_under = rt_pos == RubyPosition::Under;
        let rtc_side = rtc_elem.map(|rtc_id| {
            let rtc_pos = self.style(rtc_id).ruby_position;
            if rtc_pos != rt_pos {
                // 作者显式通过样式声明把 `<rtc>` 放到与主 `<rt>` 不同的侧。
                (rtc_pos == RubyPosition::Under, false)
            } else if self.has_explicit_inline_ruby_position(rtc_id) {
                // 显式声明与主 `<rt>` 同侧时向外叠放第二层。
                (rt_under, true)
            } else {
                // 默认继承 `<ruby>` 位置而未显式指定同侧：自动放在主 `<rt>` 的对侧。
                (!rt_under, false)
            }
        });
        (rt_under, rtc_side)
    }

    pub(super) fn collect_ruby_columns_inner(
        &mut self,
        ruby_id: NodeId,
        vertical: bool,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        type RubyAnnEntry = (NodeId, Vec<InlineItem>);

        struct RawRubyCol {
            base_items: Vec<InlineItem>,
            rt_elem: Option<NodeId>,
            rt_items: Vec<InlineItem>,
            rtc_elem: Option<NodeId>,
            rtc_items: Vec<InlineItem>,
        }

        enum RtcEntry {
            /// `<rtc>` 直接包含行内内容（无子 `<rt>`）。
            Single(NodeId, Vec<InlineItem>),
            /// `<rtc>` 内含多个子 `<rt>`，按顺序与基文列一一配对。
            Container(Vec<RubyAnnEntry>),
        }

        #[derive(Default)]
        struct RubyGroup {
            bases: Vec<Vec<InlineItem>>,
            rts: Vec<RubyAnnEntry>,
            rtcs: Vec<RtcEntry>,
        }

        enum RubyChildKind {
            Rtc,
            Rb,
            Element,
            Text,
            Other,
        }

        let flush_group = |mut group: RubyGroup, raw_cols: &mut Vec<RawRubyCol>| {
            if group.bases.is_empty() && group.rts.is_empty() && group.rtcs.is_empty() {
                return;
            }
            // 解析主注音轨道与第二侧注音轨道：
            // 1. 若无直接 `<rt>` 而仅有 `<rtc>`，首个 `<rtc>` 轨道升为主注音轨道；
            // 2. 若单个非空基文紧跟两个 `<rt>`（写法 A），第二个 `<rt>` 归入副注音轨道。
            let (primary_rts, secondary_rtcs) = if group.rts.is_empty() && !group.rtcs.is_empty() {
                if matches!(group.rtcs.first(), Some(RtcEntry::Container(_))) {
                    let first = group.rtcs.remove(0);
                    let RtcEntry::Container(children) = first else {
                        unreachable!()
                    };
                    (children, group.rtcs)
                } else if group
                    .rtcs
                    .iter()
                    .all(|e| matches!(e, RtcEntry::Single(_, _)))
                {
                    let promoted = group
                        .rtcs
                        .into_iter()
                        .map(|e| match e {
                            RtcEntry::Single(id, it) => (id, it),
                            RtcEntry::Container(_) => unreachable!(),
                        })
                        .collect();
                    (promoted, Vec::new())
                } else {
                    (Vec::new(), group.rtcs)
                }
            } else if group.bases.len() == 1
                && !group.bases[0].is_empty()
                && group.rts.len() == 2
                && group.rtcs.is_empty()
            {
                let second = group.rts.pop().unwrap();
                (group.rts, vec![RtcEntry::Single(second.0, second.1)])
            } else {
                (group.rts, group.rtcs)
            };

            let pair_count = group.bases.len().max(primary_rts.len());
            let mut bases_iter = group.bases.into_iter();
            let mut rts_iter = primary_rts.into_iter();
            let mut cols: Vec<RawRubyCol> = Vec::with_capacity(pair_count);
            for _ in 0..pair_count {
                let base_items = bases_iter.next().unwrap_or_default();
                let (rt_elem, rt_items) = match rts_iter.next() {
                    Some((id, it)) => (Some(id), it),
                    None => (None, Vec::new()),
                };
                if base_items.is_empty() && rt_elem.is_none() {
                    continue;
                }
                cols.push(RawRubyCol {
                    base_items,
                    rt_elem,
                    rt_items,
                    rtc_elem: None,
                    rtc_items: Vec::new(),
                });
            }

            if !secondary_rtcs.is_empty() {
                let all_single = secondary_rtcs
                    .iter()
                    .all(|e| matches!(e, RtcEntry::Single(_, _)));
                if all_single && secondary_rtcs.len() == 1 && cols.len() > 1 {
                    // 整词跨列 `<rtc>`（例如 `<ruby><rb>漢</rb><rb>字</rb><rt>かん</rt><rt>じ</rt><rtc>Kanji</rtc></ruby>`）：
                    // 将已配好主注音的多列合并为复合柱，使整词 `<rtc>` 居中横跨全部基文。
                    let RtcEntry::Single(rtc_id, rtc_items) =
                        secondary_rtcs.into_iter().next().unwrap()
                    else {
                        unreachable!()
                    };
                    let mut merged_base = Vec::new();
                    let mut merged_rt_elem = None;
                    let mut merged_rt_items = Vec::new();
                    for col in cols {
                        merged_base.extend(col.base_items);
                        if merged_rt_elem.is_none() {
                            merged_rt_elem = col.rt_elem;
                        }
                        merged_rt_items.extend(col.rt_items);
                    }
                    cols = vec![RawRubyCol {
                        base_items: merged_base,
                        rt_elem: merged_rt_elem,
                        rt_items: merged_rt_items,
                        rtc_elem: Some(rtc_id),
                        rtc_items,
                    }];
                } else {
                    let mut col_idx = 0usize;
                    for entry in secondary_rtcs {
                        match entry {
                            RtcEntry::Single(id, items) => {
                                if col_idx < cols.len() {
                                    cols[col_idx].rtc_elem = Some(id);
                                    cols[col_idx].rtc_items = items;
                                } else {
                                    cols.push(RawRubyCol {
                                        base_items: Vec::new(),
                                        rt_elem: None,
                                        rt_items: Vec::new(),
                                        rtc_elem: Some(id),
                                        rtc_items: items,
                                    });
                                }
                                col_idx += 1;
                            }
                            RtcEntry::Container(children) => {
                                for (k, (id, items)) in children.into_iter().enumerate() {
                                    if k < cols.len() {
                                        cols[k].rtc_elem = Some(id);
                                        cols[k].rtc_items = items;
                                    } else {
                                        cols.push(RawRubyCol {
                                            base_items: Vec::new(),
                                            rt_elem: None,
                                            rt_items: Vec::new(),
                                            rtc_elem: Some(id),
                                            rtc_items: items,
                                        });
                                    }
                                }
                                col_idx = cols.len();
                            }
                        }
                    }
                }
            }

            raw_cols.extend(cols);
        };

        let ruby_style = self.style(ruby_id).clone();
        let lang = self.dom.effective_lang(ruby_id);
        let children = self.dom.node(ruby_id).children.clone();

        let mut raw_cols: Vec<RawRubyCol> = Vec::new();
        let mut group = RubyGroup::default();
        let mut cur_base: Vec<InlineItem> = Vec::new();
        let mut base_buf = String::new();
        let mut base_prev_ws = false;

        let group_has_annotations = |g: &RubyGroup| !g.rts.is_empty() || !g.rtcs.is_empty();

        for child in children {
            if self.is_out_of_flow(child) {
                continue;
            }
            let child_kind = match &self.dom.node(child).kind {
                NodeKind::Element { tag, .. } if tag == "rtc" => RubyChildKind::Rtc,
                NodeKind::Element { tag, .. } if tag == "rb" => RubyChildKind::Rb,
                NodeKind::Element { .. } => RubyChildKind::Element,
                NodeKind::Text(_) => RubyChildKind::Text,
                _ => RubyChildKind::Other,
            };
            match child_kind {
                RubyChildKind::Rtc => {
                    let cstyle = self.style(child).clone();
                    if cstyle.display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                        continue;
                    }
                    if !cur_base.is_empty() {
                        group.bases.push(std::mem::take(&mut cur_base));
                        base_buf.clear();
                        base_prev_ws = false;
                    }
                    let rtc_children = self.dom.node(child).children.clone();
                    let has_child_rt = rtc_children.iter().any(|&gc| {
                        self.dom.tag_name(gc).is_some()
                            && !self.is_out_of_flow(gc)
                            && self.style(gc).display != Display::None
                            && (self.dom.tag_name(gc) == Some("rt")
                                || self.style(gc).display == Display::RubyText)
                    });
                    if has_child_rt {
                        let mut sub_rts = Vec::new();
                        for gc in rtc_children {
                            if self.dom.tag_name(gc).is_none() || self.is_out_of_flow(gc) {
                                continue;
                            }
                            if self.style(gc).display == Display::None {
                                self.box_rects.insert(gc, zero_rect());
                                continue;
                            }
                            if self.dom.tag_name(gc) == Some("rt")
                                || self.style(gc).display == Display::RubyText
                            {
                                let mut sub_items: Vec<InlineItem> = Vec::new();
                                let mut sub_buf = String::new();
                                let mut sub_prev_ws = true;
                                self.collect_inline_items_raw(
                                    gc,
                                    vertical,
                                    &mut sub_items,
                                    &mut sub_buf,
                                    &mut sub_prev_ws,
                                );
                                while sub_items.last().is_some_and(InlineItem::is_space) {
                                    sub_items.pop();
                                }
                                sub_rts.push((gc, sub_items));
                            }
                        }
                        group.rtcs.push(RtcEntry::Container(sub_rts));
                    } else {
                        let mut rtc_items: Vec<InlineItem> = Vec::new();
                        let mut rtc_buf = String::new();
                        let mut rtc_prev_ws = true;
                        self.collect_inline_items_raw(
                            child,
                            vertical,
                            &mut rtc_items,
                            &mut rtc_buf,
                            &mut rtc_prev_ws,
                        );
                        while rtc_items.last().is_some_and(InlineItem::is_space) {
                            rtc_items.pop();
                        }
                        group.rtcs.push(RtcEntry::Single(child, rtc_items));
                    }
                }
                RubyChildKind::Rb => {
                    let cstyle = self.style(child).clone();
                    if cstyle.display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                        continue;
                    }
                    if !cur_base.is_empty() {
                        group.bases.push(std::mem::take(&mut cur_base));
                        base_buf.clear();
                        base_prev_ws = false;
                    }
                    if group_has_annotations(&group) {
                        flush_group(std::mem::take(&mut group), &mut raw_cols);
                    }
                    let mut rb_items: Vec<InlineItem> = Vec::new();
                    let mut rb_buf = String::new();
                    let mut rb_prev_ws = false;
                    self.ruby_base_depth += 1;
                    self.collect_inline_items_raw(
                        child,
                        vertical,
                        &mut rb_items,
                        &mut rb_buf,
                        &mut rb_prev_ws,
                    );
                    self.ruby_base_depth -= 1;
                    group.bases.push(rb_items);
                }
                RubyChildKind::Element => {
                    let cstyle = self.style(child).clone();
                    if cstyle.display == Display::None {
                        self.box_rects.insert(child, zero_rect());
                    } else if cstyle.display == Display::RubyText {
                        if !cur_base.is_empty() {
                            group.bases.push(std::mem::take(&mut cur_base));
                            base_buf.clear();
                            base_prev_ws = false;
                        }
                        let mut rt_items: Vec<InlineItem> = Vec::new();
                        let mut rt_buf = String::new();
                        let mut rt_prev_ws = true;
                        self.collect_inline_items_raw(
                            child,
                            vertical,
                            &mut rt_items,
                            &mut rt_buf,
                            &mut rt_prev_ws,
                        );
                        while rt_items.last().is_some_and(InlineItem::is_space) {
                            rt_items.pop();
                        }
                        group.rts.push((child, rt_items));
                    } else {
                        if group_has_annotations(&group) {
                            if !cur_base.is_empty() {
                                group.bases.push(std::mem::take(&mut cur_base));
                                base_buf.clear();
                                base_prev_ws = false;
                            }
                            flush_group(std::mem::take(&mut group), &mut raw_cols);
                        }
                        // 直接位于 `<ruby>` 下的流内块同 `<rb>` 里的块，按原子行内盒处理。
                        self.ruby_base_depth += 1;
                        if !vertical && self.is_block_box(child) {
                            self.collect_inline_children_raw(
                                ruby_id,
                                std::slice::from_ref(&child),
                                vertical,
                                &mut cur_base,
                                &mut base_buf,
                                &mut base_prev_ws,
                            );
                        } else {
                            self.collect_inline_items_raw(
                                child,
                                vertical,
                                &mut cur_base,
                                &mut base_buf,
                                &mut base_prev_ws,
                            );
                        }
                        self.ruby_base_depth -= 1;
                    }
                }
                RubyChildKind::Text => {
                    let slices = match self.text_clusters.get_mut(&child) {
                        Some(tc) => {
                            tc.rects.iter_mut().for_each(Vec::clear);
                            tc.slices.clone()
                        }
                        None => continue,
                    };
                    let mut mapped =
                        transform_text_node(&slices, ruby_style.text_transform, lang.as_deref());
                    for (cluster_idx, slice) in slices.iter().enumerate() {
                        let is_ws = slice
                            .text
                            .chars()
                            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
                        if is_ws && (cur_base.is_empty() || base_prev_ws) {
                            continue;
                        }
                        if cur_base.is_empty() && group_has_annotations(&group) {
                            flush_group(std::mem::take(&mut group), &mut raw_cols);
                        }
                        base_prev_ws = is_ws;
                        let transformed = if is_ws {
                            " ".to_owned()
                        } else {
                            std::mem::take(&mut mapped[cluster_idx])
                        };
                        let bs = base_buf.len();
                        base_buf.push_str(&transformed);
                        let be = base_buf.len();
                        cur_base.push(InlineItem {
                            edges: Vec::new(),
                            owner_elem: ruby_id,
                            shaped_text: transformed,
                            buf_start: bs,
                            buf_end: be,
                            payload: InlinePayload::Text {
                                text_node_id: child,
                                cluster_idx,
                                is_space: is_ws,
                                is_soft_hyphen: false,
                            },
                        });
                    }
                }
                RubyChildKind::Other => {}
            }
        }
        if !cur_base.is_empty() {
            group.bases.push(cur_base);
        }
        flush_group(group, &mut raw_cols);

        let col_total = raw_cols.len();
        for (ci, col) in raw_cols.into_iter().enumerate() {
            let base_text: String = col
                .base_items
                .iter()
                .map(|it| it.shaped_text.as_str())
                .collect();
            let buf_start = buf.len();
            if base_text.is_empty() {
                buf.push('\u{FFFC}');
            } else {
                buf.push_str(&base_text);
            }
            let buf_end = buf.len();
            *prev_was_space = false;
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: ruby_id,
                shaped_text: base_text,
                buf_start,
                buf_end,
                payload: InlinePayload::RubyColumn {
                    ruby_elem: ruby_id,
                    is_first_in_ruby: ci == 0,
                    is_last_in_ruby: ci + 1 == col_total,
                    base_items: col.base_items,
                    rt_elem: col.rt_elem,
                    rt_items: col.rt_items,
                    rtc_elem: col.rtc_elem,
                    rtc_items: col.rtc_items,
                    ends_line: false,
                },
            });
        }
    }

    /// CSS Writing Modes 4 §9.1.3.1。组合两个以上排版字符时，在
    /// 选字体及压缩之前反向映射全角字。保留源字素和段落缓冲区偏移。
    fn combined_text(run: &mut [InlineItem]) -> String {
        if run.len() > 1 {
            for item in run
                .iter_mut()
                .filter(|it| it.is_plain_text() && !it.shaped_text.is_ascii())
            {
                item.shaped_text = item
                    .shaped_text
                    .chars()
                    .map(crate::text::to_non_full_width_char)
                    .collect();
            }
        }
        run.iter().map(|c| c.shaped_text.as_str()).collect()
    }

    /// 收集竖排 `text-combine-upright: all`（纵中横）原子单元。
    pub(super) fn collect_text_combine(
        &mut self,
        tcy_id: NodeId,
        items: &mut Vec<InlineItem>,
        buf: &mut String,
        prev_was_space: &mut bool,
    ) {
        let mut children: Vec<InlineItem> = Vec::new();
        let mut tcy_buf = String::new();
        let mut tcy_ws = true;
        self.collect_inline_items_raw(tcy_id, false, &mut children, &mut tcy_buf, &mut tcy_ws);
        while children.last().is_some_and(InlineItem::is_space) {
            children.pop();
        }
        *prev_was_space = false;
        if children.is_empty() {
            let buf_start = buf.len();
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: tcy_id,
                shaped_text: String::new(),
                buf_start,
                buf_end: buf.len(),
                payload: InlinePayload::TextCombine {
                    elem_id: tcy_id,
                    root: tcy_id,
                    children,
                },
            });
            return;
        }
        // Blink 给每段相邻的 `LayoutText`（同一父元素下）各包一个 `LayoutTextCombine`：
        // 被内层行内元素隔开的文字各自组合成一个 1em 的组合盒。
        let mut start = 0;
        while start < children.len() {
            let owner = children[start].owner_elem;
            let mut end = start + 1;
            while end < children.len() && children[end].owner_elem == owner {
                end += 1;
            }
            let mut run: Vec<InlineItem> = children[start..end].to_vec();
            let shaped_text = Self::combined_text(&mut run);
            let buf_start = buf.len();
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: owner,
                shaped_text,
                buf_start,
                buf_end: buf.len(),
                payload: InlinePayload::TextCombine {
                    elem_id: owner,
                    root: tcy_id,
                    children: run,
                },
            });
            start = end;
        }
    }

    /// CSS Writing Modes 4 §9.1 & JLREQ §3.2.2：竖排自动合并 `text-combine-upright: digits <n>`
    /// 下的极大连续 ASCII 数字序列（长度 `1..=n`）为单个 `1em` 纵中横原子盒。
    ///
    /// 若数字序列被内层行内盒边界拆成不同 `owner_elem`（前后紧邻项仍为 ASCII 数字）或内部带盒边，
    /// 则按规范两侧均不自动合并；外侧盒边提升至合并后的外层 `InlineItem.edges`，同时重映射浮动锚点。
    fn combine_vertical_digits(&mut self, items: &mut Vec<InlineItem>) {
        // digits 的资格由原文决定。先对首行应用 full-width 不应改变
        // 原子盒范围，直接输入的全角数字也不能被误收进 ASCII 序列。
        let is_ascii_digit_item = |item: &InlineItem| {
            let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = item.payload
            else {
                return false;
            };
            if item.shaped_text.is_ascii() {
                return matches!(item.shaped_text.as_bytes(), [b'0'..=b'9']);
            }
            matches!(item.shaped_text.chars().next(), Some('０'..='９'))
                && self
                    .text_clusters
                    .get(&text_node_id)
                    .and_then(|tc| tc.slices.get(cluster_idx))
                    .is_some_and(|c| matches!(c.text.as_bytes(), [b'0'..=b'9']))
        };

        let mut merge_ranges: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        while i < items.len() {
            if !is_ascii_digit_item(&items[i]) {
                i += 1;
                continue;
            }
            let owner = items[i].owner_elem;
            let mut end = i + 1;
            while end < items.len()
                && items[end].owner_elem == owner
                && is_ascii_digit_item(&items[end])
            {
                end += 1;
            }
            let style = self.style(owner);
            if let TextCombineUpright::Digits(max_digits) = style.text_combine_upright {
                if !crate::writing_modes::is_horizontal_typographic(style) {
                    let len = end - i;
                    let prev_is_digit = i > 0 && is_ascii_digit_item(&items[i - 1]);
                    let next_is_digit = end < items.len() && is_ascii_digit_item(&items[end]);
                    let has_interior_edges =
                        len > 2 && items[i + 1..end - 1].iter().any(|it| !it.edges.is_empty());
                    if (1..=usize::from(max_digits)).contains(&len)
                        && !prev_is_digit
                        && !next_is_digit
                        && !has_interior_edges
                    {
                        merge_ranges.push((i, end));
                    }
                }
            }
            i = end;
        }
        if merge_ranges.is_empty() {
            return;
        }

        let old_items = std::mem::take(items);
        let old_len = old_items.len();
        let mut old_to_new = vec![0usize; old_len + 1];
        let mut new_items = Vec::with_capacity(old_len);
        let mut merge_iter = merge_ranges.into_iter().peekable();
        let mut old_iter = old_items.into_iter().enumerate();

        while let Some((idx, item)) = old_iter.next() {
            if let Some(&(start, end)) = merge_iter.peek() {
                if idx == start {
                    merge_iter.next();
                    let new_idx = new_items.len();
                    old_to_new[idx] = new_idx;
                    let mut run = Vec::with_capacity(end - start);
                    run.push(item);
                    for slot in &mut old_to_new[(start + 1)..end] {
                        *slot = new_idx;
                        if let Some((_, next_item)) = old_iter.next() {
                            run.push(next_item);
                        }
                    }
                    let owner = run[0].owner_elem;
                    let buf_start = run[0].buf_start;
                    let buf_end = run[run.len() - 1].buf_end;
                    let mut edges = std::mem::take(&mut run[0].edges);
                    if run.len() > 1 {
                        let last = run.len() - 1;
                        edges.extend(std::mem::take(&mut run[last].edges));
                    }
                    let shaped_text = Self::combined_text(&mut run);
                    let mut root = owner;
                    if self
                        .styles
                        .get(&root)
                        .is_some_and(|s| s.display == Display::Inline)
                    {
                        while let Some(parent) = self.dom.node(root).parent {
                            if self
                                .styles
                                .get(&parent)
                                .is_some_and(|s| s.display == Display::Inline)
                            {
                                root = parent;
                            } else {
                                break;
                            }
                        }
                    }
                    new_items.push(InlineItem {
                        edges,
                        owner_elem: owner,
                        shaped_text,
                        buf_start,
                        buf_end,
                        payload: InlinePayload::TextCombine {
                            elem_id: owner,
                            root,
                            children: run,
                        },
                    });
                    continue;
                }
            }
            old_to_new[idx] = new_items.len();
            new_items.push(item);
        }
        old_to_new[old_len] = new_items.len();
        *items = new_items;
        if let Some(anchors) = self.inline_float_anchors.as_mut() {
            for (_, anchor_idx) in anchors.iter_mut() {
                *anchor_idx = old_to_new[(*anchor_idx).min(old_len)];
            }
        }
    }
}

#[cfg(test)]
mod ruby_prefix_tests {
    use super::best_ruby_prefix;

    #[test]
    fn splitting_one_column_moves_only_anchors_at_or_after_it() {
        use super::{publish_ruby_pair, CollapsedMark, InlineItem, InlinePayload};
        let item = |id| InlineItem {
            edges: Vec::new(),
            owner_elem: id,
            shaped_text: "字".into(),
            buf_start: 0,
            buf_end: 3,
            payload: InlinePayload::Atomic { elem_id: id },
        };
        let mut items = vec![item(1), item(2), item(3)];
        let mut marks = [
            CollapsedMark::EmptyInline {
                elem: 4,
                after_item: None,
            },
            CollapsedMark::Space {
                text_node: 5,
                cluster_idx: 0,
                owner: 1,
                after_item: Some(0),
            },
            CollapsedMark::Space {
                text_node: 6,
                cluster_idx: 0,
                owner: 2,
                after_item: Some(1),
            },
            CollapsedMark::OutOfFlow {
                elem: 7,
                after_item: Some(1),
            },
            CollapsedMark::EmptyInline {
                elem: 8,
                after_item: Some(2),
            },
        ];
        publish_ruby_pair(&mut items, 1, [item(9), item(10)], &mut marks);
        assert_eq!(
            items.iter().map(|it| it.owner_elem).collect::<Vec<_>>(),
            [1, 9, 10, 3]
        );
        assert_eq!(
            marks.map(|mark| match mark {
                CollapsedMark::Space { after_item, .. }
                | CollapsedMark::OutOfFlow { after_item, .. }
                | CollapsedMark::EmptyInline { after_item, .. } => after_item,
            }),
            [None, Some(0), Some(2), Some(2), Some(3)]
        );
    }

    #[test]
    fn correspondence_never_trades_width_or_waste_for_alignment() {
        let rows = [
            vec![(1, 2.), (2, 4.), (3, 3.), (4, 6.)],
            vec![(1, 1.), (2, 2.), (3, 3.), (4, 4.)],
            vec![(1, 2.), (2, 5.), (3, 4.), (4, 5.)],
        ];
        for n in 1..=4 {
            for next in 0..=15 {
                let mut cuts = rows.clone();
                cuts[0].truncate(n);
                let full = [12., 8., 10.];
                let mut best = None;
                for &(i, x) in &cuts[0] {
                    for &(j, y) in &cuts[1] {
                        for &(k, z) in &cuts[2] {
                            let used = f64::max(x, y).max(z);
                            let rest = (12. - x).max(8. - y).max(10. - z);
                            let waste = (used + rest - 12.).max(0.);
                            let tail = (next as f64 - rest).max(0.);
                            let gap = |n: f64, w: f64| (n * 12. - used * w).abs();
                            let score = (
                                -used,
                                tail * tail + waste * waste,
                                ((gap(x, 12.), i), (gap(y, 8.), j), (gap(z, 10.), k)),
                                (i, j, k, x, used),
                            );
                            if best.is_none_or(|old| score < old) {
                                best = Some(score);
                            }
                        }
                    }
                }
                assert_eq!(
                    super::aligned_ruby_prefix(cuts, full, next as f64),
                    best.map(|s| s.3)
                );
            }
        }
    }

    #[test]
    fn sweep_matches_all_prefix_triples() {
        let a = [(1, 2.), (2, 4.), (3, 3.), (4, 6.)];
        let b = [(1, 5.), (2, 5.), (3, 6.)];
        let c = [(1, 4.), (2, 7.), (3, 6.), (4, 8.)];
        for tracks in [
            [&a[..], &b[..], &c[..]],
            [&c, &a, &b],
            [&b, &c, &a],
            [&a, &b, &[(0, 0.)]],
        ] {
            for next in 0..=18 {
                let full = [10., 11., if tracks[2][0].0 == 0 { 0. } else { 12. }];
                let mut best = None;
                for &(i, x) in tracks[0] {
                    for &(j, y) in tracks[1] {
                        for &(k, z) in tracks[2] {
                            let used = f64::max(x, y).max(z);
                            let rest = (full[0] - x).max(full[1] - y).max(full[2] - z);
                            let waste = (used + rest - full.into_iter().fold(0., f64::max)).max(0.);
                            let tail = (next as f64 - rest).max(0.);
                            let score = (-used, tail * tail + waste * waste, (i, j, k, x, used));
                            if best.is_none_or(|old| score < old) {
                                best = Some(score);
                            }
                        }
                    }
                }
                assert_eq!(
                    best_ruby_prefix(tracks, full, next as f64),
                    best.map(|s| s.2)
                );
            }
        }
    }
}
