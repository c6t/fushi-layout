//! 资源由宿主补齐后，在同一静态 DOM 上准备一份新快照。
//! 布局、滚动补偿、定位和最终栅格均成功后才递增版本并废弃旧页组。
use super::{Anchor, Endpoint, Index, Reply};
use crate::{reveal, Document, Error, Snapshot, Version};
use fl_engine::dom::ParsedDocument;
use fl_script::scroll_view::{Movement, Pin};
use fl_tree::Rect;
use serde_json::{json, Value};

fn glyph<'a>(index: &Index, s: &'a Snapshot, unit: usize) -> Result<(&'a str, &'a Rect), Error> {
    let span = index.span(s, unit)?;
    let rect = span
        .rects
        .iter()
        .find(|r| r.width > 0. && r.height > 0.)
        .ok_or(Error::InvalidRange)?;
    Ok((&span.source.path, rect))
}

struct Position {
    unit: usize,
    pin: Pin,
}

impl Position {
    fn capture(
        index: &Index,
        s: &Snapshot,
        anchor: Option<&Anchor>,
    ) -> Result<Option<Self>, Error> {
        let unit = match anchor {
            Some(a) => index.check(a)?,
            None => match index.first_visible(s) {
                Some(i) => i,
                None => return Ok(None),
            },
        };
        let (path, r) = glyph(index, s, unit)?;
        if s.visible_part(path, r).is_none() {
            return Err(Error::InvalidRange);
        }
        let pin = s
            .scroll_context
            .pin(
                path,
                reveal::bounds(r),
                s.layout.script_geometry.viewport_scroll,
                anchor.is_some(),
            )
            .ok_or(Error::InvalidRange)?;
        Ok((anchor.is_some() || !pin.is_empty()).then_some(Self { unit, pin }))
    }

    fn adjustment(&self, index: &Index, s: &Snapshot) -> Result<Movement, Error> {
        let (path, rect) = glyph(index, s, self.unit)?;
        s.scroll_context
            .compensate(
                path,
                reveal::bounds(rect),
                s.layout.script_geometry.viewport_scroll,
                &self.pin,
            )
            .ok_or(Error::InvalidRange)
    }

    fn verify(&self, index: &Index, s: &Snapshot) -> Result<Value, Error> {
        let (path, rect) = glyph(index, s, self.unit)?;
        if s.visible_part(path, rect).is_none() {
            return Err(Error::InvalidRange);
        }
        index.point(s, self.unit)
    }
}

fn refresh(
    doc: &Document,
    index: &Index,
    version: Version,
    position: Option<&Position>,
) -> Result<(Option<ParsedDocument>, Snapshot), Error> {
    let render = |source: &ParsedDocument, offset| {
        crate::render_retained(
            source,
            &doc.root,
            doc.snapshot.view.clone(),
            version,
            offset,
            crate::Retained {
                rasters: doc.snapshot.rasters.clone(),
                chapter_flow: doc.reflow_seed(),
            },
            None,
        )
    };
    // 即使视图和偏移未变也必须重新经过原来的资源提供方，不能使用旧的平移投影。
    let mut snapshot = render(
        &doc.parsed,
        doc.snapshot.layout.script_geometry.viewport_scroll,
    )?;
    let Some(point) = position else {
        return Ok((None, snapshot));
    };
    let plan = point.adjustment(index, &snapshot)?;
    let current = snapshot.layout.script_geometry.viewport_scroll;
    let offset = plan.viewport.unwrap_or(current);
    if !plan.elements.is_empty() {
        let parsed = reveal::apply(&doc.parsed, &snapshot, &plan)?;
        let moved = render(&parsed, offset)?;
        return Ok((Some(parsed), moved));
    }
    if offset != current {
        // 只有新一代自己的绘制计划才可以用于补偿。
        let projected = snapshot
            .scroll_base()
            .and_then(|base| snapshot.project(&base, version, offset));
        if projected.is_none() {
            snapshot = render(&doc.parsed, offset)?;
        }
    }
    Ok((None, snapshot))
}

impl Endpoint {
    pub(crate) fn refresh_chapter(
        &mut self,
        version: Version,
        anchor: Option<Anchor>,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let index = doc.chapter.clone().ok_or(Error::InvalidRequest)?;
        let position = Position::capture(&index, &doc.snapshot, anchor.as_ref())?;
        let (parsed, snapshot) = refresh(doc, &index, version.next()?, position.as_ref())?;
        self.session.publish_static(parsed, snapshot, |s| {
            let point = position.as_ref().map(|p| p.verify(&index, s)).transpose()?;
            let mut reply = Self::frame(s)?;
            reply.metadata["point"] = json!(point);
            reply.metadata["chapter"] = json!(index.key);
            reply.metadata["units"] = json!(index.units.len());
            Ok(reply)
        })
    }
}
