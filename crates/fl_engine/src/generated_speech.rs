//! CSS Content 3 §1.2 与 Accessible Name 1.2 §4.3.2。
//! 生成内容跟随来源元素参与朗读，既不向原 DOM 插节点，也不占用搜索和定位的文本偏移。

use super::{ComputedStyle, Display, DomTree, NodeId, Pseudo, Styles, Text};
use crate::fragments::{Rect, TextNodeClusters};
use crate::transform3d::{projective_rect_bounds, Projective};
use std::collections::BTreeMap;

pub(crate) type Map = BTreeMap<NodeId, Labels>;

/// 借用排版层的原始矩形，连续文档和拼接后的分页文档共用。
pub(crate) struct Geometry<'a> {
    pub box_rects: &'a BTreeMap<NodeId, Rect>,
    pub box_fragments: &'a BTreeMap<NodeId, Vec<Rect>>,
    pub text_clusters: &'a BTreeMap<NodeId, TextNodeClusters>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Labels {
    marker: Option<(String, Rect)>,
    before: Vec<Part>,
    after: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq)]
struct Part {
    text: String,
    rects: Vec<Rect>,
}

impl Labels {
    pub(crate) fn set_marker(&mut self, text: String, rect: Rect) {
        self.marker = Some((text, rect));
    }

    pub(crate) fn marker_bounds(&self) -> Option<Rect> {
        self.marker.as_ref().map(|(_, rect)| *rect)
    }

    pub(crate) fn transform_marker(&mut self, matrix: &Projective) {
        if let Some((_, rect)) = &mut self.marker {
            *rect = projective_rect_bounds(matrix, *rect).unwrap_or_default();
        }
    }
}

impl ComputedStyle {
    pub(crate) fn spoken_marker(&self, image: bool) -> Option<String> {
        let (marker, custom) = self.marker_content();
        if !marker.visibility.paints() {
            return None;
        }
        if let Some(text) = custom {
            let value = text.alternative.as_deref().unwrap_or(&text.value);
            return (!value.is_empty()).then(|| value.to_owned());
        }
        if image {
            return None;
        }
        self.marker_string.clone().or_else(|| {
            self.marker_counter
                .as_ref()
                .map(|(value, suffix)| format!("{value}{suffix}"))
        })
    }

    /// 朗读时插到子节点之前的标记与 ::before 片段。矩形取终排后的 CSS 像素坐标。
    pub fn spoken_prefix(&self) -> impl Iterator<Item = (&str, &[Rect])> {
        self.speech.iter().flat_map(|s| {
            let marker = s
                .marker
                .iter()
                .map(|(text, rect)| (text.as_str(), std::slice::from_ref(rect)));
            marker.chain(
                s.before
                    .iter()
                    .map(|part| (part.text.as_str(), part.rects.as_slice())),
            )
        })
    }

    /// 朗读时插到子节点之后的 ::after 片段。
    pub fn spoken_suffix(&self) -> impl Iterator<Item = (&str, &[Rect])> {
        self.speech.iter().flat_map(|s| {
            s.after
                .iter()
                .map(|part| (part.text.as_str(), part.rects.as_slice()))
        })
    }
}

/// 按展开后的 DOM 取字素。::first-letter 已合回拆分前的节点，不能再次朗读。
fn parts(id: NodeId, dom: &DomTree, tree: &Geometry<'_>, text: &Text) -> Vec<Part> {
    let mut out = Vec::new();
    if let Some(alternative) = &text.alternative {
        if alternative.is_empty() {
            return out;
        }
        let mut rects = Vec::new();
        // display:contents 没有伪元素自己的盒。图片、文字和跨页片段仍参与朗读定位。
        for child in &dom.node(id).children {
            if let Some(clusters) = tree.text_clusters.get(child) {
                rects.extend(clusters.rects.iter().flatten().copied());
            } else if dom.tag_name(*child) == Some("img") {
                append_boxes(&mut rects, *child, tree);
            }
        }
        if !rects.iter().any(|r| r.width > 0. && r.height > 0.) {
            append_boxes(&mut rects, id, tree);
        }
        out.push(Part {
            text: alternative.clone(),
            rects,
        });
        return out;
    }
    for child in &dom.node(id).children {
        let Some(clusters) = tree.text_clusters.get(child) else {
            continue;
        };
        for (slice, rects) in clusters.slices.iter().zip(&clusters.rects) {
            if !rects.is_empty() {
                out.push(Part {
                    text: slice.text.clone(),
                    rects: rects.clone(),
                });
            }
        }
    }
    out
}

fn append_boxes(out: &mut Vec<Rect>, id: NodeId, tree: &Geometry<'_>) {
    if let Some(fragments) = tree.box_fragments.get(&id) {
        out.extend_from_slice(fragments);
    } else if let Some(rect) = tree.box_rects.get(&id) {
        out.push(*rect);
    }
}

/// 必须在分页接续拼接之后、向源 DOM 导出之前读取匿名盒和首字母的最终几何。
pub(crate) fn collect(
    map: &mut Map,
    dom: &DomTree,
    styles: &Styles,
    source_len: usize,
    tree: Geometry<'_>,
) {
    for node in dom.nodes.iter().skip(source_len) {
        let kind = match dom.tag_name(node.id) {
            Some("::before") => Pseudo::Before,
            Some("::after") => Pseudo::After,
            _ => continue,
        };
        let Some(parent) = node.parent else { continue };
        let Some((_, text, style)) = styles
            .get(&parent)
            .and_then(|s| s.generated.iter().find(|(k, _, _)| *k == kind))
        else {
            continue;
        };
        if style.display == Display::None || !style.visibility.paints() {
            continue;
        }
        let segments = parts(node.id, dom, &tree, text);
        if !segments.is_empty() {
            let label = map.entry(parent).or_default();
            if kind == Pseudo::Before {
                label.before = segments;
            } else {
                label.after = segments;
            }
        }
    }
}

pub(crate) fn attach(map: Map, styles: &mut Styles) {
    for (id, labels) in map {
        if let Some(style) = styles.get_mut(&id) {
            style.speech = Some(Box::new(labels));
        }
    }
}
