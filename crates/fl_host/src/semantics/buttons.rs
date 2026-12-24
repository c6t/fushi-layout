//! 协议 1 仍发布可朗读的文字。额外字段标出按钮和状态，供支持语义操作的宿主选择。
use super::{Context, DomTree, NodeId, Role};
use crate::text::Model;
use fl_tree::BoxNode;
use std::sync::Arc;

const IDENTITY: [&str; 5] = ["id", "type", "role", "aria-label", "aria-labelledby"];

#[derive(Clone)]
pub(crate) struct Button {
    pub(crate) enabled: bool,
    pub(crate) route: Vec<usize>,
    pub(crate) local: String,
    tag: String,
    identity: [Option<String>; IDENTITY.len()],
}

fn is_button(dom: &DomTree, id: NodeId) -> bool {
    if dom.attr(id, "role").is_some_and(|v| {
        v.split_ascii_whitespace()
            .next()
            .is_some_and(|r| r.eq_ignore_ascii_case("button"))
    }) {
        return true;
    }
    match dom.tag_name(id) {
        Some("button") => true,
        Some("input") => dom.attr(id, "type").is_some_and(|t| {
            ["button", "submit", "reset", "image"]
                .iter()
                .any(|s| s.eq_ignore_ascii_case(t.trim()))
        }),
        _ => false,
    }
}

fn disabled(dom: &DomTree, id: NodeId) -> bool {
    let native = matches!(dom.tag_name(id), Some("input" | "button"));
    native && dom.form_control_disabled(id)
        || std::iter::successors(Some(id), |&i| dom.node(i).parent)
            .find_map(|i| dom.attr(i, "aria-disabled"))
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

impl Button {
    fn new(dom: &DomTree, id: NodeId, node: &BoxNode) -> Self {
        Self {
            enabled: !disabled(dom, id),
            route: Vec::new(),
            local: node.path.clone(),
            tag: node.tag.clone(),
            identity: IDENTITY.map(|key| dom.attr(id, key).map(str::to_owned)),
        }
    }

    // 序列化再解析可能改变元素索引，不能假设展示 DOM 与脚本 DOM 共用节点号。
    pub(crate) fn matches(&self, live: &fl_script::dom::ScriptDom, id: usize) -> bool {
        live.tag_name(id) == Some(self.tag.as_str())
            && IDENTITY
                .iter()
                .zip(&self.identity)
                .all(|(key, expected)| live.attr(id, key) == expected.as_deref())
            && fl_script::layout_bridge::element_path(live, id).as_deref()
                == Some(self.local.as_str())
    }

    pub(super) fn nested(&self, ordinal: usize) -> Self {
        let mut child = self.clone();
        child.route.insert(0, ordinal);
        child
    }
}

impl Context<'_> {
    // 作为一个整体发布按钮的名称和片段，不再把其内部图文当作另一组朗读目标。
    pub(super) fn append_button(
        self,
        dom: &DomTree,
        id: NodeId,
        node: &BoxNode,
        visible: bool,
        out: &mut Model,
    ) -> bool {
        if !is_button(dom, id) {
            return false;
        }
        if !visible {
            return true;
        }
        let Some(label) = self.names.and_then(|n| n.button(id)) else {
            return true;
        };
        let before = out.semantics.len();
        Context {
            group: Some((&node.path, Role::Text)),
            ..Context::default()
        }
        .append(out, &label, node.fragment_rects());
        if out.semantics.len() > before {
            Arc::make_mut(&mut out.pieces.buttons)
                .insert(node.path.clone(), Button::new(dom, id, node));
        }
        true
    }
}

impl Model {
    /// 当前语义路径是否为可用按钮。非按钮、隐藏的按钮及未获授权的子文档返回 None。
    pub fn button_enabled(&self, path: &str) -> Option<bool> {
        self.pieces.buttons.get(path).map(|b| b.enabled)
    }

    pub(crate) fn visible_button(&self, path: &str) -> Option<&Button> {
        self.pieces
            .buttons
            .get(path)
            .filter(|button| button.enabled && self.semantics.iter().any(|item| item.path == path))
    }
}
