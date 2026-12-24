//! 脚本布局把滚动规则和内嵌窗口尺寸绑定到同一份快照。中间索引只持有影响滚动的样式。
use crate::dom::DomTree;
use crate::scroll_context::{body, propagates, Rule};
use crate::style::ComputedStyle;
use fl_script::scroll_view::{client_box, Context};
use fl_script::LayoutSnapshot;
use std::collections::{BTreeMap, HashMap};

/// 与命中图同代的源元素索引。在样式仍可读时采集，不依赖转储结构。
#[derive(Default)]
pub(crate) struct Paths {
    pub nodes: HashMap<crate::dom::NodeId, String>,
    pub anchors: HashMap<String, String>,
    pub axes: crate::scroll_context::ViewportAxes,
}

pub(crate) struct Feedback<'a> {
    pub frames: Option<&'a mut HashMap<String, [f64; 2]>>,
    pub rules: &'a mut BTreeMap<String, Rule>,
    pub paths: &'a mut Paths,
    pub hit_map: &'a std::cell::Cell<crate::transform3d::HitMap>,
}

pub(crate) fn capture(
    rules: &mut BTreeMap<String, Rule>,
    paths: &mut Paths,
    dom: &DomTree,
    styles: &BTreeMap<crate::dom::NodeId, ComputedStyle>,
) {
    let Some(root) = dom.document_element() else {
        return;
    };
    let Some(style) = styles.get(&root) else {
        return;
    };
    let (mode, _) = crate::layout::principal_writing_mode(dom, styles, root);
    paths.axes = crate::scroll_context::ViewportAxes::new(dom, styles, mode);
    let body = body(dom, root);
    let propagate = propagates(style);
    for (path, id) in super::element_paths(dom) {
        let Some(style) = styles.get(&id) else {
            continue;
        };
        if let Some(rule) = Rule::new(style, id == root, body == Some(id) && propagate) {
            rules.insert(path.clone(), rule);
        }
        if let Some(key) = anchor_properties(style) {
            paths.anchors.insert(path.clone(), key);
        }
        paths.nodes.insert(id, path);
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

/// CSS Scroll Anchoring 1 §2.2.2。CSSOM 将 auto 宽高解析为像素，静态元素的
/// inset 解析为 auto，百分比变换解析为矩阵。保留会在这些步骤中丢失的计算值。
/// 只在进程内比较相邻两帧。其余属性直接使用快照里的值。
fn anchor_properties(s: &ComputedStyle) -> Option<String> {
    use crate::style::LengthOrAuto;
    let functions = s
        .transform3d
        .as_ref()
        .map(|t| t.functions.as_slice())
        .unwrap_or_default();
    if s.width == LengthOrAuto::Auto
        && s.height == LengthOrAuto::Auto
        && s.width_keyword.is_none()
        && s.inset.iter().all(Option::is_none)
        && s.transforms.is_empty()
        && functions.is_empty()
        && s.rotated_surface.is_none()
    {
        return None;
    }
    Some(format!(
        "{:?}",
        (
            s.width,
            s.width_keyword,
            s.height,
            &s.inset,
            &s.transforms,
            functions,
            &s.rotated_surface
        )
    ))
}
