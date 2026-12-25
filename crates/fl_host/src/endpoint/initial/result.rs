//! 运行页面、派发事件和执行微任务后，只复用最终静态画面。
//! 脚本会话、计时器、授权范围和宿主动作一律取本轮执行的结果。
use super::{
    reflow::Contents, Endpoint, Error, Recorded, Reply, StaticLoad, StaticRecording, Version,
    PNG_LIMIT,
};
use crate::{endpoint::frames::ScriptInput, Resources, Session, View};
use fl_engine::{
    dom::{NodeKind, ParsedDocument},
    local_resource::{ReadHistory, ScriptReads},
};

fn single_window(root: &Resources, source: &ScriptInput) -> bool {
    root.dir.as_os_str().is_empty() && root.frames.is_none() && source.len() <= 1024 * 1024
}

fn eligible(input: &ParsedDocument) -> bool {
    let dom = &input.dom;
    if dom.nodes.len() > 4096 {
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

fn capture(recording: StaticRecording, source: ScriptInput, reply: &Reply) -> Option<Contents> {
    if reply.png.len() > PNG_LIMIT {
        return None;
    }
    let mut result = Contents::new(recording.finish()?, &reply.png);
    result.script = Some(source);
    Some(result)
}

impl Session {
    fn matches_script(&self, source: &ScriptInput, view: &View) -> Option<&ReadHistory> {
        let frame = self.recorded.as_ref()?;
        let doc = self.current(frame.version).ok()?;
        (doc.snapshot.view == *view && frame.current.script.as_ref() == Some(source))
            .then_some(&frame.current.resources)
    }
}

impl Endpoint {
    pub(in crate::endpoint) fn load_result(
        &mut self,
        source: ScriptInput,
        mut root: Resources,
        view: View,
        reads: &ScriptReads,
    ) -> Result<Reply, Error> {
        // 新文档总是建立独立的解析树，不继承上次会话清零后的视口属性。
        let input = source.parse();
        let plan = if single_window(&root, &source) && eligible(&input) {
            reads.check_result(self.session.matches_script(&source, &view))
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
                let provider = std::mem::replace(&mut root.source, recording.root().clone());
                let reply = self
                    .session
                    .load_parsed(input, root, None, None, view, Self::frame)?;
                let doc = self.session.document.as_mut().ok_or(Error::Empty)?;
                doc.root.source = provider;
                let version = doc.snapshot.version;
                self.session.recorded =
                    capture(recording, source, &reply).map(|current| Recorded {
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
        source: ScriptInput,
        root: &Resources,
        view: View,
        reads: &ScriptReads,
    ) -> Result<Reply, Error> {
        // 已留存的树在首次解析时通过了节点、字节和子文档检查。相同解析输入
        // 必然满足相同限制，但必须重新检查窗口权限、显示参数和本次资源。
        let single = single_window(root, &source);
        let current = self.matches_script(&source, &view);
        let prior = current.or_else(|| self.previous_layout(&view, Some(&source)));
        let checked = prior
            .filter(|_| single)
            .map(|old| reads.check_result(Some(old)));
        if matches!(checked, Some(StaticLoad::Unchanged)) {
            if current.is_none() {
                return self.restore_view(next);
            }
            let doc = self.document.as_mut().ok_or(Error::Empty)?;
            doc.parsed
                .set_viewport_scroll([0.; 2])
                .map_err(Error::Render)?;
            return self.republish(next);
        }
        let mut input = source.parse();
        // 有资源发生变化时，必须使用检查阶段留下的已读前缀，不能再次发起同一读取。
        let plan = checked.unwrap_or_else(|| {
            if single && eligible(&input) {
                reads.check_result(None)
            } else {
                StaticLoad::Untracked
            }
        });
        let (snapshot, recording, reply) =
            self.draw_result(next, &input, root, view, reads, plan)?;
        let history = recording.and_then(|record| capture(record, source, &reply));
        input.set_viewport_scroll([0.; 2]).map_err(Error::Render)?;
        let base = snapshot.scroll_base();
        self.commit_view(snapshot, base, history, Some(input))?;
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
    ) -> Result<(crate::Snapshot, Option<StaticRecording>, Reply), Error> {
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
            StaticLoad::Render(recording) => Some(recording),
            _ => None,
        };
        Ok((snapshot, history, reply))
    }
}
