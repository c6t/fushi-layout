//! 宿主高亮使用和命中测试相同的视口 CSS 坐标，不进入样式级联和正文布局。
use crate::{text::Text, Error, Session, Version};
use fl_engine::fragments::Rect;
use fl_engine::frame::{Clip, Command, Frame};
use fl_engine::transform3d::HitMap;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Body,
    Ruby,
}

/// 同类范围共享一次透明度合成。列表顺序从底到顶，支持搜索、朗读、制卡和选区同时显示。
#[derive(Clone, Debug)]
pub struct Highlight {
    pub track: Track,
    pub ranges: Vec<Range<usize>>,
    /// 直通 RGBA8。所有范围的起止偏移都必须在字素边界。
    pub color: [u8; 4],
}

fn group(b: fl_tree::Rect, opacity: f64) -> Command {
    Command::Push {
        opacity,
        clip: Some(Clip {
            rect: Rect {
                x: 0.,
                y: 0.,
                width: b.width,
                height: b.height,
            },
            radii: [[0.; 2]; 4],
            transform: None,
        }),
        fold: false,
        transformed: false,
    }
}

struct Layer<'a> {
    map: &'a HitMap,
    node: Option<fl_engine::dom::NodeId>,
    depth: usize,
    transformed: bool,
    output: Vec<Command>,
}

impl Layer<'_> {
    fn finish_node(&mut self) {
        self.output.extend((0..self.depth).map(|_| Command::Pop));
        self.depth = 0;
        self.node = None;
    }

    fn begin(&mut self, node: fl_engine::dom::NodeId) -> bool {
        if self
            .node
            .is_some_and(|id| id == node || self.map.same_text_group(id, node))
        {
            return true;
        }
        self.finish_node();
        let Some(groups) = self.map.text_groups(node) else {
            return false;
        };
        self.node = Some(node);
        self.transformed = groups
            .iter()
            .any(|c| matches!(c, Command::PushTransform { .. }));
        self.depth = groups.len();
        self.output.extend(groups);
        true
    }
}

pub(crate) enum Scope {
    Document,
    Window,
    Page,
}

impl Scope {
    fn visible(&self, view: &fl_tree::Rect, b: fl_tree::Rect) -> bool {
        if view.width <= 0. || view.height <= 0. {
            return false;
        }
        match self {
            Self::Document => true,
            Self::Window => {
                view.x < b.x + b.width
                    && view.y < b.y + b.height
                    && view.x + view.width > b.x
                    && view.y + view.height > b.y
            }
            Self::Page => crate::text::page_owns(b, view),
        }
    }
}

/// 与命中共用字素的局部平面。相邻片段共享整条裁剪链，整层只合成一次透明度。
pub(crate) fn layer_commands(
    map: &HitMap,
    text: &Text,
    ranges: &[Range<usize>],
    b: fl_tree::Rect,
    scope: Scope,
    [r, g, blue, a]: [u8; 4],
) -> Result<Vec<Command>, Error> {
    let mut layer = Layer {
        map,
        node: None,
        depth: 0,
        transformed: false,
        output: Vec::new(),
    };
    for range in ranges {
        let spans = text.spans_in(range.clone()).ok_or(Error::InvalidRange)?;
        for span in spans {
            for (i, view) in span.rects.iter().enumerate() {
                if a == 0 || !scope.visible(view, b) {
                    continue;
                }
                let piece = span.fragment(i);
                let Some(rect) = map.text_rect(piece) else {
                    continue;
                };
                if layer.output.is_empty() {
                    layer.output.push(group(b, f64::from(a) / 255.));
                    if b.x != 0. || b.y != 0. {
                        layer.output.push(Command::PushTransform {
                            matrix: [1., 0., -b.x, 0., 1., -b.y, 0., 0., 1.],
                            layer: false,
                        });
                    }
                }
                if layer.begin(piece.node) {
                    layer.output.push(Command::Box {
                        rect,
                        radii: [[0.; 2]; 4],
                        widths: None,
                        color: [r, g, blue, 255],
                        bleed: None,
                        transformed: layer.transformed,
                        source: None,
                    });
                }
            }
        }
    }
    layer.finish_node();
    if !layer.output.is_empty() {
        if b.x != 0. || b.y != 0. {
            layer.output.push(Command::Pop);
        }
        layer.output.push(Command::Pop);
    }
    Ok(layer.output)
}

impl Session {
    /// 只生成覆盖层，供保留正文帧的绘制端单独刷新。
    pub fn overlay_commands(
        &self,
        version: Version,
        layers: &[Highlight],
    ) -> Result<Vec<Command>, Error> {
        let snapshot = self.snapshot(version)?;
        let mut commands = Vec::new();
        for layer in layers {
            let text = match layer.track {
                Track::Body => &snapshot.text.body,
                Track::Ruby => &snapshot.text.ruby,
            };
            let viewport = fl_tree::Rect {
                x: 0.,
                y: 0.,
                width: snapshot.view.width,
                height: snapshot.view.height,
            };
            commands.extend(layer_commands(
                &snapshot.layout.hit_map,
                text,
                &layer.ranges,
                viewport,
                Scope::Document,
                layer.color,
            )?);
        }
        Ok(commands)
    }

    /// 仅给已整形的墨迹着色。保留字体、字形和变换，按视口中的选区路径裁剪；
    /// 同一层重叠的范围只合成一次。正文帧及其背景、图像、阴影均不重排。
    pub fn ink_highlighted_frame(
        &self,
        version: Version,
        layers: &[Highlight],
    ) -> Result<Frame, Error> {
        let snapshot = self.snapshot(version)?;
        let mut frame = snapshot.frame.clone();
        for layer in layers {
            let groups = self.overlay_commands(version, std::slice::from_ref(layer))?;
            let [r, g, b, _] = layer.color;
            ink_layer(
                groups,
                &snapshot.frame.commands,
                &mut frame.commands,
                [r, g, b],
            );
        }
        Ok(frame)
    }

    /// 对仅支持整帧的宿主，在副本上追加高亮。移除所有高亮即可还原原始帧。
    pub fn highlighted_frame(
        &self,
        version: Version,
        layers: &[Highlight],
    ) -> Result<Frame, Error> {
        let extra = self.overlay_commands(version, layers)?;
        let mut frame = self.snapshot(version)?.frame.clone();
        frame.commands.extend(extra);
        Ok(frame)
    }
}

// 覆盖层的方框在各自的局部平面内。原帧已经包含其完整变换，必须先在
// 该平面上建立裁剪，再用逆矩阵回到视口重放，避免旋转两次或误染包围盒空角。
fn ink_layer(groups: Vec<Command>, original: &[Command], out: &mut Vec<Command>, color: [u8; 3]) {
    use fl_engine::transform3d::{projective_mul, PROJECTIVE_IDENTITY};
    let mut current = PROJECTIVE_IDENTITY;
    let mut stack = Vec::new();
    let mut path = Vec::new();
    for group in groups {
        if let Command::Box { rect, .. } = group {
            append_rect(&mut path, rect);
            continue;
        }
        if !path.is_empty() {
            ink_slice(std::mem::take(&mut path), current, original, out, color);
        }
        if matches!(group, Command::Pop) {
            current = stack.pop().expect("覆盖层的分组总是配对");
        } else {
            stack.push(current);
            if let Command::PushTransform { matrix, .. } = &group {
                current = projective_mul(&current, matrix);
            }
        }
        out.push(group);
    }
    debug_assert!(stack.is_empty() && path.is_empty());
}

fn append_rect(path: &mut Vec<fl_engine::frame::PathVerb>, r: Rect) {
    use fl_engine::frame::PathVerb;
    if r.width > 0. && r.height > 0. {
        let (right, bottom) = (r.x + r.width, r.y + r.height);
        path.extend([
            PathVerb::Move { to: [r.x, r.y] },
            PathVerb::Line { to: [right, r.y] },
            PathVerb::Line {
                to: [right, bottom],
            },
            PathVerb::Line { to: [r.x, bottom] },
            PathVerb::Close,
        ]);
    }
}

fn ink_slice(
    path: Vec<fl_engine::frame::PathVerb>,
    matrix: fl_engine::transform3d::Projective,
    original: &[Command],
    out: &mut Vec<Command>,
    color: [u8; 3],
) {
    use fl_engine::transform3d::{projective_inverse, projective_is_identity};
    let Some(inverse) = projective_inverse(&matrix) else {
        return;
    };
    let transformed = !projective_is_identity(&inverse);
    out.push(Command::PushPath {
        fill_rule: fl_engine::frame::FillRule::Nonzero,
        path,
        antialias: true,
    });
    if transformed {
        out.push(Command::PushTransform {
            matrix: inverse,
            layer: false,
        });
    }
    replay_ink(original, out, color);
    if transformed {
        out.push(Command::Pop);
    }
    out.push(Command::Pop);
}

fn replay_ink(commands: &[Command], out: &mut Vec<Command>, [r, g, b]: [u8; 3]) {
    // 空分组直接剔除，不能重播背景滤镜或投影。
    let mut stack = Vec::new();
    for command in commands {
        match command {
            Command::Push { .. }
            | Command::PushPath { .. }
            | Command::PushOutside { .. }
            | Command::PushTransform { .. }
            | Command::PushShadow { .. }
            | Command::PushEffect { .. } => {
                stack.push(out.len());
                let push = match command {
                    Command::PushShadow { .. } => Command::Push {
                        opacity: 1.,
                        clip: None,
                        fold: false,
                        transformed: false,
                    },
                    Command::PushEffect { opacity, clip, .. }
                    | Command::Push { opacity, clip, .. } => Command::Push {
                        opacity: *opacity,
                        clip: clip.clone(),
                        fold: false,
                        transformed: matches!(
                            command,
                            Command::Push {
                                transformed: true,
                                ..
                            }
                        ),
                    },
                    _ => command.clone(),
                };
                out.push(push);
            }
            Command::Pop => {
                if let Some(start) = stack.pop() {
                    if out.len() == start + 1 {
                        out.truncate(start);
                    } else {
                        out.push(Command::Pop);
                    }
                }
            }
            Command::GlyphRun { .. } | Command::GlyphStroke { .. } => {
                let mut ink = command.clone();
                if let Command::GlyphRun { color, source, .. }
                | Command::GlyphStroke { color, source, .. } = &mut ink
                {
                    *color = [r, g, b, color[3]];
                    *source = None;
                }
                out.push(ink);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::View;
    use std::path::Path;

    #[test]
    fn ink_uses_local_quads_and_clipping_before_replaying_the_original_frame() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
        let mut s = Session::default();
        let html = r#"<!doctype html><html data-fl-flow="neutral"><style>
        @font-face{font-family:T;src:url(ahem.woff)}
        body{margin:0;font:40px/1 T;color:black}
        div{position:absolute;left:80px;top:80px}</style><div>XY</div>"#;
        let version = s
            .load(
                html,
                &root,
                View {
                    width: 200.,
                    height: 160.,
                    ..View::default()
                },
            )
            .unwrap();
        let snap = s.snapshot(version).unwrap();
        let rect = Rect {
            x: 0.,
            y: 0.,
            width: 40.,
            height: 40.,
        };
        let marker = Command::Box {
            rect,
            radii: [[0.; 2]; 4],
            widths: None,
            color: [255, 0, 0, 255],
            bleed: None,
            transformed: true,
            source: None,
        };
        let k = std::f64::consts::FRAC_1_SQRT_2;
        for (width, center_red) in [(40., 128), (20., 0)] {
            let groups = vec![
                Command::PushTransform {
                    matrix: [k, -k, 100., k, k, 100. - 40. * k, 0., 0., 1.],
                    layer: false,
                },
                Command::Push {
                    opacity: 128. / 255.,
                    clip: Some(Clip {
                        rect: Rect { width, ..rect },
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: true,
                },
                marker.clone(),
                marker.clone(),
                Command::Pop,
                Command::Pop,
            ];
            let mut frame = snap.frame.clone();
            ink_layer(
                groups,
                &snap.frame.commands,
                &mut frame.commands,
                [255, 0, 0],
            );
            let pixels = fl_engine::rasterize(&frame, &snap.fonts).unwrap();
            // 两个重叠范围只合成一次。局部平面的右半可裁去，外接矩形空角始终保留原墨色。
            for (x, y, red) in [(94, 94, 128), (111, 101, center_red), (123, 82, 0)] {
                let p = pixels.pixel(x, y).unwrap();
                assert_eq!(
                    [p.red(), p.green(), p.blue()],
                    [red, 0, 0],
                    "({x},{y}), {width}"
                );
            }
        }
    }
}
