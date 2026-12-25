//! 同一端点的首帧和版面。静态重载核对请求字节，脚本运行后核对最终 DOM。
//! 包资源每次重新授权，重载不继承旧文档号、脚本状态、页组或滚动补片。
mod reflow;
mod result;
mod retained;
use super::{Endpoint, Reply, Request, Scripts};
use crate::{allocate_document, Error, Version, NEXT_DOCUMENT};
use fl_engine::local_resource::{StaticLoad, StaticRecording};
pub(super) use retained::RetainedViews;
use serde_json::json;

const PNG_LIMIT: usize = 4 * 1024 * 1024;

pub(crate) struct Recorded {
    pub(super) version: Version,
    loaded: Option<Vec<u8>>,
    current: reflow::Contents,
    previous: Option<Box<reflow::Previous>>,
}

impl Endpoint {
    pub(super) fn static_request(&mut self, request: &[u8], cmd: Request) -> Result<Reply, Error> {
        let old = self.session.recorded.as_ref().filter(|frame| {
            frame.loaded.as_deref() == Some(request) && self.session.current(frame.version).is_ok()
        });
        let reads = self
            .root
            .source
            .check_static(old.map(|frame| &frame.current.resources));
        match reads {
            StaticLoad::Untracked => self.render_request(cmd),
            StaticLoad::Unchanged => {
                let mut reply = self.renew_document()?;
                if let Request::LoadChapter { units, .. } = cmd {
                    reply.metadata["units"] = json!(units);
                }
                Ok(reply)
            }
            StaticLoad::Render(record) => self.render_static(request, cmd, record),
        }
    }

    fn render_request(&mut self, cmd: Request) -> Result<Reply, Error> {
        match cmd {
            Request::Load { html, view, entry } => {
                self.load_static(&html, view.checked()?, entry.as_deref())
            }
            Request::LoadChapter {
                html,
                view,
                chapter,
                units,
                entry,
            } => self.load_chapter(&html, view.checked()?, chapter, units, entry),
            _ => Err(Error::InvalidRequest),
        }
    }

    fn render_static(
        &mut self,
        request: &[u8],
        cmd: Request,
        recording: StaticRecording,
    ) -> Result<Reply, Error> {
        // 临时端点只处理已解码的静态请求。渲染或编码失败不会替换当前快照，
        // 临时的资源读序列也不能流入下一次脚本或重排。
        let mut root = self.root.clone();
        root.source = recording.root().clone();
        let mut fresh = Self {
            scripts: Scripts::Disabled,
            card_commands: Default::default(),
            session: Default::default(),
            root,
        };
        let reply = fresh.render_request(cmd)?;
        let doc = fresh.session.document.as_mut().ok_or(Error::Empty)?;
        doc.root.source = self.root.source.clone();
        let version = doc.snapshot.version;
        // srcdoc、data: 和空白子文档可能不经过外部资源回调，也要重新构造。
        let dom = &doc.parsed.dom;
        fresh.session.recorded = recording
            .finish()
            .filter(|_| reply.png.len() <= PNG_LIMIT)
            .filter(|_| {
                !dom.nodes
                    .iter()
                    .any(|n| dom.tag_name(n.id) == Some("iframe"))
            })
            .map(|resources| Recorded {
                version,
                loaded: Some(request.to_owned()),
                current: reflow::Contents::new(resources, &reply.png),
                previous: None,
            });
        self.session = fresh.session;
        self.scripts.reset();
        Ok(reply)
    }

    fn renew_document(&mut self) -> Result<Reply, Error> {
        let frame = self.session.recorded.as_mut().ok_or(Error::Empty)?;
        let doc = self.session.document.as_mut().ok_or(Error::Empty)?;
        let next = Version {
            document: allocate_document(&NEXT_DOCUMENT)?,
            revision: 0,
        };
        // 即使像素未变，新文档也不接受旧版输入、分页命中或客户端保留的位图。
        let case = format!("host/{}", next.document);
        doc.snapshot
            .layout
            .layout_dump
            .meta
            .case_id
            .clone_from(&case);
        if let Some(base) = &mut doc.base {
            base.layout.layout_dump.meta.case_id = case;
        }
        frame.previous = None;
        self.session.republish(next)
    }
}

impl crate::Session {
    pub(super) fn discard_stale_record(&mut self) {
        if self
            .recorded
            .as_ref()
            .is_some_and(|f| self.current(f.version).is_err())
        {
            self.recorded = None;
        }
    }

    fn republish(&mut self, next: Version) -> Result<Reply, Error> {
        let frame = self.recorded.as_mut().ok_or(Error::Empty)?;
        let doc = self.document.as_mut().ok_or(Error::Empty)?;
        frame.version = next;
        doc.snapshot.layout_revision = next.revision;
        doc.snapshot.version = next;
        doc.pages = None;
        self.inputs.clear();

        Ok(Reply {
            metadata: doc.snapshot.retained_metadata(),
            png: frame.current.png.clone(),
        })
    }
}

#[cfg(test)]
mod tests;
