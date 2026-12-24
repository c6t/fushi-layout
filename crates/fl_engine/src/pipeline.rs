//! 库与命令行共用渲染入口。绘制时保留这一帧整形用的字体，避免按文件名重新猜测。
use crate::dom::ParsedDocument;
use crate::subframe::{frame_source, FrameRequest, FrameSource, Subframe, SubframeDoc};
use crate::{
    display_list::DisplayItem,
    dom::{DomTree, NodeId},
    fonts::{FontRegistry, LoadedFont},
    frame::{Frame, RasterMode, Scene},
    hyphenation::HyphenationRegistry,
    layout::{layout_scene_paged, LayoutConfig, LayoutOutput},
    paged::{Page, PageModel, PageOptions, PagedOutput},
    style::{
        load_document_styles_in, measure_containers, AdoptedSheet, ComputedStyle, ContainerSizes,
        MatrixInjection, StyleEngine,
    },
    RenderOptions,
};
use html5ever::interface::QuirksMode;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub struct Axes<'a> {
    pub writing_mode: &'a str,
    pub theme: &'a str,
    pub scale: f64,
}
impl Default for Axes<'_> {
    fn default() -> Self {
        Self {
            writing_mode: "horizontal-tb",
            theme: "light",
            scale: 1.0,
        }
    }
}

impl Axes<'_> {
    fn short_mode(&self) -> Option<&'static str> {
        match self.writing_mode {
            "horizontal-tb" => Some("hor"),
            "vertical-rl" => Some("vrl"),
            "vertical-lr" => Some("vlr"),
            _ => None,
        }
    }

    pub(crate) fn id(&self, opts: &RenderOptions) -> String {
        format!(
            "w{}-h{}-dpr{}-f{}-lh{}-{}-{}-s{}",
            opts.viewport_width as u32,
            opts.viewport_height as u32,
            opts.device_pixel_ratio,
            opts.font_size_px,
            opts.line_height,
            self.short_mode().expect("已验证书写模式"),
            self.theme,
            self.scale
        )
    }

    // 与 matrix_inject.mjs 同步。缩放只改变注入值，组合编号保留未缩放的字号。
    pub(crate) fn css(&self, size: f64, line_height: &str) -> String {
        let size = (size * self.scale * 1e6).round() / 1e6;
        let [scheme, bg, fg, muted, border, accent] = match self.theme {
            "dark" => [
                "dark", "#121212", "#eaeaea", "#a0a0a0", "#3a3a3a", "#7cb7ff",
            ],
            "sepia" => [
                "light", "#f4ecd8", "#3b2f1e", "#6e5c45", "#d2c2a3", "#7a4b1e",
            ],
            _ => [
                "light", "#ffffff", "#111111", "#595959", "#d0d7de", "#1d4e89",
            ],
        };
        format!(
            r#"@layer {} {{
  :where(html) {{ font-size: {size}px; line-height: {line_height}; }}
  :where(html[data-fl-flow="neutral"]) {{ writing-mode: {}; }}
  :where(:root) {{ color-scheme: {scheme}; --fl-bg: {bg}; --fl-fg: {fg}; --fl-muted: {muted}; --fl-border: {border}; --fl-accent: {accent}; }}
  :where(html:not([data-fl-theme="fixed"]) body) {{ background-color: var(--fl-bg); color: var(--fl-fg); }}
}}"#,
            MatrixInjection::LAYER_NAME,
            self.writing_mode
        )
    }
}

pub fn render(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry), String> {
    render_parsed_dom(DomTree::parse_document(html), base_dir, opts, axes)
}

/// 已经解析好的文档可直接布局，不导出资源表，也无需计算文件摘要。
pub fn render_dom(
    dom: DomTree,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry), String> {
    render_parsed_dom(dom.into(), base_dir, opts, axes)
}

/// 从带文档模式的 DOM 渲染，保留 HTML 解析器判定的兼容性规则。
/// 子框架按 iframe 属性直接读取（不执行脚本）。
pub fn render_parsed_dom(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry), String> {
    layout(
        document,
        base_dir,
        opts,
        axes,
        RasterMode::Portable,
        None,
        None,
    )
    .map(|(out, fonts, _)| (out, fonts))
}

/// 主文档所在目录（与命令行一致：裸文件名的父目录是空路径，按当前目录解析）。
fn document_dir(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// 同 [`render_parsed_dom`]，主文档来自本地文件 `path`（基准目录取其所在目录）。子框架按 iframe 属性
/// 直接读取，自引用判定把主文档的 URL 计入祖先链（Blink `NavigationRequest::IsSelfReferentialURL`：
/// 从父框架到主框架，忽略片段后同一 URL 至多出现一次），与参考端打开同一文件时一致。
pub fn render_parsed_file(
    document: ParsedDocument,
    path: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry), String> {
    layout(
        document,
        document_dir(path),
        opts,
        axes,
        RasterMode::Portable,
        None,
        Some(path),
    )
    .map(|(out, fonts, _)| (out, fonts))
}

/// 同 [`render_parsed_dom`]，子框架文档由调用方给出（按本文档 `<iframe>` 的树序，见 [`SubframeDoc`]）。
pub fn render_parsed_dom_with_frames(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    frames: &[Option<SubframeDoc>],
) -> Result<(LayoutOutput, FontRegistry), String> {
    layout(
        document,
        base_dir,
        opts,
        axes,
        RasterMode::Portable,
        Some(frames),
        None,
    )
    .map(|(out, fonts, _)| (out, fonts))
}

/// 在同一份 DOM、字体注册表与排版结果上构造可跨端验证的帧。
pub fn render_frame(
    dom: DomTree,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_parsed_frame(dom.into(), base_dir, opts, axes)
}

/// 宿主一次取回绘制结果与同一轮级联的元素样式。样式按源节点索引，
/// 字体族是绑定后的实例键，不写入 fl-tree 或 fl-display。
pub struct HostFrame {
    pub scroll_plan: Option<crate::export::ScrollPlan>,
    pub layout: LayoutOutput,
    pub fonts: FontRegistry,
    pub frame: Frame,
    pub styles: BTreeMap<NodeId, ComputedStyle>,
}

pub fn render_host_frame(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<HostFrame, String> {
    let root =
        crate::local_resource::ResourceRoot::new(opts.resource_root.as_deref().unwrap_or(base_dir));
    render_host_frame_in(document, base_dir, opts, axes, root)
}

/// 显式资源根覆盖 opts.resource_root，包内基准目录相对包根。
pub fn render_host_frame_in(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    root: crate::local_resource::ResourceRoot,
) -> Result<HostFrame, String> {
    render_host_tree(document, base_dir, opts, axes, root, None)
}

/// 用脚本宿主已结算的各层文档绘制。缺少快照的槽位不再按静态地址读取。
pub fn render_host_tree(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    root: crate::local_resource::ResourceRoot,
    children: Option<&[Option<SubframeDoc>]>,
) -> Result<HostFrame, String> {
    render_host_tree_with_pointers(
        document,
        base_dir,
        opts,
        axes,
        root,
        children,
        crate::style::Pointers::NONE,
    )
}

/// 宿主提供的输入能力应用于整棵文档树，包含子窗口、容器查询和响应式选图。
pub fn render_host_tree_with_pointers(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    root: crate::local_resource::ResourceRoot,
    children: Option<&[Option<SubframeDoc>]>,
    pointers: crate::style::Pointers,
) -> Result<HostFrame, String> {
    check_matrix(opts, axes)?;
    let root = if children.is_some_and(|list| !list.is_empty()) {
        root.share_tree_fonts()
    } else {
        root
    };
    let mut env = FrameEnv::with_root(axes, RasterMode::Portable, opts, root)?;
    env.keep_local_frames = true;
    env.pointers = pointers;
    let frames = match children {
        Some(list) => Frames::Given(list),
        None => Frames::Static {
            ancestors: Vec::new(),
            sandbox: crate::subframe::Sandbox::NONE,
        },
    };
    let (layout, styled, scene) =
        env.layout_document(document, base_dir, opts, &frames, FontRegistry::new())?;
    let canvas_prefix = scene.canvas_prefix;
    let frame = scene.frame(
        [opts.viewport_width, opts.viewport_height],
        opts.device_pixel_ratio,
        &styled.fonts,
    )?;
    let scroll_plan = crate::export::ScrollPlan::build(
        &styled.dom,
        &styled.styles,
        &layout,
        &frame,
        canvas_prefix,
    );
    Ok(HostFrame {
        scroll_plan,
        layout,
        fonts: styled.fonts,
        frame,
        styles: styled.styles,
    })
}

/// 生成绘制帧时也走同一套文档模式。
pub fn render_parsed_frame(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(
        document,
        base_dir,
        opts,
        axes,
        RasterMode::Portable,
        None,
        None,
    )
}

/// 同 [`render_parsed_frame`]，子框架文档由调用方给出。
pub fn render_parsed_frame_with_frames(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    frames: Option<&[Option<SubframeDoc>]>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(
        document,
        base_dir,
        opts,
        axes,
        RasterMode::Portable,
        frames,
        None,
    )
}

/// 同 [`render_parsed_frame_with_frames`]，主文档来自本地文件 `path`（见 [`render_parsed_file`]）。
/// `frames` 为 `None` 时子框架按 iframe 属性读取，自引用判定计入主文档。
pub fn render_parsed_file_frame(
    document: ParsedDocument,
    path: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    frames: Option<&[Option<SubframeDoc>]>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(
        document,
        document_dir(path),
        opts,
        axes,
        RasterMode::Portable,
        frames,
        Some(path),
    )
}

/// Windows 原生对照专用入口。即使编译时启用 Windows Skia，普通帧仍固定用跨端实现。
#[cfg(all(windows, feature = "windows-skia"))]
pub fn render_parsed_frame_windows(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(
        document,
        base_dir,
        opts,
        axes,
        RasterMode::Windows,
        None,
        None,
    )
}

/// 同 [`render_parsed_frame_windows`]，子框架文档由调用方给出。
#[cfg(all(windows, feature = "windows-skia"))]
pub fn render_parsed_frame_windows_with_frames(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    frames: Option<&[Option<SubframeDoc>]>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(
        document,
        base_dir,
        opts,
        axes,
        RasterMode::Windows,
        frames,
        None,
    )
}

/// 同 [`render_parsed_file_frame`]，Windows 原生对照专用。
#[cfg(all(windows, feature = "windows-skia"))]
pub fn render_parsed_file_frame_windows(
    document: ParsedDocument,
    path: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    frames: Option<&[Option<SubframeDoc>]>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(
        document,
        document_dir(path),
        opts,
        axes,
        RasterMode::Windows,
        frames,
        Some(path),
    )
}

fn render_with_mode(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    mode: RasterMode,
    frames: Option<&[Option<SubframeDoc>]>,
    document_path: Option<&Path>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    let (out, fonts, scene) = layout(document, base_dir, opts, axes, mode, frames, document_path)?;
    let frame = scene.frame(
        [opts.viewport_width, opts.viewport_height],
        opts.device_pixel_ratio,
        &fonts,
    )?;
    Ok((out, fonts, frame))
}

// 与参考端的矩阵输入约定相同。注入前只接受单个正数或长度，不能拼入其它声明。
fn valid_line_height(value: &str) -> bool {
    if value == "normal" {
        return true;
    }
    let n = ["rem", "rlh", "px", "em", "lh", "%"]
        .into_iter()
        .find_map(|suffix| value.strip_suffix(suffix))
        .unwrap_or(value);
    n.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && n.as_bytes().last().is_some_and(u8::is_ascii_digit)
        && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && n.parse::<f64>().is_ok_and(|v| v.is_finite() && v > 0.)
}

/// 本文档里各 `<iframe>` 的子文档从哪里来。
enum Frames<'a> {
    /// 按 iframe 属性读取。`ancestors` 是从本文档到顶层、各级本地文件文档的规范化路径
    /// （srcdoc / 空白 / data 文档的 URL 不可能等于文件 URL，不计入；主文档只在调用方给出文件路径时计入），
    /// 用于判断自引用。
    /// `sandbox` 是本文档已生效的沙箱标志（子框架在此基础上取交集继承）。
    Static {
        ancestors: Vec<PathBuf>,
        sandbox: crate::subframe::Sandbox,
    },
    /// 脚本协调器给出的子文档（按本文档 `<iframe>` 的树序）。
    Given(&'a [Option<SubframeDoc>]),
}

/// 主文档与全部子文档共用的渲染环境。
struct FrameEnv<'a> {
    pointers: crate::style::Pointers,
    axes: &'a Axes<'a>,
    raster: RasterMode,
    hyphenation: HyphenationRegistry,
    /// 仅宿主还要在帧展示后定位包内的嵌套文档。普通对照转储不保留这份几何。
    keep_local_frames: bool,
    /// 还能加载的子框架数（[`crate::subframe::MAX_FRAMES`]）。
    frames_left: Cell<usize>,
    /// 同步排版只读取 iframe 的内容盒，既不加载子文档，也不占用加载预算。
    frame_sizes: crate::layout::FrameSizes<'a>,
    /// 同步脚本只取本窗口终排的命中图，既不重建可视树也不复制命中区域。
    script_hits: Option<&'a Cell<crate::transform3d::HitMap>>,
    /// 本次渲染的本地资源根（[`RenderOptions::resource_root`]，缺省为顶层文档的基准目录）：
    /// 子框架文档与全部文档的样式表、字体都限定在它之下。
    root: crate::local_resource::ResourceRoot,
}

/// 层叠完成、尚未排版的文档：注入矩阵样式后的 DOM、各节点计算样式与样式表加载的字体。
struct Styled {
    dom: DomTree,
    styles: BTreeMap<NodeId, ComputedStyle>,
    fonts: FontRegistry,
    mode: QuirksMode,
    /// 排版视口：不分页时为调用方视口，原生分页时为首页的页面区域（css-page-3 §3.2）。
    viewport: [f64; 2],
    /// 原生分页的页面模型（`@page` 规则求得的各页页盒与页边距）；不分页为 `None`。
    page_model: Option<PageModel>,
}

/// 脚本同步布局（`script_layout.rs`）的入口：按渲染同一组矩阵轴（书写模式、主题、缩放）排版——
/// 参考端的矩阵注入先于页面脚本，脚本读到的几何与计算样式都在注入之后——并交回排版所用的 DOM 与
/// 计算样式，供 `getComputedStyle` 等查询直接取用，不必再单独层叠一遍。
///
/// 交回的是字体匹配（`bind_styles`）之前的计算样式：匹配把族栈改写成引擎内部的实例键，
/// 而 `getComputedStyle` 要的是层叠得到的 `font-family`。子框架不加载（`Frames::Given(&[])`）：
/// iframe 的尺寸只由父文档的样式决定，子文档内容不影响父文档几何。
pub(crate) fn layout_for_script(
    document: ParsedDocument,
    base_dir: &Path,
    feedback: crate::script_layout::script_scroll::Feedback<'_>,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    package: Option<&crate::local_resource::ResourceRoot>,
    pointers: crate::style::Pointers,
) -> Result<(LayoutOutput, DomTree, BTreeMap<NodeId, ComputedStyle>), String> {
    check_matrix(opts, axes)?;
    let mut env = match package {
        Some(root) => FrameEnv::with_root(axes, RasterMode::Portable, opts, root.clone())?,
        None => FrameEnv::new(axes, RasterMode::Portable, opts, base_dir)?,
    };
    env.pointers = pointers;
    env.script_hits = Some(feedback.hit_map);
    if let Some(frames) = feedback.frames {
        env.frame_sizes = crate::script_layout::frame_sizes(&document.dom, frames);
    }
    let mut styled = env.cascade(document, base_dir, opts, FontRegistry::new(), None)?;
    crate::script_layout::script_scroll::capture(
        feedback.rules,
        feedback.paths,
        &styled.dom,
        &styled.styles,
    );
    let computed = styled.styles.clone();
    let (output, _scene, _) =
        env.layout_styled(&mut styled, base_dir, opts, &Frames::Given(&[]))?;
    Ok((output, styled.dom, computed))
}

/// 脚本 `matchMedia` 的媒体查询环境：与 [`layout_for_script`] 的样式级联同一份——级联不分页，视口取
/// `opts` 的视口，`resolution` 取 `opts.device_pixel_ratio`（`FrameEnv::cascade` 设到
/// `StyleEngine::device_pixel_ratio`），经同一个 [`StyleEngine::document_media_env`] 构造。
pub(crate) fn script_media_env(opts: &RenderOptions) -> crate::style::MediaEnv {
    StyleEngine::document_media_env(
        opts.viewport_width,
        opts.viewport_height,
        opts.device_pixel_ratio,
    )
}

/// 静态宿主的原生分页结果（#144，待评审）。在同一条分页带上选择页盒，
/// 每次只分配目标页的位图。与连续帧一样，字体必须取自该次排版。
pub struct HostPages {
    pub layout: LayoutOutput,
    pub styles: BTreeMap<NodeId, ComputedStyle>,
    pub paint: HostPagePaint,
}

/// 保留页盒、字体和绘制命令。建立定位索引后，宿主可释放分页排版树和计算样式。
pub struct HostPagePaint {
    pages: Vec<Page>,
    fonts: FontRegistry,
    frame: Frame,
    origin: usize,
}

impl HostPagePaint {
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    /// 画布底色铺满每个页盒。所有前景命令（包括裁剪与子框架）共用
    /// 页盒的平移，避免逐条改写原始坐标造成翻页往返漂移。
    pub fn page_frame(&mut self, index: usize) -> Result<(&Frame, &FontRegistry), String> {
        use crate::frame::Command;
        let page = self.pages.get(index).ok_or("页号越界")?.page_box;
        self.frame.viewport = [page.width, page.height];
        for item in &mut self.frame.commands[..self.origin] {
            let Command::Box { rect, .. } = item else {
                return Err("画布底色命令无效".into());
            };
            rect.width = page.width;
            rect.height = page.height;
        }
        self.frame.commands[self.origin] = Command::PushTransform {
            matrix: [1., 0., -page.x, 0., 1., -page.y, 0., 0., 1.],
            layer: false,
        };
        Ok((&self.frame, &self.fonts))
    }
}

/// 对宿主已解析的静态章节执行与 render_paged 相同的原生分页，沿用包资源边界。
pub fn render_host_pages(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    root: crate::local_resource::ResourceRoot,
    pointers: crate::style::Pointers,
    page: &PageOptions,
) -> Result<HostPages, String> {
    render_host_pages_with_frames(document, base_dir, opts, axes, root, pointers, page, None)
}

/// 章节来自交互文档时，子框架和正文同时冻结。已拒绝的框架不能在分页时改按静态地址重新加载。
#[allow(clippy::too_many_arguments)]
pub fn render_host_pages_with_frames(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    root: crate::local_resource::ResourceRoot,
    pointers: crate::style::Pointers,
    page: &PageOptions,
    subframes: Option<&[Option<crate::subframe::SubframeDoc>]>,
) -> Result<HostPages, String> {
    check_matrix(opts, axes)?;
    let mut env = FrameEnv::with_root(axes, RasterMode::Portable, opts, root)?;
    env.keep_local_frames = true;
    env.pointers = pointers;
    let frames = match subframes {
        Some(list) => Frames::Given(list),
        None => Frames::Static {
            ancestors: Vec::new(),
            sandbox: crate::subframe::Sandbox::NONE,
        },
    };
    let mut styled = env.cascade(document, base_dir, opts, FontRegistry::new(), Some(page))?;
    let (layout, scene, pages) = env.layout_styled(&mut styled, base_dir, opts, &frames)?;
    let origin = scene.canvas_prefix;
    // 物化渐变与投影时以覆盖全部页盒的外包尺寸为边界，避免第 2 页起的渐变/阴影被第 0 页视口裁空。
    let (mat_w, mat_h) =
        pages
            .iter()
            .fold((opts.viewport_width, opts.viewport_height), |(w, h), p| {
                let b = p.page_box;
                (w.max(b.x + b.width), h.max(b.y + b.height))
            });
    let mut frame = scene.frame([mat_w, mat_h], opts.device_pixel_ratio, &styled.fonts)?;
    frame.commands.insert(
        origin,
        crate::frame::Command::PushTransform {
            matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
            layer: false,
        },
    );
    frame.commands.push(crate::frame::Command::Pop);
    Ok(HostPages {
        layout,
        styles: styled.styles,
        paint: HostPagePaint {
            pages,
            fonts: styled.fonts,
            frame,
            origin,
        },
    })
}

/// 原生分页（新增 API，见 docs/pagination.md）。`opts` 的视口尺寸是 `@page { size: auto }`
/// 时的页盒尺寸；排版用的视口是首页的页面区域（页盒减去页边距）。子框架按属性静态加载。
pub fn render_paged(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    page: &PageOptions,
) -> Result<PagedOutput, String> {
    check_matrix(opts, axes)?;
    let env = FrameEnv::new(axes, RasterMode::Portable, opts, base_dir)?;
    let frames = Frames::Static {
        ancestors: Vec::new(),
        sandbox: crate::subframe::Sandbox::NONE,
    };
    let mut styled = env.cascade(
        DomTree::parse_document(html),
        base_dir,
        opts,
        FontRegistry::new(),
        Some(page),
    )?;
    let (output, _scene, pages) = env.layout_styled(&mut styled, base_dir, opts, &frames)?;
    Ok(PagedOutput { output, pages })
}

/// 校验矩阵参数：行高、书写模式与主题取值合法，各维度为正有限数；非默认轴需要 layer 注入。
fn check_matrix(opts: &RenderOptions, axes: &Axes<'_>) -> Result<(), String> {
    if !valid_line_height(&opts.line_height)
        || axes.short_mode().is_none()
        || !matches!(axes.theme, "light" | "dark" | "sepia")
        || [
            opts.font_size_px,
            axes.scale,
            opts.device_pixel_ratio,
            opts.viewport_width,
            opts.viewport_height,
            opts.font_size_px * axes.scale * 1e6,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v <= 0.)
    {
        return Err("矩阵组合含非法维度".into());
    }
    if opts.matrix_injection != MatrixInjection::Layer && *axes != Axes::default() {
        return Err("非默认书写模式、主题或缩放需要 layer 注入".into());
    }
    Ok(())
}

fn layout(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    raster: RasterMode,
    frames: Option<&[Option<SubframeDoc>]>,
    document_path: Option<&Path>,
) -> Result<(LayoutOutput, FontRegistry, Scene), String> {
    layout_with_styles(
        document,
        base_dir,
        opts,
        axes,
        raster,
        frames,
        document_path,
    )
    .map(|(layout, styled, scene)| (layout, styled.fonts, scene))
}

fn layout_with_styles(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    raster: RasterMode,
    frames: Option<&[Option<SubframeDoc>]>,
    document_path: Option<&Path>,
) -> Result<(LayoutOutput, Styled, Scene), String> {
    check_matrix(opts, axes)?;
    let env = FrameEnv::new(axes, raster, opts, base_dir)?;
    let frames = match frames {
        Some(list) => Frames::Given(list),
        // 主文档来自本地文件时，它的 URL 是祖先链的最后一环（Blink 从父框架一直查到主框架）。
        None => Frames::Static {
            ancestors: document_path
                .map(crate::subframe::normalized)
                .into_iter()
                .collect(),
            sandbox: crate::subframe::Sandbox::NONE,
        },
    };
    env.layout_document(document, base_dir, opts, &frames, FontRegistry::new())
}

impl<'a> FrameEnv<'a> {
    fn new(
        axes: &'a Axes<'a>,
        raster: RasterMode,
        opts: &RenderOptions,
        base_dir: &Path,
    ) -> Result<Self, String> {
        Self::with_root(
            axes,
            raster,
            opts,
            crate::local_resource::ResourceRoot::new(
                opts.resource_root.as_deref().unwrap_or(base_dir),
            ),
        )
    }

    fn with_root(
        axes: &'a Axes<'a>,
        raster: RasterMode,
        opts: &RenderOptions,
        root: crate::local_resource::ResourceRoot,
    ) -> Result<Self, String> {
        let hyphenation = match &opts.hyphen_data_dir {
            Some(dir) => HyphenationRegistry::builtin_with_dir(dir)?,
            None => HyphenationRegistry::builtin(),
        };
        Ok(Self {
            axes,
            raster,
            hyphenation,
            pointers: crate::style::Pointers::file_input(),
            keep_local_frames: false,
            frames_left: Cell::new(crate::subframe::MAX_FRAMES),
            frame_sizes: Default::default(),
            script_hits: None,
            root,
        })
    }

    /// 排版一个文档（主文档或子文档）。子文档在排版到对应 iframe 时递归进入本函数。
    fn layout_document(
        &self,
        document: ParsedDocument,
        base_dir: &Path,
        opts: &RenderOptions,
        frames: &Frames<'_>,
        font_registry: FontRegistry,
    ) -> Result<(LayoutOutput, Styled, Scene), String> {
        let mut styled = self.cascade(document, base_dir, opts, font_registry, None)?;
        let (output, scene, _) = self.layout_styled(&mut styled, base_dir, opts, frames)?;
        Ok((output, styled, scene))
    }

    /// 按注入方式准备 DOM 与采纳样式表，再加载样式表并层叠（字体匹配之前）。给出 `page` 时
    /// 按 `@page` 规则求页面模型，并以首页页面区域为视口重新层叠。
    fn cascade(
        &self,
        document: ParsedDocument,
        base_dir: &Path,
        opts: &RenderOptions,
        mut font_registry: FontRegistry,
        page: Option<&PageOptions>,
    ) -> Result<Styled, String> {
        let axes = self.axes;
        let ParsedDocument {
            mut dom,
            mode,
            scripting,
        } = document;
        let injection = opts.matrix_injection;
        if let Some(mut css) = injection.head_style_element(opts.font_size_px, &opts.line_height) {
            if let Some(extra) = dom.host_matrix_css() {
                css.push_str("\n@layer fl-matrix {\n");
                css.push_str(extra);
                css.push_str("\n}");
            }
            // #22 之前 main 版提取器：`document.head.prepend(<style>)`，DOM 与层叠都按真实元素处理。
            dom.prepend_style_to_head(&css).ok_or_else(|| {
                "文档没有 <head>，无法按 style-element 方式注入矩阵样式".to_owned()
            })?;
        }
        // 参考端的矩阵注入脚本在每个框架的每个新文档里执行，子文档同样带注入层。
        let adopted = match injection {
            MatrixInjection::Layer => {
                let mut css = axes.css(opts.font_size_px, &opts.line_height);
                if let Some(extra) = dom.host_matrix_css() {
                    // 作为预声明矩阵层的子层注入，保证排在全部作者 `@layer` 与未分层样式之前。
                    css.push_str("\n@layer ");
                    css.push_str(MatrixInjection::LAYER_NAME);
                    css.push_str(".fl-matrix {\n");
                    css.push_str(extra);
                    css.push_str("\n}");
                }
                Some(AdoptedSheet {
                    css,
                    predeclared_layer: Some(MatrixInjection::LAYER_NAME),
                })
            }
            MatrixInjection::StyleElement => None,
            MatrixInjection::None => dom.host_matrix_css().map(|extra| AdoptedSheet {
                css: format!("@layer fl-matrix {{\n{extra}\n}}"),
                predeclared_layer: Some("fl-matrix"),
            }),
        };
        font_registry.add_fallback_fonts(self.root.fallback_fonts());
        let mut style_engine = load_document_styles_in(
            &dom,
            base_dir,
            &self.root,
            adopted.as_ref(),
            &mut font_registry,
        )?;
        style_engine.quirks = mode == QuirksMode::Quirks;
        style_engine.scripting = scripting;
        // 媒体查询的 `resolution` 取参考端的 DPR（见 MediaEnv::reference）。
        style_engine.device_pixel_ratio = opts.device_pixel_ratio;
        style_engine.pointers = self.pointers;
        // 分页时视口是首页的页面区域（css-page-3 §3.2；Blink 的初始包含块按首页求）。各页的页盒与
        // 页边距由页面选择器决定，先用调用方视口求一次样式，得到根元素样式、用到的页名与首页页名。
        let mut styles = style_engine.initial_styles(
            &dom,
            base_dir,
            adopted.as_ref(),
            [opts.viewport_width, opts.viewport_height],
            page.is_some(),
        );
        let page_model = page.and_then(|options| {
            let root = dom.document_element()?;
            let root_style = styles.get(&root)?;
            let names: std::collections::BTreeSet<String> = styles
                .values()
                .filter_map(|s| s.columns.page.clone())
                .collect();
            Some(style_engine.page_model(
                root_style,
                &names,
                [opts.viewport_width, opts.viewport_height],
                opts.font_size_px * axes.scale,
                options,
                opts.viewport_width,
                opts.viewport_height,
            ))
        });
        let viewport = match (&page_model, dom.document_element()) {
            (Some(model), Some(root)) => {
                let key = crate::paged::first_page_key(&dom, &styles, root);
                model.setup(&key).area()
            }
            _ => [opts.viewport_width, opts.viewport_height],
        };
        if viewport != [opts.viewport_width, opts.viewport_height] {
            styles = style_engine.compute_tree_with_viewport(&dom, viewport[0], viewport[1]);
        }
        let mut styled = Styled {
            dom,
            styles,
            fonts: font_registry,
            mode,
            viewport,
            page_model,
        };
        let mut images = style_engine.image_loader(base_dir);
        self.settle_containers(base_dir, &style_engine, &mut images, &mut styled, opts)?;
        images.finish(&mut styled.styles, styled.page_model.as_mut());
        Ok(styled)
    }

    /// 容器查询与容器单位（css-conditional-5 §2、§6）要用容器的排版尺寸：排版一遍，量出各容器
    /// 内容盒，带着尺寸重新级联，直到尺寸不再变化。尺寸包含让容器尺寸只取决于祖先，每轮至少确定
    /// 一层嵌套容器。轮数上限与脚本结算的静止轮数共用 [`fl_script::REST_MAX_ROUNDS`]，达到上限时
    /// 以最后一轮的样式为准。
    ///
    /// 量尺寸的各遍不嵌入子框架：iframe 的尺寸只由父文档的样式决定，子文档内容不影响容器尺寸，
    /// 也就不必消耗子框架预算（`subframe::MAX_FRAMES`）。最终排版由 [`Self::layout_styled`] 完成。
    fn settle_containers(
        &self,
        base_dir: &Path,
        engine: &StyleEngine,
        images: &mut crate::style::CssImageLoader<'_>,
        styled: &mut Styled,
        opts: &RenderOptions,
    ) -> Result<(), String> {
        let env = engine.media_env(styled.viewport[0], styled.viewport[1]);
        let mut sizes = ContainerSizes::new();
        for _ in 0..fl_script::REST_MAX_ROUNDS {
            if !engine.container_dependent() {
                break;
            }
            let mut bound = styled.styles.clone();
            // 生成内容、列表标记和浮动轮廓会改变容器尺寸。背景、边框与页边距留到终排。
            images.measure(&mut bound);
            crate::fonts::font_match::bind_styles(&mut bound, &mut styled.fonts);
            let cfg = self.layout_config(opts, styled.viewport, styled.mode);
            let (output, _, _) = layout_scene_paged(
                &styled.dom,
                &bound,
                &styled.fonts,
                &self.hyphenation,
                &cfg,
                self.raster,
                &mut |_| Ok(None),
                styled.page_model.as_ref(),
                Some(crate::layout::ImageResources {
                    frame_sizes: &self.frame_sizes,
                    root: &self.root,
                    dir: base_dir,
                    pointers: self.pointers,
                }),
            )?;
            let measured =
                measure_containers(&styled.dom, &styled.styles, &output.layout_dump.root);
            if measured == sizes {
                break;
            }
            sizes = measured;
            styled.styles = engine.compute_tree_with_env(&styled.dom, &env, &sizes);
        }
        Ok(())
    }

    /// 排版参数：排版视口与文档模式随文档，其余取渲染参数与矩阵轴。
    fn layout_config(
        &self,
        opts: &RenderOptions,
        viewport: [f64; 2],
        mode: QuirksMode,
    ) -> LayoutConfig {
        LayoutConfig {
            case_id: opts.case_id.clone(),
            variant: self.axes.id(opts),
            viewport_width: viewport[0],
            viewport_height: viewport[1],
            device_pixel_ratio: opts.device_pixel_ratio,
            scrollbar_theme: Default::default(),
            mode: mode.into(),
        }
    }

    /// 排版层叠好的文档；子框架按 `frames` 嵌入。
    fn layout_styled(
        &self,
        styled: &mut Styled,
        base_dir: &Path,
        opts: &RenderOptions,
        frames: &Frames<'_>,
    ) -> Result<(LayoutOutput, Scene, Vec<Page>), String> {
        let Styled {
            dom,
            styles,
            fonts: font_registry,
            mode,
            viewport,
            page_model,
        } = styled;
        let mode = *mode;
        // CSS Fonts 4 §5.2：按描述符选面并登记可变轴 / 合成实例，族栈改写为实例族。
        // 子文档有自己的注册表，在各自的样式上绑定。
        crate::fonts::font_match::bind_styles(styles, font_registry);
        let cfg = self.layout_config(opts, *viewport, mode);
        let (output, mut scene, pages) = {
            let registry = &*font_registry;
            let mut embed = |request: FrameRequest<'_>| {
                self.subframe(request, base_dir, opts, frames, registry)
            };
            layout_scene_paged(
                dom,
                styles,
                registry,
                &self.hyphenation,
                &cfg,
                self.raster,
                &mut embed,
                page_model.as_ref(),
                Some(crate::layout::ImageResources {
                    frame_sizes: &self.frame_sizes,
                    root: &self.root,
                    dir: base_dir,
                    pointers: self.pointers,
                }),
            )?
        };
        crate::style::generated::speech::attach(std::mem::take(&mut scene.speech), styles);
        for (key, font) in std::mem::take(&mut scene.foreign_fonts) {
            font_registry.adopt(&key, &font);
        }
        let mut output = output;
        if let Some(hits) = self.script_hits {
            hits.set(std::mem::take(&mut output.hit_map));
        }
        Ok((output, scene, pages))
    }

    /// 解析并绘制一个 iframe 的子文档；没有可渲染的文档时返回 `None`（内容盒保持透明）。
    fn subframe(
        &self,
        request: FrameRequest<'_>,
        base_dir: &Path,
        opts: &RenderOptions,
        frames: &Frames<'_>,
        registry: &FontRegistry,
    ) -> Result<Option<Subframe>, String> {
        let left = self.frames_left.get();
        if left == 0 {
            return Ok(None);
        }
        let (html, child_base, srcdoc, scripting, child_frames) = match frames {
            Frames::Given(list) => {
                let Some(Some(doc)) = list.get(request.ordinal) else {
                    return Ok(None);
                };
                (
                    doc.html.clone(),
                    doc.base_dir.clone(),
                    doc.srcdoc,
                    doc.scripting,
                    Frames::Given(&doc.children),
                )
            }
            Frames::Static { ancestors, sandbox } => {
                // 沙箱标志随嵌套继承；缺 allow-scripts 的文档按「脚本禁用」解析（noscript 生效）。
                let sandbox = crate::subframe::Sandbox::parse(request.sandbox).within(*sandbox);
                let source = frame_source(request.srcdoc, request.src, base_dir);
                if crate::subframe::lazy_load_deferred(request.loading, &source) {
                    return Ok(None);
                }
                let scripting = sandbox.scripts;
                match source {
                    FrameSource::Srcdoc(html) => (
                        html,
                        base_dir.to_path_buf(),
                        true,
                        scripting,
                        Frames::Static {
                            ancestors: ancestors.clone(),
                            sandbox,
                        },
                    ),
                    FrameSource::Blank => (
                        String::new(),
                        base_dir.to_path_buf(),
                        false,
                        scripting,
                        Frames::Static {
                            ancestors: ancestors.clone(),
                            sandbox,
                        },
                    ),
                    FrameSource::Data(html) => (
                        html,
                        base_dir.to_path_buf(),
                        false,
                        scripting,
                        Frames::Static {
                            ancestors: ancestors.clone(),
                            sandbox,
                        },
                    ),
                    FrameSource::File(path) => {
                        let Some(normalized) = self
                            .root
                            .key(&path, crate::local_resource::MAX_DOCUMENT_BYTES)
                        else {
                            return Ok(None);
                        };
                        if !crate::subframe::recursion_allowed(&normalized, ancestors) {
                            return Ok(None);
                        }
                        // 子框架文档同样限定在资源根之下（UNC、设备路径、根外与超限的文件不加载）。
                        let Some(bytes) = self.root.bytes(
                            crate::local_resource::ResourceKind::Frame,
                            &normalized,
                            crate::local_resource::MAX_DOCUMENT_BYTES,
                        ) else {
                            return Ok(None);
                        };
                        let html = String::from_utf8_lossy(
                            bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes),
                        )
                        .into_owned();
                        let mut chain = Vec::with_capacity(ancestors.len() + 1);
                        chain.push(normalized);
                        chain.extend(ancestors.iter().cloned());
                        (
                            html,
                            path.parent().unwrap_or(base_dir).to_path_buf(),
                            false,
                            scripting,
                            Frames::Static {
                                ancestors: chain,
                                sandbox,
                            },
                        )
                    }
                    FrameSource::Unavailable => return Ok(None),
                }
            }
        };
        self.frames_left.set(left - 1);
        let mut document = DomTree::parse_document_scripting(&html, scripting);
        if srcdoc {
            // HTML 解析算法：iframe srcdoc 文档始终是无怪异模式。
            document.mode = QuirksMode::NoQuirks;
        }
        let [width, height] = request.viewport;
        let child_opts = RenderOptions {
            viewport_width: width,
            viewport_height: height,
            ..opts.clone()
        };
        let (mut out, styled, scene) = self.layout_document(
            document,
            &child_base,
            &child_opts,
            &child_frames,
            registry.sharing_files(),
        )?;
        let fonts = styled.fonts;
        let frame = scene.frame(request.viewport, opts.device_pixel_ratio, &fonts)?;
        let faces = frame
            .fonts
            .iter()
            .map(|key| {
                fonts
                    .get(&key.family)
                    .cloned()
                    .ok_or_else(|| format!("子框架字体未注册 {}", key.family))
            })
            .collect::<Result<Vec<_>, _>>()?;
        // 旧显示列表按族键引用字体，嵌入时同样要换成父文档的键。
        let legacy = std::mem::take(&mut out.display_list.items);
        let mut legacy_fonts: Vec<(String, LoadedFont)> = Vec::new();
        for item in &legacy {
            if let DisplayItem::GlyphRun { font_family, .. } = item {
                if legacy_fonts.iter().all(|(family, _)| family != font_family) {
                    if let Some(font) = fonts.get(font_family) {
                        legacy_fonts.push((font_family.clone(), font.clone()));
                    }
                }
            }
        }
        // 静态文档只有通过资源根校验的本地文件才会扩充祖先路径。继承后的同源标志
        // 同时约束所有祖先。交互文档另由脚本宿主逐级核对当前导航版本和访问权限。
        let retain = match (frames, &child_frames) {
            (Frames::Given(_), _) => true,
            (
                Frames::Static { ancestors, .. },
                Frames::Static {
                    ancestors: child,
                    sandbox,
                },
            ) => self.keep_local_frames && sandbox.same_origin && child.len() > ancestors.len(),
            _ => false,
        };
        let input = retain.then_some(crate::export::EmbeddedDocument {
            ordinal: request.ordinal,
            dom: styled.dom,
            layout: out,
            styles: styled.styles,
        });
        Ok(Some(Subframe {
            input,
            placement: Default::default(),
            frame,
            fonts: faces,
            legacy,
            legacy_fonts,
        }))
    }
}
