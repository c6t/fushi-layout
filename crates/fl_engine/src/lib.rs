//! fushi-layout 排版核心，提供几何转储、兼容显示列表和版本化绘制帧。
//!
//! 流水线对齐 `docs/architecture.md`：
//! `HTML5 解析 (html5ever) → 样式级联与自定义属性 → 锁定字体加载与度量 → ICU4X 切分 / Bidi / HarfBuzz 整形 → 块与行内排版 → 显示列表 + L1 布局树 (fl-tree/2)`。

mod bitmap_glyph;
mod bitmap_scale;
mod bleed;
mod border_sides;
mod colr;
mod glyph_mask;
mod layers;
mod painter;
mod raster_cache;
mod text_update;
pub use raster_cache::RasterCache;
pub use text_update::TextUpdate;
#[cfg(all(windows, feature = "windows-skia"))]
mod skia_painter;
mod styled_stroke;
mod transform_raster;

pub mod akshara;
pub mod case_map;
pub mod counter_style;
pub mod css_math;
pub mod data_url;
pub mod display_list;
pub mod document_mode;
pub mod dom;
mod export;
pub use export::{EmbeddedDocument, ScrollPlan};
pub mod font_features;
pub mod fonts;
pub mod fragments;
pub mod frame;
pub mod glyph_metrics;
mod gradient_noise;
mod grapheme;
mod greek_upper_data;
pub mod hyphenation;
pub mod images;
mod incb_data;
mod inline_svg;
pub mod layout;
pub mod line_grid;
pub mod local_resource;
mod page_margins;
pub mod paged;
pub mod paint_hints;
pub mod pipeline;
pub mod pixel_snap;
mod rotated_surface;
pub mod ruby;
pub mod script_layout;
pub mod scroll_context;
pub mod style;
pub mod subframe;
pub mod text;
pub mod transform3d;
pub mod vertical_orientation;
#[cfg(all(windows, feature = "windows-skia"))]
mod windows_face;
pub mod woff;
pub mod writing_modes;

use std::fs;
use std::path::{Path, PathBuf};

use layout::LayoutOutput;
use style::MatrixInjection;

pub type Painter =
    fn(&crate::frame::Frame, &crate::fonts::FontRegistry) -> Result<tiny_skia::Pixmap, String>;

pub type FrameBuilder = fn(
    crate::dom::ParsedDocument,
    &Path,
    &RenderOptions,
    &pipeline::Axes<'_>,
    Option<&[Option<crate::subframe::SubframeDoc>]>,
) -> Result<
    (
        crate::layout::LayoutOutput,
        crate::fonts::FontRegistry,
        crate::frame::Frame,
    ),
    String,
>;

/// 命令行和宿主共用绘制端，返回匹配的帧生成与绘制函数。
pub fn select_painter(name: &str) -> Result<(FrameBuilder, Painter), String> {
    match name {
        "tiny-skia" => Ok((pipeline::render_parsed_file_frame, painter::draw)),
        #[cfg(all(windows, feature = "windows-skia"))]
        "windows-skia" => Ok((
            pipeline::render_parsed_file_frame_windows,
            skia_painter::draw,
        )),
        #[cfg(not(all(windows, feature = "windows-skia")))]
        "windows-skia" => Err("windows-skia 需要 Windows 和 --features windows-skia 构建".into()),
        _ => Err(format!(
            "未知绘制端 {name}，仅支持 tiny-skia 或 windows-skia"
        )),
    }
}

/// 用同一次排版的字体和图元生成可移植 CPU 位图，不重新解析或整形。
pub fn rasterize(
    frame: &frame::Frame,
    fonts: &fonts::FontRegistry,
) -> Result<tiny_skia::Pixmap, String> {
    painter::draw(frame, fonts)
}

/// 单次渲染的矩阵视口参数。
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub case_id: String,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_pixel_ratio: f64,
    pub font_size_px: f64,
    pub line_height: String,
    /// 矩阵基准字号 / 行高的注入方式（必须与生成参考答案的提取器一致）。
    pub matrix_injection: MatrixInjection,
    /// `hyphens: auto` 额外的断字词典目录（Chromium `hyphen-data` 格式 `hyph-<locale>.hyb`），
    /// 同名覆盖内置词典；`None` 时只用内置词典（见 `data/hyphenation/README.md`）。
    pub hyphen_data_dir: Option<PathBuf>,
    /// 本地资源根（[`local_resource`]）：子框架文档、`<link>` 样式表、`@import` 与 `@font-face` 本地字体
    /// 规范化后必须位于这个目录之下（且是普通文件、不超过字节上限，UNC 与设备路径一律拒绝），否则按
    /// 加载失败处理。`None` 时取顶层文档的基准目录（`render_html` 等的 `base_dir`、`render_file` 的
    /// 文件所在目录）。同一次渲染里的子框架文档共用顶层的资源根：子文档的基准目录变了，资源根不变。
    /// 宿主按内容的边界设置它，例如 EPUB 阅读器取解包后的书根目录、词典取词典资源目录。
    pub resource_root: Option<PathBuf>,
}

impl RenderOptions {
    /// 保留默认横排、浅色、原始缩放的调用方式。
    pub fn variant_id(&self) -> String {
        pipeline::Axes::default().id(self)
    }
}

/// 渲染 HTML 字符串，返回显示列表与 `fl-tree/2` 布局转储。
pub fn render_html(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
) -> Result<LayoutOutput, String> {
    pipeline::render(html, base_dir, opts, &pipeline::Axes::default()).map(|(output, _)| output)
}

/// 渲染 HTML 字符串并指定文档级默认语种回退（供无 `lang` 属性的词典词条或卡面激活 `locl` 等语种排版规则）。
///
/// 以加法方式暴露，不改动 [`RenderOptions`]；文档节点自身显式声明的 `lang` 属性仍优先于 `default_lang`。
pub fn render_html_with_lang(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
    default_lang: Option<&str>,
) -> Result<LayoutOutput, String> {
    let mut parsed = dom::DomTree::parse_document(html);
    parsed.dom.set_default_lang(default_lang);
    pipeline::render_parsed_dom(parsed, base_dir, opts, &pipeline::Axes::default())
        .map(|(output, _)| output)
}

/// 原生分页渲染：返回与 [`render_html`] 相同格式的显示列表与布局树，外加各页的页盒与页面区域。
///
/// **新增 API，需 Maintainer 评审**（docs/pagination.md「页盒（分页上下文）」）。以加法方式新增，
/// 不改动 [`RenderOptions`]：其视口尺寸在这里是 `@page { size: auto }` 时的页盒尺寸，
/// `@page` 的 `size` 与 `margin` 决定页盒与页面区域，排版视口是页面区域。
pub fn render_html_paged(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
    page: &paged::PageOptions,
) -> Result<paged::PagedOutput, String> {
    pipeline::render_paged(html, base_dir, opts, &pipeline::Axes::default(), page)
}

/// 从本地 HTML 文件渲染。主文档的文件 URL 计入子框架自引用判定的祖先链（见 [`pipeline::render_parsed_file`]）。
pub fn render_file(html_path: &Path, opts: &RenderOptions) -> Result<LayoutOutput, String> {
    let html = fs::read_to_string(html_path)
        .map_err(|e| format!("读不到 HTML 文件 {}：{e}", html_path.display()))?;
    pipeline::render_parsed_file(
        dom::DomTree::parse_document(&html),
        html_path,
        opts,
        &pipeline::Axes::default(),
    )
    .map(|(output, _)| output)
}
