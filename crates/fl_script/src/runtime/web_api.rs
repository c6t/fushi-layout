//! 原生桥的 Web API 扩展：与排版引擎联动的几何 / 计算样式（同步布局）、元素滚动偏移、
//! `<template>` 的模板内容与 `DOMParser`。
//!
//! 作为 `runtime` 的子模块，复用其私有的句柄解析与宿主状态访问（`with_node` / `with_inner`），
//! 但状态（布局缓存）由这里的闭包自己持有，不往 `HostInner` 里加字段。
//! 垫片侧见 `web_shim.js`：每个会改树的原生调用前后推进「布局代」，几何查询把当前代与当前动画状态
//! （`anim_shim.js` 导出的 JSON，与渲染快照同一份）传进来，两者都没变就读缓存，变了就同步重排
//! （见 [`crate::layout_bridge`]）。媒体查询求值（`matchMedia`）同样交给布局提供者。

use std::cell::RefCell;
use std::rc::Rc;

use rquickjs::function::Rest;
use rquickjs::{Ctx, Function, Object, Value};

use super::{
    arg_node, arg_num, arg_str, create_with, dom_error_to_js, handle_value, js_string, json_value,
    with_inner, with_node, JsResult, Shared,
};
use crate::dom::{NodeId, ScriptDom};
use crate::layout_bridge::{
    approximate_geometry, computed_style_from_snapshot, geometry_from_snapshot,
    viewport_scroll_reply, LayoutCache, LayoutSnapshot, Refresh,
};

type WebFn =
    for<'js> fn(&Ctx<'js>, &Shared, &RefCell<LayoutCache>, &[Value<'js>]) -> JsResult<Value<'js>>;

/// 往原生桥上追加 Web API 扩展函数。同名函数覆盖 `build_native_bridge` 里的旧实现
/// （`getComputedStyleJson` / `getRectJson` 由这里的布局联动版本取代）。
pub(super) fn extend_bridge<'js>(
    ctx: &Ctx<'js>,
    shared: &Rc<Shared>,
    bridge: &Object<'js>,
) -> JsResult<()> {
    let functions: &[(&str, WebFn)] = &[
        ("anchorEvents", native_anchor_events),
        ("layoutGeometryJson", native_layout_geometry_json),
        ("elementsAtJson", native_elements_at_json),
        ("inlineStyleDisabled", native_inline_style_disabled),
        ("getComputedStyleJson", native_computed_style_json),
        ("getRectJson", native_rect_json),
        ("viewportJson", native_viewport_json),
        ("pixelRatio", |ctx, sh, _, _| {
            let dpr = with_inner(ctx, sh, |inner| inner.config.device_pixel_ratio)?;
            Ok(Value::new_number(ctx.clone(), dpr))
        }),
        ("parseHtmlDocument", native_parse_html_document),
        ("templateContent", native_template_content),
        ("setScrollOffset", native_set_scroll_offset),
        ("viewportScrollJson", native_viewport_scroll_json),
        ("setViewportScroll", native_set_viewport_scroll),
        ("specifiedValue", native_specified_value),
        ("transitionParts", native_transition_parts),
        ("transitionText", native_transition_text),
        ("matchMedia", native_match_media),
        ("serializeMedia", native_serialize_media),
    ];
    for &(name, f) in functions {
        if name == "serializeMedia" && !shared.state.borrow().config.media_environment() {
            continue;
        }
        if name == "anchorEvents" {
            let inner = shared.state.borrow();
            if !inner.config.live_viewport && inner.config.layout_provider.is_none() {
                continue;
            }
        }
        if name == "pixelRatio" && !shared.state.borrow().config.live_viewport {
            continue;
        }
        let sh = Rc::clone(shared);
        let func = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            if matches!(
                name,
                "layoutGeometryJson"
                    | "elementsAtJson"
                    | "getComputedStyleJson"
                    | "getRectJson"
                    | "viewportJson"
                    | "viewportScrollJson"
                    | "matchMedia"
            ) {
                sync_embedded(&sh);
            }
            f(&ctx, &sh, &sh.layout_cache, &args.0)
        })?
        .with_name(name)?;
        bridge.set(name, func)?;
    }
    Ok(())
}

/// 父文档可在同一脚本任务中改动框架样式后立即读子窗口。沿拥有者链由外向内
/// 更新视口，使用父文档自己的布局缓存与配额，不借用子文档的布局代。
pub(super) fn sync_embedded(sh: &Shared) {
    if sh.realm == 0 || !sh.state.borrow().config.live_viewport {
        return;
    }
    let Some(size) = owner_size(sh) else {
        return;
    };
    let mut inner = sh.state.borrow_mut();
    if inner.viewport_valid && inner.viewport_size == size {
        return;
    }
    if let Some(provider) = inner
        .config
        .layout_provider
        .as_ref()
        .and_then(|p| p.resized(size))
    {
        inner.viewport_size = size;
        inner.viewport_valid = true;
        inner.config.layout_provider = Some(provider);
        sh.layout_cache.borrow_mut().invalidate_viewport();
    }
}

fn owner_size(sh: &Shared) -> Option<[f64; 2]> {
    let (parent, (owner, revision)) = {
        let realms = sh.agent.realms.borrow();
        let link = realms.get(sh.realm)?;
        (sh.agent.shared(link.parent?)?, link.owner?)
    };
    sync_embedded(&parent);
    let mut inner = parent.state.try_borrow_mut().ok()?;
    if inner.dom.frame_revisions.get(&owner) != Some(&revision) || !inner.dom.is_connected(owner) {
        return None;
    }
    let path = crate::layout_bridge::element_path(&inner.dom, owner)?;
    let animations = parent.layout_cache.borrow_mut().refresh_owner();
    with_layout(
        &mut inner,
        &parent.guard,
        &parent.layout_cache,
        (u64::MAX, &animations),
        |_, _| (),
    );
    let cache = parent.layout_cache.borrow();
    cache.current_at(u64::MAX, &animations)?;
    Some(cache.frames.get(&path).copied().unwrap_or_default())
}

/// 读布局代参数（垫片传入的非负整数；缺省或非法时按 0，即「从未变过」）。
fn arg_epoch<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<u64> {
    let n = arg_num(ctx, args, idx)?;
    Ok(
        if n.is_finite() && (0.0..=super::MAX_SAFE_INTEGER).contains(&n) {
            n as u64
        } else {
            0
        },
    )
}

/// 读动画状态参数（`anim_shim.js` 导出的 JSON；缺省或不是字符串时为空串，即没有动画）。
fn arg_animations<'js>(args: &[Value<'js>], idx: usize) -> String {
    args.get(idx)
        .and_then(|v| v.as_string())
        .and_then(|s| s.to_string().ok())
        .unwrap_or_default()
}

/// 在宿主状态上取 `epoch` 代、动画状态为 `animations` 的布局快照并计算结果。没有提供者时
/// `f` 收到 `None`。
/// 布局失败时记一条脚本错误（每次失败只记一次），退回近似几何。
///
/// 「任务」以工作线程的宿主任务序号区分（每个宿主调用就是一次脚本任务；与墙钟是否执行无关）；同一任务里
/// 排版次数到 `ScriptConfig::max_sync_layouts` 后沿用最近一次布局，并记一条错误。排完一次后
/// 立即复查墙钟：排版是不经 QuickJS 轮询点的原生代码，超时要在这里就让会话作废。
fn with_layout<R>(
    inner: &mut super::HostInner,
    guard: &super::Guard,
    cache: &RefCell<LayoutCache>,
    (epoch, animations): (u64, &str),
    f: impl FnOnce(Option<&LayoutSnapshot>, &ScriptDom) -> R,
) -> R {
    let provider = inner.config.layout_provider.clone();
    let Some(provider) = provider else {
        return f(None, &inner.dom);
    };
    let max = inner.config.max_sync_layouts;
    let mut cache = cache.borrow_mut();
    let had_error = cache.last_error.is_some();
    let outcome = cache.refresh(
        epoch,
        animations,
        guard.task.get(),
        max,
        provider.as_ref(),
        &mut inner.dom,
    );
    if outcome != Refresh::Reused {
        guard.expired();
    }
    match outcome {
        Refresh::Laid => {
            if !had_error {
                if let Some(err) = cache.last_error.clone() {
                    inner.push_error(format!("同步布局失败，几何退回近似值：{err}"));
                }
            }
        }
        Refresh::Capped(true) => inner.push_error(format!(
            "同一脚本任务里同步布局超过 {max} 次，此后的几何读取沿用最近一次布局"
        )),
        Refresh::Capped(false) | Refresh::Reused => {}
    }
    f(cache.current(), &inner.dom)
}

#[derive(serde::Serialize)]
struct ScrollStep {
    handle: Option<crate::dom::NodeHandle>,
    from: [f64; 2],
    to: [f64; 2],
    smooth: bool,
}

#[path = "scroll_fallback.rs"]
mod scroll_fallback;

fn scroll_steps(
    s: &LayoutSnapshot,
    scroll: Option<&crate::scroll_view::Context>,
    dom: &ScriptDom,
    id: NodeId,
    provider: &dyn crate::LayoutProvider,
    options: crate::scroll_view::Options,
) -> Option<Vec<ScrollStep>> {
    let path = crate::layout_bridge::element_path(dom, id)?;
    let target = s.elements.get(&path).filter(|t| t.has_box)?;
    let plan = if let Some(context) = scroll {
        context.script_plan(&path, target, options)
    } else {
        let body = dom
            .body()
            .and_then(|b| crate::layout_bridge::element_path(dom, b));
        scroll_fallback::for_script(s, provider, &path, body.as_deref(), options)?
    };
    let smooth = |key: &str| {
        s.elements
            .get(key)?
            .style
            .get("scroll-behavior")
            .map(|v| v == "smooth")
    };
    let mut steps = Vec::new();
    let mut node = id;
    let mut ancestor = path.as_str();
    for (key, to) in plan.elements {
        // 只从原始目标沿真实祖先链解析。页面不能传入一组任意句柄作为操作对象。
        while ancestor != key {
            if ancestor.is_empty() {
                return None;
            }
            ancestor = ancestor.rsplit_once('/').map_or("", |p| p.0);
            node = dom.node(node)?.parent?;
        }
        steps.push(ScrollStep {
            handle: Some(dom.handle_of(node)),
            from: s.elements.get(&key)?.scroll_offset,
            to,
            smooth: smooth(&key).unwrap_or(false),
        });
    }
    if let Some(to) = plan.viewport {
        steps.push(ScrollStep {
            handle: None,
            from: s.viewport_scroll,
            to,
            smooth: smooth("").unwrap_or(false),
        });
    }
    Some(steps)
}

fn scroll_options<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> JsResult<crate::scroll_view::Options> {
    use crate::scroll_view::{Align, Options};
    let align = |s: &str| match s {
        "start" => Align::Start,
        "end" => Align::End,
        "center" => Align::Center,
        _ => Align::Nearest,
    };
    Ok(Options {
        block: align(&arg_str(ctx, args, 3)?),
        inline: align(&arg_str(ctx, args, 4)?),
        nearest_only: arg_str(ctx, args, 5)? == "nearest",
    })
}

fn native_inline_style_disabled<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let set = args.get(1).and_then(Value::as_bool);
    let state = with_node(ctx, sh, h, |inner, id| {
        inner.dom.inline_style_disabled(id, set)
    })?;
    Ok(match state {
        Some(disabled) => Value::new_bool(ctx.clone(), disabled),
        None => Value::new_null(ctx.clone()),
    })
}

/// 私有桥无参标记内容变化，单参数更新焦点，双参数在当前抑制窗口结尾取出实际发生的滚动。
fn native_anchor_events<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    if args.is_empty() {
        cache.borrow_mut().content_changed = true;
        return Ok(Value::new_undefined(ctx.clone()));
    }
    if let [focus] = args {
        cache.borrow_mut().focus = if focus.is_null() {
            None
        } else {
            Some(arg_node(ctx, args, 0)?)
        };
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let epoch = arg_epoch(ctx, args, 0)?;
    let animations = arg_animations(args, 1);
    let handles = with_inner(ctx, sh, |inner| {
        if !inner.dom.scroll_offsets.is_empty() && cache.borrow().needs_anchor(&animations) {
            with_layout(inner, &sh.guard, cache, (epoch, &animations), |_, _| ());
        }
        let dom = &inner.dom;
        cache
            .borrow_mut()
            .anchored
            .drain(..)
            .filter_map(|handle| {
                let id = dom.resolve(handle).ok()?;
                if id == dom.document {
                    return Some(None);
                }
                dom.is_connected(id).then_some(Some(handle))
            })
            .collect::<Vec<_>>()
    })?;
    json_value(ctx, &handles, "[]")
}

/// CSSOM View §5。同步布局、命中与脚本视口滚动共用同一代，不进入子文档。
fn native_elements_at_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let point = [arg_num(ctx, args, 0)?, arg_num(ctx, args, 1)?];
    let first_only = super::arg_bool(ctx, args, 2)?;
    let epoch = arg_epoch(ctx, args, 3)?;
    let animations = arg_animations(args, 4);
    let handles = with_inner(ctx, sh, |inner| {
        with_layout(inner, &sh.guard, cache, (epoch, &animations), |_, _| ());
        cache
            .borrow()
            .elements_at(&inner.dom, epoch, &animations, point, first_only)
    })?;
    json_value(ctx, &handles, "[]")
}

/// `layoutGeometryJson(handle, epoch, animations)`：元素的完整几何（border box、片段、边框、滚动尺寸、
/// 视口、`position` / `display`），供 `getBoundingClientRect` / `offset*` / `client*` / `scroll*`。
fn native_layout_geometry_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let epoch = arg_epoch(ctx, args, 1)?;
    let animations = arg_animations(args, 2);
    // 带 CSSOM 对齐参数时，在同一份同步几何和同一任务预算内计算整条滚动链。
    // 若预算用尽留下的是上一代布局，拒绝把旧节点位置写入新树。
    if args.len() == 6 {
        let options = scroll_options(ctx, args)?;
        let steps = with_node(ctx, sh, h, |inner, id| {
            with_layout(inner, &sh.guard, cache, (epoch, &animations), |_, _| ());
            let cached = cache.borrow();
            let snapshot = cached.current_at(epoch, &animations)?;
            scroll_steps(
                snapshot,
                cached.scroll(),
                &inner.dom,
                id,
                inner.config.layout_provider.as_deref()?,
                options,
            )
        })?;
        return json_value(ctx, &steps.unwrap_or_default(), "[]");
    }
    let reply = with_node(ctx, sh, h, |inner, id| {
        with_layout(
            inner,
            &sh.guard,
            cache,
            (epoch, &animations),
            |snapshot, dom| match snapshot {
                Some(s) => geometry_from_snapshot(s, dom, id),
                None => approximate_geometry(dom, id),
            },
        )
    })?;
    // 只读几何允许沿用最近一次结果，但写位置前需要本代布局。
    if args.len() == 4 && cache.borrow().current_at(epoch, &animations).is_none() {
        return js_string(ctx, "null");
    }
    json_value(ctx, &reply, "{}")
}

/// `getComputedStyleJson(handle, epoch, animations)`：`{values, longhands}`。简化级联（简写已展开）打底、
/// 引擎已解析值覆盖，简写由长属性序列化（见 [`crate::shorthand`]）。
fn native_computed_style_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let epoch = arg_epoch(ctx, args, 1)?;
    let animations = arg_animations(args, 2);
    let map = with_node(ctx, sh, h, |inner, id| {
        let limit = inner.config.memory_limit;
        let provider = inner.config.layout_provider.clone();
        with_layout(
            inner,
            &sh.guard,
            cache,
            (epoch, &animations),
            |snapshot, dom| {
                computed_style_from_snapshot(snapshot, dom, id, limit, provider.as_deref())
            },
        )
    })?
    .ok_or_else(|| rquickjs::Exception::throw_range(ctx, "计算样式超出脚本内存上限"))?;
    json_value(ctx, &map, "{\"values\":{},\"longhands\":[]}")
}

/// 兼容旧调用方的 `getRectJson(handle, epoch, animations)`：只回变换后的 border box（DOMRect 形状，同 getBoundingClientRect）。
fn native_rect_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let epoch = arg_epoch(ctx, args, 1)?;
    let animations = arg_animations(args, 2);
    let r = with_node(ctx, sh, h, |inner, id: NodeId| {
        with_layout(
            inner,
            &sh.guard,
            cache,
            (epoch, &animations),
            |snapshot, dom| match snapshot {
                Some(s) => geometry_from_snapshot(s, dom, id).client_rect,
                None => approximate_geometry(dom, id).client_rect,
            },
        )
    })?;
    let json = serde_json::json!({
        "x": r.x, "y": r.y, "top": r.y, "left": r.x,
        "width": r.width, "height": r.height,
        "right": r.x + r.width, "bottom": r.y + r.height,
    })
    .to_string();
    js_string(ctx, &json)
}

/// `viewportJson(epoch, animations)`：视口宽高（`innerWidth` / `innerHeight`、根元素 `clientWidth`）。
/// 视口来自布局提供者；没有提供者时为旧的固定值 360×640。
fn native_viewport_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let epoch = arg_epoch(ctx, args, 0)?;
    let animations = arg_animations(args, 1);
    let viewport = with_inner(ctx, sh, |inner| {
        let size = inner.viewport_size;
        with_layout(
            inner,
            &sh.guard,
            cache,
            (epoch, &animations),
            |snapshot, _| snapshot.map_or(size, |s| s.viewport),
        )
    })?;
    json_value(ctx, &viewport, "[360,640]")
}

/// `parseHtmlDocument(html)`：`DOMParser.parseFromString(html, 'text/html')`。
///
/// 新建一个不连入主文档的子文档，以 `<html>` 为上下文按 HTML 片段算法解析（插入模式从
/// 「before head」开始，`<head>` / `<body>` 照常补全），因此脚本元素永不执行（规范要求
/// DOMParser 产出的文档禁用脚本），节点 / 深度 / 字节配额照常计入。
fn native_parse_html_document<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let html = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| {
        let doc = dom.alloc(crate::dom::NodeKind::Document)?;
        let root = dom.create_element("html")?;
        dom.append_child(doc, root)?;
        dom.set_inner_html(root, &html)?;
        // 片段算法在空输入时不补 head / body；与 DOMParser 一致补上空的。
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
    })
}

/// 过渡简写先验证、后展开。无效时不覆盖原先的任何一个长属性。
fn native_transition_parts<'js>(
    ctx: &Ctx<'js>,
    _sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let name = arg_str(ctx, args, 0)?;
    let raw = arg_str(ctx, args, 1)?;
    let parts = crate::transition::inline::parts(&name, &raw);
    json_value(ctx, &parts, "null")
}

fn native_transition_text<'js>(
    ctx: &Ctx<'js>,
    _sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let value = crate::transition::inline::shorthand([
        &arg_str(ctx, args, 0)?,
        &arg_str(ctx, args, 1)?,
        &arg_str(ctx, args, 2)?,
        &arg_str(ctx, args, 3)?,
        &arg_str(ctx, args, 4)?,
    ]);
    js_string(ctx, value.as_deref().unwrap_or(""))
}

/// `specifiedValue(name, value)`：行内样式声明值按 CSSOM 的序列化（颜色写成 `rgb()` /
/// `rgba()`，见 [`crate::shorthand::specified_value`]）。
fn native_specified_value<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let name = arg_str(ctx, args, 0)?;
    let value = arg_str(ctx, args, 1)?;
    let provider = with_inner(ctx, sh, |inner| inner.config.layout_provider.clone())?;
    let specified = match provider {
        Some(layout) => layout.specified_style_value(&name, &value),
        None => Some(crate::shorthand::specified_value(&name, &value)),
    };
    // 空值在调用前已按 removeProperty 处理；空串用来表示语法拒绝。
    js_string(ctx, specified.as_deref().unwrap_or_default())
}

/// `templateContent(handle)`：`<template>` 的模板内容片段句柄（独立的 `DocumentFragment`，
/// 不是模板的子节点，见 `node_state.rs`）；不是模板时返回 -1。
fn native_template_content<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let r = with_node(ctx, sh, h, |inner, id| {
        let dom = &mut inner.dom;
        dom.template_content(id)
            .map(|c| c.map(|c| dom.handle_of(c)))
    })?;
    match r {
        Ok(Some(handle)) => Ok(handle_value(ctx, handle)),
        Ok(None) => Ok(Value::new_number(ctx.clone(), -1.0)),
        Err(e) => dom_error_to_js(ctx, &e),
    }
}

/// `setScrollOffset(handle, x, y)`：记录元素的滚动偏移（垫片已按可滚动范围夹取）。之后
/// 序列化的排版快照带上偏移，引擎据此平移被滚动的内容（`fl_engine` 的 `scroll_offset.rs`）。
/// 垫片随后把布局置脏，下一次几何读取看到滚动后的位置。
fn native_set_scroll_offset<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    // 私有桥的两参数形式只标记动画的起止，不写位置。四参数形式由动画逐帧调用。
    // DOM 摘除会连同偏移一起清除标记，阻止旧动画写回重建的滚动口。
    if let [_, flag] = args {
        let running = flag.as_bool() == Some(true);
        with_node(ctx, sh, h, |inner, id| inner.dom.track_scroll(id, running))?;
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let x = arg_num(ctx, args, 1)?;
    let y = arg_num(ctx, args, 2)?;
    let ok = with_node(ctx, sh, h, |inner, id| {
        if args.len() == 4 {
            if !inner.dom.step_scroll(id, [x, y]) {
                return false;
            }
        } else {
            inner.dom.set_scroll_offset(id, [x, y]);
        }
        cache.borrow_mut().remember(&inner.dom);
        true
    })?;
    Ok(Value::new_bool(ctx.clone(), ok))
}

/// `viewportScrollJson(epoch, animations)`：视口滚动状态 `{scroll: [x, y], range: [[x_min, x_max], [y_min, y_max]]}`
/// （`window.scrollX` / `scrollY`、根元素的 `scrollTop` / `scrollLeft`，以及写入时的夹取区间）。
fn native_viewport_scroll_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let epoch = arg_epoch(ctx, args, 0)?;
    let animations = arg_animations(args, 1);
    let reply = with_inner(ctx, sh, |inner| {
        let range = inner.viewport_range;
        with_layout(
            inner,
            &sh.guard,
            cache,
            (epoch, &animations),
            |snapshot, dom| viewport_scroll_reply(snapshot, dom, range),
        )
    })?;
    if args.len() == 3
        && cache.borrow().current_at(epoch, &animations).is_none()
        && sh.state.borrow().config.layout_provider.is_some()
    {
        return js_string(ctx, "null");
    }
    json_value(ctx, &reply, "{\"scroll\":[0,0],\"range\":[[0,0],[0,0]]}")
}

/// `setViewportScroll(x, y)`：记录视口滚动位置（垫片已按区间夹取）。之后序列化的排版快照在
/// 根元素上带 `data-fl-viewport-scroll`，引擎据此平移除 `fixed` 子树外的全部内容
/// （`fl_engine` 的 `scroll_offset.rs`）。
fn native_set_viewport_scroll<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let x = arg_num(ctx, args, 0)?;
    let y = arg_num(ctx, args, 1)?;
    with_inner(ctx, sh, |inner| {
        inner.dom.set_viewport_scroll([x, y]);
        cache.borrow_mut().remember(&inner.dom);
    })?;
    Ok(Value::new_undefined(ctx.clone()))
}

/// 序列化不读取视口，也不触发子文档同步。匹配时仍使用未经舍入的原始查询。
fn native_serialize_media<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let query = arg_str(ctx, args, 0)?;
    let provider = with_inner(ctx, sh, |inner| inner.config.layout_provider.clone())?;
    let text = provider.map(|p| p.media_text(&query)).unwrap_or(query);
    js_string(ctx, &text)
}

/// `matchMedia(query)`：媒体查询列表是否命中（`MediaQueryList.matches`）。求值交给布局提供者
/// （排版引擎唯一的一份媒体查询实现，环境与样式级联相同）。没有提供者时（单独使用 `fl_script`）
/// 没有媒体环境，一律不命中。
fn native_match_media<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let query = arg_str(ctx, args, 0)?;
    let provider = with_inner(ctx, sh, |inner| inner.config.layout_provider.clone())?;
    let matches = provider.is_some_and(|p| p.match_media(&query));
    Ok(Value::new_bool(ctx.clone(), matches))
}
