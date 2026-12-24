//! CSS Lists §4：按照文档树顺序作用于同胞，子树新建的计数器不泄漏到上层。
use super::quotes::{QuoteDepth, QuoteKind, Quotes};
use super::{generated, ComputedStyle, Display, DomTree, NodeId, Pseudo};
use crate::counter_style::CounterStyleMap;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub(super) struct Counters {
    reset: Vec<(String, i32)>,
    increment: Vec<(String, i32)>,
    set: Vec<(String, i32)>,
}

fn parse(value: &str, default: i32) -> Option<Vec<(String, i32)>> {
    let mut entries = Vec::new();
    if value.eq_ignore_ascii_case("none") {
        return Some(entries);
    }
    let mut it = value.split_ascii_whitespace().peekable();
    while let Some(name) = it.next() {
        // reversed() 需要 CSSCounterResetReversed（Chromium 稳定版未开启），按无效处理。
        if name.eq_ignore_ascii_case("none")
            || name.parse::<i32>().is_ok()
            || !crate::counter_style::is_custom_ident(name)
        {
            return None;
        }
        let amount = if let Some(v) = it.peek().and_then(|n| n.parse::<i32>().ok()) {
            it.next();
            v
        } else {
            default
        };
        entries.push((name.to_owned(), amount));
    }
    Some(entries)
}

pub(super) fn apply(style: &mut ComputedStyle, key: &str, value: &str) -> bool {
    let (field, default) = match key {
        "counter-reset" => (&mut style.counters.reset, 0),
        "counter-increment" => (&mut style.counters.increment, 1),
        "counter-set" => (&mut style.counters.set, 0),
        _ => return false,
    };
    if let Some(list) = parse(value, default) {
        *field = list;
    }
    true
}

impl Counters {
    /// `list-item` 计数器的指令：(是否 reset, counter-set 值, counter-increment 合计)。
    /// 同名多次出现时 set 取最后一个、increment 累加（Blink `CounterDirectives`）。
    pub(super) fn list_item(&self) -> (bool, Option<i32>, Option<i32>) {
        let reset = self.reset.iter().any(|(k, _)| k == "list-item");
        let set = self
            .set
            .iter()
            .rev()
            .find(|(k, _)| k == "list-item")
            .map(|(_, v)| *v);
        let increment = self
            .increment
            .iter()
            .filter(|(k, _)| k == "list-item")
            .map(|(_, v)| *v)
            .reduce(i32::saturating_add);
        (reset, set, increment)
    }
}

/// 一层作用域：某元素的子级（及其后续同胞）可见的计数器。
type Scope = BTreeMap<String, i32>;

/// CSS Lists 3 §4.5：先 counter-reset，再 counter-increment，最后 counter-set。
/// reset 在当前同胞层实例化新计数器；increment / set 找不到同名计数器时也在当前层实例化。
fn update(stack: &mut [Scope], ops: &Counters) {
    for (k, v) in &ops.reset {
        if let Some(top) = stack.last_mut() {
            top.insert(k.clone(), *v);
        }
    }
    for (entries, inc) in [(&ops.increment, true), (&ops.set, false)] {
        for (name, n) in entries {
            let i = stack
                .iter()
                .rposition(|s| s.contains_key(name))
                .unwrap_or(stack.len() - 1);
            let val = stack[i].entry(name.clone()).or_insert(0);
            *val = if inc { val.saturating_add(*n) } else { *n };
        }
    }
}

/// 遍历时的求值环境：计数器作用域栈、引号深度与计数器样式表。
struct Env<'a> {
    stack: &'a [Scope],
    depth: &'a mut QuoteDepth,
    map: &'a CounterStyleMap,
    quotes: &'a Quotes,
    vertical: bool,
    lang: Option<&'a str>,
}

impl Env<'_> {
    fn format(&self, style: &str, value: i32) -> String {
        if style == "none" {
            return String::new();
        }
        self.map.representation(style, value)
    }
}

impl generated::Resolver for Env<'_> {
    /// 最内层同名计数器；不存在时按 0（CSS Lists 3 §4.6：仿佛在该元素上 reset 为 0）。
    fn counter(&mut self, name: &str, style: &str) -> String {
        let value = self
            .stack
            .iter()
            .rev()
            .find_map(|s| s.get(name))
            .copied()
            .unwrap_or(0);
        self.format(style, value)
    }

    /// 由外到内列出全部同名计数器（每层作用域至多一个）。
    fn counters(&mut self, name: &str, sep: &str, style: &str) -> String {
        let values: Vec<i32> = self
            .stack
            .iter()
            .filter_map(|s| s.get(name))
            .copied()
            .collect();
        let values = if values.is_empty() { vec![0] } else { values };
        values
            .iter()
            .map(|&v| self.format(style, v))
            .collect::<Vec<_>>()
            .join(sep)
    }

    fn quote(&mut self, kind: QuoteKind) -> String {
        self.depth.emit(kind, self.quotes, self.lang, self.vertical)
    }
}

pub(super) fn resolve(
    dom: &DomTree,
    root: NodeId,
    styles: &mut BTreeMap<NodeId, ComputedStyle>,
    map: &CounterStyleMap,
) {
    struct Walk<'a> {
        dom: &'a DomTree,
        map: &'a CounterStyleMap,
        depth: QuoteDepth,
    }
    fn visit(
        w: &mut Walk<'_>,
        id: NodeId,
        styles: &mut BTreeMap<NodeId, ComputedStyle>,
        stack: &mut Vec<Scope>,
    ) {
        let Some(style) = styles.get_mut(&id) else {
            return;
        };
        if style.display == Display::None {
            return;
        }
        update(stack, &style.counters);
        let mut generated = std::mem::take(&mut style.generated);
        let mut children = Scope::new();
        if style.display == Display::ListItem {
            // 列表项的 list-item 计数器取 Blink `ListItemOrdinal` 的值，::marker 与子级的
            // counter(list-item) 都能引用。
            children.insert("list-item".to_owned(), style.marker_ordinal);
        }
        stack.push(children);
        let lang = w.dom.effective_lang(id);
        for current in [Pseudo::Marker, Pseudo::Before, Pseudo::After] {
            if current == Pseudo::After {
                for &child in &w.dom.node(id).children {
                    visit(w, child, styles, stack);
                }
            }
            for (kind, output, child_style) in &mut generated {
                if *kind != current || child_style.display == Display::None {
                    continue;
                }
                update(stack, &child_style.counters);
                if let Some(raw) = child_style.counter_content.take() {
                    let mut env = Env {
                        stack: stack.as_slice(),
                        depth: &mut w.depth,
                        map: w.map,
                        quotes: &child_style.quotes,
                        vertical: super::quotes::vertical(child_style),
                        lang: lang.as_deref(),
                    };
                    *output = generated::text(&raw, w.dom, id, &mut env).unwrap_or_default();
                }
            }
        }
        stack.pop();
        let style = styles.get_mut(&id).unwrap();
        style.generated = generated;
        // Blink `CountersAttachmentContext::LeaveObject` → `RemoveCounterIfAncestorExists`
        // （CSSListCounterAccounting 未开启时的祖先优先继承）：离开 reset 的元素时，若外层
        // 作用域已有同名计数器（由祖先或祖先的前置同胞建立），后续同胞继承外层那个，
        // 本元素建立的计数器只对自身与后代可见。
        if let Some((top, outer)) = stack.split_last_mut() {
            for (name, _) in &style.counters.reset {
                if outer.iter().any(|scope| scope.contains_key(name)) {
                    top.remove(name);
                }
            }
        }
    }
    let mut walk = Walk {
        dom,
        map,
        depth: QuoteDepth::default(),
    };
    visit(&mut walk, root, styles, &mut vec![Scope::new()]);
}
