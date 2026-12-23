//! 连续阅读的 ID、命名锚点与内容 CFI。先计算各层滚动，再在候选帧验证原位置，
//! 避免把不可达目标的部分滚动提交到当前文档。
use super::{
    cfi::{anchor_box, Fragments, Hit, Origin},
    Endpoint, Reply,
};
use crate::{Error, Snapshot, Version};
use fl_script::scroll_view::{Align, Options};
use fl_tree::{BoxNode, Rect};
use serde_json::json;

const INVALID: Error = Error::InvalidRange;

pub(super) fn drawable(rect: &Rect) -> Option<Rect> {
    (rect.width > 0. && rect.height > 0.).then_some(*rect)
}

fn find_box<'a>(root: &'a BoxNode, path: &str) -> Option<&'a BoxNode> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.path == path {
            return Some(node);
        }
        stack.extend(node.children.iter().rev());
    }
    None
}

impl Hit<Rect> {
    pub(super) fn path<'a>(&self, text: &'a crate::text::Model) -> Option<&'a str> {
        match self.mark.origin {
            Origin::Box(id) => text.paths.get(&id).map(String::as_str),
            Origin::Body(i) => Some(&text.body.spans.get(i)?.source.path),
            Origin::Ruby(i) => Some(&text.ruby.spans.get(i)?.source.path),
        }
    }
    // 取百分比位置周围最多一个 CSS 像素，0 和 100 仍在媒体盒内。
    pub(super) fn destination(&self, rect: Rect) -> Rect {
        if self.nested.is_some() {
            return rect;
        }
        let Some([x, y]) = self.percent else {
            return rect;
        };
        let width = rect.width.min(1.);
        let height = rect.height.min(1.);
        Rect {
            x: rect.x + (rect.width * x / 100. - width / 2.).clamp(0., rect.width - width),
            y: rect.y + (rect.height * y / 100. - height / 2.).clamp(0., rect.height - height),
            width,
            height,
        }
    }
    fn after_scroll(&self, next: &Snapshot, path: &str) -> Option<Rect> {
        if self.path(&next.text)? != path {
            return None;
        }
        // 跨页元素沿用同一片段选择和空锚点投影，不借用后续片段通过校验。
        let rect = if let Some(target) = &self.nested {
            target.reproject(next, path)?
        } else {
            match self.mark.origin {
                Origin::Box(id) => {
                    let node = find_box(&next.layout.layout_dump.root, path)?;
                    node.fragment_rects()
                        .iter()
                        .find_map(drawable)
                        .or_else(|| anchor_box(&next.layout, id, node))?
                }
                Origin::Body(i) => next
                    .text
                    .body
                    .spans
                    .get(i)?
                    .rects
                    .iter()
                    .find_map(drawable)?,
                Origin::Ruby(i) => next
                    .text
                    .ruby
                    .spans
                    .get(i)?
                    .rects
                    .iter()
                    .find_map(drawable)?,
            }
        };
        let rect = self.destination(rect);
        let r = next.visible_part(path, &rect)?;
        Some(Rect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        })
    }
}

impl Endpoint {
    pub(crate) fn restore_fragment(
        &mut self,
        version: Version,
        chapter: &str,
        fragment: &str,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        if chapter != index.key || fragment.is_empty() {
            return Err(INVALID);
        }
        let dom = &doc.parsed.dom;
        let s = &doc.snapshot;
        let map = Fragments::build(dom, &s.text, &s.layout, drawable);
        let hit = map.locate(dom, &s.text, fragment, drawable)?;
        let path = hit.path(&s.text).ok_or(INVALID)?.to_owned();
        let text = !matches!(hit.mark.origin, Origin::Box(_));
        let rect = hit.destination(hit.mark.location);
        let options = if hit.percent.is_some() {
            Options {
                block: Align::Center,
                inline: Align::Center,
                nearest_only: false,
            }
        } else {
            Options::default()
        };
        let movement = s.reveal(&path, &rect, text, options);
        self.session.reveal_with(version, movement, |next| {
            let rect = hit.after_scroll(next, &path).ok_or(INVALID)?;
            let mut reply = Self::frame(next)?;
            reply.metadata["chapter"] = json!(chapter);
            reply.metadata["fragment_path"] = json!(hit
                .nested
                .as_ref()
                .map_or(path.as_str(), |t| t.path.as_str()));
            reply.metadata["fragment_rect"] = json!(rect);
            hit.write_media(&mut reply.metadata);
            Ok(reply)
        })
    }
}
