//! 动画级联依赖可匹配的树和按当前条件激活的规则。布局快照还包含滚动偏移，
//! 不能用它判断样式是否变化。这里保存有边界的精确输入，超出预算则正常级联。
use super::{CompiledRule, CssRule, NodeId, NodeKind, ScriptDom};
use crate::LayoutProvider;

const MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
struct Key(Vec<u8>);

impl Key {
    fn append(&mut self, data: &[u8]) -> Option<()> {
        if data.len() > MAX_BYTES - self.0.len() {
            return None;
        }
        self.0.extend_from_slice(data);
        Some(())
    }

    fn count(&mut self, n: usize) -> Option<()> {
        self.append(&n.to_ne_bytes())
    }

    fn text(&mut self, s: &str) -> Option<()> {
        self.count(s.len())?;
        self.append(s.as_bytes())
    }

    fn node(&mut self, dom: &ScriptDom, id: NodeId) -> Option<()> {
        let node = &dom.nodes[id];
        // 先序和子节点数共同确定树。元素即使是用同样的标记重建，也需要独立句柄。
        self.count(node.children.len())?;
        self.append(&node.kind.node_type().to_ne_bytes())?;
        match &node.kind {
            NodeKind::Element { tag, attrs } => {
                self.append(&dom.handle_of(id).to_ne_bytes())?;
                self.append(&[u8::from(dom.disabled_styles.contains(&id))])?;
                self.text(tag)?;
                self.count(attrs.len())?;
                for (k, v) in attrs.iter() {
                    self.text(k)?;
                    self.text(v)?;
                }
                // CSSOM 中待替换的简写和拆开的长属性可能序列化成同一个 style。
                if let Some(groups) = dom.inline_groups(id) {
                    self.count(groups.len() + 1)?;
                    for g in groups {
                        self.count(g.index)?;
                        self.text(&g.name)?;
                        self.text(&g.value)?;
                        self.append(&[u8::from(g.important), u8::from(g.pending)])?;
                    }
                } else {
                    self.count(0)?;
                }
                Some(())
            }
            NodeKind::Text(t) => self.text(t),
            NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Comment(_) => Some(()),
        }
    }

    fn tree(dom: &ScriptDom) -> Option<Self> {
        let mut key = Self::default();
        let mut fits = true;
        dom.walk_polled(dom.document, true, &mut |id| {
            fits = key.node(dom, id).is_some();
            fits
        })
        .ok()?;
        fits.then_some(key)
    }

    fn rules(&mut self, rules: &[CssRule]) -> Option<()> {
        for rule in rules {
            self.text(&rule.selector)?;
            self.count(rule.decls.len())?;
            for (name, value, important) in &rule.decls {
                self.text(name)?;
                self.text(value)?;
                self.append(&[u8::from(*important)])?;
            }
        }
        Some(())
    }
}

#[derive(Debug, Default)]
pub(crate) struct Inputs {
    saved: Option<(usize, Key)>,
    recheck: bool,
}

impl Inputs {
    pub(crate) fn invalidate_conditions(&mut self, sampling: bool) {
        // 中断已有过渡时，实际插值还依赖新的布局环境，仍要逐项取样。
        if sampling {
            self.saved = None;
        }
        self.recheck = true;
    }

    pub(crate) fn changed(
        &mut self,
        dom: &ScriptDom,
        provider: Option<&dyn LayoutProvider>,
    ) -> Option<Vec<CompiledRule>> {
        let tree = Key::tree(dom);
        let recheck = std::mem::take(&mut self.recheck);
        if !recheck
            && self
                .saved
                .as_ref()
                .zip(tree.as_ref())
                .is_some_and(|((n, last), now)| last.0[..*n] == now.0)
        {
            return None;
        }

        // 用同一遍解析判断 style[media]、嵌套 @media 和 @supports。
        // 条件相同才允许跳过级联，变化时把本次规则直接交给选择器编译器。
        let raw = dom.collect_inline_css_rules(provider);
        let key = tree.and_then(|mut key| {
            let n = key.0.len();
            key.rules(&raw)?;
            Some((n, key))
        });
        if key.is_some() && self.saved == key {
            return None;
        }
        self.saved = key;
        Some(ScriptDom::compile_rules(raw))
    }
}
