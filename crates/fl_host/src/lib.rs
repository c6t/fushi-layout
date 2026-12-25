//! 静态文档会话原型，公共契约评审见 #144。所有操作由所属窗口串行调用。
pub mod endpoint;
pub mod overlay;
mod page_origin;
mod reveal;
pub mod semantics;
pub mod text;
use fl_engine::{
    dom::{DomTree, ParsedDocument},
    fonts::FontRegistry,
    frame::Frame,
    layout::LayoutOutput,
    local_resource::{ResourceRoot, ScriptReads},
    pipeline::{render_host_tree_with_pointers, Axes, HostFrame},
    style::MatrixInjection,
    RenderOptions,
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub use fl_engine::local_resource::{ResourceKind, ResourceProvider};
pub use fl_engine::style::{Pointer, Pointers};

static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);
const MAX_EVENTS: usize = 256;

/// 文档代号只用于判等，不能在耗尽后回绕。失败时用竞争者写入的最新值重新计算。
fn allocate_document(counter: &AtomicU64) -> Result<u64, Error> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.checked_add(1).ok_or(Error::Exhausted)?;
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(id) => return Ok(id),
            Err(value) => current = value,
        }
    }
}

/// 同一文档重排后保留 document，递增 revision。不可跨会话复用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    pub document: u64,
    pub revision: u64,
}

impl Version {
    fn next(self) -> Result<Self, Error> {
        Ok(Self {
            revision: self.revision.checked_add(1).ok_or(Error::Exhausted)?,
            ..self
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Closed,
    Empty,
    Stale,
    Exhausted,
    InvalidRoot,
    InvalidPoint,
    InvalidRange,
    QueueFull,
    InvalidView,
    InvalidRequest,
    UnsupportedVersion,
    Render(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub width: f64,
    pub height: f64,
    pub dpr: f64,
    pub font_size: f64,
    pub scale: f64,
    pub line_height: String,
    pub writing_mode: String,
    pub theme: String,
    pub pointers: Pointers,
    /// 可选的 BCP 47 文档级默认语种回退（如 `"ja"`、`"zh-Hans"`）。
    /// 仅在整条祖先链未声明 `lang` 属性时生效，不覆盖内容自身的显式 `lang`。
    pub default_lang: Option<String>,
    /// 启用东亚基本版面网格（`line-grid: create kihon-hanmen; line-snap: baseline`）。
    /// 经低优先级零特指度宿主矩阵层注入，页面作者显式 CSS 始终优先覆盖。
    pub kihon_hanmen: bool,
    /// 缺省跟随正文语种，显式启用为 first allow-end，关闭为 none。作者 CSS 优先。
    pub hanging_punctuation: Option<bool>,
    /// 启用跨字体视觉字号协调（`-fl-font-harmonize: auto`）。
    /// 经低优先级零特指度宿主矩阵层注入，页面作者显式 CSS 始终优先覆盖。
    pub harmonize_fonts: bool,
    /// 可选的东亚标点宽度制度（`"normal"`、`"kaiming"` 或 `"fullwidth"`）。
    /// 经低优先级零特指度宿主矩阵层注入，页面作者显式 CSS 始终优先覆盖。
    pub punctuation_style: Option<String>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            width: 360.,
            height: 640.,
            dpr: 1.,
            font_size: 16.,
            scale: 1.,
            line_height: "normal".into(),
            writing_mode: "horizontal-tb".into(),
            theme: "light".into(),
            pointers: Default::default(),
            default_lang: None,
            kihon_hanmen: false,
            hanging_punctuation: None,
            harmonize_fonts: false,
            punctuation_style: None,
        }
    }
}

/// 帧、布局和字体总是同一轮渲染的结果。
pub struct Snapshot {
    pub version: Version,
    pub view: View,
    pub layout: LayoutOutput,
    pub fonts: FontRegistry,
    pub frame: Frame,
    pub text: text::Model,
    scroll_context: fl_script::scroll_view::Context,
    scroll_plan: Option<fl_engine::ScrollPlan>,
    layout_revision: u64,
    is_chapter: bool,
    chapter_flow: Option<fl_engine::layout::ChapterFlow>,
    page_origin: page_origin::Origin,
    rasters: fl_engine::RasterCache,
}

struct ScrollBase {
    layout: LayoutOutput,
    frame: Frame,
    text: text::Model,
}

impl Snapshot {
    fn scroll_base(&self) -> Option<ScrollBase> {
        self.scroll_plan.as_ref().map(|_| ScrollBase {
            layout: self.layout.clone(),
            frame: self.frame.clone(),
            text: self.text.clone(),
        })
    }

    fn project(&mut self, base: &ScrollBase, version: Version, scroll: [f64; 2]) -> Option<()> {
        self.frame = self.scroll_plan.as_ref()?.project_into(
            &base.layout,
            &base.frame,
            scroll,
            &mut self.layout,
        )?;
        let [x, y] = base.layout.script_geometry.viewport_scroll;
        self.text
            .position_from(&base.text, x - scroll[0], y - scroll[1]);
        self.version = version;
        Some(())
    }
}

// 制作补片或回复失败时，客户端仍持有旧版本。回到同一绝对位置，不反向累加偏移。
struct PendingScroll<'a> {
    base: &'a ScrollBase,
    current: &'a mut Snapshot,
    previous: Option<(Version, [f64; 2])>,
}

impl Drop for PendingScroll<'_> {
    fn drop(&mut self) {
        if let Some((version, scroll)) = self.previous {
            self.current
                .project(self.base, version, scroll)
                .expect("上次已提交的位置必须仍可投影");
        }
    }
}

#[derive(Clone)]
struct Resources {
    chapter: bool,
    dir: PathBuf,
    source: ResourceRoot,
    frames: Option<Vec<Option<fl_engine::subframe::SubframeDoc>>>,
    frame_access: semantics::FrameAccess,
}

impl Resources {
    fn directory(root: &Path) -> Result<Self, Error> {
        let (dir, source) = ResourceRoot::directory(root).ok_or(Error::InvalidRoot)?;
        Ok(Self {
            dir,
            source,
            chapter: false,
            frames: None,
            frame_access: Default::default(),
        })
    }

    fn package(provider: std::sync::Arc<dyn ResourceProvider>) -> Self {
        Self {
            dir: PathBuf::new(),
            source: ResourceRoot::package(provider),
            chapter: false,
            frames: None,
            frame_access: Default::default(),
        }
    }
}

fn chapter_source(
    root: &ResourceRoot,
    flow: &Option<fl_engine::layout::ChapterFlow>,
) -> ResourceRoot {
    match flow {
        Some(flow) => root.clone().with_chapter_flow(flow.clone()),
        None => root.clone(),
    }
}

struct Document {
    pages: Option<Box<endpoint::chapter::pages::Deck>>,
    chapter: Option<std::sync::Arc<endpoint::chapter::Index>>,
    parsed: ParsedDocument,
    root: Resources,
    base: Option<ScrollBase>,
    snapshot: Snapshot,
}

impl View {
    /// 返回去除首尾空白后的默认语种标签；空串或纯空白归一为 `None`。
    pub(crate) fn normalized_default_lang(&self) -> Option<&str> {
        self.default_lang
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// 返回去除首尾空白并校验白名单后的标点宽度制度关键字（小写）；非法或空白归一为 `None`。
    pub(crate) fn normalized_punctuation_style(&self) -> Option<&'static str> {
        let trimmed = self.punctuation_style.as_deref()?.trim();
        if trimmed.eq_ignore_ascii_case("normal") {
            Some("normal")
        } else if trimmed.eq_ignore_ascii_case("kaiming") {
            Some("kaiming")
        } else if trimmed.eq_ignore_ascii_case("fullwidth") {
            Some("fullwidth")
        } else {
            None
        }
    }

    /// 根据当前视图的多语种排版增强开关生成零特指度 `:where(...)` 宿主矩阵 CSS 规则。
    pub(crate) fn host_matrix_css(&self) -> Option<String> {
        let mut rules = Vec::new();
        if self.kihon_hanmen {
            rules.push(
                "  :where(body) { line-grid: create kihon-hanmen; line-snap: baseline; }"
                    .to_owned(),
            );
        }
        if self.hanging_punctuation == Some(true) {
            rules.push(
                "  :where(p, li, blockquote, dd) { hanging-punctuation: first allow-end; }"
                    .to_owned(),
            );
        } else if self.hanging_punctuation == Some(false) {
            // 宿主关闭悬挂时显式给出继承值，覆盖引擎按语言提供的正文缺省值。
            // 作者仍可在根或正文元素上自行启用。
            rules.push("  :where(:root) { hanging-punctuation: none; }".to_owned());
        }
        if self.harmonize_fonts {
            rules.push("  :where(:root) { -fl-font-harmonize: auto; }".to_owned());
        }
        if let Some(mode) = self.normalized_punctuation_style() {
            rules.push(format!(
                "  :where(:root) {{ -fl-punctuation-style: {mode}; }}"
            ));
        }
        (!rules.is_empty()).then(|| rules.join("\n"))
    }

    /// 复制解析文档并注入当前视图的默认语种回退与宿主排版矩阵规则（均不覆盖文档节点自身的显式声明）。
    pub(crate) fn prepare_document(&self, parsed: &ParsedDocument) -> ParsedDocument {
        let mut document = parsed.clone();
        document
            .dom
            .set_default_lang(self.normalized_default_lang());
        let matrix_css = self.host_matrix_css();
        document.dom.set_host_matrix_css(matrix_css.as_deref());
        document
    }

    fn layout_options(&self, document: u64) -> (RenderOptions, Axes<'_>) {
        let opts = RenderOptions {
            case_id: format!("host/{document}"),
            viewport_width: self.width,
            viewport_height: self.height,
            device_pixel_ratio: self.dpr,
            font_size_px: self.font_size,
            line_height: self.line_height.clone(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: None,
        };
        let axes = Axes {
            writing_mode: &self.writing_mode,
            theme: &self.theme,
            scale: self.scale,
        };

        (opts, axes)
    }
}

impl Document {
    fn reflow_seed(&self) -> Option<fl_engine::layout::ChapterFlow> {
        self.root.chapter.then(|| {
            self.snapshot
                .chapter_flow
                .as_ref()
                .map(fl_engine::layout::ChapterFlow::for_reflow)
                .unwrap_or_default()
        })
    }
}

struct Retained {
    rasters: fl_engine::RasterCache,
    chapter_flow: Option<fl_engine::layout::ChapterFlow>,
}

fn render(
    parsed: &ParsedDocument,
    root: &Resources,
    view: View,
    version: Version,
    scroll: [f64; 2],
    rasters: fl_engine::RasterCache,
    reads: Option<&ScriptReads>,
) -> Result<Snapshot, Error> {
    let retained = Retained {
        rasters,
        chapter_flow: root.chapter.then(Default::default),
    };
    render_retained(parsed, root, view, version, scroll, retained, reads)
}

fn render_retained(
    parsed: &ParsedDocument,
    root: &Resources,
    view: View,
    version: Version,
    scroll: [f64; 2],
    retained: Retained,
    reads: Option<&ScriptReads>,
) -> Result<Snapshot, Error> {
    let (opts, axes) = view.layout_options(version.document);
    let mut document = view.prepare_document(parsed);
    if scroll != [0., 0.] {
        document
            .set_viewport_scroll(scroll)
            .map_err(Error::Render)?;
    }
    let Retained {
        rasters,
        chapter_flow,
    } = retained;
    let HostFrame {
        scroll_plan,
        layout,
        fonts,
        frame,
        styles,
    } = render_host_tree_with_pointers(
        document,
        &root.dir,
        &opts,
        &axes,
        chapter_source(reads.map_or(&root.source, ScriptReads::root), &chapter_flow),
        root.frames.as_deref(),
        view.pointers,
    )
    .map_err(Error::Render)?;
    let mut snapshot = Snapshot {
        scroll_context: Default::default(),
        layout_revision: version.revision,
        is_chapter: root.chapter,
        chapter_flow,
        page_origin: Default::default(),
        rasters,
        scroll_plan,
        text: text::Model::with_context(
            &parsed.dom,
            &layout.layout_dump.root,
            &styles,
            semantics::Context::for_frames(&layout.hit_map, &root.frame_access),
        ),
        version,
        view,
        layout,
        fonts,
        frame,
    };
    snapshot.scroll_context = fl_engine::scroll_context::collect(
        &parsed.dom,
        &styles,
        &snapshot.layout,
        &snapshot.text.paths,
    );
    Ok(snapshot)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    Tap { x: f64, y: f64 },
    Scroll { dx: f64, dy: f64 },
}

#[derive(Default)]
pub struct Session {
    document: Option<Document>,
    inputs: VecDeque<Input>,
    closed: bool,
}

impl Session {
    /// 仅接受宿主为当前内容指定的资源目录。脚本关闭，加载失败不改变已发布状态。
    pub fn load(&mut self, html: &str, root: &Path, view: View) -> Result<Version, Error> {
        self.load_with(html, root, view, |s| Ok(s.version))
    }

    // 帧的序列化和绘制也可能失败。在产出回复之前始终保留上一版。
    fn load_with<T>(
        &mut self,
        html: &str,
        root: &Path,
        view: View,
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        self.load_in(html, Resources::directory(root)?, view, prepare)
    }

    /// 以宿主包根为文档基准目录。切换文档时连同资源提供方一起替换。
    pub fn load_package(
        &mut self,
        html: &str,
        provider: std::sync::Arc<dyn ResourceProvider>,
        view: View,
    ) -> Result<Version, Error> {
        self.load_in(html, Resources::package(provider), view, |s| Ok(s.version))
    }

    /// 仅接受当前版本的宿主媒体请求。不会执行脚本或启动音频。
    pub fn media(
        &self,
        version: Version,
        kind: ResourceKind,
        href: &str,
    ) -> Result<Option<Vec<u8>>, Error> {
        let doc = self.current(version)?;
        Ok(doc.root.source.media(kind, &doc.root.dir, href))
    }

    fn load_in<T>(
        &mut self,
        html: &str,
        root: Resources,
        view: View,
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        self.load_parsed(
            DomTree::parse_document_scripting(html, false),
            root,
            None,
            None,
            view,
            prepare,
        )
    }

    fn load_parsed<T>(
        &mut self,
        parsed: ParsedDocument,
        root: Resources,
        chapter: Option<endpoint::chapter::Index>,
        reads: Option<&ScriptReads>,
        view: View,
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        let document = allocate_document(&NEXT_DOCUMENT)?;
        let version = Version {
            document,
            revision: 0,
        };
        let snapshot = render(
            &parsed,
            &root,
            view,
            version,
            [0., 0.],
            Default::default(),
            reads,
        )?;
        let reply = prepare(&snapshot)?;
        let base = snapshot.scroll_base();
        self.document = Some(Document {
            pages: None,
            chapter: chapter.map(std::sync::Arc::new),
            parsed,
            root,
            base,
            snapshot,
        });
        self.inputs.clear();
        Ok(reply)
    }

    fn current(&self, version: Version) -> Result<&Document, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        let doc = self.document.as_ref().ok_or(Error::Empty)?;
        if version != doc.snapshot.version {
            return Err(Error::Stale);
        }
        Ok(doc)
    }

    pub fn snapshot(&self, version: Version) -> Result<&Snapshot, Error> {
        Ok(&self.current(version)?.snapshot)
    }

    /// 复用解析后的文档。新快照成功后才废弃旧坐标系的事件。
    pub fn reflow(&mut self, version: Version, view: View) -> Result<Version, Error> {
        self.reflow_with(version, view, |s| Ok(s.version))
    }

    fn reflow_with<T>(
        &mut self,
        version: Version,
        view: View,
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let doc = self.current(version)?;
        if view == doc.snapshot.view {
            return prepare(&doc.snapshot);
        }
        let scroll = if view.writing_mode == doc.snapshot.view.writing_mode {
            doc.snapshot.layout.script_geometry.viewport_scroll
        } else {
            [0., 0.]
        };
        self.update(version, view, scroll, prepare)
    }

    /// 视口绝对坐标，竖排从右向左的 x 范围为负数。沿用排版端的滚动原点。
    pub fn scroll_to(&mut self, version: Version, offset: [f64; 2]) -> Result<Version, Error> {
        self.scroll_with(version, offset, |s| Ok(s.version))
    }

    fn scroll_with<T>(
        &mut self,
        version: Version,
        mut offset: [f64; 2],
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let snap = self.snapshot(version)?;
        let geometry = &snap.layout.script_geometry;
        for (value, [min, max]) in offset.iter_mut().zip(geometry.viewport_scroll_range) {
            if !value.is_finite() {
                return Err(Error::InvalidPoint);
            }
            *value = value.clamp(min, max);
        }
        if offset == geometry.viewport_scroll {
            return prepare(snap);
        }
        self.update(version, snap.view.clone(), offset, prepare)
    }

    fn update<T>(
        &mut self,
        version: Version,
        view: View,
        scroll: [f64; 2],
        prepare: impl FnOnce(&Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.current(version)?;
        let next = version.next()?;
        let doc = self.document.as_mut().ok_or(Error::Empty)?;
        if let Some(base) = doc.base.as_ref().filter(|_| doc.snapshot.view == view) {
            let old = doc.snapshot.layout.script_geometry.viewport_scroll;
            if doc.snapshot.project(base, next, scroll).is_some() {
                let mut change = PendingScroll {
                    base,
                    current: &mut doc.snapshot,
                    previous: Some((version, old)),
                };
                let result = prepare(change.current)?;
                change.previous = None;
                self.inputs.clear();
                return Ok(result);
            }
        }
        // 小数偏移可能跨过行原点或设备像素边界。沿用吸附前的排版，
        // 按新位置重新生成所有绘制和交互几何。普通静态文档只在投影失败时保留。
        let same_view = doc.snapshot.view == view;
        let keep_flow = doc.root.chapter
            || (same_view && doc.snapshot.scroll_plan.is_some() && scroll != [0., 0.]);
        let chapter_flow = if same_view && keep_flow {
            Some(doc.snapshot.chapter_flow.clone().unwrap_or_default())
        } else {
            doc.reflow_seed()
        };
        let retained = Retained {
            rasters: doc.snapshot.rasters.clone(),
            chapter_flow,
        };
        let snapshot = render_retained(&doc.parsed, &doc.root, view, next, scroll, retained, None)?;
        let reply = prepare(&snapshot)?;
        let active = self.document.as_mut().ok_or(Error::Empty)?;
        if active.snapshot.view != snapshot.view {
            active.pages = None;
        }
        active.base = snapshot.scroll_base();
        active.snapshot = snapshot;
        self.inputs.clear();
        Ok(reply)
    }

    pub fn enqueue(&mut self, version: Version, input: Input) -> Result<(), Error> {
        self.current(version)?;
        let (a, b) = match input {
            Input::Tap { x, y } => (x, y),
            Input::Scroll { dx, dy } => (dx, dy),
        };
        if !a.is_finite() || !b.is_finite() {
            return Err(Error::InvalidPoint);
        }
        if self.inputs.len() >= MAX_EVENTS {
            return Err(Error::QueueFull);
        }
        self.inputs.push_back(input);
        Ok(())
    }

    pub fn next_input(&mut self, version: Version) -> Result<Option<Input>, Error> {
        self.current(version)?;
        Ok(self.inputs.pop_front())
    }

    pub fn close(&mut self) {
        self.document = None;
        self.inputs.clear();
        self.closed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HTML: &str = "<!doctype html><style>body{margin:0}div{height:2em}</style><div></div>";
    const TAP: Input = Input::Tap { x: 2., y: 3. };
    fn load(s: &mut Session) -> Version {
        s.load(HTML, Path::new("."), View::default()).unwrap()
    }

    #[test]
    fn document_ids_are_unique_and_never_wrap() {
        let counter = AtomicU64::new(u64::MAX - 128);
        let mut ids = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        (0..16)
                            .map(|_| allocate_document(&counter).unwrap())
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        ids.sort_unstable();
        assert_eq!(ids, (u64::MAX - 128..u64::MAX).collect::<Vec<_>>());
        assert_eq!(allocate_document(&counter), Err(Error::Exhausted));
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn reflow_changes_geometry_and_invalidates_events() {
        let mut s = Session::default();
        let v = load(&mut s);
        s.enqueue(v, TAP).unwrap();
        assert_eq!(s.reflow(v, View::default()), Ok(v));
        let height = |s: &Session, v: Version| {
            s.snapshot(v).unwrap().layout.layout_dump.root.children[1].children[0]
                .rect
                .height
        };
        assert_eq!(height(&s, v), 32.);
        let next = s
            .reflow(
                v,
                View {
                    width: 480.,
                    font_size: 22.,
                    ..View::default()
                },
            )
            .unwrap();
        assert_eq!(height(&s, next), 44.);
        assert_eq!(s.snapshot(next).unwrap().frame.viewport, [480., 640.]);
        assert_eq!(v.document, next.document);
        assert_eq!(s.next_input(next), Ok(None));
        assert_eq!(s.enqueue(v, TAP), Err(Error::Stale));
    }

    #[test]
    fn failed_frame_encoding_does_not_publish_a_revision() {
        let mut session = Session::default();
        let old = load(&mut session);
        session.enqueue(old, TAP).unwrap();
        fn fail(_: &Snapshot) -> Result<(), Error> {
            Err(Error::Render("模拟编码失败".into()))
        }
        assert!(session
            .reflow_with(
                old,
                View {
                    font_size: 26.,
                    ..View::default()
                },
                fail
            )
            .is_err());
        assert!(session
            .load_with("replace", Path::new("."), View::default(), fail)
            .is_err());
        assert_eq!(session.snapshot(old).unwrap().view, View::default());
        assert_eq!(session.next_input(old), Ok(Some(TAP)));
    }

    #[test]
    fn failure_preserves_snapshot_and_queue() {
        let mut s = Session::default();
        let v = load(&mut s);
        s.enqueue(v, TAP).unwrap();
        let invalid = View {
            width: f64::NAN,
            ..View::default()
        };
        assert!(matches!(
            s.reflow(v, invalid.clone()),
            Err(Error::Render(_))
        ));
        assert!(matches!(
            s.load("new", Path::new("."), invalid),
            Err(Error::Render(_))
        ));
        assert_eq!(s.next_input(v), Ok(Some(TAP)));
        assert_eq!(s.snapshot(v).unwrap().view, View::default());
    }

    #[test]
    fn windows_and_replacements_are_isolated() {
        let mut a = Session::default();
        let mut b = Session::default();
        let old = load(&mut a);
        let other = load(&mut b);
        assert_eq!(a.enqueue(other, TAP), Err(Error::Stale));
        for _ in 0..MAX_EVENTS {
            a.enqueue(old, TAP).unwrap();
        }
        assert_eq!(a.enqueue(old, TAP), Err(Error::QueueFull));
        let new = load(&mut a);
        assert_eq!(a.next_input(new), Ok(None));
        assert_eq!(a.next_input(old), Err(Error::Stale));
        a.close();
        a.close();
        assert_eq!(a.next_input(new), Err(Error::Closed));
        assert_eq!(
            a.load(HTML, Path::new("."), View::default()),
            Err(Error::Closed)
        );
        assert_eq!(b.enqueue(other, TAP), Ok(()));
    }
    fn assert_projected_matches_layout(html: &str, mode: &str, delta: [f64; 2]) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
        let mut s = Session::default();
        let view = View {
            width: 240.,
            height: 220.,
            dpr: 2.,
            font_size: 18.,
            writing_mode: mode.into(),
            ..View::default()
        };
        let mut v = s.load(html, &root, view.clone()).unwrap();
        assert!(
            s.snapshot(v).unwrap().scroll_plan.is_some(),
            "该用例应复用已有排版 {mode} {html}"
        );
        for offset in [delta, [delta[0] * 2., delta[1] * 2.], [0., 0.]] {
            let previous = v;
            v = s.scroll_to(v, offset).unwrap();
            assert_ne!(v, previous);
            let doc = s.current(v).unwrap();
            let full = render(
                &doc.parsed,
                &doc.root,
                view.clone(),
                v,
                offset,
                Default::default(),
                None,
            )
            .unwrap();
            let fast = s.snapshot(v).unwrap();
            assert_eq!(fast.layout.script_geometry.viewport_scroll, offset);
            assert_eq!(fast.layout.layout_dump, full.layout.layout_dump);
            assert_eq!(
                fast.layout.script_geometry.layout_rects,
                full.layout.script_geometry.layout_rects
            );
            assert_eq!(
                fast.layout.script_geometry.fragments,
                full.layout.script_geometry.fragments
            );
            assert_eq!(fast.frame, full.frame);
            assert_eq!(fast.layout.display_list, full.layout.display_list);
            assert_eq!(fast.text.body.value, full.text.body.value);
            assert_eq!(fast.text.body.spans.len(), full.text.body.spans.len());
            assert_eq!(fast.text.ruby.spans.len(), full.text.ruby.spans.len());
            for (a, b) in fast
                .text
                .body
                .spans
                .iter()
                .chain(&fast.text.ruby.spans)
                .zip(full.text.body.spans.iter().chain(&full.text.ruby.spans))
            {
                assert_eq!(a.rects, b.rects);
            }
            assert_eq!(fast.text.semantics.len(), full.text.semantics.len());
            for (a, b) in fast.text.semantics.iter().zip(&full.text.semantics) {
                assert_eq!(a.bounds, b.bounds);
                assert_eq!((&a.path, &a.label, a.role), (&b.path, &b.label, b.role));
            }
            for x in (0..240).step_by(11) {
                for y in (0..220).step_by(13) {
                    assert_eq!(
                        fast.layout.hit_map.hit_test(x as f64, y as f64),
                        full.layout.hit_map.hit_test(x as f64, y as f64)
                    );
                }
            }
            assert!(
                fast.png().unwrap() == full.png().unwrap(),
                "复用和重排的整帧 PNG 应逐字节相等 {mode} {offset:?} {html}"
            );
        }
    }

    #[test]
    fn scroll_failure_restores_the_last_absolute_projection_and_inputs() {
        let mut session = Session::default();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fl_engine/tests/corpus/assets");
        let html = format!(
            r#"<!doctype html><style>@font-face{{font-family:T;src:url(ahem.woff)}}body{{margin:0;font:17.125px/1.35 T}}p{{margin:0 3.125px}}</style>{}"#,
            "<p><a href='entry:x'>abcd</a> <ruby>cd<rt>ef</rt></ruby></p>".repeat(120)
        );
        let view = View {
            width: 230.,
            height: 170.,
            dpr: 2.,
            ..View::default()
        };
        let v = session.load(&html, &root, view).unwrap();
        let v = session.scroll_to(v, [0., 47.]).unwrap();
        let original = session.snapshot(v).unwrap();
        assert_eq!(original.layout_revision, 0);
        assert!(!original.text.body.spans.is_empty());
        let storage = original.text.body.spans.as_ptr();
        let tree = original.layout.layout_dump.root.children.as_ptr();
        let png = original.png().unwrap();
        let metadata = original.metadata();
        let dump = original.layout.layout_dump.clone();
        let hit = original.layout.hit_map.hit_test(15., 19.);
        let cluster = original.text.body.spans[0].rects.clone();
        session.enqueue(v, TAP).unwrap();
        let rejected = session.scroll_with(v, [0., 72.], |next| {
            assert_eq!(next.layout.script_geometry.viewport_scroll, [0., 72.]);
            assert_eq!(next.text.body.spans.as_ptr(), storage);
            assert_eq!(next.layout.layout_dump.root.children.as_ptr(), tree);
            assert_ne!(next.text.body.spans[0].rects, cluster);
            Err::<(), _>(Error::Render("模拟编码失败".into()))
        });
        assert!(matches!(rejected, Err(Error::Render(_))));
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            session.scroll_with(v, [0., 128.], |_| -> Result<(), Error> {
                panic!("模拟准备阶段中断")
            })
        }));
        assert!(failed.is_err());
        assert_eq!(session.next_input(v), Ok(Some(TAP)));
        let restored = session.snapshot(v).unwrap();
        assert_eq!(restored.metadata(), metadata);
        let mut version = v;
        for i in 0..64 {
            version = session
                .scroll_to(version, [0., if i % 2 == 0 { 1653. } else { 47. }])
                .unwrap();
        }
        let current = session.snapshot(version).unwrap();
        assert_eq!(current.layout_revision, 0);
        assert_eq!(current.layout.layout_dump, dump);
        assert_eq!(current.text.body.spans.as_ptr(), storage);
        assert_eq!(current.text.body.spans[0].rects, cluster);
        assert_eq!(current.layout.hit_map.hit_test(15., 19.), hit);
        assert_eq!(current.png().unwrap(), png);
    }

    #[test]
    fn scroll_reuses_layout_across_axes_and_preserves_frame() {
        let html=format!(r#"<!doctype html><html lang="ja" data-fl-flow="neutral"><link rel="stylesheet" href="fonts.css"><style>body{{font-family:var(--fl-font-japanese);margin:20px;line-height:1.85}}p{{background:#eef}}rt{{font-size:0.55em}}</style><body>{}"#,
        "<p>朝の<ruby>東京<rt>とうきょう</rt></ruby>は、<a href='entry://word'>静か</a>だった。</p>".repeat(12));
        assert_projected_matches_layout(&html, "horizontal-tb", [0., 113.]);
        assert_projected_matches_layout(&html, "vertical-rl", [-103., 0.]);
        assert_projected_matches_layout(&html, "vertical-lr", [103., 0.]);
    }

    #[test]
    fn fractional_projection_is_transactional_and_plain_views_never_offer_page_origins() {
        let mut session = Session::default();
        let view = View {
            width: 160.,
            height: 120.,
            dpr: 1.5,
            ..View::default()
        };
        let html =
            "<!doctype html><body style='height:800px;margin:0;background:#eef'>hello</body>";
        let mut version = session.load(html, Path::new("."), view).unwrap();
        assert!(session.snapshot(version).unwrap().chapter_flow.is_none());
        for y in [3., 4.] {
            version = session.scroll_to(version, [0., y]).unwrap();
            let current = session.snapshot(version).unwrap();
            assert!(current.chapter_flow.is_some());
            assert_eq!(current.layout_revision, version.revision);
        }
        let original = session.snapshot(version).unwrap().metadata();
        let pixels = session.snapshot(version).unwrap().png().unwrap();
        session.enqueue(version, TAP).unwrap();
        let rejected = session.scroll_with(version, [0., 8.125], |_| {
            Err::<(), _>(Error::Render("模拟出帧失败".into()))
        });
        assert!(matches!(rejected, Err(Error::Render(_))));
        assert_eq!(session.next_input(version), Ok(Some(TAP)));
        let current = session.snapshot(version).unwrap();
        assert_eq!(original, current.metadata());
        assert!(pixels == current.png().unwrap());
        let back = session.scroll_to(version, [0., 0.]).unwrap();
        let origin = session.snapshot(back).unwrap();
        assert_eq!(origin.layout_revision, version.revision);
        origin.png().unwrap();
        assert!(origin.metadata().get("page_origin").is_none());
    }

    #[test]
    fn fractional_viewport_reuses_layout_but_paints_at_the_new_phase() {
        let content = "<p>Before <a href='#word'>text</a> and the end.</p>".repeat(18);
        for extra in ["", "background:#def;border:1px solid #375"] {
            let html = format!(
                r#"<!doctype html><html data-fl-flow="neutral">
                <style>@font-face{{font-family:T;src:url(files/NotoSerif.ttf)}}
                body{{margin:8px;font:17.25px/1.46 T}}p{{margin:1.5em 0;{extra}}}</style>
                <body>{content}"#
            );
            assert_projected_matches_layout(&html, "horizontal-tb", [0., 117.4]);
            assert_projected_matches_layout(&html, "vertical-rl", [-83.25, 0.]);
            assert_projected_matches_layout(&html, "vertical-lr", [96.875, 0.]);
        }
    }

    #[test]
    fn scroll_preserves_translation_and_all_local_geometry() {
        // 同时检查绝对、百分比、负数和嵌套位移。移动后再返回原点，逐点与完整重排对照。
        for transform in [
            "translate:1.25px -10%",
            "transform:translate(1.25px,-10%)",
            "transform:translate(13.75%,23.3%);translate:-9% 7.8%",
            "transform:translateX(12px)",
            "transform:translate(4px,4px)",
            "transform:translate(-1.25px,12.5%)",
            "transform:matrix(1,0,0,1,4,2)",
        ] {
            let html = format!(r#"<!doctype html><html lang="ja" data-fl-flow="neutral">
                <link rel="stylesheet" href="fonts.css">
                <style>body{{margin:0;font:18px/1.6 var(--fl-font-japanese)}}
                p{{margin:12px;width:132px;height:136px;padding:8px;{transform};
                border:2px solid;border-radius:16px;background:#eee}}
                a{{display:block;transform:translateX(-3.5px)}}</style><body>{}"#,
                "<p><a href='entry://word'>港の朝</a>船は<ruby>出航<rt>しゅっこう</rt></ruby>した。</p>".repeat(8));
            assert_projected_matches_layout(&html, "horizontal-tb", [0., 83.]);
            assert_projected_matches_layout(&html, "vertical-rl", [-107., 0.]);
            assert_projected_matches_layout(&html, "vertical-lr", [107., 0.]);
        }
        let html = "<!doctype html><div style='transform:translateX(12px);height:24px;background:red'></div><div style='height:1800px'></div>";
        assert_projected_matches_layout(html, "horizontal-tb", [0., 80.]);
    }

    /// 横排按连续的整行拼，竖排按每行内的列拼，回滚补片出现在相反的一端。
    fn join_strip(old: &[u8], patch: &[u8], row: usize, band: usize, leading: bool) -> Vec<u8> {
        let mut joined = Vec::with_capacity(old.len());
        assert_eq!(old.len() / row, patch.len() / band);
        for (prior, tile) in old.chunks_exact(row).zip(patch.chunks_exact(band)) {
            if leading {
                joined.extend_from_slice(tile);
                joined.extend_from_slice(&prior[..row - band]);
            } else {
                joined.extend_from_slice(&prior[band..]);
                joined.extend_from_slice(tile);
            }
        }
        joined
    }

    fn assert_retained_pixels(mode: &str, dpr: f64, decoration: &str) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
        let html = format!(
            r#"<!doctype html><html lang="ja" data-fl-flow="neutral">
        <style>@font-face{{font-family:T;src:url(files/NotoSansJP.ttf)}}
        html{{background:white}}body{{margin:0;font:1rem/1.75 T;color:#242424;background:white}}
        p{{margin:0;width:132px;height:136px;padding:8px;{decoration}}}
        </style><body>{}"#,
            "<p>港まで少し急ごう</p><p>次の角を右に曲がると船着き場だ。</p>".repeat(6)
        );
        let mut s = Session::default();
        let mut v = s
            .load(
                &html,
                &root,
                View {
                    width: 440.,
                    height: 620.,
                    dpr,
                    font_size: 16.,
                    writing_mode: mode.into(),
                    ..View::default()
                },
            )
            .unwrap();
        let page = s.snapshot(v).unwrap();
        let plan = page.scroll_plan.as_ref().unwrap();
        let step = match mode {
            "horizontal-tb" => [0., 16.],
            "vertical-lr" => [16., 0.],
            "vertical-rl" => [-16., 0.],
            _ => unreachable!(),
        };
        // CSS 像素或设备像素相位变化时不能拼接。
        for delta in [0.5, 1.]
            .into_iter()
            .filter(|v| *v == 0.5 || (dpr * v).fract() != 0.)
        {
            assert!(plan
                .project_frame(&page.layout, &page.frame, step.map(|x| x * delta / 16.))
                .is_none());
            assert!(plan.strip(&page.frame, [delta, 0., 16., 16.]).is_none());
        }
        let mut old = plan.rasterize(&page.frame, &page.fonts, [0.; 2]).unwrap();
        // 计划只复用已有像素。整帧首次显示必须与独立光栅化相同，包含视口边缘的半个圆角。
        let independent = page.rasters.rasterize(&page.frame, &page.fonts).unwrap();
        assert!(
            old.data() == independent.data(),
            "首帧 {mode} DPR={dpr} {decoration}"
        );
        // 每种方向都跨越首帧的网格边界，返回原点后必须仍与首帧一致。
        let mut previous = [0.; 2];
        for i in (1..=48).chain((0..48).rev()) {
            let offset = step.map(|x| x * f64::from(i));
            v = s.scroll_to(v, offset).unwrap();
            let page = s.snapshot(v).unwrap();
            assert_eq!(page.layout.script_geometry.viewport_scroll, offset);
            let plan = page.scroll_plan.as_ref().unwrap();
            let full = plan.rasterize(&page.frame, &page.fonts, offset).unwrap();
            let leading = offset[0] < previous[0] || offset[1] < previous[1];
            let horizontal = mode == "horizontal-tb";
            let strip = if horizontal {
                [0., if leading { 0. } else { 604. }, 440., 16.]
            } else {
                [if leading { 0. } else { 424. }, 0., 16., 620.]
            };
            let piece = plan.strip(&page.frame, strip).unwrap();
            let new = plan
                .rasterize(
                    &piece,
                    &page.fonts,
                    [offset[0] + strip[0], offset[1] + strip[1]],
                )
                .unwrap();
            let stride = old.width() as usize * 4;
            let (row, band) = if horizontal {
                (old.data().len(), new.data().len())
            } else {
                (stride, new.width() as usize * 4)
            };
            let joined = join_strip(old.data(), new.data(), row, band, leading);
            previous = offset;
            assert_eq!(joined.len(), full.data().len());
            let first = joined
                .iter()
                .zip(full.data())
                .position(|(a, b)| a != b)
                .map(|n| ((n % stride) / 4, n / stride, joined[n], full.data()[n]));
            assert_eq!(first, None, "{mode} DPR={dpr} step={i} {decoration}");
            old = full;
        }
        assert!(
            old.data() == independent.data(),
            "回到原点 {mode} DPR={dpr} {decoration}"
        );
    }

    #[test]
    fn repaint_is_independent_of_scroll_at_layout_time() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
        let html = format!(
            r#"<!doctype html><html data-fl-flow="neutral"><style>
            body{{margin:0}}p{{margin:0;width:145px;height:121px;border-radius:14.5px;
            border:3px solid #a7426daa;background:#dde;translate:-1.25px 13.75%}}</style><body>{}"#,
            "<p></p>".repeat(20)
        );
        for (mode, axis) in [
            ("horizontal-tb", [0., 1.]),
            ("vertical-lr", [1., 0.]),
            ("vertical-rl", [-1., 0.]),
        ] {
            for dpr in [1.25, 1.5, 2.] {
                let mut session = Session::default();
                let view = View {
                    width: 240.,
                    height: 220.,
                    dpr,
                    writing_mode: mode.into(),
                    ..View::default()
                };
                let v = session.load(&html, &root, view.clone()).unwrap();
                let doc = session.current(v).unwrap();
                let at = |offset| {
                    render(
                        &doc.parsed,
                        &doc.root,
                        view.clone(),
                        v,
                        offset,
                        Default::default(),
                        None,
                    )
                    .unwrap()
                };
                for start in [3., 3.5] {
                    let from = axis.map(|a| a * start);
                    let to = axis.map(|a| a * (start + 260.));
                    let source = at(from);
                    let expected = at(to);
                    assert_eq!(source.layout.script_geometry.viewport_scroll, from);
                    assert_eq!(expected.layout.script_geometry.viewport_scroll, to);
                    let plan = source.scroll_plan.as_ref().unwrap();
                    let moved = plan
                        .project_frame(&source.layout, &source.frame, to)
                        .unwrap();
                    let actual = plan.rasterize(&moved, &source.fonts, to).unwrap();
                    let fresh = expected
                        .scroll_plan
                        .as_ref()
                        .unwrap()
                        .rasterize(&expected.frame, &expected.fonts, to)
                        .unwrap();
                    assert!(
                        actual.data() == fresh.data(),
                        "{mode} DPR={dpr} {from:?} → {to:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn translated_borders_and_ink_survive_retained_repainting() {
        for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            assert_retained_pixels(
                mode,
                2.,
                "transform:translate(4px,4px);border:2px solid;border-radius:16px",
            );
            assert_retained_pixels(
                mode,
                1.25,
                "translate:-1.25px 12.5%;border:2px solid;border-radius:17px 12px;background:#eed",
            );
            assert_retained_pixels(mode,1., "transform:translate(1.5px,-2.25px);border:3px solid #b21457aa;border-radius:25%;background:#cde");
        }
    }

    #[test]
    fn viewport_dependent_styles_use_full_layout() {
        for css in [
            "position:fixed;top:0",
            "position:sticky;top:0",
            "content-visibility:auto",
            "transform:scale(1.1)",
            "transform:rotate(4deg)",
            "transform:translateX(12px) scale(2)",
            "transform:translateX(12px);position:sticky;top:0",
        ] {
            let html=format!("<!doctype html><div style='{css};height:24px;background:red'></div><div style='height:1800px'></div>");
            let mut s = Session::default();
            let v = s.load(&html, Path::new("."), View::default()).unwrap();
            assert!(s.snapshot(v).unwrap().scroll_plan.is_none(), "{css}");
            let next = s.scroll_to(v, [0., 80.]).unwrap();
            assert_eq!(
                s.snapshot(next)
                    .unwrap()
                    .layout
                    .script_geometry
                    .viewport_scroll,
                [0., 80.]
            );
        }
    }
}
