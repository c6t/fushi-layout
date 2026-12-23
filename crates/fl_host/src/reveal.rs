//! 在私有文档副本上完成嵌套滚动。只有新布局、可见性与帧的校验都成功才能发布。
use crate::{Error, Session, Snapshot, Version};
use fl_engine::dom::{NodeKind, ParsedDocument};
use fl_script::scroll_view::{Movement, Options};
use fl_script::LayoutRect;
use fl_tree::Rect;

pub(crate) fn bounds(r: &Rect) -> LayoutRect {
    LayoutRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

impl Snapshot {
    pub(crate) fn reveal(&self, path: &str, rect: &Rect, text: bool, options: Options) -> Movement {
        self.scroll_context.plan(
            path,
            bounds(rect),
            self.layout.script_geometry.viewport_scroll,
            text,
            options,
        )
    }

    pub(crate) fn reachable(&self, span: &crate::text::Span) -> bool {
        if self.scroll_context.elements.is_empty() {
            return true;
        }
        span.rects.iter().any(|r| {
            r.width > 0.
                && r.height > 0.
                && self.scroll_context.reachable(
                    &span.source.path,
                    bounds(r),
                    self.layout.script_geometry.viewport_scroll,
                )
        })
    }

    pub(crate) fn content_part(&self, path: &str, rect: &Rect) -> Option<LayoutRect> {
        self.scroll_context.within_ancestors(
            path,
            bounds(rect),
            self.layout.script_geometry.viewport_scroll,
        )
    }

    pub(crate) fn visible_part(&self, path: &str, rect: &Rect) -> Option<LayoutRect> {
        self.scroll_context.visible(
            path,
            bounds(rect),
            self.layout.script_geometry.viewport_scroll,
        )
    }
}

pub(crate) fn apply(
    source: &ParsedDocument,
    snapshot: &Snapshot,
    plan: &Movement,
) -> Result<ParsedDocument, Error> {
    let mut parsed = source.clone();
    let ids: std::collections::HashMap<_, _> = snapshot
        .text
        .paths
        .iter()
        .map(|(&id, key)| (key.as_str(), id))
        .collect();
    let name = fl_script::reserved_name(fl_script::SCROLL_OFFSET_ATTR);
    for (path, offset) in &plan.elements {
        let [x, y] = *offset;
        let id = *ids.get(path.as_str()).ok_or(Error::InvalidRange)?;
        if !snapshot
            .layout
            .script_geometry
            .scroll_ranges
            .contains_key(&id)
            || !x.is_finite()
            || !y.is_finite()
        {
            return Err(Error::InvalidPoint);
        }
        let node = parsed.dom.nodes.get_mut(id).ok_or(Error::InvalidRange)?;
        let NodeKind::Element { attrs, .. } = &mut node.kind else {
            return Err(Error::InvalidRange);
        };
        attrs.insert(name.to_owned(), format!("{x} {y}"));
    }
    Ok(parsed)
}

impl Session {
    pub(crate) fn reveal_with<T>(
        &mut self,
        version: Version,
        plan: Movement,
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let doc = self.current(version)?;
        let offset = plan
            .viewport
            .unwrap_or(doc.snapshot.layout.script_geometry.viewport_scroll);
        if plan.elements.is_empty() {
            return self.scroll_with(version, offset, prepare);
        }
        // 内层移动会改变命中、字素和裁剪，整页平移无法复用旧绘制计划。
        let parsed = apply(&doc.parsed, &doc.snapshot, &plan)?;
        let next = version.next()?;
        let snapshot = crate::render(
            &parsed,
            &doc.root,
            doc.snapshot.view.clone(),
            next,
            offset,
            doc.snapshot.rasters.clone(),
            None,
        )?;
        self.publish_static(Some(parsed), snapshot, prepare)
    }

    pub(crate) fn publish_static<T>(
        &mut self,
        parsed: Option<ParsedDocument>,
        snapshot: Snapshot,
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let reply = prepare(&snapshot)?;
        let doc = self.document.as_mut().ok_or(Error::Empty)?;
        doc.pages = None;
        if let Some(parsed) = parsed {
            doc.parsed = parsed;
        }
        doc.base = snapshot.scroll_base();
        doc.snapshot = snapshot;
        self.inputs.clear();
        Ok(reply)
    }
}
