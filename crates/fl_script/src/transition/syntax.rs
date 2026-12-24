//! 过渡的声明语法。每次先验证完整的列表，再把有效声明展开成长属性。
//! CSS Transitions 1 §2.1–2.5、Level 2 §2.5–2.6。
use super::{time::seconds, FIELDS, INITIAL};
use crate::easing::{Easing, StepPosition};
use crate::interrupt::Poller;

type Values = [String; 5];

/// 只在顶层分隔。CSS 十六进制转义后可吃掉一个空白，转义的逗号不分隔列表。
fn escape_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    if matches!(bytes.get(i), None | Some(b'\r' | b'\n' | b'\x0c')) {
        return None;
    }
    let start = i;
    while i - start < 6 && bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
        i += 1;
    }
    if i == start || bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    Some(i)
}

pub(super) fn split(s: &str, commas: bool) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut poll = Poller::new();
    let mut i = 0;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if poll.tick() {
            return None;
        }
        let c = bytes[i];
        match c {
            b'\\' => {
                i = escape_end(bytes, i + 1)?;
                continue;
            }
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1)?,
            _ if depth == 0
                && if commas {
                    c == b','
                } else {
                    c.is_ascii_whitespace()
                } =>
            {
                let item = s[start..i].trim();
                if commas && item.is_empty() {
                    return None;
                }
                if !item.is_empty() {
                    out.push(item);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let item = s[start..].trim();
    if depth > 0 || (commas && item.is_empty()) {
        return None;
    }
    if !item.is_empty() {
        out.push(item);
    }
    (!out.is_empty()).then_some(out)
}

fn property(raw: &str) -> Option<String> {
    let name = fl_selectors::parse_identifier(raw)?;
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "initial" | "unset" | "inherit" | "revert" | "revert-layer" | "default" => None,
        _ if name.starts_with("--") => Some(raw.to_owned()),
        _ if name.contains(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') => {
            Some(raw.to_owned())
        }
        _ => Some(lower),
    }
}

fn behavior(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    matches!(lower.as_str(), "normal" | "allow-discrete").then_some(lower)
}

fn timing(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    match Easing::parse(&lower)? {
        Easing::Steps { count, position } => {
            let param = match position {
                StepPosition::End => "",
                StepPosition::None => ", jump-none",
                StepPosition::Both => ", jump-both",
                StepPosition::Start if lower.contains("jump-start") => ", jump-start",
                StepPosition::Start => ", start",
            };
            Some(format!("steps({count}{param})"))
        }
        Easing::CubicBezier(_) if lower.starts_with("cubic-bezier(") => {
            let args = lower
                .strip_prefix("cubic-bezier(")?
                .strip_suffix(')')?
                .split(',')
                .map(|s| crate::easing::parse_number(s).map(|v| v.to_string()))
                .collect::<Option<Vec<_>>>()?;
            Some(format!("cubic-bezier({})", args.join(", ")))
        }
        Easing::Points(points) => {
            let stops = points
                .iter()
                .map(|(input, output)| format!("{output} {}%", input * 100.))
                .collect::<Vec<_>>();
            Some(format!("linear({})", stops.join(", ")))
        }
        _ => Some(lower),
    }
}

fn time(raw: &str, duration: bool) -> Option<String> {
    let seconds = seconds(raw, duration)?;
    if let Some(n) = raw.to_ascii_lowercase().strip_suffix("ms") {
        let value = crate::easing::parse_number(n)?;
        return Some(format!("{value}ms"));
    }
    Some(if seconds == 0.0 {
        "0s".into()
    } else {
        format!("{seconds}s")
    })
}

pub(super) fn computed(name: &str, raw: String) -> String {
    if !matches!(name, "transition-duration" | "transition-delay") || !raw.contains("ms") {
        return raw;
    }
    raw.split(", ")
        .map(|value| {
            if let Some(s) = seconds(value, false) {
                format!("{s}s")
            } else {
                value.into()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn field(index: usize, raw: &str) -> Option<String> {
    match index {
        0 => property(raw),
        1 => time(raw, true),
        2 => time(raw, false),
        3 => timing(raw),
        4 => behavior(raw),
        _ => None,
    }
}

#[derive(Default)]
struct Item {
    values: [Option<String>; 5],
}

impl Item {
    // 时间按出现顺序绑定。缓动和行为的关键字先填各自的槽位，
    // 槽位已占用时，同名标识符才可解释为属性名。
    fn consume(&mut self, token: &str) -> Option<()> {
        let time_index = if self.values[1].is_none() { 1 } else { 2 };
        for index in [time_index, 3, 4, 0] {
            if self.values[index].is_some() {
                continue;
            }
            if let Some(value) = field(index, token) {
                self.values[index] = Some(value);
                return Some(());
            }
        }
        None
    }

    fn parse(raw: &str) -> Option<Values> {
        let mut item = Self::default();
        for token in split(raw, false)? {
            item.consume(token)?;
        }
        Some(std::array::from_fn(|i| {
            item.values[i].take().unwrap_or_else(|| INITIAL[i].into())
        }))
    }
}

fn longhand(index: usize, items: &[&str]) -> Option<String> {
    let mut out = String::new();
    for item in items {
        let parsed = field(index, item)?;
        if index == 0 && items.len() > 1 && parsed == "none" {
            return None;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&parsed);
    }
    Some(out)
}

/// 不让无效项或重复分量的部分结果进入级联。
pub(super) fn parse(name: &str, raw: &str) -> Option<Vec<(&'static str, String)>> {
    let items = split(raw, true)?;
    if name != "transition" {
        let index = FIELDS.iter().position(|v| *v == name)?;
        return Some(vec![(FIELDS[index], longhand(index, &items)?)]);
    }
    let mut expanded = Values::default();
    for item in &items {
        let values = Item::parse(item)?;
        if items.len() > 1 && values[0] == "none" {
            return None;
        }
        for (list, value) in expanded.iter_mut().zip(values) {
            if !list.is_empty() {
                list.push_str(", ");
            }
            list.push_str(&value);
        }
    }
    Some(FIELDS.into_iter().zip(expanded).collect())
}
