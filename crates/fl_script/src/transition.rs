//! 过渡的支持探测、计算样式和事件交付共用一套声明展开与列表配对。
pub(crate) mod inline;
mod syntax;
mod time;
pub(crate) mod variables;
use std::rc::Rc;
use variables::Map;

const FIELDS: [&str; 5] = [
    "transition-property",
    "transition-duration",
    "transition-delay",
    "transition-timing-function",
    "transition-behavior",
];
const INITIAL: [&str; 5] = ["all", "0s", "0s", "ease", "normal"];

pub(crate) fn canonical(key: &str) -> Option<&str> {
    let name = key.strip_prefix("-webkit-").unwrap_or(key);
    if name == "transition-behavior" && name != key {
        return None;
    }
    (name == "transition" || FIELDS.contains(&name)).then_some(name)
}

fn wide(value: &str) -> bool {
    matches!(
        value,
        "inherit" | "revert" | "revert-layer" | "initial" | "unset"
    )
}

/// 已识别的名称返回声明是否合法。其他属性交回原有探测器处理。
pub fn supports(name: &str, value: &str) -> Option<bool> {
    let name = canonical(name)?;
    let lower = value.trim().to_ascii_lowercase();
    Some(
        wide(&lower)
            || (lower.contains("var(") && variables::valid(value))
            || syntax::parse(name, value).is_some(),
    )
}

fn reset(out: &mut Map, name: &str, parent: Option<&Map>) {
    for (field, default) in FIELDS.into_iter().zip(INITIAL) {
        if name == "transition" || name == field {
            let value = parent
                .and_then(|p| p.get(field))
                .map_or(default, String::as_str);
            out.insert(field.into(), value.into());
        }
    }
}

pub(crate) fn defaults(map: &mut Map) {
    for (name, value) in FIELDS.into_iter().zip(INITIAL) {
        map.entry(name.into()).or_insert_with(|| value.into());
    }
}

#[derive(Default)]
pub(crate) struct Inherited {
    vars: variables::Environment,
    fields: Map,
}

pub(crate) fn depends_on_parent(name: &str, value: &str) -> bool {
    canonical(name).is_some()
        && (value.eq_ignore_ascii_case("inherit") || value.to_ascii_lowercase().contains("var("))
}

impl Inherited {
    pub(crate) fn cascade(&mut self, declarations: &[crate::dom::Cascaded]) {
        self.vars.push(declarations);
        let mut fields = Map::new();
        for d in declarations {
            let (k, v) = (&d.name, &d.value);
            let Some(name) = canonical(k) else {
                continue;
            };
            let pending = v.to_ascii_lowercase().contains("var(");
            if pending && !variables::valid(v) {
                continue;
            }
            let raw;
            let value = if pending {
                raw = self.vars.substitute(v).unwrap_or_default();
                raw.trim()
            } else {
                v
            };
            let lower = value.to_ascii_lowercase();
            if wide(&lower) {
                reset(
                    &mut fields,
                    name,
                    (lower == "inherit").then_some(&self.fields),
                );
            } else if let Some(values) =
                syntax::parse(if d.from_shorthand { "transition" } else { name }, value)
            {
                for (key, raw) in values {
                    if d.from_shorthand && key != name {
                        continue;
                    }
                    let value = syntax::computed(key, raw);
                    fields.insert(key.into(), value);
                }
            } else if pending {
                // 自定义属性代入后才失效，已赢得层叠的声明按 unset 处理。
                reset(&mut fields, name, None);
            }
        }
        self.fields = fields;
    }

    pub(crate) fn publish(self, map: &mut Map) {
        map.extend(self.fields);
    }
}

struct Lists<'a> {
    fields: [Vec<&'a str>; 5],
}

impl<'a> Lists<'a> {
    fn new(map: &'a Map) -> Self {
        let fields = std::array::from_fn(|i| {
            map.get(FIELDS[i])
                .and_then(|s| syntax::split(s, true))
                .unwrap_or_else(|| vec![INITIAL[i]])
        });
        Self { fields }
    }

    fn rows(&self) -> impl Iterator<Item = [&'a str; 5]> + '_ {
        // CSS Transitions §2。列表长度由属性决定，其他列表逐项循环或截断。
        (0..self.fields[0].len()).map(|i| {
            std::array::from_fn(|k| {
                let list = &self.fields[k];
                list[i % list.len()]
            })
        })
    }
}

fn serialize([prop, duration, delay, easing, behavior]: [&str; 5]) -> String {
    let mut result = Vec::new();
    if prop != "all" {
        result.push(prop);
    }
    if duration != "0s" || delay != "0s" {
        result.push(duration);
    }
    if easing != "ease" {
        result.push(easing);
    }
    if delay != "0s" {
        result.push(delay);
    }
    if behavior != "normal" {
        result.push(behavior);
    }
    if result.is_empty() {
        "all".into()
    } else {
        result.join(" ")
    }
}

pub(crate) fn serialize_shorthand(map: &mut Map, limit: usize) -> Option<()> {
    // 计算值简写可能把单条很长的缓动曲线重复到数万个属性。按实际返回的字节数
    // 检查页面内存上限，避免在 Rust 侧先构建一个超出整个脚本堆的临时列表。
    let mut value = String::new();
    for row in Lists::new(map).rows() {
        let part = serialize(row);
        let separator = if value.is_empty() { "" } else { ", " };
        let need = value
            .len()
            .checked_add(separator.len())?
            .checked_add(part.len())?;
        if need > limit {
            return None;
        }
        value.push_str(separator);
        value.push_str(&part);
    }
    map.insert("transition".into(), value);
    Some(())
}

#[derive(Debug, Clone)]
pub(crate) struct TransitionSpec {
    pub property: String,
    pub duration: f64,
    pub delay: f64,
    pub easing: Rc<str>,
    pub discrete: bool,
}

pub(crate) fn transitions(map: &Map) -> Vec<TransitionSpec> {
    if !map.contains_key("transition") && !FIELDS.iter().any(|k| map.contains_key(*k)) {
        return Vec::new();
    }
    let mut expanded;
    let map = if let Some(short) = map.get("transition") {
        expanded = syntax::parse("transition", short)
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect::<Map>();
        for key in FIELDS {
            if let Some(value) = map.get(key) {
                expanded.insert(key.into(), value.clone());
            }
        }
        &expanded
    } else {
        map
    };
    let lists = Lists::new(map);
    // 属性按序覆盖。其他列只解码一次，长缓动曲线按列共享，循环取值不重复分配源码。
    let times = |index: usize| {
        lists.fields[index]
            .iter()
            .map(|v| time::seconds(v, index == 1).map(|s| s * 1000.))
            .collect::<Vec<_>>()
    };
    let durations = times(1);
    let delays = times(2);
    let easings: Vec<Rc<str>> = lists.fields[3].iter().copied().map(Rc::from).collect();
    lists
        .rows()
        .enumerate()
        .filter_map(|(i, [p, _, _, _, behavior])| {
            if p == "none" {
                return None;
            }
            Some(TransitionSpec {
                property: p.to_owned(),
                duration: durations[i % durations.len()]?,
                delay: delays[i % delays.len()]?,
                easing: Rc::clone(&easings[i % easings.len()]),
                discrete: behavior == "allow-discrete",
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_easing_shares_the_column_and_limits_only_serialization() {
        let mut map = Map::from([
            (
                "transition-property".into(),
                vec!["opacity"; 2048].join(", "),
            ),
            ("transition-duration".into(), "1s, 2s".into()),
            (
                "transition-timing-function".into(),
                "cubic-bezier(0, 0, 1, 1)".into(),
            ),
        ]);
        let entries = transitions(&map);
        assert_eq!(entries.len(), 2048);
        assert_eq!(entries[2047].duration, 2000.);
        assert!(Rc::ptr_eq(&entries[0].easing, &entries[2047].easing));
        assert!(serialize_shorthand(&mut map, 4096).is_none());
        assert!(!map.contains_key("transition"));
        serialize_shorthand(&mut map, usize::MAX).unwrap();
        let size = map["transition"].len();
        assert!(serialize_shorthand(&mut map, size).is_some());
        assert!(serialize_shorthand(&mut map, size - 1).is_none());
    }
}
