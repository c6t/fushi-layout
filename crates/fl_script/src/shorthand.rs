//! `getComputedStyle` 的简写属性：声明值展开成长属性，再按 Blink 的规则由长属性序列化简写。
//!
//! Blink 的计算样式只保存长属性。`CSSComputedStyleDeclaration::GetPropertyValue` 读简写时，
//! 调用 `ComputedStyleUtils::ValuesFor*Shorthand`，用各长属性的计算值现拼（例如
//! `ValuesForSidesShorthand` 拼出 `CSSQuadValue`，四边相同时折叠成一个值）。本模块按同一机制实现：
//! - [`apply_declaration`]：简化级联按层叠顺序逐条落值，遇到简写就展开成各长属性。后写的长属性
//!   声明照常覆盖先前展开的值，反过来也一样，所以长属性总是取到层叠结果；
//! - [`add_initial_longhands`]：没有任何声明的长属性补上初始值（`currentcolor` 留作哨兵，等引擎
//!   已解析的 `color` 覆盖之后再由 [`resolve_current_color`] 替换）；
//! - [`serialize_shorthands`]：按 Blink 的序列化规则，由长属性拼出简写值写回表里；
//! - [`is_shorthand`]：枚举（`length` / `item`）只列长属性，与 Chromium 一致。
//!
//! 展开只服务于没有排版引擎值的长属性（简化级联不做继承、不解析 `var()`）。有引擎值时，
//! 引擎的已解析值会覆盖这里的展开结果（见 `layout_bridge::computed_style_from_snapshot`）。

use std::collections::BTreeMap;

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];
const BORDER_STYLES: [&str; 10] = [
    "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset",
];
/// 长属性里的 `currentcolor` 哨兵（序列化前替换成 `color` 的计算值）。
const CURRENT_COLOR: &str = "currentcolor";

/// 本模块能序列化的简写名（Blink `shorthands` 里词典脚本常读的那些）。
const SCROLL_AXES: [&str; 4] = [
    "scroll-padding-block",
    "scroll-padding-inline",
    "scroll-margin-block",
    "scroll-margin-inline",
];
const SHORTHANDS: [&str; 29] = [
    "scroll-margin",
    "scroll-padding",
    SCROLL_AXES[0],
    SCROLL_AXES[1],
    SCROLL_AXES[2],
    SCROLL_AXES[3],
    "margin",
    "padding",
    "inset",
    "border",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-width",
    "border-style",
    "border-color",
    "border-radius",
    "overflow",
    "gap",
    "grid-gap",
    "flex",
    "flex-flow",
    "font",
    "list-style",
    "text-decoration",
    "background",
    "background-position",
    "outline",
];

/// `name` 是否是简写（不参与计算样式的枚举）。
pub fn is_shorthand(name: &str) -> bool {
    matches!(name, "transition" | "font-variant") || SHORTHANDS.contains(&name)
}

/// 按层叠顺序落一条声明：简写展开为长属性，其余原样写入。
pub fn apply_declaration(map: &mut BTreeMap<String, String>, name: &str, value: &str) {
    let name = match name {
        "font-width" => "font-stretch",
        "-webkit-appearance" => "appearance",
        "-webkit-text-size-adjust" => "text-size-adjust",
        other => other,
    };
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    // CSS 全局关键字：`initial` / `unset` / `revert` 把整组长属性复位到初始值；`inherit`
    // 需要父元素的值，简化级联没有继承，保持原值不动。
    let wide = matches!(
        lower.as_str(),
        "initial" | "unset" | "revert" | "revert-layer"
    );
    if lower == "inherit" && longhands_of(name).is_some() {
        return;
    }
    if wide {
        if let Some(longs) = longhands_of(name) {
            for l in longs {
                if let Some(v) = initial_value(&l) {
                    map.insert(l, v.to_owned());
                } else {
                    map.remove(&l);
                }
            }
            return;
        }
    }
    // `var()` / `env()` 在简化级联里无法代入：放弃展开，长属性保持此前的值。
    if name != "font"
        && (lower.contains("var(") || lower.contains("env("))
        && longhands_of(name).is_some()
    {
        return;
    }
    let expanded = match name {
        "margin" | "padding" | "scroll-margin" | "scroll-padding" => {
            expand_quad(value, |i| format!("{name}-{}", SIDES[i]), length)
        }
        key if SCROLL_AXES.contains(&key) => {
            expand_pair(value, &format!("{key}-start"), &format!("{key}-end"))
                .map(|pairs| pairs.into_iter().map(|(k, v)| (k, length(&v))).collect())
        }
        "inset" => expand_quad(value, |i| SIDES[i].to_owned(), length),
        "border-width" => expand_quad(
            value,
            |i| format!("border-{}-width", SIDES[i]),
            border_width,
        ),
        "border-style" => expand_quad(
            value,
            |i| format!("border-{}-style", SIDES[i]),
            str::to_owned,
        ),
        "border-color" => expand_quad(value, |i| format!("border-{}-color", SIDES[i]), color),
        "border" => expand_border(value, &SIDES),
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            expand_border(value, &[&name["border-".len()..]])
        }
        "border-radius" => expand_radius(value),
        "overflow" => expand_pair(value, "overflow-x", "overflow-y"),
        "gap" | "grid-gap" => expand_pair(value, "row-gap", "column-gap").map(|mut v| {
            for (_, val) in &mut v {
                *val = length(val);
            }
            v
        }),
        "flex" => expand_flex(value),
        "flex-flow" => expand_flex_flow(value),
        "font" => expand_font(value),
        "list-style" => expand_list_style(value),
        "text-decoration" => expand_text_decoration(value),
        "background" => expand_background(value),
        "background-position" => expand_background_position(value),
        "outline" => expand_outline(value),
        _ => {
            let normalized = normalize_longhand(name, value);
            map.insert(name.to_owned(), normalized);
            return;
        }
    };
    if let Some(pairs) = expanded {
        for (k, v) in pairs {
            let v = if k == "background-image" {
                gradient_colors(&v)
            } else {
                v
            };
            map.insert(k, v);
        }
    }
}

/// 补齐简写涉及的长属性的初始值（已有值的不动）。边框样式为 `none` / `hidden` 时宽度计算为 0。
pub fn add_initial_longhands(map: &mut BTreeMap<String, String>) {
    map.entry("scroll-behavior".into())
        .or_insert_with(|| "auto".into());
    for short in SHORTHANDS {
        let Some(longs) = longhands_of(short) else {
            continue;
        };
        for l in longs {
            if map.contains_key(&l) {
                continue;
            }
            if let Some(v) = initial_value(&l) {
                map.insert(l, v.to_owned());
            }
        }
    }
    for side in SIDES {
        let style = map
            .get(&format!("border-{side}-style"))
            .map(String::as_str)
            .unwrap_or("none");
        if style == "none" || style == "hidden" {
            map.insert(format!("border-{side}-width"), "0px".to_owned());
        }
    }
    crate::transition::defaults(map);
    // outline-width 不随 outline-style: none 归零：CfT 158 实测 `outline: thick solid red;
    // outline-style: none` 读回 `outline-width: 5px`，未设 outline 的元素读回 `3px`（medium）。
}

/// 把长属性里的 `currentcolor` 换成 `color` 的计算值（缺省为黑色）。
pub fn resolve_current_color(map: &mut BTreeMap<String, String>) {
    let color = map
        .get("color")
        .cloned()
        .unwrap_or_else(|| "rgb(0, 0, 0)".to_owned());
    for v in map.values_mut() {
        if v.eq_ignore_ascii_case(CURRENT_COLOR) {
            *v = color.clone();
        }
    }
}

/// 由长属性序列化各简写并写回表里（Blink `ComputedStyleUtils` 的规则）。拼不出来的简写
/// （例如四边不同的 `border`）按 Chromium 写成空串。
pub fn serialize_shorthands(map: &mut BTreeMap<String, String>) {
    let _ = serialize_for_script(map, usize::MAX);
}

pub(crate) fn serialize_for_script(map: &mut BTreeMap<String, String>, limit: usize) -> Option<()> {
    crate::transition::serialize_shorthand(map, limit)?;
    let mut out: Vec<(&str, String)> = Vec::new();
    {
        let get = |k: &str| map.get(k).map(String::as_str);
        let quad = |f: &dyn Fn(usize) -> String| -> Option<String> {
            let v: Vec<&str> = (0..4).map(|i| get(&f(i))).collect::<Option<Vec<_>>>()?;
            Some(collapse_quad([v[0], v[1], v[2], v[3]]))
        };
        let side = |s: &str| -> Option<String> {
            Some(format!(
                "{} {} {}",
                get(&format!("border-{s}-width"))?,
                get(&format!("border-{s}-style"))?,
                get(&format!("border-{s}-color"))?
            ))
        };
        for key in ["margin", "padding", "scroll-margin", "scroll-padding"] {
            if let Some(v) = quad(&|i| format!("{key}-{}", SIDES[i])) {
                out.push((key, v));
            }
        }
        for key in SCROLL_AXES {
            if let (Some(a), Some(b)) = (get(&format!("{key}-start")), get(&format!("{key}-end"))) {
                out.push((
                    key,
                    if a == b {
                        a.to_owned()
                    } else {
                        format!("{a} {b}")
                    },
                ));
            }
        }
        if let Some(v) = quad(&|i| SIDES[i].to_owned()) {
            out.push(("inset", v));
        }
        for (short, part) in [
            ("border-width", "width"),
            ("border-style", "style"),
            ("border-color", "color"),
        ] {
            if let Some(v) = quad(&|i| format!("border-{}-{part}", SIDES[i])) {
                out.push((short, v));
            }
        }
        let sides: Vec<Option<String>> = SIDES.iter().map(|s| side(s)).collect();
        for (i, s) in SIDES.iter().enumerate() {
            if let Some(v) = &sides[i] {
                let name = match *s {
                    "top" => "border-top",
                    "right" => "border-right",
                    "bottom" => "border-bottom",
                    _ => "border-left",
                };
                out.push((name, v.clone()));
            }
        }
        // Blink `Border::CSSValueFromComputedStyleInternal`：四边相同才有值，否则为空。
        if let Some(Some(top)) = sides.first() {
            let same = sides.iter().all(|s| s.as_deref() == Some(top.as_str()));
            out.push(("border", if same { top.clone() } else { String::new() }));
        }
        if let Some(v) = serialize_radius(&get) {
            out.push(("border-radius", v));
        }
        serialize_layout_pairs(&get, &mut out);
        serialize_paint_and_text(&get, &mut out);
    }
    for (k, v) in out {
        map.insert(k.to_owned(), v);
    }
    Some(())
}

fn serialize_layout_pairs<'a>(
    get: &dyn Fn(&str) -> Option<&'a str>,
    out: &mut Vec<(&'static str, String)>,
) {
    if let (Some(x), Some(y)) = (get("overflow-x"), get("overflow-y")) {
        out.push((
            "overflow",
            if x == y {
                x.to_owned()
            } else {
                format!("{x} {y}")
            },
        ));
    }
    if let (Some(r), Some(c)) = (get("row-gap"), get("column-gap")) {
        let v = if r == c {
            r.to_owned()
        } else {
            format!("{r} {c}")
        };
        out.push(("gap", v.clone()));
        out.push(("grid-gap", v));
    }
    if let (Some(g), Some(s), Some(b)) = (get("flex-grow"), get("flex-shrink"), get("flex-basis")) {
        out.push(("flex", format!("{g} {s} {b}")));
    }
    if let (Some(d), Some(w)) = (get("flex-direction"), get("flex-wrap")) {
        out.push(("flex-flow", format!("{d} {w}")));
    }
}

fn serialize_paint_and_text<'a>(
    get: &dyn Fn(&str) -> Option<&'a str>,
    out: &mut Vec<(&'static str, String)>,
) {
    out.push(("font", serialize_font(get).unwrap_or_default()));
    out.push(("font-variant", serialize_variant(get)));
    if let Some(v) = serialize_background_position(get) {
        out.push(("background-position", v));
    }
    if let Some(v) = serialize_background(get) {
        out.push(("background", v));
    }
    // Blink `outlineShorthand` 的长属性顺序：颜色、样式、宽度。
    if let (Some(c), Some(s), Some(w)) = (
        get("outline-color"),
        get("outline-style"),
        get("outline-width"),
    ) {
        out.push(("outline", format!("{c} {s} {w}")));
    }
    if let (Some(p), Some(i), Some(t)) = (
        get("list-style-position"),
        get("list-style-image"),
        get("list-style-type"),
    ) {
        out.push(("list-style", format!("{p} {i} {t}")));
    }
    if let (Some(l), Some(s), Some(c)) = (
        get("text-decoration-line"),
        get("text-decoration-style"),
        get("text-decoration-color"),
    ) {
        let thickness = get("text-decoration-thickness").filter(|t| *t != "auto");
        let v = match thickness {
            Some(t) => format!("{l} {t} {s} {c}"),
            None => format!("{l} {s} {c}"),
        };
        out.push(("text-decoration", v));
    }
}

/// Blink `CSSQuadValue`（`kSerializeAsQuad`）的折叠：左右相同省左、上下相同省下、四边相同只留一个。
fn collapse_quad(v: [&str; 4]) -> String {
    let [t, r, b, l] = v;
    if r != l {
        format!("{t} {r} {b} {l}")
    } else if b != t {
        format!("{t} {r} {b}")
    } else if r != t {
        format!("{t} {r}")
    } else {
        t.to_owned()
    }
}

/// Blink `ValueForBorderRadiusShorthand`：水平 / 垂直半径分别按「能省则省」列出，
/// 任一角水平与垂直不同时才写 `/ 垂直部分`。
fn serialize_radius<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> Option<String> {
    let mut h = Vec::with_capacity(4);
    let mut v = Vec::with_capacity(4);
    for c in CORNERS {
        let raw = get(&format!("border-{c}-radius"))?;
        let mut parts = raw.split_ascii_whitespace();
        let x = parts.next().unwrap_or("0px");
        let y = parts.next().unwrap_or(x);
        h.push(x);
        v.push(y);
    }
    let list = |a: &[&str]| -> String {
        // [top-left, top-right, bottom-right, bottom-left]
        let show_bl = a[1] != a[3];
        let show_br = show_bl || a[2] != a[0];
        let show_tr = show_br || a[1] != a[0];
        let mut out = vec![a[0]];
        if show_tr {
            out.push(a[1]);
        }
        if show_br {
            out.push(a[2]);
        }
        if show_bl {
            out.push(a[3]);
        }
        out.join(" ")
    };
    let show_vertical = h != v;
    Some(if show_vertical {
        format!("{} / {}", list(&h), list(&v))
    } else {
        list(&h)
    })
}

fn serialize_variant<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> String {
    let parts: Vec<_> = [
        "font-variant-ligatures",
        "font-variant-caps",
        "font-variant-alternates",
        "font-variant-numeric",
        "font-variant-east-asian",
        "font-variant-position",
        "font-variant-emoji",
    ]
    .into_iter()
    .filter_map(get)
    .filter(|v| *v != "normal")
    .collect();
    match parts.as_slice() {
        [] => "normal".to_owned(),
        ["none", _, ..] => String::new(),
        _ => parts.join(" "),
    }
}

/// Blink `ComputedStyleUtils::ValueForFont`：样式 / 小型大写 / 字重 / 字宽只在不是初始值时出现，
/// 字号与行高以 `/` 相连（行高为 `normal` 时省略），最后是字体族。`font-variant-caps` 不是
/// `normal` / `small-caps`、或字宽不是关键字时简写不可表示，返回 `None`（序列化成空串）。
fn serialize_font<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> Option<String> {
    // CSSOM。只复位的分量只要有一个不是初始值，就不能用简写表示。
    if FONT_PROPERTIES
        .iter()
        .skip(FONT_SETTABLE)
        .any(|&(name, initial)| get(name).is_some_and(|value| value != initial))
    {
        return None;
    }
    let style = get("font-style")?;
    let caps = get("font-variant-caps")?;
    let weight = get("font-weight")?;
    let stretch = stretch_keyword(get("font-stretch")?)?;
    let size = get("font-size")?;
    let line_height = get("line-height")?;
    let family = get("font-family")?;
    if caps != "normal" && caps != "small-caps" {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if style != "normal" {
        parts.push(style.to_owned());
    }
    if caps != "normal" {
        parts.push(caps.to_owned());
    }
    if weight != "400" && weight != "normal" {
        parts.push(weight.to_owned());
    }
    if stretch != "normal" {
        parts.push(stretch.to_owned());
    }
    if line_height == "normal" {
        parts.push(size.to_owned());
    } else {
        parts.push(format!("{size} / {line_height}"));
    }
    parts.push(family.to_owned());
    Some(parts.join(" "))
}

/// 背景各长属性（逗号分隔的层列表），层数由 `background-image` 决定，其余列表按层循环取值
/// （CSS Backgrounds 3 §2.3「重复列表直到层数」）。
const BACKGROUND_LISTS: [&str; 8] = [
    "background-image",
    "background-repeat",
    "background-attachment",
    "background-position-x",
    "background-position-y",
    "background-size",
    "background-origin",
    "background-clip",
];

/// Blink `ComputedStyleUtils::ValuesForBackgroundShorthand`：每层
/// `[颜色] 图像 平铺 附着 x y / 尺寸 origin clip`，颜色只出现在最后一层（排在最前），层间以逗号分隔。
fn serialize_background<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> Option<String> {
    let color = get("background-color")?;
    let mut lists: Vec<Vec<String>> = Vec::with_capacity(BACKGROUND_LISTS.len());
    for name in BACKGROUND_LISTS {
        lists.push(split_commas(get(name)?));
    }
    let layers = lists[0].len().max(1);
    let pick = |list: &[String], i: usize| -> String {
        if list.is_empty() {
            String::new()
        } else {
            list[i % list.len()].clone()
        }
    };
    let mut out = Vec::with_capacity(layers);
    for i in 0..layers {
        let mut parts: Vec<String> = Vec::new();
        if i + 1 == layers {
            parts.push(color.to_owned());
        }
        parts.push(pick(&lists[0], i));
        parts.push(pick(&lists[1], i));
        parts.push(pick(&lists[2], i));
        parts.push(pick(&lists[3], i));
        parts.push(pick(&lists[4], i));
        parts.push("/".to_owned());
        parts.push(pick(&lists[5], i));
        parts.push(pick(&lists[6], i));
        parts.push(pick(&lists[7], i));
        out.push(parts.join(" "));
    }
    Some(out.join(", "))
}

/// `background-position`：逐层「x y」（层数取 x、y 列表里较长的一个）。
fn serialize_background_position<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> Option<String> {
    let xs = split_commas(get("background-position-x")?);
    let ys = split_commas(get("background-position-y")?);
    if xs.is_empty() || ys.is_empty() {
        return None;
    }
    let n = xs.len().max(ys.len());
    let layers: Vec<String> = (0..n)
        .map(|i| format!("{} {}", xs[i % xs.len()], ys[i % ys.len()]))
        .collect();
    Some(layers.join(", "))
}

/// `font-stretch` 计算值（百分比）对应的关键字（Blink `ValueForFontStretchAsKeyword`）。
fn stretch_keyword(v: &str) -> Option<&'static str> {
    Some(match v {
        "50%" | "ultra-condensed" => "ultra-condensed",
        "62.5%" | "extra-condensed" => "extra-condensed",
        "75%" | "condensed" => "condensed",
        "87.5%" | "semi-condensed" => "semi-condensed",
        "100%" | "normal" => "normal",
        "112.5%" | "semi-expanded" => "semi-expanded",
        "125%" | "expanded" => "expanded",
        "150%" | "extra-expanded" => "extra-expanded",
        "200%" | "ultra-expanded" => "ultra-expanded",
        _ => return None,
    })
}

/// 简写包含的长属性（序列化与复位用）。
pub(crate) fn longhands_of(name: &str) -> Option<Vec<String>> {
    let sides =
        |f: &dyn Fn(&str) -> String| -> Vec<String> { SIDES.iter().map(|s| f(s)).collect() };
    Some(match name {
        "margin" | "padding" | "scroll-margin" | "scroll-padding" => {
            sides(&|s| format!("{name}-{s}"))
        }
        key if SCROLL_AXES.contains(&key) => vec![format!("{key}-start"), format!("{key}-end")],
        "inset" => sides(&|s| s.to_owned()),
        "border-width" => sides(&|s| format!("border-{s}-width")),
        "border-style" => sides(&|s| format!("border-{s}-style")),
        "border-color" => sides(&|s| format!("border-{s}-color")),
        "border" => SIDES
            .iter()
            .flat_map(|s| ["width", "style", "color"].map(|p| format!("border-{s}-{p}")))
            .collect(),
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            ["width", "style", "color"]
                .iter()
                .map(|p| format!("{name}-{p}"))
                .collect()
        }
        "border-radius" => CORNERS
            .iter()
            .map(|c| format!("border-{c}-radius"))
            .collect(),
        "overflow" => vec!["overflow-x".into(), "overflow-y".into()],
        "gap" | "grid-gap" => vec!["row-gap".into(), "column-gap".into()],
        "flex" => vec![
            "flex-grow".into(),
            "flex-shrink".into(),
            "flex-basis".into(),
        ],
        "flex-flow" => vec!["flex-direction".into(), "flex-wrap".into()],
        "font" => FONT_PROPERTIES
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .collect(),
        "list-style" => vec![
            "list-style-position".into(),
            "list-style-image".into(),
            "list-style-type".into(),
        ],
        "text-decoration" => vec![
            "text-decoration-line".into(),
            "text-decoration-thickness".into(),
            "text-decoration-style".into(),
            "text-decoration-color".into(),
        ],
        "background" => {
            let mut v: Vec<String> = vec!["background-color".into()];
            v.extend(BACKGROUND_LISTS.iter().map(|s| (*s).to_owned()));
            v
        }
        "background-position" => vec![
            "background-position-x".into(),
            "background-position-y".into(),
        ],
        "outline" => vec![
            "outline-color".into(),
            "outline-style".into(),
            "outline-width".into(),
        ],
        _ => return None,
    })
}

/// 未显式声明的过渡端点。只为需要比较的长属性求值，复用简写的初始值表。
pub(crate) fn transition_initial(name: &str) -> Option<&'static str> {
    Some(match name {
        "transform" | "translate" | "rotate" | "scale" | "filter" | "backdrop-filter"
        | "box-shadow" | "text-shadow" | "perspective" | "clip-path" => "none",
        "color" => "rgb(0, 0, 0)",
        "letter-spacing" | "word-spacing" => "0px",
        "order" => "0",
        "transform-origin" | "perspective-origin" => "50% 50%",
        "width" | "height" | "min-width" | "min-height" | "inline-size" | "block-size"
        | "z-index" | "pointer-events" => "auto",
        "max-width" | "max-height" | "max-inline-size" | "max-block-size" | "float" | "clear" => {
            "none"
        }
        "text-align" => "start",
        "text-align-last" => "auto",
        "box-sizing" => "content-box",
        "white-space" | "word-break" => "normal",
        "line-break" => "auto",
        "object-fit" => "fill",
        _ => initial_value(name)?,
    })
}

/// 长属性的初始计算值（`font-family` 由引擎给出，这里不猜）。
fn initial_value(name: &str) -> Option<&'static str> {
    if name.starts_with("scroll-padding-") || name == "scroll-behavior" {
        return Some("auto");
    }
    if name.starts_with("scroll-margin-")
        || name.starts_with("margin-")
        || name.starts_with("padding-")
        || name.ends_with("-radius")
    {
        return Some("0px");
    }
    if SIDES.contains(&name) {
        return Some("auto");
    }
    if name.starts_with("border-") {
        if name.ends_with("-width") {
            return Some("3px");
        }
        if name.ends_with("-style") {
            return Some("none");
        }
        if name.ends_with("-color") {
            return Some(CURRENT_COLOR);
        }
    }
    Some(match name {
        "overflow-x" | "overflow-y" => "visible",
        "row-gap" | "column-gap" => "normal",
        "flex-grow" => "0",
        "flex-shrink" => "1",
        "flex-basis" => "auto",
        "flex-direction" => "row",
        "flex-wrap" => "nowrap",
        "font-style" | "font-variant-caps" | "line-height" => "normal",
        "font-weight" => "400",
        "font-stretch" => "100%",
        "font-size" => "16px",
        "list-style-position" => "outside",
        "list-style-image" => "none",
        "list-style-type" => "disc",
        "text-decoration-line" => "none",
        "text-decoration-style" => "solid",
        "text-decoration-color" => CURRENT_COLOR,
        "text-decoration-thickness" => "auto",
        "background-color" => "rgba(0, 0, 0, 0)",
        "background-image" => "none",
        "background-repeat" => "repeat",
        "background-attachment" => "scroll",
        "background-position-x" | "background-position-y" => "0%",
        "background-size" => "auto",
        "background-origin" => "padding-box",
        "background-clip" => "border-box",
        "outline-color" => CURRENT_COLOR,
        "outline-style" => "none",
        "outline-width" => "3px",
        "font-family" => return None,
        _ => {
            return FONT_PROPERTIES
                .iter()
                .find_map(|(key, init)| (*key == name).then_some(*init))
        }
    })
}

/// 按顶层空白切分（括号与引号内的空白不切）。
fn tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for c in value.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 1～4 个值按「上右下左」展开（CSS 盒模型简写的通用规则）。
fn expand_quad(
    value: &str,
    name: impl Fn(usize) -> String,
    norm: impl Fn(&str) -> String,
) -> Option<Vec<(String, String)>> {
    let t = tokens(value);
    let idx: [usize; 4] = match t.len() {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        4 => [0, 1, 2, 3],
        _ => return None,
    };
    Some((0..4).map(|i| (name(i), norm(&t[idx[i]]))).collect())
}

fn expand_pair(value: &str, a: &str, b: &str) -> Option<Vec<(String, String)>> {
    let t = tokens(value);
    let (x, y) = match t.len() {
        1 => (t[0].clone(), t[0].clone()),
        2 => (t[0].clone(), t[1].clone()),
        _ => return None,
    };
    Some(vec![
        (a.to_owned(), x.to_ascii_lowercase()),
        (b.to_owned(), y.to_ascii_lowercase()),
    ])
}

/// `border` / `border-<side>`：宽度、样式、颜色任意顺序，缺省项复位为初始值。
fn expand_border(value: &str, sides: &[&str]) -> Option<Vec<(String, String)>> {
    let (mut width, mut style, mut col) = (None, None, None);
    for t in tokens(value) {
        let lower = t.to_ascii_lowercase();
        if style.is_none() && BORDER_STYLES.contains(&lower.as_str()) {
            style = Some(lower);
        } else if width.is_none() && is_border_width(&lower) {
            width = Some(border_width(&lower));
        } else if col.is_none() {
            col = Some(color(&t));
        } else {
            return None;
        }
    }
    let mut out = Vec::new();
    for s in sides {
        out.push((
            format!("border-{s}-width"),
            width.clone().unwrap_or_else(|| "3px".to_owned()),
        ));
        out.push((
            format!("border-{s}-style"),
            style.clone().unwrap_or_else(|| "none".to_owned()),
        ));
        out.push((
            format!("border-{s}-color"),
            col.clone().unwrap_or_else(|| CURRENT_COLOR.to_owned()),
        ));
    }
    Some(out)
}

/// `border-radius: 水平{1,4} [/ 垂直{1,4}]`；单角长属性的计算值是「水平 [垂直]」（相同时只写一个）。
fn expand_radius(value: &str) -> Option<Vec<(String, String)>> {
    let (h, v) = match value.split_once('/') {
        Some((h, v)) => (h.trim(), v.trim()),
        None => (value.trim(), value.trim()),
    };
    let quad = |s: &str| -> Option<[String; 4]> {
        let t: Vec<String> = tokens(s).iter().map(|x| length(x)).collect();
        Some(match t.len() {
            1 => [t[0].clone(), t[0].clone(), t[0].clone(), t[0].clone()],
            2 => [t[0].clone(), t[1].clone(), t[0].clone(), t[1].clone()],
            3 => [t[0].clone(), t[1].clone(), t[2].clone(), t[1].clone()],
            4 => [t[0].clone(), t[1].clone(), t[2].clone(), t[3].clone()],
            _ => return None,
        })
    };
    let h = quad(h)?;
    let v = quad(v)?;
    Some(
        (0..4)
            .map(|i| {
                let val = if h[i] == v[i] {
                    h[i].clone()
                } else {
                    format!("{} {}", h[i], v[i])
                };
                (format!("border-{}-radius", CORNERS[i]), val)
            })
            .collect(),
    )
}

/// `flex`：`none` / `auto` / `initial` 关键字，单个数字为 `n 1 0%`，单个长度为 `1 1 长度`。
fn expand_flex(value: &str) -> Option<Vec<(String, String)>> {
    let t = tokens(value);
    let lower: Vec<String> = t.iter().map(|x| x.to_ascii_lowercase()).collect();
    let (g, s, b) = match lower
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["none"] => ("0".to_owned(), "0".to_owned(), "auto".to_owned()),
        ["auto"] => ("1".to_owned(), "1".to_owned(), "auto".to_owned()),
        [one] if is_number(one) => (number(one), "1".to_owned(), "0%".to_owned()),
        [one] => ("1".to_owned(), "1".to_owned(), length(one)),
        [a, b] if is_number(a) && is_number(b) => (number(a), number(b), "0%".to_owned()),
        [a, b] if is_number(a) => (number(a), "1".to_owned(), length(b)),
        [a, b, c] if is_number(a) && is_number(b) => (number(a), number(b), length(c)),
        _ => return None,
    };
    Some(vec![
        ("flex-grow".to_owned(), g),
        ("flex-shrink".to_owned(), s),
        ("flex-basis".to_owned(), b),
    ])
}

fn expand_flex_flow(value: &str) -> Option<Vec<(String, String)>> {
    let (mut dir, mut wrap) = (None, None);
    for t in tokens(value) {
        let l = t.to_ascii_lowercase();
        match l.as_str() {
            "row" | "row-reverse" | "column" | "column-reverse" if dir.is_none() => dir = Some(l),
            "nowrap" | "wrap" | "wrap-reverse" if wrap.is_none() => wrap = Some(l),
            _ => return None,
        }
    }
    Some(vec![
        (
            "flex-direction".to_owned(),
            dir.unwrap_or_else(|| "row".to_owned()),
        ),
        (
            "flex-wrap".to_owned(),
            wrap.unwrap_or_else(|| "nowrap".to_owned()),
        ),
    ])
}

/// `font` 简写（CSS Fonts 4 §2.7）解析出的各部分，保留作者写的记号（小写化的关键字），
/// 由调用方各自规范化：脚本的简化级联（[`expand_font`]）与排版引擎的样式解析
/// （`fl_engine::style::font_shorthand`）共用这一份语法解析。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontShorthand {
    /// `normal` 以外的 `font-style`（`italic`、`oblique`、`oblique <angle>`）。
    pub style: Option<String>,
    /// `small-caps`（`<font-variant-css2>`）。
    pub variant_caps: Option<String>,
    /// `font-weight`：`bold` / `bolder` / `lighter` 或 `[1, 1000]` 的数字。
    pub weight: Option<String>,
    /// `<font-width-css3>` 关键字。
    pub stretch: Option<String>,
    pub size: String,
    pub line_height: Option<String>,
    /// 字体族列表原文（逗号分隔）。
    pub family: String,
}

/// 解析 `font` 简写：`[ <font-style> || <font-variant-css2> || <font-weight> || <font-width-css3> ]?
/// <font-size> [ / <line-height> ]? <font-family>`。语法不合法时为 `None`（整条声明无效）。
///
/// 含 `var()` / `env()` 的值要等代入后才能解析（pending-substitution），这里返回 `None`；系统字体
/// 关键字（`caption`、`menu` 等）没有确定的字体，同样不展开。
pub fn parse_font_shorthand(value: &str) -> Option<FontShorthand> {
    let tokens = font_tokens(value);
    let mut style: Option<String> = None;
    let mut caps: Option<String> = None;
    let mut weight: Option<String> = None;
    let mut stretch: Option<String> = None;
    let mut normals = 0usize;
    let mut i = 0usize;
    // 字号之前至多四个可选项，`normal` 可以占任意一个槽位。
    while i < tokens.len() && i < 5 {
        let t = tokens[i].to_ascii_lowercase();
        match t.as_str() {
            "normal" => normals += 1,
            "italic" if style.is_none() => style = Some(t),
            "oblique" if style.is_none() => {
                // `oblique <angle>`：紧随的角度属于 font-style。
                match tokens.get(i + 1).map(|a| a.to_ascii_lowercase()) {
                    Some(a) if is_angle(&a) => {
                        style = Some(format!("oblique {a}"));
                        i += 1;
                    }
                    _ => style = Some(t),
                }
            }
            "small-caps" if caps.is_none() => caps = Some(t),
            "bold" | "bolder" | "lighter" if weight.is_none() => weight = Some(t),
            w if weight.is_none() && is_weight_number(w) => weight = Some(t.clone()),
            s if stretch.is_none() && is_stretch_keyword(s) => stretch = Some(t.clone()),
            _ => break,
        }
        i += 1;
    }
    let specified = [&style, &caps, &weight, &stretch]
        .iter()
        .filter(|v| v.is_some())
        .count();
    if specified + normals > 4 {
        return None;
    }
    let size = tokens.get(i)?.clone();
    if !is_font_size(&size) {
        return None;
    }
    i += 1;
    let mut line_height: Option<String> = None;
    if tokens.get(i).map(String::as_str) == Some("/") {
        let height = tokens.get(i + 1)?.to_ascii_lowercase();
        if height != "normal" && !font_length(&height, true) {
            return None;
        }
        line_height = Some(height);
        i += 2;
    }
    let family = tokens.get(i..)?.join(" ");
    font_families(&family)?;
    Some(FontShorthand {
        style,
        variant_caps: caps,
        weight,
        stretch,
        size,
        line_height,
        family,
    })
}

/// 按顶层空白切分，顶层的 `/` 单独成一个记号（引号、括号内不切）。
fn font_tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            cur.push(c);
            if let Some(next) = chars.next() {
                cur.push(next);
            }
            continue;
        }

        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            '/' if depth == 0 => {
                flush(&mut cur, &mut out);
                out.push("/".to_owned());
            }
            c if c.is_ascii_whitespace() && depth == 0 => flush(&mut cur, &mut out),
            _ => cur.push(c),
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn is_angle(s: &str) -> bool {
    if s == "0" {
        return true;
    }
    [
        ("deg", 90.),
        ("grad", 100.),
        ("rad", std::f64::consts::FRAC_PI_2),
        ("turn", 0.25),
    ]
    .iter()
    .any(|(suffix, limit)| {
        s.strip_suffix(suffix)
            .and_then(|n| n.parse::<f64>().ok())
            .is_some_and(|v| v.abs() <= *limit)
    })
}

/// `<font-weight-absolute>` 的数字形式：`[1, 1000]`。
fn is_weight_number(s: &str) -> bool {
    s.parse::<f64>()
        .is_ok_and(|n| n.is_finite() && (1.0..=1000.0).contains(&n))
}

/// `<font-width-css3>`：简写里只认关键字。
fn is_stretch_keyword(s: &str) -> bool {
    matches!(
        s,
        "ultra-condensed"
            | "extra-condensed"
            | "condensed"
            | "semi-condensed"
            | "semi-expanded"
            | "expanded"
            | "extra-expanded"
            | "ultra-expanded"
    )
}

/// `<font-size>`：绝对 / 相对关键字、长度、百分比或数学函数（具体求值交给 `font-size` 长属性）。
fn is_font_size(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    if matches!(
        l.as_str(),
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "larger"
            | "smaller"
    ) {
        return true;
    }
    font_length(&l, false)
}

fn font_length(value: &str, allow_number: bool) -> bool {
    if value.contains('(') {
        return value.ends_with(')')
            && !value.contains("var(")
            && !value.contains("env(")
            && ["calc(", "min(", "max(", "clamp("].iter().any(|prefix| {
                value
                    .strip_prefix(prefix)
                    .is_some_and(|args| args.len() > 1)
            });
    }
    let num = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    let unit = &value[num.len()..];
    let Ok(v) = num.parse::<f64>() else {
        return false;
    };
    if !v.is_finite() || v < 0. || num.ends_with('.') {
        return false;
    }
    if unit.is_empty() {
        return allow_number || v == 0.;
    }
    is_font_unit(unit)
}

fn is_font_unit(unit: &str) -> bool {
    matches!(
        unit,
        "%" | "px"
            | "cm"
            | "mm"
            | "in"
            | "pt"
            | "pc"
            | "q"
            | "em"
            | "ex"
            | "ch"
            | "ic"
            | "lh"
            | "cap"
            | "rem"
            | "rex"
            | "rch"
            | "ric"
            | "rlh"
            | "rcap"
            | "cqw"
            | "cqh"
            | "cqi"
            | "cqb"
            | "cqmin"
            | "cqmax"
    ) || ["v", "sv", "lv", "dv"].iter().any(|prefix| {
        unit.strip_prefix(prefix)
            .is_some_and(|end| matches!(end, "w" | "h" | "i" | "b" | "min" | "max"))
    })
}

/// CSS Fonts 4 §2.1。保留名称是否写作字符串，区分带引号的字体名和通用族。
pub fn font_families(value: &str) -> Option<Vec<(String, bool)>> {
    fl_selectors::parse_name_list(value)?
        .into_iter()
        .map(|name| match name {
            fl_selectors::CssName::Quoted(s) => Some((s, true)),
            fl_selectors::CssName::Identifiers(parts) => {
                if parts.iter().any(|word| {
                    font_keyword(word).is_some() || word.eq_ignore_ascii_case("default")
                }) {
                    return None;
                }
                Some((parts.join(" "), false))
            }
        })
        .collect()
}

/// CSS Fonts 4 §2.7。前七项可由语法指定，其余只复位。font-synthesis 和
/// font-palette 不属于本简写。引擎和脚本共同使用这一张表。
const FONT_SETTABLE: usize = 7;
const FONT_PROPERTIES: [(&str, &str); 19] = [
    ("font-style", "normal"),
    ("font-variant-caps", "normal"),
    ("font-weight", "normal"),
    ("font-stretch", "normal"),
    ("font-size", "medium"),
    ("line-height", "normal"),
    ("font-family", "initial"),
    ("font-variant-ligatures", "normal"),
    ("font-variant-numeric", "normal"),
    ("font-variant-east-asian", "normal"),
    ("font-variant-alternates", "normal"),
    ("font-variant-position", "normal"),
    ("font-variant-emoji", "normal"),
    ("font-size-adjust", "none"),
    ("font-kerning", "auto"),
    ("font-feature-settings", "normal"),
    ("font-variation-settings", "normal"),
    ("font-language-override", "normal"),
    ("font-optical-sizing", "auto"),
];

fn font_keyword(value: &str) -> Option<&'static str> {
    ["inherit", "initial", "unset", "revert", "revert-layer"]
        .into_iter()
        .find(|word| value.eq_ignore_ascii_case(word))
}

/// 展开给层叠使用的指定值。CSS Cascade 5 §3 要求全局关键字传给全部长属性，
/// 包括只能被简写复位的项。无效声明及尚未代入变量的值在这里不展开。
pub fn font_declarations(value: &str) -> Option<Vec<(&'static str, String)>> {
    let value = value.trim();
    if let Some(keyword) = font_keyword(value) {
        return Some(
            FONT_PROPERTIES
                .into_iter()
                .map(|(name, _)| (name, keyword.to_owned()))
                .collect(),
        );
    }
    let mut f = parse_font_shorthand(value)?;
    Some(
        FONT_PROPERTIES
            .into_iter()
            .map(|(name, initial)| {
                let specified = match name {
                    "font-style" => f.style.take(),
                    "font-variant-caps" => f.variant_caps.take(),
                    "font-weight" => f.weight.take(),
                    "font-stretch" => f.stretch.take(),
                    "font-size" => Some(std::mem::take(&mut f.size)),
                    "line-height" => f.line_height.take(),
                    "font-family" => Some(std::mem::take(&mut f.family)),
                    _ => None,
                };
                (name, specified.unwrap_or_else(|| initial.to_owned()))
            })
            .collect(),
    )
}

/// 脚本简化级联再将字重转数字、字宽转百分比、长度规范化。
fn expand_font(value: &str) -> Option<Vec<(String, String)>> {
    Some(
        font_declarations(value)?
            .into_iter()
            .map(|(key, v)| {
                let value = match key {
                    "font-weight" => match v.as_str() {
                        "normal" => "400".to_owned(),
                        "bold" => "700".to_owned(),
                        _ => number(&v),
                    },
                    "font-stretch" => stretch_percent(&v).unwrap_or("100%").to_owned(),
                    "font-size" | "line-height" => length(&v),
                    _ => v,
                };
                (key.to_owned(), value)
            })
            .collect(),
    )
}

fn stretch_percent(s: &str) -> Option<&'static str> {
    Some(match s {
        "ultra-condensed" => "50%",
        "extra-condensed" => "62.5%",
        "condensed" => "75%",
        "semi-condensed" => "87.5%",
        "semi-expanded" => "112.5%",
        "expanded" => "125%",
        "extra-expanded" => "150%",
        "ultra-expanded" => "200%",
        _ => return None,
    })
}

fn expand_list_style(value: &str) -> Option<Vec<(String, String)>> {
    let (mut pos, mut image, mut kind) = (None, None, None);
    let mut nones = 0usize;
    for t in tokens(value) {
        let l = t.to_ascii_lowercase();
        if l == "none" {
            nones += 1;
        } else if (l == "inside" || l == "outside") && pos.is_none() {
            pos = Some(l);
        } else if l.starts_with("url(") && image.is_none() {
            image = Some(t);
        } else if kind.is_none() {
            kind = Some(l);
        } else {
            return None;
        }
    }
    // `none` 先给未指定的类型，再给图片（CSS Lists 3 §6）。
    for _ in 0..nones {
        if kind.is_none() {
            kind = Some("none".to_owned());
        } else if image.is_none() {
            image = Some("none".to_owned());
        } else {
            return None;
        }
    }
    Some(vec![
        (
            "list-style-position".to_owned(),
            pos.unwrap_or_else(|| "outside".to_owned()),
        ),
        (
            "list-style-image".to_owned(),
            image.unwrap_or_else(|| "none".to_owned()),
        ),
        (
            "list-style-type".to_owned(),
            kind.unwrap_or_else(|| "disc".to_owned()),
        ),
    ])
}

fn expand_text_decoration(value: &str) -> Option<Vec<(String, String)>> {
    let mut lines: Vec<String> = Vec::new();
    let (mut style, mut col, mut thickness) = (None, None, None);
    for t in tokens(value) {
        let l = t.to_ascii_lowercase();
        match l.as_str() {
            "underline" | "overline" | "line-through" | "blink" | "none" => lines.push(l),
            "solid" | "double" | "dotted" | "dashed" | "wavy" if style.is_none() => style = Some(l),
            "auto" | "from-font" if thickness.is_none() => thickness = Some(l),
            _ if thickness.is_none() && is_length(&l) => thickness = Some(length(&l)),
            _ if col.is_none() => col = Some(color(&t)),
            _ => return None,
        }
    }
    let line = if lines.is_empty() || lines.iter().all(|l| l == "none") {
        "none".to_owned()
    } else {
        lines.retain(|l| l != "none");
        lines.join(" ")
    };
    Some(vec![
        ("text-decoration-line".to_owned(), line),
        (
            "text-decoration-thickness".to_owned(),
            thickness.unwrap_or_else(|| "auto".to_owned()),
        ),
        (
            "text-decoration-style".to_owned(),
            style.unwrap_or_else(|| "solid".to_owned()),
        ),
        (
            "text-decoration-color".to_owned(),
            col.unwrap_or_else(|| CURRENT_COLOR.to_owned()),
        ),
    ])
}

/// 按顶层逗号切分（括号与引号内的逗号不切），去掉各项首尾空白。
fn split_commas(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for c in value.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur).trim().to_owned()),
            _ => cur.push(c),
        }
    }
    out.push(cur.trim().to_owned());
    out
}

/// 顶层的 `/` 两侧补空白，使它成为独立记号（`center/cover` → `center / cover`）。
fn space_slashes(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for c in value.chars() {
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                out.push(c);
            }
            '(' => {
                depth += 1;
                out.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                out.push(c);
            }
            '/' if depth == 0 => out.push_str(" / "),
            _ => out.push(c),
        }
    }
    out
}

fn is_image(l: &str) -> bool {
    l == "none"
        || [
            "url(",
            "image-set(",
            "-webkit-image-set(",
            "cross-fade(",
            "image(",
        ]
        .iter()
        .any(|p| l.starts_with(p))
        || (l.contains("gradient(") && l.ends_with(')'))
}

fn is_position_token(l: &str) -> bool {
    matches!(l, "left" | "right" | "top" | "bottom" | "center") || is_length(l)
}

/// 背景位置关键字 / 长度的计算值（关键字换成百分比）。
fn position_component(l: &str) -> String {
    match l {
        "left" | "top" => "0%".to_owned(),
        "center" => "50%".to_owned(),
        "right" | "bottom" => "100%".to_owned(),
        other => length(other),
    }
}

/// 1～2 个值的 `<bg-position>` → (x, y) 计算值。3～4 个值（带偏移的边关键字）不展开。
fn position_value(t: &[String]) -> Option<(String, String)> {
    match t {
        [a] => {
            if a == "top" || a == "bottom" {
                Some(("50%".to_owned(), position_component(a)))
            } else {
                Some((position_component(a), "50%".to_owned()))
            }
        }
        [a, b] => {
            let swap = a == "top" || a == "bottom" || b == "left" || b == "right";
            let (x, y) = if swap { (b, a) } else { (a, b) };
            Some((position_component(x), position_component(y)))
        }
        _ => None,
    }
}

/// `<repeat-style>` 的计算值：两值相同折成一个，`repeat no-repeat` 写成 `repeat-x`（反之 `repeat-y`）。
fn repeat_value(t: &[String]) -> Option<String> {
    const ONE: [&str; 4] = ["repeat", "space", "round", "no-repeat"];
    match t {
        [a] if a == "repeat-x" || a == "repeat-y" || ONE.contains(&a.as_str()) => Some(a.clone()),
        [a, b] if ONE.contains(&a.as_str()) && ONE.contains(&b.as_str()) => Some(if a == b {
            a.clone()
        } else if a == "repeat" && b == "no-repeat" {
            "repeat-x".to_owned()
        } else if a == "no-repeat" && b == "repeat" {
            "repeat-y".to_owned()
        } else {
            format!("{a} {b}")
        }),
        _ => None,
    }
}

/// `<bg-size>` 的计算值：`auto auto` 与「长度 auto」省去末尾的 auto。
fn size_value(t: &[String]) -> Option<String> {
    let ok = |s: &str| s == "auto" || is_length(s);
    match t {
        [a] if a == "cover" || a == "contain" || ok(a) => Some(length_or_keyword(a)),
        [a, b] if ok(a) && ok(b) => Some(if b == "auto" {
            length_or_keyword(a)
        } else {
            format!("{} {}", length_or_keyword(a), length_or_keyword(b))
        }),
        _ => None,
    }
}

fn length_or_keyword(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphabetic() || c == '-') {
        s.to_owned()
    } else {
        length(s)
    }
}

/// `background`（CSS Backgrounds 3 §3.10）：逐层解析图像、位置 [/ 尺寸]、平铺、附着、盒子，
/// 颜色只允许出现在最后一层；缺省项复位为初始值。层列表写进各长属性（逗号分隔）。
fn expand_background(value: &str) -> Option<Vec<(String, String)>> {
    let layers = split_commas(value);
    let n = layers.len();
    let mut cols: Vec<Vec<String>> = vec![Vec::with_capacity(n); BACKGROUND_LISTS.len()];
    let mut bg_color: Option<String> = None;
    for (li, layer) in layers.iter().enumerate() {
        let raw: Vec<String> = tokens(&space_slashes(layer));
        if raw.is_empty() {
            return None;
        }
        let low: Vec<String> = raw.iter().map(|x| x.to_ascii_lowercase()).collect();
        let (mut image, mut repeat, mut attach) = (None, None, None);
        let (mut pos, mut size): (Option<(String, String)>, Option<String>) = (None, None);
        let mut boxes: Vec<String> = Vec::new();
        let mut i = 0;
        while i < low.len() {
            let l = low[i].as_str();
            if image.is_none() && is_image(l) {
                image = Some(raw[i].clone());
                i += 1;
            } else if pos.is_none() && is_position_token(l) {
                let start = i;
                while i < low.len() && i - start < 4 && is_position_token(&low[i]) {
                    i += 1;
                }
                pos = Some(position_value(&low[start..i])?);
                if low.get(i).map(String::as_str) == Some("/") {
                    let s0 = i + 1;
                    let mut j = s0;
                    while j < low.len()
                        && j - s0 < 2
                        && (low[j] == "auto"
                            || low[j] == "cover"
                            || low[j] == "contain"
                            || is_length(&low[j]))
                    {
                        j += 1;
                    }
                    size = Some(size_value(&low[s0..j])?);
                    i = j;
                }
            } else if repeat.is_none()
                && matches!(
                    l,
                    "repeat-x" | "repeat-y" | "repeat" | "space" | "round" | "no-repeat"
                )
            {
                let start = i;
                i += 1;
                if !matches!(l, "repeat-x" | "repeat-y")
                    && low.get(i).is_some_and(|next| {
                        matches!(next.as_str(), "repeat" | "space" | "round" | "no-repeat")
                    })
                {
                    i += 1;
                }
                repeat = Some(repeat_value(&low[start..i])?);
            } else if attach.is_none() && matches!(l, "scroll" | "fixed" | "local") {
                attach = Some(l.to_owned());
                i += 1;
            } else if boxes.len() < 2
                && matches!(l, "border-box" | "padding-box" | "content-box" | "text")
            {
                boxes.push(l.to_owned());
                i += 1;
            } else if li + 1 == n && bg_color.is_none() {
                bg_color = Some(color(&raw[i]));
                i += 1;
            } else {
                return None;
            }
        }
        let (origin, clip) = match boxes.as_slice() {
            [] => ("padding-box".to_owned(), "border-box".to_owned()),
            [one] => (one.clone(), one.clone()),
            [o, c, ..] => (o.clone(), c.clone()),
        };
        let (px, py) = pos.unwrap_or_else(|| ("0%".to_owned(), "0%".to_owned()));
        let values = [
            image.unwrap_or_else(|| "none".to_owned()),
            repeat.unwrap_or_else(|| "repeat".to_owned()),
            attach.unwrap_or_else(|| "scroll".to_owned()),
            px,
            py,
            size.unwrap_or_else(|| "auto".to_owned()),
            origin,
            clip,
        ];
        for (col, v) in cols.iter_mut().zip(values) {
            col.push(v);
        }
    }
    let mut out = vec![(
        "background-color".to_owned(),
        bg_color.unwrap_or_else(|| "rgba(0, 0, 0, 0)".to_owned()),
    )];
    for (name, col) in BACKGROUND_LISTS.iter().zip(cols) {
        out.push(((*name).to_owned(), col.join(", ")));
    }
    Some(out)
}

/// `background-position` 长写形式（层列表）→ `background-position-x` / `-y`。
fn expand_background_position(value: &str) -> Option<Vec<(String, String)>> {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for layer in split_commas(value) {
        let t: Vec<String> = tokens(&layer)
            .iter()
            .map(|x| x.to_ascii_lowercase())
            .collect();
        let (x, y) = position_value(&t)?;
        xs.push(x);
        ys.push(y);
    }
    Some(vec![
        ("background-position-x".to_owned(), xs.join(", ")),
        ("background-position-y".to_owned(), ys.join(", ")),
    ])
}

/// `outline`：颜色、样式（含 `auto`，不含 `hidden`）、宽度任意顺序，缺省项复位为初始值。
fn expand_outline(value: &str) -> Option<Vec<(String, String)>> {
    let (mut width, mut style, mut col) = (None, None, None);
    for t in tokens(value) {
        let lower = t.to_ascii_lowercase();
        if style.is_none()
            && (lower == "auto" || (lower != "hidden" && BORDER_STYLES.contains(&lower.as_str())))
        {
            style = Some(lower);
        } else if width.is_none() && is_border_width(&lower) {
            width = Some(border_width(&lower));
        } else if col.is_none() {
            col = Some(color(&t));
        } else {
            return None;
        }
    }
    Some(vec![
        (
            "outline-color".to_owned(),
            col.unwrap_or_else(|| CURRENT_COLOR.to_owned()),
        ),
        (
            "outline-style".to_owned(),
            style.unwrap_or_else(|| "none".to_owned()),
        ),
        (
            "outline-width".to_owned(),
            width.unwrap_or_else(|| "3px".to_owned()),
        ),
    ])
}

/// 非简写的声明值：颜色类属性规整成 `rgb()`，长度类把裸 0 写成 `0px`。
fn normalize_longhand(name: &str, value: &str) -> String {
    if name == "color" || name.ends_with("-color") {
        return color(value);
    }
    if (name.starts_with("border-") || name == "outline-width") && name.ends_with("-width") {
        return border_width(&value.to_ascii_lowercase());
    }
    if name == "background-repeat" || name == "background-size" {
        let layers: Vec<String> = split_commas(value)
            .iter()
            .map(|layer| {
                let t: Vec<String> = tokens(layer)
                    .iter()
                    .map(|x| x.to_ascii_lowercase())
                    .collect();
                if name == "background-repeat" {
                    repeat_value(&t).unwrap_or_else(|| layer.trim().to_owned())
                } else {
                    size_value(&t).unwrap_or_else(|| layer.trim().to_owned())
                }
            })
            .collect();
        return layers.join(", ");
    }
    if name.starts_with("scroll-margin-")
        || name.starts_with("scroll-padding-")
        || name.starts_with("margin-")
        || name.starts_with("padding-")
        || name.ends_with("-radius")
    {
        return length(value);
    }
    if name == "background-image" || name == "list-style-image" || name == "border-image-source" {
        return gradient_colors(value);
    }
    value.to_owned()
}

/// 渐变色标的计算值：Blink `CSSGradientValue` 计算时把色标解析成 `Color`，序列化写成
/// `rgb()` / `rgba()`（CfT 158 实测 `linear-gradient(#fff, #eee)` 读回
/// `linear-gradient(rgb(255, 255, 255), rgb(238, 238, 238))`）。只改写 `*gradient(` 函数参数里的
/// `#hex` 与颜色名，`url()` 与其余记号原样保留。
fn gradient_colors(value: &str) -> String {
    if !value.to_ascii_lowercase().contains("gradient(") {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    // 每层括号是否属于渐变函数（url( 等其他函数里不改写）。
    let mut stack: Vec<bool> = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String, stack: &[bool]| {
        if word.is_empty() {
            return;
        }
        if stack.last() == Some(&true) {
            out.push_str(&color(word));
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in value.chars() {
        match c {
            '(' => {
                let gradient = word.to_ascii_lowercase().ends_with("gradient");
                out.push_str(&word);
                word.clear();
                out.push(c);
                stack.push(gradient);
            }
            ')' => {
                flush(&mut word, &mut out, &stack);
                out.push(c);
                stack.pop();
            }
            ',' | '/' => {
                flush(&mut word, &mut out, &stack);
                out.push(c);
            }
            c if c.is_whitespace() => {
                flush(&mut word, &mut out, &stack);
                out.push(c);
            }
            _ => word.push(c),
        }
    }
    flush(&mut word, &mut out, &stack);
    out
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.parse::<f64>().is_ok_and(f64::is_finite)
}

/// 数字的计算值序列化（去掉多余的 `+`、末尾的 0）。
fn number(s: &str) -> String {
    match s.parse::<f64>() {
        Ok(v) if v == v.trunc() && v.abs() < 1e15 => format!("{}", v as i64),
        Ok(v) => format!("{v}"),
        Err(_) => s.to_owned(),
    }
}

fn is_length(s: &str) -> bool {
    let split = s
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let Ok(v) = num.parse::<f64>() else {
        return false;
    };
    if unit.is_empty() {
        return v == 0.0;
    }
    matches!(
        unit,
        "px" | "em"
            | "rem"
            | "ex"
            | "ch"
            | "vw"
            | "vh"
            | "vmin"
            | "vmax"
            | "pt"
            | "pc"
            | "cm"
            | "mm"
            | "in"
            | "q"
            | "%"
    )
}

/// 长度：裸 0 写成 `0px`，其余原样（相对单位没有上下文可解析）。
fn length(s: &str) -> String {
    let t = s.trim();
    if t.parse::<f64>() == Ok(0.0) {
        "0px".to_owned()
    } else {
        t.to_ascii_lowercase()
    }
}

fn is_border_width(s: &str) -> bool {
    matches!(s, "thin" | "medium" | "thick") || is_length(s)
}

/// 边框宽度关键字的计算值（CSS Backgrounds 3：thin 1px、medium 3px、thick 5px）。
fn border_width(s: &str) -> String {
    match s {
        "thin" => "1px".to_owned(),
        "medium" => "3px".to_owned(),
        "thick" => "5px".to_owned(),
        other => length(other),
    }
}

/// 颜色规整成 Blink 的计算值序列化：`#rgb` / `#rrggbb` / 常用颜色名转 `rgb()`，带透明度的转
/// `rgba()`；`currentcolor` 保留为哨兵；其余原样。
fn color(s: &str) -> String {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    if lower == CURRENT_COLOR {
        return CURRENT_COLOR.to_owned();
    }
    let rgba: Option<[u8; 4]> = if let Some(hex) = lower.strip_prefix('#') {
        parse_hex(hex)
    } else {
        named_color(&lower)
    };
    rgba.map_or_else(|| t.to_owned(), serialize_rgba)
}

/// Blink `Color::SerializeAsCSSColor` 的传统 sRGB 形式：不透明写 `rgb(r, g, b)`，
/// 带透明度写 `rgba(r, g, b, a)`（alpha 见 [`alpha`]）。
fn serialize_rgba([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 {
        format!("rgb({r}, {g}, {b})")
    } else {
        format!("rgba({r}, {g}, {b}, {})", alpha(a))
    }
}

/// 行内样式声明块（`el.style`、`style` 属性经 CSSOM 改写后）里单个声明值的序列化。
///
/// 对齐 Blink：解析后颜色值以 `CSSColor` 保存，序列化时一律走 [`serialize_rgba`]——
/// `#rgb` / `#rrggbb` / `#rgba` / `#rrggbbaa` 与 `rgb()` / `rgba()` 函数都写成 `rgb()`（不透明）或
/// `rgba()`（带透明度）；颜色名、`currentcolor`、`transparent` 等关键字以 `CSSIdentifierValue`
/// 保存，按原样写回。识别不了的值也原样保留。
pub fn specified_value(name: &str, value: &str) -> String {
    if name == "color" || name.ends_with("-color") {
        let lower = value.trim().to_ascii_lowercase();
        let rgba = match lower.strip_prefix('#') {
            Some(hex) => parse_hex(hex),
            None => parse_rgb_function(&lower),
        };
        if let Some(rgba) = rgba {
            return serialize_rgba(rgba);
        }
    }
    value.to_owned()
}

/// 解析 `rgb()` / `rgba()`（CSS Color 4 §5.1）：逗号分隔的传统语法要求三个通道同为数字或同为
/// 百分比；空格分隔的现代语法允许混用，alpha 在 `/` 之后。通道夹到 0～255 后四舍五入，
/// alpha 夹到 0～1 后量化到 8 位（Blink 的 `Color` 按 8 位通道序列化）。
/// 含 `none`、`calc()` 等暂不支持的写法返回 `None`（调用方原样保留）。
fn parse_rgb_function(s: &str) -> Option<[u8; 4]> {
    let inner = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let (channels, alpha_part): (Vec<&str>, Option<&str>) = if inner.contains(',') {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        match parts.as_slice() {
            [r, g, b] => (vec![*r, *g, *b], None),
            [r, g, b, a] => (vec![*r, *g, *b], Some(*a)),
            _ => return None,
        }
    } else {
        let (rgb, a) = match inner.split_once('/') {
            Some((rgb, a)) => (rgb, Some(a.trim())),
            None => (inner, None),
        };
        (rgb.split_ascii_whitespace().collect(), a)
    };
    if channels.len() != 3 {
        return None;
    }
    if inner.contains(',') {
        let percents = channels.iter().filter(|c| c.ends_with('%')).count();
        if percents != 0 && percents != 3 {
            return None;
        }
    }
    let channel = |c: &str| -> Option<u8> {
        let v = match c.strip_suffix('%') {
            Some(p) => css_number(p)? / 100.0 * 255.0,
            None => css_number(c)?,
        };
        Some(v.clamp(0.0, 255.0).round() as u8)
    };
    let a = match alpha_part {
        None => 255,
        Some(a) => {
            let v = match a.strip_suffix('%') {
                Some(p) => css_number(p)? / 100.0,
                None => css_number(a)?,
            };
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    };
    Some([
        channel(channels[0])?,
        channel(channels[1])?,
        channel(channels[2])?,
        a,
    ])
}

/// CSS `<number>`：可带符号、小数与指数，不接受 `inf` / `nan` 等非 CSS 写法。
fn css_number(s: &str) -> Option<f64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// alpha 取能经 8 位往返的最短两位小数，否则三位（Blink 的颜色序列化）。
fn alpha(a: u8) -> String {
    let f = f64::from(a) / 255.0;
    let two = (f * 100.0).round() / 100.0;
    let v = if (two * 255.0).round() as u8 == a {
        two
    } else {
        (f * 1000.0).round() / 1000.0
    };
    let mut s = format!("{v}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
    }
    s
}

fn parse_hex(hex: &str) -> Option<[u8; 4]> {
    let digit = |c: u8| -> Option<u8> { (c as char).to_digit(16).map(|d| d as u8) };
    let b = hex.as_bytes();
    let short = |i: usize| -> Option<u8> { digit(b[i]).map(|d| d * 17) };
    let long = |i: usize| -> Option<u8> { Some(digit(b[i])? * 16 + digit(b[i + 1])?) };
    Some(match b.len() {
        3 => [short(0)?, short(1)?, short(2)?, 255],
        4 => [short(0)?, short(1)?, short(2)?, short(3)?],
        6 => [long(0)?, long(2)?, long(4)?, 255],
        8 => [long(0)?, long(2)?, long(4)?, long(6)?],
        _ => return None,
    })
}

fn named_color(name: &str) -> Option<[u8; 4]> {
    Some(match name {
        "transparent" => [0, 0, 0, 0],
        "black" => [0, 0, 0, 255],
        "white" => [255, 255, 255, 255],
        "red" => [255, 0, 0, 255],
        "green" => [0, 128, 0, 255],
        "blue" => [0, 0, 255, 255],
        "gray" | "grey" => [128, 128, 128, 255],
        "silver" => [192, 192, 192, 255],
        "maroon" => [128, 0, 0, 255],
        "navy" => [0, 0, 128, 255],
        "teal" => [0, 128, 128, 255],
        "olive" => [128, 128, 0, 255],
        "purple" => [128, 0, 128, 255],
        "orange" => [255, 165, 0, 255],
        "yellow" => [255, 255, 0, 255],
        "lightgray" | "lightgrey" => [211, 211, 211, 255],
        "darkgray" | "darkgrey" => [169, 169, 169, 255],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specified_colors_serialize_like_blink_cssom() {
        let v = |name: &str, value: &str| specified_value(name, value);
        assert_eq!(v("background-color", "#eef"), "rgb(238, 238, 255)");
        assert_eq!(v("color", "#1D4E89"), "rgb(29, 78, 137)");
        assert_eq!(v("border-top-color", "#00000080"), "rgba(0, 0, 0, 0.5)");
        assert_eq!(v("color", "#f008"), "rgba(255, 0, 0, 0.533)");
        assert_eq!(v("color", "rgb(1,2,3)"), "rgb(1, 2, 3)");
        assert_eq!(v("color", "rgba(1, 2, 3, 1)"), "rgb(1, 2, 3)");
        assert_eq!(v("color", "rgba(1, 2, 3, 0.25)"), "rgba(1, 2, 3, 0.25)");
        assert_eq!(
            v("color", "rgb(300 -4 12.6 / 50%)"),
            "rgba(255, 0, 13, 0.5)"
        );
        assert_eq!(v("color", "rgb(100%, 50%, 0%)"), "rgb(255, 128, 0)");
        // 关键字与识别不了的值原样保留；非颜色属性不动。
        assert_eq!(v("color", "red"), "red");
        assert_eq!(v("color", "currentcolor"), "currentcolor");
        assert_eq!(v("background-color", "transparent"), "transparent");
        assert_eq!(v("color", "rgb(1, 2%, 3)"), "rgb(1, 2%, 3)");
        assert_eq!(v("color", "rgb(none 2 3)"), "rgb(none 2 3)");
        assert_eq!(v("width", "#eef"), "#eef");
    }

    fn cascade(decls: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        for (k, v) in decls {
            apply_declaration(&mut m, k, v);
        }
        add_initial_longhands(&mut m);
        resolve_current_color(&mut m);
        serialize_shorthands(&mut m);
        m
    }

    #[test]
    fn sides_collapse_like_blink_quads() {
        let m = cascade(&[
            ("margin", "0 4px"),
            ("margin-left", "2px"),
            ("padding", "1px"),
        ]);
        assert_eq!(m["margin-top"], "0px");
        assert_eq!(m["margin"], "0px 4px 0px 2px");
        assert_eq!(m["padding"], "1px");
        let m = cascade(&[("margin", "1px 2px 3px 2px")]);
        assert_eq!(m["margin"], "1px 2px 3px");
    }

    #[test]
    fn border_needs_four_equal_sides() {
        let m = cascade(&[("color", "#123"), ("border", "2px dashed")]);
        assert_eq!(m["border-left"], "2px dashed rgb(17, 34, 51)");
        assert_eq!(m["border"], "2px dashed rgb(17, 34, 51)");
        assert_eq!(m["border-width"], "2px");
        let m = cascade(&[("border", "2px solid red"), ("border-top-style", "none")]);
        assert_eq!(m["border-top-width"], "0px");
        assert_eq!(m["border"], "");
        assert_eq!(m["border-style"], "none solid solid");
    }

    #[test]
    fn radius_font_flex_and_lists() {
        let m = cascade(&[("border-radius", "4px 4px 0 0")]);
        assert_eq!(m["border-radius"], "4px 4px 0px 0px");
        let m = cascade(&[("border-radius", "6px / 3px")]);
        assert_eq!(m["border-top-left-radius"], "6px 3px");
        assert_eq!(m["border-radius"], "6px / 3px");
        let m = cascade(&[("font", "italic bold 14px/20px Georgia, serif")]);
        assert_eq!(m["font"], "italic 700 14px / 20px Georgia, serif");
        let m = cascade(&[("flex", "1"), ("flex-flow", "column wrap")]);
        assert_eq!(m["flex"], "1 1 0%");
        assert_eq!(m["flex-flow"], "column wrap");
        let m = cascade(&[("list-style", "none inside")]);
        assert_eq!(m["list-style"], "inside none none");
        let m = cascade(&[("overflow", "hidden auto"), ("gap", "4px")]);
        assert_eq!(m["overflow"], "hidden auto");
        assert_eq!(m["gap"], "4px");
        assert!(is_shorthand("margin") && !is_shorthand("margin-top"));
    }

    #[test]
    fn background_and_outline_serialize_like_blink() {
        let m = cascade(&[]);
        assert_eq!(
            m["background"],
            "rgba(0, 0, 0, 0) none repeat scroll 0% 0% / auto padding-box border-box"
        );
        // CfT 158 实测：outline-width 不随 outline-style: none 归零（初始值 medium = 3px）。
        assert_eq!(m["outline"], "rgb(0, 0, 0) none 3px");
        let m = cascade(&[(
            "background",
            "#f00 url(a.png) no-repeat center / 10px content-box",
        )]);
        assert_eq!(
            m["background"],
            "rgb(255, 0, 0) url(a.png) no-repeat scroll 50% 50% / 10px content-box content-box"
        );
        assert_eq!(m["background-position"], "50% 50%");
        let m = cascade(&[(
            "background",
            "url(a.png) repeat-x, url(b.png) right top blue",
        )]);
        assert_eq!(
            m["background"],
            "url(a.png) repeat-x scroll 0% 0% / auto padding-box border-box, \
             rgb(0, 0, 255) url(b.png) repeat scroll 100% 0% / auto padding-box border-box"
        );
        let m = cascade(&[("color", "#123"), ("outline", "dashed 2px")]);
        assert_eq!(m["outline"], "rgb(17, 34, 51) dashed 2px");
        let m = cascade(&[("outline", "thick solid red"), ("outline-style", "none")]);
        assert_eq!(m["outline-width"], "5px");
        let m = cascade(&[(
            "background",
            "linear-gradient(#fff, #eee) repeat-x, url(a.png)",
        )]);
        assert_eq!(
            m["background-image"],
            "linear-gradient(rgb(255, 255, 255), rgb(238, 238, 238)), url(a.png)"
        );
        assert!(is_shorthand("background-position") && !is_shorthand("background-position-x"));
    }
}
