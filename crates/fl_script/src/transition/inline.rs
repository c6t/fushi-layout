//! CSSOM 行内声明与计算值不同。这里保留指定的毫秒单位和延迟代入的简写，
//! 读取计算值时才把时间统一成秒并按属性列表循环。
use super::{serialize, syntax, wide, FIELDS, INITIAL};

pub(crate) fn parts(name: &str, raw: &str) -> Option<Vec<(&'static str, String)>> {
    let name = super::canonical(name)?;
    let lower = raw.trim().to_ascii_lowercase();
    let pending = lower.contains("var(");
    if pending && !super::variables::valid(raw) {
        return None;
    }
    if pending || wide(&lower) {
        let value = if pending { raw } else { lower.as_str() };
        return Some(
            FIELDS
                .into_iter()
                .filter(|k| name == "transition" || name == *k)
                .map(|k| (k, value.to_owned()))
                .collect(),
        );
    }
    let mut parts = syntax::parse(name, raw)?;
    // CSSOM 的长属性枚举顺序，与计算值配对的字段顺序分开。
    parts.sort_by_key(|(key, _)| match *key {
        "transition-behavior" => 0,
        "transition-duration" => 1,
        "transition-timing-function" => 2,
        "transition-delay" => 3,
        _ => 4,
    });
    Some(parts)
}

pub(crate) fn shorthand(parts: [&str; 5]) -> Option<String> {
    if parts.iter().any(|p| wide(p)) {
        return parts
            .iter()
            .all(|&v| v == parts[0])
            .then(|| parts[0].to_owned());
    }
    if parts
        .iter()
        .any(|p| p.to_ascii_lowercase().contains("var("))
    {
        return None;
    }
    let mut fields = Vec::new();
    for part in parts {
        fields.push(syntax::split(part, true)?);
    }
    let count = fields.iter().map(Vec::len).max()?;
    let mut out = String::new();
    for index in 0..count {
        if index != 0 {
            out.push_str(", ");
        }
        let slice = std::array::from_fn(|i| fields[i].get(index).copied().unwrap_or(INITIAL[i]));
        out.push_str(&serialize(slice));
    }
    Some(out)
}

/// CSSOM 返回的简写可能补齐了较短的列表，或把尚待代入的长属性写成空串。
/// 同时保留实时声明，脚本读取、层叠和深克隆都不从有损的 cssText 重建它们。
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct Entry {
    pub index: usize,
    pub name: String,
    pub value: String,
    pub important: bool,
    pub pending: bool,
}
