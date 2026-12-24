//! 旧的自定义布局提供者只有元素矩形和 CSSOM 计算值。只为这类实现从已知样式恢复滚动链。
//! fl_engine 直接交付与几何同代的滚动上下文，不经过本模块。
use crate::scroll_view::{client_box, Attachment, Context, Element, Movement, Options, Port};
use crate::LayoutRect;
use std::collections::BTreeMap;
fn parent(path: &str) -> Option<&str> {
    if path.is_empty() {
        return None;
    }
    Some(path.rsplit_once('/').map_or("", |p| p.0))
}
fn property<'a>(item: &'a crate::ElementLayout, key: &str) -> &'a str {
    item.style.get(key).map_or("", String::as_str)
}

fn font_size(item: &crate::ElementLayout) -> f64 {
    property(item, "font-size")
        .strip_suffix("px")
        .and_then(|s| s.parse().ok())
        .unwrap_or(16.)
}

fn script_element(
    item: &crate::ElementLayout,
    root_fs: f64,
    viewport: Option<&crate::LayoutSnapshot>,
    provider: &dyn crate::LayoutProvider,
) -> Element {
    let mut port = if let Some(s) = viewport {
        Port {
            rect: LayoutRect {
                x: 0.,
                y: 0.,
                width: s.viewport[0],
                height: s.viewport[1],
            },
            offset: s.viewport_scroll,
            range: s.viewport_scroll_range,
            scrollable: true,
            clip: [true; 2],
            ..Port::default()
        }
    } else {
        let overflow = [property(item, "overflow-x"), property(item, "overflow-y")];
        Port {
            rect: client_box(item.border_box, item.border, item.scrollbar),
            offset: item.scroll_offset,
            range: item.scroll_range,
            clip: overflow.map(|name| !matches!(name, "" | "visible")),
            scrollable: overflow
                .iter()
                .any(|&name| matches!(name, "hidden" | "auto" | "scroll")),
            ..Port::default()
        }
    };
    let wm = property(item, "writing-mode");
    port.vertical = matches!(wm, "vertical-lr" | "vertical-rl");
    let rtl = property(item, "direction") == "rtl";
    port.reverse = [
        wm == "vertical-rl" || !port.vertical && rtl,
        port.vertical && rtl,
    ];
    let mut margin = [0.; 4];
    for (i, side) in ["top", "right", "bottom", "left"].into_iter().enumerate() {
        let basis = if i % 2 == 0 {
            port.rect.height
        } else {
            port.rect.width
        };
        let read = |kind: &str| {
            let raw = property(item, &format!("scroll-{kind}-{side}"));
            if matches!(raw, "" | "auto") {
                return 0.;
            }
            provider
                .scroll_length(raw, basis, font_size(item), root_fs)
                .filter(|n| n.is_finite())
                .unwrap_or(0.)
        };
        margin[i] = read("margin");
        port.padding[i] = read("padding").max(0.);
    }
    Element {
        margin,
        port: Some(port),
        contains_fixed: !matches!(property(item, "transform"), "" | "none"),
        attachment: match property(item, "position") {
            "fixed" => Attachment::Fixed,
            "absolute" => Attachment::Absolute,
            "" | "static" if matches!(property(item, "transform"), "" | "none") => Attachment::Flow,
            _ => Attachment::ContainingBlock,
        },
    }
}

pub(crate) fn for_script(
    snapshot: &crate::LayoutSnapshot,
    provider: &dyn crate::LayoutProvider,
    path: &str,
    body: Option<&str>,
    options: Options,
) -> Option<Movement> {
    let root = snapshot.elements.get("")?;
    let target = snapshot.elements.get(path).filter(|t| t.has_box)?;
    let body_propagates = ["overflow-x", "overflow-y"]
        .iter()
        .all(|key| matches!(property(root, key), "" | "visible"));
    let root_fs = font_size(root);
    let frame = script_element(root, root_fs, Some(snapshot), provider);
    let mut context = Context {
        viewport: frame.port?,
        elements: BTreeMap::new(),
        ..Default::default()
    };
    for key in std::iter::successors(Some(path), |key| parent(key)).take_while(|k| !k.is_empty()) {
        let item = snapshot.elements.get(key)?;
        if item.has_box {
            let mut element = script_element(item, root_fs, None, provider);
            if body == Some(key) && body_propagates && key != path {
                element.port = None;
            }
            context.elements.insert(key.to_owned(), element);
        }
    }
    Some(context.script_plan(path, target, options))
}
