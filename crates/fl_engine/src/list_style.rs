//! CSS Lists 3 §3.1。简写在所有记号通过语法检查后才同时覆盖三项长属性。
//! 列表图片与生成内容共享图片选择、相对长度上下文和样式表来源。
use super::{
    css_url,
    image_style::{self, ImageValue},
    split_top_level_ws, ComputedStyle, LengthContext, ListStylePosition, ListStyleType,
};
use std::sync::Arc;

fn parse_list_style_type(val: &str) -> Option<ListStyleType> {
    let val = val.trim();
    match val.to_ascii_lowercase().as_str() {
        "none" => Some(ListStyleType::None),
        "disc" => Some(ListStyleType::Disc),
        "circle" => Some(ListStyleType::Circle),
        "square" => Some(ListStyleType::Square),
        "disclosure-closed" => Some(ListStyleType::DisclosureClosed),
        "disclosure-open" => Some(ListStyleType::DisclosureOpen),
        // `symbols()` 匿名样式与任意 `<counter-style-name>`；未定义的名字在生成时按 decimal。
        lower if lower.starts_with("symbols(") => {
            crate::counter_style::anonymous(val).map(|_| ListStyleType::Counter(val.to_owned()))
        }
        _ if crate::counter_style::is_custom_ident(val) => Some(ListStyleType::Counter(
            crate::counter_style::normalize_name(val).into_owned(),
        )),
        _ => None,
    }
}

fn parse_list_style_position(val: &str) -> Option<ListStylePosition> {
    match val.trim().to_ascii_lowercase().as_str() {
        "outside" => Some(ListStylePosition::Outside),
        "inside" => Some(ListStylePosition::Inside),
        _ => None,
    }
}

#[derive(Default)]
struct Marker {
    kind: Option<(ListStyleType, Option<String>)>,
    position: Option<ListStylePosition>,
    image: Option<Arc<ImageValue>>,
}

fn marker_type(token: &str) -> Option<(ListStyleType, Option<String>)> {
    if let Some(text) = css_url::string(token) {
        return Some((ListStyleType::None, Some(text)));
    }
    Some((parse_list_style_type(token)?, None))
}

fn shorthand(raw: &str, ctx: LengthContext) -> Option<Marker> {
    let tokens = split_top_level_ws(raw);
    if !(1..=3).contains(&tokens.len()) {
        return None;
    }
    let mut m = Marker::default();
    let mut none = 0;
    for token in tokens {
        if token.eq_ignore_ascii_case("none") {
            none += 1;
        } else if let Some(pos) = parse_list_style_position(token) {
            if m.position.replace(pos).is_some() {
                return None;
            }
        } else if let Some(image) = image_style::parse_generated(token, ctx) {
            if m.image.replace(Arc::new(image)).is_some() {
                return None;
            }
        } else if m.kind.replace(marker_type(token)?).is_some() {
            return None;
        }
    }
    // 一个 none 优先填补缺省的类型。给定类型后它只表示没有标记图片。
    if none > usize::from(m.kind.is_none()) + usize::from(m.image.is_none()) {
        return None;
    }
    if none > 0 && m.kind.is_none() {
        m.kind = Some((ListStyleType::None, None));
    }
    Some(m)
}

fn parse(key: &str, val: &str, ctx: LengthContext) -> Option<Marker> {
    let mut m = Marker::default();
    match key {
        "list-style" => return shorthand(val, ctx),
        "list-style-type" => m.kind = Some(marker_type(val)?),
        "list-style-position" => m.position = Some(parse_list_style_position(val)?),
        "list-style-image" => {
            if !val.eq_ignore_ascii_case("none") {
                m.image = Some(Arc::new(image_style::parse_generated(val, ctx)?));
            }
        }
        _ => return None,
    }
    Some(m)
}

pub(super) fn supported(key: &str, val: &str, ctx: LengthContext) -> bool {
    parse(key, val, ctx).is_some()
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !matches!(
        key,
        "list-style" | "list-style-type" | "list-style-position" | "list-style-image"
    ) {
        return false;
    }
    let m = match val.to_ascii_lowercase().as_str() {
        "initial" => Marker::default(),
        "inherit" | "unset" => Marker {
            kind: Some((parent.list_style_type.clone(), parent.marker_string.clone())),
            position: Some(parent.list_style_position),
            image: parent.list_style_image.clone(),
        },
        _ => match parse(key, val, ctx) {
            Some(m) => m,
            None => return false,
        },
    };
    if matches!(key, "list-style" | "list-style-type") {
        (style.list_style_type, style.marker_string) =
            m.kind.unwrap_or((ListStyleType::Disc, None));
    }
    if matches!(key, "list-style" | "list-style-position") {
        style.list_style_position = m.position.unwrap_or(ListStylePosition::Outside);
    }
    if matches!(key, "list-style" | "list-style-image") {
        style.list_style_image = m.image;
    }
    true
}
