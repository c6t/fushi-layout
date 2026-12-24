//! HTML-AAM §4.1.2–4.1.4。按 DOM 顺序关联 label，按 IDREF 列表顺序读 aria-labelledby。
//! 索引只在本轮建立语义树时借用 DOM，快照不持有页面或脚本上下文。
use super::{DomTree, NodeId};
use fl_engine::dom::NodeKind;
use fl_engine::style::{ComputedStyle, Display, Visibility};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
};

#[derive(Default)]
struct References<'a> {
    ids: BTreeMap<&'a str, NodeId>,
    labels: BTreeMap<NodeId, Vec<NodeId>>,
}

fn labelable(dom: &DomTree, id: NodeId) -> bool {
    match dom.tag_name(id) {
        Some("button" | "meter" | "output" | "progress" | "select" | "textarea") => true,
        Some("input") => !dom
            .attr(id, "type")
            .is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        _ => false,
    }
}

fn subtree(dom: &DomTree, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let mut todo = vec![id];
    std::iter::from_fn(move || {
        let item = todo.pop()?;
        todo.extend(dom.node(item).children.iter().rev().copied());
        Some(item)
    })
}

impl<'a> References<'a> {
    fn collect(dom: &'a DomTree) -> Self {
        let mut refs = Self::default();
        let mut labels = Vec::new();
        for id in subtree(dom, dom.document) {
            if let Some(name) = dom.attr(id, "id").filter(|s| !s.is_empty()) {
                refs.ids.entry(name).or_insert(id);
            }
            if dom.tag_name(id) == Some("label") {
                labels.push(id);
            }
        }
        for label in labels {
            let control = match dom.attr(label, "for") {
                Some(key) => refs.ids.get(key).copied().filter(|&i| labelable(dom, i)),
                None => subtree(dom, label).find(|&i| labelable(dom, i)),
            };
            if let Some(i) = control {
                refs.labels.entry(i).or_default().push(label);
            }
        }
        refs
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Contents,
    Label(NodeId),
    IdRefs,
}

enum Visit {
    Enter(NodeId),
    Exit(NodeId),
}

pub(crate) struct Names<'a> {
    dom: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    references: OnceCell<References<'a>>,
}

fn flat(s: &str) -> String {
    s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

fn nonempty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

impl<'a> Names<'a> {
    pub(crate) fn new(dom: &'a DomTree, styles: &'a BTreeMap<NodeId, ComputedStyle>) -> Self {
        Self {
            dom,
            styles,
            references: OnceCell::new(),
        }
    }

    fn refs(&self) -> &References<'a> {
        self.references
            .get_or_init(|| References::collect(self.dom))
    }

    fn attr(&self, id: NodeId, name: &str) -> Option<String> {
        self.dom.attr(id, name).and_then(|s| nonempty(flat(s)))
    }

    fn excluded(&self, id: NodeId) -> bool {
        self.dom
            .attr(id, "aria-hidden")
            .is_some_and(|s| s.eq_ignore_ascii_case("true"))
            || self.dom.attr(id, "inert").is_some()
            || self.styles.get(&id).map_or_else(
                || self.dom.attr(id, "hidden").is_some(),
                |s| s.display == Display::None,
            )
    }

    fn hidden_reference(&self, id: NodeId) -> bool {
        !self.visible(id)
            || std::iter::successors(Some(id), |&i| self.dom.node(i).parent)
                .any(|i| self.excluded(i))
    }

    fn visible(&self, id: NodeId) -> bool {
        self.styles
            .get(&id)
            .is_none_or(|s| s.visibility == Visibility::Visible)
    }

    fn append_generated(&self, id: NodeId, end: bool, out: &mut String) {
        let Some(style) = self.styles.get(&id) else {
            return;
        };
        if end {
            for (s, _) in style.spoken_suffix() {
                out.push_str(s);
            }
        } else {
            for (s, _) in style.spoken_prefix() {
                out.push_str(s);
            }
        }
    }

    fn block_boundary(&self, id: NodeId, out: &mut String) {
        if self.styles.get(&id).is_some_and(|s| {
            matches!(
                s.display,
                Display::Block | Display::ListItem | Display::Flex
            )
        }) {
            out.push(' ');
        }
    }

    // AccName §4.3.2。直接引用的隐藏节点与隐藏的原生标签均可提供
    // 名称。可见标签中的隐藏子树不参与。同一轮按节点去重，保留 IDREF 顺序。
    fn text(&self, root: NodeId, source: Source, used: &mut BTreeSet<NodeId>) -> Option<String> {
        if used.contains(&root) {
            return None;
        }
        let allow_hidden = source != Source::Contents && self.hidden_reference(root);
        let mut out = String::new();
        let mut stack = vec![Visit::Enter(root)];
        while let Some(visit) = stack.pop() {
            let id = match visit {
                Visit::Enter(id) => id,
                Visit::Exit(id) => {
                    if allow_hidden || self.visible(id) {
                        self.append_generated(id, true, &mut out);
                    }
                    self.block_boundary(id, &mut out);
                    continue;
                }
            };
            if source == Source::Label(id)
                || (!allow_hidden && self.excluded(id))
                || !used.insert(id)
            {
                continue;
            }
            if let NodeKind::Text(s) = &self.dom.node(id).kind {
                out.push_str(s);
                continue;
            }
            self.block_boundary(id, &mut out);
            let visible = allow_hidden || self.visible(id);
            if visible {
                if let Some(replacement) = self.replacement(root, id, source, used) {
                    out.push_str(&replacement);
                    self.block_boundary(id, &mut out);
                    continue;
                }
                self.append_generated(id, false, &mut out);
            }
            self.descend(id, visible, &mut stack);
        }
        nonempty(flat(&out)).or_else(|| self.attr(root, "title"))
    }

    fn descend(&self, id: NodeId, visible: bool, stack: &mut Vec<Visit>) {
        // visibility 允许后代显式恢复。直接文字继承父元素的可见性。
        stack.push(Visit::Exit(id));
        for &child in self.dom.node(id).children.iter().rev() {
            if visible || !matches!(self.dom.node(child).kind, NodeKind::Text(_)) {
                stack.push(Visit::Enter(child));
            }
        }
    }

    fn replacement(
        &self,
        root: NodeId,
        id: NodeId,
        source: Source,
        used: &mut BTreeSet<NodeId>,
    ) -> Option<String> {
        // 整棵子树至多进入一层 IDREF。自引可读 aria-label，互引不会反复展开。
        if source != Source::IdRefs && (id != root || source != Source::Contents) {
            if let Some(name) = self.labelled_by(id, used) {
                return Some(name);
            }
        }
        self.alternative(id)
    }

    fn alternative(&self, id: NodeId) -> Option<String> {
        let tag = self.dom.tag_name(id)?;
        if matches!(
            tag,
            "script" | "style" | "template" | "rt" | "rp" | "noscript"
        ) {
            return Some(String::new());
        }
        if let Some(label) = self.attr(id, "aria-label") {
            return Some(label);
        }
        match tag {
            "img" => Some(self.dom.attr(id, "alt").unwrap_or_default().to_owned()),
            "input" => Some(self.input_text(id).unwrap_or_default()),
            "br" => Some(" ".into()),
            _ => None,
        }
    }

    fn input_text(&self, id: NodeId) -> Option<String> {
        if self.is_image(id) {
            self.attr(id, "alt")
                .or_else(|| self.attr(id, "title"))
                .or_else(|| Some("Submit".into()))
        } else {
            self.dom
                .input_button_label(id)
                .and_then(|s| nonempty(flat(&s)))
        }
    }

    fn is_image(&self, id: NodeId) -> bool {
        self.dom.tag_name(id) == Some("input")
            && self
                .dom
                .attr(id, "type")
                .is_some_and(|x| x.eq_ignore_ascii_case("image"))
    }

    fn labelled_by(&self, id: NodeId, used: &mut BTreeSet<NodeId>) -> Option<String> {
        let ids = self.dom.attr(id, "aria-labelledby")?;
        let labels = ids
            .split_ascii_whitespace()
            .filter_map(|key| self.refs().ids.get(key).copied())
            .filter_map(|i| self.text(i, Source::IdRefs, used))
            .collect::<Vec<_>>();
        nonempty(labels.join(" "))
    }

    fn labels(&self, id: NodeId) -> Option<String> {
        if !labelable(self.dom, id) {
            return None;
        }
        let mut used = BTreeSet::new();
        let labels = self
            .refs()
            .labels
            .get(&id)?
            .iter()
            .filter_map(|&i| self.text(i, Source::Label(id), &mut used))
            .collect::<Vec<_>>();
        nonempty(labels.join(" "))
    }

    pub(super) fn button(&self, id: NodeId) -> Option<String> {
        self.labelled_by(id, &mut BTreeSet::new())
            .or_else(|| self.attr(id, "aria-label"))
            .or_else(|| self.labels(id))
            .or_else(|| self.text(id, Source::Contents, &mut BTreeSet::new()))
    }
}
