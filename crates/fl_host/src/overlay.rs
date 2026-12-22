//! 宿主高亮使用和命中测试相同的视口 CSS 坐标，不进入样式级联和正文布局。
use crate::{Error, Session, Version};
use fl_engine::fragments::Rect;
use fl_engine::frame::{Clip, Command, Frame};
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
            let [r, g, b, a] = layer.color;
            let start = commands.len();
            for range in &layer.ranges {
                let rects = text.rects(range.clone()).ok_or(Error::InvalidRange)?;
                for rect in rects {
                    if a == 0 || rect.width <= 0. || rect.height <= 0. {
                        continue;
                    }
                    if start == commands.len() {
                        commands.push(Command::Push {
                            opacity: f64::from(a) / 255.,
                            clip: Some(Clip {
                                rect: Rect {
                                    x: 0.,
                                    y: 0.,
                                    width: snapshot.view.width,
                                    height: snapshot.view.height,
                                },
                                radii: [[0.; 2]; 4],
                                transform: None,
                            }),
                            fold: false,
                            transformed: false,
                        });
                    }
                    commands.push(Command::Box {
                        rect: Rect {
                            x: rect.x,
                            y: rect.y,
                            width: rect.width,
                            height: rect.height,
                        },
                        radii: [[0.; 2]; 4],
                        widths: None,
                        color: [r, g, b, 255],
                        bleed: None,
                        transformed: false,
                        source: None,
                    });
                }
            }
            if commands.len() > start {
                commands.push(Command::Pop);
            }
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
        use fl_engine::frame::{FillRule, PathVerb};
        let snapshot = self.snapshot(version)?;
        let mut frame = snapshot.frame.clone();
        for layer in layers {
            let text = match layer.track {
                Track::Body => &snapshot.text.body,
                Track::Ruby => &snapshot.text.ruby,
            };
            let mut path = Vec::new();
            for range in &layer.ranges {
                for r in text.rects(range.clone()).ok_or(Error::InvalidRange)? {
                    if r.width <= 0. || r.height <= 0. {
                        continue;
                    }
                    path.extend([
                        PathVerb::Move { to: [r.x, r.y] },
                        PathVerb::Line {
                            to: [r.x + r.width, r.y],
                        },
                        PathVerb::Line {
                            to: [r.x + r.width, r.y + r.height],
                        },
                        PathVerb::Line {
                            to: [r.x, r.y + r.height],
                        },
                        PathVerb::Close,
                    ]);
                }
            }
            let [r, g, b, a] = layer.color;
            if path.is_empty() || a == 0 {
                continue;
            }
            let out = &mut frame.commands;
            out.push(Command::Push {
                opacity: f64::from(a) / 255.,
                clip: None,
                fold: false,
                transformed: false,
            });
            out.push(Command::PushPath {
                fill_rule: FillRule::Nonzero,
                path,
                antialias: true,
            });
            // 空分组直接剔除，不能重播背景滤镜或投影。
            let mut stack = Vec::new();
            for command in &snapshot.frame.commands {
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
            out.extend([Command::Pop, Command::Pop]);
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
