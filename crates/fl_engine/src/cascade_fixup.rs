//! 级联收尾：计算期 `var()` 替换与回滚关键字（CSS Cascade 5 §7.3–7.4、CSS Variables 1 §3.1）。
//!
//! 声明流按级联优先级升序排好后，按属性逐个确定「赢家」：
//! - `revert-layer`：丢弃与它同一来源带、同一层的全部声明，取更低一组的赢家；
//! - `revert`：作者来源回滚到 UA 来源；UA 来源回滚到无（取继承值或初始值）；
//! - 含 `var()` 的值在计算期替换；引用无效且没有可用回退值时声明「计算期无效」，属性按
//!   `unset` 处理：丢弃它以及更早的同名声明，回到继承值 / 初始值；
//!
//! 后续各遍按顺序应用声明、后者覆盖前者，所以这里只需把「赢家之后」被回滚的声明删掉。
//! 简写与普通属性的关系按名字前缀判断（`margin` 覆盖 `margin-top`）：回滚简写时一并删掉
//! 被回滚区间里的普通属性；回滚普通属性时无法拆开更早的简写，这种情况保留简写原值。

use std::collections::BTreeMap;

use super::custom_props::{substitute_property, PropertyRegistry};
use super::{BAND_UA, BAND_UA_IMPORTANT};

/// 回滚关键字。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rollback {
    Revert,
    RevertLayer,
}

fn rollback_kw(value: &str) -> Option<Rollback> {
    let v = value.trim();
    if v.eq_ignore_ascii_case("revert") {
        Some(Rollback::Revert)
    } else if v.eq_ignore_ascii_case("revert-layer") {
        Some(Rollback::RevertLayer)
    } else {
        None
    }
}

/// 优先级带是否属于 UA 来源（见 style.rs 的 `BAND_*` 常量）。
fn is_ua_band(band: u8) -> bool {
    band == BAND_UA || band == BAND_UA_IMPORTANT
}

/// 在按优先级升序排列的同名声明 `(带, 层序, 值)` 里按回滚规则找赢家下标。`None` 表示回滚到底，
/// 属性取继承值或初始值。
fn winner(groups: &[(u8, u32)], value_at: &dyn Fn(usize) -> Option<Rollback>) -> Option<usize> {
    let mut end = groups.len();
    loop {
        let j = end.checked_sub(1)?;
        match value_at(j) {
            None => return Some(j),
            Some(Rollback::RevertLayer) => {
                // 同一 (带, 层序) 的声明在升序里连续，跳过整组。
                let g = groups[j];
                let mut k = j;
                while k > 0 && groups[k - 1] == g {
                    k -= 1;
                }
                end = k;
            }
            Some(Rollback::Revert) => {
                if is_ua_band(groups[j].0) {
                    return None;
                }
                // 作者来源回滚到 UA 普通声明（升序里排在最前）。
                end = groups.iter().take(j).take_while(|g| g.0 == BAND_UA).count();
            }
        }
    }
}

/// 自定义属性用：返回赢家的值（可能是 `initial` 等其余关键字）。
pub(super) fn cascaded_value<'a>(entries: &[(u8, u32, &'a str)]) -> Option<&'a str> {
    let groups: Vec<(u8, u32)> = entries.iter().map(|e| (e.0, e.1)).collect();
    let j = winner(&groups, &|i| rollback_kw(entries[i].2))?;
    Some(entries[j].2)
}

/// 单条声明的计算期替换结果。
enum Subst {
    Same,
    Changed(String),
    Invalid,
}

fn is_longhand_of(longhand: &str, shorthand: &str) -> bool {
    // font-size-adjust 与 font-size 分别层叠，名称前缀不表示简写关系。
    shorthand != "font-size"
        && longhand.len() > shorthand.len()
        && longhand.starts_with(shorthand)
        && longhand.as_bytes()[shorthand.len()] == b'-'
}

/// 对整条声明流做 `var()` 替换与回滚，返回保留下来的声明（值已替换）。
///
/// `group` 从排序键取出 `(优先级带, 层序)`。自定义属性原样保留（它们已由
/// [`custom_props::cascade`](super::custom_props::cascade) 处理）。
pub(super) fn finalize<'a, K: Copy>(
    stream: &[(K, &'a str, &'a str)],
    props: &BTreeMap<String, String>,
    registry: &PropertyRegistry,
    arena: &'a mut Vec<String>,
    group: impl Fn(&K) -> (u8, u32),
) -> Vec<(K, &'a str, &'a str)> {
    // 快路径：绝大多数元素不含任何 `var()` 或 `revert`/`revert-layer`，直接跳过 BTreeMap 与回滚扫描。
    let needs_fixup = stream.iter().any(|&(_, k, v)| {
        !k.starts_with("--") && (super::first_var(v).is_some() || rollback_kw(v).is_some())
    });
    if !needs_fixup {
        return stream.to_vec();
    }
    let subs: Vec<Subst> = stream
        .iter()
        .map(|&(_, k, v)| {
            if k.starts_with("--") || super::first_var(v).is_none() {
                Subst::Same
            } else {
                let value = substitute_property(v, props, registry);
                if super::presentation::invalid_substitution(k, value.as_deref()) {
                    Subst::Changed("unset".to_owned())
                } else {
                    value.map_or(Subst::Invalid, Subst::Changed)
                }
            }
        })
        .collect();
    let mut removed = vec![false; stream.len()];
    // 同名声明的位置（升序）。
    let mut by_key: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, &(_, k, _)) in stream.iter().enumerate() {
        if !k.starts_with("--") {
            by_key.entry(k).or_default().push(i);
        }
    }
    let value_of = |i: usize| -> Option<&str> {
        match &subs[i] {
            Subst::Same => Some(stream[i].2),
            Subst::Changed(s) => Some(s.as_str()),
            Subst::Invalid => None,
        }
    };
    for (key, positions) in &by_key {
        let last = *positions.last().unwrap_or(&0);
        let needs = positions
            .iter()
            .any(|&p| value_of(p).is_none_or(|v| rollback_kw(v).is_some()));
        if !needs {
            continue;
        }
        let groups: Vec<(u8, u32)> = positions.iter().map(|&p| group(&stream[p].0)).collect();
        let found = winner(&groups, &|i| value_of(positions[i]).and_then(rollback_kw));
        // 赢家计算期无效时同样按 unset：一直回滚到底。
        let win = found.filter(|&i| value_of(positions[i]).is_some());
        let cut_pos = win.map(|i| positions[i]);
        // 删掉赢家之后的同名声明，以及被回滚区间里本属性的普通属性。
        for (p, &(_, k, _)) in stream.iter().enumerate().take(last + 1) {
            let after = cut_pos.is_none_or(|c| p > c);
            if after && (k == *key || is_longhand_of(k, key)) {
                removed[p] = true;
            }
        }
    }
    // 不是赢家的计算期无效声明本就被覆盖，直接丢弃。
    for (i, s) in subs.iter().enumerate() {
        if matches!(s, Subst::Invalid) {
            removed[i] = true;
        }
    }
    let base = arena.len();
    for s in &subs {
        if let Subst::Changed(v) = s {
            arena.push(v.clone());
        }
    }
    let arena: &'a Vec<String> = arena;
    let mut changed = arena[base..].iter();
    let mut out = Vec::with_capacity(stream.len());
    for (i, &(key, k, v)) in stream.iter().enumerate() {
        let value: &'a str = match &subs[i] {
            Subst::Changed(_) => changed.next().map_or(v, String::as_str),
            _ => v,
        };
        if !removed[i] {
            out.push((key, k, value));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run<'a>(
        stream: &[((u8, u32), &'a str, &'a str)],
        props: &[(&str, &str)],
        arena: &'a mut Vec<String>,
    ) -> Vec<(&'a str, &'a str)> {
        let props: BTreeMap<String, String> = props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        finalize(stream, &props, &PropertyRegistry::default(), arena, |k| *k)
            .into_iter()
            .map(|(_, k, v)| (k, v))
            .collect()
    }

    #[test]
    fn revert_layer_skips_the_whole_layer() {
        let mut arena = Vec::new();
        let out = run(
            &[
                ((1, 0), "color", "red"),
                ((1, 1), "color", "blue"),
                ((1, 1), "color", "revert-layer"),
            ],
            &[],
            &mut arena,
        );
        assert_eq!(out, vec![("color", "red")]);
    }

    #[test]
    fn revert_returns_to_ua_origin() {
        let mut arena = Vec::new();
        let out = run(
            &[
                ((0, u32::MAX), "display", "block"),
                ((1, 0), "display", "flex"),
                ((1, u32::MAX), "display", "revert"),
            ],
            &[],
            &mut arena,
        );
        assert_eq!(out, vec![("display", "block")]);
    }

    #[test]
    fn invalid_var_acts_as_unset() {
        let mut arena = Vec::new();
        let out = run(
            &[
                ((1, 0), "margin-top", "5px"),
                ((1, 0), "color", "red"),
                ((1, 1), "margin", "var(--m)"),
                ((1, 1), "color", "var(--missing)"),
                ((1, 1), "width", "var(--missing, var(--w))"),
            ],
            &[("--m", "1px 2px"), ("--w", "10px")],
            &mut arena,
        );
        assert_eq!(
            out,
            vec![
                ("margin-top", "5px"),
                ("margin", "1px 2px"),
                ("width", "10px")
            ]
        );
        let mut arena = Vec::new();
        let out = run(
            &[
                ((1, 0), "margin-top", "5px"),
                ((1, 1), "margin", "var(--missing)"),
            ],
            &[],
            &mut arena,
        );
        assert!(out.is_empty());
    }
}
