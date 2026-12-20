//! CSS Inline 3 §7 首字下沉（`::first-letter { initial-letter: <size> [<sink>] }`）。
//!
//! 行为与 Chrome 158（Blink 分支 refs/branch-heads/8127）一致，下列 Blink 名称只用来指明对应的行为，代码独立编写：
//! - 字号：`StyleResolver::ComputeInitialLetterFont`（style_resolver.cc）——目标大写字母高度为
//!   `段落行高 × (size − 1) + 段落大写字母高度`，按首字母字体的大写高度比例换算字号，
//!   实际大写高度仍超出时逐次减 1px。全程是 float 运算；大写高度取 Skia 字体度量的
//!   `fCapHeight`，CfT 158 的 Web 字体走 Fontations（skrifa `Metrics`）：先算
//!   `scale = 字号 / unitsPerEm`，再乘设计单位，两步都按 f32 舍入（见 `cap_height`）；
//! - 首字盒内的文字：`AdjustInitialLetterInTextPosition`——行盒度量取墨迹的上下沿，
//!   文字片段的块向偏移是 `−首字字体 ascent`（相对基线），片段高度沿用首字盒根行盒的
//!   文字高度（`InlineBoxState::text_height`，即 ::first-letter 计算字号的 ascent + descent）；
//! - 盒尺寸：`CalculateInitialLetterBoxInlineSize` / `AdjustInitialLetterInTextPosition`——行内尺寸为
//!   text-indent 加字形墨迹宽度，块尺寸为墨迹高度，字形按墨迹左上角对齐；
//! - 块方向位置：`ComputeInitialLetterBoxBlockOffset`（`InitialLetterBlockPositioning` 已稳定）——
//!   size ≥ sink 时周围文字整体下移 `行高 × (size − sink)`，字母基线落在第 size 行的基线；
//!   size < sink 时文字不动，盒占满 sink 行；段落行距取 `CalculateLeadingSpace`（line_utils.cc），
//!   上半行距向下取整到整像素；
//! - 越过先前的首字下沉盒：`InlineLayoutAlgorithm::Layout` 里以首字下沉开头的行内格式化上下文
//!   把首行的 BFC 块向偏移推到 `ExclusionSpace::InitialLetterClearanceOffset(kBoth)` 之下；
//! - 排除区：`CreateExclusionSpaceForInitialLetterBox`——外边距盒位于首行行首（含段落 text-indent），
//!   登记在本块格式化上下文的排除区（floats.rs 的 `ExclusionSpace`）里，与浮动共用逐行避让
//!   （`break_lines_around_floats` 的逐行区间）；它不参与 `clear`，所在段落的高度也不包含它：
//!   段落比下沉盒短时，后继段落的行同样让开它（CfT 158 实测：单行段落高 15px，
//!   下一段首行从盒右缘起排）。
use super::{line_indent, LayoutContext, NodeId, PositionedGlyph, ShapeOptions};
use crate::display_list::DisplayItem;
use crate::dom::NodeKind;
use crate::fonts::cached_font_size;
use crate::fragments::Rect;
use crate::style::{ComputedStyle, Direction, FloatSide};

/// Blink `LayoutUnit(float)`：按 1/64 向零截断。
fn layout_unit(v: f64) -> f64 {
    (v * 64.).trunc() / 64.
}

/// 收集轮廓所有点（含控制点）的包围盒，同 `SkPath::getBounds`。y 向上（字体坐标）。
struct BoundsPen {
    min: (f32, f32),
    max: (f32, f32),
}

impl BoundsPen {
    fn add(&mut self, x: f32, y: f32) {
        self.min = (self.min.0.min(x), self.min.1.min(y));
        self.max = (self.max.0.max(x), self.max.1.max(y));
    }
}

impl skrifa::outline::OutlinePen for BoundsPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.add(cx0, cy0);
        self.add(x, y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.add(cx0, cy0);
        self.add(cx1, cy1);
        self.add(x, y);
    }
    fn close(&mut self) {}
}

/// 字形墨迹的整数边界（px，基线为原点，y 向下）：`[left, top, right, bottom]`。
///
/// Blink `ShapeResult::ComputeInkBounds` 逐字形取 `SkFontGetBoundsForGlyph` → `SkFont::getBounds`，
/// 即 `SkGlyph` 的整数边界：Fontations 按平台 hinting 画出轮廓，路径包围盒 roundOut。
/// hinting 配置与绘制端（main.rs 的 glyph_mask.rs `FaceState::instance`）一致：Linux（FreeType 度量
/// 后端对应的参考端）fontconfig hintslight → glyf 字体强制 skrifa 自动 hinting、`SmoothMode::Light`；
/// Windows（DirectWrite）SkFont 默认 kNormal → `Engine::AutoFallback`、`SmoothMode::Normal`；
/// 依赖指令的字体用 `HintingMode::Strong`。例如 Ahem 66.25px 的「F」下沿 13.25px 经 light 自动
/// hinting 对齐到 13px，墨迹高 66（CfT 158：行高 15px、initial-letter 4 的下沉盒底边不越过
/// 下一段，后者首行不下推）。
fn hinted_glyph_bounds(
    font: &crate::fonts::LoadedFont,
    glyph_id: u16,
    size: f32,
    weight: u16,
) -> Option<[f64; 4]> {
    use crate::glyph_metrics::GlyphMetricsBackend;
    use skrifa::instance::{LocationRef, Size};
    use skrifa::outline::{
        DrawSettings, Engine, GlyphStyles, HintingInstance, HintingMode, HintingOptions,
        SmoothMode, Target,
    };
    use skrifa::{FontRef, GlyphId, MetadataProvider};

    let face = FontRef::from_index(&font.data, font.face_index).ok()?;
    let location = match &font.instance {
        Some(instance) => face.axes().location(
            instance
                .resolved_variations()
                .into_iter()
                .map(|(tag, value)| (skrifa::Tag::new(&tag), value)),
        ),
        None => face.axes().location([("wght", f32::from(weight))]),
    };
    let coords = LocationRef::new(location.coords());
    let outlines = face.outline_glyphs();
    let outline = outlines.get(GlyphId::new(u32::from(glyph_id)))?;
    let size = Size::new(size);
    let instance = match crate::glyph_metrics::backend() {
        GlyphMetricsBackend::Exact => None,
        _ if outlines.require_interpreter() => {
            HintingInstance::new(&outlines, size, coords, HintingMode::Strong).ok()
        }
        backend => {
            let (engine, mode) = match backend {
                GlyphMetricsBackend::FreeType => (
                    match outlines.format() {
                        Some(skrifa::outline::OutlineGlyphFormat::Glyf) => {
                            Engine::Auto(Some(GlyphStyles::new(&outlines)))
                        }
                        _ => Engine::AutoFallback,
                    },
                    SmoothMode::Light,
                ),
                GlyphMetricsBackend::DirectWrite | GlyphMetricsBackend::Exact => {
                    (Engine::AutoFallback, SmoothMode::Normal)
                }
            };
            let options = HintingOptions {
                engine,
                target: Target::Smooth {
                    mode,
                    symmetric_rendering: true,
                    preserve_linear_metrics: false,
                },
            };
            HintingInstance::new(&outlines, size, coords, options).ok()
        }
    };
    let settings = match &instance {
        Some(instance) => DrawSettings::hinted(instance, false),
        None => DrawSettings::unhinted(size, coords),
    };
    let mut pen = BoundsPen {
        min: (f32::INFINITY, f32::INFINITY),
        max: (f32::NEG_INFINITY, f32::NEG_INFINITY),
    };
    outline.draw(settings, &mut pen).ok()?;
    if !(pen.min.0 <= pen.max.0 && pen.min.1 <= pen.max.1) {
        return None;
    }
    Some([
        f64::from(pen.min.0.floor()),
        f64::from((-pen.max.1).floor()),
        f64::from(pen.max.0.ceil()),
        f64::from((-pen.min.1).ceil()),
    ])
}

impl LayoutContext<'_> {
    /// 主字体的大写字母高度（Blink `FontMetrics::CapHeight()` = Skia `SkFontMetrics::fCapHeight`；
    /// OS/2 sCapHeight，缺失时取 `H` 的字形上沿）。
    ///
    /// CfT 158 的 Web 字体由 Fontations 后端（skrifa `Metrics::new`）给出度量：
    /// `scale = 字号 / unitsPerEm`、`cap = sCapHeight × scale`，均为 f32。舍入顺序决定
    /// `ComputeInitialLetterFont` 的 `actual_cap_height <= desired_cap_height` 能否成立：
    /// 例如 Ahem 37.5px 的 `800 × f32(0.0375)` 略大于 30，CfT 158 实测字号减到 36.5px
    /// （行高 22px、initial-letter 2，截图墨迹高 36.5）。字号按字体缓存截断到 1/100 px。
    fn cap_height(&self, style: &ComputedStyle, size: f32) -> f32 {
        self.fonts
            .primary_font(&style.font_family)
            .and_then(|font| font.rustybuzz_face(style.font_weight))
            .and_then(|face| {
                let units = face
                    .capital_height()
                    .filter(|&h| h > 0)
                    .map(i32::from)
                    .or_else(|| {
                        face.glyph_index('H')
                            .and_then(|g| face.glyph_bounding_box(g))
                            .map(|b| i32::from(b.y_max))
                    })?;
                let scale = cached_font_size(f64::from(size)) as f32 / face.units_per_em() as f32;
                Some(units as f32 * scale)
            })
            .unwrap_or(size * 0.7)
    }

    /// 放置首字下沉盒并登记排除区；不适用时返回 false，由调用方按普通浮动处理。
    ///
    /// `content_x` / `width` 为段落内容区（绝对坐标），`top` 为首行行盒的顶边（绝对坐标）。
    /// 交给后续行内内容的首行下移量（`self.lines.initial_letter`）含越过先前首字下沉盒的距离。
    pub(super) fn place_initial_letter(
        &mut self,
        id: NodeId,
        container_id: NodeId,
        content_x: f64,
        width: f64,
        top: f64,
    ) -> bool {
        let style = self.style(id).clone();
        let Some(letter) = style.initial_letter() else {
            return false;
        };
        let text: String = self
            .dom
            .node(id)
            .children
            .iter()
            .filter_map(|&c| match &self.dom.node(c).kind {
                NodeKind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let Some(text_node) = self
            .dom
            .node(id)
            .children
            .iter()
            .copied()
            .find(|&c| matches!(self.dom.node(c).kind, NodeKind::Text(_)))
        else {
            return false;
        };
        // 段落样式取包含块的首行样式（Blink `EffectiveStyle(kFirstLine)`）。
        let para = {
            let normal = self.style(container_id).clone();
            match normal.first_line_style() {
                Some(line) => normal.with_first_line(line),
                None => normal,
            }
        };
        let line_height = self.resolve_line_height(&para);
        let lh = line_height as f32;
        let desired = lh * (letter.size - 1.) + self.cap_height(&para, para.font_size as f32);
        let cap = self.cap_height(&style, style.font_size as f32);
        // Blink `ComputeInitialLetterFont` 从按比例求得的字号起每次减 1px，直到大写高度不超过
        // 目标。字号先截到 Blink 的最大字号：`initial-letter` 取极大值（如 1e36）时比例字号
        // 溢出，或远超字体栈能处理的尺寸；截断后递减最多 `MAXIMUM_ALLOWED_FONT_SIZE` 次。
        let max_size = crate::fonts::MAXIMUM_ALLOWED_FONT_SIZE;
        let mut size = if cap > 0. {
            (desired * style.font_size as f32 / cap).min(max_size)
        } else {
            style.font_size as f32
        };
        let mut steps = max_size as u32;
        let size = loop {
            if size <= 1. || steps == 0 {
                break style.font_size as f32;
            }
            if self.cap_height(&style, size) <= desired {
                break size;
            }
            size -= 1.;
            steps -= 1;
        };
        let mut glyph_style = style.clone();
        glyph_style.font_size = f64::from(size);
        let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let Some(font) = super::pick_font_for_cluster(self.fonts, &glyph_style.font_family, text)
        else {
            return false;
        };
        let lang = self.dom.effective_lang(id);
        let run = super::shape_run(
            text,
            font,
            ShapeOptions {
                font_size: glyph_style.font_size,
                font_weight: glyph_style.font_weight,
                rtl: glyph_style.direction == Direction::Rtl,
                vertical: false,
                lang: lang.as_deref(),
                letter_spacing: glyph_style.letter_spacing,
                word_spacing: glyph_style.word_spacing,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
                font: crate::font_features::FontContext::new(&glyph_style, self.fonts),
            },
        );
        // 墨迹边界（基线为原点，y 向下为正）：逐字形取 `SkGlyph` 整数边界（`hinted_glyph_bounds`），
        // 按字形位置并起来（Blink `ShapeResult::ComputeInkBounds`）。字号取字体缓存的有效字号。
        let ink_size = cached_font_size(glyph_style.font_size) as f32;
        let face = font.rustybuzz_face(glyph_style.font_weight);
        let scale = face
            .as_ref()
            .map_or(0., |f| f64::from(ink_size) / f64::from(f.units_per_em()));
        let (mut x0, mut x1, mut y0, mut y1) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        let mut pen = 0.;
        let mut pens = Vec::with_capacity(run.glyphs.len());
        for g in &run.glyphs {
            let gx = pen + g.x_offset;
            // 没有轮廓的字形（位图 / COLR 字形图）退回设计单位包围盒按字号缩放后 roundOut。
            let bounds = hinted_glyph_bounds(font, g.glyph_id, ink_size, glyph_style.font_weight)
                .or_else(|| {
                    let b = face
                        .as_ref()?
                        .glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(g.glyph_id))?;
                    Some([
                        (f64::from(b.x_min) * scale).floor(),
                        (-f64::from(b.y_max) * scale).floor(),
                        (f64::from(b.x_max) * scale).ceil(),
                        (-f64::from(b.y_min) * scale).ceil(),
                    ])
                });
            if let Some([l, t, r, b]) = bounds {
                x0 = x0.min(gx + l);
                x1 = x1.max(gx + r);
                y0 = y0.min(-g.y_offset + t);
                y1 = y1.max(-g.y_offset + b);
            }
            pens.push(gx);
            pen += g.x_advance;
        }
        let metrics = self.resolve_font_metrics(&glyph_style);
        if !x0.is_finite() {
            // 没有墨迹（空白字形）：退回字体的前进宽度与 ascent / descent。
            (x0, x1, y0, y1) = (0., pen, -metrics.ascent, metrics.descent);
        }
        // Blink `ComputeTextInkBounds`：`LogicalRect::EnclosingRect`（左上向下、右下向上取到
        // LayoutUnit）。逐字形边界已是整数：CfT 158 实测 Ahem 47.5px 的「T」盒宽 48、28.75px 的
        // 「S」盒宽 29；只有多字形且笔位带小数时才出现 1/64 的边。
        let enclose = |lo: f64, hi: f64| ((lo * 64.).floor() / 64., (hi * 64.).ceil() / 64.);
        let ((x0, x1), (y0, y1)) = (enclose(x0, x1), enclose(y0, y1));
        let ink_width = x1 - x0;
        let ascent = -y0;
        let indent = line_indent(&style, width, true);
        let content_width = indent + ink_width;
        let content_height = y1 - y0;
        let [mt, mr, mb, ml] = style.margin;
        let pad = style.padding;
        let border = style.border_width;
        let border_width = content_width + pad[1] + pad[3] + border[1] + border[3];
        let border_height = content_height + pad[0] + pad[2] + border[0] + border[2];
        let baseline_in_box = border[0] + pad[0] + ascent;

        // 块方向：size ≥ sink 时周围文字下移；size < sink 时盒占满 sink 行。
        let sink = letter.sink as f32;
        let (adjust, sink_end) = if letter.size < sink {
            (0., Some(line_height * f64::from(sink)))
        } else {
            (
                layout_unit(line_height * f64::from(letter.size - sink)),
                None,
            )
        };
        // 段落字体高度加半行距后的 descent（Blink `CalculateLeadingSpace`：上半行距
        // `((line_height − 字体高度) / 2).Floor()`，其余归下半行距）。
        let pm = self.resolve_font_metrics(&para);
        let leading = line_height - (pm.ascent + pm.descent);
        let ascent_leading = layout_unit(leading / 2.).floor();
        let descent = pm.descent + (leading - ascent_leading);
        let offset =
            layout_unit(line_height * f64::from(letter.size)) - baseline_in_box - descent + mt;
        let block_size = match sink_end {
            Some(end) => border_height.max(end - offset),
            None => border_height,
        };
        let margin_box_width = (border_width + ml + mr).max(0.);
        let margin_box_height = (block_size + mt + mb).max(0.);
        // 以首字下沉开头的行内格式化上下文先越过本 BFC 里已有的首字下沉盒（Blink
        // `InlineLayoutAlgorithm::Layout`：`HasInitialLetterBox()` 时按 `EClear::kBoth` 取
        // `InitialLetterClearanceOffset`，大于首行 BFC 块向偏移就把它推下去）。首行行盒与
        // 下沉盒都相对推下后的首行顶边定位。
        let clearance = self
            .exclusions
            .initial_letter_clearance_offset()
            .map_or(0., |clear| (clear - top).max(0.));
        let top = top + clearance;
        let para_indent = line_indent(&para, width, true);
        let rtl = para.direction == Direction::Rtl;
        let local_top = offset - mt;
        let exclusion_top = top + local_top.min(0.);
        let exclusion_bottom = top + local_top + margin_box_height;
        let (side, inline, border_left) = if rtl {
            let end = width - para_indent;
            (
                FloatSide::Right,
                (end - margin_box_width, end),
                end - mr - border_width,
            )
        } else {
            (
                FloatSide::Left,
                (para_indent, para_indent + margin_box_width),
                para_indent + ml,
            )
        };
        self.exclusions.push_initial_letter(
            id,
            side,
            (content_x + inline.0, content_x + inline.1),
            (exclusion_top, exclusion_bottom),
        );
        // 首行起始处已由下沉盒占据（含段落 text-indent），首行不再另加缩进。
        self.lines.initial_letter = Some(clearance + adjust);

        // 盒与字形。字形墨迹左上角对齐内容区（加上首字母自身的 text-indent）。
        let box_x = content_x + border_left;
        let box_y = top + offset;
        self.box_rects.insert(
            id,
            Rect {
                x: box_x,
                y: box_y,
                width: border_width,
                height: border_height,
            },
        );
        let content_x = box_x + border[3] + pad[3] + indent;
        let content_y = box_y + border[0] + pad[0];
        let baseline = content_y + ascent;
        let pen_x = content_x - x0;
        let glyphs: Vec<PositionedGlyph> = run
            .glyphs
            .iter()
            .zip(&pens)
            .map(|(g, &gx)| PositionedGlyph {
                glyph_id: g.glyph_id,
                x: pen_x + gx,
                y: baseline - g.y_offset,
                x_advance: g.x_advance,
                y_advance: g.y_advance,
            })
            .collect();
        // 字素簇矩形（Range.getClientRects → `LayoutText::AbsoluteQuadsForRange` 取首字盒内的
        // 文字片段）：横向取各簇前进范围（末簇到墨迹外接矩形的右缘）。纵向按 Blink
        // `AdjustInitialLetterInTextPosition`：首字盒的行盒基线在墨迹上沿之下 `ascent`
        // （`MoveInBlockDirection(adjusted_metrics.ascent)`），文字片段的块向偏移是
        // `−首字字体 ascent`（`style.GetFontHeight().ascent`，放大后的字号）；片段高度是首字盒
        // 根行盒的 `text_height`——首字盒自身样式（::first-letter 计算字号，getComputedStyle 仍是
        // 段落字号）的 ascent + descent，不随放大。
        let fm = self.resolve_font_metrics(&style);
        let text_height = fm.ascent + fm.descent;
        let text_top = box_y + border[0] + pad[0] + ascent - metrics.ascent;
        let box_end = content_x + ink_width;
        let dom = self.dom;
        let skipped = match &dom.node(text_node).kind {
            // 拆分出的首字母只有一个文本子节点；开头被跳过的空白不占位置。
            NodeKind::Text(full) => full.len().saturating_sub(text.len()),
            _ => 0,
        };
        if let Some(clusters) = self.text_clusters.get_mut(&text_node) {
            let mut starts: Vec<(usize, f64)> = run
                .glyphs
                .iter()
                .zip(&pens)
                .map(|(g, &gx)| (g.cluster_byte + skipped, pen_x + gx))
                .collect();
            starts.sort_by_key(|a| a.0);
            let edge = |byte: usize| {
                starts
                    .iter()
                    .find(|(b, _)| *b >= byte)
                    .map_or(box_end, |s| s.1)
            };
            for (i, slice) in clusters.slices.iter().enumerate() {
                let start = edge(slice.byte_start);
                let end = edge(slice.byte_start + slice.text.len());
                clusters.rects[i] = vec![Rect {
                    x: start.min(end),
                    y: text_top,
                    width: (end - start).abs(),
                    height: text_height,
                }];
            }
        }
        let color = style.color;
        let linear = self.glyph_transform(&glyph_style, &run.font_family, crate::frame::IDENTITY);
        self.display_items.push_linear(
            text_node,
            linear,
            DisplayItem::GlyphRun {
                font_family: run.font_family.clone(),
                font_size: glyph_style.font_size,
                font_weight: glyph_style.font_weight,
                color,
                baseline_y: baseline,
                glyphs,
                source: crate::style::paint_color::PaintColor::from_color(style.current_color())
                    .source,
            },
        );
        true
    }
}
