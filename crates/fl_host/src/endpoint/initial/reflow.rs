//! 同一文档最多保留一个刚离开的版面。静态文档在原点切换视图，
//! 交互文档还需核对脚本执行后的完整输入。再次进入前按原顺序重读资源。
use super::{Endpoint, Error, Recorded, Reply, StaticLoad, StaticRecording, Version, PNG_LIMIT};
use crate::{endpoint::frames::ScriptInput, Document, ScrollBase, Session, Snapshot, View};
use fl_engine::dom::ParsedDocument;
use fl_engine::local_resource::ReadHistory;
use std::{io, mem};

pub(super) struct Contents {
    pub(super) resources: ReadHistory,
    pub(super) png: Vec<u8>,
    /// 最近一次实际交付这张完整位图的文档与修订号，随版面一同离开或恢复。
    pub(super) delivered: Option<Version>,
    fits: Option<bool>,
    pub(super) script: Option<ScriptInput>,
}

impl Contents {
    pub(super) fn new(resources: ReadHistory, png: &[u8]) -> Self {
        Self {
            resources,
            png: png.to_vec(),
            delivered: None,
            fits: None,
            script: None,
        }
    }
}

pub(super) struct Previous {
    // 静态文档只改变视图，共用当前树。交互页面随版面移动已有解析树。
    parsed: Option<ParsedDocument>,
    contents: Contents,
    snapshot: Snapshot,
    base: Option<ScrollBase>,
}

struct Room(usize);

impl io::Write for Room {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("超过版面保留预算"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// 只在离开这个版面时量一次。以绘制帧和显示列表的序列化大小计费，
// 只数长度，不构造 JSON 副本。大文档仍可照常换字号。
fn fits(snapshot: &Snapshot) -> bool {
    let mut room = Room(4 * 1024 * 1024);
    snapshot.frame.images.is_empty()
        && snapshot.frame.commands.len() <= 4096
        && snapshot
            .text
            .body
            .spans
            .len()
            .saturating_add(snapshot.text.ruby.spans.len())
            <= 8192
        && serde_json::to_writer(&mut room, &snapshot.frame).is_ok()
        && serde_json::to_writer(&mut room, &snapshot.layout.display_list).is_ok()
}

impl Previous {
    fn leave(
        doc: &mut Document,
        mut contents: Contents,
        next: Snapshot,
        base: Option<ScrollBase>,
        parsed: Option<ParsedDocument>,
    ) -> Option<Box<Self>> {
        let parsed = parsed.map(|tree| mem::replace(&mut doc.parsed, tree));
        let snapshot = mem::replace(&mut doc.snapshot, next);
        let base = mem::replace(&mut doc.base, base);
        let keep = *contents.fits.get_or_insert_with(|| fits(&snapshot));
        keep.then(|| {
            Box::new(Self {
                parsed,
                contents,
                snapshot,
                base,
            })
        })
    }

    fn restore(mut self: Box<Self>, session: &mut Session, next: Version) -> Result<Reply, Error> {
        self.snapshot.version = next;
        self.snapshot.layout_revision = next.revision;
        let reply = Reply {
            metadata: self.snapshot.retained_metadata(),
            png: self.contents.png.clone(),
        };
        let Self {
            snapshot,
            base,
            contents,
            parsed,
        } = *self;
        session.commit_view(snapshot, base, Some(contents), parsed)?;
        Ok(reply)
    }
}

impl Recorded {
    fn candidate(&self, view: &View, input: Option<&ScriptInput>) -> Option<&Contents> {
        let old = self.previous.as_ref()?;
        (old.snapshot.view == *view && old.contents.script.as_ref() == input)
            .then_some(&old.contents)
    }
}

impl Session {
    pub(super) fn previous_layout(
        &self,
        view: &View,
        input: Option<&ScriptInput>,
    ) -> Option<&ReadHistory> {
        let record = self.recorded.as_ref()?;
        self.current(record.version).ok()?;
        record.candidate(view, input).map(|v| &v.resources)
    }

    pub(super) fn restore_view(&mut self, next: Version) -> Result<Reply, Error> {
        let record = self.recorded.as_mut().ok_or(Error::Empty)?;
        let saved = record.previous.as_mut().ok_or(Error::Empty)?;
        // 首次加载的树还保留着序列化时的偏移，事件发布后改由实时快照提供。
        if let Some(input) = &mut saved.parsed {
            input.set_viewport_scroll([0.; 2]).map_err(Error::Render)?;
        }
        record
            .previous
            .take()
            .ok_or(Error::Empty)?
            .restore(self, next)
    }

    pub(super) fn commit_view(
        &mut self,
        snapshot: Snapshot,
        base: Option<ScrollBase>,
        contents: Option<Contents>,
        parsed: Option<ParsedDocument>,
    ) -> Result<(), Error> {
        let doc = self.document.as_mut().ok_or(Error::Empty)?;
        let old = self.recorded.take();
        let version = snapshot.version;
        let prior = old.filter(|state| {
            state.version == doc.snapshot.version && state.version.document == version.document
        });
        let previous = if let (Some(frame), Some(_)) = (prior, contents.as_ref()) {
            Previous::leave(doc, frame.current, snapshot, base, parsed)
        } else {
            if let Some(input) = parsed {
                doc.parsed = input;
            }
            doc.snapshot = snapshot;
            doc.base = base;
            None
        };
        self.recorded = contents.map(|current| Recorded {
            loaded: None,
            version,
            current,
            previous,
        });
        doc.pages = None;
        self.inputs.clear();
        Ok(())
    }
}

impl Endpoint {
    pub(in crate::endpoint) fn reflow_static(
        &mut self,
        version: Version,
        view: View,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let eligible = self.session.recorded.as_ref().is_some_and(|record| {
            record.version == version
                && record.current.script.is_none()
                && view != doc.snapshot.view
                && doc.snapshot.layout.script_geometry.viewport_scroll == [0., 0.]
                && doc.parsed.dom.nodes.len() <= 4096
        });
        if !eligible {
            return self.session.reflow_with(version, view, Self::frame);
        }
        let next = Version {
            revision: version.revision.checked_add(1).ok_or(Error::Exhausted)?,
            ..version
        };
        let prior = self.session.previous_layout(&view, None);
        match doc.root.source.check_static(prior) {
            StaticLoad::Untracked => self.session.reflow_with(version, view, Self::frame),
            StaticLoad::Render(reads) => self.new_view(next, view, reads),
            StaticLoad::Unchanged => self.session.restore_view(next),
        }
    }

    fn new_view(
        &mut self,
        next: Version,
        view: View,
        reads: StaticRecording,
    ) -> Result<Reply, Error> {
        let doc = self.session.document.as_ref().ok_or(Error::Empty)?;
        let mut root = doc.root.clone();
        root.source = reads.root().clone();
        let snapshot = crate::render(
            &doc.parsed,
            &root,
            view,
            next,
            [0.; 2],
            doc.snapshot.rasters.clone(),
            None,
        )?;
        let reply = Self::frame(&snapshot)?;
        let base = snapshot.scroll_base();
        let contents = reads
            .finish()
            .filter(|_| reply.png.len() <= PNG_LIMIT)
            .map(|resources| Contents::new(resources, &reply.png));
        self.session.commit_view(snapshot, base, contents, None)?;
        Ok(reply)
    }
}
