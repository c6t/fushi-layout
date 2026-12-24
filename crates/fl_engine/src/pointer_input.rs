//! CSS Basic User Interface 4 §5.1、Pointer Events §8。只解析引擎和宿主都能落实的值。
//! 不为外部光标图片申请资源，不能识别的列表留给诊断。
use super::{CascadedColor, ComputedStyle};
use std::sync::Arc;

// 规范的关键字与 Flutter 的系统光标在两端一一核对。
const CURSORS: &[&str] = &[
    "auto",
    "default",
    "none",
    "context-menu",
    "help",
    "pointer",
    "progress",
    "wait",
    "cell",
    "crosshair",
    "text",
    "vertical-text",
    "alias",
    "copy",
    "move",
    "no-drop",
    "not-allowed",
    "grab",
    "grabbing",
    "e-resize",
    "n-resize",
    "ne-resize",
    "nw-resize",
    "s-resize",
    "se-resize",
    "sw-resize",
    "w-resize",
    "ew-resize",
    "ns-resize",
    "nesw-resize",
    "nwse-resize",
    "col-resize",
    "row-resize",
    "all-scroll",
    "zoom-in",
    "zoom-out",
];

fn cursor(value: &str) -> Option<&'static str> {
    let canonical = match value {
        "-webkit-zoom-in" | "-webkit-zoom-out" | "-webkit-grab" | "-webkit-grabbing" => &value[8..],
        _ => value,
    };
    CURSORS.iter().copied().find(|k| *k == canonical)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Touch {
    #[default]
    Auto,
    Limits {
        x: Option<&'static str>,
        y: Option<&'static str>,
        zoom: bool,
    },
}

impl Touch {
    fn parse(value: &str) -> Option<Self> {
        let (mut x, mut y, mut zoom) = (None, None, false);
        match value {
            "auto" => return Some(Self::Auto),
            "none" => return Some(Self::Limits { x, y, zoom }),
            "manipulation" => {
                return Some(Self::Limits {
                    x: Some("pan-x"),
                    y: Some("pan-y"),
                    zoom: true,
                })
            }
            _ => {}
        }
        for part in value.split_ascii_whitespace() {
            match part {
                "pinch-zoom" if !zoom => zoom = true,
                "pan-x" | "pan-left" | "pan-right" if x.is_none() => {
                    x = Some(match part {
                        "pan-x" => "pan-x",
                        "pan-left" => "pan-left",
                        _ => "pan-right",
                    })
                }
                "pan-y" | "pan-up" | "pan-down" if y.is_none() => {
                    y = Some(match part {
                        "pan-y" => "pan-y",
                        "pan-up" => "pan-up",
                        _ => "pan-down",
                    })
                }
                _ => return None,
            }
        }
        (zoom || x.is_some() || y.is_some()).then_some(Self::Limits { x, y, zoom })
    }

    pub(crate) fn css(self) -> String {
        match self {
            Self::Auto => "auto".into(),
            Self::Limits {
                x: None,
                y: None,
                zoom: false,
            } => "none".into(),
            Self::Limits {
                x: Some("pan-x"),
                y: Some("pan-y"),
                zoom: true,
            } => "manipulation".into(),
            Self::Limits { x, y, zoom } => [x, y, zoom.then_some("pinch-zoom")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Input {
    pub cursor: &'static str,
    pub touch: Touch,
    pub drag: &'static str,
    pub callout: bool,
    highlight: Option<CascadedColor>,
}

const INITIAL: Input = Input {
    cursor: "auto",
    touch: Touch::Auto,
    drag: "auto",
    callout: true,
    highlight: None,
};

impl ComputedStyle {
    pub(crate) fn input(&self) -> &Input {
        self.pointer_input.as_deref().unwrap_or(&INITIAL)
    }

    pub(crate) fn tap_highlight(&self) -> Option<[u8; 4]> {
        self.input()
            .highlight
            .map(|color| self.used_exact(color).to_rgba8())
    }
}

// 没有指针样式的正文不分配额外对象。常规继承只需共享父级的值。
pub(super) fn inherited(parent: &ComputedStyle) -> Option<Arc<Input>> {
    let v = parent.pointer_input.as_ref()?;
    if v.touch == Touch::Auto && v.drag == "auto" {
        return Some(v.clone());
    }
    let result = Input {
        touch: Touch::Auto,
        drag: "auto",
        ..**v
    };
    (result != INITIAL).then(|| Arc::new(result))
}

#[derive(Clone, Copy)]
enum Property {
    Cursor,
    Touch,
    Drag,
    Callout,
    Highlight,
}

impl Property {
    fn of(key: &str) -> Option<Self> {
        Some(match key {
            "cursor" => Self::Cursor,
            "touch-action" => Self::Touch,
            "user-drag" | "-webkit-user-drag" => Self::Drag,
            "-webkit-touch-callout" => Self::Callout,
            "-webkit-tap-highlight-color" => Self::Highlight,
            _ => return None,
        })
    }

    fn copy(self, dst: &mut Input, src: &Input) {
        match self {
            Self::Cursor => dst.cursor = src.cursor,
            Self::Touch => dst.touch = src.touch,
            Self::Drag => dst.drag = src.drag,
            Self::Callout => dst.callout = src.callout,
            Self::Highlight => dst.highlight = src.highlight,
        }
    }

    fn parse(self, dst: &mut Input, value: &str) -> Option<()> {
        match self {
            Self::Cursor => dst.cursor = cursor(value)?,
            Self::Touch => dst.touch = Touch::parse(value)?,
            Self::Drag => {
                dst.drag = match value {
                    "auto" => "auto",
                    "element" => "element",
                    "none" => "none",
                    _ => return None,
                }
            }
            Self::Callout => {
                dst.callout = match value {
                    "default" => true,
                    "none" => false,
                    _ => return None,
                }
            }
            Self::Highlight => dst.highlight = Some(CascadedColor::parse(value)?),
        }
        Some(())
    }
}

pub(super) fn supports(key: &str, lower: &str) -> Option<bool> {
    let mut scratch = INITIAL;
    Some(Property::of(key)?.parse(&mut scratch, lower).is_some())
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    raw: &str,
) -> bool {
    let Some(property) = Property::of(key) else {
        return false;
    };
    let mut result = *style.input();
    match raw.trim().to_ascii_lowercase().as_str() {
        "initial" => property.copy(&mut result, &INITIAL),
        "unset" if matches!(property, Property::Touch | Property::Drag) => {
            property.copy(&mut result, &INITIAL)
        }
        "unset" | "inherit" => property.copy(&mut result, parent.input()),
        value => {
            property.parse(&mut result, value);
        }
    }
    if result != *style.input() {
        style.pointer_input = (result != INITIAL).then(|| Arc::new(result));
    }
    true
}
