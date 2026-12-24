//! 运行页面、派发事件和执行微任务后，只复用最终静态画面。
//! 脚本会话、计时器、授权范围和宿主动作一律取本轮执行的结果。
use super::{
    reflow::Contents, Endpoint, Error, Recorded, Reply, StaticLoad, StaticRecording, Version,
    PNG_LIMIT,
};
use crate::{Resources, Session, View};
use fl_engine::{
    dom::{NodeKind, ParsedDocument},
    local_resource::{ReadHistory, ScriptReads},
};

fn eligible(input: &ParsedDocument, root: &Resources) -> bool {
    let dom = &input.dom;
    if !root.dir.as_os_str().is_empty() || root.frames.is_some() || dom.nodes.len() > 4096 {
        return false;
    }
    let mut bytes = 0usize;
    for node in &dom.nodes {
        match &node.kind {
            NodeKind::Element { tag, attrs, .. } => {
                if tag == "iframe" {
                    return false;
                }
                bytes = bytes.saturating_add(tag.len());
                for (name, value) in attrs {
                    bytes = bytes.saturating_add(name.len()).saturating_add(value.len());
                }
            }
            NodeKind::Text(text) => bytes = bytes.saturating_add(text.len()),
            _ => {}
        }
        if bytes > 1024 * 1024 {
            return false;
        }
    }
    true
}

fn capture(recording: StaticRecording, input: &ParsedDocument, reply: &Reply) -> Option<Contents> {
    if reply.png.len() > PNG_LIMIT {
        return None;
    }
    let mut result = Contents::new(recording.finish()?, &reply.png);
    result.script = Some(Box::new(input.clone()));
    Some(result)
}

impl Session {
    fn matches_script(&self, input: &ParsedDocument, view: &View) -> Option<&ReadHistory> {
        let frame = self.recorded.as_ref()?;
        let doc = self.current(frame.version).ok()?;
        (doc.snapshot.view == *view && frame.current.script.as_deref() == Some(input))
            .then_some(&frame.current.resources)
    }
}

impl Endpoint {
    pub(in crate::endpoint) fn load_result(
        &mut self,
        input: ParsedDocument,
        mut root: Resources,
        view: View,
        reads: &ScriptReads,
    ) -> Result<Reply, Error> {
        let plan = if eligible(&input, &root) {
            reads.check_result(self.session.matches_script(&input, &view))
        } else {
            StaticLoad::Untracked
        };
        match plan {
            StaticLoad::Untracked => {
                self.session
                    .load_parsed(input, root, None, Some(reads), view, Self::frame)
            }
            StaticLoad::Unchanged => {
                // 新会话不继承旧事件结束后清零过的 DOM 滚动属性。
                let reply = self.renew_document()?;
                let doc = self.session.document.as_mut().ok_or(Error::Empty)?;
                doc.parsed = input;
                doc.root = root;
                Ok(reply)
            }
            StaticLoad::Render(recording) => {
                let source = std::mem::replace(&mut root.source, recording.root().clone());
                let reply = self
                    .session
                    .load_parsed(input, root, None, None, view, Self::frame)?;
                let doc = self.session.document.as_mut().ok_or(Error::Empty)?;
                doc.root.source = source;
                let version = doc.snapshot.version;
                self.session.recorded =
                    capture(recording, &doc.parsed, &reply).map(|current| Recorded {
                        loaded: None,
                        version,
                        current,
                        previous: None,
                    });
                Ok(reply)
            }
        }
    }
}

impl Session {
    /// 调用方已经执行本次输入。只在没有子文档且全部 DOM 排版输入、视图和本轮资源均相等时还原。
    pub(in crate::endpoint) fn publish_result(
        &mut self,
        next: Version,
        input: &mut ParsedDocument,
        root: &Resources,
        view: View,
        reads: &ScriptReads,
    ) -> Result<Reply, Error> {
        let current = self.matches_script(input, &view);
        let plan = if eligible(input, root) {
            let prior = current.or_else(|| self.previous_layout(&view, Some(input)));
            reads.check_result(prior)
        } else {
            StaticLoad::Untracked
        };
        if matches!(plan, StaticLoad::Unchanged) {
            input.set_viewport_scroll([0.; 2]).map_err(Error::Render)?;
            return if current.is_some() {
                self.republish(next)
            } else {
                self.restore_view(next)
            };
        }
        let (snapshot, history, reply) = self.draw_result(next, input, root, view, reads, plan)?;
        // 保存前清零脚本序列化的滚动值，后续重排使用快照上的实时偏移。
        input.set_viewport_scroll([0.; 2]).map_err(Error::Render)?;
        let base = snapshot.scroll_base();
        self.commit_view(snapshot, base, history)?;
        Ok(reply)
    }

    fn draw_result(
        &self,
        next: Version,
        input: &ParsedDocument,
        root: &Resources,
        view: View,
        reads: &ScriptReads,
        plan: StaticLoad,
    ) -> Result<(crate::Snapshot, Option<Contents>, Reply), Error> {
        let cache = self
            .document
            .as_ref()
            .ok_or(Error::Empty)?
            .snapshot
            .rasters
            .clone();
        let mut recorded;
        let (active, original) = if let StaticLoad::Render(recording) = &plan {
            recorded = root.clone();
            recorded.source = recording.root().clone();
            (&recorded, None)
        } else {
            (root, Some(reads))
        };
        let snapshot = crate::render(input, active, view, next, [0.; 2], cache, original)?;
        let reply = Endpoint::frame(&snapshot)?;
        let history = match plan {
            StaticLoad::Render(recording) => capture(recording, input, &reply),
            _ => None,
        };
        Ok((snapshot, history, reply))
    }
}
