//! 一次样式变更事件内复用不可变的级联结果。每个节点独立跑选择器，
//! 不能由标签和命中规则决定的行内样式、祖先变量与显式继承走逐元素计算。
use super::{change::Plan, css_animations, is_timing_property, CssAnimation};
use crate::dom::{CompiledRule, NodeId, ScriptDom};
use crate::selector::{MatchContext, Specificity};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

type Values = BTreeMap<String, String>;
type Key<'a> = (&'a str, Vec<(usize, Specificity)>);

#[derive(Default)]
pub(super) struct Style {
    pub(super) values: Rc<Values>,
    pub(super) anims: Vec<CssAnimation>,
    pub(super) plan: Plan,
    pub(super) hidden: bool,
}

impl Style {
    fn new(mut values: Values, keyframes: &HashSet<String>) -> Rc<Self> {
        let hidden = values
            .get("display")
            .is_some_and(|d| d.eq_ignore_ascii_case("none"));
        let plan = Plan::new(&values);
        let anims = if keyframes.is_empty() {
            Vec::new()
        } else {
            css_animations(&values)
                .into_iter()
                .filter(|a| keyframes.contains(&a.name))
                .collect()
        };
        values.retain(|k, _| !is_timing_property(k));
        crate::shorthand::resolve_current_color(&mut values);
        Rc::new(Self {
            values: Rc::new(values),
            anims,
            plan,
            hidden,
        })
    }
}

// 只限制一次遍历额外保留的条目、命中索引和样式文本。任一预算用尽后
// 仍按相同的匹配、级联和过渡流程处理剩下的所有元素。
const MAX_ENTRIES: usize = 256;
const MAX_MATCHES: usize = 4096;
const MAX_BYTES: usize = 512 * 1024;

pub(super) struct Styles<'a> {
    dom: &'a ScriptDom,
    rules: &'a [CompiledRule],
    keyframes: &'a HashSet<String>,
    cx: MatchContext,
    entries: BTreeMap<Key<'a>, Rc<Style>>,
    empty: Rc<Style>,
    remaining: usize,
    bytes: usize,
}

impl<'a> Styles<'a> {
    pub(super) fn new(
        dom: &'a ScriptDom,
        rules: &'a [CompiledRule],
        keyframes: &'a HashSet<String>,
    ) -> Self {
        Self {
            dom,
            rules,
            keyframes,
            cx: MatchContext::new(),
            entries: BTreeMap::new(),
            empty: Rc::default(),
            remaining: MAX_MATCHES,
            bytes: MAX_BYTES,
        }
    }

    pub(super) fn element(&mut self, id: NodeId, parent_hidden: bool) -> Rc<Style> {
        if parent_hidden {
            return Rc::clone(&self.empty);
        }
        if self.dom.attr(id, "style").is_some() || self.rules.len() > MAX_MATCHES {
            return Style::new(
                self.dom
                    .computed_style_with(id, self.rules, &mut self.cx, true),
                self.keyframes,
            );
        }
        let tag = self.dom.tag_name(id).unwrap_or("");
        let matched: Vec<_> = self
            .dom
            .matching_rules(id, self.rules, &mut self.cx)
            .collect();
        let key = (tag, matched);
        if let Some(entry) = self.entries.get(&key) {
            return Rc::clone(entry);
        }
        let (values, independent) =
            self.dom
                .style_for_matches(id, self.rules, &mut self.cx, &key.1);
        let cost: usize = values.iter().map(|(k, v)| k.len() + v.len()).sum();
        let style = Style::new(values, self.keyframes);
        if independent
            && self.entries.len() < MAX_ENTRIES
            && self.remaining >= key.1.len()
            && self.bytes >= cost
        {
            self.remaining -= key.1.len();
            self.bytes -= cost;
            self.entries.insert(key, Rc::clone(&style));
        }
        style
    }
}
