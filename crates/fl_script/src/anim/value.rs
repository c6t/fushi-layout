//! CSS Transitions §3。候选是实际的长属性，不能仅因两个未知声明都含数字就推断能插值。
use super::{interpolable, TransitionSpec};

fn continuous(name: &str) -> bool {
    matches!(
        name,
        "opacity"
            | "z-index"
            | "order"
            | "color"
            | "transform"
            | "translate"
            | "rotate"
            | "scale"
            | "transform-origin"
            | "perspective"
            | "perspective-origin"
            | "filter"
            | "backdrop-filter"
            | "box-shadow"
            | "text-shadow"
            | "clip-path"
            | "object-position"
            | "visibility"
            | "letter-spacing"
            | "word-spacing"
            | "text-indent"
            | "tab-size"
            | "vertical-align"
            | "text-emphasis-color"
            | "caret-color"
            | "accent-color"
            | "text-underline-offset"
            | "width"
            | "min-width"
            | "max-width"
            | "height"
            | "min-height"
            | "max-height"
            | "inline-size"
            | "min-inline-size"
            | "max-inline-size"
            | "block-size"
            | "min-block-size"
            | "max-block-size"
            | "column-width"
            | "column-count"
            | "column-rule-width"
            | "column-rule-color"
            | "border-spacing"
            | "stroke"
            | "stroke-width"
            | "fill"
            | "fill-opacity"
            | "stroke-opacity"
            | "stroke-dashoffset"
            | "shape-margin"
            | "aspect-ratio"
            | "zoom"
            | "flex-grow"
            | "flex-shrink"
            | "flex-basis"
            | "font-size"
            | "font-weight"
            | "font-stretch"
            | "font-size-adjust"
            | "line-height"
            | "font-variation-settings"
            | "row-gap"
            | "column-gap"
            | "outline-color"
            | "outline-width"
            | "outline-offset"
            | "text-decoration-color"
            | "text-decoration-thickness"
            | "background-color"
            | "background-position-x"
            | "background-position-y"
            | "background-size"
    ) || box_dimension(name)
}

fn box_dimension(name: &str) -> bool {
    const SIDES: [&str; 8] = [
        "left",
        "right",
        "top",
        "bottom",
        "block-start",
        "block-end",
        "inline-start",
        "inline-end",
    ];
    let side = |s: &str| SIDES.contains(&s);
    if side(name)
        || [
            "margin-",
            "padding-",
            "inset-",
            "scroll-margin-",
            "scroll-padding-",
        ]
        .iter()
        .any(|prefix| name.strip_prefix(prefix).is_some_and(side))
    {
        return true;
    }
    let Some(border) = name.strip_prefix("border-") else {
        return false;
    };
    border
        .strip_suffix("-width")
        .or_else(|| border.strip_suffix("-color"))
        .is_some_and(side)
        || matches!(
            border,
            "top-left-radius"
                | "top-right-radius"
                | "bottom-left-radius"
                | "bottom-right-radius"
                | "start-start-radius"
                | "start-end-radius"
                | "end-start-radius"
                | "end-end-radius"
        )
}

fn discrete(name: &str) -> bool {
    matches!(
        name,
        "text-align"
            | "text-align-last"
            | "display"
            | "pointer-events"
            | "position"
            | "overflow-x"
            | "overflow-y"
            | "white-space"
            | "word-break"
            | "line-break"
            | "object-fit"
            | "box-sizing"
            | "float"
            | "clear"
            | "font-style"
            | "background-image"
            | "user-select"
            | "font-family"
            | "cursor"
            | "text-overflow"
            | "text-transform"
            | "overflow-wrap"
            | "hyphens"
            | "text-decoration-line"
            | "text-decoration-style"
            | "font-variant-caps"
            | "list-style-type"
            | "list-style-image"
            | "list-style-position"
            | "background-repeat"
            | "background-clip"
            | "background-origin"
            | "background-attachment"
            | "isolation"
            | "mix-blend-mode"
            | "overflow-anchor"
            | "outline-style"
            | "flex-direction"
            | "flex-wrap"
            | "justify-content"
            | "justify-items"
            | "justify-self"
            | "align-content"
            | "align-items"
            | "align-self"
            | "border-top-style"
            | "border-right-style"
            | "border-bottom-style"
            | "border-left-style"
    )
}

pub(super) fn can_start(prop: &str, from: &str, to: &str, spec: &TransitionSpec) -> bool {
    if spec.duration + spec.delay <= 0. {
        return false;
    }
    if prop.starts_with("--") {
        return spec.discrete && spec.property == prop;
    }
    if continuous(prop) {
        return spec.discrete || interpolable(prop, from, to);
    }
    spec.discrete && discrete(prop)
}

pub(super) fn equivalent(name: &str, a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if name.starts_with("--") {
        return false;
    }
    if name == "opacity" {
        return crate::easing::parse_number(a)
            .is_some_and(|x| crate::easing::parse_number(b) == Some(x));
    }
    if box_dimension(name) {
        let zero =
            |v: &str| crate::easing::parse_number(v.strip_suffix("px").unwrap_or(v)) == Some(0.);
        return zero(a) && zero(b);
    }
    false
}
