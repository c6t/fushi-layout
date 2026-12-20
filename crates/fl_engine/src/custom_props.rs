//! 自定义属性与 `var()`（CSS Custom Properties 1/2、CSS Properties and Values API 1，对齐
//! Blink `StyleCascade` / `CSSVariableResolver`，Chrome 158）。
//!
//! - `@property` 注册：`syntax` / `inherits` 必填，`initial-value` 除 `syntax: "*"` 外必填，
//!   且必须匹配语法、与上下文无关（不能用 `em`、`vw`、`%` 等）；任一项不合法则整条规则无效，
//!   同名多次注册以文档顺序最后一条为准；
//! - 未注册的自定义属性总是继承；注册的按 `inherits` 决定，未声明时取初始值；
//! - 级联值为 `initial` / `inherit` / `unset` / `revert` / `revert-layer` 时按关键字处理；
//! - 同一元素上的 `var()` 依赖成环时，环上的属性全部计算为 guaranteed-invalid（回退值
//!   不能打破环）；引用无效属性且没有可用回退值时同样无效；
//! - 未注册属性无效时为 guaranteed-invalid（不再继承父值），注册属性无效时按 `unset`
//!   （继承或取初始值）；替换后的值不匹配注册语法同样按 `unset`；
//! - 注册为 `<length>` 等类型的属性，计算值把相对长度换成 px 后再向下继承。

use std::collections::{BTreeMap, BTreeSet};

use super::{
    find_matching_paren, parse_color, split_top_level, split_top_level_ws, strip_prefix_ci,
};
use crate::css_math::{eval_length_px, LengthContext};

/// 语法组件的类型。
#[derive(Debug, Clone, PartialEq)]
enum Ty {
    Length,
    Number,
    Integer,
    Percentage,
    LengthPercentage,
    Color,
    Image,
    Url,
    Angle,
    Time,
    Resolution,
    TransformFunction,
    TransformList,
    CustomIdent,
    String,
    /// 关键字字面量（`auto`、`none` 等）。
    Ident(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mult {
    One,
    /// `+`：空白分隔列表。
    Space,
    /// `#`：逗号分隔列表。
    Comma,
}

/// `syntax` 描述符。`None` 为通用语法 `*`。
#[derive(Debug, Clone, PartialEq)]
struct Syntax(Option<Vec<(Ty, Mult)>>);

#[derive(Debug, Clone)]
struct Registration {
    syntax: Syntax,
    inherits: bool,
    initial: Option<String>,
}

/// 文档里全部有效的 `@property` 注册。
#[derive(Debug, Clone, Default)]
pub(super) struct PropertyRegistry {
    map: BTreeMap<String, Registration>,
}

const CSS_WIDE: [&str; 5] = ["initial", "inherit", "unset", "revert", "revert-layer"];

impl PropertyRegistry {
    /// 处理 `@property <name> { … }`。无效规则直接忽略。
    pub(super) fn register(&mut self, name: &str, body: &str) {
        let name = name.trim();
        if !name.starts_with("--") || name.len() < 3 || name.contains(char::is_whitespace) {
            return;
        }
        let mut syntax = None;
        let mut inherits = None;
        let mut initial = None;
        for d in super::parse_declarations(body) {
            match d.key.as_str() {
                "syntax" => {
                    let raw = d.value.trim();
                    let unq = raw
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')));
                    syntax = unq.and_then(parse_syntax);
                }
                "inherits" => {
                    inherits = match d.value.trim().to_ascii_lowercase().as_str() {
                        "true" => Some(true),
                        "false" => Some(false),
                        _ => None,
                    }
                }
                "initial-value" => initial = Some(d.value.trim().to_owned()),
                _ => {}
            }
        }
        let (Some(syntax), Some(inherits)) = (syntax, inherits) else {
            return;
        };
        match (&syntax.0, &initial) {
            (None, _) => {}
            (Some(_), None) => return,
            (Some(_), Some(v)) => {
                if !syntax.matches(v) || !computationally_independent(v) {
                    return;
                }
            }
        }
        self.map.insert(
            name.to_owned(),
            Registration {
                syntax,
                inherits,
                initial,
            },
        );
    }

    pub(super) fn is_registered(&self, name: &str) -> bool {
        self.map.contains_key(name)
    }

    /// 注册属性的初始值（未注册或无初始值时为 `None`，即 guaranteed-invalid）。
    fn initial(&self, name: &str) -> Option<&str> {
        self.map.get(name).and_then(|r| r.initial.as_deref())
    }

    fn inherits(&self, name: &str) -> bool {
        self.map.get(name).is_none_or(|r| r.inherits)
    }
}

fn parse_syntax(s: &str) -> Option<Syntax> {
    let s = s.trim();
    if s == "*" {
        return Some(Syntax(None));
    }
    let mut out = Vec::new();
    for comp in s.split('|') {
        let comp = comp.trim();
        let (body, mult) = if let Some(b) = comp.strip_suffix('+') {
            (b, Mult::Space)
        } else if let Some(b) = comp.strip_suffix('#') {
            (b, Mult::Comma)
        } else {
            (comp, Mult::One)
        };
        let ty = if let Some(name) = body.strip_prefix('<').and_then(|b| b.strip_suffix('>')) {
            match name {
                "length" => Ty::Length,
                "number" => Ty::Number,
                "integer" => Ty::Integer,
                "percentage" => Ty::Percentage,
                "length-percentage" => Ty::LengthPercentage,
                "color" => Ty::Color,
                "image" => Ty::Image,
                "url" => Ty::Url,
                "angle" => Ty::Angle,
                "time" => Ty::Time,
                "resolution" => Ty::Resolution,
                "transform-function" => Ty::TransformFunction,
                "transform-list" => Ty::TransformList,
                "custom-ident" => Ty::CustomIdent,
                "string" => Ty::String,
                _ => return None,
            }
        } else if super::query_cond::is_ident(body)
            && !CSS_WIDE.iter().any(|k| body.eq_ignore_ascii_case(k))
            && !body.eq_ignore_ascii_case("default")
        {
            Ty::Ident(body.to_owned())
        } else {
            return None;
        };
        // `<transform-list>` 自身就是列表，不能再带乘号。
        if ty == Ty::TransformList && mult != Mult::One {
            return None;
        }
        out.push((ty, mult));
    }
    Some(Syntax(Some(out)))
}

impl Syntax {
    fn matches(&self, value: &str) -> bool {
        let Some(comps) = &self.0 else {
            return true;
        };
        let v = value.trim();
        comps.iter().any(|(ty, mult)| match mult {
            Mult::One => matches_ty(ty, v),
            Mult::Space => {
                let items = split_top_level_ws(v);
                !items.is_empty() && items.iter().all(|i| matches_ty(ty, i))
            }
            Mult::Comma => split_top_level(v, b',')
                .iter()
                .all(|i| !i.trim().is_empty() && matches_ty(ty, i.trim())),
        })
    }

    /// 命中的组件（用于决定计算值形式）。
    fn matched(&self, value: &str) -> Option<(Ty, Mult)> {
        let comps = self.0.as_ref()?;
        let v = value.trim();
        comps
            .iter()
            .find(|(ty, mult)| match mult {
                Mult::One => matches_ty(ty, v),
                Mult::Space => split_top_level_ws(v).iter().all(|i| matches_ty(ty, i)),
                Mult::Comma => split_top_level(v, b',')
                    .iter()
                    .all(|i| matches_ty(ty, i.trim())),
            })
            .cloned()
    }
}

fn probe_ctx() -> LengthContext {
    LengthContext {
        em: 16.,
        root_fs: 16.,
        viewport_w: 100.,
        viewport_h: 100.,
        percent_base: None,
    }
}

fn number(v: &str) -> Option<f64> {
    let v = v.trim();
    if let Some(inner) = strip_prefix_ci(v, "calc(").and_then(|s| s.strip_suffix(')')) {
        return number(inner);
    }
    v.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn with_unit(v: &str, units: &[&str]) -> bool {
    let lower = v.trim().to_ascii_lowercase();
    units.iter().any(|u| {
        lower
            .strip_suffix(u)
            .is_some_and(|n| !n.is_empty() && n.parse::<f64>().is_ok_and(f64::is_finite))
    })
}

fn is_length(v: &str) -> bool {
    let v = v.trim();
    // 纯数字只有 0 是长度。
    if v.parse::<f64>().is_ok() {
        return v.parse::<f64>() == Ok(0.);
    }
    let ctx = probe_ctx();
    eval_length_px(v, ctx).is_some()
        || with_unit(
            v,
            &[
                "ex", "ch", "cap", "ic", "lh", "rlh", "q", "cqw", "cqh", "cqi", "cqb", "cqmin",
                "cqmax", "svw", "svh", "lvw", "lvh", "dvw", "dvh", "vi", "vb",
            ],
        )
}

fn is_percentage(v: &str) -> bool {
    v.trim()
        .strip_suffix('%')
        .is_some_and(|n| n.trim().parse::<f64>().is_ok_and(f64::is_finite))
}

fn is_length_percentage(v: &str) -> bool {
    if is_length(v) || is_percentage(v) {
        return true;
    }
    // 含百分比的 calc()：百分比按 0 基准求值仍能得到长度即合法。
    let ctx = LengthContext {
        percent_base: Some(100.),
        ..probe_ctx()
    };
    eval_length_px(v, ctx).is_some()
}

const TRANSFORM_FNS: [&str; 21] = [
    "matrix",
    "matrix3d",
    "translate",
    "translatex",
    "translatey",
    "translatez",
    "translate3d",
    "scale",
    "scalex",
    "scaley",
    "scalez",
    "scale3d",
    "rotate",
    "rotatex",
    "rotatey",
    "rotatez",
    "rotate3d",
    "skew",
    "skewx",
    "skewy",
    "perspective",
];

fn is_function_named(v: &str, names: &[&str]) -> bool {
    let v = v.trim();
    let Some(open) = v.find('(') else {
        return false;
    };
    let name = v[..open].to_ascii_lowercase();
    names.contains(&name.as_str())
        && find_matching_paren(&v[open + 1..]) == Some(v.len() - open - 2)
}

fn matches_ty(ty: &Ty, v: &str) -> bool {
    let v = v.trim();
    if v.is_empty() {
        return false;
    }
    match ty {
        Ty::Length => is_length(v),
        Ty::Number => number(v).is_some(),
        Ty::Integer => number(v).is_some_and(|n| n.fract() == 0.) && !v.contains(['.', 'e', 'E']),
        Ty::Percentage => is_percentage(v),
        Ty::LengthPercentage => is_length_percentage(v),
        Ty::Color => v.eq_ignore_ascii_case("currentcolor") || parse_color(v).is_some(),
        Ty::Url => is_function_named(v, &["url"]),
        Ty::Image => is_function_named(
            v,
            &[
                "url",
                "linear-gradient",
                "radial-gradient",
                "conic-gradient",
                "repeating-linear-gradient",
                "repeating-radial-gradient",
                "repeating-conic-gradient",
                "image-set",
                "-webkit-image-set",
                "cross-fade",
            ],
        ),
        Ty::Angle => v == "0" || with_unit(v, &["deg", "grad", "rad", "turn"]),
        Ty::Time => with_unit(v, &["ms", "s"]),
        Ty::Resolution => with_unit(v, &["dppx", "dpi", "dpcm", "x"]),
        Ty::TransformFunction => is_function_named(v, &TRANSFORM_FNS),
        Ty::TransformList => split_top_level_ws(v)
            .iter()
            .all(|f| is_function_named(f, &TRANSFORM_FNS)),
        Ty::CustomIdent => {
            super::query_cond::is_ident(v)
                && !CSS_WIDE.iter().any(|k| v.eq_ignore_ascii_case(k))
                && !v.eq_ignore_ascii_case("default")
        }
        Ty::String => {
            v.len() >= 2
                && (v.starts_with('"') && v.ends_with('"')
                    || v.starts_with('\'') && v.ends_with('\''))
        }
        Ty::Ident(k) => v == k,
    }
}

/// 初始值必须与上下文无关：不能含字体相对、视口相对、容器相对单位，也不能含 `var()`。
fn computationally_independent(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    if lower.contains("var(") || lower.contains("env(") || lower.contains("attr(") {
        return false;
    }
    let b = lower.as_bytes();
    let rel = [
        "em", "rem", "ex", "ch", "cap", "ic", "lh", "rlh", "vw", "vh", "vmin", "vmax", "vi", "vb",
        "svw", "svh", "lvw", "lvh", "dvw", "dvh", "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax",
    ];
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() || b[i] == b'.' {
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            let start = i;
            while i < b.len() && b[i].is_ascii_alphabetic() {
                i += 1;
            }
            let unit = &lower[start..i];
            if rel.contains(&unit) {
                return false;
            }
            continue;
        }
        i += 1;
    }
    true
}

/// 一条参与级联的自定义属性声明：`(优先级带, 层序, 名字, 值)`，按级联顺序升序排列。
pub(super) type CustomDecl<'a> = (u8, u32, &'a str, &'a str);

/// 计算元素的自定义属性表，返回本元素声明、且需要在字号确定后做长度绝对化的注册属性名。
pub(super) fn cascade(
    decls: &[CustomDecl<'_>],
    parent: &std::sync::Arc<BTreeMap<String, String>>,
    registry: &PropertyRegistry,
    out: &mut std::sync::Arc<BTreeMap<String, String>>,
) -> Vec<String> {
    // 常见情形：本元素没有自定义属性声明、文档也没有注册属性，写时复制共享父表零拷贝。
    if decls.is_empty() && registry.map.is_empty() {
        if !std::sync::Arc::ptr_eq(out, parent) {
            *out = std::sync::Arc::clone(parent);
        }
        return Vec::new();
    }
    // 基准：未注册与可继承的注册属性取父值，不继承的注册属性取初始值。
    if !std::sync::Arc::ptr_eq(out, parent) {
        *out = std::sync::Arc::clone(parent);
    }
    if !registry.map.is_empty() {
        let mut modified = false;
        for (name, reg) in &registry.map {
            if !reg.inherits || !parent.contains_key(name) {
                let target = reg.initial.as_deref();
                if out.get(name).map(String::as_str) != target {
                    modified = true;
                    break;
                }
            }
        }
        if modified {
            let out_map = std::sync::Arc::make_mut(out);
            for (name, reg) in &registry.map {
                if !reg.inherits || !parent.contains_key(name) {
                    match &reg.initial {
                        Some(v) => {
                            out_map.insert(name.clone(), v.clone());
                        }
                        None => {
                            out_map.remove(name);
                        }
                    }
                }
            }
        }
    }
    if decls.is_empty() {
        return Vec::new();
    }
    let out = std::sync::Arc::make_mut(out);
    // 每个属性按回滚规则取级联值。
    let mut by_name: BTreeMap<&str, Vec<(u8, u32, &str)>> = BTreeMap::new();
    for &(band, rank, name, value) in decls {
        by_name.entry(name).or_default().push((band, rank, value));
    }
    let mut own: BTreeMap<String, String> = BTreeMap::new();
    for (name, entries) in &by_name {
        let unset = |out: &mut BTreeMap<String, String>| {
            set_unset(name, parent, registry, out);
        };
        match super::cascade_fixup::cascaded_value(entries) {
            None => unset(out),
            Some(v) => match v.trim().to_ascii_lowercase().as_str() {
                "initial" => match registry.initial(name) {
                    Some(i) => {
                        out.insert((*name).to_owned(), i.to_owned());
                    }
                    None => {
                        out.remove(*name);
                    }
                },
                "inherit" => match parent.get(*name) {
                    Some(p) => {
                        out.insert((*name).to_owned(), p.clone());
                    }
                    None => {
                        out.remove(*name);
                    }
                },
                "unset" => unset(out),
                _ => {
                    own.insert((*name).to_owned(), v.trim().to_owned());
                }
            },
        }
    }
    // 关键字处理后的表是「本元素未声明普通值」的属性的取值来源。
    let base = out.clone();
    let mut r = Resolver {
        own: &own,
        base: &base,
        registry,
        done: BTreeMap::new(),
        stack: Vec::new(),
        cyclic: BTreeSet::new(),
    };
    let names: Vec<String> = own.keys().cloned().collect();
    let mut to_absolutize = Vec::new();
    for name in names {
        match r.resolve(&name) {
            Some(v) => {
                if registry
                    .map
                    .get(&name)
                    .is_some_and(|reg| reg.syntax.0.is_some())
                {
                    to_absolutize.push(name.clone());
                }
                out.insert(name, v);
            }
            // 计算期无效：注册属性按 unset，未注册属性为 guaranteed-invalid。
            None if registry.is_registered(&name) => set_unset(&name, parent, registry, out),
            None => {
                out.remove(&name);
            }
        }
    }
    to_absolutize
}

/// `unset`（以及计算期无效）：注册属性按 `inherits` 继承或取初始值，未注册属性为
/// guaranteed-invalid。
fn set_unset(
    name: &str,
    parent: &BTreeMap<String, String>,
    registry: &PropertyRegistry,
    out: &mut BTreeMap<String, String>,
) {
    if !registry.is_registered(name) {
        // 未注册属性 `unset` 等于 `inherit`；计算期无效则另由调用方区分。
        match parent.get(name) {
            Some(p) => out.insert(name.to_owned(), p.clone()),
            None => out.remove(name),
        };
        return;
    }
    let v = if registry.inherits(name) {
        parent
            .get(name)
            .cloned()
            .or_else(|| registry.initial(name).map(str::to_owned))
    } else {
        registry.initial(name).map(str::to_owned)
    };
    match v {
        Some(v) => out.insert(name.to_owned(), v),
        None => out.remove(name),
    };
}

struct Resolver<'a> {
    own: &'a BTreeMap<String, String>,
    base: &'a BTreeMap<String, String>,
    registry: &'a PropertyRegistry,
    /// 已求出的结果（`None` 为无效）。
    done: BTreeMap<String, Option<String>>,
    stack: Vec<String>,
    cyclic: BTreeSet<String>,
}

impl Resolver<'_> {
    fn resolve(&mut self, name: &str) -> Option<String> {
        if let Some(v) = self.done.get(name) {
            return v.clone();
        }
        let raw = match self.own.get(name) {
            Some(r) => r.clone(),
            None => return self.base.get(name).cloned(),
        };
        if let Some(pos) = self.stack.iter().position(|n| n == name) {
            // 成环：从环起点到栈顶的属性全部无效。
            for n in &self.stack[pos..] {
                self.cyclic.insert(n.clone());
            }
            return None;
        }
        self.stack.push(name.to_owned());
        let registry = self.registry;
        let substituted = substitute(&raw, &mut |n| self.resolve(n), registry);
        self.stack.pop();
        let result = if self.cyclic.contains(name) {
            None
        } else {
            substituted.and_then(|v| match registry.map.get(name) {
                Some(reg) if !reg.syntax.matches(&v) => None,
                // 注册属性的值不能是（替换出来的）CSS 全局关键字。
                Some(_) if CSS_WIDE.iter().any(|k| v.trim().eq_ignore_ascii_case(k)) => None,
                _ => Some(v.trim().to_owned()),
            })
        };
        self.done.insert(name.to_owned(), result.clone());
        result
    }
}

/// 把 `value` 里全部 `var()` 换成 `lookup` 给出的值。引用无效且没有回退值（或回退值本身无效）
/// 时整条值无效，返回 `None`。注册属性的回退值必须匹配其语法。
pub(super) fn substitute(
    value: &str,
    lookup: &mut dyn FnMut(&str) -> Option<String>,
    registry: &PropertyRegistry,
) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    // 逐个处理顶层出现的 var()；回退值与替换结果内部的 var() 递归处理。
    for _ in 0..4096 {
        let Some((start, open, close)) = super::first_var(rest) else {
            out.push_str(rest);
            return Some(out);
        };
        out.push_str(&rest[..start]);
        let inside = &rest[open..close];
        let (name, fallback) = super::split_var_args(inside);
        if !name.starts_with("--") || name.len() < 3 {
            return None;
        }
        let replacement = match lookup(name) {
            Some(v) => v,
            None => {
                let fb = fallback?;
                let fb = substitute(fb, lookup, registry)?;
                if let Some(reg) = registry.map.get(name) {
                    if !reg.syntax.matches(&fb) {
                        return None;
                    }
                }
                fb
            }
        };
        out.push_str(&replacement);
        rest = &rest[close + 1..];
    }
    None
}

/// 普通属性值的 `var()` 替换（计算期）：查不到且无回退值时返回 `None`（计算期无效）。
pub(super) fn substitute_property(
    value: &str,
    props: &BTreeMap<String, String>,
    registry: &PropertyRegistry,
) -> Option<String> {
    substitute(value, &mut |n| props.get(n).cloned(), registry)
}

/// 注册为长度类语法的属性：把相对长度换成 px（计算值），后代继承到的是绝对值。
pub(super) fn absolutize(
    props: &mut BTreeMap<String, String>,
    names: &[String],
    registry: &PropertyRegistry,
    ctx: LengthContext,
) {
    for name in names {
        let (Some(reg), Some(v)) = (registry.map.get(name), props.get(name)) else {
            continue;
        };
        let Some((ty, mult)) = reg.syntax.matched(v) else {
            continue;
        };
        let conv = |item: &str| -> String {
            let item = item.trim();
            let px = match ty {
                Ty::Length => eval_length_px(item, ctx),
                Ty::LengthPercentage if !item.contains('%') => eval_length_px(item, ctx),
                _ => None,
            };
            px.map_or_else(|| item.to_owned(), |px| format!("{}px", round_px(px)))
        };
        let computed = match mult {
            Mult::One => conv(v),
            Mult::Space => split_top_level_ws(v)
                .into_iter()
                .map(conv)
                .collect::<Vec<_>>()
                .join(" "),
            Mult::Comma => split_top_level(v, b',')
                .into_iter()
                .map(conv)
                .collect::<Vec<_>>()
                .join(", "),
        };
        props.insert(name.clone(), computed);
    }
}

/// 计算值按单精度保存（与 Blink `CSSPrimitiveValue` 的 float 一致），再以最短形式输出。
fn round_px(px: f64) -> f64 {
    f64::from(px as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(css: &[(&str, &str)]) -> PropertyRegistry {
        let mut r = PropertyRegistry::default();
        for (name, body) in css {
            r.register(name, body);
        }
        r
    }

    fn run(
        decls: &[(&str, &str)],
        parent: &[(&str, &str)],
        registry: &PropertyRegistry,
    ) -> BTreeMap<String, String> {
        let decls: Vec<CustomDecl<'_>> = decls.iter().map(|(k, v)| (1u8, 0u32, *k, *v)).collect();
        let parent = std::sync::Arc::new(
            parent
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<String, String>>(),
        );
        let mut out = std::sync::Arc::default();
        cascade(&decls, &parent, registry, &mut out);
        (*out).clone()
    }

    #[test]
    fn registration_validation() {
        let r = reg(&[
            (
                "--ok",
                "syntax: '<length>'; inherits: false; initial-value: 10px",
            ),
            (
                "--rel",
                "syntax: '<length>'; inherits: false; initial-value: 1em",
            ),
            ("--noinit", "syntax: '<color>'; inherits: true"),
            ("--any", "syntax: '*'; inherits: true"),
            (
                "--badsyn",
                "syntax: '<lenght>'; inherits: true; initial-value: 1px",
            ),
            ("--noinh", "syntax: '<length>'; initial-value: 1px"),
            (
                "--list",
                "syntax: '<length>+ | auto'; inherits: false; initial-value: 1px 2px",
            ),
        ]);
        assert!(r.is_registered("--ok"));
        assert!(!r.is_registered("--rel"));
        assert!(!r.is_registered("--noinit"));
        assert!(r.is_registered("--any"));
        assert!(!r.is_registered("--badsyn"));
        assert!(!r.is_registered("--noinh"));
        assert!(r.is_registered("--list"));
    }

    #[test]
    fn cycles_invalidate_every_member() {
        let r = PropertyRegistry::default();
        let out = run(
            &[
                ("--a", "var(--b, 1px)"),
                ("--b", "var(--a, 2px)"),
                ("--c", "var(--a, 3px)"),
                ("--self", "var(--self)"),
            ],
            &[("--a", "parent")],
            &r,
        );
        assert_eq!(out.get("--a"), None);
        assert_eq!(out.get("--b"), None);
        assert_eq!(out.get("--c").map(String::as_str), Some("3px"));
        assert_eq!(out.get("--self"), None);
    }

    #[test]
    fn keywords_and_empty_values() {
        let r = PropertyRegistry::default();
        let out = run(
            &[
                ("--i", "initial"),
                ("--h", "inherit"),
                ("--u", "unset"),
                ("--e", ""),
                ("--use", "[var(--e)]"),
                ("--missing", "var(--nope)"),
                ("--fb", "var(--nope,)"),
                ("--comma", "var(--nope, a, b)"),
            ],
            &[
                ("--i", "p"),
                ("--h", "ph"),
                ("--u", "pu"),
                ("--missing", "pm"),
            ],
            &r,
        );
        assert_eq!(out.get("--i"), None);
        assert_eq!(out.get("--h").map(String::as_str), Some("ph"));
        assert_eq!(out.get("--u").map(String::as_str), Some("pu"));
        assert_eq!(out.get("--e").map(String::as_str), Some(""));
        assert_eq!(out.get("--use").map(String::as_str), Some("[]"));
        // 未注册属性计算期无效时是 guaranteed-invalid，不回到父值。
        assert_eq!(out.get("--missing"), None);
        assert_eq!(out.get("--fb").map(String::as_str), Some(""));
        assert_eq!(out.get("--comma").map(String::as_str), Some("a, b"));
    }

    #[test]
    fn registered_properties_inherit_by_descriptor() {
        let r = reg(&[
            (
                "--n",
                "syntax: '<length>'; inherits: false; initial-value: 5px",
            ),
            (
                "--y",
                "syntax: '<length>'; inherits: true; initial-value: 7px",
            ),
            (
                "--c",
                "syntax: '<color>'; inherits: true; initial-value: red",
            ),
        ]);
        // 不继承：父值被初始值取代；继承：沿用父值。
        let out = run(&[], &[("--n", "9px"), ("--y", "9px")], &r);
        assert_eq!(out.get("--n").map(String::as_str), Some("5px"));
        assert_eq!(out.get("--y").map(String::as_str), Some("9px"));
        assert_eq!(out.get("--c").map(String::as_str), Some("red"));
        // 不匹配语法：按 unset（可继承 → 父值）。
        let out = run(&[("--y", "blue"), ("--n", "blue")], &[("--y", "9px")], &r);
        assert_eq!(out.get("--y").map(String::as_str), Some("9px"));
        assert_eq!(out.get("--n").map(String::as_str), Some("5px"));
        let mut props = run(&[("--y", "2em")], &[], &r);
        let ctx = LengthContext {
            em: 10.,
            root_fs: 16.,
            viewport_w: 100.,
            viewport_h: 100.,
            percent_base: None,
        };
        absolutize(&mut props, &["--y".to_owned()], &r, ctx);
        assert_eq!(props.get("--y").map(String::as_str), Some("20px"));
    }
}
