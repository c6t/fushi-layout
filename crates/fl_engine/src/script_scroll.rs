//! 脚本布局把滚动规则和内嵌窗口尺寸绑定到同一份快照。中间索引只持有影响滚动的样式。
use crate::dom::DomTree;
use crate::scroll_context::{body, propagates, Rule};
use crate::style::ComputedStyle;
use fl_script::scroll_view::{client_box, Context};
use fl_script::LayoutSnapshot;
use std::collections::{BTreeMap, HashMap};

pub(crate) struct Feedback<'a> {
    pub frames: Option<&'a mut HashMap<String, [f64; 2]>>,
    pub rules: &'a mut BTreeMap<String, Rule>,
    pub paths: &'a mut HashMap<crate::dom::NodeId, String>,
    pub hit_map: &'a std::cell::Cell<crate::transform3d::HitMap>,
}

pub(crate) fn capture(
    rules: &mut BTreeMap<String, Rule>,
    paths: &mut HashMap<crate::dom::NodeId, String>,
    dom: &DomTree,
    styles: &BTreeMap<crate::dom::NodeId, ComputedStyle>,
) {
    let Some(root) = dom.document_element() else {
        return;
    };
    let Some(style) = styles.get(&root) else {
        return;
    };
    let body = body(dom, root);
    let propagate = propagates(style);
    for (path, id) in super::element_paths(dom) {
        let Some(style) = styles.get(&id) else {
            continue;
        };
        if let Some(rule) = Rule::new(style, id == root, body == Some(id) && propagate) {
            rules.insert(path.clone(), rule);
        }
        paths.insert(id, path);
    }
}

pub(crate) fn resolve(snapshot: &LayoutSnapshot, rules: BTreeMap<String, Rule>) -> Context {
    let mut context = Context::default();
    let mut planes = crate::scroll_context::Planes::default();
    for (path, rule) in rules {
        if path.is_empty() {
            context.viewport = rule.viewport(
                snapshot.viewport,
                snapshot.viewport_scroll,
                snapshot.viewport_scroll_range,
            );
        }
        let Some(item) = snapshot.elements.get(&path).filter(|e| e.has_box) else {
            continue;
        };
        rule.transform(
            &mut planes,
            &path,
            item.layout_box.unwrap_or(item.border_box),
        );
        let element = rule.resolve(|| {
            let rect = client_box(
                item.layout_box.unwrap_or(item.border_box),
                item.border,
                item.scrollbar,
            );
            Some((rect, item.scroll_offset, item.scroll_range))
        });
        context.elements.insert(path, element);
    }
    planes.bind(&mut context);
    context
}
