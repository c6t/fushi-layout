//! Issue #18 引擎选型实测：同一份 DOM 子集垫片（`crates/fl_script/src/dom_shim.js`）、同一个 Rust DOM
//! （`fl_script::dom::ScriptDom`）、同一段 jQuery 3.7.1 与同一组操作，分别跑在
//! - QuickJS（rquickjs 0.11 / QuickJS-ng）：直接用 `fl_script::ScriptSession`（已选定的生产实现，
//!   含工作线程、中断回调、内存 / 栈上限等全部沙箱开销）；
//! - Boa 0.21：本文件内实现同名原生桥（线程局部状态 + 函数指针，不含沙箱预算），垫片与操作完全相同。
//!   `docs/script-engine.md` §2 的数字是用 Boa 0.20 测的；0.20 的 boa_gc 在弱引用标记阶段
//!   （ephemeron 值、WeakMap）出队时不查也不置标记位，WeakMap 的值带环（任何对象经原型 ↔ constructor
//!   都成环）时标记队列无限增长直至内存耗尽，而 fl_script 的 web_shim.js 以对象作 WeakMap 值，
//!   0.20 已无法跑完当前垫片，故升到修复了该缺陷的 0.21（`Tracer::trace_until_empty` 先查标记）。
//!
//! 内存用计数型全局分配器统计（`fl_script` 让 QuickJS 经 `RustAllocator` 走 Rust 分配器，两边口径一致）。
//!
//! **一次性选型基准**（issue #70）：引擎已裁定为 QuickJS，这里只为复现 `docs/script-engine.md` §2
//! 的数字而保留，不随 fl_script 演进补测新功能，计时结果也不作为任何门槛。CI 的
//! `script-engine-bench` job 只保证它仍能编译（fmt / clippy）并跑通一次两引擎的 jQuery 冒烟，
//! 防止 fl_script 改桥 / 垫片后漂移到无法复现；Boa 与 `peak_alloc` 依赖只用于这里，
//! 锁文件不随主工作区升级。
//!
//! 用法：
//! - `cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- <jquery.js> [轮数]`
//! - `cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- --probe`

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use boa_engine::object::ObjectInitializer;
use boa_engine::{
    js_string, Context, JsArgs, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, Source,
};
use fl_script::dom::{DomError, NodeId, ScriptDom};
use fl_script::runtime::engine_bench;
use fl_script::{ConsoleReport, ScriptConfig, ScriptSession};
use peak_alloc::PeakAlloc;
use serde::Serialize;

// 计数型全局分配器（peak_alloc 提供，本文件不写 unsafe）。
#[global_allocator]
static GLOBAL: PeakAlloc = PeakAlloc;

fn current_bytes() -> usize {
    GLOBAL.current_usage()
}

fn peak_bytes() -> usize {
    GLOBAL.peak_usage()
}

fn reset_peak() -> usize {
    GLOBAL.reset_peak_usage();
    GLOBAL.current_usage()
}

const VIRTUAL_EPOCH_MS: u64 = 1_700_000_000_000;

const HTML: &str = r#"<!DOCTYPE html>
<html lang="en"><head><style>
.panel { display: none; }
.active { color: #1d4e89; }
</style></head><body>
<div class="dict-entry">
  <button id="btn">Toggle</button>
  <div id="panel" class="panel"><p>Definition body</p></div>
</div>
</body></html>"#;

const READY_JS: &str = r#"
$(document).ready(function () {
  $('#btn').addClass('ready').attr('data-wired', '1').css('padding-left', '6px');
  $('#btn').on('click', function () {
    $('#panel').toggle();
    $(this).toggleClass('active');
  });
});
"#;

#[derive(Default, Clone, Copy)]
struct Sample {
    cold_engine: Duration,
    init: Duration,
    load_jq: Duration,
    ready: Duration,
    click: Duration,
    peak_bytes: usize,
    retained_bytes: usize,
}

fn panel_display(dom: &ScriptDom) -> String {
    let panel = dom
        .get_element_by_id(dom.document, "panel")
        .expect("#panel");
    dom.computed_style_map(panel)
        .get("display")
        .cloned()
        .unwrap_or_default()
}

fn bench_config() -> ScriptConfig {
    ScriptConfig {
        call_time_limit: Duration::from_secs(30),
        ..ScriptConfig::default()
    }
}

fn bench_qjs(jq: &str) -> Sample {
    let mut s = Sample::default();
    let t = Instant::now();
    let bare_rt = rquickjs::Runtime::new().expect("qjs rt");
    let bare_ctx = rquickjs::Context::full(&bare_rt).expect("qjs ctx");
    s.cold_engine = t.elapsed();
    drop(bare_ctx);
    drop(bare_rt);

    let base = reset_peak();
    let t = Instant::now();
    let mut sess = ScriptSession::new(HTML, bench_config()).expect("QuickJS 会话");
    s.init = t.elapsed();

    let t = Instant::now();
    sess.eval_script(jq).expect("QuickJS 加载 jQuery");
    s.load_jq = t.elapsed();

    let t = Instant::now();
    sess.eval_script(READY_JS).expect("QuickJS ready");
    let report = sess.run_document_scripts().expect("QuickJS 生命周期");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    s.ready = t.elapsed();

    let t = Instant::now();
    assert!(sess.click("#btn").expect("QuickJS 点击"));
    s.click = t.elapsed();

    let display = sess.with_dom(panel_display).expect("QuickJS DOM");
    assert_eq!(display, "block", "QuickJS: jQuery .toggle() 未生效");
    s.peak_bytes = peak_bytes().saturating_sub(base);
    s.retained_bytes = current_bytes().saturating_sub(base);
    drop(sess);
    s
}

// ---------------- Boa：最小原生桥（对照用，不含沙箱预算） ----------------

/// Boa 侧共享状态：同一个 Rust DOM + 虚拟时钟定时器。
struct BoaState {
    dom: ScriptDom,
    console: ConsoleReport,
    animations: engine_bench::Animations,
    now_ms: u64,
    next_timer: u64,
    timers: BTreeMap<u64, (u64, u64, bool)>,
}

thread_local! {
    static BOA_STATE: RefCell<Option<Rc<RefCell<BoaState>>>> = const { RefCell::new(None) };
    static BOA_RANDOM: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn st() -> Rc<RefCell<BoaState>> {
    BOA_STATE
        .with(|s| s.borrow().clone())
        .expect("Boa 状态未初始化")
}

fn s_val(s: &str) -> JsValue {
    JsValue::from(js_string!(s))
}

fn json_val<T: Serialize>(v: &T) -> JsValue {
    s_val(&serde_json::to_string(v).unwrap_or_default())
}

fn dom_err(e: &DomError) -> JsValue {
    s_val(&format!("{}:{e}", e.dom_exception_name()))
}

fn id_val(id: NodeId) -> JsValue {
    JsValue::from(i32::try_from(id).unwrap_or(i32::MAX))
}

fn opt_id(id: Option<NodeId>) -> JsValue {
    JsValue::from(id.map_or(-1, |v| i32::try_from(v).unwrap_or(i32::MAX)))
}

fn id_or_err(r: Result<NodeId, DomError>) -> JsValue {
    r.map_or_else(|e| dom_err(&e), id_val)
}

fn unit_or_err<T>(r: Result<T, DomError>) -> JsValue {
    r.map_or_else(|e| dom_err(&e), |_| JsValue::undefined())
}

fn a_num(a: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<f64> {
    a.get_or_undefined(i).to_number(ctx)
}

fn a_str(a: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(a.get_or_undefined(i)
        .to_string(ctx)?
        .to_std_string_escaped())
}

/// 节点 ID：越界或非法时报 TypeError（与 fl_script 一致）。
fn a_node(a: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<NodeId> {
    let n = a_num(a, i, ctx)?;
    let id = if n.is_finite() && n >= 0.0 && n.fract() == 0.0 {
        n as NodeId
    } else {
        usize::MAX
    };
    st().borrow()
        .dom
        .check_id(id)
        .map_err(|_| JsNativeError::typ().with_message("无效节点").into())
}

fn syntax_err(e: String) -> boa_engine::JsError {
    JsNativeError::syntax().with_message(e).into()
}

type BoaFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn boa_bridge(ctx: &mut Context, sources: [&'static str; 2]) -> JsObject {
    let functions: &[(&str, BoaFn)] = &[
        ("getNodeInfoJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let s = st();
            let s = s.borrow();
            Ok(s_val(
                &serde_json::json!({
                    "nodeType": s.dom.nodes[id].kind.node_type(),
                    "tag": s.dom.tag_name(id).unwrap_or(""),
                })
                .to_string(),
            ))
        }),
        ("getSpecialNode", |_, a, c| {
            let d = a_node(a, 0, c)?;
            let name = a_str(a, 1, c)?;
            Ok(opt_id(st().borrow().dom.special_node(d, &name)))
        }),
        ("createSubDocument", |_, _, _| {
            Ok(id_or_err(st().borrow_mut().dom.create_sub_document()))
        }),
        ("createElem", |_, a, c| {
            let t = a_str(a, 0, c)?;
            Ok(id_or_err(st().borrow_mut().dom.create_element(&t)))
        }),
        ("createText", |_, a, c| {
            let t = a_str(a, 0, c)?;
            Ok(id_or_err(st().borrow_mut().dom.create_text(&t)))
        }),
        ("createComment", |_, a, c| {
            let t = a_str(a, 0, c)?;
            Ok(id_or_err(st().borrow_mut().dom.create_comment(&t)))
        }),
        ("createFragment", |_, _, _| {
            Ok(id_or_err(st().borrow_mut().dom.create_fragment()))
        }),
        ("getAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let name = a_str(a, 1, c)?;
            if name == "style" && a.get_or_undefined(2).to_boolean() {
                return Ok(json_val(&engine_bench::declarations(
                    &st().borrow().dom,
                    id,
                )));
            }
            Ok(st()
                .borrow()
                .dom
                .attr(id, &name)
                .map_or_else(JsValue::null, s_val))
        }),
        ("setAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let (n, v) = (a_str(a, 1, c)?, a_str(a, 2, c)?);
            let saved = if n == "style" && a.len() > 3 {
                Some(a_str(a, 3, c)?)
            } else {
                None
            };
            let result = engine_bench::set_attribute(
                &mut st().borrow_mut().dom,
                id,
                &n,
                &v,
                saved.as_deref(),
            )
            .map_err(|_| JsNativeError::typ().with_message("无效的 CSSOM 声明"))?;
            Ok(unit_or_err(result))
        }),
        ("removeAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let n = a_str(a, 1, c)?;
            st().borrow_mut().dom.remove_attr(id, &n);
            Ok(JsValue::undefined())
        }),
        ("hasAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let n = a_str(a, 1, c)?;
            Ok(JsValue::from(st().borrow().dom.has_attr(id, &n)))
        }),
        ("getAttrsJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(json_val(&st().borrow().dom.attrs_pairs(id)))
        }),
        ("getText", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(s_val(&st().borrow().dom.text_content(id)))
        }),
        ("setText", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let v = a_str(a, 1, c)?;
            Ok(unit_or_err(st().borrow_mut().dom.set_text_content(id, &v)))
        }),
        ("getInnerHtml", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(s_val(&st().borrow().dom.inner_html(id)))
        }),
        ("setInnerHtml", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let v = a_str(a, 1, c)?;
            Ok(unit_or_err(st().borrow_mut().dom.set_inner_html(id, &v)))
        }),
        ("getOuterHtml", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(s_val(&st().borrow().dom.outer_html(id)))
        }),
        ("getParent", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(opt_id(st().borrow().dom.nodes[id].parent))
        }),
        ("getSibling", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let delta = a.get_or_undefined(1).to_i32(c)?;
            let elems = a.get_or_undefined(2).to_boolean();
            Ok(opt_id(st().borrow().dom.sibling(id, delta, elems)))
        }),
        ("getChildNodesJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(json_val(&st().borrow().dom.nodes[id].children))
        }),
        ("getChildrenJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(json_val(&st().borrow().dom.element_children(id)))
        }),
        ("appendChild", |_, a, c| {
            let (p, ch) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(unit_or_err(st().borrow_mut().dom.append_child(p, ch)))
        }),
        ("insertBefore", |_, a, c| {
            let (p, ch) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            let r = if a_num(a, 2, c)? < 0.0 {
                None
            } else {
                Some(a_node(a, 2, c)?)
            };
            Ok(unit_or_err(st().borrow_mut().dom.insert_before(p, ch, r)))
        }),
        ("removeChild", |_, a, c| {
            let (p, ch) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(unit_or_err(st().borrow_mut().dom.remove_child(p, ch)))
        }),
        ("replaceChild", |_, a, c| {
            let (p, n, o) = (a_node(a, 0, c)?, a_node(a, 1, c)?, a_node(a, 2, c)?);
            Ok(unit_or_err(st().borrow_mut().dom.replace_child(p, n, o)))
        }),
        ("cloneNode", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let deep = a.get_or_undefined(1).to_boolean();
            Ok(id_or_err(st().borrow_mut().dom.clone_node(id, deep)))
        }),
        ("contains", |_, a, c| {
            let (x, y) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(JsValue::from(st().borrow().dom.contains(x, y)))
        }),
        ("isConnected", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(JsValue::from(st().borrow().dom.is_connected(id)))
        }),
        ("comparePos", |_, a, c| {
            let (x, y) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(JsValue::from(i32::from(
                st().borrow().dom.compare_document_position(x, y),
            )))
        }),
        ("getById", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let t = a_str(a, 1, c)?;
            Ok(opt_id(st().borrow().dom.get_element_by_id(r, &t)))
        }),
        ("getByTagJson", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let t = a_str(a, 1, c)?;
            Ok(json_val(&st().borrow().dom.get_elements_by_tag_name(r, &t)))
        }),
        ("getByClassJson", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let t = a_str(a, 1, c)?;
            Ok(json_val(
                &st().borrow().dom.get_elements_by_class_name(r, &t),
            ))
        }),
        ("queryOne", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let sel = a_str(a, 1, c)?;
            let found = st().borrow().dom.query_selector(r, &sel);
            found.map(opt_id).map_err(syntax_err)
        }),
        ("queryAllJson", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let sel = a_str(a, 1, c)?;
            let found = st().borrow().dom.query_selector_all(r, &sel);
            found.map(|ids| json_val(&ids)).map_err(syntax_err)
        }),
        ("matches", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let sel = a_str(a, 1, c)?;
            let s = st();
            let m = fl_script::selector::matches_selector_list(&s.borrow().dom, id, &sel);
            m.map(JsValue::from).map_err(syntax_err)
        }),
        // 与 fl_script 无布局提供者时（`layout_bridge::computed_style_from_snapshot(None, ..)`）相同：
        // `{values, longhands}`，简化级联的长属性打底，解析 `currentcolor`，再由长属性序列化简写。
        ("inlineStyleDisabled", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let value = a.get_or_undefined(1).as_boolean();
            let was = engine_bench::inline_style_disabled(&mut st().borrow_mut().dom, id, value);
            Ok(was.map_or_else(JsValue::null, JsValue::from))
        }),
        ("elementsAtJson", |_, a, c| {
            let point = [a_num(a, 0, c)?, a_num(a, 1, c)?];
            let first = a.get_or_undefined(2).to_boolean();
            Ok(json_val(&engine_bench::elements_at(
                &st().borrow().dom,
                point,
                first,
            )))
        }),
        ("consoleMessage", |_, a, c| {
            let level = a_str(a, 0, c)?;
            let depth = a_num(a, 1, c)? as usize;
            let elapsed = a_num(a, 2, c)? as u64;
            engine_bench::console_message(&mut st().borrow_mut().console, &level, depth, elapsed);
            Ok(JsValue::undefined())
        }),
        ("inlineParts", |_, a, c| {
            Ok(json_val(&engine_bench::inline_parts(
                &a_str(a, 0, c)?,
                &a_str(a, 1, c)?,
            )))
        }),
        ("inlineText", |_, a, c| {
            if a.len() == 2 {
                let text = engine_bench::boundary_text(&a_str(a, 0, c)?, &a_str(a, 1, c)?);
                return Ok(s_val(text.as_deref().unwrap_or_default()));
            }
            let text = engine_bench::transition_text([
                &a_str(a, 0, c)?,
                &a_str(a, 1, c)?,
                &a_str(a, 2, c)?,
                &a_str(a, 3, c)?,
                &a_str(a, 4, c)?,
            ]);
            Ok(s_val(text.as_deref().unwrap_or_default()))
        }),
        ("getComputedStyleJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let mut values = st().borrow().dom.computed_longhand_map(id);
            fl_script::shorthand::resolve_current_color(&mut values);
            let longhands: Vec<String> = values
                .keys()
                .filter(|k| !fl_script::shorthand::is_shorthand(k))
                .cloned()
                .collect();
            fl_script::shorthand::serialize_shorthands(&mut values);
            Ok(json_val(
                &serde_json::json!({ "values": values, "longhands": longhands }),
            ))
        }),
        // 无布局提供者时的近似几何（`layout_bridge::approximate_geometry`）：渲染中 100×20，否则 0×0。
        ("layoutGeometryJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let s = st();
            let dom = &s.borrow().dom;
            let rendered = dom.is_rendered(id);
            let (w, h) = if rendered { (100.0, 20.0) } else { (0.0, 0.0) };
            let style = dom.computed_style_map(id);
            let pick = |k: &str, d: &str| style.get(k).cloned().unwrap_or_else(|| d.to_owned());
            let rect = serde_json::json!({ "x": 0.0, "y": 0.0, "width": w, "height": h });
            Ok(json_val(&serde_json::json!({
                "has_box": rendered,
                "rect": rect,
                "client_rect": rect,
                "fragments": [],
                "border": [0.0, 0.0, 0.0, 0.0],
                "scrollbar": [0.0, 0.0, 0.0, 0.0],
                "scroll_width": w,
                "scroll_height": h,
                "viewport": [360.0, 640.0],
                "position": pick("position", "static"),
                "display": pick("display", "inline"),
                "overflow": overflow_pair(&style),
                "scroll_offset": dom.scroll_offset(id),
                "scroll_range": [[0.0, 0.0], [0.0, 0.0]],
                "exact": false,
            })))
        }),
        // 无布局提供者时视口固定为 360×640（fl_script `native_viewport_json`）。
        ("viewportJson", |_, _, _| Ok(s_val("[360,640]"))),
        // 无布局提供者时取 `ScriptDom` 记录的视口滚动位置，夹取区间全为 0（`viewport_scroll_reply(None, ..)`）。
        ("viewportScrollJson", |_, _, _| {
            let scroll = st().borrow().dom.viewport_scroll();
            Ok(json_val(
                &serde_json::json!({ "scroll": scroll, "range": [[0.0, 0.0], [0.0, 0.0]] }),
            ))
        }),
        ("setScrollOffset", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let (x, y) = (a_num(a, 1, c)?, a_num(a, 2, c)?);
            st().borrow_mut().dom.set_scroll_offset(id, [x, y]);
            Ok(JsValue::undefined())
        }),
        ("setViewportScroll", |_, a, c| {
            let (x, y) = (a_num(a, 0, c)?, a_num(a, 1, c)?);
            st().borrow_mut().dom.set_viewport_scroll([x, y]);
            Ok(JsValue::undefined())
        }),
        // 无布局提供者时没有媒体环境，一律不命中（fl_script `native_match_media`）。
        ("matchMedia", |_, _, _| Ok(JsValue::from(false))),
        ("specifiedValue", |_, a, c| {
            let (name, value) = (a_str(a, 0, c)?, a_str(a, 1, c)?);
            Ok(s_val(&fl_script::shorthand::specified_value(&name, &value)))
        }),
        // `<template>` 的模板内容片段；不是模板时为 -1。
        ("templateContent", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let r = st().borrow_mut().dom.template_content(id);
            Ok(r.map_or_else(|e| dom_err(&e), opt_id))
        }),
        // `DOMParser.parseFromString(html, 'text/html')`：与 fl_script `native_parse_html_document` 相同，
        // 新建不连入主文档的子文档，以 `<html>` 为上下文按片段算法解析，缺 head / body 时补空的。
        ("parseHtmlDocument", |_, a, c| {
            let html = a_str(a, 0, c)?;
            Ok(id_or_err(parse_html_document(
                &mut st().borrow_mut().dom,
                &html,
            )))
        }),
        ("animSyncJson", |_, a, c| {
            let times = if a.is_empty() {
                String::new()
            } else {
                a_str(a, 0, c)?
            };
            let state = st();
            let BoaState {
                dom, animations, ..
            } = &mut *state.borrow_mut();
            Ok(json_val(&animations.sync(dom, &times)))
        }),
        ("getRectJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let s = st();
            let s = s.borrow();
            let dom = &s.dom;
            let mut visible = dom.is_connected(id);
            let mut cur = Some(id);
            while visible {
                let Some(n) = cur else { break };
                if dom.tag_name(n).is_some()
                    && dom.computed_style_map(n).get("display").map(String::as_str) == Some("none")
                {
                    visible = false;
                }
                cur = dom.nodes[n].parent;
            }
            let (w, h) = if visible { (100, 20) } else { (0, 0) };
            Ok(s_val(&format!(
                "{{\"x\":0,\"y\":0,\"top\":0,\"left\":0,\"width\":{w},\"height\":{h},\"right\":{w},\"bottom\":{h}}}"
            )))
        }),
        ("activateAnchor", |_, _, _| Ok(JsValue::undefined())),
        ("navigate", |_, _, _| Ok(JsValue::undefined())),
        ("reportError", |_, a, c| {
            eprintln!("[boa] 脚本错误：{}", a_str(a, 0, c)?);
            Ok(JsValue::undefined())
        }),
        ("scheduleTimer", |_, a, c| {
            let delay = a_num(a, 0, c)?.max(0.0) as u64;
            let repeat = a.get_or_undefined(1).to_boolean();
            let s = st();
            let mut s = s.borrow_mut();
            let id = s.next_timer;
            s.next_timer += 1;
            let at = s.now_ms + delay;
            s.timers.insert(id, (at, delay.max(16), repeat));
            Ok(JsValue::from(id as f64))
        }),
        ("cancelTimer", |_, a, c| {
            let id = a_num(a, 0, c)? as u64;
            st().borrow_mut().timers.remove(&id);
            Ok(JsValue::undefined())
        }),
        ("now", |_, _, _| {
            Ok(JsValue::from(st().borrow().now_ms as f64))
        }),
        // 与 fl_script `native_array_length` 同语义：真数组（Array 异质对象，不含 Proxy）返回
        // `length`，其他值返回 -1。垫片据此决定数组方法走引擎内建还是可中断的 JS 实现。
        // fl_script 侧还兼作墙钟检查点；本基准的 Boa 侧不含沙箱预算，只保留判定语义。
        ("arrayLength", |_, a, c| {
            let len = match a.get_or_undefined(0).as_object() {
                // Boa 的 `is_array` 只认 Array 异质对象（Proxy 的 vtable 不同），
                // 与 QuickJS 侧「`is_array` 且不是 Proxy」一致；真数组的 `length` 是自有数据属性，读取不执行脚本。
                Some(obj) if obj.is_array() => obj.get(js_string!("length"), c)?.to_number(c)?,
                _ => -1.0,
            };
            Ok(JsValue::from(len))
        }),
        // fl_script 侧是墙钟超时 / 宿主取消检查点；本基准的 Boa 侧没有墙钟预算，空操作。
        ("checkpoint", |_, _, _| Ok(JsValue::undefined())),
        // `document.compatMode`：与 fl_script 相同，只有主文档处于 quirks 模式时为 BackCompat。
        ("getCompatMode", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let s = st();
            let dom = &s.borrow().dom;
            let back = id == dom.document && dom.in_quirks_mode();
            Ok(s_val(if back { "BackCompat" } else { "CSS1Compat" }))
        }),
        // `Math.random()`：与 fl_script 同一个 mulberry32 序列（种子取 `ScriptConfig::random_seed`，
        // 每个会话在 `bench_boa` 里重设）。
        ("random", |_, _, _| {
            BOA_RANDOM.with(|state| {
                let mut t = state.get().wrapping_add(0x6d2b_79f5);
                state.set(t);
                t = (t ^ (t >> 15)).wrapping_mul(t | 1);
                t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
                Ok(JsValue::from(f64::from(t ^ (t >> 14)) / 4_294_967_296.0))
            })
        }),
        // 本基准只有一个顶层框架（realm 0），没有 iframe：以下按单框架回答。
        ("selfRealm", |_, _, _| Ok(JsValue::from(0))),
        ("parentRealm", |_, _, _| Ok(JsValue::from(0))),
        ("topRealm", |_, _, _| Ok(JsValue::from(0))),
        ("frameRealm", |_, _, _| Ok(JsValue::from(-1))),
        ("childRealmsJson", |_, _, _| Ok(s_val("[]"))),
        ("realmWindow", |_, _, c| Ok(c.global_object().into())),
        ("realmOrigin", |_, _, _| Ok(s_val("null"))),
        ("frameElement", |_, _, _| Ok(JsValue::null())),
        // 单框架下没有跨框架投递；jQuery 端到端流程不调用 postMessage，这里不排任务。
        ("postMessage", |_, _, _| Ok(JsValue::undefined())),
    ];
    // 垫片对原生桥的调用是惰性的，缺函数只会在某个被包装的内建第一次被调用时报
    // 「not a callable function」。这里在建桥时对照垫片源码里出现的每个 `native.<名字>`，
    // 缺了就直接列出名字（fl_script 新增桥函数后本基准需同步补齐）。
    let missing: Vec<&str> = shim_native_names(sources)
        .into_iter()
        .filter(|n| !functions.iter().any(|(name, _)| name == n))
        .collect();
    assert!(
        missing.is_empty(),
        "Boa 原生桥缺少垫片用到的函数：{missing:?}"
    );
    let mut init = ObjectInitializer::new(ctx);
    for &(name, f) in functions {
        init.function(NativeFunction::from_fn_ptr(f), js_string!(name), 0);
    }
    init.build()
}

/// 简化级联里的 `overflow-x` / `overflow-y`（与 fl_script `layout_bridge::overflow_pair` 相同：
/// 缺省时由 `overflow` 简写给出，再缺省为 `visible`）。
fn overflow_pair(style: &BTreeMap<String, String>) -> [String; 2] {
    let short = style
        .get("overflow")
        .map(String::as_str)
        .unwrap_or("visible");
    let mut parts = short.split_ascii_whitespace();
    let x = parts.next().unwrap_or("visible").to_owned();
    let y = parts.next().map_or_else(|| x.clone(), str::to_owned);
    [
        style.get("overflow-x").cloned().unwrap_or(x),
        style.get("overflow-y").cloned().unwrap_or(y),
    ]
}

/// `DOMParser` 产出的文档（同 fl_script `native_parse_html_document`）。
fn parse_html_document(dom: &mut ScriptDom, html: &str) -> Result<NodeId, DomError> {
    let doc = dom.alloc(fl_script::dom::NodeKind::Document)?;
    let root = dom.create_element("html")?;
    dom.append_child(doc, root)?;
    dom.set_inner_html(root, html)?;
    if dom.special_node(doc, "head").is_none() {
        let head = dom.create_element("head")?;
        let first = dom.node(root).and_then(|n| n.children.first().copied());
        match first {
            Some(f) => {
                dom.insert_before(root, head, Some(f))?;
            }
            None => {
                dom.append_child(root, head)?;
            }
        }
    }
    if dom.special_node(doc, "body").is_none() {
        let body = dom.create_element("body")?;
        dom.append_child(root, body)?;
    }
    Ok(doc)
}

/// 垫片源码（DOM 垫片与动画垫片）中以 `native.<标识符>` 形式引用的原生桥函数名（去重）。
fn shim_native_names(sources: [&'static str; 2]) -> Vec<&'static str> {
    let mut names = Vec::new();
    for src in sources {
        for (pos, _) in src.match_indices("native.") {
            // 前一个字符是标识符字符时不是 `native` 这个变量（如 `isNative.`）。
            let prev = src[..pos].chars().next_back();
            if prev.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$') {
                continue;
            }
            let rest = &src[pos + "native.".len()..];
            let end = rest
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .unwrap_or(rest.len());
            let name = &rest[..end];
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn boa_call(entry: &JsObject, name: &str, args: &[JsValue], ctx: &mut Context) {
    let f = entry
        .get(js_string!(name), ctx)
        .expect("入口")
        .as_callable()
        .expect("入口函数");
    f.call(&JsValue::undefined(), args, ctx).expect(name);
    ctx.run_jobs().expect("Boa 微任务");
}

fn boa_settle(entry: &JsObject, ctx: &mut Context) {
    for _ in 0..256 {
        let next = {
            let s = st();
            let mut s = s.borrow_mut();
            let Some((&id, &(at, interval, repeat))) =
                s.timers.iter().min_by_key(|(id, t)| (t.0, **id))
            else {
                break;
            };
            s.now_ms = s.now_ms.max(at);
            let now = s.now_ms;
            if repeat {
                s.timers.insert(id, (now + interval, interval, true));
            } else {
                s.timers.remove(&id);
            }
            (id, now)
        };
        boa_call(
            entry,
            "invokeTimer",
            &[JsValue::from(next.0 as f64), JsValue::from(next.1 as f64)],
            ctx,
        );
    }
}

fn install_boa(ctx: &mut Context) -> (Rc<RefCell<BoaState>>, JsObject) {
    let state = Rc::new(RefCell::new(BoaState {
        dom: ScriptDom::parse_document(HTML),
        console: ConsoleReport::default(),
        animations: engine_bench::Animations::default(),
        now_ms: VIRTUAL_EPOCH_MS,
        next_timer: 1,
        timers: BTreeMap::new(),
    }));
    BOA_STATE.with(|s| *s.borrow_mut() = Some(Rc::clone(&state)));
    let config = ScriptConfig::default();
    let (dom, anim) = engine_bench::sources(&config);
    let bridge = boa_bridge(ctx, [dom, anim]);
    let init = ctx
        .eval(Source::from_bytes(dom.as_bytes()))
        .expect("Boa 垫片");
    let init = init.as_callable().expect("垫片初始化函数");
    // 选项与 fl_script `install_shim` 相同（取 `ScriptConfig` 默认值）。
    BOA_RANDOM.with(|r| r.set(config.random_seed));
    let document = state.borrow().dom.document;
    let attr = boa_engine::property::Attribute::all();
    let options = ObjectInitializer::new(ctx)
        .property(js_string!("virtualEpoch"), VIRTUAL_EPOCH_MS as f64, attr)
        .property(
            js_string!("maxErrorChars"),
            config.max_error_bytes as f64,
            attr,
        )
        .property(js_string!("documentHandle"), id_val(document), attr)
        .property(js_string!("scripting"), config.scripting, attr)
        .property(
            js_string!("devicePixelRatio"),
            config.device_pixel_ratio,
            attr,
        )
        .build();
    let global = ctx.global_object();
    let entry = init
        .call(
            &JsValue::undefined(),
            &[global.clone().into(), bridge.clone().into(), options.into()],
            ctx,
        )
        .expect("Boa 垫片初始化");
    let entry = entry.as_object().expect("宿主入口");
    // 动画垫片：以 (globalThis, 原生桥, DOM 垫片交出的 animationHooks) 初始化（fl_script 的顺序）。
    let hooks = entry
        .get(js_string!("animationHooks"), ctx)
        .expect("animationHooks");
    let anim_init = ctx
        .eval(Source::from_bytes(anim.as_bytes()))
        .expect("Boa 动画垫片");
    let anim_init = anim_init.as_callable().expect("动画垫片初始化函数");
    anim_init
        .call(
            &JsValue::undefined(),
            &[global.into(), bridge.into(), hooks],
            ctx,
        )
        .expect("Boa 动画垫片初始化");
    (state, entry)
}

fn bench_boa(jq: &str) -> Sample {
    let mut s = Sample::default();
    let t = Instant::now();
    let bare = Context::default();
    s.cold_engine = t.elapsed();
    drop(bare);

    let base = reset_peak();
    let t = Instant::now();
    let mut ctx = Context::default();
    let (state, entry) = install_boa(&mut ctx);
    s.init = t.elapsed();

    let t = Instant::now();
    ctx.eval(Source::from_bytes(jq.as_bytes()))
        .expect("Boa 加载 jQuery");
    ctx.run_jobs().expect("Boa 微任务");
    s.load_jq = t.elapsed();

    let t = Instant::now();
    ctx.eval(Source::from_bytes(READY_JS.as_bytes()))
        .expect("Boa ready");
    boa_call(&entry, "fireDomContentLoaded", &[], &mut ctx);
    boa_call(&entry, "fireLoad", &[], &mut ctx);
    boa_settle(&entry, &mut ctx);
    s.ready = t.elapsed();

    let t = Instant::now();
    let target = {
        let st = state.borrow();
        st.dom
            .query_selector(st.dom.document, "#btn")
            .ok()
            .flatten()
            .expect("#btn")
    };
    boa_call(&entry, "dispatchClick", &[id_val(target)], &mut ctx);
    boa_settle(&entry, &mut ctx);
    s.click = t.elapsed();

    assert_eq!(
        panel_display(&state.borrow().dom),
        "block",
        "Boa: jQuery .toggle() 未生效"
    );
    s.peak_bytes = peak_bytes().saturating_sub(base);
    s.retained_bytes = current_bytes().saturating_sub(base);
    drop(entry);
    drop(ctx);
    BOA_STATE.with(|s| s.borrow_mut().take());
    s
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn report(name: &str, samples: &[Sample]) {
    let ms = |f: fn(&Sample) -> Duration| -> f64 {
        median(
            samples
                .iter()
                .map(|s| f(s).as_secs_f64() * 1000.0)
                .collect(),
        )
    };
    let mib = |f: fn(&Sample) -> usize| -> f64 {
        median(samples.iter().map(|s| f(s) as f64 / 1_048_576.0).collect())
    };
    println!(
        "| {name} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} |",
        ms(|s| s.cold_engine),
        ms(|s| s.init),
        ms(|s| s.load_jq),
        ms(|s| s.ready),
        ms(|s| s.click),
        mib(|s| s.peak_bytes),
        mib(|s| s.retained_bytes),
    );
}

/// jQuery 加载 + ready + 点击消耗的 QuickJS 执行步（校准 `instruction_budget` 默认值）。
/// 不执行墙钟，执行步只取决于输入（`ScriptSession::steps_used`），一次运行即得确定的结果，
/// 不再按预算二分；JS 侧按 1000 步、Rust 侧按 1024 步的粒度结算。
fn qjs_step_need(jq: &str) -> u64 {
    let config = ScriptConfig {
        enforce_call_time_limit: false,
        ..ScriptConfig::default()
    };
    let Ok(mut sess) = ScriptSession::new(HTML, config) else {
        return u64::MAX;
    };
    let ok = sess.eval_script(jq).is_ok()
        && sess.eval_script(READY_JS).is_ok()
        && sess.run_document_scripts().is_ok()
        && sess.click("#btn").unwrap_or(false);
    if !ok {
        return u64::MAX;
    }
    sess.steps_used().unwrap_or(u64::MAX)
}

/// 沙箱能力探针：每个探针在独立子进程里跑，栈溢出等进程级崩溃也能被记录。
const PROBES: &[(&str, &str)] = &[
    ("死循环 for(;;){}", "for (;;) {}"),
    (
        "循环套函数调用",
        "function f(){ for (var i = 0; i < 1000000; i++) {} } for (;;) { f(); }",
    ),
    ("灾难回溯正则", "/^(a+)+$/.test('a'.repeat(30) + 'b')"),
    ("大字符串 'x'.repeat(2**28)", "'x'.repeat(2 ** 28).length"),
    ("源码数组嵌套 1 万层", "NEST_ARRAY_10000"),
    ("源码数组嵌套 10 万层", "NEST_ARRAY_100000"),
    ("JSON.parse 10 万层", "NEST_JSON_100000"),
    (
        "JSON.stringify 10 万层",
        "var a = []; for (var i = 0; i < 100000; i++) a = [a]; JSON.stringify(a).length",
    ),
    (
        "String(嵌套数组) 10 万层",
        "var a = []; for (var i = 0; i < 100000; i++) a = [a]; String(a).length",
    ),
];

fn probe_source(code: &str) -> String {
    let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
    match code {
        "NEST_ARRAY_10000" => format!("var x = {}; 'ok'", nest(10_000)),
        "NEST_ARRAY_100000" => format!("var x = {}; 'ok'", nest(100_000)),
        "NEST_JSON_100000" => format!("JSON.parse('{}').length", nest(100_000)),
        other => other.to_owned(),
    }
}

fn short(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn probe_child(engine: &str, idx: usize) {
    let code = probe_source(PROBES[idx].1);
    let limit = Duration::from_secs(2);
    let t = Instant::now();
    let outcome = if engine == "qjs" {
        // 已选定的生产实现：fl_script 默认配置（2 s 墙钟、64 MiB 堆、1 MiB JS 栈、16 MiB 工作线程栈）。
        let mut sess = ScriptSession::new("<html><body></body></html>", ScriptConfig::default())
            .expect("会话");
        match sess.eval_script(&code) {
            Ok(v) => format!("返回 {}", short(&v, 40)),
            Err(e) => format!("报错：{}", short(e.lines().next().unwrap_or(""), 80)),
        }
    } else {
        // Boa 0.21 按 PR #33 的 fl_script 配置：64 MiB 栈的专属线程、循环上限 500 万、递归上限 512；
        // Boa 没有中断回调，宿主等 2 s 后放弃（失控线程在后台继续跑）。
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || {
                let mut ctx = Context::default();
                ctx.runtime_limits_mut().set_loop_iteration_limit(5_000_000);
                ctx.runtime_limits_mut().set_recursion_limit(512);
                let out = match ctx.eval(Source::from_bytes(code.as_bytes())) {
                    Ok(v) => format!(
                        "返回 {}",
                        short(
                            &v.to_string(&mut ctx)
                                .map(|s| s.to_std_string_escaped())
                                .unwrap_or_default(),
                            40
                        )
                    ),
                    Err(e) => format!("报错：{}", short(&e.to_string(), 80)),
                };
                let _ = tx.send(out);
            })
            .expect("线程");
        rx.recv_timeout(limit + Duration::from_millis(200))
            .unwrap_or_else(|_| "**宿主 2.2 s 超时放弃，线程仍在后台运行**".to_owned())
    };
    println!("{outcome}（{:.2} s）", t.elapsed().as_secs_f64());
}

fn probe_parent() {
    let exe = std::env::current_exe().expect("exe");
    println!("| 探针 | Boa 0.21（64 MiB 栈线程，循环 / 递归上限，宿主 2 s 放弃） | QuickJS（fl_script 默认配置） |");
    println!("|---|---|---|");
    for (idx, (name, _)) in PROBES.iter().enumerate() {
        let mut cells = Vec::new();
        for engine in ["boa", "qjs"] {
            let t = Instant::now();
            let out = std::process::Command::new(&exe)
                .args(["--probe-child", engine, &idx.to_string()])
                .output()
                .expect("子进程");
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let stderr = String::from_utf8_lossy(&out.stderr);
            let cell = if out.status.success() {
                stdout
            } else if stderr.contains("overflowed its stack") {
                format!("**进程崩溃：栈溢出**（{:.2} s）", t.elapsed().as_secs_f64())
            } else {
                format!(
                    "**进程异常退出** {:?}（{:.2} s）",
                    out.status.code(),
                    t.elapsed().as_secs_f64()
                )
            };
            cells.push(cell.replace('|', "\\|"));
        }
        println!("| {name} | {} | {} |", cells[0], cells[1]);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let first = args
        .next()
        .expect("用法：script-engine-bench <jquery.js> [轮数] | --probe");
    if first == "--probe" {
        probe_parent();
        return;
    }
    if first == "--probe-child" {
        let engine = args.next().expect("engine");
        let idx: usize = args.next().and_then(|s| s.parse().ok()).expect("idx");
        probe_child(&engine, idx);
        // 被放弃的 Boa 线程可能仍在跑（如正则回溯），直接结束子进程。
        std::process::exit(0);
    }
    let path = first;
    let rounds: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(15);
    let jq = std::fs::read_to_string(&path).expect("读取 jQuery");
    println!(
        "jQuery: {path} ({} 字节), 轮数 {rounds}（取中位数）",
        jq.len()
    );

    // 预热一次（页缓存、懒初始化）。
    let _ = bench_boa(&jq);
    let _ = bench_qjs(&jq);
    let mut boa = Vec::new();
    let mut qjs = Vec::new();
    for _ in 0..rounds {
        boa.push(bench_boa(&jq));
        qjs.push(bench_qjs(&jq));
    }
    println!("| 引擎 | 裸引擎冷启动 ms | 引擎+DOM 垫片初始化 ms | 加载 jQuery ms | ready+生命周期 ms | 点击 .toggle() ms | 峰值堆 MiB | 常驻堆 MiB |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    report("Boa 0.21（最小原生桥）", &boa);
    report("QuickJS（fl_script 会话）", &qjs);
    println!(
        "QuickJS 跑完 jQuery 加载 + ready + 点击消耗执行步 {}",
        qjs_step_need(&jq)
    );

    // 默认执行步预算被死循环耗尽所需的墙钟时间（会话生命周期内的 CPU 总量上限）。
    let config = ScriptConfig {
        call_time_limit: Duration::from_secs(120),
        ..ScriptConfig::default()
    };
    let budget = config.instruction_budget;
    let mut sess = ScriptSession::new(HTML, config).expect("QuickJS 会话");
    let t = Instant::now();
    let err = sess
        .eval_script("function f(){ for (var i = 0; i < 1000000; i++) {} } for (;;) { f(); }")
        .expect_err("应耗尽执行步预算");
    println!(
        "QuickJS 默认执行步预算 {budget} 被死循环耗尽用时 {:.2} s（{err}）",
        t.elapsed().as_secs_f64()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两端在相同的无布局配置下执行同一脚本，同时核对可观察值与控制台报告。
    #[test]
    fn engines_share_document_and_style_semantics() {
        let probe = r#"(() => {
            const sheet = document.querySelector('style');
            const detached = document.createElement('style');
            const button = document.getElementById('btn');
            const check = (ok, name) => { if (!ok) throw new Error(name); };
            check(!sheet.disabled, 'enabled');
            sheet.disabled = true;
            check(sheet.disabled && !sheet.hasAttribute('disabled'), 'sheet');
            sheet.disabled = false;
            detached.disabled = true;
            check(!sheet.disabled && !detached.disabled, 'detached');
            button.disabled = true;
            check(button.hasAttribute('disabled'), 'reflected');
            check(document.elementFromPoint(1, 1) === null, 'no layout');
            check(document.elementsFromPoint(1, 1).length === 0, 'no hit list');
            const walker = document.createTreeWalker(document.body, 1);
            check(walker.firstChild() === document.querySelector('.dict-entry'), 'traversal');
            console.group('outer');
            console.warn('message');
            console.groupEnd();

            const style = button.style;
            style.setProperty('transition', 'opacity 2s linear 1s');
            check(style.getPropertyValue('transition-property') === 'opacity', 'property');
            check(style.getPropertyValue('transition-delay') === '1s', 'delay');
            check(style.getPropertyValue('transition').includes('linear'), 'transition');
            style.setProperty('transition-property', 'opacity, color');
            style.setProperty('color', 'red');
            check(style.getPropertyValue('transition-property') === 'opacity, color', 'list');
            check(style.getPropertyValue('transition-duration') === '2s', 'duration');
            style.removeProperty('transition');
            check(style.getPropertyValue('transition-property') === '', 'remove');

            style.setProperty('overscroll-behavior', 'contain none');
            check(style.getPropertyValue('overscroll-behavior-x') === 'contain', 'x');
            check(style.getPropertyValue('overscroll-behavior-y') === 'none', 'y');
            check(style.getPropertyValue('overscroll-behavior') === 'contain none', 'boundary');

            return button.id;
        })()"#;
        let mut session = ScriptSession::new(HTML, bench_config()).expect("QuickJS 会话");
        let value = session.eval_script(probe).expect("QuickJS DOM");
        let report = session.take_console_report().expect("QuickJS 控制台");
        assert_eq!(value, "btn");
        assert_eq!(report.messages.get("warn"), Some(&1));
        assert_eq!(report.max_group_depth, 1);
        let mut ctx = Context::default();
        let (state, _entry) = install_boa(&mut ctx);
        let actual = ctx.eval(Source::from_bytes(probe)).expect("Boa DOM");
        assert_eq!(actual, s_val(&value));
        assert_eq!(state.borrow().console, report);
        BOA_STATE.with(|s| s.borrow_mut().take());
    }

    /// 两个引擎各完整跑一遍「垫片初始化 → 加载 jQuery → ready → 点击」，并校验面板切换生效。
    /// Boa 侧建桥时会对照垫片里用到的每个 `native.<名字>`：fl_script 新增桥函数而本基准没跟上时，
    /// 这里在 CI 里就失败，不必等到有人手动跑基准。
    #[test]
    fn both_engines_run_jquery_end_to_end() {
        let jq = include_str!("../../../conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js");
        bench_boa(jq);
        bench_qjs(jq);
    }
}
