//! 命令行按一次渲染收集样式诊断，不改变级联结果。计数单位为匹配的不同属性值组合及解析到的未知规则。
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
};

#[derive(Default, Serialize)]
pub struct Report {
    pub unknown_properties: BTreeMap<String, usize>,
    pub unsupported_values: BTreeMap<String, usize>,
    pub unknown_at_rules: BTreeMap<String, usize>,
    pub rejected_selectors: usize,
    pub resource_errors: usize,
    pub permission_denied: usize,
    /// 只有拿到脚本文档运行报告才提供计数。未测不能计零。
    pub dom_calls: Option<usize>,
    pub dom_apis: BTreeMap<&'static str, usize>,
    pub script_errors: Option<usize>,
    pub media_denied: Option<usize>,
    pub render_succeeded: Option<bool>,
}

#[derive(Default)]
struct Collector {
    report: Report,
    checked: HashSet<(String, String)>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Collector>> = const { RefCell::new(None) };
}

/// 诊断需要本轮实际匹配的属性与资源拒绝，不能跳过排版。
pub(crate) fn collecting() -> bool {
    ACTIVE.with(|state| state.borrow().is_some())
}

/// 限定到当前渲染线程；提前返回或 panic 时也恢复外层采集状态。
struct Scope(Option<Collector>, std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with(|state| state.replace(self.0.take()));
    }
}

pub fn collect<T>(render: impl FnOnce() -> T) -> (T, Report) {
    let _scope = Scope(
        ACTIVE.with(|state| state.replace(Some(Collector::default()))),
        std::marker::PhantomData,
    );
    let out = render();
    let report = ACTIVE.with(|state| state.take().expect("采集已开始").report);
    (out, report)
}

/// 脚本工作线程只返回固定名称计数，协调器在原渲染线程归并各框架。
pub fn script_report(report: &fl_script::ScriptReport) {
    ACTIVE.with(|state| {
        if let Some(c) = state.borrow_mut().as_mut() {
            let r = &mut c.report;
            *r.media_denied.get_or_insert(0) += report.media_denied;
            *r.dom_calls.get_or_insert(0) += report.dom_gaps.values().sum::<usize>();
            for (&name, &count) in &report.dom_gaps {
                *r.dom_apis.entry(name).or_default() += count;
            }
        }
    });
}

pub fn script_errors(count: usize) {
    ACTIVE.with(|state| {
        if let Some(c) = state.borrow_mut().as_mut() {
            *c.report.script_errors.get_or_insert(0) += count;
        }
    });
}

pub(crate) fn resource_error() {
    ACTIVE.with(|state| {
        if let Some(c) = state.borrow_mut().as_mut() {
            c.report.resource_errors += 1;
        }
    });
}

pub(crate) fn denied() {
    ACTIVE.with(|state| {
        if let Some(c) = state.borrow_mut().as_mut() {
            c.report.permission_denied += 1;
        }
    });
}

pub(super) fn rejected_selector() {
    ACTIVE.with(|state| {
        if let Some(c) = state.borrow_mut().as_mut() {
            c.report.rejected_selectors += 1;
        }
    });
}

pub(super) fn at_rule(name: &str) {
    ACTIVE.with(|state| {
        if let Some(c) = state.borrow_mut().as_mut() {
            *c.report
                .unknown_at_rules
                .entry(name.to_owned())
                .or_default() += 1;
        }
    });
}

pub(super) fn matched(stream: &[(super::DeclKey, &str, &str)]) {
    ACTIVE.with(|state| {
        let mut state = state.borrow_mut();
        let Some(c) = state.as_mut() else { return };
        for &((band, ..), key, value) in stream {
            if !super::is_author_band(band) || key.starts_with("--") {
                continue;
            }
            if !c.checked.insert((key.to_owned(), value.to_owned())) {
                continue;
            }
            if !super::supports::declaration_supported(key, "initial") {
                *c.report
                    .unknown_properties
                    .entry(key.to_owned())
                    .or_default() += 1;
            } else if !super::supports::declaration_supported(key, value) {
                *c.report
                    .unsupported_values
                    .entry(key.to_owned())
                    .or_default() += 1;
            }
        }
    });
}
