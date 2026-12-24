//! CSS Animations 1、CSS Transitions 1 与 Web Animations 1 在级联里的落点。
//!
//! 引擎不跑真实时间：取样时刻与参考端（`conformance/reference/script_clock.mjs`）的静止状态一致——
//! - **有限动画**按 `finish()` 之后的终态取值（本地时间 = 结束时刻，含 `fill-mode`）；
//! - **无限动画**按虚拟时钟结算结束那一刻取值（脚本快照带来的 `now`；无脚本时为 0，即文档时间线起点）；
//! - `animation-play-state: paused` 从一开始就暂停，停在本地时间 0；
//! - 脚本侧（fl_script）改过的动画（`element.animate()`、`getAnimations()` 上的 `pause()` / `cancel()` /
//!   `currentTime`、脚本触发的过渡）经快照里的标记带来当前时间（见 [`external`]）。
//!
//! 结果以声明的形式插回级联（CSS Cascade 5 §6.1）：动画来源层在作者普通声明之上、`!important` 之下，
//! 过渡来源层在所有来源之上。同一层里 CSS 动画按 `animation-name` 的顺序、脚本动画按创建顺序合成，
//! 后者覆盖前者（只实现 `composite: replace`）。
//!
//! 关键帧缺 0% / 100% 时补「底层值」关键帧（Web Animations 1 §5.3.4 的中性值合成）：底层值取级联里
//! 动画来源层以下胜出的声明；没有声明时取插值初值表，表里也没有的按「不出声明」处理（离散地保留继承 /
//! 初始的计算值）。

pub(crate) mod easing;
pub(crate) mod external;
mod interp;
pub(crate) mod keyframes;
mod longhands;
pub(crate) mod timing;

use std::collections::BTreeMap;

use crate::dom::{DomTree, NodeId, NodeKind};

use self::easing::Easing;
use self::external::{External, Kind, ScriptAnimation, MARKER_NAME};
use self::keyframes::KeyframesRule;
use self::timing::{Sample, Timing};
use super::split_top_level_ws;

/// 整棵树共用的脚本侧动画状态（快照标记）与元素序号。
#[derive(Debug, Default)]
pub(crate) struct TreeState {
    pub external: Option<External>,
    pub index: BTreeMap<NodeId, usize>,
}

/// 快照标记元素的 `name`：基础名 [`MARKER_NAME`] 加 fl_script 的进程级随机后缀（`fl_script::reserved_name`）。
/// 只认 fl_script 写的标记：页面（含没有脚本的静态页）自写的 `<meta name="fushi-layout-animations">` 是
/// 普通文档内容，照常留在树上、计入元素序号。
fn marker_name() -> &'static str {
    fl_script::reserved_name(MARKER_NAME)
}

/// 快照标记 `<meta name="fushi-layout-animations-…">` 是 fl_script 序列化快照时插进 `<head>` 的传输载体，
/// 不是文档内容：参考端的文档里没有它。解析后把它从树上摘下（节点留在 arena 里、父指针清空），
/// 这样它不进 L1 转储、不参与选择器匹配与排版，[`TreeState::from_dom`] 仍能从 arena 里读到它。
pub(crate) fn detach_marker(dom: &mut DomTree) {
    let mut found = Vec::new();
    let mut stack = vec![dom.document];
    while let Some(id) = stack.pop() {
        if dom.tag_name(id) == Some("meta") && dom.attr(id, "name") == Some(marker_name()) {
            found.push(id);
        }
        stack.extend(dom.node(id).children.iter().rev());
    }
    for id in found {
        if let Some(parent) = dom.nodes[id].parent.take() {
            dom.nodes[parent].children.retain(|&child| child != id);
        }
    }
}

/// 摘下的快照标记（[`detach_marker`]）：arena 里父指针为空的标记元素。
fn detached_marker(dom: &DomTree) -> Option<&str> {
    dom.nodes.iter().find_map(|node| match &node.kind {
        NodeKind::Element { tag, attrs }
            if node.parent.is_none()
                && tag == "meta"
                && attrs.get("name").map(String::as_str) == Some(marker_name()) =>
        {
            attrs.get("content").map(String::as_str)
        }
        _ => None,
    })
}

impl TreeState {
    /// 从文档里找快照标记（已摘下的或仍在树上的）；找不到时返回空状态（虚拟时间 0）。
    /// 元素序号按文档先序、不含标记本身，与 fl_script 写标记时的编号一致。
    pub fn from_dom(dom: &DomTree) -> Self {
        let Some(root) = dom.document_element() else {
            return Self::default();
        };
        let mut marker = detached_marker(dom).map(str::to_owned);
        let mut order = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let node = dom.node(id);
            if !matches!(node.kind, NodeKind::Element { .. }) {
                continue;
            }
            if dom.tag_name(id) == Some("meta") && dom.attr(id, "name") == Some(marker_name()) {
                marker = dom.attr(id, "content").map(str::to_owned);
            } else {
                order.push(id);
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        let Some(external) = marker.as_deref().and_then(External::parse) else {
            return Self::default();
        };
        let index = order
            .into_iter()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        Self {
            external: Some(external),
            index,
        }
    }

    /// 该元素上是否有脚本侧动画。
    pub fn has_script_animations(&self, node: NodeId) -> bool {
        !self.script_animations(node).is_empty()
    }

    fn now(&self) -> f64 {
        self.external.as_ref().map_or(0.0, |e| e.now)
    }

    fn script_animations(&self, node: NodeId) -> &[ScriptAnimation] {
        let Some(ext) = &self.external else {
            return &[];
        };
        self.index
            .get(&node)
            .and_then(|i| ext.by_element.get(i))
            .map_or(&[], Vec::as_slice)
    }
}

/// 一个元素（或伪元素）的输入。
pub(super) struct Element<'a> {
    pub node: NodeId,
    /// `""`、`"::before"`、`"::after"`、`"::marker"`。
    pub pseudo: &'a str,
    /// 已按级联优先级升序排好的 `(来源段, 属性, 已代换 var() 的值)`；来源段 `<= normal_max` 的是普通声明。
    pub cascaded: &'a [(u8, &'a str, String)],
    pub normal_max: u8,
    pub current_color: [u8; 4],
    pub parent_color: [u8; 4],
    pub parent_font_size: f64,
}

/// 动画结果：按合成顺序排列的声明（后者覆盖前者）。
#[derive(Debug, Default)]
pub(super) struct Output {
    pub animation: Vec<(String, String)>,
    pub transition: Vec<(String, String)>,
}

/// 计算一个元素的动画 / 过渡声明。
pub(super) fn compute(
    rules: &[KeyframesRule],
    media_ok: &dyn Fn(&[usize]) -> bool,
    tree: &TreeState,
    el: &Element<'_>,
) -> Output {
    let mut out = Output::default();
    let script: Vec<&ScriptAnimation> = tree
        .script_animations(el.node)
        .iter()
        .filter(|a| a.pseudo == el.pseudo)
        .collect();
    let has_animation_decl = el
        .cascaded
        .iter()
        .any(|(_, k, _)| k.starts_with("animation") || k.starts_with("-webkit-animation"));
    if !has_animation_decl && script.is_empty() {
        return out;
    }
    let cx = interp::Context {
        current_color: el.current_color,
    };

    // CSS 动画。
    let specs = longhands::cascade(
        el.cascaded
            .iter()
            .map(|(_, k, v)| (*k, v.clone()))
            .filter(|(k, _)| k.starts_with("animation") || k.starts_with("-webkit-animation")),
    );
    for spec in &specs {
        let Some(rule) = rules
            .iter()
            .rev()
            .find(|r| r.name == spec.name && media_ok(&r.conds))
        else {
            continue;
        };
        let timing = Timing {
            delay: spec.delay,
            duration: spec.duration,
            iterations: spec.iterations,
            direction: spec.direction,
            fill: spec.fill,
            ..Timing::default()
        };
        let scripted = script
            .iter()
            .find(|a| a.kind == Kind::Css && a.index == spec.index && a.name == spec.name);
        let time = match scripted {
            Some(a) => a.time,
            None if spec.paused => Some(0.0),
            None if timing.end_time().is_infinite() => Some(tree.now()),
            // 有限动画：参考端结算后 finish()，取结束时刻。
            None => Some(timing.end_time()),
        };
        let Some(sample) = time.and_then(|t| timing.sample(t, 1.0)) else {
            continue;
        };
        let frames: Vec<Frame> = rule
            .frames
            .iter()
            .map(|f| Frame {
                offset: f.offset,
                easing: f.easing.clone().unwrap_or_else(|| spec.easing.clone()),
                decls: f.decls.clone(),
            })
            .collect();
        apply_effect(&frames, sample, el, cx, &mut out.animation);
    }

    // 脚本动画（element.animate()）与脚本触发的过渡。
    for a in script.iter().filter(|a| a.kind != Kind::Css) {
        let Some(time) = a.time else {
            continue;
        };
        let Some(sample) = a.timing.sample(time, a.rate) else {
            continue;
        };
        let frames: Vec<Frame> = a
            .keyframes
            .iter()
            .map(|k| Frame {
                offset: k.offset,
                easing: k.easing.clone(),
                decls: k.props.clone(),
            })
            .collect();
        let target = if a.kind == Kind::Transition {
            &mut out.transition
        } else {
            &mut out.animation
        };
        apply_effect(&frames, sample, el, cx, target);
    }
    out
}

struct Frame {
    offset: f64,
    easing: Easing,
    decls: Vec<(String, String)>,
}

/// 一个属性的关键帧：偏移、值（`None` 为「无声明的底层值」）、该关键帧起始区间的缓动。
struct PropFrame {
    offset: f64,
    value: Option<String>,
    easing: Easing,
}

/// 关键帧效果在某一迭代进度上的值（Web Animations 1 §5.3.4）。
fn apply_effect(
    frames: &[Frame],
    sample: Sample,
    el: &Element<'_>,
    cx: interp::Context,
    out: &mut Vec<(String, String)>,
) {
    // 属性 → 该属性的关键帧（按偏移排好，展开盒模型简写）。
    let mut props: BTreeMap<String, Vec<PropFrame>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for f in frames {
        for (k, v) in &f.decls {
            if !keyframes::is_animatable(k) {
                continue;
            }
            for (lk, lv) in expand_shorthand(k, v) {
                if !props.contains_key(&lk) {
                    order.push(lk.clone());
                }
                props.entry(lk).or_default().push(PropFrame {
                    offset: f.offset,
                    value: Some(lv),
                    easing: f.easing.clone(),
                });
            }
        }
    }
    for prop in order {
        let Some(mut list) = props.remove(&prop) else {
            continue;
        };
        list.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        // 缺 0% / 100% 时补底层值关键帧。
        if list.first().is_none_or(|f| f.offset != 0.0) {
            list.insert(
                0,
                PropFrame {
                    offset: 0.0,
                    value: underlying(el, &prop),
                    easing: Easing::Linear,
                },
            );
        }
        if list.last().is_none_or(|f| f.offset != 1.0) {
            list.push(PropFrame {
                offset: 1.0,
                value: underlying(el, &prop),
                easing: Easing::Linear,
            });
        }
        if let Some(value) = property_value(&prop, &list, sample, cx) {
            out.push((prop, value));
        }
    }
}

/// 在关键帧列表上按进度取值；`None` 表示取「无声明的底层值」（不出声明）。
fn property_value(
    prop: &str,
    list: &[PropFrame],
    sample: Sample,
    cx: interp::Context,
) -> Option<String> {
    let f = sample.progress;
    let zeros = list.iter().filter(|k| k.offset == 0.0).count();
    let ones = list.iter().filter(|k| k.offset == 1.0).count();
    if f < 0.0 && zeros > 1 {
        return list[0].value.clone();
    }
    if f >= 1.0 && ones > 1 {
        return list[list.len() - 1].value.clone();
    }
    // 区间起点：最后一个偏移 ≤ 进度且 < 1 的关键帧；进度 < 0 时取第一个。
    let start = if f < 0.0 {
        0
    } else {
        list.iter()
            .rposition(|k| k.offset <= f && k.offset < 1.0)
            .unwrap_or(0)
    };
    let end = (start + 1).min(list.len() - 1);
    let (a, b) = (&list[start], &list[end]);
    if start == end || a.offset == b.offset {
        return b.value.clone();
    }
    let local = (f - a.offset) / (b.offset - a.offset);
    let p = a.easing.apply(local, sample.before_flag);
    blend(prop, a.value.as_deref(), b.value.as_deref(), p, cx)
}

/// 中断过渡时，当前值与画面共用颜色、变换和长度的插值。
pub(crate) fn transition_value(
    prop: &str,
    from: &str,
    to: &str,
    p: f64,
    color: Option<&str>,
) -> Option<String> {
    let cx = interp::Context {
        current_color: color.and_then(super::parse_color).unwrap_or([0, 0, 0, 255]),
    };
    blend(prop, Some(from), Some(to), p, cx)
}

/// 两个关键帧值在距离 `p` 处的结果。
fn blend(
    prop: &str,
    from: Option<&str>,
    to: Option<&str>,
    p: f64,
    cx: interp::Context,
) -> Option<String> {
    let discrete = || (if p < 0.5 { from } else { to }).map(str::to_owned);
    let (Some(a), Some(b)) = (from, to) else {
        return discrete();
    };
    if a.trim().eq_ignore_ascii_case(b.trim()) {
        return Some(b.to_owned());
    }
    let (la, lb) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
    match prop {
        // CSS Display 4 §2.9：与 none 之间插值时，(0, 1) 内取非 none 的值。
        "display" if la == "none" || lb == "none" => {
            let pick = if p <= 0.0 {
                a
            } else if p >= 1.0 || la == "none" {
                b
            } else {
                a
            };
            return Some(pick.to_owned());
        }
        // CSS Values 4：visibility 与 visible 之间插值时 (0, 1) 内取 visible。
        "visibility" if la == "visible" || lb == "visible" => {
            let pick = if p <= 0.0 {
                a
            } else if p >= 1.0 {
                b
            } else {
                "visible"
            };
            return Some(pick.to_owned());
        }
        _ => {}
    }
    if prop.starts_with("--") {
        return discrete();
    }
    interp::interpolate(prop, a, b, p, cx).or_else(discrete)
}

/// 盒模型四边简写展开为长写（关键帧之间、关键帧与底层值之间按长写配对）。
fn expand_shorthand(key: &str, value: &str) -> Vec<(String, String)> {
    let sides = |prefix: &str, suffix: &str| -> Option<Vec<(String, String)>> {
        let parts = split_top_level_ws(value);
        let [t, r, b, l] = match parts.as_slice() {
            [a] => [*a, *a, *a, *a],
            [a, b] => [*a, *b, *a, *b],
            [a, b, c] => [*a, *b, *c, *b],
            [a, b, c, d] => [*a, *b, *c, *d],
            _ => return None,
        };
        Some(
            [("top", t), ("right", r), ("bottom", b), ("left", l)]
                .into_iter()
                .map(|(side, v)| (format!("{prefix}{side}{suffix}"), v.to_owned()))
                .collect(),
        )
    };
    let expanded = match key {
        "margin" => sides("margin-", ""),
        "padding" => sides("padding-", ""),
        "inset" => sides("", ""),
        "border-width" => sides("border-", "-width"),
        "border-color" => sides("border-", "-color"),
        "gap" => {
            let parts = split_top_level_ws(value);
            match parts.as_slice() {
                [a] => Some(vec![
                    ("row-gap".to_owned(), (*a).to_owned()),
                    ("column-gap".to_owned(), (*a).to_owned()),
                ]),
                [a, b] => Some(vec![
                    ("row-gap".to_owned(), (*a).to_owned()),
                    ("column-gap".to_owned(), (*b).to_owned()),
                ]),
                _ => None,
            }
        }
        _ => None,
    };
    expanded.unwrap_or_else(|| vec![(key.to_owned(), value.to_owned())])
}

/// 底层值：动画来源层以下胜出的声明（含覆盖它的简写）；没有声明时取插值初值。
fn underlying(el: &Element<'_>, prop: &str) -> Option<String> {
    for (band, k, v) in el.cascaded.iter().rev() {
        if *band > el.normal_max {
            continue;
        }
        if *k == prop {
            return Some(v.clone());
        }
        if let Some((_, lv)) = expand_shorthand(k, v)
            .into_iter()
            .find(|(lk, _)| lk == prop && *k != lk)
        {
            return Some(lv);
        }
    }
    initial_value(el, prop)
}

/// 常见可插值属性在没有声明时的计算值（继承属性取父元素的值）。
fn initial_value(el: &Element<'_>, prop: &str) -> Option<String> {
    let c = el.parent_color;
    Some(match prop {
        "opacity" | "flex-shrink" => "1".into(),
        "flex-grow" | "order" => "0".into(),
        "transform" | "filter" | "backdrop-filter" | "box-shadow" | "text-shadow" | "translate"
        | "rotate" | "scale" => "none".into(),
        "background-color" => "transparent".into(),
        "color" => format!(
            "rgba({}, {}, {}, {})",
            c[0],
            c[1],
            c[2],
            interp::fmt_num(f64::from(c[3]) / 255.0)
        ),
        "font-size" => format!("{}px", interp::fmt_num(el.parent_font_size)),
        "letter-spacing" | "word-spacing" => "0px".into(),
        "visibility" => "visible".into(),
        p if p.starts_with("margin-") || p.starts_with("padding-") => "0px".into(),
        p if p.starts_with("border-") && p.ends_with("-color") => "currentcolor".into(),
        p if p.starts_with("border-") && p.ends_with("-radius") => "0px".into(),
        "row-gap" | "column-gap" => "normal".into(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element<'a>(cascaded: &'a [(u8, &'a str, String)]) -> Element<'a> {
        Element {
            node: 0,
            pseudo: "",
            cascaded,
            normal_max: 2,
            current_color: [0, 0, 0, 255],
            parent_color: [0, 0, 0, 255],
            parent_font_size: 16.0,
        }
    }

    fn rules(css: &str) -> Vec<KeyframesRule> {
        vec![keyframes::parse_body("k".into(), Vec::new(), css)]
    }

    fn run(css: &str, cascaded: &[(u8, &str, String)]) -> Vec<(String, String)> {
        compute(
            &rules(css),
            &|_| true,
            &TreeState::default(),
            &element(cascaded),
        )
        .animation
    }

    #[test]
    fn finite_animation_takes_finished_state() {
        let decl = |v: &str| vec![(1u8, "animation", v.to_owned())];
        let css = "from { opacity: 0 } to { opacity: .5 }";
        assert_eq!(
            run(css, &decl("k 1s forwards")),
            [("opacity".into(), "0.5".into())]
        );
        assert!(run(css, &decl("k 1s")).is_empty());
        assert_eq!(
            run(css, &decl("k 1s 2 alternate both")),
            [("opacity".into(), "0".into())]
        );
        // 暂停的动画停在起点：延迟期间只有 backwards 填充生效。
        assert_eq!(
            run(css, &decl("k 1s 1s paused backwards")),
            [("opacity".into(), "0".into())]
        );
    }

    #[test]
    fn implicit_keyframes_use_underlying() {
        let cascaded = vec![
            (1u8, "margin", "10px".to_owned()),
            (1u8, "animation", "k 1s 1.5 linear forwards".to_owned()),
        ];
        let out = run("50% { margin-left: 30px }", &cascaded);
        // 1.5 次迭代停在 50%：取 50% 关键帧本身。
        assert_eq!(out, [("margin-left".into(), "30px".into())]);
    }

    #[test]
    fn infinite_animation_samples_at_now() {
        let cascaded = vec![(1u8, "animation", "k 1s linear infinite".to_owned())];
        let out = run(
            "from { transform: rotate(0deg) } to { transform: rotate(360deg) }",
            &cascaded,
        );
        assert_eq!(out, [("transform".into(), "rotate(0deg)".into())]);
    }

    #[test]
    fn display_none_keyframes() {
        let cascaded = vec![
            (1u8, "display", "block".to_owned()),
            (1u8, "animation", "k 1s linear forwards 0.5".to_owned()),
        ];
        let out = run("to { display: none }", &cascaded);
        assert_eq!(out, [("display".into(), "block".into())]);
    }
}
