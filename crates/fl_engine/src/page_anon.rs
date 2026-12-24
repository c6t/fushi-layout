//! 分页与多栏需要把相邻行内内容作为一个可碎片化的块。
//! 只扩充排版树，源节点编号、DOM 路径及文本节点序号保持不变。
use crate::dom::{DomNode, DomTree, NodeId, NodeKind};
use crate::style::{ComputedStyle, Display, FloatSide, TableRole, WhiteSpace};
use std::collections::{BTreeMap, BTreeSet};

type Styles = BTreeMap<NodeId, ComputedStyle>;

/// 只有可折叠的文档空白才会消失。全角空格、不换行空格和保留的换行均生成行盒。
pub(super) fn significant(text: &str, mode: WhiteSpace) -> bool {
    match mode {
        WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => !text.is_empty(),
        WhiteSpace::PreLine => text.chars().any(|c| !matches!(c, ' ' | '\t')),
        WhiteSpace::Normal | WhiteSpace::Nowrap => text
            .chars()
            .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')),
    }
}

/// 连续布局只处理多栏范围。匿名栏组可以比后代编号更大，不能按节点编号传播。
fn column_members(dom: &DomTree, styles: &Styles) -> BTreeSet<NodeId> {
    let mut pending = styles
        .iter()
        .filter_map(|(&id, s)| s.columns.active().then_some(id))
        .collect::<Vec<_>>();
    let mut result = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if result.insert(id) {
            pending.extend(
                dom.node(id)
                    .children
                    .iter()
                    .copied()
                    .filter(|c| styles.contains_key(c)),
            );
        }
    }
    result
}

/// 展平后再找行内段，才能把透明元素两端和相邻兄弟排在同一个行内格式化上下文。
#[derive(Default)]
struct Runs {
    block: bool,
    current: Vec<NodeId>,
    groups: Vec<Vec<NodeId>>,
}

impl Runs {
    fn flush(&mut self) {
        if !self.current.is_empty() {
            self.groups.push(std::mem::take(&mut self.current));
        }
    }

    fn collect(&mut self, dom: &DomTree, styles: &Styles, parent: NodeId) {
        for &id in &dom.node(parent).children {
            match &dom.node(id).kind {
                NodeKind::Element { .. } => {
                    let Some(style) = styles.get(&id) else {
                        continue;
                    };
                    if style.display == Display::Contents {
                        self.collect(dom, styles, id);
                    } else if style.display != Display::None {
                        self.element(id, style);
                    }
                }
                NodeKind::Text(t) if significant(t, styles[&parent].white_space) => {
                    self.current.push(id)
                }
                // 折叠空白留在行内兄弟之间，不让它单独生成一个匿名块。
                NodeKind::Text(_) if !self.current.is_empty() => self.current.push(id),
                _ => {}
            }
        }
    }
    fn element(&mut self, id: NodeId, style: &ComputedStyle) {
        if style.position.out_of_flow() || style.float != FloatSide::None {
            self.flush();
        } else if matches!(
            style.display,
            Display::Block | Display::ListItem | Display::Flex
        ) {
            self.block = true;
            self.flush();
        } else {
            self.current.push(id);
        }
    }
}

struct Builder<'a> {
    dom: &'a mut DomTree,
    styles: &'a mut Styles,
    targets: BTreeMap<NodeId, NodeId>,
}

impl Builder<'_> {
    fn append(&mut self, tag: &str, style: ComputedStyle) -> NodeId {
        let id = self.dom.nodes.len();
        self.dom.nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind: NodeKind::Element {
                tag: tag.to_owned(),
                attrs: BTreeMap::new(),
            },
        });
        self.styles.insert(id, style);
        id
    }

    fn attach(&mut self, parent: NodeId, child: NodeId) {
        self.dom.nodes[child].parent = Some(parent);
        self.dom.nodes[parent].children.push(child);
    }

    /// 透明祖先在跨越块边界处才需要拆开。保留祖先链供文字继承语言和行内样式，
    /// 也避免把同一源节点同时挂到多个匿名块下。
    fn children(&mut self, parent: NodeId) -> Vec<(Option<NodeId>, NodeId)> {
        let mut out = Vec::new();
        for child in std::mem::take(&mut self.dom.nodes[parent].children) {
            if self
                .styles
                .get(&child)
                .is_some_and(|s| s.display == Display::Contents)
            {
                let sequence = self.children(child);
                if !sequence.is_empty() {
                    self.slices(&mut out, child, sequence);
                    continue;
                }
            }
            out.push((self.targets.get(&child).copied(), child));
        }
        out
    }

    fn slices(
        &mut self,
        out: &mut Vec<(Option<NodeId>, NodeId)>,
        source: NodeId,
        sequence: Vec<(Option<NodeId>, NodeId)>,
    ) {
        let mut first = true;
        for group in sequence.chunk_by(|a, b| a.0 == b.0) {
            let id = if first {
                source
            } else {
                let id = self.append("::contents-part", self.styles[&source].clone());
                if let Some(lang) = self.dom.attr(source, "lang").map(str::to_owned) {
                    if let NodeKind::Element { attrs, .. } = &mut self.dom.nodes[id].kind {
                        attrs.insert("lang".to_owned(), lang);
                    }
                }
                id
            };
            first = false;
            for &(_, child) in group {
                self.attach(id, child);
            }
            out.push((group[0].0, id));
        }
    }

    fn apply(&mut self, parent: NodeId, runs: Runs) {
        for run in runs.groups {
            let id = self.append(
                "::page-anonymous",
                self.styles[&parent].anonymous_flow_block(),
            );
            self.targets
                .extend(run.into_iter().map(|child| (child, id)));
        }
        for (target, child) in self.children(parent) {
            if let Some(block) = target {
                if self.dom.node(block).children.is_empty() {
                    self.attach(parent, block);
                }
                self.attach(block, child);
            } else {
                self.attach(parent, child);
            }
        }
    }
}

pub(super) fn expand(dom: &DomTree, styles: &Styles, paged: bool) -> Option<(DomTree, Styles)> {
    let mut output = None;
    let members = (!paged).then(|| column_members(dom, styles));
    for (&parent, style) in styles {
        if !(matches!(style.display, Display::Block | Display::ListItem)
            || style.columns.active() && style.display == Display::InlineBlock)
            || style.table.role != TableRole::Other
            || style.grid.active
            || members.as_ref().is_some_and(|ids| !ids.contains(&parent))
        {
            continue;
        }
        let children = &dom.node(parent).children;
        if children.is_empty()
            || (children.len() == 1
                && !styles
                    .get(&children[0])
                    .is_some_and(|s| s.display == Display::Contents))
        {
            continue;
        }
        let mut runs = Runs::default();
        runs.collect(dom, styles, parent);
        if !runs.block {
            continue;
        }
        runs.flush();
        if runs.groups.is_empty() {
            continue;
        }
        let (tree, computed) = output.get_or_insert_with(|| (dom.clone(), styles.clone()));
        Builder {
            dom: tree,
            styles: computed,
            targets: BTreeMap::new(),
        }
        .apply(parent, runs);
    }
    output
}
