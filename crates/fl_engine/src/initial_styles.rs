//! 只在一份静态章节的连续阅读和首次分页间移动初次级联的结果。
//! 解析样式表和加载字体在两次请求中各自完成，输入比较发生在资源授权之后。
use super::{
    unsupported, AdoptedSheet, ComputedStyle, DomTree, FontRegistry, MediaEnv, NodeId, StyleEngine,
};
use crate::{
    glyph_metrics::{self, GlyphMetricsBackend},
    layout::ChapterFlow,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
};

type Styles = BTreeMap<NodeId, ComputedStyle>;

/// DOM 决定 style 文本、所属元素、顺序和媒体条件。外部表按实际读取顺序逐次记录，
/// 包括失败的位置。两次加载相同的文件集合，分别落在不同层上时也不能复用。
#[derive(PartialEq)]
pub(super) struct Sheets {
    remaining: usize,
    loads: Vec<Option<LoadedSheet>>,
}

#[derive(PartialEq)]
struct LoadedSheet {
    text: String,
    dir: PathBuf,
    canonical: Option<PathBuf>,
}

impl Sheets {
    pub(super) fn new(dom: &DomTree, adopted: Option<&AdoptedSheet>, base: &Path) -> Option<Self> {
        let remaining = ChapterFlow::source_budget(dom)?
            .checked_sub(adopted.map_or(0, |a| a.css.len()))?
            .checked_sub(base.as_os_str().len())?;
        Some(Self {
            remaining,
            loads: Vec::new(),
        })
    }

    pub(super) fn record(
        &mut self,
        sheet: Option<&(Rc<str>, PathBuf, Option<PathBuf>)>,
    ) -> Option<()> {
        self.remaining = self
            .remaining
            .checked_sub(std::mem::size_of::<Option<LoadedSheet>>())?;
        let load = if let Some((text, dir, canonical)) = sheet {
            self.remaining = self
                .remaining
                .checked_sub(text.len())?
                .checked_sub(dir.as_os_str().len())?
                .checked_sub(canonical.as_ref().map_or(0, |c| c.as_os_str().len()))?;
            Some(LoadedSheet {
                text: text.to_string(),
                dir: dir.clone(),
                canonical: canonical.clone(),
            })
        } else {
            None
        };
        self.loads.push(load);
        Some(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct InitialStyles(Arc<Mutex<Option<Pass>>>);

struct Pass {
    dom: DomTree,
    base: PathBuf,
    adopted: Option<AdoptedSheet>,
    sheets: Sheets,
    media: MediaEnv,
    quirks: bool,
    scripting: bool,
    metrics: GlyphMetricsBackend,
    fonts: FontRegistry,
    styles: Styles,
}

struct Request<'a> {
    dom: &'a DomTree,
    base: &'a Path,
    adopted: Option<&'a AdoptedSheet>,
    engine: &'a StyleEngine,
    sheets: Sheets,
    media: MediaEnv,
}

impl Request<'_> {
    fn matches(&self, saved: &Pass) -> bool {
        self.base.as_os_str() == saved.base.as_os_str()
            && self.media == saved.media
            && self.engine.quirks == saved.quirks
            && self.engine.scripting == saved.scripting
            && glyph_metrics::backend() == saved.metrics
            && self.adopted == saved.adopted.as_ref()
            && self.dom == &saved.dom
            && self.sheets == saved.sheets
            && self.engine.fonts.same_layout_faces(&saved.fonts)
    }

    fn capture(self, styles: &Styles) -> Option<Pass> {
        // 限制暂存的计算值本体。容器查询的反馈由每次请求各自结算。
        if self.engine.container_dependent()
            || styles
                .len()
                .saturating_mul(std::mem::size_of::<ComputedStyle>())
                > 4 * 1024 * 1024
        {
            return None;
        }
        Some(Pass {
            dom: self.dom.clone(),
            base: self.base.to_owned(),
            adopted: self.adopted.cloned(),
            sheets: self.sheets,
            media: self.media,
            quirks: self.engine.quirks,
            scripting: self.engine.scripting,
            metrics: glyph_metrics::backend(),
            fonts: self.engine.fonts.clone(),
            styles: styles.clone(),
        })
    }
}

impl StyleEngine {
    /// CSS Paged Media 3 §3.2。按调用方视口先求根样式和页名。页面区域若变化，
    /// 调用方仍按新视口重新级联，页规则、图片选择和容器尺寸都不从这里获取。
    pub(crate) fn initial_styles(
        &mut self,
        dom: &DomTree,
        base: &Path,
        adopted: Option<&AdoptedSheet>,
        [w, h]: [f64; 2],
        paged: bool,
    ) -> Styles {
        let inputs = self.sheet_inputs.take();
        let compute = || self.compute_tree_with_viewport(dom, w, h);
        let Some(flow) = &self.resource_root.chapter_flow else {
            return compute();
        };
        let slot = &flow.initial.0;
        let prior = slot.lock().ok().and_then(|mut s| s.take());
        if unsupported::collecting() {
            return compute();
        }
        let Some(sheets) = inputs else {
            return compute();
        };
        let request = Request {
            dom,
            base,
            adopted,
            engine: self,
            sheets,
            media: self.media_env(w, h),
        };
        if paged {
            if let Some(saved) = prior.filter(|p| request.matches(p)) {
                return saved.styles;
            }
            return compute();
        }
        drop(prior);
        let styles = compute();
        if let Some(pass) = request.capture(&styles) {
            if let Ok(mut saved) = slot.lock() {
                *saved = Some(pass);
            }
        }
        styles
    }
}
