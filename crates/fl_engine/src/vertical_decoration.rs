//! 竖排（vertical-rl / vertical-lr）文字的装饰线。
//!
//! Blink 把竖排文字片段顺时针旋转到横排坐标中，再用与横排相同的
//! `TextDecorationInfo` 求线；竖排不使用装饰盒，位置、字体都取目标文字
//! （`ResolveDecorationAt` 的 `disable_decorating_box`）。中央基线下只有
//! over / under 两种下划线位置，日文假名与韩文默认在 over 侧（右），
//! 此时下划线与上划线互换。
//!
//! 行相对坐标 `u` 以 line-over（物理右缘）为原点、朝 line-under 增大，
//! 物理 `x = line_over - u`。实线吸附与粗细取整与横排一致，只是吸附的是物理 x；
//! 线沿物理 y 延伸。兼容显示列表输出物理矩形，帧中实线为矩形，
//! 虚线、圆点和波浪线为内嵌 SVG 图样。
use super::decoration_geometry::{self as geometry, Dash, LineGeometry, LineKind};
use super::decoration_paint::{ink_interval, upright_ink_interval};
use super::decoration_scope;
use super::{DisplayItem, LayoutContext, PositionedGlyph};
use crate::dom::NodeId;
use crate::fragments::Rect;
use crate::frame::{Linear, VerticalPath};
use crate::style::decoration::{Pattern, SkipInk};

/// 一段竖排文字。
pub(super) struct VerticalSpan<'a> {
    /// 样式所属元素。
    pub owner: NodeId,
    /// 字形中心线的物理 x。
    pub center_x: f64,
    /// 行内方向的物理起止 y。
    pub top: f64,
    pub bottom: f64,
    /// 绝对坐标的字形及其所在字素簇的首字符；为空时不避让墨迹（例如纵中横）。
    pub glyphs: &'a [(PositionedGlyph, char)],
    /// 字形是否侧转（拉丁文字等以 `SIDEWAYS` 绘制）。
    pub sideways: bool,
    /// 绘制字形所用字体与字号、字重。
    pub font_family: &'a str,
    pub size: f64,
    pub weight: u16,
}

/// 一组兼容矩形；`path` 为覆盖它们的矢量图样（绝对坐标）。
#[derive(Default)]
pub(super) struct Piece {
    rects: Vec<DisplayItem>,
    path: Option<(String, Rect)>,
}

/// 在文字之前（下划线、上划线）和之后（删除线）绘制的线。
#[derive(Default)]
pub(super) struct VerticalLines {
    pub below: Vec<Piece>,
    pub above: Vec<Piece>,
}

/// 从 `[a, b]` 中扣除已排序的缺口。
fn visible(a: f64, b: f64, gaps: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut start = a;
    for &(g0, g1) in gaps {
        if g1 <= start {
            continue;
        }
        if g0 >= b {
            break;
        }
        if g0 > start {
            out.push((start, g0.min(b)));
        }
        start = start.max(g1);
        if start >= b {
            return out;
        }
    }
    if b > start {
        out.push((start, b));
    }
    out
}

fn svg_uri(width: f64, height: f64, body: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{body}</svg>"##
    );
    let mut uri = String::from("data:image/svg+xml;base64,");
    STANDARD.encode_string(svg.as_bytes(), &mut uri);
    uri
}

fn hex([r, g, b, _]: [u8; 4]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn opacity(color: [u8; 4]) -> f64 {
    f64::from(color[3]) / 255.
}

/// 把一条行相对的线落到物理坐标。`line_over` 为物理右缘。
fn rule(
    line: &LineGeometry,
    line_over: f64,
    top: f64,
    bottom: f64,
    (color, source): ([u8; 4], Option<[f32; 4]>),
    gaps: &[(f64, f64)],
) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let t = line.thickness;
    let segments = visible(top, bottom, gaps);
    match line.pattern {
        Pattern::Solid | Pattern::Double => {
            let h = geometry::round_down_thickness(t);
            let mut offsets = vec![line.offset];
            if line.pattern == Pattern::Double {
                offsets.push(line.offset + line.double_offset);
            }
            for offset in offsets {
                // 行相对上沿 u 对应物理右缘；四舍五入到整数 CSS 像素（Blink `SnapYAxis`）。
                let right = geometry::snap_line_top(line_over - offset);
                for &(a, b) in &segments {
                    pieces.push(Piece {
                        rects: vec![DisplayItem::TextDecoration {
                            x: right - h,
                            y: a,
                            width: h,
                            thickness: b - a,
                            color,
                            source,
                        }],
                        path: None,
                    });
                }
            }
        }
        Pattern::Dashed | Pattern::Dotted => {
            // 在行相对坐标中求中线（u 向下取整），再映射回物理 x。
            let points = geometry::stroke_points(top, bottom, line.offset - line_over, t);
            let center = -points.mid;
            let pen = points.pen.max(1.);
            let mut marks = Vec::new();
            let mut capsule = None;
            match geometry::dash(line.pattern, points.pen, points.length) {
                Dash::Solid => marks.push((points.start, points.end, false)),
                Dash::RoundSolid => capsule = Some((points.start, points.end)),
                Dash::Intervals { dash, gap } => {
                    for (a, b) in geometry::dash_segments(points.start, points.end, dash, gap) {
                        marks.push((a, b, false));
                    }
                }
                Dash::Dots { period } => {
                    let r = t / 2.;
                    let mut c = points.start + pen / 2.;
                    for _ in 0..8192 {
                        if c > points.end - pen / 2. {
                            break;
                        }
                        marks.push((c - r, c + r, true));
                        c += period;
                    }
                }
            }
            // 缺口硬裁剪每段笔画；圆点被缺口触及时整个略去。
            let mut rects = Vec::new();
            let mut strokes = String::new();
            let mut dots = String::new();
            let half = (t / 2. + 1.).ceil();
            let (x0, y0) = (center - half, points.start);
            // 圆头实线：与圆点一样被缺口触及时整段略去；端点内收半个笔宽，两端半圆补满。
            if let Some((a, b)) = capsule.filter(|&(a, b)| visible(a, b, gaps) == [(a, b)]) {
                let r = t / 2.;
                rects.push(DisplayItem::TextDecoration {
                    x: center - r,
                    y: a,
                    width: 2. * r,
                    thickness: b - a,
                    color,
                    source,
                });
                let (from, to) = (a + pen / 2. - y0, b - pen / 2. - y0);
                let (l, rr) = (half - r, half + r);
                dots.push_str(&format!(
                    "M{l} {to}V{from}A{r} {r} 0 0 1 {rr} {from}V{to}A{r} {r} 0 0 1 {l} {to}Z"
                ));
            }
            for (a, b, dot) in marks {
                if dot {
                    if visible(a, b, gaps) != [(a, b)] {
                        continue;
                    }
                    let r = (b - a) / 2.;
                    rects.push(DisplayItem::TextDecoration {
                        x: center - r,
                        y: a,
                        width: 2. * r,
                        thickness: 2. * r,
                        color,
                        source,
                    });
                    dots.push_str(&format!(
                        "M{} {}a{r} {r} 0 1 0 0 {}a{r} {r} 0 1 0 0 {}Z",
                        half,
                        a - y0,
                        2. * r,
                        -2. * r
                    ));
                    continue;
                }
                for (s, e) in visible(a, b, gaps) {
                    rects.push(DisplayItem::TextDecoration {
                        x: center - pen / 2.,
                        y: s,
                        width: pen,
                        thickness: e - s,
                        color,
                        source,
                    });
                    strokes.push_str(&format!("M{half} {}V{}", s - y0, e - y0));
                }
            }
            if rects.is_empty() {
                return pieces;
            }
            let height = points.end - points.start;
            let mut body = String::new();
            if !strokes.is_empty() {
                body.push_str(&format!(
                    r#"<path d="{strokes}" fill="none" stroke="{}" stroke-width="{t}" stroke-opacity="{}"/>"#,
                    hex(color),
                    opacity(color)
                ));
            }
            if !dots.is_empty() {
                body.push_str(&format!(
                    r#"<path d="{dots}" fill="{}" fill-opacity="{}"/>"#,
                    hex(color),
                    opacity(color)
                ));
            }
            let path = (height > 0. && height <= 16384. && half <= 128.).then(|| {
                (
                    svg_uri(2. * half, height, &body),
                    Rect {
                        x: x0,
                        y: y0,
                        width: 2. * half,
                        height,
                    },
                )
            });
            pieces.push(Piece { rects, path });
        }
        Pattern::Wavy => {
            // Blink `WavyCenterlinePath`：中线在路径原点之后半像素，首个控制点朝 line-under。
            let (period, control) = geometry::wave(t);
            let center = line_over - (line.offset + line.wavy_offset + 0.5);
            let (band_top, band_bottom) = geometry::wavy_band(t);
            let half = (-band_top).max(band_bottom).ceil() + 1.;
            for (a, b) in segments {
                let height = b - a;
                if !(height > 0. && height <= 16384.) || half > 128. {
                    continue;
                }
                // 相位以整段起点为原点，缺口不重置相位。
                let mut d = String::new();
                geometry::write_wave_path(
                    &mut d,
                    -((a - top).rem_euclid(period)) - period,
                    height + period,
                    period,
                    half,
                    -control,
                    true,
                );
                let body = format!(
                    r#"<path d="{d}" fill="none" stroke="{}" stroke-width="{t}" stroke-opacity="{}"/>"#,
                    hex(color),
                    opacity(color)
                );
                // 兼容列表以法向笔宽的横向切片近似曲线。
                let mut rects = Vec::new();
                let step = geometry::wave_slice_step(period, height);
                let mut s = a;
                for _ in 0..8192 {
                    if s >= b {
                        break;
                    }
                    let (offset, span) = geometry::wave_slice(s, step, top, t);
                    let x = center - offset;
                    rects.push(DisplayItem::TextDecoration {
                        x: x - span / 2.,
                        y: s,
                        width: span,
                        thickness: step.min(b - s),
                        color,
                        source,
                    });
                    s += step;
                }
                if rects.is_empty() {
                    continue;
                }
                pieces.push(Piece {
                    rects,
                    path: Some((
                        svg_uri(2. * half, height, &body),
                        Rect {
                            x: center - half,
                            y: a,
                            width: 2. * half,
                            height,
                        },
                    )),
                });
            }
        }
    }
    pieces
}

impl LayoutContext<'_> {
    /// 求一段竖排文字上的全部装饰线。
    pub(super) fn vertical_decorations(&self, span: &VerticalSpan<'_>) -> VerticalLines {
        let mut out = VerticalLines::default();
        if span.bottom <= span.top || !span.top.is_finite() || !span.bottom.is_finite() {
            return out;
        }
        // 竖排不使用装饰盒，容器参数只影响装饰盒的归属，这里传入目标本身。
        let boxes =
            decoration_scope::decorating_boxes(self.dom, self.styles, span.owner, span.owner);
        if boxes.is_empty() {
            return out;
        }
        let target = self.style(span.owner);
        let metrics = self.resolve_font_metrics(target);
        let font = geometry::FontFrame::new(
            self.fonts.primary_font(&target.font_family),
            target.font_size,
            target.font_weight,
            metrics,
        );
        let prefers_over =
            geometry::lang_prefers_over(self.dom.effective_lang(span.owner).as_deref());
        // 竖排文字片段以中央基线居中，line-over 为字体总高一半处的物理右缘。
        let line_over = span.center_x + (metrics.ascent + metrics.descent) / 2.;
        let skip = target.decoration.skip;
        for decorating in boxes {
            let source = self.style(decorating.source);
            let lines = geometry::compute_lines(
                &geometry::LineInput {
                    decoration: source.decoration,
                    placement_style: target.decoration,
                    font: &font,
                    vertical: true,
                    prefers_over,
                    underline_shift: 0.,
                },
                source.text_underline,
                source.text_overline,
                source.text_line_through,
            );
            let paint = source.decoration_paint();
            for line in &lines {
                let gaps = if line.kind != LineKind::LineThrough && skip != SkipInk::None {
                    self.vertical_ink_gaps(span, line, line_over, skip)
                } else {
                    Vec::new()
                };
                let pieces = rule(line, line_over, span.top, span.bottom, paint, &gaps);
                if line.kind == LineKind::LineThrough {
                    out.above.extend(pieces);
                } else {
                    out.below.extend(pieces);
                }
            }
        }
        out
    }

    /// Blink `ClipDecorationLine` 的竖排版本：在行相对的装饰带（内缩半像素）里
    /// 求字形轮廓沿行内方向的范围，再按粗细外扩（至多 13px）。
    fn vertical_ink_gaps(
        &self,
        span: &VerticalSpan<'_>,
        line: &LineGeometry,
        line_over: f64,
        skip: SkipInk,
    ) -> Vec<(f64, f64)> {
        let Some(font) = self.fonts.get(span.font_family) else {
            return Vec::new();
        };
        let Some(face) = font.rustybuzz_face(span.weight) else {
            return Vec::new();
        };
        if span.size <= 0. {
            return Vec::new();
        }
        let scale = span.size / f64::from(face.units_per_em());
        let (b0, b1) = geometry::bounds(line, line.offset);
        let (b0, b1) = (b0 + 0.5, b1 - 0.5);
        if b1 <= b0 {
            return Vec::new();
        }
        let dilation = line.thickness.min(geometry::CLIP_MAX_DILATION);
        let mut gaps: Vec<(f64, f64)> = span
            .glyphs
            .iter()
            .filter(|(_, ch)| !skip.excludes(*ch))
            .flat_map(|(glyph, _)| {
                if span.sideways {
                    // 侧转字形：局部 x 为物理 y，局部向下为物理 -x。
                    let local = PositionedGlyph {
                        glyph_id: glyph.glyph_id,
                        x: glyph.y,
                        y: 0.,
                        x_advance: 0.,
                        y_advance: 0.,
                    };
                    let base = glyph.x - line_over;
                    ink_interval(&face, &local, scale, base + b0, base + b1)
                } else {
                    upright_ink_interval(&face, glyph, scale, line_over - b1, line_over - b0)
                }
            })
            .map(|(a, b)| (a - dilation, b + dilation))
            .collect();
        gaps.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        gaps
    }

    /// 依次输出文字之前的线、字形 run（可为零个或多个，合成小型大写按字号拆分）和文字之后的线。
    /// 装饰线跟随第一个字形 run 的列原点吸附（同一片段的 run 共用基线）。
    pub(super) fn push_vertical_decorated(
        &mut self,
        owner: NodeId,
        lines: VerticalLines,
        runs: Vec<(Linear, DisplayItem)>,
    ) -> Option<usize> {
        let below: usize = lines.below.iter().map(|p| p.rects.len()).sum();
        let glyph = (!runs.is_empty()).then(|| self.display_items.len() + below);
        self.push_vertical_pieces(owner, lines.below, glyph);
        // 返回首个字形 run 的显示项下标（没有 run 时为 `None`）。
        let first = (!runs.is_empty()).then(|| self.display_items.len());
        for (linear, item) in runs {
            self.display_items.push_linear(owner, linear, item);
        }
        self.push_vertical_pieces(owner, lines.above, glyph);
        first
    }

    /// 输出竖排装饰线。`follows` 为所属字形 run 的槽位，列原点吸附时同步平移。
    fn push_vertical_pieces(&mut self, owner: NodeId, pieces: Vec<Piece>, follows: Option<usize>) {
        for piece in pieces {
            let first = self.display_items.len();
            let count = piece.rects.len();
            let anchor = match piece.rects.first() {
                Some(DisplayItem::TextDecoration { x, y, .. }) => [*x, *y],
                _ => continue,
            };
            for rect in piece.rects {
                let index = self.display_items.len();
                self.display_items.push((owner, rect));
                self.display_items.register_vertical_rule(index, follows);
            }
            if let Some((uri, rect)) = piece.path {
                self.display_items.register_vertical_path(
                    first,
                    VerticalPath {
                        uri,
                        rect,
                        anchor,
                        count,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_split_the_visible_range() {
        assert_eq!(visible(0., 10., &[]), vec![(0., 10.)]);
        assert_eq!(
            visible(0., 10., &[(2., 3.), (5., 12.)]),
            vec![(0., 2.), (3., 5.)]
        );
        assert_eq!(visible(0., 10., &[(-4., 1.)]), vec![(1., 10.)]);
    }
}
