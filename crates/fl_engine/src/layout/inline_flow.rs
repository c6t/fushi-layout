//! 行内布局、空白与插入点。
use super::*;

impl<'a> LayoutContext<'a> {
    /// 在水平行内格式化上下文中排版 `container_id` 的一组子节点（整个块容器或一个匿名块盒）。
    ///
    /// 行盒高度按 CSS 2.1 §10.8 / Blink `InlineBoxState` 逐行计算：支柱（容器自身字体与行高）
    /// 与行内每个行内盒（各自主字体度量 + 半行距；`line-height: normal` 时再并入实际用到的回退字体度量）
    /// 以及原子行内盒的外边距盒按基线对齐后取并集。
    pub(super) fn layout_inline_children(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
    ) -> InlineResult {
        self.layout_inline_children_with_marker(
            container_id,
            children,
            origin_x,
            origin_y,
            max_width,
            None,
        )
    }

    pub(super) fn layout_inline_children_with_marker(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        origin_x: f64,
        origin_y: f64,
        max_width: f64,
        marker_width: Option<f64>,
    ) -> InlineResult {
        // 块流里放下的首字下沉（initial_letter.rs）只交给紧随其后的这一个行内格式化上下文。
        let letter = self.lines.initial_letter.take();
        let first_line = self.first_line_for(container_id, children);
        self.layout_inline_lines(
            container_id,
            children,
            (origin_x, origin_y, max_width),
            marker_width,
            first_line,
            letter,
        )
    }

    /// 行内格式化上下文本体。`first_line` 为首个格式化行换用的首行样式（`::first-line`），
    /// `letter` 为块流里已放下的首字下沉使首行下移的量。
    pub(super) fn layout_inline_lines(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        (mut origin_x, origin_y, mut max_width): (f64, f64, f64),
        marker_width: Option<f64>,
        first_line: Option<inline_lines::FirstLine>,
        letter: Option<f64>,
    ) -> InlineResult {
        // 只属于这一层行内内容；须在原子行内盒等嵌套排版之前取走。
        let anonymous_after_sibling = std::mem::take(&mut self.anonymous_after_sibling);
        let mut container_style = self.style(container_id).clone();
        let inline_lines::Collected {
            mut items,
            buf: logical_buf,
            mut collapsed,
            anchors: mut float_anchors,
        } = self.collect_line_items(container_id, children, marker_width);
        if items.is_empty() {
            // 没有行盒：段内浮动都是前导浮动，放在本段的起点（Blink `PositionLeadingFloats`）。
            for &(f, _) in &float_anchors {
                self.place_float(f, origin_x, max_width, origin_y);
            }
            // 空白折叠使匿名行完全消失，空行内片段仍保留其流内位置。
            let rtl = container_style.direction == Direction::Rtl;
            for mark in &collapsed {
                match *mark {
                    CollapsedMark::EmptyInline { elem, .. } => {
                        self.box_rects.insert(
                            elem,
                            Rect {
                                x: origin_x,
                                y: origin_y,
                                ..zero_rect()
                            },
                        );
                    }
                    // 没有行盒时静态位置在内容区的行首。
                    CollapsedMark::OutOfFlow { elem, .. } => {
                        let x = if rtl { origin_x + max_width } else { origin_x };
                        self.oof_static.insert(
                            elem,
                            OofStatic {
                                anchor: OofAnchor::Abs,
                                dx: x,
                                dy: origin_y,
                                rtl,
                            },
                        );
                    }
                    CollapsedMark::Space { .. } => {}
                }
            }
            return InlineResult {
                height: 0.0,
                line_count: 0,
                first_baseline: None,
                last_baseline: None,
            };
        }

        // JLREQ §2.2 / §4.2 东亚基本版面（`line-grid: create kihon-hanmen`）：
        // 将有限可用行长收紧至正文全角字宽的整数倍，剩余零碎像素对称分摊到行内两侧。
        if max_width.is_finite() && self.uses_kihon_hanmen(container_id, &container_style) {
            let fullwidth_advance = self.kihon_hanmen_fullwidth_advance(&container_style, false);
            let grid_step = self
                .resolve_line_height(&container_style)
                .max(container_style.font_size);
            if let Some(kh) =
                crate::line_grid::compute_kihon_hanmen(max_width, fullwidth_advance, grid_step)
            {
                if kh.line_length > 0.0 {
                    origin_x += kh.inline_margin_adjust;
                    max_width = kh.line_length;
                }
            }
        }

        // 首字下沉（Blink `InlineLayoutAlgorithm::PositionLeadingFloats` 对 initial letter box
        // 的处理）：行首的 ::first-letter 下沉盒先于各行放置，登记排除区（floats.rs），首行
        // 按它的块向调整下移；首行起始处已由下沉盒占据，容器的 text-indent 不再计入
        // （缩进含在下沉盒的位置里）。
        let mut letter = letter;
        if letter.is_none() {
            let lead = items
                .iter()
                .take_while(|it| matches!(it.payload, InlinePayload::ListMarker { .. }))
                .count();
            if let Some(&(f, at)) = float_anchors.first() {
                if at <= lead
                    && self.style(f).initial_letter().is_some()
                    && self.place_initial_letter(f, container_id, origin_x, max_width, origin_y)
                {
                    float_anchors.remove(0);
                    letter = self.lines.initial_letter.take();
                }
            }
        }
        let mut first_line = first_line;
        let letter_overlay = letter.map(|_| {
            container_style.text_indent = crate::style::LengthPercentage::Px(0.);
            if let Some(c) = first_line
                .as_mut()
                .and_then(|line| line.overlay.get_mut(&container_id))
            {
                c.text_indent = crate::style::LengthPercentage::Px(0.);
            }
            let mut overlay = self.lines.overlay.clone();
            overlay.insert(container_id, container_style.clone());
            std::mem::replace(&mut self.lines.overlay, overlay)
        });
        let lines_y = origin_y + letter.unwrap_or(0.);

        let saved_hang_clearance = self
            .active_hang_clearance
            .replace(self.compute_hang_clearance(container_id, origin_x, max_width, false));

        self.measure_atomics(&items, max_width);
        // 段内带浮动时首行样式不另行断行（段内浮动要随行重放，见 floats.rs）。
        let mut first_line = first_line.filter(|_| float_anchors.is_empty());
        // 首行样式：首行用首行样式重新收集、整形并断行，其余各行从首行断点续断
        // （inline_lines.rs）；逐行可用区间同样取本 BFC 的排除区。
        let planned = first_line.take().and_then(|line| {
            self.plan_first_line(
                container_id,
                children,
                marker_width,
                (&items, &logical_buf, &collapsed),
                (origin_x, lines_y, max_width),
                line,
            )
        });
        let (lines, slots) = if let Some(plan) = planned {
            items = plan.collected.items;
            collapsed = plan.collected.collapsed;
            first_line = Some(plan.first_line);
            (plan.lines, plan.slots)
        } else if max_width.is_finite()
            && (!float_anchors.is_empty()
                || self
                    .exclusions
                    .max_bottom()
                    .is_some_and(|bottom| bottom > lines_y))
        {
            self.break_lines_around_floats(
                container_id,
                &mut items,
                &logical_buf,
                origin_x,
                lines_y,
                max_width,
                &mut collapsed,
                marker_width,
                anonymous_after_sibling,
                &float_anchors,
            )
        } else {
            let lines = self.wrap_inline_lines(
                container_id,
                &mut items,
                &logical_buf,
                max_width,
                false,
                &mut collapsed,
                None,
            );
            (lines, Vec::new())
        };

        // 1. 逐行求行盒高度与基线。
        let (geoms, y, annot_end) = self.line_geoms(
            container_id,
            &container_style,
            &lines,
            &items,
            lines_y,
            marker_width,
            anonymous_after_sibling,
            &slots,
            first_line.as_ref(),
        );
        self.horizontal_annotation_end = annot_end;

        // 2. 逐行排版，再为跨行尾随折叠空格定位下一行首逻辑字符的光标位置（支持混排 bidi）。
        // CSS Fragmentation §5.4：各行的行内边框盒分别绘制。只有几何转储
        // 需要联合矩形，过早合并会把两行之间和其它文字的背景一起覆盖。
        let mut fragments: BTreeMap<NodeId, Vec<Rect>> = BTreeMap::new();
        let mut split_anchors: Vec<client_rects::LineAnchor> = Vec::new();
        self.reset_text_items(&items);
        let line_count = lines.len();
        let mut track = Vec::new();
        let mut track_starts = Vec::new();
        let mut line_edges: Vec<(f64, f64)> = Vec::with_capacity(line_count);
        // `unicode-bidi: plaintext` 各段的基础方向：同一段的各行共用（见 plaintext_line_direction）。
        let mut plaintext_paragraph = None;
        for (line_idx, line) in lines.iter().enumerate() {
            if self.tracks.enabled {
                track.push((geoms[line_idx].top - origin_y, self.display_items.len()));
                track_starts.push(line_start_offset(&items, line.range.start));
            }
            let is_last_line = line_idx + 1 == line_count;
            let trim_end = trim_trailing_spaces(&items, line.range.start, line.range.end);
            let merged = rejoin_cluster_fragments(&items[line.range.start..trim_end]);
            // `box-decoration-break: clone` 的行内盒在本行断开的一侧也有完整的盒边。
            let cloned =
                self.clone_line_edges(container_id, &items, line.range.clone(), merged.as_ref());
            let line_items = cloned.as_deref().unwrap_or(merged.as_ref());
            if line_items.is_empty() {
                line_edges.push((origin_x, origin_x));
                continue;
            }
            // 首行：换用首行样式放置，先画首行盒背景，装饰线加入首行盒一层（inline_lines.rs）。
            let line_style = first_line.clone().filter(|_| line_idx == 0);
            let first_style = line_style
                .as_ref()
                .and_then(|f| f.overlay.get(&container_id).cloned());
            let base_style = first_style.as_ref().unwrap_or(&container_style);
            // `unicode-bidi: plaintext`：每段按首个强字符决定本行的基础方向，
            // text-align 的 start / end 与缩进随之翻转（Blink `LineInfo::BaseDirection`）。
            let line_style_owned;
            let container_style = match self.plaintext_line_direction(
                &items,
                line.range.start,
                base_style,
                &mut plaintext_paragraph,
            ) {
                Some(dir) if dir != base_style.direction => {
                    let mut flipped = base_style.clone();
                    flipped.direction = dir;
                    line_style_owned = flipped;
                    &line_style_owned
                }
                _ => base_style,
            };
            let indent = line_indent(container_style, max_width, line_idx == 0);
            // 制表位原点：缩进 + 浮动让出的偏移（与断行一致，见 `tab_stops`）。
            let tab_origin = indent
                + slots.get(line_idx).map_or(0., |slot| {
                    if container_style.direction == Direction::Rtl {
                        (max_width - slot.offset - slot.width).max(0.)
                    } else {
                        slot.offset.max(0.)
                    }
                });
            // 浮动逐行排除区：本行在自己的可用区间内对齐与两端对齐。
            let (origin_x, max_width) = match slots.get(line_idx) {
                Some(slot) => (origin_x + slot.offset, slot.width),
                None => (origin_x, max_width),
            };
            let content_left = origin_x;
            let content_right = origin_x + max_width;
            let origin_x = if container_style.direction == Direction::Ltr {
                origin_x + indent
            } else {
                origin_x
            };
            let max_width = (max_width - indent).max(0.);
            let mut inline_elem_bounds = BTreeMap::new();
            let saved_overlay = line_style
                .as_ref()
                .map(|f| std::mem::replace(&mut self.lines.overlay, f.overlay.clone()));
            if let Some(f) = &line_style {
                self.lines.paint = Some((container_id, f.pseudo.clone()));
                if let Some(first) = line_items.first() {
                    self.paint_first_line_box(
                        f,
                        first.paint_owner(),
                        content_left,
                        content_right - content_left,
                        geoms[line_idx].baseline,
                    );
                }
            }
            let line_paint_start = self.display_items.len();
            let mut line_frags = client_rects::LineFragments::default();
            let has_ruby = line_items
                .iter()
                .any(|it| matches!(it.payload, InlinePayload::RubyColumn { .. }));
            let edges = if has_ruby {
                self.last_line_hung_inline = 0.0;
                let before = self.cluster_rect_counts(line_items);
                let edges = self.place_single_line_with_ruby(
                    line_items,
                    ParagraphContext::around(&items, line.range.start, trim_end)
                        .with_tab_origin(tab_origin),
                    container_id,
                    container_style,
                    origin_x,
                    geoms[line_idx],
                    max_width,
                    line.trim_start,
                    line.hyphen_owner,
                    &mut inline_elem_bounds,
                );
                self.record_texts_since(line_items, &before);
                edges
            } else {
                self.last_line_hung_inline = 0.0;
                let saved = std::mem::replace(&mut self.placing_horizontal_line, true);
                let edges = self.place_single_line(
                    line_items,
                    ParagraphContext::around(&items, line.range.start, trim_end)
                        .with_tab_origin(tab_origin),
                    items.get(line.range.end),
                    container_id,
                    container_style,
                    origin_x,
                    geoms[line_idx],
                    max_width,
                    is_last_line,
                    line.trim_start,
                    line.hyphen_owner,
                    &mut inline_elem_bounds,
                    &mut line_frags,
                );
                self.placing_horizontal_line = saved;
                edges
            };
            if let Some(saved) = saved_overlay {
                self.lines.overlay = saved;
                self.lines.paint = None;
            }
            if line_idx == 0 && marker_width.is_some() {
                let delta = if container_style.direction == Direction::Rtl {
                    edges.1 - content_right
                } else {
                    edges.0 - content_left
                };
                self.marker_edges
                    .insert(container_id, (delta, geoms[0].baseline - origin_y));
            }
            if has_ruby {
                for (elem_id, rect) in self.visual_box_parts(inline_elem_bounds) {
                    if elem_id != container_id {
                        fragments.entry(elem_id).or_default().push(rect);
                    }
                }
            } else {
                // 行尾被折叠空白里打开、生成盒片段的行内盒仍在本行留下起始边片段。
                self.record_trailing_open_edges(
                    &items,
                    trim_end..line.range.end,
                    container_id,
                    container_style.direction,
                    edges,
                    geoms[line_idx],
                    &mut line_frags,
                );
                self.flush_line_texts(&mut line_frags);
                // 同一行内被双向重排隔开的视觉段各是一个盒片段（按视觉顺序）。
                for (elem_id, parts) in std::mem::take(&mut line_frags.boxes) {
                    if elem_id != container_id {
                        fragments.entry(elem_id).or_default().extend(parts);
                    }
                }
            }
            // text-overflow 与 -webkit-line-clamp 的截断（只影响绘制，不改行盒几何）。
            // 放在本行文本片段项写入之后：截断副本与省略号片段项排在原片段项之后。
            self.finish_line_overflow(overflow_layout::LineOverflow {
                container_id,
                style: container_style,
                paint_start: line_paint_start,
                line_left: origin_x,
                line_width: max_width,
                edges,
                hung_inline: self.last_line_hung_inline,
                line_items,
                more_lines: !is_last_line,
                last_child: children.last().copied(),
                block_end: geoms[line_idx].bottom,
                axis: overflow_layout::LineAxis::Horizontal(geoms[line_idx]),
            });
            // 块包在行内：容器本身是行内盒，匿名块里的每行也是它的一个片段。
            if container_style.display == Display::Inline {
                let m = self.resolve_font_metrics(container_style);
                let top = container_style.padding[0] + container_style.border_width[0];
                let bottom = container_style.padding[2] + container_style.border_width[2];
                let rect = Rect {
                    x: snap_layout_unit(edges.0),
                    y: snap_layout_unit(geoms[line_idx].baseline - m.ascent - top),
                    width: snap_layout_unit((edges.1 - edges.0).max(0.)),
                    height: snap_layout_unit(m.ascent + m.descent + top + bottom),
                };
                if let Some(anchor) = self.anchor_line(line_items, rect) {
                    split_anchors.push(anchor);
                }
            }
            line_edges.push(edges);
        }

        // CSS Text 3 / Blink `Range::getClientRects()`：断行处被折叠的行尾空格在当前行尾
        // 与下一行首个逻辑字素簇的逻辑起点各产出零宽矩形。
        if !track.is_empty() {
            track.push((y - origin_y, self.display_items.len()));
            self.tracks.record_leads(
                container_id,
                &mut track,
                geoms.iter().map(|g| (g.fragment_lead, g.fragment_gap)),
            );
            self.tracks.lines.insert(container_id, track);
            self.tracks.line_starts.insert(container_id, track_starts);
        }
        self.emit_wrapped_space_rects(
            &items,
            &lines,
            &line_edges,
            &geoms,
            &container_style,
            origin_x,
            max_width,
            first_line.as_ref().map(|f| &f.overlay),
        );

        for (id, parts) in fragments {
            // Blink `getBoundingClientRect()` 用 `gfx::RectF::Union` 合并各片段，空矩形（零宽或零高，
            // 如行尾折叠空白里只有起始标签的片段）不参与；全部为空时取第一段。
            let bounds = parts
                .iter()
                .copied()
                .filter(|r| r.width > 0. && r.height > 0.)
                .reduce(union_rect)
                .unwrap_or_else(|| *parts.first().expect("行内片段非空"));
            self.box_rects.insert(id, bounds);
            // 被剔除的行内盒在全部排版结束后改由后代片段项决定（见 `client_rects`）。
            // ruby / `<rt>` 跨行时同样每行一个片段。
            if matches!(
                self.style(id).display,
                Display::Inline | Display::Ruby | Display::RubyText
            ) {
                if parts.len() > 1 {
                    self.tracks.fragments.insert(id, parts);
                } else {
                    // 收缩包裹和弹性项目可能按新宽度重新排成单行。
                    self.tracks.fragments.remove(&id);
                }
            }
        }
        if container_style.display == Display::Inline {
            if let Some(&first) = children.first() {
                self.split_lines.insert(first, split_anchors);
            }
        }
        self.emit_collapsed_marks(&items, &collapsed, &lines, container_style.direction);
        self.place_inline_oof_marks(&items, &collapsed, &lines, &geoms, &container_style);
        self.active_hang_clearance = saved_hang_clearance;
        if let Some(saved) = letter_overlay {
            self.lines.overlay = saved;
        }

        InlineResult {
            height: y - origin_y,
            line_count,
            first_baseline: geoms.first().map(|g| g.baseline),
            last_baseline: geoms.last().map(|g| g.baseline),
        }
    }

    /// 判断当前行内格式化上下文是否处于东亚基本版面（`line-grid: create kihon-hanmen`）中。
    ///
    /// - 容器自身显式声明 `LineGrid::CreateKihonHanmen` 时立即生效；
    /// - 否则沿同书写模式的普通流内块祖先链向上查找 `LineGrid::CreateKihonHanmen`；
    /// - 遇到 `LineGrid::Create`、浮动、脱流、独立格式化上下文、行内块/表格/注音盒、
    ///   或显式指定非 `auto` 行内宽度的内层盒时停止，避免改动固定宽度小卡片或徽章。
    pub(super) fn uses_kihon_hanmen(
        &self,
        container: NodeId,
        container_style: &ComputedStyle,
    ) -> bool {
        let vertical = container_style.writing_mode.is_vertical();
        let mut cur = Some(container);
        while let Some(id) = cur {
            let st = if id == container {
                container_style
            } else if let Some(s) = self.styles.get(&id) {
                s
            } else {
                break;
            };
            if st.writing_mode != container_style.writing_mode {
                return false;
            }
            match st.line_grid {
                crate::style::LineGrid::CreateKihonHanmen => return true,
                crate::style::LineGrid::Create => return false,
                crate::style::LineGrid::MatchParent => {}
            }
            let inline_size = if vertical { st.height } else { st.width };
            if st.float != FloatSide::None
                || st.position.out_of_flow()
                || self.establishes_independent_fc(id)
                || matches!(
                    st.display,
                    Display::InlineBlock | Display::InlineFlex | Display::Ruby | Display::RubyText
                )
                || st.table.role != crate::style::TableRole::Other
                || inline_size != LengthOrAuto::Auto
                || (!vertical && st.width_keyword.is_some())
            {
                return false;
            }
            cur = self.dom.node(id).parent;
        }
        false
    }

    /// 测量容器主字体全角字 `'水'`（U+6C34）沿行内方向的自然前进宽度；
    /// 字体不含 `'水'` 或前进非正时回退为 `style.font_size`。
    pub(super) fn kihon_hanmen_fullwidth_advance(
        &self,
        style: &ComputedStyle,
        vertical: bool,
    ) -> f64 {
        let ideographic = self
            .fonts
            .primary_font(&style.font_family)
            .filter(|font| font.has_glyph('\u{6C34}'))
            .map(|font| {
                crate::text::shape_run_with_pool(
                    "\u{6C34}",
                    font,
                    ShapeOptions {
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        rtl: false,
                        vertical,
                        lang: None,
                        letter_spacing: 0.0,
                        word_spacing: 0.0,
                        han_kerning: false,
                        prev_char: None,
                        next_char: None,
                        extra_features: &[],
                        font: crate::font_features::FontContext::normal(),
                    },
                    &self.face_pool,
                )
                .total_advance
            })
            .filter(|&adv| adv.is_finite() && adv > 0.0);
        ideographic.unwrap_or(style.font_size)
    }

    /// 查找当前容器或最近建立行网格（`line-grid: create` / `kihon-hanmen` 且书写模式相同）
    /// 的祖先块的行网格步长；若无显式行网格祖先，则回退至当前容器自身行高。
    pub(super) fn resolve_line_grid_step(
        &self,
        container: NodeId,
        container_style: &ComputedStyle,
    ) -> f64 {
        let mut cur = Some(container);
        while let Some(id) = cur {
            let st = if id == container {
                container_style
            } else if let Some(s) = self.styles.get(&id) {
                s
            } else {
                break;
            };
            if st.writing_mode == container_style.writing_mode
                && matches!(
                    st.line_grid,
                    crate::style::LineGrid::Create | crate::style::LineGrid::CreateKihonHanmen
                )
            {
                // 基本版面若挂载于祖先（如宿主为 `body` 注入默认 `kihon-hanmen` 与默认行高，
                // 而正文行高由书籍样式表写在 `p` / `.main_text` 上），当祖先未声明行高或当前
                // 同字号正文段落显式改写了行高时，沿用段落自身行高作为网格步长，同时保留不同字号
                // 标题（如 `h1 { font-size: 2em }`）向 `body` 基本版面网格吸附的 JLREQ §4.2 行为。
                if id != container
                    && st.line_grid == crate::style::LineGrid::CreateKihonHanmen
                    && container_style.line_height != crate::style::LineHeight::Normal
                    && (st.line_height == crate::style::LineHeight::Normal
                        || (container_style.line_height != st.line_height
                            && (container_style.font_size - st.font_size).abs() < 0.5))
                {
                    return self.resolve_line_height(container_style);
                }
                return self.resolve_line_height(st);
            }
            cur = self.dom.node(id).parent;
        }
        self.resolve_line_height(container_style)
    }

    /// 计算本行不含 `line-height` 行距留白与注音 / 着重号的自然内容上下伸展（供行网格吸附使用）。
    ///
    /// 使用 OpenType 排版度量（`typo_ascent` / `typo_descent`，约 `1.0em`）而非含内置行间距的
    /// `hhea` 度量（中日文字体常见 `1.45em`），确保 `<rt>`（`0.5em`）能如 JLREQ §3.3.3 落入
    /// `1.5em`–`1.75em` 行间空白而不误触发 2 倍跳格。
    fn natural_line_extent(
        &self,
        line_items: &[InlineItem],
        container_id: NodeId,
        strut_style: &ComputedStyle,
        hyphen_owner: Option<NodeId>,
    ) -> VExtent {
        let typo_extent = |m: crate::fonts::FontMetrics| {
            if m.typo_ascent > 0.0 || m.typo_descent > 0.0 {
                (m.typo_ascent, m.typo_descent)
            } else {
                (m.ascent, m.descent)
            }
        };
        let (sa, sd) = typo_extent(self.resolve_font_metrics(strut_style));
        let mut ext = VExtent {
            ascent: sa,
            descent: sd,
        };
        let mut top_height: f64 = 0.0;
        let mut bottom_height: f64 = 0.0;
        let mut seen_elems: BTreeSet<NodeId> = BTreeSet::new();
        let mut unite_owner = |owner: NodeId, ext: &mut VExtent| {
            let mut cur = Some(owner);
            while let Some(e) = cur {
                if e == container_id {
                    break;
                }
                if seen_elems.insert(e) {
                    let (a, d) = typo_extent(self.resolve_font_metrics(self.style(e)));
                    let shift = self.inline_shift(e, container_id, None);
                    ext.unite(VExtent {
                        ascent: (a + shift).max(0.0),
                        descent: (d - shift).max(0.0),
                    });
                }
                cur = self.dom.node(e).parent;
            }
        };
        for it in line_items {
            match &it.payload {
                InlinePayload::Text { is_space, .. } => {
                    if *is_space || it.shaped_text.is_empty() {
                        continue;
                    }
                    unite_owner(it.owner_elem, &mut ext);
                    let style = self.style(it.owner_elem);
                    if style.line_height == LineHeight::Normal {
                        if let Some(f) = crate::text::pick_font_for_cluster_with_pool(
                            self.fonts,
                            &style.font_family,
                            &it.shaped_text,
                            Some(&self.face_pool),
                        ) {
                            let eff_size = self.subrun_effective_font_size(style, &f.family);
                            let (a, d) = typo_extent(f.metrics(eff_size));
                            let shift = self.inline_shift(it.owner_elem, container_id, None);
                            ext.unite(VExtent {
                                ascent: (a + shift).max(0.0),
                                descent: (d - shift).max(0.0),
                            });
                        }
                    }
                }
                InlinePayload::RubyColumn { base_items, .. } => {
                    unite_owner(it.owner_elem, &mut ext);
                    for base in base_items {
                        if base.is_plain_text() && !base.is_space() && !base.shaped_text.is_empty()
                        {
                            unite_owner(base.owner_elem, &mut ext);
                        }
                    }
                }
                InlinePayload::Atomic { elem_id } => {
                    if let Some(a) = self.atomic_boxes.get(elem_id) {
                        let st = self.style(*elem_id);
                        if st.align_top {
                            top_height = top_height.max(a.margin_height);
                        } else if st.align_bottom {
                            bottom_height = bottom_height.max(a.margin_height);
                        } else {
                            let owner = self.dom.node(*elem_id).parent.unwrap_or(container_id);
                            let shift = self.inline_shift(owner, container_id, None);
                            ext.unite(VExtent {
                                ascent: (a.baseline + shift).max(0.0),
                                descent: (a.margin_height - a.baseline - shift).max(0.0),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(owner) = hyphen_owner {
            unite_owner(owner, &mut ext);
        }
        ext.descent = ext.descent.max(top_height - ext.ascent);
        ext.ascent = ext.ascent.max(bottom_height - ext.descent);
        ext
    }

    /// 逐行求行盒高度与基线（CSS 2.1 §10.8）。`slots` 非空时各行先按浮动排除区下移。
    /// `first_line` 为首行样式时首行按首行样式求行高（支柱也取首行样式）。
    /// 返回各行几何、末行之后的块向位置与留给后继兄弟的注解空白。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn line_geoms(
        &mut self,
        container: NodeId,
        container_style: &ComputedStyle,
        lines: &[LineInfo],
        items: &[InlineItem],
        origin_y: f64,
        marker_width: Option<f64>,
        anonymous_after_sibling: bool,
        slots: &[floats::LineSlot],
        first_line: Option<&inline_lines::FirstLine>,
    ) -> (Vec<LineGeom>, f64, f64) {
        let mut geoms: Vec<LineGeom> = Vec::with_capacity(lines.len());
        let (annotations, annot_end) = self.line_annotations(
            container,
            lines,
            items,
            false,
            false,
            anonymous_after_sibling,
        );
        let snap_mode = container_style.line_snap;
        let grid_step = if snap_mode != crate::style::LineSnap::None {
            self.resolve_line_grid_step(container, container_style)
        } else {
            0.0
        };
        let snap_enabled = snap_mode != crate::style::LineSnap::None && grid_step > 0.0;
        let mut y = origin_y;
        let mut prev_snap_under_overflow: f64 = 0.0;
        let mut prev_snap_under_leading: f64 = 0.0;
        let mut last_snap_under_excess: f64 = 0.0;
        for (idx, line) in lines.iter().enumerate() {
            // 被浮动挤到下方的行整体下移（见 floats.rs）。
            y += slots.get(idx).map_or(0., |s| s.skip);
            let mut gap_before = if snap_enabled {
                0.0
            } else {
                annotations[idx].gap_before
            };
            let mut fragment_lead = if snap_enabled {
                0.0
            } else {
                annotations[idx].fragment_lead
            };
            let trim_end = trim_trailing_spaces(items, line.range.start, line.range.end);
            let merged = rejoin_cluster_fragments(&items[line.range.start..trim_end]);
            let line_items = merged.as_ref();
            // 注音行同样需要合并祖先行内盒。基文可以继承与段落不同的字号。
            let mut ext = match first_line.filter(|_| idx == 0) {
                Some(line_style) => {
                    let strut = line_style
                        .overlay
                        .get(&container)
                        .cloned()
                        .unwrap_or_else(|| container_style.clone());
                    self.with_overlay(line_style.overlay.clone(), |ctx| {
                        ctx.line_extent(line_items, container, &strut, line.hyphen_owner)
                    })
                }
                None => self.line_extent(line_items, container, container_style, line.hyphen_owner),
            };
            // 行内标记参与首行行盒。外置标记仅在自身基线更低时向下推开内容，
            // 标记基线以下的部分不扩大列表项的首行行距。
            if idx == 0 && container_style.display == Display::ListItem {
                let (marker, text) = container_style.marker_content();
                let visible = text.map_or(
                    container_style.list_style_type != ListStyleType::None,
                    |s| !s.is_empty(),
                );
                if visible && marker.font_size > 0. {
                    let metrics = self.marker_line_extent(container);
                    if marker_width.is_some() {
                        ext.unite(metrics);
                    } else if container_style.list_style_position == ListStylePosition::Outside {
                        ext.ascent = ext.ascent.max(metrics.ascent);
                    }
                }
            }
            // CSS Line Grid 1 / JLREQ §3.3.3：行盒吸附至行网格，标准 50% `<ruby>` 落入行间留白，
            // 保持与普通正文行完全相等的基线步进 `grid_step`，彻底消除「行間ムラ」；同时在首行、
            // 换页首行（`fragment_lead`）、相邻行上下注音碰撞及末行保留防裁切余量，杜绝注音或
            // 高字形脚本在容器/页边被切平。
            if snap_enabled {
                let compute_snapped = |ctx: &Self,
                                       strut: &ComputedStyle,
                                       cur_ext: VExtent|
                 -> (VExtent, f64, f64, f64, f64) {
                    let mut nat =
                        ctx.natural_line_extent(line_items, container, strut, line.hyphen_owner);
                    if strut.line_height == LineHeight::Normal {
                        let strut_m = ctx.resolve_font_metrics(strut);
                        let base_box = ctx.box_extent(strut);
                        if cur_ext.ascent > base_box.ascent {
                            nat.ascent = nat
                                .ascent
                                .max(strut_m.ascent + (cur_ext.ascent - base_box.ascent));
                        }
                        if cur_ext.descent > base_box.descent {
                            nat.descent = nat
                                .descent
                                .max(strut_m.descent + (cur_ext.descent - base_box.descent));
                        }
                    }
                    if idx == 0 && container_style.display == Display::ListItem {
                        let (marker, text) = container_style.marker_content();
                        let visible = text.map_or(
                            container_style.list_style_type != ListStyleType::None,
                            |s| !s.is_empty(),
                        );
                        if visible && marker.font_size > 0.0 {
                            let mm = ctx.resolve_font_metrics(marker);
                            if marker_width.is_some() {
                                nat.unite(VExtent {
                                    ascent: mm.ascent,
                                    descent: mm.descent,
                                });
                            } else if container_style.list_style_position
                                == ListStylePosition::Outside
                            {
                                nat.ascent = nat.ascent.max(mm.ascent);
                            }
                        }
                    }
                    let has_annotations = items[line.range.clone()].iter().any(|it| {
                        matches!(it.payload, InlinePayload::RubyColumn { .. })
                            || (it.is_plain_text()
                                && ctx.style(it.owner_elem).emphasis_mark().is_some())
                    });
                    let (ann_over, ann_under) = if has_annotations {
                        let overflow = ctx.horizontal_annotation_overflow(
                            &items[line.range.clone()],
                            container,
                            cur_ext,
                            strut.font_size,
                        );
                        let over = if overflow.has_over {
                            ((cur_ext.ascent - overflow.start) - nat.ascent).max(0.0)
                        } else {
                            0.0
                        };
                        let under = if overflow.has_under {
                            ((cur_ext.descent - overflow.end) - nat.descent).max(0.0)
                        } else {
                            0.0
                        };
                        (over, under)
                    } else {
                        (0.0, 0.0)
                    };
                    let (snapped_asc, snapped_desc) = crate::line_grid::snap_line_box_to_grid(
                        nat.ascent,
                        nat.descent,
                        ann_over,
                        ann_under,
                        grid_step,
                        snap_mode,
                    );
                    let req_over = nat.ascent + ann_over;
                    let req_under = nat.descent + ann_under;
                    let over_excess = (req_over - snapped_asc).max(0.0);
                    let under_excess = (req_under - snapped_desc).max(0.0);
                    let over_leading = (snapped_asc - nat.ascent).max(0.0);
                    let under_leading = (snapped_desc - nat.descent).max(0.0);
                    (
                        VExtent {
                            ascent: snapped_asc,
                            descent: snapped_desc,
                        },
                        over_excess,
                        under_excess,
                        over_leading,
                        under_leading,
                    )
                };
                let (snapped_ext, over_excess, under_excess, _over_leading, under_leading) =
                    match first_line.filter(|_| idx == 0) {
                        Some(line_style) => {
                            let strut = line_style
                                .overlay
                                .get(&container)
                                .cloned()
                                .unwrap_or_else(|| container_style.clone());
                            self.with_overlay(line_style.overlay.clone(), |ctx| {
                                compute_snapped(ctx, &strut, ext)
                            })
                        }
                        None => compute_snapped(self, container_style, ext),
                    };
                ext = snapped_ext;
                fragment_lead = over_excess;
                if idx == 0 {
                    gap_before = over_excess;
                } else {
                    let collision =
                        (prev_snap_under_overflow + over_excess - prev_snap_under_leading).max(0.0);
                    if collision > 1e-6 {
                        gap_before = (collision / grid_step).ceil() * grid_step;
                    }
                }
                prev_snap_under_overflow = under_excess;
                prev_snap_under_leading = under_leading;
                last_snap_under_excess = under_excess;
            }
            y += gap_before;
            let baseline = y + ext.ascent;
            geoms.push(LineGeom {
                fragment_lead,
                fragment_gap: gap_before,
                top: y,
                bottom: baseline + ext.descent,
                baseline,
                over_rt_baseline: annotations[idx].over_offset.map(|offset| baseline + offset),
                under_rt_baseline: annotations[idx]
                    .under_offset
                    .map(|offset| baseline + offset),
            });
            y += ext.ascent + ext.descent;
        }
        if snap_enabled {
            y += last_snap_under_excess;
        } else {
            y += annotations[lines.len()].gap_before;
        }
        // 栏坐标排版：越过栏底的行移到下一栏的栏顶（见 floats.rs）。
        let tops: Vec<f64> = geoms.iter().map(|g| g.top).collect();
        let push = self.align_lines_to_columns(container_style, &tops, y);
        for (g, &d) in geoms.iter_mut().zip(&push) {
            if d != 0. {
                g.top += d;
                g.bottom += d;
                g.baseline += d;
                if let Some(b) = &mut g.over_rt_baseline {
                    *b += d;
                }
                if let Some(b) = &mut g.under_rt_baseline {
                    *b += d;
                }
            }
        }
        y += push.last().copied().unwrap_or(0.);
        (geoms, y, if snap_enabled { 0.0 } else { annot_end })
    }

    /// 逻辑位置 `after_item` 之后的光标：前一个已排版文本项的行内末端，否则下一个已排版文本项的起点。
    /// 返回 `(x, 所在字素簇矩形的 y)`。
    pub(super) fn caret_after_item(
        &self,
        items: &[InlineItem],
        after_item: Option<usize>,
        direction: Direction,
        empty: Option<NodeId>,
    ) -> Option<(f64, f64)> {
        let cluster_rect = |it: &InlineItem| -> Option<Rect> {
            let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = it.payload
            else {
                return None;
            };
            self.text_clusters
                .get(&text_node_id)?
                .rects
                .get(cluster_idx)?
                .last()
                .copied()
        };
        // 空元素与相邻项共享的祖先不跨越盒边；其余边缘（含边距）属于间隔。
        let outside_edges = |it: &InlineItem, elem: NodeId, side: usize| -> f64 {
            it.edges
                .iter()
                .filter(|edge| {
                    if edge.side != side {
                        return false;
                    }
                    let mut ancestor = self.dom.node(elem).parent;
                    while let Some(id) = ancestor {
                        if id == edge.elem {
                            return false;
                        }
                        ancestor = self.dom.node(id).parent;
                    }
                    true
                })
                .map(|edge| edge.advance)
                .sum()
        };
        let next_from = match after_item.map(|i| i.min(items.len().saturating_sub(1))) {
            Some(i) => {
                if let Some(r) = cluster_rect(&items[i]) {
                    let precise_end = match items[i].payload {
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            ..
                        } => self
                            .cluster_caret_end
                            .get(&(text_node_id, cluster_idx))
                            .copied(),
                        _ => None,
                    };
                    let x = match direction {
                        // 光标落在未取整的字前进末端（LayoutUnit 向下截断），而非外扩后的矩形右缘。
                        Direction::Ltr => precise_end.map_or(r.x + r.width, floor_layout_unit),
                        Direction::Rtl => r.x,
                    };
                    let x = if let Some(elem) = empty {
                        match direction {
                            Direction::Ltr => x + outside_edges(&items[i], elem, 1),
                            Direction::Rtl => x - outside_edges(&items[i], elem, 3),
                        }
                    } else {
                        x
                    };
                    return Some((x, r.y));
                }
                i + 1
            }
            None => 0,
        };
        items.iter().skip(next_from).find_map(|it| {
            cluster_rect(it).map(|r| {
                let Some(elem) = empty else {
                    return match direction {
                        Direction::Ltr => (r.x, r.y),
                        Direction::Rtl => (r.x + r.width, r.y),
                    };
                };
                // 行首空元素位于下一元素的起始边缘之外，不能带上后者的内边距。
                // 从后一段的字形坐标还原基线，再按空元素自身字体计算顶边。
                let side = if direction == Direction::Ltr { 3 } else { 1 };
                let advance = outside_edges(it, elem, side);
                let x = match direction {
                    Direction::Ltr => r.x - advance,
                    Direction::Rtl => r.x + r.width + advance,
                };
                let baseline = r.y + self.resolve_font_metrics(self.style(it.owner_elem)).ascent;
                (
                    x,
                    baseline - self.resolve_font_metrics(self.style(elem)).ascent,
                )
            })
        })
    }

    /// 行内项 `idx` 在所在行中按 UAX #9 解析出的双向段方向（找不到所在行时取段落方向）。
    pub(super) fn item_run_rtl(
        items: &[InlineItem],
        lines: &[LineInfo],
        idx: usize,
        base: Direction,
    ) -> bool {
        let Some(line) = lines.iter().find(|l| l.range.contains(&idx)) else {
            return base == Direction::Rtl;
        };
        let mut text = String::new();
        let mut pos = 0;
        for (i, it) in items[line.range.clone()].iter().enumerate() {
            if line.range.start + i == idx {
                pos = text.len();
            }
            text.push_str(&it.shaped_text);
        }
        bidi_visual_runs(&text, base)
            .iter()
            .find(|r| r.byte_start <= pos && pos < r.byte_end)
            .map_or(base == Direction::Rtl, |r| r.rtl)
    }

    pub(super) fn place_inline_oof_marks(
        &mut self,
        items: &[InlineItem],
        marks: &[CollapsedMark],
        lines: &[LineInfo],
        geoms: &[LineGeom],
        container_style: &ComputedStyle,
    ) {
        for mark in marks {
            let CollapsedMark::OutOfFlow { elem, after_item } = *mark else {
                continue;
            };
            let after_item = after_item.map(|i| i.min(items.len().saturating_sub(1)));
            // 所在行：前一项所在的行；没有前一项时为首行。
            let line_idx = after_item
                .and_then(|i| lines.iter().position(|l| l.range.contains(&i)))
                .unwrap_or(0);
            let (Some(line), Some(geom)) = (lines.get(line_idx), geoms.get(line_idx)) else {
                continue;
            };
            // 不透明项取其后字符的级别；位于行尾时取前一字符。
            let next = after_item.map_or(line.range.start, |a| a + 1);
            let probe = if line.range.contains(&next) {
                next
            } else {
                after_item.unwrap_or(line.range.start)
            };
            let rtl = Self::item_run_rtl(items, lines, probe, container_style.direction);
            let prev = after_item.filter(|&a| line.range.contains(&a));
            let Some(x) = self.oof_inline_position(items, line, prev, rtl) else {
                continue;
            };
            // 锚定在本行第一个有几何的项上。
            let anchor = items[line.range.clone()]
                .iter()
                .find_map(|it| match it.payload {
                    InlinePayload::Text {
                        text_node_id,
                        cluster_idx,
                        ..
                    } => {
                        let rects = self
                            .text_clusters
                            .get(&text_node_id)?
                            .rects
                            .get(cluster_idx)?;
                        let r = *rects.last()?;
                        Some((
                            OofAnchor::Cluster(text_node_id, cluster_idx, rects.len() - 1),
                            r,
                        ))
                    }
                    InlinePayload::Atomic { elem_id } => {
                        Some((OofAnchor::Box(elem_id), *self.box_rects.get(&elem_id)?))
                    }
                    _ => None,
                });
            let (anchor, at) = anchor.unwrap_or((OofAnchor::Abs, zero_rect()));
            self.oof_static.insert(
                elem,
                OofStatic {
                    anchor,
                    dx: x - at.x,
                    dy: geom.top - at.y,
                    rtl,
                },
            );
        }
    }

    /// 定位阶段读取脱流盒的静态位置 `(x, y, rtl)`（见 [`OofStatic`]）。
    pub(super) fn oof_static_point(&self, id: NodeId) -> Option<(f64, f64, bool)> {
        let p = self.oof_static.get(&id)?;
        let (ax, ay) = match p.anchor {
            OofAnchor::Abs => (0., 0.),
            OofAnchor::Cluster(node, c, i) => {
                let r = self.text_clusters.get(&node)?.rects.get(c)?.get(i)?;
                (r.x, r.y)
            }
            OofAnchor::Box(elem) => {
                let r = self.box_rects.get(&elem)?;
                (r.x, r.y)
            }
        };
        Some((ax + p.dx, ay + p.dy, p.rtl))
    }

    /// 脱流盒在行内的落点：紧接前一项的行内末端（`rtl` 段为前一项的左缘），
    /// 没有前一项时取本行首项的行内起点。原子行内盒计入外边距。
    pub(super) fn oof_inline_position(
        &self,
        items: &[InlineItem],
        line: &LineInfo,
        prev: Option<usize>,
        rtl: bool,
    ) -> Option<f64> {
        let geometry = |it: &InlineItem| -> Option<(Rect, f64, f64, Option<f64>)> {
            match it.payload {
                InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } => {
                    let r = *self
                        .text_clusters
                        .get(&text_node_id)?
                        .rects
                        .get(cluster_idx)?
                        .last()?;
                    let end = self
                        .cluster_caret_end
                        .get(&(text_node_id, cluster_idx))
                        .copied();
                    Some((r, 0., 0., end))
                }
                InlinePayload::Atomic { elem_id } => {
                    let r = *self.box_rects.get(&elem_id)?;
                    let [_, mr, _, ml] = self.style(elem_id).margin;
                    Some((r, ml, mr, None))
                }
                _ => None,
            }
        };
        if let Some(p) = prev {
            for it in items[line.range.start..=p].iter().rev() {
                if let Some((r, ml, mr, end)) = geometry(it) {
                    return Some(if rtl {
                        r.x - ml
                    } else {
                        // 光标落在未取整的字前进末端（LayoutUnit 向下截断）。
                        end.map_or(r.x + r.width + mr, floor_layout_unit)
                    });
                }
            }
        }
        let from = prev.map_or(line.range.start, |p| p + 1);
        items[from.min(line.range.end)..line.range.end]
            .iter()
            .find_map(|it| {
                let (r, ml, mr, _) = geometry(it)?;
                Some(if rtl { r.x + r.width + mr } else { r.x - ml })
            })
    }

    /// 为 [`CollapsedMark`] 产出零宽矩形（Blink：折叠空白映射到相邻光标位置；整个文本节点都被折叠时没有矩形）。
    pub(super) fn emit_collapsed_marks(
        &mut self,
        items: &[InlineItem],
        marks: &[CollapsedMark],
        lines: &[LineInfo],
        direction: Direction,
    ) {
        let visible_nodes: BTreeSet<NodeId> = items
            .iter()
            .filter_map(|it| match it.payload {
                InlinePayload::Text { text_node_id, .. } => Some(text_node_id),
                _ => None,
            })
            .filter(|n| {
                self.text_clusters
                    .get(n)
                    .is_some_and(|tc| tc.rects.iter().any(|r| !r.is_empty()))
            })
            .collect();
        for mark in marks {
            match *mark {
                CollapsedMark::Space {
                    text_node,
                    cluster_idx,
                    owner,
                    after_item,
                } => {
                    if !visible_nodes.contains(&text_node) {
                        continue;
                    }
                    // 软换行前的首个空格只在与它同一文本节点的行片段上有光标。
                    // 其余被折叠的字符只映射到下一片段。若新行从另一节点开始，
                    // 原节点已结束，不能把首个空格在上一行的光标复制给它们。
                    if let Some(i) =
                        after_item.filter(|&i| items.get(i).is_some_and(InlineItem::is_space))
                    {
                        let same_node = |item: &InlineItem| {
                            matches!(item.payload,
                            InlinePayload::Text { text_node_id, .. } if text_node_id == text_node)
                        };
                        if same_node(&items[i])
                            && !items.get(i + 1).is_some_and(same_node)
                            && lines
                                .binary_search_by_key(&(i + 1), |line| line.range.start)
                                .is_ok()
                        {
                            continue;
                        }
                    }
                    // 若折叠的是下一文本节点的前导空白，其光标归属该节点第一个可见簇。
                    // 不可使用前一个整形段未经舍入的末端，尤其是不同字号的行内兄弟。
                    let leading = after_item.filter(|&i| {
                        matches!(items.get(i).map(|item| &item.payload),Some(InlinePayload::Text{text_node_id,..}) if *text_node_id!=text_node)
                    }).and_then(|i|Some((i+1,items.get(i+1)?))).and_then(|(next,it)|{
                        let InlinePayload::Text{text_node_id,cluster_idx:first,..}=it.payload else{return None};
                        if text_node_id!=text_node || first<=cluster_idx{return None;}
                        let r=self.text_clusters.get(&text_node)?.rects.get(first)?.first()?;
                        // 光标的行内起点随该簇所在双向段的方向（RTL 段在右缘）。
                        let rtl = Self::item_run_rtl(items, lines, next, direction);
                        Some((if rtl {r.x+r.width}else{r.x},r.y))
                    });
                    let Some((x, y)) = leading
                        .or_else(|| self.caret_after_item(items, after_item, direction, None))
                    else {
                        continue;
                    };
                    let m = self.resolve_font_metrics(self.style(owner));
                    if let Some(rects) = self
                        .text_clusters
                        .get_mut(&text_node)
                        .and_then(|tc| tc.rects.get_mut(cluster_idx))
                    {
                        if rects.is_empty() {
                            rects.push(Rect {
                                x: snap_layout_unit(x),
                                y: snap_layout_unit(y),
                                width: 0.0,
                                height: snap_layout_unit(m.ascent + m.descent),
                            });
                        }
                    }
                }
                CollapsedMark::OutOfFlow { .. } => {}
                CollapsedMark::EmptyInline { elem, after_item } => {
                    if self.box_rects.contains_key(&elem) {
                        continue;
                    }
                    let Some((x, y)) =
                        self.caret_after_item(items, after_item, direction, Some(elem))
                    else {
                        continue;
                    };
                    let m = self.resolve_font_metrics(self.style(elem));
                    self.box_rects.insert(
                        elem,
                        Rect {
                            x: snap_layout_unit(x),
                            y: snap_layout_unit(y),
                            width: 0.0,
                            height: snap_layout_unit(m.ascent + m.descent),
                        },
                    );
                }
            }
        }
    }
}
