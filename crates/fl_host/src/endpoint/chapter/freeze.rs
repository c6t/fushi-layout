//! 只冻结已由宿主启用交互且成功发布的文档。DOM API 可以构造 HTML 源码解析器
//! 无法还原的结构（如链接内的链接、表格中的普通文字和相邻文本节点）。
//! 按树序重建紧凑下标，不重跑脚本，不保存脚本堆、悬空节点或可调用句柄。
use super::{Endpoint, Index, Reply};
use crate::{
    endpoint::interactive::{self, Scripts},
    Error, Version,
};
use fl_engine::dom::{DomNode, DomTree, NodeKind, ParsedDocument};
use fl_script::{
    dom::{NodeKind as Live, ScriptDom},
    reserved_name, ANIMATION_MARKER_NAME, SCROLL_OFFSET_ATTR, TEXT_RUNS_ATTR, VIEWPORT_SCROLL_ATTR,
};
use serde_json::json;
use std::collections::BTreeMap;

fn element(dom: &ScriptDom, id: usize, tag: &str, attrs: &fl_script::dom::Attributes) -> NodeKind {
    let scroll = reserved_name(SCROLL_OFFSET_ATTR);
    let reserved = [
        scroll,
        reserved_name(TEXT_RUNS_ATTR),
        reserved_name(VIEWPORT_SCROLL_ATTR),
    ];
    let mut cleaned: BTreeMap<_, _> = attrs
        .iter()
        .filter(|(k, _)| !reserved.contains(k))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let [x, y] = dom.scroll_offset(id);
    if x != 0. || y != 0. {
        cleaned.insert(scroll.to_owned(), format!("{x} {y}"));
    }
    NodeKind::Element {
        tag: tag.to_owned(),
        attrs: cleaned,
    }
}

fn copy_tree(live: &ScriptDom, target: &mut DomTree) -> Result<(), Error> {
    // 由排版端摘下的动画标记保存当前采样时刻，不能从页面可写属性合成。
    let animation = target.nodes.iter().find_map(|n| {
        (n.parent.is_none()
            && target.tag_name(n.id) == Some("meta")
            && target.attr(n.id, "name") == Some(reserved_name(ANIMATION_MARKER_NAME)))
        .then(|| n.kind.clone())
    });
    let mut nodes = Vec::<DomNode>::new();
    let mut stack = vec![(live.document, None::<usize>)];
    while let Some((old, parent)) = stack.pop() {
        let original = live.nodes.get(old).ok_or(Error::InvalidRequest)?;
        let kind = match &original.kind {
            Live::Document if old == live.document => NodeKind::Document,
            Live::Element { tag, attrs } => element(live, old, tag, attrs),
            Live::Text(s) => NodeKind::Text(s.clone()),
            Live::Comment(_) => NodeKind::Comment,
            Live::Document | Live::DocumentFragment => return Err(Error::InvalidRequest),
        };
        let id = nodes.len();
        if let Some(p) = parent {
            nodes[p].children.push(id);
        }
        nodes.push(DomNode {
            id,
            parent,
            children: Vec::new(),
            kind,
        });
        let children = if live.tag_name(old) == Some("template") {
            live.existing_template_content(old)
                .map_or(&[][..], |f| live.nodes[f].children.as_slice())
        } else {
            &original.children
        };
        stack.extend(children.iter().rev().map(|&c| (c, Some(id))));
    }
    if let Some(kind) = animation {
        nodes.push(DomNode {
            id: nodes.len(),
            parent: None,
            children: Vec::new(),
            kind,
        });
    }
    target.nodes = nodes;
    target.document = 0;
    Ok(())
}

impl Endpoint {
    pub(crate) fn freeze_chapter(
        &mut self,
        version: Version,
        chapter: String,
        units: Option<usize>,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let Scripts::Running(page, _) = &mut self.scripts else {
            return Err(Error::InvalidRequest);
        };
        let mut parsed: ParsedDocument = doc.parsed.clone();
        page.main()
            .with_dom(|dom| copy_tree(dom, &mut parsed.dom))
            .map_err(interactive::failed)??;
        let index = Index::new(&parsed.dom, chapter.clone(), units)?;
        let total = index.units.len();
        let view = doc.snapshot.view.clone();
        let mode = view.writing_mode.clone();
        let root = doc.root.clone();
        let mut reply =
            self.session
                .load_parsed(parsed, root, Some(index), None, view, Self::frame)?;
        self.scripts.reset();
        reply.metadata["chapter"] = json!(chapter);
        reply.metadata["units"] = json!(total);
        reply.metadata["writing_mode"] = json!(mode);
        Ok(reply)
    }
}
