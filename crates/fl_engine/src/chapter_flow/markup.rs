//! 混排行内项的复核。保留拆柱前的所有轨道及其样式来源。
//! 命中后若发生过柱内断行，必须一同恢复断开后的行内项和折叠标记。
use super::{InlineItem, InlinePayload, LayoutContext, NodeId, NodeKind};
use crate::dom::DomNode;
use crate::layout::{CollapsedMark, InlineEdge};
use std::mem::size_of;

pub(super) struct Markup {
    tree: Vec<DomNode>,
    before: Content,
    after: Option<Content>,
    bytes: usize,
    limit: usize,
}

struct Content {
    items: Vec<InlineItem>,
    marks: Vec<CollapsedMark>,
}

// 除了行内盒两侧的边，纵中横和注音还持有独立的内部项。原子盒
// 引用本轮实际布局的外部尺寸，不能只从行内项和样式判断等价。
fn measure(items: &[InlineItem], left: &mut usize) -> Option<()> {
    *left = left.checked_sub(std::mem::size_of_val(items))?;
    for it in items {
        *left = left
            .checked_sub(it.shaped_text.len())?
            .checked_sub(it.edges.len() * size_of::<InlineEdge>())?;
        match &it.payload {
            InlinePayload::Atomic { .. } | InlinePayload::ListMarker { .. } => return None,
            InlinePayload::TextCombine { children, .. } => measure(children, left)?,
            InlinePayload::RubyColumn {
                base_items,
                rt_items,
                rtc_items,
                ..
            } => {
                for track in [base_items, rt_items, rtc_items] {
                    measure(track, left)?;
                }
            }
            _ => {}
        }
    }
    Some(())
}

impl Content {
    fn capture(items: &[InlineItem], marks: &[CollapsedMark], left: &mut usize) -> Option<Self> {
        measure(items, left)?;
        *left = left.checked_sub(std::mem::size_of_val(marks))?;
        Some(Self {
            items: items.to_vec(),
            marks: marks.to_vec(),
        })
    }
    fn matches(&self, items: &[InlineItem], marks: &[CollapsedMark]) -> bool {
        self.items == items && self.marks == marks
    }
}

fn node_bytes(node: &DomNode) -> usize {
    let content = match &node.kind {
        NodeKind::Text(s) => s.len(),
        NodeKind::Element { tag, attrs } => {
            tag.len()
                + attrs
                    .iter()
                    .map(|(k, v)| size_of::<(String, String)>() + k.len() + v.len())
                    .sum::<usize>()
        }
        _ => 0,
    };
    size_of::<DomNode>() + node.children.len() * size_of::<NodeId>() + content
}

impl Markup {
    pub(super) fn capture(
        ctx: &LayoutContext<'_>,
        owner: NodeId,
        items: &[InlineItem],
        marks: &[CollapsedMark],
        limit: usize,
    ) -> Option<Self> {
        let mut left = limit.checked_sub(size_of::<Self>())?;
        let before = Content::capture(items, marks, &mut left)?;
        let mut tree = Vec::new();
        let mut stack = vec![owner];
        while let Some(id) = stack.pop() {
            if ctx.item_styles.contains_key(&id) || ctx.atomic_boxes.contains_key(&id) {
                return None;
            }
            let node = ctx.dom.nodes.get(id)?;
            left = left.checked_sub(node_bytes(node))?;
            stack.extend(node.children.iter().copied());
            tree.push(node.clone());
        }
        Some(Self {
            tree,
            before,
            after: None,
            bytes: limit - left,
            limit,
        })
    }
    pub(super) fn finish(&mut self, items: &[InlineItem], marks: &[CollapsedMark]) -> Option<()> {
        if !self.before.matches(items, marks) {
            let mut left = self.limit - self.bytes;
            self.after = Some(Content::capture(items, marks, &mut left)?);
            self.bytes = self.limit - left;
        }
        Some(())
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn matches(
        &self,
        ctx: &LayoutContext<'_>,
        previous: &super::Book,
        items: &[InlineItem],
        marks: &[CollapsedMark],
    ) -> bool {
        self.before.matches(items, marks)
            && self.tree.iter().all(|node| {
                let id = node.id;
                ctx.dom.nodes.get(id) == Some(node)
                    && !ctx.item_styles.contains_key(&id)
                    && !ctx.atomic_boxes.contains_key(&id)
                    && previous.inputs.styles.get(&id) == ctx.styles.get(&id)
            })
    }
    pub(super) fn restore(&self, items: &mut Vec<InlineItem>, marks: &mut [CollapsedMark]) {
        if let Some(after) = &self.after {
            items.clone_from(&after.items);
            marks.copy_from_slice(&after.marks);
        }
    }
}
