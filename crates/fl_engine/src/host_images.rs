//! CSS Variables 1 §2、CSS Values 4 §4.5。先把自定义属性代入使用处的声明，
//! 再记录最终图片值所属的样式表。级联结束后只读取选中的密度，作者文本不承载内部标识。
use super::{
    generated::Pseudo, gradient::layers::LayerImage, image_style::ImageValue, is_data_url,
    shape_style::ShapeOutside, ComputedStyle, Display, FloatSide, StyleEngine,
};
use crate::dom::NodeId;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(super) enum Source {
    #[default]
    Pending,
    Document,
    Sheet(Arc<PathBuf>),
}

pub(super) fn uses_images(key: &str) -> bool {
    matches!(
        key,
        "background"
            | "background-image"
            | "border-image"
            | "border-image-source"
            | "content"
            | "list-style"
            | "list-style-image"
            | "shape-outside"
    )
}

fn visit_images(style: &mut ComputedStyle, mut visit: impl FnMut(&mut ImageValue)) {
    if let Some(bg) = style.backgrounds.as_mut() {
        for layer in bg.images.iter_mut().flatten() {
            if let LayerImage::Url(image) = layer {
                visit(image);
            }
        }
    }
    if let Some(border) = &mut style.image.border_image.source {
        visit(border);
    }
}

/// 继承列表图片的节点很多，只有实际显示默认标记的列表项需要解引用。
fn resolve_style(style: &mut ComputedStyle, pass: Pass, resolve: &mut impl FnMut(&mut ImageValue)) {
    if pass == Pass::Paint {
        visit_images(style, &mut *resolve);
    }
    if style.display == Display::ListItem
        && !style
            .generated
            .iter()
            .any(|(kind, _, marker)| *kind == Pseudo::Marker && marker.marker_override)
    {
        if let Some(image) = style.list_style_image.as_mut() {
            resolve(Arc::make_mut(image));
        }
    }
    if style.float != FloatSide::None {
        if let Some(ShapeOutside::Image(image)) = style.shape.outside.as_deref_mut() {
            resolve(image);
        }
    }
}

impl StyleEngine {
    pub(super) fn image_source(&self, order: usize) -> Source {
        self.image_dirs
            .get(&order)
            .map_or(Source::Document, |dir| Source::Sheet(dir.clone()))
    }

    /// 新解析的图片尚未绑定目录。继承的值和无效声明留下的旧值已有来源，不能被重新绑定。
    pub(super) fn bind_image_source(&self, style: &mut ComputedStyle, order: usize) {
        let mut bind = |v: &mut ImageValue| {
            if v.source == Source::Pending {
                v.source = self.image_source(order);
            }
        };
        visit_images(style, &mut bind);
        if let Some(image) = style
            .list_style_image
            .as_mut()
            .filter(|v| v.source == Source::Pending)
        {
            bind(Arc::make_mut(image));
        }
        if let Some(ShapeOutside::Image(image)) = style.shape.outside.as_deref_mut() {
            bind(image);
        }
    }

    pub(crate) fn image_loader<'a>(&'a self, base: &'a Path) -> Loader<'a> {
        Loader::new(
            &self.resource_root,
            base,
            self.device_pixel_ratio,
            MAX_BYTES,
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Measure,
    Paint,
}

// 测量和终排共用一次读取。每个地址按单轮最多同时出现的次数计费，不能因重算同一批
// 元素而耗尽额度，也不能把同一地址反复放进文档来绕过额度。失败结果同样只试一次。
struct Sample {
    data: Option<Arc<str>>,
    bytes: u64,
    reserved: usize,
    used: usize,
}

impl Sample {
    fn reuse(&mut self, remaining: &mut u64) -> Option<Arc<str>> {
        let data = self.data.as_ref()?;
        if self.used == self.reserved {
            let Some(left) = remaining.checked_sub(self.bytes) else {
                super::unsupported::resource_error();
                return None;
            };
            *remaining = left;
            self.reserved += 1;
        }
        self.used += 1;
        Some(data.clone())
    }
}

pub(super) const MAX_BYTES: u64 = 32 * 1024 * 1024;

/// 正文和实际生成的页边距盒共用额度。页名、首页和左右页会预先组合，
/// 组合为零页的样式不应读取文件，重复出现的图片仍按次计费。
pub(crate) struct Loader<'a> {
    root: &'a crate::local_resource::ResourceRoot,
    base: &'a Path,
    dpr: f64,
    remaining: u64,
    measured: BTreeMap<(PathBuf, String), Sample>,
}

impl<'a> Loader<'a> {
    pub(crate) fn new(
        root: &'a crate::local_resource::ResourceRoot,
        base: &'a Path,
        dpr: f64,
        remaining: u64,
    ) -> Self {
        Self {
            root,
            base,
            dpr,
            remaining,
            measured: BTreeMap::new(),
        }
    }

    pub(crate) fn measure(&mut self, styles: &mut BTreeMap<NodeId, ComputedStyle>) {
        self.tree(styles, Pass::Measure);
    }

    pub(crate) fn finish(
        &mut self,
        styles: &mut BTreeMap<NodeId, ComputedStyle>,
        pages: Option<&mut crate::paged::PageModel>,
    ) {
        self.tree(styles, Pass::Paint);
        if let Some(pages) = pages {
            pages.image_bytes_left = Some(self.remaining);
        }
    }

    fn tree(&mut self, styles: &mut BTreeMap<NodeId, ComputedStyle>, pass: Pass) {
        if !self.root.host_images() {
            return;
        }
        for sample in self.measured.values_mut() {
            sample.used = 0;
        }
        let mut resolve = |image: &mut ImageValue| self.resolve(image, pass);
        let mut pending = Vec::new();
        for style in styles.values_mut() {
            resolve_style(style, pass, &mut resolve);
            // 行伪元素可派生后代伪元素。生成内容本身和伪元素样式都有独立的图片来源。
            pending.extend(&mut style.generated);
            while let Some((_, text, pseudo)) = pending.pop() {
                text.images_mut().for_each(&mut resolve);
                resolve_style(pseudo, pass, &mut resolve);
                pending.extend(&mut pseudo.generated);
            }
        }
    }

    pub(crate) fn margin(&mut self, style: &mut ComputedStyle, text: &mut super::generated::Text) {
        if self.root.host_images() {
            resolve_style(style, Pass::Paint, &mut |image| {
                self.resolve(image, Pass::Paint)
            });
            text.images_mut()
                .for_each(|image| self.resolve(image, Pass::Paint));
        }
    }

    fn resolve(&mut self, value: &mut ImageValue, pass: Pass) {
        let Some((url, density)) = value.pick(self.dpr) else {
            return;
        };
        if is_data_url(url) {
            if !self.root.valid_image(url) {
                value.loaded(None, density);
            }
            return;
        }
        if url.starts_with('#') || url.is_empty() {
            return;
        }
        let dir = match &value.source {
            Source::Sheet(dir) => dir.as_path(),
            Source::Document | Source::Pending => self.base,
        };
        let key = (pass == Pass::Measure || !self.measured.is_empty())
            .then(|| (dir.to_owned(), url.to_owned()));
        if let Some(sample) = key.as_ref().and_then(|k| self.measured.get_mut(k)) {
            value.loaded(sample.reuse(&mut self.remaining), density);
            return;
        }
        let before = self.remaining;
        let loaded = self
            .root
            .image(dir, url, &mut self.remaining)
            .filter(|data| self.root.valid_image(data))
            .map(Arc::from);
        if let (Pass::Measure, Some(key)) = (pass, key) {
            self.measured.insert(
                key,
                Sample {
                    data: loaded.clone(),
                    bytes: before - self.remaining,
                    reserved: 1,
                    used: 1,
                },
            );
        }
        value.loaded(loaded, density);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settling_charges_for_each_reference_without_double_billing_measurements() {
        let mut remaining = 7;
        let mut entry = Sample {
            data: Some(Arc::from("url")),
            bytes: 4,
            used: 1,
            reserved: 1,
        };
        assert!(entry.reuse(&mut remaining).is_some());
        assert_eq!(remaining, 3);
        for _ in 0..3 {
            entry.used = 0;
            assert!(entry.reuse(&mut remaining).is_some());
            assert!(entry.reuse(&mut remaining).is_some());
            assert!(entry.reuse(&mut remaining).is_none());
            assert_eq!(remaining, 3);
        }
        let mut failed = Sample {
            data: None,
            ..entry
        };
        assert!(failed.reuse(&mut remaining).is_none());
        assert_eq!(remaining, 3);
    }
}
