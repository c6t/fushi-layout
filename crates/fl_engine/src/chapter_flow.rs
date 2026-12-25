//! CSS Fragmentation 3 §4。连续阅读刚完成的块流可以直接进入分页。
//! 保留一份分片前的块流。滚动恢复后仍可继续使用，首次整章分页取走它。
//! 滚动、行框绘制原点对齐、命中映射和分片都按当前请求重做。
use super::{
    client_rects, column_layout, grid, overflow_layout, AtomicBox, CaretRuns, ComputedStyle,
    DomTree, FontRegistry, HyphenationRegistry, LayoutContext, NodeId, NodeKind, OofStatic,
    PaintRuns, Rect, RunEnv, ScrollbarTheme, TextNodeClusters,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

#[path = "chapter_flow/paragraphs.rs"]
pub(super) mod paragraphs;

/// 配对同一静态章节的连续布局和原生分页。每次加载或重排分配一个独立槽位。
#[derive(Clone, Default)]
pub struct ChapterFlow {
    flow: Arc<Mutex<Option<Snapshot>>>,
    pub(crate) initial: crate::style::InitialStyles,
    blocks: Arc<Mutex<Option<Arc<paragraphs::Book>>>>,
}

// 这些是缓存的准入预算。超出后仍对整章按原算法完整求解。
const MAX_SOURCE_BYTES: usize = 1 << 20;
const MAX_NODES: usize = 4096;
const MAX_ITEMS: usize = 32_768;
const MAX_CLUSTERS: usize = 65_536;

pub(super) fn candidate<'a>(env: &'a RunEnv<'_>) -> Option<&'a ChapterFlow> {
    let resources = env.resources?;
    let slot = resources.root.chapter_flow.as_ref()?;
    if !resources.frame_sizes.is_empty() {
        return None;
    }
    ChapterFlow::source_budget(env.dom)?;
    Some(slot)
}

impl ChapterFlow {
    pub(crate) fn source_budget(dom: &DomTree) -> Option<usize> {
        if dom.nodes.len() > MAX_NODES {
            return None;
        }
        let mut remaining = MAX_SOURCE_BYTES
            .checked_sub(dom.host_matrix_css.as_ref().map_or(0, String::len))?
            .checked_sub(dom.default_lang.as_ref().map_or(0, String::len))?;
        for node in &dom.nodes {
            match &node.kind {
                NodeKind::Element { tag, attrs } => {
                    if matches!(tag.as_str(), "iframe" | "object" | "embed") {
                        return None;
                    }
                    remaining = remaining.checked_sub(tag.len())?;
                    for (k, v) in attrs {
                        remaining = remaining.checked_sub(k.len())?.checked_sub(v.len())?;
                    }
                }
                NodeKind::Text(text) => remaining = remaining.checked_sub(text.len())?,
                _ => {}
            }
        }
        Some(remaining)
    }
}

struct Snapshot {
    inputs: Inputs,
    size: (f64, f64),
    flow: Flow,
}

/// 本次请求已完成资源授权、级联输入核对、选图、生成内容及页面区域求值。
/// 比较的是分片前整份布局的输入，章节标识或路径相同并不能证明等价。
struct Inputs {
    viewport: [f64; 2],
    measure: Arc<MeasureInputs>,
    theme: ScrollbarTheme,
    unlocked: BTreeSet<NodeId>,
    root: NodeId,
    source_len: usize,
    splits: Vec<crate::style::first_letter::Split>,
    dom: DomTree,
}

// 跨段共用的度量输入只保留一份。整章块流被分页取走后，不再保留整份 DOM 与页面坐标。
struct MeasureInputs {
    dpr: f64,
    mode: crate::document_mode::DocumentMode,
    raster: crate::frame::RasterMode,
    metrics: crate::glyph_metrics::GlyphMetricsBackend,
    dictionaries: Vec<(String, &'static [u8])>,
    styles: BTreeMap<NodeId, ComputedStyle>,
    fonts: FontRegistry,
}

/// 宿主通过保留属性传入视口位置，块流排完才应用该值。只排除根元素上的这个
/// 内部输入。其余节点、滚动容器、作者属性和本轮完整的计算样式仍逐一比较。
fn flow_document<'a>(env: &'a RunEnv<'_>) -> std::borrow::Cow<'a, DomTree> {
    use std::borrow::Cow;
    let mut dom = Cow::Borrowed(env.dom);
    let name = fl_script::reserved_name(fl_script::VIEWPORT_SCROLL_ATTR);
    if env.dom.attr(env.root, name).is_some() {
        if let NodeKind::Element { attrs, .. } = &mut dom.to_mut().nodes[env.root].kind {
            attrs.remove(name);
        }
    }
    dom
}

impl Inputs {
    fn capture(env: &RunEnv<'_>, ctx: &LayoutContext<'_>) -> Option<Self> {
        let dictionaries = env
            .hyphenation
            .static_sources()?
            .into_iter()
            .map(|(name, bytes)| (name.to_owned(), bytes))
            .collect();
        Some(Self {
            viewport: [ctx.viewport_width, ctx.viewport_height],
            theme: env.cfg.scrollbar_theme,
            unlocked: env.inputs.cv_unlocked.clone(),
            root: env.root,
            source_len: env.source_len,
            splits: env.letter_splits.to_vec(),
            dom: flow_document(env).into_owned(),
            measure: Arc::new(MeasureInputs {
                dpr: env.dpr,
                mode: env.cfg.mode,
                raster: env.mode,
                metrics: crate::glyph_metrics::backend(),
                dictionaries,
                styles: env.styles.clone(),
                fonts: env.fonts.clone(),
            }),
        })
    }

    fn matches(&self, env: &RunEnv<'_>, ctx: &LayoutContext<'_>) -> bool {
        self.viewport == [ctx.viewport_width, ctx.viewport_height]
            && self.theme == env.cfg.scrollbar_theme
            && self.unlocked == env.inputs.cv_unlocked
            && self.root == env.root
            && self.source_len == env.source_len
            && self.splits == env.letter_splits
            && &self.dom == flow_document(env).as_ref()
            && &self.measure.styles == env.styles
            && self.measure.same_settings(env)
            && self.measure.fonts.same_layout_faces(env.fonts)
    }
}

impl MeasureInputs {
    fn same_settings(&self, env: &RunEnv<'_>) -> bool {
        self.dpr == env.dpr
            && self.mode == env.cfg.mode
            && self.raster == env.mode
            && self.metrics == crate::glyph_metrics::backend()
            && self.same_dictionaries(env.hyphenation)
    }

    fn same_dictionaries(&self, registry: &HyphenationRegistry) -> bool {
        let Some(sources) = registry.static_sources() else {
            return false;
        };
        self.dictionaries.len() == sources.len()
            && self
                .dictionaries
                .iter()
                .zip(sources)
                .all(|((key, a), (lang, b))| key == lang && std::ptr::eq(*a, b))
    }
}

// 在同一处列出需要转移的几何。移动时不再复制，也不把上一轮的资源、续排窗口、
// 浮动试排栈、字面池和绘制上下文带入新请求。
macro_rules! flow_fields {
    ($($field:ident: $ty:ty,)*) => {
        struct Flow {
            $($field: $ty,)*
            overflow: overflow_layout::OverflowState,
        }

        impl Flow {
            fn capture(ctx: &LayoutContext<'_>) -> Self {
                Self {
                    $($field: ctx.$field.clone(),)*
                    overflow: ctx.overflow.copy_flow(),
                }
            }
            fn install(self, ctx: &mut LayoutContext<'_>) {
                $(ctx.$field = self.$field;)*
                ctx.overflow = self.overflow;
            }
        }
    };
}

flow_fields! {
    box_rects: BTreeMap<NodeId, Rect>,
    resolved_insets: BTreeMap<NodeId, ([f64; 4], [f64; 4])>,
    item_styles: BTreeMap<NodeId, Box<ComputedStyle>>,
    paint_boxes: BTreeMap<NodeId, Rect>,
    marker_edges: BTreeMap<NodeId, (f64, f64)>,
    split_inlines: BTreeSet<NodeId>,
    atomic_boxes: BTreeMap<NodeId, AtomicBox>,
    width_override: BTreeMap<NodeId, f64>,
    height_override: BTreeMap<NodeId, f64>,
    intrinsic_content_heights: BTreeMap<NodeId, f64>,
    grid_subgrid: BTreeMap<NodeId, grid::Subgrid>,
    grid_area_heights: BTreeMap<NodeId, f64>,
    grid_oof_areas: BTreeMap<NodeId, grid::GridOofArea>,
    size_intrinsic: BTreeMap<NodeId, (f64, f64)>,
    oof_static: BTreeMap<NodeId, OofStatic>,
    caret_mirrors: BTreeMap<NodeId, [bool; 2]>,
    ruby_fragments: BTreeMap<NodeId, Vec<Rect>>,
    caret_runs: std::cell::RefCell<CaretRuns>,
    cluster_caret_end: BTreeMap<(NodeId, usize), f64>,
    vertical_caret_start: BTreeMap<(NodeId, usize), f64>,
    vertical_baselines: BTreeMap<NodeId, (f64, f64)>,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    text_items: BTreeMap<NodeId, Vec<client_rects::TextItem>>,
    split_lines: BTreeMap<NodeId, Vec<client_rects::LineAnchor>>,
    display_items: PaintRuns,
    tracks: column_layout::Tracks,
    hidden_by_layout: BTreeSet<NodeId>,
}

impl ChapterFlow {
    /// 在另一份排版中逐段验证断点。新的整章槽只在本次排版中写入，
    /// 即使资源读取或绘制失败也不会覆盖仍在显示的版本。
    pub fn for_reflow(&self) -> Self {
        let blocks = self.blocks.lock().ok().and_then(|slot| slot.clone());
        Self {
            blocks: Arc::new(Mutex::new(blocks)),
            ..Self::default()
        }
    }

    pub(super) fn begin_paragraphs(&self, env: &RunEnv<'_>, ctx: &mut LayoutContext<'_>) {
        if ctx.image_sources.is_empty()
            && crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            let prior = self.blocks.lock().ok().and_then(|b| b.clone());
            ctx.paragraphs = Some(paragraphs::Plans::begin(prior, env));
        }
    }

    pub(super) fn save(
        &self,
        env: &RunEnv<'_>,
        ctx: &mut LayoutContext<'_>,
        size: (f64, f64),
        restored: bool,
    ) {
        let next = Snapshot::capture(env, ctx, size);
        // 只有整章恢复可以沿用旧段落。新一轮未获准记录（例如切换度量后端）
        // 也要清除继承的段落，防止旧记录越过一次完整重排。
        if !restored {
            let book = ctx
                .paragraphs
                .take()
                .and_then(|plans| plans.finish(&next.as_ref()?.inputs));
            if let Ok(mut slot) = self.blocks.lock() {
                let previous = std::mem::replace(&mut *slot, book);
                drop(slot);
                drop(previous);
            }
        }
        if let Ok(mut slot) = self.flow.lock() {
            let previous = std::mem::replace(&mut *slot, next);
            drop(slot);
            drop(previous);
        }
    }

    pub(super) fn restore(
        &self,
        env: &RunEnv<'_>,
        ctx: &mut LayoutContext<'_>,
    ) -> Option<(f64, f64)> {
        let saved = self.flow.lock().ok()?.take()?;
        if !ctx.image_sources.is_empty() || !saved.inputs.matches(env, ctx) {
            return None;
        }
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
        saved.flow.install(ctx);
        Some(saved.size)
    }
}

impl Snapshot {
    fn capture(env: &RunEnv<'_>, ctx: &LayoutContext<'_>, size: (f64, f64)) -> Option<Self> {
        if !ctx.image_sources.is_empty()
            || ctx.display_items.len() > MAX_ITEMS
            || ctx
                .text_clusters
                .values()
                .map(|t| t.slices.len())
                .sum::<usize>()
                > MAX_CLUSTERS
        {
            return None;
        }
        Some(Self {
            inputs: Inputs::capture(env, ctx)?,
            size,
            flow: Flow::capture(ctx),
        })
    }
}

#[cfg(test)]
thread_local! {
    static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "chapter_flow_tests.rs"]
mod tests;
