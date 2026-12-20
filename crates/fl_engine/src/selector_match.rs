//! 样式级联的选择器匹配：解析交给共用的 `fl_selectors`（与脚本 DOM 同一份语法），
//! 这里只负责在 [`DomTree`] 上右到左地走组合器与判定依赖环境的伪类。
//!
//! 对齐 Blink `SelectorChecker`（Chrome 158）：
//! - 选择器列表任一项非法则整条规则丢弃（[`parse_rule_selectors`] 返回 `None`）；
//! - `:scope` 匹配 `@scope` 的作用域根，没有作用域时匹配根元素；
//! - 怪异模式下 class / id 按 ASCII 大小写不敏感比较；
//! - 交互状态伪类（`:hover` 等）在静态排版里恒假，`:focus` 匹配首个生效的 `autofocus` 元素。

use fl_selectors::tree::{self, Tree};
use fl_selectors::{Combinator, Complex, Compound, ParseOptions, PseudoClass};

use super::button;
use crate::dom::{DomTree, NodeId, NodeKind};

impl Tree for DomTree {
    type Id = NodeId;

    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes.get(id)?.parent
    }

    fn children(&self, id: NodeId) -> &[NodeId] {
        self.nodes.get(id).map_or(&[], |n| n.children.as_slice())
    }

    fn local_name(&self, id: NodeId) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        DomTree::attr(self, id, name)
    }

    fn text(&self, id: NodeId) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Text(t) => Some(t.as_str()),
            _ => None,
        }
    }
}

/// 一次匹配的环境。
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MatchEnv {
    /// `:scope` 指向的元素（`@scope` 的作用域根）；`None` 时为根元素。
    pub(super) scope: Option<NodeId>,
    /// 文档处于怪异模式（class / id 大小写不敏感）。
    pub(super) quirks: bool,
}

/// 解析样式规则的选择器列表（`nest_parent` 为 CSS 嵌套的父规则选择器，`namespaces` 为当前
/// 样式表经 `@namespace` 声明的前缀列表）。非法时返回 `None`，调用方应丢弃整条规则。
pub(super) fn parse_rule_selectors(
    text: &str,
    nest_parent: Option<&[Complex]>,
    namespaces: &[String],
) -> Option<Vec<Complex>> {
    fl_selectors::parse_selector_list(
        text,
        &ParseOptions {
            nest_parent,
            namespaces,
        },
    )
    .ok()
}

/// `@supports selector(...)`：选择器在本引擎里是否合法。
pub(super) fn selector_supported(text: &str) -> bool {
    parse_rule_selectors(text, None, &[]).is_some()
}

/// 元素 `id` 是否作为主体匹配 `sel`（伪元素部分由调用方按规则的伪元素分流，这里只看原始元素）。
pub(super) fn matches_selector(dom: &DomTree, id: NodeId, sel: &Complex, env: &MatchEnv) -> bool {
    let Some((_, last)) = sel.parts.last() else {
        return false;
    };
    if !matches_compound(dom, id, last, env) {
        return false;
    }
    matches_chain(dom, id, &sel.parts, sel.parts.len() - 1, env)
}

fn matches_chain(
    dom: &DomTree,
    cur: NodeId,
    parts: &[(Combinator, Compound)],
    idx: usize,
    env: &MatchEnv,
) -> bool {
    if idx == 0 {
        return true;
    }
    let comb = parts[idx].0;
    let prev = &parts[idx - 1].1;
    let step = |n: NodeId| {
        matches_compound(dom, n, prev, env) && matches_chain(dom, n, parts, idx - 1, env)
    };
    match comb {
        Combinator::Child => dom.parent_element(cur).is_some_and(step),
        Combinator::Descendant => {
            let mut a = dom.parent_element(cur);
            while let Some(n) = a {
                if step(n) {
                    return true;
                }
                a = dom.parent_element(n);
            }
            false
        }
        Combinator::NextSibling => prev_element_sibling(dom, cur).is_some_and(step),
        Combinator::SubsequentSibling => {
            let mut s = prev_element_sibling(dom, cur);
            while let Some(n) = s {
                if step(n) {
                    return true;
                }
                s = prev_element_sibling(dom, n);
            }
            false
        }
        Combinator::None => true,
    }
}

fn prev_element_sibling(dom: &DomTree, id: NodeId) -> Option<NodeId> {
    let parent = dom.node(id).parent?;
    let siblings = &dom.node(parent).children;
    let pos = siblings.iter().position(|&c| c == id)?;
    siblings[..pos]
        .iter()
        .rev()
        .copied()
        .find(|&c| matches!(dom.node(c).kind, NodeKind::Element { .. }))
}

fn next_element_sibling(dom: &DomTree, id: NodeId) -> Option<NodeId> {
    let parent = dom.node(id).parent?;
    let siblings = &dom.node(parent).children;
    let pos = siblings.iter().position(|&c| c == id)?;
    siblings[pos + 1..]
        .iter()
        .copied()
        .find(|&c| matches!(dom.node(c).kind, NodeKind::Element { .. }))
}

fn matches_compound(dom: &DomTree, id: NodeId, c: &Compound, env: &MatchEnv) -> bool {
    if !tree::compound_basics_match(dom, id, c, env.quirks) {
        return false;
    }
    c.pseudos.iter().all(|p| matches_pseudo(dom, id, p, env))
}

fn matches_pseudo(dom: &DomTree, id: NodeId, p: &PseudoClass, env: &MatchEnv) -> bool {
    use PseudoClass as P;
    match p {
        P::Root => dom.document_element() == Some(id),
        P::Scope => match env.scope {
            Some(s) => s == id,
            None => dom.document_element() == Some(id),
        },
        P::Is(list) | P::Where(list) => list.iter().any(|s| matches_selector(dom, id, s, env)),
        P::Not(list) => !list.iter().any(|s| matches_selector(dom, id, s, env)),
        P::Has(list) => list.iter().any(|s| matches_relative(dom, id, s, env)),
        P::Focus | P::FocusVisible => button::autofocus(dom, id),
        // 与表单绘制、列表框选择模型同一判定（单选下拉的默认选中项、多选列表框的选中集）。
        P::Checked => super::forms::matches_checked(dom, id),
        P::FocusWithin => focus_within(dom, id),
        P::Target => false,
        // 排版用文档语言：与字体回退一致，取 `lang` 属性沿祖先继承的值。
        P::Lang(ranges) => dom
            .effective_lang(id)
            .is_some_and(|tag| ranges.iter().any(|r| tree::lang_matches(&tag, r))),
        P::Nth { of: Some(of), .. } => {
            let filter = |n: NodeId| of.iter().any(|s| matches_selector(dom, n, s, env));
            tree::structural(dom, id, p, &filter).unwrap_or(false)
        }
        _ => {
            if let Some(v) = tree::structural(dom, id, p, &|_| true) {
                return v;
            }
            // 其余（表单状态、`:dir()`、`:defined`、`:open` 等）与环境无关。
            tree::element_state(dom, id, p).unwrap_or(false)
        }
    }
}

/// `:focus-within`：自身或某个后代是获得焦点的 `autofocus` 元素。
fn focus_within(dom: &DomTree, id: NodeId) -> bool {
    if button::autofocus(dom, id) {
        return true;
    }
    dom.node(id)
        .children
        .iter()
        .any(|&c| dom.tag_name(c).is_some() && focus_within(dom, c))
}

/// `:has()` 的相对选择器：从锚点出发按 `parts[0].0` 的关系向前匹配，每步每个候选只访问一次。
fn matches_relative(dom: &DomTree, anchor: NodeId, sel: &Complex, env: &MatchEnv) -> bool {
    let mut sources = vec![anchor];
    for (i, (relation, simple)) in sel.parts.iter().enumerate() {
        let mut pending: Vec<NodeId> = Vec::new();
        for source in sources.drain(..) {
            match relation {
                Combinator::Child | Combinator::Descendant => {
                    pending.extend_from_slice(&dom.node(source).children)
                }
                Combinator::NextSibling => pending.extend(next_element_sibling(dom, source)),
                Combinator::SubsequentSibling => {
                    if let Some(parent) = dom.node(source).parent {
                        let siblings = &dom.node(parent).children;
                        if let Some(index) = siblings.iter().position(|&sib| sib == source) {
                            pending.extend_from_slice(&siblings[index + 1..]);
                        }
                    }
                }
                Combinator::None => return false,
            }
        }
        let mut visited = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if dom.tag_name(id).is_none() || !visited.insert(id) {
                continue;
            }
            if matches_compound(dom, id, simple, env) {
                if i + 1 == sel.parts.len() {
                    return true;
                }
                sources.push(id);
            }
            if *relation == Combinator::Descendant {
                pending.extend_from_slice(&dom.node(id).children);
            }
        }
        if sources.is_empty() {
            return false;
        }
    }
    false
}
