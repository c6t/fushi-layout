//! CSS Multi-column Layout 1 §4。分栏线位于相邻实际栏盒的间隙中点，
//! 相对当前栏行的页片段定位，不写入布局矩形、滚动范围、命中或 DOM。
use super::{
    column_layout::Flow, stacking, BoxScale, Direction, LayoutContext, NodeId, Rect, Scene,
};
use crate::frame::Command;

#[derive(Clone)]
pub(super) struct Mark {
    piece: usize,
    local: Rect,
}

impl Mark {
    pub(super) fn scroll(&mut self, [x, y]: [f64; 2]) {
        self.local.x -= x;
        self.local.y -= y;
    }

    fn physical(&self, part: Rect, scale: BoxScale) -> Rect {
        let [sx, sy] = scale.factors();
        let source = self.local;
        let position = |base: f64, size: f64, p: f64, len: f64, factor: f64| {
            if factor < 0. {
                base + size + (p + len) * factor
            } else {
                base + p * factor
            }
        };
        Rect {
            x: position(part.x, part.width, source.x, source.width, sx),
            y: position(part.y, part.height, source.y, source.height, sy),
            width: source.width * sx.abs(),
            height: source.height * sy.abs(),
        }
    }
}

impl LayoutContext<'_> {
    /// 逻辑首尾边只在当前片段确实带有装饰时扣除，无论是否跨页，都延伸至内容区两端。
    pub(super) fn record_rules(
        &mut self,
        id: NodeId,
        (piece, r): (usize, Rect),
        [before, after]: [f64; 2],
        gaps: impl Iterator<Item = usize>,
    ) {
        let style = self.style(id);
        let (width, _, _) = style.column_rule();
        let flow = Flow::of(style.writing_mode);
        let block = flow.size(r) - before - after;
        if block <= 0. || width <= 0. {
            return;
        }
        let down = flow == Flow::Down;
        let insets = self.column_insets(id);
        let edge = |side: usize| insets[side];
        let (start, available) = if down {
            (edge(3), r.width - edge(3) - edge(1))
        } else {
            (edge(0), r.height - edge(0) - edge(2))
        };
        let stride = style.columns.stride(available, style.font_size);
        let col = style.columns.inline_size(available, style.font_size);
        let reverse = crate::writing_modes::inline_axis_direction(style) == Direction::Rtl;
        let block_start = if flow == Flow::Left { after } else { before };
        for rank in gaps {
            let mid = (stride.offset(rank - 1) + col + stride.offset(rank)) * 0.5;
            let inline = start + if reverse { available - mid } else { mid } - width * 0.5;
            let local = if down {
                Rect {
                    x: inline,
                    y: block_start,
                    width,
                    height: block,
                }
            } else {
                Rect {
                    x: block_start,
                    y: inline,
                    width: block,
                    height: width,
                }
            };
            self.tracks
                .rules
                .entry(id)
                .or_default()
                .push(Mark { piece, local });
        }
    }

    /// 在背景和边框之后、子盒之前绘制。独立套用本盒的内容裁剪，让越过栏隙的
    /// 粗线与多出的溢出栏服从相同的滚动和裁剪规则。
    pub(super) fn paint_column_rules(
        &self,
        id: NodeId,
        scene: &mut Scene,
        scale: BoxScale,
        rect: Rect,
    ) {
        let Some(marks) = self.tracks.rules.get(&id) else {
            return;
        };
        let style = self.style(id);
        let Some((edge, source)) = style.painted_column_rule() else {
            return;
        };
        let clip = self.overflow_clip(id, scale);
        let clipped = clip.is_some();
        if let Some(clip) = clip {
            scene.commands.push(Command::Push {
                opacity: 1.,
                clip: Some(clip),
                fold: false,
                transformed: false,
            });
        }
        let start = scene.commands.len();
        let parts = self.tracks.fragments.get(&id);
        let edges = [edge; 4];
        let vertical = style.writing_mode.is_vertical();
        for mark in marks {
            let piece = parts
                .and_then(|v| v.get(mark.piece))
                .copied()
                .unwrap_or(rect);
            let band = mark.physical(piece, scale);
            // border_item 默认按 CSS 像素对齐。此处已在设备网格上对齐，不能二次取整。
            let band = if scale.active {
                band
            } else {
                crate::frame::snapped(band, scene.dpr())
            };
            let widths = if vertical {
                [band.height, 0., 0., 0.]
            } else {
                [0., 0., 0., band.width]
            };
            scene.border_item(band, [[0.; 2]; 4], scale.edges(widths), edges, true);
        }
        if let Some(source) = source {
            scene.fill_paint_sources(start, &[(edge.color, source)]);
        }
        if clipped {
            stacking::pop_clip(scene);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Mark, Rect};
    use crate::layout::column_layout::Tracks;

    #[test]
    fn scrolling_a_resumed_fragment_leaves_the_source_rule_in_place() {
        let mut tracks = Tracks::default();
        let original = Rect {
            x: 10.,
            y: 15.,
            width: 2.,
            height: 120.,
        };
        tracks.rules.insert(
            3,
            vec![Mark {
                piece: 4,
                local: original,
            }],
        );
        let mut pages = tracks.clone();
        let mark = &mut pages.rules.get_mut(&3).unwrap()[0];
        mark.scroll([2., 3.]);
        assert_eq!(mark.piece, 4);
        assert_eq!(
            mark.local,
            Rect {
                x: 8.,
                y: 12.,
                ..original
            }
        );
        assert_eq!(tracks.rules[&3][0].local, original);
    }
}
