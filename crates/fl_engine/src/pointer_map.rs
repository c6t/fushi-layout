//! 从同一份绘制顺序和局部逆矩阵导出宿主的指针策略。只发送几何和行为，
//! 不携带节点号、样式原文、链接目标或框架来源。
use super::{
    projective_inverse, projective_is_identity, projective_mul, HitMap, HitRegion, Projective,
};
use crate::{
    dom::{DomTree, NodeId},
    fragments::Rect,
    inline_svg::input::Mask,
    style::{pointer_input::Touch, ComputedStyle, Display, TableRole},
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
struct Pan {
    parent: Option<usize>,
    action: Touch,
    inverse: Projective,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Scope {
    pan: Option<usize>,
    no_zoom: bool,
    active: bool,
    drag: bool,
    link: bool,
}

#[derive(Debug, Clone, Copy)]
struct Policy {
    scope: Scope,
    cursor: &'static str,
    no_callout: bool,
    highlight: Option<[u8; 4]>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Pointers {
    pan: Vec<Pan>,
    by_node: BTreeMap<NodeId, Policy>,
}

/// Pointer Events §8.3。非替换行内盒和表格行、列及其分组不参与手势限制。
fn applies(s: &ComputedStyle, tag: Option<&str>) -> bool {
    if matches!(s.display, Display::None | Display::Contents) {
        return false;
    }
    if !s.table.blockified
        && matches!(
            s.table.role,
            TableRole::Group
                | TableRole::Header
                | TableRole::Footer
                | TableRole::Row
                | TableRole::Column
                | TableRole::ColumnGroup
        )
    {
        return false;
    }
    s.display != Display::Inline
        || crate::images::is_replaced(tag)
        || matches!(tag, Some("input" | "button" | "select" | "textarea"))
}

impl Scope {
    fn enter(&mut self, dom: &DomTree, id: NodeId, s: &ComputedStyle) {
        let tag = dom.tag_name(id);
        let link = matches!(tag, Some("a" | "area")) && dom.attr(id, "href").is_some();
        self.link |= link;
        self.active |=
            link || matches!(
                tag,
                Some("button" | "select" | "textarea" | "input" | "summary" | "label")
            ) || dom.attr(id, "onclick").is_some()
                || s.input().cursor == "pointer";
        // HTML Drag and Drop：先找命中点向上的可拖拽源。none 只排除本元素。
        self.drag |= match s.input().drag {
            "none" => false,
            "element" => true,
            _ => match dom.attr(id, "draggable") {
                Some(v) if v.eq_ignore_ascii_case("true") => true,
                Some(v) if v.eq_ignore_ascii_case("false") => false,
                _ => link || tag == Some("img"),
            },
        };
    }

    fn policy(self, s: &ComputedStyle) -> Option<Policy> {
        let input = s.input();
        let cursor = match input.cursor {
            "auto" if self.link => "pointer",
            keyword => keyword,
        };
        let highlight = self
            .active
            .then(|| s.tap_highlight().unwrap_or([0, 0, 0, 46]));
        if cursor == "auto" && input.callout && self == Self::default() {
            return None;
        }
        Some(Policy {
            scope: self,
            cursor,
            no_callout: !input.callout,
            highlight,
        })
    }
}

impl Pointers {
    // 每条约束只存一次，后代引用父链。几何包括 pointer-events:none 的祖先，
    // 其子元素可以恢复命中。跨过滚动容器只重置平移链，不丢失祖先的缩放限制。
    fn restrict(
        &mut self,
        scope: &mut Scope,
        s: &ComputedStyle,
        transform: &Projective,
        [x_scale, y_scale]: [f64; 2],
    ) {
        if s.overflow_x.scrollable() || s.overflow_y.scrollable() {
            scope.pan = None;
        }
        let action = s.input().touch;
        let Touch::Limits { x, y, zoom } = action else {
            return;
        };
        scope.no_zoom |= !zoom;
        if (x, y) == (Some("pan-x"), Some("pan-y")) {
            return;
        }
        // 轴对齐缩放已经写入布局矩形，须补回局部轴。手势使用两点之差，
        // 与局部轴原点无关。仅保留符号会使非等比缩放后的起始方向判错。
        let matrix = projective_mul(transform, &[x_scale, 0., 0., 0., y_scale, 0., 0., 0., 1.]);
        if let Some(inverse) = projective_inverse(&matrix) {
            self.pan.push(Pan {
                parent: scope.pan,
                action,
                inverse,
            });
            scope.pan = Some(self.pan.len() - 1);
        }
    }

    pub(super) fn translate(&mut self, back: &Projective) {
        for entry in &mut self.pan {
            entry.inverse = projective_mul(&entry.inverse, back);
        }
    }
}

impl Pointers {
    /// 几何遍历是先序。父元素没有策略只可能是默认作用域，无须再遍历 DOM 或复制祖先链。
    pub(crate) fn record(
        &mut self,
        dom: &DomTree,
        id: NodeId,
        style: &ComputedStyle,
        plane: &Projective,
        scale: [f64; 2],
    ) {
        let mut scope = dom
            .node(id)
            .parent
            .and_then(|p| self.by_node.get(&p))
            .map(|policy| policy.scope)
            .unwrap_or_default();
        scope.enter(dom, id, style);
        if applies(style, dom.tag_name(id)) {
            self.restrict(&mut scope, style, plane, scale);
        }
        if let Some(policy) = scope.policy(style) {
            self.by_node.insert(id, policy);
        }
    }
}

impl HitMap {
    /// 返回可选的指针命中层。宿主必须用本次导航的授权表逐层核对窗口树序。
    pub fn pointer_layer(&self, allow: impl Fn(&[usize]) -> bool) -> Option<Value> {
        self.layer(&allow, &mut Vec::new())
    }

    fn layer(&self, allow: &dyn Fn(&[usize]) -> bool, route: &mut Vec<usize>) -> Option<Value> {
        let mut areas = Vec::new();
        let mut masks = PointerMasks::default();
        let mut vectors = VectorTable::default();
        for region in &self.regions {
            let style = self.pointers.by_node.get(&region.node);
            let frame = region.frame_layer(allow, route);
            // 第一条有效样式之前的默认行为无须重复。后画的普通盒仍然能挡住下层。
            if areas.is_empty()
                && style.is_none()
                && frame.as_ref().is_none_or(|f| f.get("layer").is_none())
            {
                continue;
            }
            let mut area = region.pointer_geometry();
            if !masks.write(self, region.node, &mut area) {
                continue;
            }
            if let Some(mask) = region.vector.as_ref() {
                area["vector"] = json!(vectors.write(mask));
            }
            if let Some(policy) = style {
                policy.write(&mut area);
            }
            if let Some(frame) = frame {
                area["frame"] = frame;
            }
            areas.push(area);
        }
        if areas.is_empty() {
            return None;
        }
        let axes: Vec<_> = self
            .pointers
            .pan
            .iter()
            .map(|entry| {
                let mut rule = json!({"action":entry.action.css()});
                write_inverse(&mut rule, &entry.inverse);
                if let Some(parent) = entry.parent {
                    rule["parent"] = json!(parent)
                }
                rule
            })
            .collect();
        let mut layer = json!({});
        layer["areas"] = Value::Array(areas);
        layer["axes"] = Value::Array(axes);
        if !vectors.entries.is_empty() {
            layer["vectors"] = Value::Array(vectors.entries);
        }
        if !masks.groups.is_empty() {
            layer["masks"] = Value::Array(masks.groups);
        }
        Some(layer)
    }
}

// 每个图形的局部平面由区域给出，只有轮廓和祖先裁剪进入共享表。
// 先写子项，再按引用顺序写集合运算。内存地址只用于本次去重，不进入协议。
#[derive(Default)]
struct VectorTable {
    ids: BTreeMap<*const Mask, usize>,
    entries: Vec<Value>,
}

impl VectorTable {
    fn write(&mut self, mask: &std::sync::Arc<Mask>) -> usize {
        let key = std::sync::Arc::as_ptr(mask);
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let item = match mask.as_ref() {
            Mask::Path { rule, verbs, .. } => json!({"fill_rule":rule,"path":verbs}),
            Mask::Box { rect, inverse } => json!({"bounds":rect,"inverse":inverse}),
            Mask::Union(shapes) => {
                let children: Vec<_> = shapes.iter().map(|v| self.write(v)).collect();
                json!({"union":children})
            }
            Mask::Intersection(a, b) => {
                let indices = [self.write(a), self.write(b)];
                json!({"intersection":indices})
            }
        };
        let id = self.entries.len();
        self.ids.insert(key, id);
        self.entries.push(item);
        id
    }
}

/// 共用光标定位、选区及绘制的裁剪链。相邻命中区域（包括一行内盒的多个
/// 片段）通常落在同一链内，不能为每块区域反复传送路径与祖先变换。
#[derive(Default)]
struct PointerMasks {
    groups: Vec<Value>,
    previous: Option<(NodeId, usize)>,
}
impl PointerMasks {
    fn write(&mut self, map: &HitMap, node: NodeId, area: &mut Value) -> bool {
        if !map.needs_text_groups(node) {
            return true;
        }
        if let Some((_, index)) = self
            .previous
            .filter(|(id, _)| map.same_text_group(*id, node))
        {
            area["mask"] = json!(index);
            return true;
        }
        // 不可逆的祖先平面也不能在宿主命中。
        let Some(commands) = map.text_groups(node) else {
            return false;
        };
        if !commands.is_empty() {
            let index = self.groups.len();
            self.groups.push(json!(commands));
            self.previous = Some((node, index));
            area["mask"] = json!(index);
        }
        true
    }
}

impl Policy {
    fn write(&self, area: &mut Value) {
        if self.cursor != "auto" {
            area["cursor"] = json!(self.cursor);
        }
        if self.no_callout {
            area["callout"] = json!(false);
        }
        if self.scope.drag {
            area["drag"] = json!(true);
        }
        if self.scope.no_zoom {
            area["zoom"] = json!(false);
        }
        if let Some(index) = self.scope.pan {
            area["pan"] = json!(index);
        }
        if let Some(color) = self.highlight {
            area["highlight"] = json!(color);
        }
    }
}

fn write_inverse(object: &mut Value, inverse: &Projective) {
    if !projective_is_identity(inverse) {
        object["inverse"] = json!(inverse);
    }
}
fn geometry(rect: &Rect, inverse: &Projective) -> Value {
    let mut object = json!({"rect":[rect.x,rect.y,rect.width,rect.height]});
    write_inverse(&mut object, inverse);
    object
}

impl HitRegion {
    fn pointer_geometry(&self) -> Value {
        let mut area = geometry(&self.rect, &self.inverse);
        if !self.clips.is_empty() {
            area["clips"] = Value::Array(
                self.clips
                    .iter()
                    .map(|(inv, rect)| geometry(rect, inv))
                    .collect(),
            );
        }
        area
    }

    fn frame_layer(
        &self,
        allow: &dyn Fn(&[usize]) -> bool,
        route: &mut Vec<usize>,
    ) -> Option<Value> {
        let (place, child) = self.child.as_deref()?;
        let inverse = place.inverse?;
        route.push(child.ordinal);
        let frame = allow(route).then(|| {
            let mut result = json!({"viewport":place.viewport,"radii":place.radii});
            write_inverse(&mut result, &inverse);
            if let Some(layer) = child.layout.hit_map.layer(allow, route) {
                result["layer"] = layer;
            }
            result
        });
        route.pop();
        frame
    }
}
