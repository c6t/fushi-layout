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
