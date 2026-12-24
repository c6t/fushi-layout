//! 脚本侧动画的 Rust 部分：样式变更事件（CSS 动画的建立 / 取消、CSS 过渡的触发）与快照标记。
//!
//! 与参考端（`conformance/reference/script_clock.mjs`）一致的时间模型：
//! - 动画时间线是虚拟时钟（`performance.now()`），动画在建立时刻开始；
//! - 每次结算的定时器跑完之后进入「静止」阶段（[`crate::runtime`] 调用垫片 `animationsRest`）：有限动画一律
//!   `finish()`，派发 `animationstart` / `animationend`、`transitionrun` / `transitionstart` / `transitionend` 与
//!   Web Animations 的 `finish`；无限动画保持运行，快照按结算结束那一刻的虚拟时间取值；
//! - 静止阶段里页面有变化（DOM 变动、新动画、截止前新到期的定时器、新的外链脚本）就再结算一轮，最多
//!   [`REST_MAX_ROUNDS`] 轮。
//!
//! 样式变更事件在这些时刻发生（[`sync`]）：文档脚本跑完、每个宿主任务（定时器回调、交互、外链脚本）之后、
//! 脚本强制样式刷新（`getComputedStyle`、几何查询、`getAnimations()`）时、静止阶段开始时。
//! 级联用本 crate 的轻量级联（[`ScriptDom::computed_style_map`] 同一套），只看主文档 `<style>` 与行内样式；
//! 它把同名声明合并成一张表，`animation` / `transition` 简写与长写跨规则的先后关系近似为「先简写后长写」。
//!
//! 快照：[`marker_json`] 把垫片导出的动画（以节点句柄标识）换成元素先序序号，写成
//! `<meta name="fushi-layout-animations">`，排版引擎（`fl_engine::style::animation::external`）据此取样。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::dom::{NodeHandle, NodeId, ScriptDom};
use crate::selector::MatchContext;

/// 一次结算里「定时器 → 静止」最多重复的轮数（与参考端 `REST_MAX_ROUNDS` 一致）。
pub const REST_MAX_ROUNDS: usize = 8;

/// 快照标记 `<meta name=…>` 的基础名（实际名字带随机后缀，见 [`crate::node_state::reserved_name`]）。
pub(crate) const MARKER_NAME: &str = crate::node_state::ANIMATION_MARKER_NAME;

/// 跨样式变更事件保存的状态。
#[derive(Debug, Default)]
pub(crate) struct AnimState {
    /// 上一次样式变更事件时各元素的属性值（过渡的「变更前样式」）。
    before: BTreeMap<NodeHandle, BTreeMap<String, String>>,
    /// 上一次样式变更事件时整份文档的序列化摘要：文档没变时不必重新级联。
    last_digest: Option<u64>,
}

/// 一次样式变更事件的结果，交给垫片对账。
#[derive(Debug, Default, Serialize)]
pub(crate) struct SyncReport {
    /// 文档自上次样式变更事件以来没有变化：垫片不需要对账。
    unchanged: bool,
    /// 有 CSS 动画的元素（未列出的元素上的 CSS 动画全部取消）。
    elements: Vec<ElementAnimations>,
    /// 本次新触发的过渡。
    transitions: Vec<TransitionStart>,
    /// 本次变成不渲染（`display: none` 或移出文档）的元素：其上的 CSS 过渡取消。
    hidden: Vec<NodeHandle>,
}

#[derive(Debug, Serialize)]
struct ElementAnimations {
    h: NodeHandle,
    anims: Vec<CssAnimation>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct CssAnimation {
    name: String,
    index: usize,
    duration: f64,
    delay: f64,
    /// `None` 为无限。
    iterations: Option<f64>,
    direction: String,
    fill: String,
    paused: bool,
    easing: String,
}

#[derive(Debug, Serialize)]
struct TransitionStart {
    h: NodeHandle,
    property: String,
    from: String,
    to: String,
    duration: f64,
    delay: f64,
    easing: String,
}

/// 样式变更事件：对全文档做一次级联，给出 CSS 动画列表与新触发的过渡。
pub(crate) fn sync(dom: &ScriptDom, state: &mut AnimState) -> SyncReport {
    let mut report = SyncReport::default();
    let digest = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        dom.serialize_document().hash(&mut hasher);
        hasher.finish()
    };
    if state.last_digest == Some(digest) {
        report.unchanged = true;
        return report;
    }
    state.last_digest = Some(digest);
    let sheets = style_texts(dom);
    let mentions = |s: &str| {
        let lower = s.to_ascii_lowercase();
        lower.contains("animation") || lower.contains("transition")
    };
    if state.before.is_empty() && !sheets.iter().any(|s| mentions(s)) && !inline_mentions(dom) {
        return report;
    }
    let keyframes = keyframes_names(&sheets);
    let rules = dom.compiled_stylesheet_rules();
    let mut cx = MatchContext::new();
    let mut hidden: HashSet<NodeId> = HashSet::new();
    let mut seen: HashSet<NodeHandle> = HashSet::new();
    let mut elements: Vec<NodeId> = Vec::new();
    dom.walk_descendant_elements(dom.document, false, &mut |id| elements.push(id));
    for id in elements {
        let handle = dom.handle_of(id);
        let parent_hidden = dom
            .nodes
            .get(id)
            .and_then(|n| n.parent)
            .is_some_and(|p| hidden.contains(&p));
        let map = if parent_hidden {
            BTreeMap::new()
        } else {
            dom.computed_style_with(id, &rules, &mut cx, false)
        };
        if parent_hidden
            || map
                .get("display")
                .is_some_and(|d| d.eq_ignore_ascii_case("none"))
        {
            hidden.insert(id);
            if state.before.remove(&handle).is_some() {
                report.hidden.push(handle);
            }
            continue;
        }
        seen.insert(handle);
        let anims: Vec<CssAnimation> = css_animations(&map)
            .into_iter()
            .filter(|a| keyframes.contains(&a.name))
            .collect();
        if !anims.is_empty() {
            report.elements.push(ElementAnimations { h: handle, anims });
        }
        let values: BTreeMap<String, String> = map
            .iter()
            .filter(|(k, _)| !is_timing_property(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if let Some(before) = state.before.get(&handle) {
            for spec in transitions(&map) {
                let props: Vec<&String> = if spec.property == "all" {
                    values.keys().collect()
                } else {
                    values.keys().filter(|k| **k == spec.property).collect()
                };
                for prop in props {
                    let (Some(from), Some(to)) = (before.get(prop), values.get(prop)) else {
                        continue;
                    };
                    if from == to
                        || spec.duration + spec.delay <= 0.0
                        || spec.duration < 0.0
                        || !interpolable(prop, from, to)
                        || report
                            .transitions
                            .iter()
                            .any(|t| t.h == handle && t.property == *prop)
                    {
                        continue;
                    }
                    report.transitions.push(TransitionStart {
                        h: handle,
                        property: prop.clone(),
                        from: from.clone(),
                        to: to.clone(),
                        duration: spec.duration,
                        delay: spec.delay,
                        easing: spec.easing.clone(),
                    });
                }
            }
        }
        state.before.insert(handle, values);
    }
    // 移出文档的元素：丢掉变更前样式，其上的过渡取消。
    let gone: Vec<NodeHandle> = state
        .before
        .keys()
        .filter(|h| !seen.contains(h))
        .copied()
        .collect();
    for h in gone {
        state.before.remove(&h);
        report.hidden.push(h);
    }
    report
}

/// 不参与过渡比较的属性（动画 / 过渡自身的参数）。
fn is_timing_property(key: &str) -> bool {
    let key = key.strip_prefix("-webkit-").unwrap_or(key);
    key.starts_with("animation") || key.starts_with("transition")
}

fn style_texts(dom: &ScriptDom) -> Vec<String> {
    let mut out = Vec::new();
    dom.walk_descendant_elements(dom.document, false, &mut |id| {
        if dom.tag_name(id) == Some("style") {
            out.push(dom.text_content(id));
        }
    });
    out
}

fn inline_mentions(dom: &ScriptDom) -> bool {
    let mut found = false;
    dom.walk_descendant_elements(dom.document, false, &mut |id| {
        if let Some(s) = dom.attr(id, "style") {
            let lower = s.to_ascii_lowercase();
            found |= lower.contains("animation") || lower.contains("transition");
        }
    });
    found
}

/// 文档里定义了的 `@keyframes` 名字（含嵌在 `@media` / `@supports` 里的）。
fn keyframes_names(sheets: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    for css in sheets {
        let lower = css.to_ascii_lowercase();
        for prefix in ["@keyframes", "@-webkit-keyframes"] {
            for (at, _) in lower.match_indices(prefix) {
                let rest = &css[at + prefix.len()..];
                if !rest.starts_with(|c: char| c.is_ascii_whitespace()) {
                    continue;
                }
                let Some(brace) = rest.find('{') else {
                    continue;
                };
                let raw = rest[..brace].trim();
                let name = raw
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                    .unwrap_or(raw);
                if !name.is_empty() && !name.eq_ignore_ascii_case("none") {
                    out.insert(name.to_owned());
                }
            }
        }
    }
    out
}

/// 顶层逗号切分（不拆括号内部）。
fn split_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

/// 顶层空白切分（不拆括号内部）。
fn split_ws(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if b.is_ascii_whitespace() && depth == 0 {
            if let Some(st) = start.take() {
                out.push(&s[st..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

/// `<time>`（毫秒）。
fn parse_time(s: &str) -> Option<f64> {
    let lower = s.trim().to_ascii_lowercase();
    let (num, scale) = if let Some(n) = lower.strip_suffix("ms") {
        (n.to_owned(), 1.0)
    } else {
        (lower.strip_suffix('s')?.to_owned(), 1000.0)
    };
    if num.is_empty()
        || !num
            .bytes()
            .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
    {
        return None;
    }
    num.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v * scale)
}

fn is_easing(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "linear" | "ease" | "ease-in" | "ease-out" | "ease-in-out" | "step-start" | "step-end"
    ) || lower.starts_with("cubic-bezier(")
        || lower.starts_with("steps(")
        || lower.starts_with("linear(")
}

/// 取简写或别名的值（无前缀优先）。
fn get<'a>(map: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    map.get(key)
        .or_else(|| map.get(&format!("-webkit-{key}")))
        .map(String::as_str)
}

/// 元素上的 CSS 动画（先应用 `animation` 简写，再用长写覆盖）。
fn css_animations(map: &BTreeMap<String, String>) -> Vec<CssAnimation> {
    let mut names: Vec<Option<String>> = Vec::new();
    let mut durations = vec![0.0];
    let mut delays = vec![0.0];
    let mut iterations: Vec<Option<f64>> = vec![Some(1.0)];
    let mut directions = vec!["normal".to_owned()];
    let mut fills = vec!["none".to_owned()];
    let mut paused = vec![false];
    let mut easings = vec!["ease".to_owned()];
    if let Some(short) = get(map, "animation") {
        let items: Vec<_> = split_commas(short)
            .into_iter()
            .map(shorthand_item)
            .collect();
        if items.iter().all(Option::is_some) {
            let items: Vec<_> = items.into_iter().flatten().collect();
            names = items.iter().map(|i| i.name.clone()).collect();
            durations = items.iter().map(|i| i.duration).collect();
            delays = items.iter().map(|i| i.delay).collect();
            iterations = items.iter().map(|i| i.iterations).collect();
            directions = items.iter().map(|i| i.direction.clone()).collect();
            fills = items.iter().map(|i| i.fill.clone()).collect();
            paused = items.iter().map(|i| i.paused).collect();
            easings = items.iter().map(|i| i.easing.clone()).collect();
        }
    }
    fn longhand<T>(
        map: &BTreeMap<String, String>,
        key: &str,
        f: impl Fn(&str) -> Option<T>,
    ) -> Option<Vec<T>> {
        get(map, key).and_then(|v| split_commas(v).into_iter().map(&f).collect())
    }
    if let Some(v) = longhand(map, "animation-name", |s| {
        Some((!s.eq_ignore_ascii_case("none")).then(|| unquote(s).to_owned()))
    }) {
        names = v;
    }
    if let Some(v) = longhand(map, "animation-duration", |s| {
        if s.eq_ignore_ascii_case("auto") {
            Some(0.0)
        } else {
            parse_time(s).filter(|t| *t >= 0.0)
        }
    }) {
        durations = v;
    }
    if let Some(v) = longhand(map, "animation-delay", parse_time) {
        delays = v;
    }
    if let Some(v) = longhand(map, "animation-iteration-count", parse_iterations) {
        iterations = v;
    }
    if let Some(v) = longhand(map, "animation-direction", |s| {
        let l = s.to_ascii_lowercase();
        matches!(
            l.as_str(),
            "normal" | "reverse" | "alternate" | "alternate-reverse"
        )
        .then_some(l)
    }) {
        directions = v;
    }
    if let Some(v) = longhand(map, "animation-fill-mode", |s| {
        let l = s.to_ascii_lowercase();
        matches!(l.as_str(), "none" | "forwards" | "backwards" | "both").then_some(l)
    }) {
        fills = v;
    }
    if let Some(v) = longhand(map, "animation-play-state", |s| {
        match s.to_ascii_lowercase().as_str() {
            "running" => Some(false),
            "paused" => Some(true),
            _ => None,
        }
    }) {
        paused = v;
    }
    if let Some(v) = longhand(map, "animation-timing-function", |s| {
        is_easing(s).then(|| s.to_owned())
    }) {
        easings = v;
    }
    let pick = |i: usize, len: usize| i % len.max(1);
    names
        .into_iter()
        .enumerate()
        .filter_map(|(i, name)| {
            Some(CssAnimation {
                name: name?,
                index: i,
                duration: durations[pick(i, durations.len())],
                delay: delays[pick(i, delays.len())],
                iterations: iterations[pick(i, iterations.len())],
                direction: directions[pick(i, directions.len())].clone(),
                fill: fills[pick(i, fills.len())].clone(),
                paused: paused[pick(i, paused.len())],
                easing: easings[pick(i, easings.len())].clone(),
            })
        })
        .collect()
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(s)
}

fn parse_iterations(s: &str) -> Option<Option<f64>> {
    if s.eq_ignore_ascii_case("infinite") {
        return Some(None);
    }
    let v: f64 = s.trim().parse().ok()?;
    (v.is_finite() && v >= 0.0).then_some(Some(v))
}

struct ShorthandItem {
    name: Option<String>,
    duration: f64,
    delay: f64,
    iterations: Option<f64>,
    direction: String,
    fill: String,
    paused: bool,
    easing: String,
}

/// `animation` 简写的一项：关键字先分给名字以外的属性，剩下的是名字（与引擎同一规则）。
fn shorthand_item(item: &str) -> Option<ShorthandItem> {
    let mut out = ShorthandItem {
        name: None,
        duration: 0.0,
        delay: 0.0,
        iterations: Some(1.0),
        direction: "normal".into(),
        fill: "none".into(),
        paused: false,
        easing: "ease".into(),
    };
    let (mut times, mut e, mut it, mut dir, mut fill, mut ps, mut named) =
        (0, false, false, false, false, false, false);
    for tok in split_ws(item) {
        let lower = tok.to_ascii_lowercase();
        if let Some(t) = parse_time(tok) {
            match times {
                0 if t >= 0.0 => out.duration = t,
                1 => out.delay = t,
                _ => return None,
            }
            times += 1;
        } else if !e && is_easing(tok) {
            out.easing = tok.to_owned();
            e = true;
        } else if let Some(n) = (!it).then(|| parse_iterations(tok)).flatten() {
            out.iterations = n;
            it = true;
        } else if !dir
            && matches!(
                lower.as_str(),
                "normal" | "reverse" | "alternate" | "alternate-reverse"
            )
        {
            out.direction = lower;
            dir = true;
        } else if !fill && matches!(lower.as_str(), "none" | "forwards" | "backwards" | "both") {
            out.fill = lower;
            fill = true;
        } else if !ps && matches!(lower.as_str(), "running" | "paused") {
            out.paused = lower == "paused";
            ps = true;
        } else if !named {
            named = true;
            if !lower.eq_ignore_ascii_case("none") {
                out.name = Some(unquote(tok).to_owned());
            }
        } else {
            return None;
        }
    }
    Some(out)
}

#[derive(Debug, Clone)]
struct TransitionSpec {
    property: String,
    duration: f64,
    delay: f64,
    easing: String,
}

/// 元素上的过渡参数（CSS Transitions 1 §2；先简写后长写）。属性列表决定条数，其余循环补齐。
fn transitions(map: &BTreeMap<String, String>) -> Vec<TransitionSpec> {
    let mut props: Vec<String> = vec!["all".into()];
    let mut durations = vec![0.0];
    let mut delays = vec![0.0];
    let mut easings = vec!["ease".to_owned()];
    if let Some(short) = get(map, "transition") {
        let mut p = Vec::new();
        let (mut d, mut dl, mut e) = (Vec::new(), Vec::new(), Vec::new());
        let mut ok = true;
        for item in split_commas(short) {
            let mut prop = None;
            let mut times = Vec::new();
            let mut easing = None;
            for tok in split_ws(item) {
                if let Some(t) = parse_time(tok) {
                    times.push(t);
                } else if easing.is_none() && is_easing(tok) {
                    easing = Some(tok.to_owned());
                } else if tok.eq_ignore_ascii_case("allow-discrete")
                    || tok.eq_ignore_ascii_case("normal")
                {
                } else if prop.is_none() {
                    prop = Some(tok.to_ascii_lowercase());
                } else {
                    ok = false;
                }
            }
            if times.len() > 2 {
                ok = false;
            }
            p.push(prop.unwrap_or_else(|| "all".into()));
            d.push(times.first().copied().unwrap_or(0.0));
            dl.push(times.get(1).copied().unwrap_or(0.0));
            e.push(easing.unwrap_or_else(|| "ease".into()));
        }
        if ok {
            (props, durations, delays, easings) = (p, d, dl, e);
        }
    }
    let list = |key: &str| get(map, key).map(split_commas);
    if let Some(v) = list("transition-property") {
        props = v.into_iter().map(str::to_ascii_lowercase).collect();
    }
    if let Some(v) =
        list("transition-duration").and_then(|v| v.into_iter().map(parse_time).collect())
    {
        durations = v;
    }
    if let Some(v) = list("transition-delay").and_then(|v| v.into_iter().map(parse_time).collect())
    {
        delays = v;
    }
    if let Some(v) = list("transition-timing-function") {
        easings = v.into_iter().map(str::to_owned).collect();
    }
    let pick = |i: usize, len: usize| i % len.max(1);
    // 同一属性出现多次时以最后一次为准（§2.1）。
    let mut out: Vec<TransitionSpec> = Vec::new();
    for (i, prop) in props.iter().enumerate() {
        if prop == "none" {
            return Vec::new();
        }
        out.retain(|t| t.property != *prop);
        out.push(TransitionSpec {
            property: prop.clone(),
            duration: durations[pick(i, durations.len())],
            delay: delays[pick(i, delays.len())],
            easing: easings[pick(i, easings.len())].clone(),
        });
    }
    out
}

/// 两个值能否插值（不能插值的属性值变化不触发过渡，CSS Transitions 1 §3）。
///
/// 按记号结构判断：数值（含单位）互相配对、颜色互相配对（颜色类属性里的关键字视作命名颜色）、
/// 同名函数递归、其余关键字须相同；变换 / 滤镜 / 阴影的 `none` 可与任意函数列表配对。
fn interpolable(prop: &str, a: &str, b: &str) -> bool {
    let (la, lb) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
    match prop {
        "visibility" => return la == "visible" || lb == "visible",
        "transform" | "filter" | "backdrop-filter" | "box-shadow" | "text-shadow" => {
            return !la.is_empty() && !lb.is_empty()
        }
        _ => {}
    }
    let colorish = prop.contains("color") || matches!(prop, "fill" | "stroke");
    let (sa, sb) = (shape(&la, colorish), shape(&lb, colorish));
    sa == sb && !sa.contains('?')
}

fn shape(v: &str, colorish: bool) -> String {
    let mut out = String::new();
    for tok in split_ws(v) {
        for (i, part) in split_commas(tok).into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&token_shape(part, colorish));
            out.push(' ');
        }
    }
    out
}

fn token_shape(tok: &str, colorish: bool) -> String {
    let first = tok.bytes().next().unwrap_or(b' ');
    if first.is_ascii_digit()
        || ((first == b'-' || first == b'+' || first == b'.')
            && tok
                .as_bytes()
                .get(1)
                .is_some_and(|&b| b.is_ascii_digit() || b == b'.'))
    {
        return "N".into();
    }
    if tok.starts_with('#') {
        return "C".into();
    }
    if let Some(open) = tok.find('(') {
        let name = &tok[..open];
        if matches!(
            name,
            "rgb" | "rgba" | "hsl" | "hsla" | "hwb" | "lab" | "lch" | "oklab" | "oklch" | "color"
        ) {
            return "C".into();
        }
        if matches!(name, "url" | "var") {
            return "?".into();
        }
        let inner = tok.get(open + 1..tok.len().saturating_sub(1)).unwrap_or("");
        return format!("{name}({})", shape(inner, colorish));
    }
    if colorish
        && tok.bytes().all(|b| b.is_ascii_alphabetic())
        && !matches!(tok, "auto" | "none" | "inherit" | "initial" | "unset")
    {
        return "C".into();
    }
    tok.to_owned()
}

/// 快照标记元素：`<meta name="{保留名}" content="{JSON}">`。名字带进程级随机后缀
/// （[`crate::node_state::reserved_name`]），页面写的同名 `<meta>` 不会被引擎当成标记。
fn marker_tag(json: &str) -> String {
    let mut tag = String::with_capacity(json.len() + 96);
    tag.push_str("<meta name=\"");
    tag.push_str(crate::node_state::reserved_name(MARKER_NAME));
    tag.push_str("\" content=\"");
    crate::dom::escape_html_attr(json, &mut tag);
    tag.push_str("\">");
    tag
}

/// 交给排版引擎的文档：序列化 HTML，有仍有效果的动画时在 `<head>` 末尾带上快照标记
/// （序列化遍历到 `<head>` 的结束标签时写入，见 [`ScriptDom::serialize_document_with`]）。
///
/// 渲染快照与脚本同步布局（[`crate::layout_bridge`]）共用这一个入口，动画状态只有垫片里的一份
/// （`exported` 是 `anim_shim.js` 导出的当前状态，空串表示没有动画）：引擎在样式重算时把动画效果
/// 算进计算样式（Blink `StyleResolver::ApplyAnimatedStyle`，见 `fl_engine::style::animation`），
/// 快照与 `getComputedStyle` / 几何读取因此看到同一时刻的动画值。
pub(crate) fn document_with_marker(dom: &ScriptDom, exported: &str) -> String {
    snapshot_with_marker(dom, exported).into_html()
}

pub(crate) fn snapshot_with_marker(
    dom: &ScriptDom,
    exported: &str,
) -> crate::dom::SerializedDocument {
    let marker = (!exported.is_empty())
        .then(|| marker_json(dom, exported))
        .flatten()
        .map(|json| marker_tag(&json));
    dom.serialize_snapshot(marker.as_deref())
}

/// 把垫片导出的动画（`{"now", "animations": [{"h": 句柄, …}]}`）换成快照标记的 JSON：
/// 句柄换成元素先序序号，目标已移出文档的动画丢弃。没有动画时返回 `None`。
pub(crate) fn marker_json(dom: &ScriptDom, exported: &str) -> Option<String> {
    let mut v: Value = serde_json::from_str(exported).ok()?;
    let mut index: HashMap<NodeId, usize> = HashMap::new();
    let mut n = 0usize;
    dom.walk_descendant_elements(dom.document, false, &mut |id| {
        index.insert(id, n);
        n += 1;
    });
    let list = v.get_mut("animations")?.as_array_mut()?;
    let mut kept = Vec::new();
    for mut a in list.drain(..) {
        let Some(h) = a.get("h").and_then(Value::as_u64) else {
            continue;
        };
        let Some(el) = dom
            .resolve(h)
            .ok()
            .filter(|id| dom.is_connected(*id))
            .and_then(|id| index.get(&id).copied())
        else {
            continue;
        };
        if let Some(obj) = a.as_object_mut() {
            obj.remove("h");
            obj.insert("el".into(), Value::from(el));
        }
        kept.push(a);
    }
    if kept.is_empty() {
        return None;
    }
    *list = kept;
    serde_json::to_string(&v).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn animation_shorthand_and_longhands() {
        let list = css_animations(&map(&[
            ("animation", "spin 2s linear infinite, fade 1s 500ms both"),
            ("animation-play-state", "paused"),
        ]));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].iterations, None);
        assert_eq!(list[1].delay, 500.0);
        assert!(list[1].paused);
        assert_eq!(list[1].fill, "both");
    }

    #[test]
    fn transition_specs_and_interpolability() {
        let specs = transitions(&map(&[(
            "transition",
            "opacity .3s ease-in, color 1s 200ms",
        )]));
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[1].delay, 200.0);
        assert!(interpolable("opacity", "0", "1"));
        assert!(interpolable("color", "red", "#00f"));
        assert!(!interpolable("display", "none", "block"));
        assert!(!interpolable("width", "auto", "10px"));
        assert!(interpolable("transform", "none", "translateX(10px)"));
    }

    #[test]
    fn keyframe_names_found_in_nested_rules() {
        let names = keyframes_names(&[
            "@media screen { @keyframes  pulse { to { opacity: 0 } } } @-webkit-keyframes 'b' {}"
                .into(),
        ]);
        assert!(names.contains("pulse"));
        assert!(names.contains("b"));
    }
}
