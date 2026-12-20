//! 原生分页在同一块容器内需要把相邻行内内容作为一个可碎片化的块。
//! 只扩充排版树，源节点编号、DOM 路径及文本节点序号保持不变。
use crate::dom::{DomNode, DomTree, NodeId, NodeKind};
use crate::style::{ComputedStyle, Display, FloatSide, TableRole};
use std::collections::BTreeMap;

type Styles = BTreeMap<NodeId, ComputedStyle>;

pub(super) fn expand(dom: &DomTree, styles: &Styles) -> Option<(DomTree, Styles)> {
    let mut output = None;
    for (&parent, style) in styles {
        if !matches!(style.display, Display::Block | Display::ListItem)
            || style.table.role != TableRole::Other
            || style.columns.active()
        {
            continue;
        }
        let children = &dom.node(parent).children;
        if children.len() < 2 {
            continue;
        }
        let mut has_block = false;
        let mut runs = Vec::new();
        let mut start = None;
        let mut last = 0;
        for (i, &id) in children.iter().enumerate() {
            let inline = match &dom.node(id).kind {
                NodeKind::Element { .. } => {
                    let Some(s) = styles.get(&id) else { continue };
                    if s.display == Display::None {
                        continue;
                    }
                    // display:contents 需要保持原展开次序；仍只跳过整父容器。
                    if s.display == Display::Contents {
                        has_block = false;
                        break;
                    }
                    // 浮动与脱流元素不包进匿名块（保留其包含块与流序），但作为行内段边界，
                    // 不应因此放弃整个容器其余行内段的匿名包裹而导致整章无法分页。
                    if s.position.out_of_flow() || s.float != FloatSide::None {
                        if let Some(a) = start.take() {
                            runs.push(a..last);
                        }
                        continue;
                    }
                    !matches!(
                        s.display,
                        Display::Block | Display::ListItem | Display::Flex
                    )
                }
                NodeKind::Text(t) if !t.trim().is_empty() => true,
                _ => continue,
            };
            if inline {
                start.get_or_insert(i);
                last = i + 1;
            } else {
                has_block = true;
                if let Some(a) = start.take() {
                    runs.push(a..last);
                }
            }
        }
        if !has_block {
            continue;
        }
        if let Some(a) = start {
            runs.push(a..last);
        }
        if runs.is_empty() {
            continue;
        }
        let (tree, computed) = output.get_or_insert_with(|| (dom.clone(), styles.clone()));
        let mut next = Vec::with_capacity(children.len());
        let mut at = 0;
        for run in runs {
            next.extend_from_slice(&children[at..run.start]);
            at = run.end;
            let members = children[run].to_vec();
            let id = tree.nodes.len();
            for &m in &members {
                tree.nodes[m].parent = Some(id);
            }
            tree.nodes.push(DomNode {
                id,
                parent: Some(parent),
                children: members,
                kind: NodeKind::Element {
                    tag: "::page-anonymous".into(),
                    attrs: BTreeMap::new(),
                },
            });
            computed.insert(id, style.anonymous_flow_block());
            next.push(id);
        }
        next.extend_from_slice(&children[at..]);
        tree.nodes[parent].children = next;
    }
    output
}
