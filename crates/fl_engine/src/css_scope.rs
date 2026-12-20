//! `@scope`（CSS Cascade 6 §2.5，对齐 Blink `StyleScope`，Chrome 158）。
//!
//! - `@scope (<scope-start>) to (<scope-end>) { … }`：作用域根是匹配起点选择器的元素，
//!   作用域是根的「后代或自身」，但不含匹配终点选择器的元素及其后代（终点是排他的）；
//!   起点、终点都是宽容选择器列表（非法项丢弃），终点里的 `:scope` 指作用域根；
//! - 无前导的 `@scope { }`：作用域根是样式表所属元素（`<style>`）的父元素，没有所属元素时为
//!   文档根；嵌套在样式规则里时为父规则匹配的元素（`&`）；
//! - 嵌套 `@scope`：内层起点里的 `:scope` 指外层的根，且内层根必须在外层作用域内；
//! - 作用域内规则的选择器不含 `:scope` 或 `&` 时隐式加 `:where(:scope)` 前缀（相对选择器，
//!   允许以组合器开头）；`&` 等于 `:where(:scope)`；直接写在 `@scope` 里的声明等于
//!   `:where(:scope) { … }`；
//! - 级联时，作用域接近度（元素到作用域根的代数，越近越优先）排在层之后、特异性之前。

use fl_selectors::tree::Tree;
use fl_selectors::{Combinator, Complex, Compound, PseudoClass};

use super::selector_match::{matches_selector, parse_rule_selectors, MatchEnv};
use super::split_top_level_ws;
use crate::dom::{DomTree, NodeId};

/// 作用域起点。
#[derive(Debug, Clone)]
pub(super) enum ScopeStart {
    Selectors(Vec<Complex>),
    /// 隐式起点：给定元素（`<style>` 的父元素）；`None` 为文档根元素。
    Implicit(Option<NodeId>),
}

/// 一条 `@scope` 规则。
#[derive(Debug, Clone)]
pub(super) struct ScopeRule {
    start: ScopeStart,
    end: Option<Vec<Complex>>,
    /// 外层 `@scope`（下标）。
    parent: Option<usize>,
}

/// 宽容选择器列表：逐项解析，丢弃非法项。
fn forgiving_list(
    text: &str,
    nest_parent: Option<&[Complex]>,
    namespaces: &[String],
) -> Vec<Complex> {
    fl_selectors::parse::split_top_level_commas(text)
        .into_iter()
        .filter_map(|part| parse_rule_selectors(part.trim(), nest_parent, namespaces))
        .flatten()
        .collect()
}

impl ScopeRule {
    /// 解析 `@scope` 前导。`implicit_root` 为样式表所属元素的父元素，`nest_parent` 为外层样式
    /// 规则的选择器（嵌套时）。非法前导返回 `None`。
    pub(super) fn parse(
        prelude: &str,
        nest_parent: Option<&[Complex]>,
        namespaces: &[String],
        implicit_root: Option<NodeId>,
        parent: Option<usize>,
    ) -> Option<Self> {
        let tokens = split_top_level_ws(prelude.trim());
        let inner = |t: &str| -> Option<String> {
            let t = t.strip_prefix('(')?.strip_suffix(')')?;
            Some(t.to_owned())
        };
        let (start, end) = match tokens.as_slice() {
            [] => (None, None),
            [s] => (Some(inner(s)?), None),
            [to, e] if to.eq_ignore_ascii_case("to") => (None, Some(inner(e)?)),
            [s, to, e] if to.eq_ignore_ascii_case("to") => (Some(inner(s)?), Some(inner(e)?)),
            _ => return None,
        };
        let start = match start {
            Some(s) => ScopeStart::Selectors(forgiving_list(&s, nest_parent, namespaces)),
            None => match nest_parent {
                Some(p) => ScopeStart::Selectors(p.to_vec()),
                None => ScopeStart::Implicit(implicit_root),
            },
        };
        Some(ScopeRule {
            start,
            end: end.map(|e| forgiving_list(&e, None, namespaces)),
            parent,
        })
    }
}

/// 选择器是否显式提到作用域根（`:scope`，或无父规则时的 `&`）。
pub(super) fn mentions_scope(c: &Complex) -> bool {
    c.parts.iter().any(|(_, compound)| {
        compound.pseudos.iter().any(|p| match p {
            PseudoClass::Scope => true,
            PseudoClass::Is(v)
            | PseudoClass::Where(v)
            | PseudoClass::Not(v)
            | PseudoClass::Has(v) => v.iter().any(mentions_scope),
            PseudoClass::Nth { of: Some(v), .. } => v.iter().any(mentions_scope),
            _ => false,
        })
    })
}

/// `:where(:scope)`：作用域内规则的隐式父选择器。
fn where_scope() -> Vec<Complex> {
    vec![Complex::new(
        vec![(
            Combinator::None,
            Compound {
                pseudos: vec![PseudoClass::Where(vec![Complex::scope()])],
                ..Compound::default()
            },
        )],
        None,
    )]
}

/// 作用域内样式规则的选择器：逐项判断，不提到 `:scope` / `&` 的项隐式加 `:where(:scope)` 前缀。
/// 列表任一项非法则整条规则失效。
pub(super) fn parse_scoped_selectors(text: &str, namespaces: &[String]) -> Option<Vec<Complex>> {
    let anchor = where_scope();
    let mut out = Vec::new();
    for part in fl_selectors::parse::split_top_level_commas(text) {
        let part = part.trim();
        match parse_rule_selectors(part, None, namespaces) {
            Some(list) if list.iter().all(mentions_scope) => out.extend(list),
            // 不提到作用域根（或以组合器开头）：作为相对选择器接到 `:where(:scope)` 后面。
            _ => out.extend(parse_rule_selectors(part, Some(&anchor), namespaces)?),
        }
    }
    (!out.is_empty()).then_some(out)
}

/// 直接写在 `@scope` 里的声明对应的选择器。
pub(super) fn bare_declarations_selector() -> Vec<Complex> {
    where_scope()
}

/// 元素 `el` 在作用域 `sid` 下的全部作用域根，近者在前。
fn roots(dom: &DomTree, scopes: &[ScopeRule], sid: usize, el: NodeId, quirks: bool) -> Vec<NodeId> {
    let rule = &scopes[sid];
    let mut out = Vec::new();
    let mut cur = Some(el);
    while let Some(a) = cur {
        if is_root_for(dom, scopes, rule, a, quirks) && !excluded(dom, rule, el, a, quirks) {
            out.push(a);
        }
        cur = dom.parent_element(a);
    }
    out
}

/// `a` 能否作为 `rule` 的作用域根（含外层作用域约束）。
fn is_root_for(
    dom: &DomTree,
    scopes: &[ScopeRule],
    rule: &ScopeRule,
    a: NodeId,
    quirks: bool,
) -> bool {
    let outer: Vec<Option<NodeId>> = match rule.parent {
        Some(p) => roots(dom, scopes, p, a, quirks)
            .into_iter()
            .map(Some)
            .collect(),
        None => vec![None],
    };
    outer.into_iter().any(|outer_root| match &rule.start {
        ScopeStart::Implicit(owner) => Some(a) == owner.or_else(|| dom.document_element()),
        ScopeStart::Selectors(list) => {
            let env = MatchEnv {
                scope: outer_root,
                quirks,
            };
            list.iter().any(|s| matches_selector(dom, a, s, &env))
        }
    })
}

/// `el` 是否被根 `a` 的终点排除：从 `el` 到 `a` 的路径上（含 `el`）有元素匹配终点。
/// 终点选择器不提到 `:scope` 时隐式是根的后代，根本身不参与。
fn excluded(dom: &DomTree, rule: &ScopeRule, el: NodeId, a: NodeId, quirks: bool) -> bool {
    let Some(end) = &rule.end else {
        return false;
    };
    let env = MatchEnv {
        scope: Some(a),
        quirks,
    };
    let mut cur = Some(el);
    while let Some(n) = cur {
        let hit = end
            .iter()
            .any(|s| (n != a || mentions_scope(s)) && matches_selector(dom, n, s, &env));
        if hit {
            return true;
        }
        if n == a {
            break;
        }
        cur = dom.parent_element(n);
    }
    false
}

/// 作用域规则匹配：返回最近的、能让选择器命中的作用域根到元素的代数（作用域接近度）。
pub(super) fn match_scoped(
    dom: &DomTree,
    scopes: &[ScopeRule],
    sid: usize,
    el: NodeId,
    sel: &Complex,
    quirks: bool,
) -> Option<u32> {
    for root in roots(dom, scopes, sid, el, quirks) {
        let env = MatchEnv {
            scope: Some(root),
            quirks,
        };
        if matches_selector(dom, el, sel, &env) {
            let mut hops = 0u32;
            let mut cur = el;
            while cur != root {
                match dom.parent_element(cur) {
                    Some(p) => cur = p,
                    None => break,
                }
                hops += 1;
            }
            return Some(hops);
        }
    }
    None
}
