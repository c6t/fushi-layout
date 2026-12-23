//! EPUB CFI 1.1 §3.1.3。间接路径只沿已绘制的文档边前进，不重新读文件，不执行脚本。
//! 每一步都回到子文档自己的根节点，最后从内向外逐层做裁剪和坐标变换。
use super::{
    source::{Key, Source},
    syntax::{Path, Step},
    Fragments, Hit, Mark, Order, Origin, INVALID,
};
use crate::{endpoint::chapter::fragment::drawable, text::Model, Error, Snapshot};
use fl_engine::{
    dom::{DomTree, NodeId},
    subframe::{frame_source, FrameSource, Sandbox},
    transform3d::{EmbeddedView, HitRegion},
};
use fl_tree::Rect;

pub(in crate::endpoint::chapter) struct Target {
    pub path: String,
    owner: NodeId,
    reference: Path,
    leaf: Origin,
}

impl Target {
    pub(in crate::endpoint::chapter) fn reproject(
        &self,
        next: &Snapshot,
        owner: &str,
    ) -> Option<Rect> {
        let region = frame(&next.layout, self.owner)?;
        let nested = descend(region, &self.reference, &self.reference.via[1..]).ok()?;
        (nested.leaf == self.leaf && self.path == format!("{owner}!{}", nested.path))
            .then_some(nested.rect)
    }
}

fn frame(layout: &fl_engine::layout::LayoutOutput, id: NodeId) -> Option<&HitRegion> {
    layout
        .hit_map
        .regions()
        .iter()
        .rev()
        .find(|r| r.node == id && r.embedded_view().is_some())
}

fn reference(dom: &DomTree, id: NodeId) -> Result<(), Error> {
    if dom.tag_name(id) != Some("iframe")
        || !Sandbox::parse(dom.attr(id, "sandbox")).same_origin
        || !matches!(
            frame_source(
                dom.attr(id, "srcdoc"),
                dom.attr(id, "src"),
                std::path::Path::new("")
            ),
            FrameSource::File(_)
        )
    {
        return Err(INVALID);
    }
    Ok(())
}

impl<T: Copy> Fragments<T> {
    pub(super) fn resolve_path(
        &self,
        source: &Source<'_>,
        model: &Model,
        path: &Path,
        via: &[Vec<Step>],
        position: &impl Fn(&Rect) -> Option<T>,
    ) -> Result<(Hit<T>, Order), Error> {
        let Some((first, rest)) = via.split_first() else {
            let point = source.resolve(path)?;
            let order = Order {
                keys: vec![point.key],
                dest: point.dest,
            };
            return Ok((self.local(source, model, point, position)?, order));
        };
        let owner = source.embedding(first)?;
        reference(source.dom, owner)?;
        self.elements.get(&owner).ok_or(INVALID)?.ok_or(INVALID)?;
        let mut found = descend(self.frames.get(&owner).ok_or(INVALID)?, path, rest)?;
        found.order.keys.push(source.key(owner, 0));
        let address = format!("{}!{}", model.paths.get(&owner).ok_or(INVALID)?, found.path);
        let hit = Hit {
            mark: Mark {
                origin: Origin::Box(owner),
                location: position(&found.rect).ok_or(INVALID)?,
            },
            seconds: found.seconds,
            percent: found.percent,
            path: (found.seconds.is_some() || found.percent.is_some()).then(|| address.clone()),
            nested: Some(Target {
                path: address,
                owner,
                reference: path.clone(),
                leaf: found.leaf,
            }),
        };
        Ok((hit, found.order))
    }
}

struct Layer<'a> {
    view: EmbeddedView<'a>,
    clipping: fl_script::scroll_view::Context,
    path: String,
}

impl Layer<'_> {
    fn project(&self, rect: Rect) -> Option<Rect> {
        let offset = self.view.document.layout.script_geometry.viewport_scroll;
        let local = self
            .clipping
            .visible(&self.path, crate::reveal::bounds(&rect), offset)?;
        self.view
            .visible_bounds(fl_engine::fragments::Rect {
                x: local.x,
                y: local.y,
                width: local.width,
                height: local.height,
            })
            .map(Into::into)
    }
}

struct Projected {
    order: Order,
    path: String,
    leaf: Origin,
    rect: Rect,
    seconds: Option<f64>,
    percent: Option<[f64; 2]>,
}

fn descend<'a>(first: &'a HitRegion, path: &Path, rest: &[Vec<Step>]) -> Result<Projected, Error> {
    let mut region = first;
    let mut layers = Vec::new();
    let mut keys: Vec<Key> = Vec::new();
    let mut steps = rest.iter();
    // 沿已保留的树迭代，不以外部字符串的 ! 数量分配递归栈。
    let (hit, dest) = loop {
        let view = region.embedded_view().ok_or(INVALID)?;
        let child: &'a _ = view.document;
        let dom = &child.dom;
        let model = Model::build(dom, &child.layout.layout_dump.root, &child.styles);
        let clipping =
            fl_engine::scroll_context::collect(dom, &child.styles, &child.layout, &model.paths);
        let fragments = Fragments::build(dom, &model, &child.layout, drawable);
        let source = Source::new(dom);
        if let Some(next) = steps.next() {
            let id = source.embedding(next)?;
            reference(dom, id)?;
            fragments.elements.get(&id).ok_or(INVALID)?.ok_or(INVALID)?;
            let path = model.paths.get(&id).ok_or(INVALID)?.clone();
            layers.push(Layer {
                view,
                clipping,
                path,
            });
            keys.push(source.key(id, 0));
            region = frame(&child.layout, id).ok_or(INVALID)?;
        } else {
            let point = source.resolve(path)?;
            let hit = fragments.local(&source, &model, point, drawable)?;
            let path = hit.path(&model).ok_or(INVALID)?.to_owned();
            layers.push(Layer {
                view,
                clipping,
                path,
            });
            keys.push(point.key);
            break (hit, point.dest);
        }
    };
    let mut rect = hit.destination(hit.mark.location);
    for layer in layers.iter().rev() {
        rect = layer.project(rect).ok_or(INVALID)?;
    }
    keys.reverse();
    Ok(Projected {
        rect,
        leaf: hit.mark.origin,
        order: Order { keys, dest },
        path: layers
            .iter()
            .map(|l| l.path.as_str())
            .collect::<Vec<_>>()
            .join("!"),
        seconds: hit.seconds,
        percent: hit.percent,
    })
}
