//! CSS Overscroll Behavior 1 §3–4。策略取自布局确认过的滚动容器，轴以物理坐标表示。
//! 普通流沿元素祖先处理，跳过绝对定位或固定定位元素与其包含块之间的滚动口。
use crate::dom::{DomTree, NodeId};
use crate::layout::LayoutOutput;
use crate::style::{ComputedStyle, Overflow};
use fl_script::scroll_view::{boundary::Behavior, Offset};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy)]
struct Policy {
    behavior: [Behavior; 2],
    accepts: [bool; 2],
}

impl Policy {
    fn for_port(style: &ComputedStyle, source: &ComputedStyle) -> Self {
        Self {
            behavior: style.overscroll_behavior(),
            accepts: [source.overflow_x, source.overflow_y]
                .map(|o| !matches!(o, Overflow::Hidden | Overflow::Clip)),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Ports {
    root: Option<Policy>,
    ports: BTreeMap<NodeId, Policy>,
    jumps: BTreeMap<NodeId, Option<NodeId>>,
}

impl Ports {
    pub(crate) fn viewport(
        &mut self,
        dom: &DomTree,
        root: NodeId,
        styles: &BTreeMap<NodeId, ComputedStyle>,
    ) {
        let Some(style) = styles.get(&root) else {
            return;
        };
        // CSS Overflow 3 §3.3：只传播 overflow。body 上的 overscroll-behavior 不会传给视口。
        let source = if super::propagates(style) {
            super::body(dom, root)
                .and_then(|b| styles.get(&b))
                .unwrap_or(style)
        } else {
            style
        };
        self.root = Some(Policy::for_port(style, source));
    }
    pub(crate) fn add(&mut self, id: NodeId, style: &ComputedStyle) {
        self.ports.insert(id, Policy::for_port(style, style));
    }
    pub(crate) fn jump(&mut self, id: NodeId, parent: Option<NodeId>) {
        self.jumps.insert(id, parent);
    }
}

/// 同一次输入在子视口、外层元素和宿主之间逐轴传递。只向宿主返回剩余量和局部反馈权限。
#[derive(Debug, Clone, Copy)]
pub struct ScrollDelta {
    remaining: Offset,
    local: [bool; 2],
}

impl ScrollDelta {
    pub fn new(delta: Offset) -> Self {
        Self {
            remaining: delta,
            local: [false; 2],
        }
    }
    pub fn remaining(self) -> Offset {
        self.remaining
    }
    pub fn affordance(self) -> [bool; 2] {
        std::array::from_fn(|i| self.local[i] || self.remaining[i] != 0.)
    }
    fn consume(&mut self, policy: Policy, from: Offset, range: [[f64; 2]; 2]) -> Offset {
        let mut to = from;
        for (axis, left) in self.remaining.iter_mut().enumerate() {
            if *left == 0. {
                continue;
            }
            if policy.accepts[axis] {
                let [lo, hi] = range[axis];
                let request = from[axis] + *left;
                to[axis] = request.clamp(lo, hi);
                *left = if request == to[axis] {
                    0.
                } else {
                    *left - (to[axis] - from[axis])
                };
            }
            if *left != 0. && policy.behavior[axis] != Behavior::Auto {
                self.local[axis] = policy.behavior[axis] == Behavior::Contain;
                *left = 0.;
            }
        }
        to
    }

    /// 针对已经发布的布局收集变更，调用方在完成整条链的身份校验后再统一提交。
    pub fn distribute(
        &mut self,
        dom: &DomTree,
        layout: &LayoutOutput,
        hit: Option<NodeId>,
        mut record: impl FnMut(Option<NodeId>, Offset, Offset),
    ) {
        let map = &layout.hit_map.ports;
        let g = &layout.script_geometry;
        let mut current = hit;
        while let Some(id) = current {
            if self.remaining == [0.; 2] {
                return;
            }
            current = map
                .jumps
                .get(&id)
                .copied()
                .unwrap_or_else(|| dom.node(id).parent);
            if let (Some(&policy), Some(&range)) = (map.ports.get(&id), g.scroll_ranges.get(&id)) {
                let from = g.scroll_offsets.get(&id).copied().unwrap_or_default();
                let to = self.consume(policy, from, range);
                if from != to {
                    record(Some(id), from, to);
                }
            }
        }
        if let Some(root) = map.root {
            let from = g.viewport_scroll;
            let to = self.consume(root, from, g.viewport_scroll_range);
            if from != to {
                record(None, from, to);
            }
        }
    }
}
