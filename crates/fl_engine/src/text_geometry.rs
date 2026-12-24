//! 命中与文字覆盖层的裁剪。节点只保留链尾编号，所有后代共享相同的祖先路径。
use super::{
    contains, projective_inverse, projective_is_identity, projective_mul, unproject, CaretFragment,
    HitMap, Projective, Rect, PROJECTIVE_IDENTITY,
};
use crate::{
    dom::NodeId,
    frame::{Clip, Command, FillRule, PathVerb},
};
use kurbo::{BezPath, Point, Shape};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub(super) struct Masks {
    stack: Vec<Mask>,
    nodes: BTreeMap<NodeId, usize>,
    shift: [f64; 2],
}

#[derive(Clone, Debug)]
struct Mask {
    parent: Option<usize>,
    matrix: Projective,
    inverse: Option<Projective>,
    command: Command,
    curve: Option<BezPath>,
}

// 填充开放子路径时按规范隐式闭合。保留曲线控制点，不能按控制点多边形裁切。
pub(crate) fn contour(verbs: &[PathVerb]) -> BezPath {
    let mut p = BezPath::new();
    let mut open = false;
    for &op in verbs {
        match op {
            PathVerb::Move { to } => {
                if open {
                    p.close_path();
                }
                p.move_to(Point::new(to[0], to[1]));
                open = true;
            }
            PathVerb::Line { to } => p.line_to(Point::new(to[0], to[1])),
            PathVerb::Quad { ctrl, to } => {
                p.quad_to(Point::new(ctrl[0], ctrl[1]), Point::new(to[0], to[1]))
            }
            PathVerb::Cubic { ctrl: [a, b], to } => p.curve_to(
                Point::new(a[0], a[1]),
                Point::new(b[0], b[1]),
                Point::new(to[0], to[1]),
            ),
            PathVerb::Close => {
                if open {
                    p.close_path();
                }
                open = false;
            }
        }
    }
    if open {
        p.close_path();
    }
    p
}

fn rounded(clip: &Clip, point: [f64; 2]) -> bool {
    let [x, y] = point;
    let r = clip.rect;
    if !contains(&r, point) {
        return false;
    }
    let (l, t) = (x - r.x, y - r.y);
    let (right, bottom) = (r.width - l, r.height - t);
    [(l, t), (right, t), (right, bottom), (l, bottom)]
        .into_iter()
        .zip(clip.radii)
        .all(|((dx, dy), [rx, ry])| {
            if dx >= rx || dy >= ry {
                return true;
            }
            let (a, b) = (1. - dx / rx, 1. - dy / ry);
            a * a + b * b <= 1.
        })
}

pub(crate) fn path_contains(curve: &BezPath, rule: FillRule, [x, y]: [f64; 2]) -> bool {
    let w = curve.winding(Point::new(x, y));
    match rule {
        FillRule::Nonzero => w != 0,
        FillRule::Evenodd => w % 2 != 0,
    }
}

impl Mask {
    fn covers(&self, [x, y]: [f64; 2]) -> bool {
        let Some(point) = self.inverse.as_ref().and_then(|inv| unproject(inv, x, y)) else {
            return false;
        };
        match (&self.command, &self.curve) {
            (
                Command::Push {
                    clip: Some(clip), ..
                },
                _,
            ) => rounded(clip, point),
            (Command::PushPath { fill_rule, .. }, Some(curve)) => {
                path_contains(curve, *fill_rule, point)
            }
            _ => false,
        }
    }
}

impl Masks {
    pub(super) fn translate(&mut self, dx: f64, dy: f64) {
        self.shift[0] += dx;
        self.shift[1] += dy;
    }

    fn chain(&self, node: NodeId) -> impl Iterator<Item = &Mask> {
        std::iter::successors(self.nodes.get(&node).copied(), |&i| self.stack[i].parent)
            .map(|i| &self.stack[i])
    }

    pub(super) fn contains(&self, node: NodeId, [x, y]: [f64; 2]) -> bool {
        let point = [x - self.shift[0], y - self.shift[1]];
        self.chain(node).all(|m| m.covers(point))
    }
}

impl HitMap {
    pub(crate) fn add_overflow(
        &mut self,
        parent: Option<usize>,
        matrix: Projective,
        clip: Clip,
    ) -> usize {
        self.add_mask(
            parent,
            matrix,
            Command::Push {
                opacity: 1.,
                clip: Some(clip),
                fold: false,
                transformed: false,
            },
        )
    }

    pub(crate) fn add_mask(
        &mut self,
        parent: Option<usize>,
        matrix: Projective,
        command: Command,
    ) -> usize {
        let curve = match &command {
            Command::PushPath { path, .. } => Some(contour(path)),
            _ => None,
        };
        let index = self.masks.stack.len();
        self.masks.stack.push(Mask {
            parent,
            matrix,
            inverse: projective_inverse(&matrix),
            command,
            curve,
        });
        index
    }

    pub(crate) fn assign_mask(&mut self, node: NodeId, mask: Option<usize>) {
        if let Some(mask) = mask {
            self.masks.nodes.insert(node, mask);
        }
    }

    /// 仅有轴对齐矩形时允许分页协议复用现有几何，省去重复的图层序列。
    pub fn needs_text_groups(&self, node: NodeId) -> bool {
        self.text_planes.contains_key(&node) || self.masks.nodes.contains_key(&node)
    }

    /// 不同文本节点若处于同一平面及裁剪链，可共享一次入栈。
    pub fn same_text_group(&self, a: NodeId, b: NodeId) -> bool {
        let inverse = |id| self.text_planes.get(&id).map(|p| p.inverse);
        self.masks.nodes.get(&a) == self.masks.nodes.get(&b) && inverse(a) == inverse(b)
    }

    /// 返回字素所在局部平面上的原始矩形，不用旋转后的包围盒代替。
    pub fn text_rect(&self, target: CaretFragment) -> Option<Rect> {
        let Some(plane) = self.text_planes.get(&target.node) else {
            return Some(target.viewport);
        };
        plane.inverse?;
        plane
            .fragments
            .get(&target.offset)?
            .get(target.fragment)
            .copied()
    }

    /// 为同一源节点上的一组高亮生成共享分组。按顺序压入这些命令，在局部平面画
    /// text_rect，再逐一弹出。只返回裁剪和变换，普通无裁剪文本无需额外命令。
    pub fn text_groups(&self, node: NodeId) -> Option<Vec<Command>> {
        let mut output = Vec::new();
        let [dx, dy] = self.masks.shift;
        let shift = [1., 0., dx, 0., 1., dy, 0., 0., 1.];
        let mut inverse = PROJECTIVE_IDENTITY;
        let chain: Vec<_> = self.masks.chain(node).collect();
        for m in chain.into_iter().rev() {
            let matrix = projective_mul(&shift, &m.matrix);
            push_transform(&mut output, projective_mul(&inverse, &matrix));
            inverse = projective_inverse(&matrix)?;
            output.push(m.command.clone());
        }
        let matrix = match self.text_planes.get(&node) {
            Some(plane) => projective_inverse(&plane.inverse?)?,
            None => PROJECTIVE_IDENTITY,
        };
        push_transform(&mut output, projective_mul(&inverse, &matrix));
        Some(output)
    }
}

fn push_transform(output: &mut Vec<Command>, matrix: Projective) {
    if !projective_is_identity(&matrix) {
        output.push(Command::PushTransform {
            matrix,
            layer: false,
        });
    }
}

// 有限坐标的前一可表示值。工作区的最低 Rust 版本尚无 f64::next_down。
fn before_end(end: f64) -> f64 {
    if end == 0. {
        -f64::from_bits(1)
    } else if end < 0. {
        f64::from_bits(end.to_bits() + 1)
    } else {
        f64::from_bits(end.to_bits() - 1)
    }
}

/// 鼠标位于行外时的候选。先比较到行带的块向距离，再比较行内距离。
#[derive(Clone, Copy, Debug)]
pub struct CaretCandidate {
    pub distances: [f64; 2],
    pub after: bool,
}

impl HitMap {
    pub(super) fn text_point(&self, node: NodeId, point: [f64; 2]) -> Option<[f64; 2]> {
        match self.text_planes.get(&node) {
            Some(plane) => unproject(plane.inverse.as_ref()?, point[0], point[1]),
            None => Some(point),
        }
    }

    pub(super) fn after(&self, target: CaretFragment, rect: Rect, [x, y]: [f64; 2]) -> bool {
        let far = if target.vertical {
            y >= rect.y + rect.height / 2.
        } else {
            x >= rect.x + rect.width / 2.
        };
        let reverse = self
            .directions
            .get(&(target.node, target.offset))
            .copied()
            .unwrap_or(target.reversed);
        let mirrored = self
            .mirrors
            .get(&target.node)
            .is_some_and(|axes| axes[usize::from(target.vertical)]);
        far ^ reverse ^ mirrored
    }

    /// 普通点击仍只允许落在实际字素内。仅显式的编辑光标查询使用这个投影。
    pub fn caret_candidate(
        &self,
        target: CaretFragment,
        point: [f64; 2],
    ) -> Option<CaretCandidate> {
        if !self.masks.contains(target.node, point) {
            return None;
        }
        let r = self.text_rect(target)?;
        if !(r.width > 0. && r.height > 0.) {
            return None;
        }
        let plane = self.text_planes.get(&target.node);
        let [x, y] = self.text_point(target.node, point)?;
        let on = [x.clamp(r.x, r.x + r.width), y.clamp(r.y, r.y + r.height)];
        let middle = if target.vertical {
            [x, on[1]]
        } else {
            [on[0], y]
        };
        let project = match plane {
            Some(p) => projective_inverse(&p.inverse?)?,
            None => PROJECTIVE_IDENTITY,
        };
        let map = |p: [f64; 2]| super::projective_map_point(&project, p[0], p[1]);
        let mid = map(middle)?;
        let nearest = map(on)?;
        // 距离取真实边界。检查裁剪时，半开矩形的末端取紧邻的内部可表示值，
        // 避免固定比例的内缩在大坐标或极细的可见条带上越过裁剪线。
        let inside = [
            on[0].min(before_end(r.x + r.width)).max(r.x),
            on[1].min(before_end(r.y + r.height)).max(r.y),
        ];
        if !self.masks.contains(target.node, map(inside)?) {
            return None;
        }
        let square = |a: [f64; 2], b: [f64; 2]| {
            let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
            dx * dx + dy * dy
        };
        let distances = [square(mid, nearest), square(point, mid)];
        distances
            .iter()
            .all(|n| n.is_finite())
            .then_some(CaretCandidate {
                distances,
                after: self.after(target, r, [x, y]),
            })
    }
}
