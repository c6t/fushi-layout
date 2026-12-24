//! §3.1.1–§3.1.4。元素取偶数步，元素之间的文字取奇数步，注释只影响 DOM 下标。
//! 在原始树上按文档顺序计 UTF-16，不能使用插入了段落分隔符的可复制文本作偏移基准。
use super::{
    assertions,
    syntax::{Bias, Offset, Path, Step},
};
use crate::Error;
use fl_engine::dom::{DomTree, NodeId, NodeKind};
use std::collections::HashMap;

const INVALID: Error = Error::InvalidRange;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key(pub usize, pub usize);

#[derive(Default, Clone, Copy)]
struct Node {
    enter: usize,
    exit: usize,
    from: usize,
    to: usize,
}

#[derive(Debug, Copy, Clone, PartialEq)]
pub(super) enum Destination {
    Element,
    Text,
    Boundary,
    Media {
        seconds: Option<f64>,
        percent: Option<[f64; 2]>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Point {
    pub owner: NodeId,
    pub key: Key,
    pub bias: Bias,
    pub dest: Destination,
}

pub(super) struct Source<'a> {
    pub(super) dom: &'a DomTree,
    nodes: Vec<Node>,
    text: String,
    runs: Vec<NodeId>,
    ids: HashMap<&'a str, Option<NodeId>>,
    children: HashMap<NodeId, Vec<NodeId>>,
}

impl<'a> Source<'a> {
    pub fn new(dom: &'a DomTree) -> Self {
        let mut source = Self {
            dom,
            nodes: vec![Node::default(); dom.nodes.len()],
            text: String::new(),
            runs: Vec::new(),
            ids: HashMap::new(),
            children: HashMap::new(),
        };
        let mut units = 0;
        let mut stack = vec![(dom.document, false)];
        let mut order = 0;
        while let Some((id, closing)) = stack.pop() {
            order += 1;
            if closing {
                source.nodes[id].to = units;
                source.nodes[id].exit = order;
                continue;
            }
            source.nodes[id].enter = order;
            source.nodes[id].from = units;
            stack.push((id, true));
            source.visit(id, &mut units);
            stack.extend(
                dom.node(id)
                    .children
                    .iter()
                    .rev()
                    .map(|&child| (child, false)),
            );
        }
        source
    }

    fn visit(&mut self, id: NodeId, units: &mut usize) {
        let n = self.dom.node(id);
        match &n.kind {
            NodeKind::Text(s) if !s.is_empty() => {
                self.runs.push(id);
                self.text.push_str(s);
                *units += s.encode_utf16().count();
            }
            NodeKind::Element { .. } => {
                if let Some(parent) = n.parent {
                    self.children.entry(parent).or_default().push(id);
                }
                if let Some(name) = self
                    .dom
                    .attr(id, "id")
                    .or_else(|| self.dom.attr(id, "xml:id"))
                {
                    self.ids
                        .entry(name)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(id));
                }
            }
            _ => {}
        }
    }

    pub fn key(&self, id: NodeId, offset: usize) -> Key {
        Key(self.nodes[id].enter, offset)
    }

    pub fn element(&self, id: NodeId, bias: Bias) -> Point {
        Point {
            owner: id,
            key: self.key(id, 0),
            bias,
            dest: Destination::Element,
        }
    }

    fn elements(&self, id: NodeId) -> &[NodeId] {
        self.children
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn child(&self, parent: NodeId, step: &Step) -> Result<NodeId, Error> {
        if step.index % 2 != 0 || step.index == 0 {
            return Err(INVALID);
        }
        if let Some(id) = step.id.as_deref() {
            // §3.5 步号漂移时用文档内唯一的 ID 纠正，不猜测重复 ID。
            return self.ids.get(id).copied().flatten().ok_or(INVALID);
        }
        self.elements(parent)
            .get(step.index / 2 - 1)
            .copied()
            .ok_or(INVALID)
    }

    pub fn embedding(&self, steps: &[Step]) -> Result<NodeId, Error> {
        let root = self.dom.document_element().ok_or(INVALID)?;
        steps
            .iter()
            .try_fold(root, |parent, step| self.child(parent, step))
    }

    fn boundary(&self, owner: NodeId, index: usize, bias: Bias) -> Point {
        Point {
            owner,
            key: Key(index, 0),
            bias,
            dest: Destination::Boundary,
        }
    }

    fn chunk(&self, parent: NodeId, gap: usize) -> Result<(usize, usize, usize), Error> {
        let children = self.elements(parent);
        if gap > children.len() {
            return Err(INVALID);
        }
        let (from, order) = if gap == 0 {
            (self.nodes[parent].from, self.nodes[parent].enter + 1)
        } else {
            let prev = self.nodes[children[gap - 1]];
            (prev.to, prev.exit + 1)
        };
        let to = children
            .get(gap)
            .map_or(self.nodes[parent].to, |&id| self.nodes[id].from);
        Ok((from, to, order))
    }

    fn text(&self, parent: NodeId, gap: usize, path: &Path) -> Result<Point, Error> {
        let (from, to, order) = self.chunk(parent, gap)?;
        let target = match &path.offset {
            Some(Offset::Text(n, a)) => {
                assertions::resolve(&self.text, from.checked_add(*n).filter(|&v| v <= to), a)?
            }
            Some(_) => return Err(INVALID),
            None => from,
        };
        if from == to && target == from {
            return Ok(self.boundary(parent, order, path.bias));
        }
        let before = path.bias == Bias::Before;
        // 端点落在字块末尾仍属于该字块。注释两边的文本节点共用同一组偏移。
        let previous = (target == to && target > from) || (before && target != from && target > 0);
        let i = self.runs.partition_point(|&id| {
            let end = self.nodes[id].to;
            end < target || end == target && !previous
        });
        let &id = self
            .runs
            .get(i)
            .or_else(|| self.runs.last())
            .ok_or(INVALID)?;
        let n = self.nodes[id];
        if target < n.from || target > n.to {
            return Err(INVALID);
        }
        Ok(Point {
            owner: self.dom.node(id).parent.ok_or(INVALID)?,
            key: self.key(id, target - n.from),
            bias: path.bias,
            dest: Destination::Text,
        })
    }

    fn terminal(&self, id: NodeId, path: &Path) -> Result<Point, Error> {
        let mut point = self.element(id, path.bias);
        let tag = self.dom.tag_name(id);
        match &path.offset {
            None => {}
            Some(Offset::Text(n, a)) => {
                if tag != Some("img") {
                    return Err(INVALID);
                }
                let alt = self.dom.attr(id, "alt").ok_or(INVALID)?;
                let offset =
                    assertions::resolve(alt, (*n <= alt.encode_utf16().count()).then_some(*n), a)?;
                point.key.1 = offset;
            }
            Some(Offset::Media { seconds, percent }) => {
                let timed = matches!(tag, Some("video" | "audio"));
                let visual = matches!(tag, Some("video" | "img" | "image" | "svg"));
                if (seconds.is_some() && !timed) || (percent.is_some() && !visual) {
                    return Err(INVALID);
                }
                point.dest = Destination::Media {
                    seconds: *seconds,
                    percent: *percent,
                };
            }
        }
        Ok(point)
    }

    pub fn resolve(&self, path: &Path) -> Result<Point, Error> {
        let (last, steps) = path.steps.split_last().ok_or(INVALID)?;
        let mut parent = self.dom.document_element().ok_or(INVALID)?;
        for step in steps {
            parent = self.child(parent, step)?;
        }
        if last.index % 2 == 1 {
            return self.text(parent, last.index / 2, path);
        }
        let end = self.elements(parent).len() + 1;
        if last.id.is_none() && (last.index == 0 || last.index / 2 == end) {
            if path.offset.is_some() {
                return Err(INVALID);
            }
            let n = self.nodes[parent];
            let at = if last.index == 0 { n.enter + 1 } else { n.exit };
            return Ok(self.boundary(parent, at, path.bias));
        }
        self.terminal(self.child(parent, last)?, path)
    }
}
