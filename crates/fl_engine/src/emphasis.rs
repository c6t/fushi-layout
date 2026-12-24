//! CSS Text Decoration 3 §3：着重号按字素簇单独整形。装饰不产生 DOM 文本或选择范围。

use super::{
    horizontal_rt_vertical_span, pick_font_for_cluster, shape_run, snap_layout_unit, DisplayItem,
    InlineItem, LayoutContext, PositionedGlyph, Rect, ShapeOptions,
};
use crate::ruby::vertical_rl_rt_horizontal_span;

impl LayoutContext<'_> {
    /// 按整行连续文本计算音节起点，样式节点不能把同一音节变为两个圈点。
    pub(super) fn emphasis_starts(&self, items: &[InlineItem]) -> Vec<bool> {
        if !items
            .iter()
            .any(|it| self.style(it.owner_elem).text_emphasis.is_some())
        {
            return Vec::new();
        }
        let mut text = String::new();
        let mut offsets = Vec::with_capacity(items.len());
        for it in items {
            offsets.push(text.len());
            if it.is_plain_text() {
                text.push_str(&it.shaped_text);
            } else {
                text.push('\u{fffc}');
            }
        }
        let bounds = crate::akshara::akshara_boundaries(&text);
        offsets
            .into_iter()
            .map(|i| bounds.binary_search(&i).is_ok())
            .collect()
    }

    pub(super) fn paint_emphasis(&mut self, item: &InlineItem, rect: Rect, vertical: bool) {
        self.paint_emphasis_with_offset(item, rect, vertical, 0.0);
    }

    /// 按字素簇绘制着重号；当同侧存在 `<ruby>` 注音层时通过 `outward_shift` 向外避让（JLREQ §3.3.8）：
    /// - 横排 `over` 向上外移 `-shift`，`under` 向下外移 `+shift`；
    /// - 竖排右侧（`!emphasis_left`）向右外移 `+shift`，左侧（`emphasis_left`）向左外移 `-shift`。
    pub(super) fn paint_emphasis_with_offset(
        &mut self,
        item: &InlineItem,
        rect: Rect,
        vertical: bool,
        outward_shift: f64,
    ) {
        let shift = outward_shift.max(0.0);
        let style = self.style(item.owner_elem);
        let Some(mark) = style.emphasis_mark() else {
            return;
        };
        let mark: &str = &mark;
        // Blink 按字素簇首字符判定是否接受着重号（`Character::CanReceiveTextEmphasis`）。
        if rect.width <= 0.
            || rect.height <= 0.
            || !item
                .shaped_text
                .chars()
                .next()
                .is_some_and(crate::style::emphasis_style::can_receive_emphasis)
        {
            return;
        }
        let Some(font) = pick_font_for_cluster(self.fonts, &style.font_family, mark) else {
            return;
        };
        // 遵循 W3C CSS Text Decoration 3 §3 与 JLREQ §3.3.8：着重号默认字号精确取基文字号的 0.5 倍，
        // 与 `<rt>` 50% 级联字号一致，不再模仿 Blink 向整像素四舍五入。
        let size = style.font_size * 0.5;
        if size <= 0.0 {
            return;
        }
        let lang = self.dom.effective_lang(item.owner_elem);
        let shaped = shape_run(
            mark,
            font,
            ShapeOptions {
                font_size: size,
                font_weight: style.font_weight,
                rtl: false,
                vertical,
                lang: lang.as_deref(),
                letter_spacing: 0.,
                word_spacing: 0.,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
                font: crate::font_features::FontContext::new(style, self.fonts),
            },
        );
        if shaped.glyphs.is_empty() {
            return;
        }
        let fm = font.metrics(size);
        if vertical && shaped.glyphs.len() == 1 {
            // 着重号按字形墨迹的中心对齐到字素中点，不能把它当成普通的竖排文字，
            // 也不能用整字身的中点代替实际墨迹中心。
            let glyph = &shaped.glyphs[0];
            if let Some(face) = font.rustybuzz_face(style.font_weight) {
                if let Some(ink) =
                    face.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(glyph.glyph_id))
                {
                    let scale =
                        crate::fonts::cached_font_size(size) / f64::from(face.units_per_em());
                    let ink_x = ((f64::from(ink.x_min) * scale).floor()
                        + (f64::from(ink.x_max) * scale).ceil())
                        / 2.;
                    let ink_y = ((f64::from(ink.y_min) * scale).floor()
                        + (f64::from(ink.y_max) * scale).ceil())
                        / 2.;
                    // 先由正文中央基线收缩到字面边界，再叠加同侧注音层外推偏移并按着重号自己的字母基线
                    // 向外定位。正文半行距与符号升降部不能合并取整。
                    let leading = ((rect.width - style.font_size) / 2.).floor();
                    let baseline = if style.emphasis_left {
                        rect.x + leading - shift - (fm.typo_ascent + 1.)
                    } else {
                        rect.x + rect.width - leading + shift + (fm.typo_descent + 1.)
                    };
                    let anchor = baseline + (fm.ascent - fm.descent) / 2.;
                    let y = rect.y + rect.height / 2. + ink_y;
                    let run = DisplayItem::GlyphRun {
                        font_family: shaped.font_family,
                        font_size: size,
                        font_weight: style.font_weight,
                        color: style.emphasis_color.unwrap_or(style.color),
                        baseline_y: y,
                        glyphs: vec![PositionedGlyph {
                            glyph_id: glyph.glyph_id,
                            x: anchor - ink_x,
                            y,
                            x_advance: 0.,
                            y_advance: 0.,
                        }],
                        source: None,
                    };
                    #[cfg(all(windows, feature = "windows-skia"))]
                    self.display_items.register_vertical_mark([ink_x, -ink_y]);
                    self.display_items.push((item.paint_owner(), run));
                    return;
                }
            }
        }
        // 与同一侧的 ruby 共享字面间距，但每个符号独立居中，不拉伸基文；存在同侧注音层时向外避让。
        let (mut x, mut y) = if vertical {
            let (left, width) = vertical_rl_rt_horizontal_span(
                rect.x,
                rect.width,
                style.font_size,
                size,
                fm,
                false,
                style.emphasis_left,
            );
            let shifted_left = if style.emphasis_left {
                left - shift
            } else {
                left + shift
            };
            (
                shifted_left + width / 2.,
                rect.y + (rect.height - shaped.total_advance) / 2.,
            )
        } else {
            let (top, _) = horizontal_rt_vertical_span(
                rect.y,
                self.resolve_font_metrics(style),
                fm,
                false,
                style.emphasis_under,
            );
            let shifted_top = if style.emphasis_under {
                top + shift
            } else {
                top - shift
            };
            (
                rect.x + (rect.width - shaped.total_advance) / 2.,
                shifted_top + fm.ascent,
            )
        };
        let baseline_y = y;
        let mut glyphs = Vec::with_capacity(shaped.glyphs.len());
        for g in shaped.glyphs {
            glyphs.push(PositionedGlyph {
                glyph_id: g.glyph_id,
                x: snap_layout_unit(x + g.x_offset),
                y: snap_layout_unit(y - g.y_offset),
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            });
            if vertical {
                y += g.inline_advance(true)
            } else {
                x += g.inline_advance(false)
            }
        }
        let run = DisplayItem::GlyphRun {
            font_family: shaped.font_family,
            font_size: size,
            font_weight: style.font_weight,
            color: style.emphasis_color.unwrap_or(style.color),
            baseline_y,
            glyphs,
            source: None,
        };
        self.display_items.push((item.paint_owner(), run));
    }
}
