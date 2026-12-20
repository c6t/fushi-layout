//! 连续文本和字体分段。
use super::*;

impl<'a> LayoutContext<'a> {
    // 同一行内盒的相邻文本可以跨注释或脱流元素保持连续。即使中间
    // 的行内盒只含折叠空格，它的片段边界也需要保留。
    pub(super) fn uninterrupted_text(&self, owner: NodeId, left: NodeId, right: NodeId) -> bool {
        if left == right {
            return true;
        }
        let mut inside = false;
        for &child in &self.dom.node(owner).children {
            if child == left || child == right {
                if inside {
                    return true;
                }
                inside = true;
            } else if inside
                && self.dom.tag_name(child).is_some()
                && !self.is_out_of_flow(child)
                && self.style(child).display != Display::None
            {
                return false;
            }
        }
        false
    }

    /// CSS Text §7.3：只改颜色和装饰的行内边界不应中止字偶距与连字。
    ///
    /// 对齐 Blink：样式相同、只是被元素切开的文本在 InlineItemsBuilder / ShapeResult 里
    /// 按整段整形，只有行内方向上的 margin / border / padding 会中止整形。边按逻辑方向取：
    /// 横排看左右，竖排看上下（`direction: rtl` 时首尾互换）。
    pub(super) fn can_shape_across(&self, left: NodeId, right: NodeId, vertical: bool) -> bool {
        let a = self.style(left);
        let b = self.style(right);
        // 物理边下标 0 上 1 右 2 下 3 左：左项取行内结束边，右项取行内开始边。
        let (end, start) = match (vertical, a.direction == Direction::Rtl) {
            (false, false) => (1, 3),
            (false, true) => (3, 1),
            (true, false) => (2, 0),
            (true, true) => (0, 2),
        };
        // 对齐 Blink `InlineNode::SegmentFontOrientation` + `InlineItemSegments::PopulateItemsFromFontOrientation`：
        // 竖排 `text-orientation: mixed` 下，Blink 按每个 `InlineItem` 切分朝向段（不合并相邻同朝向段），
        // `HarfBuzzShaper::Shape` 逐段调用 `ShapeSegment`——保留整段前后文用于连写和标点挤压，
        // 但字偶距与连字不跨元素边界。
        if vertical
            && (crate::writing_modes::font_orientation(a)
                == crate::writing_modes::FontOrientation::VerticalMixed
                || crate::writing_modes::font_orientation(b)
                    == crate::writing_modes::FontOrientation::VerticalMixed)
        {
            return false;
        }
        a.font_size == b.font_size
            && a.font_weight == b.font_weight
            && a.font_skew == b.font_skew
            && a.synthesize_style == b.synthesize_style
            && a.direction == b.direction
            && a.letter_spacing == b.letter_spacing
            && a.word_spacing == b.word_spacing
            && a.text_spacing_trim == b.text_spacing_trim
            && a.text_autospace == b.text_autospace
            && a.punctuation_style == b.punctuation_style
            && a.font_harmonize == b.font_harmonize
            && a.font_family == b.font_family
            && a.writing_mode == b.writing_mode
            // 字体特性不同（FontDescription 不同）的行内边界必须分开整形。
            && a.font_variant == b.font_variant
            && a.padding[end] == 0.0
            && a.border_width[end] == 0.0
            && a.margin[end] == 0.0
            && b.padding[start] == 0.0
            && b.border_width[start] == 0.0
            && b.margin[start] == 0.0
            && self.dom.effective_lang(left) == self.dom.effective_lang(right)
    }

    pub(super) fn split_indexed_style_font_runs(
        &self,
        line_items: &[InlineItem],
        indices: &[usize],
        vertical: bool,
    ) -> Vec<StyledFontSubrun> {
        let mut out: Vec<StyledFontSubrun> = Vec::new();
        // 横排保留的制表符不整形（见 `tab_stops`），前后的文本也不跨它合并整形。
        let mut barrier = false;
        // 按 owner 缓存回退栈首个无 `unicode-range` 限制的字体面，单标量直接走无锁 BMP cmap 检查。
        let mut cached_owner: Option<(NodeId, Option<&'a LoadedFont>)> = None;
        for &li in indices {
            let it = &line_items[li];
            let is_shy = it.is_soft_hyphen();
            if !vertical && tab_stops::is_preserved_tab(it) {
                barrier = true;
                continue;
            }
            if it.shaped_text.is_empty() && !is_shy {
                continue;
            }
            let style = self.style(it.owner_elem);
            let font_family: &str = if is_shy {
                out.last()
                    .map(|prev| prev.font_family.as_str())
                    .or_else(|| {
                        self.fonts
                            .primary_font(&style.font_family)
                            .map(|f| f.family.as_str())
                    })
                    .unwrap_or("")
            } else {
                let fast_first = match cached_owner {
                    Some((owner, f)) if owner == it.owner_elem => f,
                    _ => {
                        let f = self.fonts.single_unconditional_first(&style.font_family);
                        cached_owner = Some((it.owner_elem, f));
                        f
                    }
                };
                let mut picked: Option<&'a LoadedFont> = None;
                if let Some(first) = fast_first {
                    let mut chars = it.shaped_text.chars();
                    if let (Some(ch), None) = (chars.next(), chars.next()) {
                        if first.has_glyph(ch) {
                            picked = Some(first);
                        }
                    }
                }
                picked
                    .or_else(|| {
                        crate::text::pick_font_for_cluster_with_pool(
                            self.fonts,
                            &style.font_family,
                            &it.shaped_text,
                            Some(&self.face_pool),
                        )
                    })
                    .map_or("", |f| f.family.as_str())
            };
            let upright = if vertical {
                // text-orientation 与 sideways-* 决定直立还是侧转（Blink `ComputeFontOrientation`）。
                it.shaped_text
                    .chars()
                    .find(|c| !c.is_control())
                    .is_some_and(|c| crate::writing_modes::is_upright_in_vertical(style, c))
            } else {
                false
            };

            let can_merge = !std::mem::take(&mut barrier)
                && out.last().is_some_and(|prev: &StyledFontSubrun| {
                    let prev_item = &line_items[*prev.item_indices.last().expect("非空子段")];
                    let left = prev_item.owner_elem;
                    let (end_edge, start_edge) =
                        match (vertical, self.style(left).direction == Direction::Rtl) {
                            (false, false) => (1, 3),
                            (false, true) => (3, 1),
                            (true, false) => (2, 0),
                            (true, true) => (0, 2),
                        };
                    prev.font_family == font_family
                        && prev.upright == upright
                        && prev_item.edge_width(end_edge) == 0.0
                        && it.edge_width(start_edge) == 0.0
                        && (left == it.owner_elem
                            || self.can_shape_across(left, it.owner_elem, vertical))
                });
            if can_merge {
                let last = out.last_mut().expect("非空");
                let start = last.text.len();
                last.text.push_str(&it.shaped_text);
                let end = last.text.len();
                last.item_indices.push(li);
                last.local_ranges.push((start, end));
            } else {
                let end = it.shaped_text.len();
                out.push(StyledFontSubrun {
                    owner_elem: it.owner_elem,
                    font_family: font_family.to_owned(),
                    upright,
                    text: it.shaped_text.clone(),
                    item_indices: vec![li],
                    local_ranges: vec![(0, end)],
                });
            }
        }
        out
    }
}
