//! 从同一次级联和几何构造滚动索引。脚本和书签使用相同的包含块、滚动原点与边距。
//! 只保留影响定位的祖先和目标，不随章节长期持有完整计算样式。
use crate::dom::{DomTree, NodeId};
use crate::layout::{scroll_offset::scroll_origin, LayoutOutput};
use crate::style::{scroll_style::Insets, ComputedStyle, Display, Position};
use fl_script::scroll_view::{client_box, Attachment, Context, Element, Offset, Port};
use fl_script::LayoutRect;
use std::collections::{BTreeMap, HashMap};

#[path = "scroll_plane.rs"]
mod scroll_plane;
pub(crate) use scroll_plane::Planes;

pub(crate) struct Rule {
    transform: Option<scroll_plane::Transform>,
    attachment: Attachment,
    contains_fixed: bool,
    axes: Option<Port>,
    insets: Option<Box<Insets>>,
}

impl Rule {
    pub(crate) fn new(s: &ComputedStyle, root: bool, propagated: bool) -> Option<Self> {
        if matches!(s.display, Display::Contents | Display::None) {
            return None;
        }
        let attachment = match s.position {
            Position::Fixed => Attachment::Fixed,
            Position::Absolute => Attachment::Absolute,
            _ if s.contains_absolute() => Attachment::ContainingBlock,
            _ => Attachment::Flow,
        };
        let paint = s.contains_paint();
        let clip = [s.overflow_x.clips() || paint, s.overflow_y.clips() || paint];
        let nested = !root && !propagated && clip.contains(&true);
        let insets = &s.overflow_ext.scroll_insets;
        if !root && attachment == Attachment::Flow && !nested && insets.is_none() {
            return None;
        }
        let axes = nested.then(|| {
            let origin = scroll_origin(s.writing_mode, s.direction);
            Port {
                vertical: s.writing_mode.is_vertical(),
                reverse: [origin.x_end, origin.y_end],
                clip,
                scrollable: s.overflow_x.scrollable() || s.overflow_y.scrollable(),
                ..Default::default()
            }
        });
        Some(Self {
            transform: scroll_plane::Transform::from_style(s),
            attachment,
            contains_fixed: s.contains_fixed_at(root),
            axes,
            insets: insets.clone(),
        })
    }

    pub(crate) fn transform(&self, planes: &mut Planes, path: &str, border: LayoutRect) {
        if let Some(t) = &self.transform {
            planes.record(path, t, border);
        }
    }

    fn padding(&self, rect: LayoutRect) -> [f64; 4] {
        self.insets
            .as_deref()
            .map_or([0.; 4], |s| s.used_padding([rect.width, rect.height]))
    }

    /// 百分比以内边框扣除滚动条后的客户区为基准。
    pub(crate) fn resolve(
        &self,
        client: impl FnOnce() -> Option<(LayoutRect, Offset, [[f64; 2]; 2])>,
    ) -> Element {
        let port = self.axes.and_then(|axes| {
            let (rect, offset, range) = client()?;
            Some(Port {
                rect,
                offset,
                range,
                padding: self.padding(rect),
                ..axes
            })
        });
        Element {
            margin: self.insets.as_deref().map_or([0.; 4], |i| i.margin),
            attachment: self.attachment,
            contains_fixed: self.contains_fixed,
            port,
        }
    }

    pub(crate) fn viewport(&self, size: [f64; 2], offset: Offset, range: [[f64; 2]; 2]) -> Port {
        let rect = LayoutRect {
            x: 0.,
            y: 0.,
            width: size[0],
            height: size[1],
        };
        Port {
            rect,
            padding: self.padding(rect),
            offset,
            range,
            clip: [true; 2],
            scrollable: true,
            ..Default::default()
        }
    }
}

pub(crate) fn body(dom: &DomTree, root: NodeId) -> Option<NodeId> {
    dom.node(root)
        .children
        .iter()
        .copied()
        .find(|&id| dom.tag_name(id) == Some("body"))
}

pub(crate) fn propagates(s: &ComputedStyle) -> bool {
    !s.overflow_x.clips() && !s.overflow_y.clips()
}

/// 书签与脚本必须使用同一套书写方向和物理滚动原点。
#[derive(Default)]
pub(crate) struct ViewportAxes {
    vertical: bool,
    reverse: [bool; 2],
}

impl ViewportAxes {
    pub(crate) fn new(
        dom: &DomTree,
        styles: &BTreeMap<NodeId, ComputedStyle>,
        mode: crate::style::WritingMode,
    ) -> Self {
        let root = dom.document_element();
        let direction = root
            .and_then(|id| body(dom, id))
            .and_then(|id| styles.get(&id))
            .or_else(|| root.and_then(|id| styles.get(&id)))
            .map_or(crate::style::Direction::Ltr, |s| s.direction);
        let origin = scroll_origin(mode, direction);
        Self {
            vertical: mode.is_vertical(),
            reverse: [origin.x_end, origin.y_end],
        }
    }
    pub(crate) fn apply(&self, port: &mut Port) {
        port.vertical = self.vertical;
        port.reverse = self.reverse;
    }
}

/// 视口按传播后的主书写模式与正文方向计算。根元素的滚动内边距用于视口。
pub fn collect(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    layout: &LayoutOutput,
    paths: &HashMap<NodeId, String>,
) -> Context {
    let Some(root) = dom.document_element() else {
        return Context::default();
    };
    let Some(style) = styles.get(&root) else {
        return Context::default();
    };
    let body = body(dom, root);
    let propagate = propagates(style);
    let geo = &layout.script_geometry;
    let size = &layout.layout_dump.meta.viewport;
    let mut context = Context::default();
    let mut planes = Planes::default();
    for (&id, s) in styles {
        let Some(rule) = Rule::new(s, id == root, Some(id) == body && propagate) else {
            continue;
        };
        if id == root {
            context.viewport = rule.viewport(
                [size.width, size.height],
                geo.viewport_scroll,
                geo.viewport_scroll_range,
            );
            ViewportAxes::new(dom, styles, geo.principal_writing_mode).apply(&mut context.viewport);
            if rule.attachment == Attachment::Flow && rule.insets.is_none() {
                continue;
            }
        }
        let Some(path) = paths.get(&id) else { continue };
        let Some(b) = geo.layout_rects.get(&id) else {
            continue;
        };
        let border = LayoutRect {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        };
        rule.transform(&mut planes, path, border);
        let element = rule.resolve(|| {
            let rect = client_box(
                border,
                s.border_width,
                geo.scrollbars.get(&id).copied().unwrap_or_default(),
            );
            Some((
                rect,
                geo.scroll_offsets.get(&id).copied().unwrap_or_default(),
                geo.scroll_ranges.get(&id).copied().unwrap_or_default(),
            ))
        });
        context.elements.insert(path.clone(), element);
    }
    planes.bind(&mut context);
    context
}
