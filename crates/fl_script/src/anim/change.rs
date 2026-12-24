//! CSS Transitions 1 §3。按本次层叠选中的最后一项，继续、取消或从当前值建立新过渡。
//! 动画的活动状态和进度来自当前窗口，在脚本修改播放时间或取消后不能用宿主时钟猜测。
use super::value::equivalent;
use super::{can_start, transitions, NodeHandle, SyncReport, TransitionSpec, TransitionStart};
use crate::shorthand::transition_initial;
use crate::{easing::Easing, LayoutProvider};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type Values = BTreeMap<String, String>;
type Items = BTreeMap<String, TransitionStart>;

#[derive(Deserialize)]
pub(super) struct Instant {
    h: NodeHandle,
    property: String,
    before: bool,
    progress: f64,
}

#[derive(Debug, Serialize)]
pub(super) struct Cancellation {
    h: NodeHandle,
    property: String,
}

#[derive(Debug, Default)]
pub(super) struct Active(BTreeMap<NodeHandle, Items>);

struct Running {
    start: TransitionStart,
    fraction: f64,
}

pub(super) struct Changes<'a> {
    pending: BTreeMap<NodeHandle, BTreeMap<String, Running>>,
    provider: Option<&'a dyn LayoutProvider>,
}

impl Active {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn sample<'a>(
        &mut self,
        input: &str,
        provider: Option<&'a dyn LayoutProvider>,
    ) -> Changes<'a> {
        let mut changes = Changes {
            pending: BTreeMap::new(),
            provider,
        };
        let mut active = std::mem::take(&mut self.0);
        if active.is_empty() || input.is_empty() {
            return changes;
        }
        let Ok(samples) = serde_json::from_str::<BTreeMap<usize, Instant>>(input) else {
            return changes;
        };
        for sample in samples.into_values() {
            let Some(start) = active
                .get_mut(&sample.h)
                .and_then(|items| items.remove(&sample.property))
            else {
                continue;
            };
            let easing = Easing::parse(&start.easing).unwrap_or_default();
            let fraction = easing.apply(sample.progress, sample.before);
            changes
                .pending
                .entry(sample.h)
                .or_default()
                .insert(sample.property, Running { start, fraction });
        }
        changes
    }
}

pub(super) struct Element<'a> {
    handle: NodeHandle,
    plan: &'a Plan,
    current: BTreeMap<String, Running>,
    provider: Option<&'a dyn LayoutProvider>,
}

/// 同样式元素共享的不可变参数。活动的播放进度和取消记录仍按句柄保存。
#[derive(Default)]
pub(super) struct Plan {
    rules: BTreeMap<String, usize>,
    specs: Vec<TransitionSpec>,
}

impl Plan {
    pub(super) fn new(style: &Values) -> Self {
        let specs = transitions(style);
        let mut rules = BTreeMap::new();
        // 同时覆盖简写的各个长属性。先选最后一次匹配，再检查时长；
        // 后写的零时长或已经结束的负延迟也能覆盖先前的 all。
        for (i, spec) in specs.iter().enumerate() {
            let name = spec
                .property
                .strip_prefix("-webkit-")
                .unwrap_or(&spec.property);
            rules.insert(name.to_owned(), i);
            if let Some(longhands) = crate::shorthand::longhands_of(name) {
                rules.extend(longhands.into_iter().map(|key| (key, i)));
            }
        }
        Self { rules, specs }
    }
}

impl Changes<'_> {
    pub(super) fn element<'a>(&'a mut self, handle: NodeHandle, plan: &'a Plan) -> Element<'a> {
        Element {
            handle,
            plan,
            current: self.pending.remove(&handle).unwrap_or_default(),
            provider: self.provider,
        }
    }
}

impl Running {
    fn value(&self, provider: Option<&dyn LayoutProvider>, color: Option<&str>) -> String {
        let t = &self.start;
        if self.fraction == 0.0 {
            return t.from.clone();
        }
        if self.fraction == 1.0 {
            return t.to.clone();
        }
        if let Some(v) = provider
            .and_then(|p| p.transition_value(&t.property, &t.from, &t.to, self.fraction, color))
        {
            return v;
        }
        // 无排版提供者的独立脚本会话对同量纲数值直接求值。
        if let Some(v) = number_between(&t.from, &t.to, self.fraction) {
            return v;
        }
        if self.fraction < 0.5 {
            t.from.clone()
        } else {
            t.to.clone()
        }
    }

    fn adjust(&self, next: &mut TransitionStart) {
        if self.start.adjusted != next.to {
            return;
        }
        let factor = (self.fraction * self.start.factor + (1. - self.start.factor))
            .abs()
            .min(1.);
        next.factor = factor;
        next.adjusted.clone_from(&self.start.to);
        next.duration *= factor;
        if next.delay < 0.0 {
            next.delay *= factor;
        }
    }
}

fn number_between(a: &str, b: &str, p: f64) -> Option<String> {
    let split = |s: &str| crate::easing::number_end(s);
    let (a, unit) = a.split_at(split(a)?);
    let (b, other) = b.split_at(split(b)?);
    if !(unit.eq_ignore_ascii_case(other)
        && unit.bytes().all(|x| x.is_ascii_alphabetic() || x == b'%'))
    {
        return None;
    }
    let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
    let value = a + (b - a) * p;
    value.is_finite().then(|| format!("{value}{unit}"))
}

impl Element<'_> {
    fn spec(&self, prop: &str) -> Option<&TransitionSpec> {
        let wildcard = if prop.starts_with("--") {
            None
        } else {
            self.plan.rules.get("all")
        };
        let index = self.plan.rules.get(prop).max(wildcard)?;
        self.plan.specs.get(*index)
    }

    pub(super) fn exiting(&self, before: Option<&Values>) -> bool {
        let Some(spec) = self.spec("display") else {
            return false;
        };
        if self.current.contains_key("display") {
            return true;
        }
        before.and_then(|m| m.get("display")).is_some_and(|old| {
            !old.eq_ignore_ascii_case("none") && can_start("display", old, "none", spec)
        })
    }

    fn start(
        &self,
        prop: &str,
        old: &str,
        to: &str,
        color: Option<&str>,
    ) -> Option<TransitionStart> {
        let spec = self.spec(prop)?;
        let running = self.current.get(prop);
        let from = running.map_or_else(|| old.to_owned(), |r| r.value(self.provider, color));
        if equivalent(prop, &from, to) || !can_start(prop, &from, to, spec) {
            return None;
        }
        let mut next = TransitionStart {
            h: self.handle,
            property: prop.into(),
            adjusted: from.clone(),
            from,
            to: to.into(),
            duration: spec.duration,
            delay: spec.delay,
            easing: spec.easing.to_string(),
            factor: 1.,
        };
        if let Some(active) = running {
            active.adjust(&mut next);
        }
        (next.duration + next.delay > 0.).then_some(next)
    }

    pub(super) fn update(
        mut self,
        previous: &Values,
        values: &Values,
        active: &mut Active,
        report: &mut SyncReport,
    ) {
        if self.plan.specs.is_empty() && self.current.is_empty() {
            return;
        }
        let mut next = Items::new();
        let color = previous.get("color").map(String::as_str);
        // 只补实际改变的长属性。出现和消失都要比较，避免为每个节点铺满全部初始值。
        let removed = previous.keys().filter(|p| !values.contains_key(*p));
        for prop in values.keys().chain(removed) {
            if self.spec(prop).is_none() {
                continue;
            }
            let Some(from) = endpoint(previous, prop) else {
                continue;
            };
            let Some(to) = endpoint(values, prop) else {
                continue;
            };
            if equivalent(prop, from, to) {
                if let Some(run) = self.current.remove(prop) {
                    next.insert(prop.clone(), run.start);
                }
            } else if let Some(start) = self.start(prop, from, to, color) {
                self.current.remove(prop);
                next.insert(prop.clone(), start.clone());
                report.transitions.push(start);
            }
        }
        // 没有匹配项、目标消失、值已到达或组合时长非正的正在运行项才单独取消。
        for property in self.current.into_keys() {
            report.stopped.push(Cancellation {
                h: self.handle,
                property,
            });
        }
        if !next.is_empty() {
            active.0.insert(self.handle, next);
        }
    }
}

fn endpoint<'a>(map: &'a Values, property: &str) -> Option<&'a str> {
    let value = map
        .get(property)
        .map(String::as_str)
        .or_else(|| transition_initial(property))?;
    if value == "currentcolor" {
        map.get("color")
            .map(String::as_str)
            .or_else(|| transition_initial("color"))
    } else {
        Some(value)
    }
}
