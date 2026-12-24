//! 脚本仅由宿主以包模式显式启用。页面不能自行打开脚本或跳转到文件系统。
mod buttons;
use super::{
    frames::{Page, ScriptBudget},
    Endpoint, Reply, Retained,
};
use crate::{Error, Session, Version, View};
use fl_engine::{
    dom::{DomTree, ParsedDocument},
    local_resource::ScriptReads,
    style::unsupported,
};
use fl_script::{HostAction, ScriptConfig};
use serde_json::json;

#[derive(Clone, Copy)]
struct ScrollInput<'a> {
    to: [f64; 2],
    retained: Option<&'a Retained>,
}

#[derive(Default)]
struct Update<'a> {
    activated: bool,
    advance: Option<u64>,
    target: Option<View>,
    scroll: Option<ScrollInput<'a>>,
}

pub(super) struct LoadOptions<'a> {
    pub scripts: bool,
    pub report_console: bool,
    pub preloads: &'a [String],
    pub frames: Option<String>,
    pub entry: Option<String>,
}

pub(super) enum Scripts {
    Disabled,
    Ready,
    Running(Box<Page>, Option<Timeline>),
}

#[derive(Clone, Copy)]
pub(super) struct Timeline {
    elapsed_ms: u64,
    next_ms: Option<u64>,
}

impl Scripts {
    pub(super) fn annotate(&self, reply: &mut Reply) {
        if let Self::Running(_, Some(t)) = self {
            reply.metadata["timeline"] = json!({"elapsed_ms":t.elapsed_ms,"next_ms":t.next_ms});
        }
    }

    pub(super) fn reset(&mut self) {
        if !matches!(self, Self::Disabled) {
            *self = Self::Ready;
        }
    }
}

pub(super) fn failed(_: String) -> Error {
    Error::Render("脚本会话失败".into())
}

/// 每次事件按当前已发布视图更新整页的同步布局，不向脚本暴露目录。
fn sync_layout(
    page: &mut Page,
    root: &crate::Resources,
    view: &View,
    document: u64,
) -> Result<ScriptReads, Error> {
    let (opts, axes) = view.layout_options(document);
    let (layout, reads) = fl_engine::script_layout::EngineLayout::for_package(
        root.dir.clone(),
        opts,
        &axes,
        &root.source,
    )
    .ok_or(Error::InvalidRoot)?;
    page.sync_layout(
        layout
            .with_pointers(view.pointers)
            .with_default_lang(view.normalized_default_lang().map(str::to_owned))
            .with_host_matrix_css(view.host_matrix_css()),
        view.dpr,
    )
    .map_err(failed)?;
    Ok(reads)
}

impl Endpoint {
    /// 同一个资源包上允许显式请求运行脚本。常规 load 仍关闭脚本。
    pub fn interactive(provider: std::sync::Arc<dyn crate::ResourceProvider>) -> Self {
        let mut host = Self::package(provider);
        host.scripts = Scripts::Ready;
        host
    }

    /// 仅在卡面专用端点为该包登记允许的动作，文档请求不能更改白名单。
    pub fn interactive_card(
        provider: std::sync::Arc<dyn crate::ResourceProvider>,
        commands: std::collections::BTreeSet<String>,
    ) -> Self {
        let mut host = Self::interactive(provider);
        host.card_commands = commands;
        host
    }

    pub(super) fn load_interactive(
        &mut self,
        html: &str,
        view: View,
        realtime: bool,
        preloads: &[String],
        frames: Option<String>,
    ) -> Result<Reply, Error> {
        let mut root = self.root.clone();
        let (parsed, scripts, reads) =
            self.prepare_interactive(html, &view, realtime, preloads, frames, &mut root)?;
        let reply =
            self.session
                .load_parsed(parsed, root, None, Some(&reads), view, Self::frame)?;
        self.scripts = scripts;
        Ok(reply)
    }

    /// 只处理脚本准备阶段的失败。无效请求、布局与栅格错误保持原来的事务语义。
    pub(super) fn load_resilient(
        &mut self,
        html: &str,
        view: View,
        options: LoadOptions<'_>,
    ) -> Result<Reply, Error> {
        let LoadOptions {
            scripts,
            report_console,
            preloads,
            frames,
            entry,
        } = options;
        if !scripts && (report_console || frames.is_some() || !preloads.is_empty()) {
            return Err(Error::InvalidRequest);
        }
        if entry.is_some() && frames.is_some() {
            return Err(Error::InvalidRequest);
        }
        if self.session.closed {
            return Err(Error::Closed);
        }
        let mut root = self.package_root(entry.as_deref())?;
        root.source = root.source.with_image_validation();
        let mut fallback = false;
        let mut console_errors = None;
        let (result, report) = unsupported::collect(|| {
            if scripts {
                match self.prepare_interactive(html, &view, false, preloads, frames, &mut root) {
                    Ok((parsed, mut running, reads)) => {
                        if let (true, Scripts::Running(page, _)) = (report_console, &mut running) {
                            console_errors = Some(page.take_console_errors()?);
                        }
                        let reply = self.session.load_parsed(
                            parsed,
                            root,
                            None,
                            Some(&reads),
                            view,
                            Self::frame,
                        )?;
                        self.scripts = running;
                        return Ok(reply);
                    }
                    Err(Error::Render(_)) => fallback = true,
                    Err(err) => return Err(err),
                }
            }
            let reply = self.session.load_in(html, root, view, Self::frame)?;
            self.scripts.reset();
            Ok(reply)
        });
        let mut reply = result?;
        reply.metadata["diagnostics"] = json!({
            "unknown_properties": report.unknown_properties.values().sum::<usize>(),
            "unsupported_values": report.unsupported_values.values().sum::<usize>(),
            "unknown_at_rules": report.unknown_at_rules.values().sum::<usize>(),
            "rejected_selectors": report.rejected_selectors,
            "resource_errors": report.resource_errors,
            "permission_denied": report.permission_denied + report.media_denied.unwrap_or_default(),
            "script_errors": scripts.then(|| report.script_errors.unwrap_or_default().max(usize::from(fallback))),
            "static_fallback": fallback,
        });
        // 老版协议客户端严格校验八个字段，仅在显式请求且有活动脚本窗口时扩充诊断。
        if let Some(count) = console_errors {
            reply.metadata["diagnostics"]["console_errors"] = json!(count);
        }
        Ok(reply)
    }

    fn prepare_interactive(
        &self,
        html: &str,
        view: &View,
        realtime: bool,
        preloads: &[String],
        frames: Option<String>,
        root: &mut crate::Resources,
    ) -> Result<(ParsedDocument, Scripts, ScriptReads), Error> {
        if self.session.closed {
            return Err(Error::Closed);
        }
        if matches!(self.scripts, Scripts::Disabled) {
            return Err(Error::InvalidRequest);
        }
        // 用包内规范键为主文档定位并初始化祖先链，防止自引用多展开一层。
        let key = if let Some(name) = frames {
            root.dir = super::package_parent(&name)?;
            let key = std::path::PathBuf::from(name);
            Some(key)
        } else {
            None
        };
        let mut budget = ScriptBudget::default();
        let sources = budget.sources(&root.source, &root.dir, html, preloads)?;
        let config = ScriptConfig {
            script_sources: Some(sources),
            realtime,
            media_requests: true,
            live_viewport: true,
            card_commands: self.card_commands.clone(),
            device_pixel_ratio: view.dpr,
            ..ScriptConfig::default()
        };
        let mut page = Page::new(html, config, root, key, budget).map_err(failed)?;
        let reads = sync_layout(&mut page, root, view, 0)?;
        page.main()
            .sync_viewport([view.width, view.height], [[0.; 2]; 2], [0.; 2])
            .map_err(failed)?;
        page.load().map_err(failed)?;
        let timeline = if realtime {
            let next_ms = page.advance(0).map_err(failed)?;
            page.finish().map_err(failed)?;
            Some(Timeline {
                elapsed_ms: 0,
                next_ms,
            })
        } else {
            None
        };
        let parsed = page.capture()?.snapshot(root)?;
        Ok((parsed, Scripts::Running(Box::new(page), timeline), reads))
    }

    pub(super) fn reflow_interactive(
        &mut self,
        version: Version,
        view: View,
    ) -> Result<Reply, Error> {
        let current = self.session.snapshot(version)?;
        if current.view == view {
            return Self::frame(current);
        }
        let resized = current.view.width != view.width || current.view.height != view.height;
        self.event(
            version,
            Update {
                target: Some(view),
                ..Update::default()
            },
            |js| {
                js.main().fire_viewport(resized)?;
                Ok(true)
            },
        )
    }

    pub(super) fn tick(&mut self, version: Version, elapsed_ms: u64) -> Result<Reply, Error> {
        let current = self.session.snapshot(version)?;
        let Scripts::Running(_, Some(t)) = &self.scripts else {
            return Err(Error::InvalidRequest);
        };
        if elapsed_ms < t.elapsed_ms || elapsed_ms > fl_script::runtime::MAX_FRAME_MS {
            return Err(Error::InvalidRequest);
        }
        if elapsed_ms == t.elapsed_ms {
            return Self::frame(current);
        }
        self.event(
            version,
            Update {
                advance: Some(elapsed_ms),
                ..Update::default()
            },
            |_| Ok(true),
        )
    }

    pub(super) fn scroll_interactive(
        &mut self,
        version: Version,
        mut offset: [f64; 2],
        retained: Option<&Retained>,
    ) -> Result<Reply, Error> {
        let current = self.session.snapshot(version)?;
        let g = &current.layout.script_geometry;
        for (value, [min, max]) in offset.iter_mut().zip(g.viewport_scroll_range) {
            if !value.is_finite() {
                return Err(Error::InvalidPoint);
            }
            *value = value.clamp(min, max);
        }
        if offset == g.viewport_scroll {
            return Self::scrolled(current, retained);
        }
        let smooth = current
            .scroll_plan
            .as_ref()
            .map(fl_engine::ScrollPlan::smooth);
        let update = Update {
            scroll: smooth.map(|_| ScrollInput {
                to: offset,
                retained,
            }),
            ..Update::default()
        };
        self.event(version, update, |page| {
            match smooth {
                Some(smooth) if page.can_project() => page.main().scroll_rendered(offset, smooth),
                _ => page.main().scroll_to(offset),
            }
            .map(|_| true)
        })
    }

    pub(super) fn interactive_field(
        &self,
        version: Version,
        x: f64,
        y: f64,
    ) -> Result<Option<&'static str>, Error> {
        let Scripts::Running(page, _) = &self.scripts else {
            return Ok(None);
        };
        let doc = self.session.current(version)?;
        let map = &doc.snapshot.layout.hit_map;
        Ok(match map.embedded_hit(x, y) {
            Some(child) => page
                .target(&child.route)
                .and_then(|_| field_kind(child.dom, child.node)),
            None => map
                .hit_test(x, y)
                .and_then(|id| field_kind(&doc.parsed.dom, id)),
        })
    }

    pub(super) fn interact(
        &mut self,
        version: Version,
        x: f64,
        y: f64,
        value: Option<String>,
    ) -> Result<Reply, Error> {
        let path = self
            .session
            .hit(version, x, y)?
            .ok_or(Error::InvalidPoint)?
            .path
            .to_owned();
        // 只用宿主排版命中的元素下标。页面不能用 JSON 指定选择器或脚本。
        let Scripts::Running(js, _) = &mut self.scripts else {
            return Err(Error::InvalidRequest);
        };
        let doc = self.session.current(version)?;
        let hit = doc
            .snapshot
            .layout
            .hit_map
            .hit_test(x, y)
            .ok_or(Error::InvalidPoint)?;
        let embedded = doc.snapshot.layout.hit_map.embedded_hit(x, y);
        let (context, path, dom, hit) = if let Some(child) = &embedded {
            (
                js.target(&child.route).ok_or(Error::InvalidRequest)?,
                child.path().ok_or(Error::InvalidPoint)?,
                child.dom,
                child.node,
            )
        } else {
            (0, path, &doc.parsed.dom, hit)
        };
        let selector = selector(&path)?;
        if value.is_some() && field_kind(dom, hit).is_none() {
            return Err(Error::InvalidRequest);
        }
        verified_handle(js.window(context), dom, hit, &path, &selector)?;
        self.event(
            version,
            Update {
                activated: value.is_none() && context == 0,
                ..Update::default()
            },
            |page| {
                let js = page.window(context);
                match value {
                    Some(value) => js.set_value(&selector, &value),
                    None => js.click(&selector),
                }
            },
        )
    }

    pub(super) fn scroll_windows(
        &mut self,
        version: Version,
        batches: Vec<(usize, Vec<fl_script::scroll_view::UserScroll>)>,
        retained: Option<&Retained>,
    ) -> Result<Reply, Error> {
        // 仅主视口移动才可能平移复用。执行完监听器后，publish 还会复核完整排版输入。
        let scroll = match batches.as_slice() {
            [(0, steps)] if steps.len() == 1 && steps[0].handle.is_none() => Some(ScrollInput {
                to: steps[0].to,
                retained,
            }),
            _ => None,
        };
        self.event(
            version,
            Update {
                scroll,
                ..Update::default()
            },
            |page| {
                for (context, steps) in batches {
                    page.window(context).scroll_input(steps)?;
                }
                Ok(true)
            },
        )
    }

    fn event(
        &mut self,
        version: Version,
        update: Update<'_>,
        run: impl FnOnce(&mut Page) -> Result<bool, String>,
    ) -> Result<Reply, Error> {
        let Update {
            activated,
            advance,
            target,
            scroll,
        } = update;
        let current = self.session.snapshot(version)?;
        let g = &current.layout.script_geometry;
        let view = target.as_ref().unwrap_or(&current.view);
        let offset = if current.view.writing_mode == view.writing_mode {
            g.viewport_scroll
        } else {
            [0.; 2]
        };
        // 脚本执行后若绘制失败，保留旧快照并停用已发生变更的脚本会话。
        let Scripts::Running(mut page, mut timeline) =
            std::mem::replace(&mut self.scripts, Scripts::Ready)
        else {
            unreachable!()
        };
        let reads = sync_layout(
            &mut page,
            &self.session.current(version)?.root,
            view,
            version.document,
        )?;
        page.main()
            .sync_viewport([view.width, view.height], g.viewport_scroll_range, offset)
            .map_err(failed)?;
        if !run(&mut page).map_err(failed)? {
            return Err(Error::InvalidRequest);
        }
        if let Some(t) = &mut timeline {
            t.elapsed_ms = advance.unwrap_or(t.elapsed_ms);
            t.next_ms = page.advance(t.elapsed_ms).map_err(failed)?;
        }
        page.finish().map_err(failed)?;
        let actions = page.main().take_host_actions().map_err(failed)?;
        if !activated && !actions.is_empty() {
            return Err(Error::InvalidRequest);
        }
        let mut reply = publish(
            &mut self.session,
            version,
            &mut page,
            &reads,
            target,
            scroll,
        )?;
        if let Some(action) = actions.first() {
            reply.metadata["action"] = match action {
                HostAction::PlaySound(key) => json!({"kind":"sound","target":key}),
                HostAction::OpenEntry(key) => json!({"kind":"entry","target":key}),
                HostAction::CardCommand(key) => json!({"kind":"pycmd","target":key}),
            };
        }
        self.scripts = Scripts::Running(page, timeline);
        Ok(reply)
    }
}

fn publish(
    session: &mut Session,
    version: Version,
    page: &mut Page,
    reads: &ScriptReads,
    target: Option<View>,
    scroll: Option<ScrollInput<'_>>,
) -> Result<Reply, Error> {
    let doc = session.current(version)?;
    let next = Version {
        revision: version.revision.checked_add(1).ok_or(Error::Exhausted)?,
        ..version
    };
    let page = page.capture()?;
    if let Some(input) = scroll.filter(|input| page.matches_scroll(input.to)) {
        return session.scroll_with(version, input.to, |snapshot| {
            Endpoint::scrolled(snapshot, input.retained)
        });
    }
    // 旧子树保留到新帧提交。只复制资源句柄，避免再克隆一次所有子文档。
    let mut root = crate::Resources {
        dir: doc.root.dir.clone(),
        source: doc.root.source.clone(),
        frames: None,
        frame_access: Default::default(),
    };
    let mut parsed = page.snapshot(&mut root)?;
    let snapshot = crate::render(
        &parsed,
        &root,
        target.unwrap_or_else(|| doc.snapshot.view.clone()),
        next,
        [0., 0.],
        doc.snapshot.rasters.clone(),
        Some(reads),
    )?;
    // 当帧使用脚本序列化的滚动值。后续重排从最新快照取偏移，防止旧属性覆盖零位置。
    parsed
        .set_viewport_scroll([0., 0.])
        .map_err(Error::Render)?;
    let reply = Endpoint::frame(&snapshot)?;
    let current = session.document.as_mut().ok_or(Error::Empty)?;
    current.root = root;
    current.parsed = parsed;
    if current.snapshot.view != snapshot.view {
        current.pages = None;
    }
    current.base = snapshot.scroll_base();
    current.snapshot = snapshot;
    session.inputs.clear();
    Ok(reply)
}

/// 脚本快照经 HTML5 重解析可能改变树形。点击、字段编辑和滚动共用目标身份校验。
pub(super) fn verified_handle(
    js: &mut fl_script::ScriptSession,
    dom: &DomTree,
    hit: usize,
    path: &str,
    selector: &str,
) -> Result<fl_script::dom::NodeHandle, Error> {
    js.with_dom(|live| {
        let id = live
            .query_selector(live.document, selector)
            .ok()
            .flatten()?;
        if live.tag_name(id) != dom.tag_name(hit)
            || ["id", "href"]
                .iter()
                .any(|name| live.attr(id, name) != dom.attr(hit, name))
            || fl_script::layout_bridge::element_path(live, id).as_deref() != Some(path)
        {
            return None;
        }
        Some(live.handle_of(id))
    })
    .map_err(failed)?
    .ok_or(Error::InvalidPoint)
}

pub(super) fn selector(path: &str) -> Result<String, Error> {
    let mut selector = String::from(":root");
    if !path.is_empty() {
        for part in path.split('/') {
            let index = part
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_add(1))
                .ok_or(Error::InvalidPoint)?;
            selector.push_str(&format!(" > :nth-child({index})"));
        }
    }
    Ok(selector)
}

/// 只有能接受提交值的控件才向宿主声明编辑能力。密码框不进入普通文本输入界面。
pub(super) fn field_kind(dom: &DomTree, id: usize) -> Option<&'static str> {
    if dom.attr(id, "disabled").is_some() || dom.attr(id, "readonly").is_some() {
        return None;
    }
    match dom.tag_name(id)? {
        "textarea" => Some("multiline"),
        "select" => Some("select"),
        "input" => match dom
            .attr(id, "type")
            .unwrap_or("text")
            .to_ascii_lowercase()
            .as_str()
        {
            "text" | "search" | "email" | "tel" | "url" | "number" | "" => Some("text"),
            _ => None,
        },
        _ => None,
    }
}
