//! CSS Overscroll Behavior 1 §3–4。使用已发布的命中、滚动口和权限，
//! 不接受协议提供的元素、选择器、子框架路径或任意脚本。
use super::{Endpoint, Error, Reply, Retained, Scripts, Session, Version};
use crate::render;
use fl_engine::{
    dom::{DomTree, NodeId},
    scroll_context::ScrollDelta,
};
use fl_script::scroll_view::Offset;
use serde_json::json;

struct Step<'a> {
    context: usize,
    dom: &'a DomTree,
    node: Option<NodeId>,
    from: Offset,
    to: Offset,
}

struct Plan<'a> {
    feedback: ScrollDelta,
    steps: Vec<Step<'a>>,
}

fn plan<'a>(
    doc: &'a crate::Document,
    mut point: Offset,
    delta: Offset,
    scripts: &Scripts,
) -> Result<Plan<'a>, Error> {
    let s = &doc.snapshot;
    if !point.into_iter().chain(delta).all(f64::is_finite)
        || !(0.0..s.view.width).contains(&point[0])
        || !(0.0..s.view.height).contains(&point[1])
    {
        return Err(Error::InvalidPoint);
    }
    let mut plan = Plan {
        feedback: ScrollDelta::new(delta),
        steps: Vec::new(),
    };
    let mut layout = &s.layout;
    let mut windows = vec![(0, &doc.parsed.dom, layout, point)];
    if let Scripts::Running(page, _) = scripts {
        let mut route = Vec::new();
        while let Some((next, child)) = layout.hit_map.frame_at(point) {
            route.push(child.ordinal);
            let Some(context) = page.target(&route) else {
                break;
            };
            point = next;
            layout = &child.layout;
            windows.push((context, &child.dom, layout, point));
        }
    }
    for (context, dom, layout, [x, y]) in windows.into_iter().rev() {
        let hit = layout.hit_map.hit_test(x, y);
        plan.feedback
            .distribute(dom, layout, hit, |node, from, to| {
                plan.steps.push(Step {
                    context,
                    dom,
                    node,
                    from,
                    to,
                });
            });
    }
    Ok(plan)
}

type Batch = (usize, Vec<fl_script::scroll_view::UserScroll>);

impl Plan<'_> {
    fn verify(&self, page: &mut super::frames::Page) -> Result<Vec<Batch>, Error> {
        let mut batches: Vec<Batch> = Vec::new();
        for step in &self.steps {
            let handle = if let Some(node) = step.node {
                let path = step.dom.element_path(node).ok_or(Error::InvalidPoint)?;
                let selector = super::interactive::selector(&path)?;
                Some(super::interactive::verified_handle(
                    page.window(step.context),
                    step.dom,
                    node,
                    &path,
                    &selector,
                )?)
            } else {
                None
            };
            if batches
                .last()
                .is_none_or(|(index, _)| *index != step.context)
            {
                batches.push((step.context, Vec::new()));
            }
            let batch = batches.last_mut().ok_or(Error::InvalidRequest)?;
            batch.1.push(fl_script::scroll_view::UserScroll {
                handle,
                from: step.from,
                to: step.to,
            });
        }
        Ok(batches)
    }
}

impl Endpoint {
    pub(super) fn scroll_at(
        &mut self,
        version: Version,
        point: Offset,
        delta: Offset,
        retained: Option<&Retained>,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let plan = plan(doc, point, delta, &self.scripts)?;
        let feedback = plan.feedback;
        let mut reply = if plan.steps.is_empty() {
            Self::scrolled(&doc.snapshot, retained)?
        } else if let Scripts::Running(page, _) = &mut self.scripts {
            let batches = plan.verify(page)?;
            self.scroll_windows(version, batches, retained)?
        } else {
            let changes = plan
                .steps
                .into_iter()
                .map(|s| (s.node, s.to))
                .collect::<Vec<_>>();
            self.session.apply_wheel(version, &changes, retained)?
        };
        reply.metadata["overscroll"] =
            json!({"remaining":feedback.remaining(),"affordance":feedback.affordance()});
        Ok(reply)
    }
}

impl Session {
    /// 元素滚动改变的是容器内部内容，不能复用只移动整个视口的平移缓存。
    /// 先构造完整候选和响应，渲染失败不替换上一版解析树或画面。
    fn apply_wheel(
        &mut self,
        version: Version,
        changes: &[(Option<NodeId>, Offset)],
        retained: Option<&Retained>,
    ) -> Result<Reply, Error> {
        if let [(None, to)] = changes {
            return self.scroll_with(version, *to, |s| Endpoint::scrolled(s, retained));
        }
        let doc = self.current(version)?;
        let mut parsed = doc.parsed.clone();
        let mut viewport = doc.snapshot.layout.script_geometry.viewport_scroll;
        for &(node, to) in changes {
            if let Some(id) = node {
                parsed.set_element_scroll(id, to).map_err(Error::Render)?;
            } else {
                viewport = to;
            }
        }
        let next = Version {
            revision: version.revision.checked_add(1).ok_or(Error::Exhausted)?,
            ..version
        };
        let snapshot = render(
            &parsed,
            &doc.root,
            doc.snapshot.view.clone(),
            next,
            viewport,
            doc.snapshot.rasters.clone(),
            None,
        )?;
        let reply = Endpoint::frame(&snapshot)?;
        let active = self.document.as_mut().ok_or(Error::Empty)?;
        active.pages = None;
        active.parsed = parsed;
        active.base = snapshot.scroll_base();
        active.snapshot = snapshot;
        self.inputs.clear();
        Ok(reply)
    }
}
