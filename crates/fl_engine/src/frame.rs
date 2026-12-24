//! fl-display/2：与对照树独立的绘制协议。字体按文件摘要和 face index 寻址，
//! 字体匹配得到的可变轴坐标与合成粗体随字体条目给出；`box` 与 `glyph_run` 可带可选的
//! 光栅流水线源色 `source`（缺省时不写出，旧帧逐字节兼容）。
//! 第 2 版对第 1 版只做加法（含按源矩形与插值质量绘制的 `image_rect` 和平铺的
//! `image_pattern`），第 1 版的帧仍可原样绘制（见 [`ACCEPTED_SCHEMAS`]）。
use crate::{
    display_list::{DisplayItem, PositionedGlyph},
    dom::NodeId,
    fonts::{FontRegistry, LoadedFont},
    fragments::Rect,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// 预栅格化的阴影和渐变共用同一套圆角轮廓与设备分块。
#[cfg(all(windows, feature = "windows-skia"))]
use crate::fragments::Rect as Bounds;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "skia_contour.rs"]
pub(crate) mod skia_contour;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "skia_tiles.rs"]
pub(crate) mod tiles;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "windows_marks.rs"]
mod windows_marks;
// push_shadow 图层的出栈合成。两个绘制端共用同一份整数实现，结果全平台逐字节一致。
#[path = "drop_shadow.rs"]
pub mod drop_shadow;
// 子文档帧按仿射嵌入父帧（平移、缩放、镜像、旋转、斜切），并把子文档的旧显示列表并入。
#[path = "subframe_paint.rs"]
mod subframe_paint;
pub(crate) use subframe_paint::mirror_corners;
// 仿射下命令几何的映射公式，绘制端的轴对齐空间与子帧嵌入共用。
pub use subframe_paint::affine;

// 非实线边框按 Blink BoxBorderPainter 展开：直边的点线、虚线、双线、groove / ridge 落成填充，
// 圆角与斜接用 fl-display/2 的多边形裁剪、圆角外裁剪和描边命令。
#[path = "border_line.rs"]
pub(crate) mod border_line;
pub use border_line::{BorderEdge, BorderLine};
#[path = "border_complex.rs"]
mod border_complex;
#[path = "border_measure.rs"]
mod border_measure;

// push_effect 图层：filter / backdrop-filter / mix-blend-mode，两个绘制端共用滤镜运算。
#[path = "effect.rs"]
pub mod effect;
pub use effect::{BlendMode, FilterOp};

/// fl-display/2 新增 `push_shadow`（文字投影图层）、`push_path`（路径裁剪图层，可选非抗锯齿）、
/// `push_outside`（圆角矩形外裁剪图层）、`stroke`（圆角矩形描边）、`push_transform`（变换分组，
/// 可选合成层标记）、`push_effect`（滤镜、背景滤镜与混合模式图层）与 `glyph_stroke`
/// （`-webkit-text-stroke` 字形描边），以及 `push` 裁剪的可选仿射，迁移说明见 docs/display.md。
pub const SCHEMA: &str = "fl-display/2";
/// 绘制端接受的协议版本。第 2 版只新增命令，第 1 版的帧语义不变。
pub const ACCEPTED_SCHEMAS: [&str; 2] = ["fl-display/1", SCHEMA];

/// 图片插值质量，对应 `image-rendering` 的计算值与 Blink `InterpolationQuality`：
/// `auto` 在桌面平台为 kInterpolationHigh（Android 为 Low），`-webkit-optimize-contrast`
/// 为 Low，`pixelated` 为 None。绘制端再按 cc 的解码缓存规则换算为实际采样方式，
/// 见 `images::sampling::plan`。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    #[default]
    Default,
    Low,
    None,
}

impl Interpolation {
    pub fn is_default(&self) -> bool {
        *self == Self::Default
    }
}
pub type Radii = [[f64; 2]; 4];
pub type Linear = [f64; 4];
pub(crate) const IDENTITY: Linear = [1., 0., 0., 1.];
pub(crate) const SIDEWAYS: Linear = [0., 1., -1., 0.];

/// serde 用：缺省值 `false` 不写入帧，保持旧帧逐字节不变。
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Frame {
    pub schema: String,
    pub viewport: [f64; 2],
    pub dpr: f64,
    pub fonts: Vec<FontKey>,
    pub images: Vec<String>,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FontKey {
    pub family: String,
    pub sha256: String,
    pub face_index: u32,
    /// fl-display/2：可变字体实例的设计坐标，按轴去重、保持首次出现顺序。
    /// 为空时由绘制端按 `glyph_run.font_weight` 设 `wght`（fl-display/1 行为）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variations: Vec<FontVariation>,
    /// fl-display/2：合成粗体（Skia `SkFont::setEmbolden`）。前进量不变，轮廓按
    /// `font_match::fake_bold_scale` 描边加粗。合成斜体已并入 `glyph_run.linear`。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synthetic_bold: bool,
}

/// 单个变体轴的设计坐标（OpenType `fvar` 单位）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FontVariation {
    /// 四字符轴标签，如 `wght`。
    pub tag: String,
    pub value: f32,
}

impl FontVariation {
    /// 轴标签的四个字节；标签不是四个 ASCII 字符时返回 `None`。
    pub fn tag_bytes(&self) -> Option<[u8; 4]> {
        let bytes = self.tag.as_bytes();
        (bytes.len() == 4).then(|| [bytes[0], bytes[1], bytes[2], bytes[3]])
    }
}

impl FontKey {
    fn digest(font: &LoadedFont) -> String {
        font.frame_digest()
    }
    pub fn verify(&self, font: &LoadedFont) -> bool {
        self.face_index == font.face_index && self.sha256 == Self::digest(font)
    }
}

/// 二维仿射 `[a, b, c, d, e, f]`，与 CSS `matrix()` 同序：`x' = a*x + c*y + e`，`y' = b*x + d*y + f`（CSS px）。
pub type Affine = [f64; 6];
pub(crate) const AFFINE_IDENTITY: Affine = [1., 0., 0., 1., 0., 0.];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Clip {
    pub rect: Rect,
    pub radii: Radii,
    /// 裁剪圆角矩形所在的局部坐标到视口坐标的仿射（祖先带旋转、斜切等非轴对齐变换时）。
    /// 缺省即 `rect` 已在视口坐标；序列化时省略，不带变换的帧与之前逐字节相同。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<Affine>,
}

/// 单个投影。偏移与模糊半径为 CSS px；绘制端按 Blink `BlurRadiusToStdDev`
/// 取标准差 σ = blur / 2，再与偏移一起乘 DPR 映射到设备像素。颜色为直通 RGBA8。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct DropShadow {
    pub offset: [f64; 2],
    pub blur: f64,
    pub color: [u8; 4],
}

/// 路径裁剪的填充规则（CSS `<fill-rule>`）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FillRule {
    Nonzero,
    Evenodd,
}

/// 路径动词。坐标是视口中的绝对 CSS px；圆弧已由引擎展开为三次曲线。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(tag = "verb", rename_all = "snake_case")]
pub enum PathVerb {
    Move { to: [f64; 2] },
    Line { to: [f64; 2] },
    Quad { ctrl: [f64; 2], to: [f64; 2] },
    Cubic { ctrl: [[f64; 2]; 2], to: [f64; 2] },
    Close,
}

/// fl-display/2 背景 `box` 的可选字段 `bleed`：Blink `BoxDecorationData::ComputeBleedAvoidance`
/// 在 frame 端求出的渗色规避方式（`kBackgroundBleedNone` 时省略该字段）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum BoxBleed {
    /// `kBackgroundBleedShrinkBackground`：背景按边框各边 `UsedWidth`（`widths`，上、右、下、左，
    /// CSS px，与同一盒边框命令的宽度相同）乘 `fraction` 内缩后再画（实线等为 1/2，有双线边为
    /// 1/6，`BackgroundContouredRectAdjustedForBleedAvoidance`）。
    ShrinkBackground { widths: [f64; 4], fraction: f64 },
    /// `kBackgroundBleedClipLayer`：按背景圆角矩形（吸附后的外框）抗锯齿裁剪并开透明图层，
    /// 背景改画直角矩形；紧随其后的 `commands` 条命令（背景图、内阴影与边框）画在同一图层里，
    /// 其中同色实线边框的快速路径改画内框的反向填充、复杂路径不再裁外框；图层在这些命令之后以
    /// 透明度 1 按同一裁剪回写。
    ClipLayer { commands: usize },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Push {
        opacity: f64,
        clip: Option<Clip>,
        /// cc `PaintOpBuffer::PlaybackFoldingIterator` 的单次绘制折叠（fl-display/2 加法字段，缺省
        /// `false`、为 `false` 时不写出）：本层没有裁剪，层内恰好是一条在 Blink 里录成单个绘制
        /// op 的 `box`，随即 `pop`。绘制端不建图层，把 `opacity` 并进这条盒的颜色
        /// （`ScopedRasterFlags`：`setAlphaf(getAlphaf() · opacity)`）。
        #[serde(default, skip_serializing_if = "is_false")]
        fold: bool,
        /// 裁剪矩形经过了 frame 端的变换映射（缩放平移直接改写坐标，或子帧的非平移仿射），
        /// 不在 Blink 的局部像素网格上，绘制端不做像素吸附（缺省 `false`、为 `false` 时不写出）。
        #[serde(default, skip_serializing_if = "is_false")]
        transformed: bool,
    },
    Pop,
    /// 新透明图层（fl-display/2）。出栈时按 Blink 文字投影的合并滤镜合成：
    /// 自列表末尾向前逐个画投影，最后覆盖图层本身，再整体覆盖到父层。
    PushShadow {
        shadows: Vec<DropShadow>,
    },
    /// 新透明图层（fl-display/2）。出栈时以路径蒙版裁剪，再覆盖到父层。
    /// `antialias` 为 false 时蒙版按像素中心取舍、不抗锯齿（边框斜接的 Blink `ClipQuad`
    /// 硬斜接用）；缺省为 true，序列化时省略。
    PushPath {
        fill_rule: FillRule,
        path: Vec<PathVerb>,
        #[serde(
            default = "antialias_default",
            skip_serializing_if = "is_antialias_default"
        )]
        antialias: bool,
    },
    /// 变换分组（fl-display/2）：`matrix` 是 3×3 射影矩阵，行主序，作用于 CSS px 坐标的列向量
    /// `(x, y, 1)`，结果点为 `(X/W, Y/W)`。末行为 `(0, 0, 1)` 时就是 2D 仿射，
    /// 与 `Clip::transform` 的 `[a, b, c, d, e, f]` 对应 `[a, c, e, b, d, f, 0, 0, 1]`。
    /// 3D 变换已按 Blink 的展平规则投影到 z = 0 平面，透视时末行非零。
    /// 分组内所有命令（含裁剪矩形）的坐标都在分组的局部坐标系中；与 `push` 共用 `pop` 出栈，
    /// 本身不建立透明图层。
    ///
    /// `layer`（fl-display/2 加法字段，缺省 `false`，为 `false` 时不序列化）：Blink 给这个元素
    /// 建立了独立合成层（3D 变换函数、3D 场景叶子、带 3D 后代的 `perspective` / `preserve-3d`
    /// 容器）。合成层先在局部坐标按 cc 的栅格比例栅格化，再由合成器按矩阵双线性采样合成；
    /// 其余分组把矩阵直接作用在路径、字形和图片上做矢量绘制。射影矩阵（末行非
    /// `(0, 0, 1)`）总按合成层处理。
    PushTransform {
        matrix: [f64; 9],
        #[serde(default, skip_serializing_if = "is_false")]
        layer: bool,
    },
    /// 新透明图层（fl-display/2）。入栈时若 `backdrop` 非空，先读取父层当前像素中
    /// `clip` 外包的区域，按镜像延拓运行背景滤镜，再以 `clip` 的圆角矩形裁剪画入本层底部。
    /// 出栈时对整层依次运行 `filter`，乘 `opacity`，再按 `blend` 合成到父层。
    PushEffect {
        opacity: f64,
        blend: BlendMode,
        filter: Vec<FilterOp>,
        backdrop: Vec<FilterOp>,
        clip: Option<Clip>,
    },
    Box {
        rect: Rect,
        radii: Radii,
        widths: Option<[f64; 4]>,
        color: [u8; 4],
        /// 背景的渗色规避（见 [`BoxBleed`]），只出现在 `widths` 为空的背景盒上；缺省为
        /// `kBackgroundBleedNone`，省略时不写出。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bleed: Option<BoxBleed>,
        /// 盒的几何经过了 frame 端的变换映射，绘制端不按 Blink `ToPixelSnappedRect` 吸附
        /// （缺省 `false`、为 `false` 时不写出）。
        #[serde(default, skip_serializing_if = "is_false")]
        transformed: bool,
        /// Chrome 在这里走 Skia 光栅流水线（颜色越出 [0, 1]）时交给 Skia 的直通浮点色，
        /// 绘制端按它先预乘再量化；走旧式绘制器时省略，按 `color` 绘制。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<[f32; 4]>,
    },
    Image {
        resource: usize,
        rect: Rect,
    },
    /// 新透明图层，`pop` 时只保留圆角矩形之外的部分（抗锯齿），对应 Skia `ClipOp::kDifference`。
    PushOutside {
        clip: Clip,
    },
    /// 沿圆角矩形轮廓描边。路径与 Skia `SkPath::addRRect(rrect, kCW, 0)` 相同：从左上角圆弧
    /// 之后的上沿起点出发顺时针一周并闭合，每个角是权重 √2/2 的圆锥。`width` 为线宽；
    /// `dash` 为从起点、相位 0 开始的一对实段与空段长度，缺省时画整条；`round_cap` 为圆头端点
    /// （零长度实段画成直径等于线宽的圆点），否则为平头。长度均为 CSS px。
    Stroke {
        rect: Rect,
        radii: Radii,
        width: f64,
        color: [u8; 4],
        dash: Option<[f64; 2]>,
        round_cap: bool,
        /// 同 `Box::source`（边框的点线、虚线）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<[f32; 4]>,
    },
    /// fl-display/2：把图片的 `source` 部分（图片自然坐标，缺省为整幅）绘制到 `rect`。
    /// 对应 Skia `drawImageRect` 的快速源矩形约束：不做抗锯齿，像素中心落在 `rect` 内才绘制。
    ImageRect {
        resource: usize,
        rect: Rect,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<Rect>,
        #[serde(default, skip_serializing_if = "Interpolation::is_default")]
        interpolation: Interpolation,
    },
    /// fl-display/2：以 `tile` 为一个图块（位置决定平铺相位）在两个方向重复，图块之间
    /// 留出 `gap`，结果裁剪到 `area`。`source` 先从图片中截出子图，再整块平铺。
    ImagePattern {
        resource: usize,
        area: Rect,
        tile: Rect,
        #[serde(default, skip_serializing_if = "is_zero_gap")]
        gap: [f64; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<Rect>,
        #[serde(default, skip_serializing_if = "Interpolation::is_default")]
        interpolation: Interpolation,
    },
    // 每个字形的原点已在视口坐标系中；线性变换只作用于相对原点的字形轮廓。
    GlyphRun {
        font: usize,
        font_size: f64,
        font_weight: u16,
        color: [u8; 4],
        linear: Linear,
        glyphs: Vec<PositionedGlyph>,
        /// 同 `Box::source`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<[f32; 4]>,
    },
    /// 字形轮廓描边（`-webkit-text-stroke`），紧跟在同一组字形的 `glyph_run` 之后绘制。
    /// 字段与 `glyph_run` 相同；`width` 为 CSS px 笔宽，轮廓两侧各占一半，
    /// 尖角连接（斜接上限 4）、平头端点，随 `linear` 一起变换。
    GlyphStroke {
        font: usize,
        font_size: f64,
        font_weight: u16,
        color: [u8; 4],
        width: f64,
        linear: Linear,
        glyphs: Vec<PositionedGlyph>,
        /// 同 `Box::source`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<[f32; 4]>,
    },
}

/// 竖排装饰线的矢量图样（虚线、圆点、波浪线）。资源与矩形在排版时生成，
/// 物化时只按首个兼容矩形的最终位移平移，覆盖其后 `count` 个兼容矩形。
#[derive(Clone)]
pub(crate) struct VerticalPath {
    pub uri: String,
    pub rect: Rect,
    pub anchor: [f64; 2],
    pub count: usize,
}

fn antialias_default() -> bool {
    true
}

fn is_antialias_default(antialias: &bool) -> bool {
    *antialias
}

fn is_zero_gap(gap: &[f64; 2]) -> bool {
    *gap == [0.; 2]
}

type RasterResult = Result<Option<(Rect, tiny_skia::Pixmap)>, String>;
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum RasterMode {
    #[default]
    Portable,
    #[cfg(all(windows, feature = "windows-skia"))]
    Windows,
}
type RasterTask = Box<dyn FnOnce(f64, [f64; 2], RasterMode) -> RasterResult>;

// 旧的显示列表与新命令由同一次布局产生，旧调用方无需反序列化新格式。
#[derive(Default)]
pub(crate) struct Scene {
    /// 生成内容的朗读片段。终排后移交宿主，不属于绘制命令。
    pub(crate) speech: crate::style::generated::speech::Map,
    /// 不随视口平移的纯色画布前缀。只用于宿主保留的未分层帧，不进入帧协议。
    pub(crate) canvas_prefix: usize,
    pub(crate) mode: RasterMode,
    #[cfg(all(windows, feature = "windows-skia"))]
    pub(crate) isolate_scroll: bool,
    // 只保存到命令物化为止，不改变帧格式或跨端坐标。
    #[cfg(all(windows, feature = "windows-skia"))]
    vertical_marks: Vec<(usize, [f64; 2])>,
    pub legacy: Vec<DisplayItem>,
    pub commands: Vec<Command>,
    pub images: Vec<String>,
    dpr: f64,
    families: Vec<String>,
    rasters: Vec<(usize, RasterTask)>,
    /// 子文档帧引用、本文档注册表里没有的字体（帧内键, 字体）。排版结束后由流水线并入注册表。
    pub(crate) foreign_fonts: Vec<(String, LoadedFont)>,
    /// 实际绘制了盒的元素，按绘制顺序（供命中测试确定上下层）。不进入帧。
    pub(crate) paint_order: Vec<NodeId>,
}
/// 边框外框与各边宽度按 CSS 像素吸附：外沿与内沿各自对齐，宽度取两者之差。
/// 变换已作用在局部 CSS 像素网格上，不能将映射后的半像素边缘再次取整。
fn snapped_border(rect: Rect, widths: [f64; 4], transformed: bool) -> (Rect, [f64; 4]) {
    let snap = |r| if transformed { r } else { snapped(r, 1.) };
    let [t, r, b, l] = widths;
    let inner = snap(Rect {
        x: rect.x + l,
        y: rect.y + t,
        width: rect.width - l - r,
        height: rect.height - t - b,
    });
    let rect = snap(rect);
    let widths = [
        inner.y - rect.y,
        rect.x + rect.width - inner.x - inner.width,
        rect.y + rect.height - inner.y - inner.height,
        inner.x - rect.x,
    ];
    (rect, widths)
}

/// 分别对齐四条边，避免相邻盒出现缝隙。CSS 盒先对齐到 CSS 像素，
/// 已经变换的盒保留映射后的精度，装饰线保留独立笔划坐标。
pub(crate) fn snapped(rect: Rect, scale: f64) -> Rect {
    let snap = |v: f64| (v * scale + 0.5).floor() / scale;
    let x = snap(rect.x);
    let y = snap(rect.y);
    Rect {
        x,
        y,
        width: snap(rect.x + rect.width) - x,
        height: snap(rect.y + rect.height) - y,
    }
}

fn mix_border(a: [u8; 4], b: [u8; 4], coverage: f64) -> [u8; 4] {
    let alpha_a = f64::from(a[3]) * (1. - coverage);
    let alpha_b = f64::from(b[3]) * coverage;
    let alpha = alpha_a + alpha_b;
    if alpha <= 0. {
        return [0; 4];
    }
    let mut color = [0; 4];
    for i in 0..3 {
        color[i] = ((alpha_a * f64::from(a[i]) + alpha_b * f64::from(b[i])) / alpha) as u8;
    }
    color[3] = alpha.round() as u8;
    color
}

impl Scene {
    #[cfg(all(windows, feature = "windows-skia"))]
    pub fn can_composite_scroll(&self, opaque: bool) -> bool {
        opaque || self.dpr >= 1.5
    }

    /// 本帧的设备像素比，供按 DPR 选图与设备像素对齐使用。
    pub(crate) fn dpr(&self) -> f64 {
        self.dpr
    }

    pub fn new(dpr: f64, mode: RasterMode) -> Self {
        Self {
            dpr,
            mode,
            ..Self::default()
        }
    }

    /// 命令表当前长度（记下背景盒的下标，供 [`Scene::set_background_bleed`] 回填）。
    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    /// 给 `index` 处的背景盒写入 `BoxDecorationData::ComputeBleedAvoidance` 的结果。
    /// `rect` / `widths` 与随后的 [`Scene::border_item`] 相同（内缩按边框命令的吸附宽度）；
    /// ClipLayer 包住背景之后到当前为止的全部命令（背景图、内阴影与边框），延迟栅格资源插入后
    /// 在 `materialize` 里重算命令数。
    pub fn set_background_bleed(
        &mut self,
        index: usize,
        avoidance: crate::paint_hints::BleedAvoidance,
        rect: Rect,
        widths: [f64; 4],
        transformed: bool,
    ) {
        use crate::paint_hints::BleedAvoidance;
        let value = match avoidance {
            BleedAvoidance::None => return,
            BleedAvoidance::ShrinkBackground { fraction } => BoxBleed::ShrinkBackground {
                widths: snapped_border(rect, widths, transformed).1,
                fraction,
            },
            BleedAvoidance::ClipLayer => {
                let commands = self.commands.len().saturating_sub(index + 1);
                if commands == 0 {
                    return;
                }
                BoxBleed::ClipLayer { commands }
            }
        };
        if let Some(Command::Box {
            widths: None,
            bleed,
            ..
        }) = self.commands.get_mut(index)
        {
            *bleed = Some(value);
        }
    }

    /// 把 `start` 之后录下的盒与裁剪标成「已经过 frame 端的变换映射」（fl-display/2 的
    /// `transformed`）：绘制端不再按 Blink 的局部像素网格吸附。
    pub fn mark_transformed(&mut self, start: usize) {
        for command in self.commands.iter_mut().skip(start) {
            match command {
                Command::Box { transformed, .. } => *transformed = true,
                Command::Push {
                    transformed,
                    clip: Some(_),
                    ..
                } => *transformed = true,
                _ => {}
            }
        }
    }

    /// 把另一次排版的场景接在后面，并裁剪到 `clip`（原生分页逐段重排后拼接，见
    /// `layout/page_reflow.rs`）。字体与图片资源按名字重新编号，延迟栅格任务与竖排着重号的
    /// 命令序号整体后移。旧协议没有裁剪指令，旧显示列表只保留 `keep` 选中的项。
    /// 只用已有的 Push / Pop 指令，显示列表协议不变。
    pub(crate) fn append_clipped(
        &mut self,
        mut other: Scene,
        clip: Clip,
        keep: impl Fn(&DisplayItem) -> bool,
    ) {
        #[cfg(all(windows, feature = "windows-skia"))]
        let (isolate_scroll, vertical_marks) = (
            other.isolate_scroll,
            std::mem::take(&mut other.vertical_marks),
        );
        let legacy = std::mem::take(&mut other.legacy);
        let mut commands = std::mem::take(&mut other.commands);
        let images = std::mem::take(&mut other.images);
        let families = std::mem::take(&mut other.families);
        let rasters = std::mem::take(&mut other.rasters);
        let foreign_fonts = std::mem::take(&mut other.foreign_fonts);
        let prefix = other.canvas_prefix.min(commands.len());
        if prefix > 0 {
            let backdrop: Vec<Command> = commands.drain(..prefix).collect();
            if self.commands.is_empty() {
                self.canvas_prefix = backdrop.len();
                self.commands.extend(backdrop);
            }
        }
        for (key, font) in foreign_fonts {
            if !self.foreign_fonts.iter().any(|(k, _)| k == &key) {
                self.foreign_fonts.push((key, font));
            }
        }
        self.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(clip),
            fold: false,
            transformed: false,
        });
        let base = self.commands.len();
        let remap_font = |dst: &mut Vec<String>, src: &[String], font: &mut usize| {
            let family = &src[*font];
            *font = dst.iter().position(|f| f == family).unwrap_or_else(|| {
                dst.push(family.clone());
                dst.len() - 1
            });
        };
        let remap_image = |dst: &mut Vec<String>, src: &[String], resource: &mut usize| {
            let uri = &src[*resource];
            *resource = dst.iter().position(|s| s == uri).unwrap_or_else(|| {
                dst.push(uri.clone());
                dst.len() - 1
            });
        };
        for mut command in commands {
            match &mut command {
                Command::GlyphRun { font, .. } | Command::GlyphStroke { font, .. } => {
                    remap_font(&mut self.families, &families, font);
                }
                Command::Image { resource, .. }
                | Command::ImageRect { resource, .. }
                | Command::ImagePattern { resource, .. } => {
                    remap_image(&mut self.images, &images, resource);
                }
                _ => {}
            }
            self.commands.push(command);
        }
        self.rasters.extend(
            rasters
                .into_iter()
                .map(|(index, task)| (index.saturating_sub(prefix) + base, task)),
        );
        #[cfg(all(windows, feature = "windows-skia"))]
        {
            self.vertical_marks.extend(
                vertical_marks
                    .into_iter()
                    .map(|(index, center)| (index.saturating_sub(prefix) + base, center)),
            );
            self.isolate_scroll |= isolate_scroll;
        }
        self.commands.push(Command::Pop);
        self.legacy.extend(legacy.into_iter().filter(keep));
    }

    pub fn background_item(&mut self, rect: Rect, radii: Radii, color: [u8; 4], transformed: bool) {
        self.background_item_source(rect, radii, color, None, transformed);
    }

    /// 给 `start` 之后录下、尚无源色的盒与描边补上光栅流水线源色：颜色等于表中某个量化色时
    /// 取对应的源色（见 docs/display.md「光栅流水线源色」）。边框按 Blink 展开成多条盒、分色带与
    /// 点线描边，这些图元都用同一条边的颜色，Chrome 对它们一样按 `SkPaint` 的浮点色选绘制器；
    /// 量化色只在本元素这一步的作用域内对应源色，不会误配别的元素。
    pub(crate) fn fill_paint_sources(&mut self, start: usize, table: &[([u8; 4], [f32; 4])]) {
        if table.is_empty() {
            return;
        }
        let lookup = |color: &[u8; 4]| table.iter().find(|(c, _)| c == color).map(|(_, s)| *s);
        for command in self.commands.iter_mut().skip(start) {
            match command {
                Command::Box { color, source, .. } | Command::Stroke { color, source, .. }
                    if source.is_none() =>
                {
                    *source = lookup(color);
                }
                _ => {}
            }
        }
    }

    /// 同 [`Scene::background_item`]，并附上光栅流水线源色（`source`，见 docs/display.md）。
    pub(crate) fn background_item_source(
        &mut self,
        rect: Rect,
        radii: Radii,
        color: [u8; 4],
        source: Option<[f32; 4]>,
        transformed: bool,
    ) {
        let rect = if transformed { rect } else { snapped(rect, 1.) };
        self.box_item(rect, radii, None, color);
        if let (Some(source), Some(Command::Box { source: slot, .. })) =
            (source, self.commands.last_mut())
        {
            *slot = Some(source);
        }
    }

    /// 同色边框保持一条命令。分色时只细分相邻边交界处，避免半透明角被画两遍。
    /// 含点线、虚线、双线、groove、ridge 的边框先交给 border_line 按 Blink 的画法展开；
    /// 只剩实线 / inset / outset 时按各边明暗后的颜色走实线路径。
    pub fn border_item(
        &mut self,
        rect: Rect,
        radii: Radii,
        widths: [f64; 4],
        edges: [BorderEdge; 4],
        transformed: bool,
    ) {
        let (rect, widths) = snapped_border(rect, widths, transformed);
        let Some(first) = widths.iter().position(|w| *w > 0.) else {
            return;
        };
        let Some(colors) = self.styled_border(rect, radii, widths, edges) else {
            return;
        };
        if (0..4).all(|i| widths[i] <= 0. || colors[i] == colors[first]) {
            self.box_item(rect, radii, Some(widths), colors[first]);
            return;
        }

        let [t, r, b, l] = widths;
        let Rect {
            x,
            y,
            width: w,
            height: h,
        } = rect;
        // 圆角需要保留完整的内外曲线。按边带裁剪同一条环形路径，四个带互不重叠。
        // Windows 原生绘制端的直角多色边框也走这条路，由 skia_border 按 Blink 逐边画斜接。
        // 与 skia_border::Ring::from_commands 的识别条件一致；不满足时仍走下面的分色带。
        let native = self.native_border_joins() && w > l + r && h > t + b;
        if radii != [[0.; 2]; 4] || native {
            let bands = [
                [x, y, w, t],
                [x + w - r, y + t, r, h - t - b],
                [x, y + h - b, w, b],
                [x, y + t, l, h - t - b],
            ];
            for (i, [x, y, width, height]) in bands.into_iter().enumerate() {
                // 直角原生路径要四条带齐全，skia_border 才能识别整圈边框并按边画斜接。
                if (width <= 0. || height <= 0. || colors[i][3] == 0) && radii != [[0.; 2]; 4] {
                    continue;
                }
                let band = Rect {
                    x,
                    y,
                    width,
                    height,
                };
                self.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: band,
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
                self.commands.push(Command::Box {
                    rect,
                    radii,
                    widths: Some(widths),
                    color: colors[i],
                    bleed: None,
                    transformed: false,
                    source: None,
                });
                self.commands.push(Command::Pop);
                self.legacy.push(DisplayItem::FillRect {
                    rect: band,
                    color: colors[i],
                });
            }
            return;
        }

        let bands = [
            [x + l, y, w - l - r, t],
            [x + w - r, y + t, r, h - t - b],
            [x + l, y + h - b, w - l - r, b],
            [x, y + t, l, h - t - b],
        ];
        for (bounds, color) in bands.into_iter().zip(colors) {
            self.band(bounds, color);
        }
        let [top, right, bottom, left] = colors;
        for (corner, a, c) in [
            ([x, y, l, t], top, left),
            ([x + w, y, -r, t], top, right),
            ([x + w, y + h, -r, -b], bottom, right),
            ([x, y + h, l, -b], bottom, left),
        ] {
            self.join(corner, a, c);
        }
    }

    /// Windows 原生绘制端用 Skia 按 Blink 的边多边形裁剪画斜接（skia_border）。
    #[cfg(all(windows, feature = "windows-skia"))]
    fn native_border_joins(&self) -> bool {
        matches!(self.mode, RasterMode::Windows)
    }

    #[cfg(not(all(windows, feature = "windows-skia")))]
    fn native_border_joins(&self) -> bool {
        false
    }

    fn band(&mut self, [x, y, width, height]: [f64; 4], color: [u8; 4]) {
        if width > 0. && height > 0. && color[3] != 0 {
            self.box_item(
                Rect {
                    x,
                    y,
                    width,
                    height,
                },
                [[0.; 2]; 4],
                None,
                color,
            );
        }
    }

    /// 把外角到内角的分色线转换为横向色带。先把端点对齐到设备像素，
    /// 再按分色线在像素中的覆盖面积混合两边的预乘色。超大边框限制分段数。
    fn join(&mut self, [x, y, w, h]: [f64; 4], top: [u8; 4], side: [u8; 4]) {
        let dpr = self.dpr;
        let px = |v: f64| (v * dpr).round();
        let (x0, y0) = (px(x), px(y));
        let (dx, dy) = (px(x + w) - x0, px(y + h) - y0);
        if dx == 0. || dy == 0. || !dx.is_finite() || !dy.is_finite() {
            return;
        }
        if top == side {
            self.band([x.min(x + w), y.min(y + h), w.abs(), h.abs()], top);
            return;
        }
        let (nx, ny) = (dx.abs().min(64.), dy.abs().min(64.));
        let mut strip = |j: f64, s: f64, e: f64, color: [u8; 4]| {
            let (x1, x2) = (x0 + dx * s / nx, x0 + dx * e / nx);
            let (y1, y2) = (y0 + dy * j / ny, y0 + dy * (j + 1.) / ny);
            self.band(
                [
                    x1.min(x2) / dpr,
                    y1.min(y2) / dpr,
                    (x2 - x1).abs() / dpr,
                    (y2 - y1).abs() / dpr,
                ],
                color,
            );
        };
        for j in 0..ny as usize {
            let j = j as f64;
            let (start, end) = (nx * j / ny, nx * (j + 1.) / ny);
            strip(j, 0., start.floor(), side);
            for i in start.floor() as usize..end.ceil() as usize {
                let i = i as f64;
                // 线段 x 从 start 到 end，像素列 [i,i+1] 上对 clamp(x-i,0,1) 积分。
                let integrate = |x: f64| {
                    let t = (x - i).max(0.);
                    if t < 1. {
                        t * t / 2.
                    } else {
                        t - 0.5
                    }
                };
                let f = (integrate(end) - integrate(start)) / (end - start);
                strip(j, i, i + 1., mix_border(top, side, f));
            }
            strip(j, end.ceil(), nx, top);
        }
    }

    pub fn box_item(&mut self, rect: Rect, radii: Radii, widths: Option<[f64; 4]>, color: [u8; 4]) {
        self.commands.push(Command::Box {
            rect,
            radii,
            widths,
            color,
            bleed: None,
            transformed: false,
            source: None,
        });
        self.legacy.push(match widths {
            None => DisplayItem::FillRect { rect, color },
            Some(widths) => DisplayItem::BorderRect {
                rect,
                widths,
                color,
            },
        });
    }
    /// 仅在请求 fl-display 帧时生成栅格资源。此处记录命令插入点，纯几何与旧列表不编码 PNG。
    pub fn raster_with_mode<F>(&mut self, task: F)
    where
        F: FnOnce(f64, [f64; 2], RasterMode) -> RasterResult + 'static,
    {
        self.rasters.push((self.commands.len(), Box::new(task)));
    }

    fn materialize(
        &mut self,
        dpr: f64,
        viewport: [f64; 2],
        mode: RasterMode,
    ) -> Result<(), String> {
        if self.rasters.is_empty() {
            return Ok(());
        }
        let mut budget = 64 * 1024 * 1024u64;
        let mut pending = std::mem::take(&mut self.commands)
            .into_iter()
            .enumerate()
            .peekable();
        // 原命令下标 → 插入栅格资源后的下标。
        let mut remap = Vec::with_capacity(pending.len());
        self.commands.reserve(pending.len() + self.rasters.len());
        for (index, task) in std::mem::take(&mut self.rasters) {
            while pending.peek().is_some_and(|(i, _)| *i < index) {
                remap.push(self.commands.len());
                self.commands.push(pending.next().unwrap().1);
            }
            let Some((rect, pixmap)) = task(dpr, viewport, mode)? else {
                continue;
            };
            let area = u64::from(pixmap.width()) * u64::from(pixmap.height());
            if area > crate::images::MAX_PIXELS || area > budget {
                return Err("绘制帧生成图片超出像素预算".into());
            }
            budget -= area;
            self.raster_tiles(rect, &pixmap)?;
        }
        for (_, cmd) in pending {
            remap.push(self.commands.len());
            self.commands.push(cmd);
        }
        // ClipLayer 包住的命令（背景盒之后到最后一条边框命令）里插进了背景图等栅格资源。
        for (o, &p) in remap.iter().enumerate() {
            let n = match self.commands.get(p) {
                Some(Command::Box {
                    bleed: Some(BoxBleed::ClipLayer { commands }),
                    ..
                }) => *commands,
                _ => continue,
            };
            let Some(&end) = remap.get(o + n) else {
                continue;
            };
            if let Some(Command::Box {
                bleed: Some(BoxBleed::ClipLayer { commands }),
                ..
            }) = self.commands.get_mut(p)
            {
                *commands = end - p;
            }
        }
        Ok(())
    }

    /// 对生成资源按物理像素分片，单张预留一半编码预算给 PNG 行过滤和容器。
    /// 先按完整背景计算色标、圆角和抖动，再切片，避免每片重启渐变或重复边缘。
    fn raster_tiles(&mut self, rect: Rect, image: &tiny_skia::Pixmap) -> Result<(), String> {
        let (w, h) = (image.width(), image.height());
        let max_area = (crate::images::MAX_BYTES / 8) as u32;
        if u64::from(w) * u64::from(h) <= u64::from(max_area) {
            return self.encode_tile(rect, image);
        }
        // 优先连续扫描行。极宽的单行也必须能单独按列切开。
        let tile_w = w.min(max_area);
        let tile_h = max_area / tile_w;
        let sx = rect.width / f64::from(w);
        let sy = rect.height / f64::from(h);
        for y in (0..h).step_by(tile_h as usize) {
            let th = tile_h.min(h - y);
            for x in (0..w).step_by(tile_w as usize) {
                let tw = tile_w.min(w - x);
                let mut tile = tiny_skia::Pixmap::new(tw, th).ok_or("无法分配绘制资源切片")?;
                let bytes = tw as usize * 4;
                for (row, dst) in tile.data_mut().chunks_exact_mut(bytes).enumerate() {
                    let start = ((y as usize + row) * w as usize + x as usize) * 4;
                    dst.copy_from_slice(&image.data()[start..start + bytes]);
                }
                self.encode_tile(
                    Rect {
                        x: rect.x + f64::from(x) * sx,
                        y: rect.y + f64::from(y) * sy,
                        width: f64::from(tw) * sx,
                        height: f64::from(th) * sy,
                    },
                    &tile,
                )?;
            }
        }
        Ok(())
    }

    fn encode_tile(&mut self, rect: Rect, pixmap: &tiny_skia::Pixmap) -> Result<(), String> {
        let png = pixmap
            .encode_png()
            .map_err(|e| format!("绘制资源编码失败：{e}"))?;
        if png.len() > crate::images::MAX_BYTES {
            return Err("绘制资源超过图片字节上限".into());
        }
        let mut src = String::from("data:image/png;base64,");
        STANDARD.encode_string(&png, &mut src);
        self.image(&src, rect);
        Ok(())
    }

    /// img 的矢量内容在分数设备像素边界上需要抗锯齿裁剪。整数边界由原生图像
    /// 自己的视口处理，避免无效的外层保存改变后续分块光栅化。
    pub fn replaced_svg(&mut self, src: &str, rect: Rect) {
        let fractional = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height]
            .iter()
            .any(|v| (v * self.dpr).fract() != 0.);
        if fractional {
            self.commands.push(Command::Push {
                opacity: 1.,
                clip: Some(Clip {
                    rect,
                    radii: [[0.; 2]; 4],
                    transform: None,
                }),
                fold: false,
                transformed: false,
            });
        }
        self.image(src, rect);
        if fractional {
            self.commands.push(Command::Pop);
        }
    }

    pub fn image(&mut self, src: &str, rect: Rect) {
        let resource = self.resource(src);
        self.commands.push(Command::Image { resource, rect });
    }

    /// 相同内容复用同一资源编号。
    pub(crate) fn resource(&mut self, src: &str) -> usize {
        self.images
            .iter()
            .position(|s| s == src)
            .unwrap_or_else(|| {
                self.images.push(src.to_owned());
                self.images.len() - 1
            })
    }

    /// drawImageRect：按源矩形和插值质量绘制，见 [`Command::ImageRect`]。
    pub(crate) fn image_rect(
        &mut self,
        src: &str,
        rect: Rect,
        source: Option<Rect>,
        interpolation: Interpolation,
    ) {
        if !(rect.width > 0. && rect.height > 0.) {
            return;
        }
        let resource = self.resource(src);
        self.commands.push(Command::ImageRect {
            resource,
            rect,
            source,
            interpolation,
        });
    }

    /// 平铺图片，见 [`Command::ImagePattern`]。
    pub(crate) fn image_pattern(
        &mut self,
        src: &str,
        area: Rect,
        tile: Rect,
        gap: [f64; 2],
        source: Option<Rect>,
        interpolation: Interpolation,
    ) {
        if !(area.width > 0. && area.height > 0. && tile.width > 0. && tile.height > 0.)
            || gap.iter().any(|g| !g.is_finite() || *g < 0.)
        {
            return;
        }
        let resource = self.resource(src);
        self.commands.push(Command::ImagePattern {
            resource,
            area,
            tile,
            gap,
            source,
            interpolation,
        });
    }
    /// 带 `text-shadow` 的文字。与 Blink 逐个文字片段开带投影滤镜的图层一致，
    /// 每个字形段和装饰线各占一个 `push_shadow` 图层；没有产出命令的图层不保留。
    pub fn text_shadowed(&mut self, runs: &mut PaintRuns, id: NodeId, shadows: &[DropShadow]) {
        let Some(indices) = runs.indices.remove(&id) else {
            return;
        };
        let mut vector_end = 0;
        for index in indices {
            let (_, linear, item) = &mut runs.entries[index];
            let Some(item) = item.take() else {
                continue;
            };
            let linear = *linear;
            let layer = (!shadows.is_empty()).then(|| {
                let start = (self.commands.len(), self.rasters.len());
                self.commands.push(Command::PushShadow {
                    shadows: shadows.to_vec(),
                });
                start
            });
            self.text_item(runs, index, linear, item, &mut vector_end);
            if let Some((start, rasters)) = layer {
                if self.commands.len() == start + 1 && self.rasters.len() == rasters {
                    self.commands.pop();
                } else {
                    self.commands.push(Command::Pop);
                }
            }
        }
    }

    fn text_item(
        &mut self,
        runs: &mut PaintRuns,
        index: usize,
        linear: Linear,
        item: DisplayItem,
        vector_end: &mut usize,
    ) {
        let linear = &linear;
        // 线性缩放或翻转时沿用已变换的矩形。普通平移则由 SVG 片段的锚点跟踪。
        if let Some(vector) = runs.decoration_paths.remove(&index) {
            if *linear == IDENTITY {
                if let Some(count) = vector.render(self, &item, self.dpr) {
                    *vector_end = index + count;
                }
            }
        }
        if let Some(path) = runs.vertical_paths.remove(&index) {
            if let (true, DisplayItem::TextDecoration { x, y, .. }) = (*linear == IDENTITY, &item) {
                let rect = Rect {
                    x: path.rect.x + x - path.anchor[0],
                    y: path.rect.y + y - path.anchor[1],
                    width: path.rect.width,
                    height: path.rect.height,
                };
                self.image(&path.uri, rect);
                *vector_end = index + path.count;
            }
        }
        if index < *vector_end {
            self.legacy.push(item);
            return;
        }
        match &item {
            DisplayItem::GlyphRun {
                font_family,
                font_size,
                font_weight,
                color,
                glyphs,
                source,
                ..
            } => {
                let font = self
                    .families
                    .iter()
                    .position(|f| f == font_family)
                    .unwrap_or_else(|| {
                        self.families.push(font_family.clone());
                        self.families.len() - 1
                    });
                let line = runs
                    .visual_lines
                    .partition_point(|range| range.end <= index);
                if runs
                    .visual_lines
                    .get(line)
                    .is_some_and(|range| range.contains(&index))
                {
                    runs.emitted.push(EmittedGlyphs {
                        line,
                        visual: index,
                        command: self.commands.len(),
                        legacy: self.legacy.len(),
                        raster: self.rasters.len(),
                    });
                }
                #[cfg(all(windows, feature = "windows-skia"))]
                if let Some(center) = runs.vertical_marks.remove(&index) {
                    self.vertical_marks.push((self.commands.len(), center));
                }
                self.commands.push(Command::GlyphRun {
                    font,
                    font_size: *font_size,
                    font_weight: *font_weight,
                    color: *color,
                    linear: *linear,
                    glyphs: glyphs.clone(),
                    source: *source,
                });
                // Blink 先填充后描边（`kFillStroke`）。
                if let Some(&(width, stroke, stroke_source)) = runs.glyph_strokes.get(&index) {
                    self.commands.push(Command::GlyphStroke {
                        font,
                        font_size: *font_size,
                        font_weight: *font_weight,
                        color: stroke,
                        width,
                        linear: *linear,
                        glyphs: glyphs.clone(),
                        source: stroke_source,
                    });
                }
            }
            DisplayItem::TextDecoration {
                x,
                y,
                width,
                thickness,
                color,
                source,
            } => {
                if runs.vertical_rules.contains_key(&index) {
                    // 竖排的线沿 y 延伸，线框的物理 x 等同横排的块向 y，按 CSS 像素吸附。
                    self.commands.push(Command::Box {
                        rect: Rect {
                            x: if *linear == IDENTITY {
                                (*x + 0.5).floor()
                            } else {
                                *x
                            },
                            y: *y,
                            width: *width,
                            height: *thickness,
                        },
                        radii: [[0.; 2]; 4],
                        widths: None,
                        color: *color,
                        bleed: None,
                        transformed: false,
                        source: *source,
                    });
                    self.legacy.push(item);
                    return;
                }
                let clip = runs.ink_clips.remove(&index);
                let edge = |x: f64, clip: bool| {
                    if clip {
                        (x * self.dpr + 0.5).floor() / self.dpr
                    } else {
                        x
                    }
                };
                let (left, right) = match clip {
                    Some(InkClip::Segment([a, b])) => (edge(*x, a), edge(*x + *width, b)),
                    Some(InkClip::Leading(offset)) => (*x, edge(*x + offset * linear[0], true)),
                    None => (*x, *x + *width),
                };
                if right > left {
                    self.commands.push(Command::Box {
                        rect: Rect {
                            x: left,
                            // 实线矩形的 y 对齐独立于文字基线。不能把上标或
                            // vertical-align 产生的分数偏移继续带入装饰线。
                            y: if *linear == IDENTITY {
                                (*y + 0.5).floor()
                            } else {
                                *y
                            },
                            width: right - left,
                            height: *thickness,
                        },
                        radii: [[0.; 2]; 4],
                        widths: None,
                        color: *color,
                        bleed: None,
                        transformed: false,
                        source: *source,
                    });
                }
                if matches!(clip, Some(InkClip::Leading(_))) {
                    // 裁剪前的零宽占位仅用于追踪变换和盒位移，不向兼容显示列表输出。
                    return;
                }
            }
            // ::first-line 的首行盒背景（Blink `LineBoxFragmentPainter`）与 Kashida 基线带随行内容记录。
            DisplayItem::FillRect { rect, color } => {
                let source = runs.fill_sources.get(&index).copied();
                self.commands.push(Command::Box {
                    rect: *rect,
                    radii: [[0.; 2]; 4],
                    widths: None,
                    color: *color,
                    bleed: None,
                    transformed: false,
                    source,
                });
            }
            _ => unreachable!("仅文字、装饰线与首行盒背景在排版时记录"),
        }
        self.legacy.push(item);
    }

    pub fn frame(
        mut self,
        viewport: [f64; 2],
        dpr: f64,
        registry: &FontRegistry,
    ) -> Result<Frame, String> {
        let mode = self.mode;
        // 延迟栅格资源插入命令之前，按显式登记的槽位测量单字形着重号。
        #[cfg(all(windows, feature = "windows-skia"))]
        if matches!(mode, RasterMode::Windows) && !self.vertical_marks.is_empty() {
            windows_marks::align(&mut self, registry)?;
        }
        self.materialize(dpr, viewport, mode)?;
        // 单独合成的滚动内容没有可靠的 RGB 底色。用现有透明组明确表达隔离，
        // 即使组的不透明度为 1，也不能在其内部预混 LCD 子像素颜色。
        #[cfg(all(windows, feature = "windows-skia"))]
        if matches!(mode, RasterMode::Windows) && self.isolate_scroll {
            // 画布的不透明底色在滚动合成层背后。前景先绘到透明层，再与底色合成；
            // 半像素边框与文字的覆盖率都需要经历这一轮预乘颜色舍入。
            let backdrop = matches!(self.commands.first(),Some(Command::Box {
                rect,color:[_,_,_,255],widths:None,radii,
                source: None,
                ..
            }) if rect.x==0. && rect.y==0. && rect.width>=viewport[0]
                && rect.height>=viewport[1] && *radii==[[0.;2];4]);
            self.commands.insert(
                usize::from(backdrop),
                Command::Push {
                    opacity: 1.,
                    clip: None,
                    fold: false,
                    transformed: false,
                },
            );
            self.commands.push(Command::Pop);
        }
        // cc 的单次绘制 alpha 折叠在最终命令表上标注（子帧嵌入、栅格资源插入之后）。
        crate::paint_hints::annotate_folds(&mut self.commands);
        let fonts = self
            .families
            .into_iter()
            .map(|family| {
                let font = registry
                    .get(&family)
                    .ok_or_else(|| format!("字体未注册 {family}"))?;
                let variations = font
                    .instance
                    .as_ref()
                    .map(|instance| {
                        instance
                            .resolved_variations()
                            .into_iter()
                            .map(|(tag, value)| FontVariation {
                                tag: String::from_utf8_lossy(&tag).into_owned(),
                                value,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Ok::<_, String>(FontKey {
                    family,
                    face_index: font.face_index,
                    sha256: FontKey::digest(font),
                    variations,
                    synthetic_bold: font.synthetic_bold(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Frame {
            schema: SCHEMA.into(),
            viewport,
            dpr,
            fonts,
            images: self.images,
            commands: self.commands,
        })
    }
}

/// 区分常规装饰片段与首像素的部分遮挡，剪裁在最终设备坐标中进行。
#[derive(Clone)]
pub(crate) enum InkClip {
    Segment([bool; 2]),
    Leading(f64),
}

/// 以文本节点为单位索引，匿名块位移只影响块内的字形。试排可以按检查点撤回。
#[derive(Default, Clone)]
pub(crate) struct PaintRuns {
    #[cfg(all(windows, feature = "windows-skia"))]
    vertical_marks: BTreeMap<usize, [f64; 2]>,
    ink_clips: BTreeMap<usize, InkClip>,
    decoration_paths: BTreeMap<usize, crate::layout::decoration_paint::Vector>,
    /// 字形 run 的描边宽度与颜色（`-webkit-text-stroke`）。
    glyph_strokes: BTreeMap<usize, GlyphStrokePaint>,
    /// 行内纯色矩形（如广色域 Kashida 基线带）的全精度光栅源色。
    fill_sources: BTreeMap<usize, [f32; 4]>,
    /// 竖排装饰线；值为它跟随的字形 run，列原点吸附时一起平移。
    vertical_rules: BTreeMap<usize, Option<usize>>,
    vertical_paths: BTreeMap<usize, VerticalPath>,
    /// 横排字形段及其前后装饰。显式登记，避免将竖排和纵中横误当成普通横排。
    horizontal: Vec<(std::ops::Range<usize>, f64)>,
    /// 竖排各字形段的首字形相对整列起点的偏移。与横排基线独立，保留侧转文字的局部位置。
    vertical: BTreeMap<usize, f64>,
    visual_lines: Vec<std::ops::Range<usize>>,
    emitted: Vec<EmittedGlyphs>,
    entries: Vec<(NodeId, Linear, Option<DisplayItem>)>,
    indices: BTreeMap<NodeId, Vec<usize>>,
}
/// 字形描边的宽度、量化色与光栅流水线源色。
type GlyphStrokePaint = (f64, [u8; 4], Option<[f32; 4]>);

/// 排版时的视觉顺序和两套输出中对应的槽位。不能跨越绘制层、延迟图片或行边界。
#[derive(Clone)]
struct EmittedGlyphs {
    line: usize,
    visual: usize,
    command: usize,
    legacy: usize,
    raster: usize,
}

impl PaintRuns {
    #[cfg(all(windows, feature = "windows-skia"))]
    pub(crate) fn register_vertical_mark(&mut self, center: [f64; 2]) {
        self.vertical_marks.insert(self.entries.len(), center);
    }

    pub(crate) fn record_glyph_stroke(
        &mut self,
        index: usize,
        width: f64,
        color: [u8; 4],
        source: Option<[f32; 4]>,
    ) {
        self.glyph_strokes.insert(index, (width, color, source));
    }

    pub(crate) fn record_fill_source(&mut self, index: usize, source: [f32; 4]) {
        self.fill_sources.insert(index, source);
    }
    /// 逐个列出字形 run 的槽位与所有者，供描边等按样式补登记。
    pub(crate) fn glyph_runs(&self) -> Vec<(usize, NodeId)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, (owner, _, item))| {
                matches!(item, Some(DisplayItem::GlyphRun { .. })).then_some((i, *owner))
            })
            .collect()
    }
    pub(crate) fn register_vertical_rule(&mut self, index: usize, follows: Option<usize>) {
        self.vertical_rules.insert(index, follows);
    }
    pub(crate) fn register_vertical_path(&mut self, index: usize, path: VerticalPath) {
        self.vertical_paths.insert(index, path);
    }

    pub fn record_ink_clip(&mut self, index: usize, clip: InkClip) {
        self.ink_clips.insert(index, clip);
    }
    pub fn register_decoration(
        &mut self,
        index: usize,
        path: crate::layout::decoration_paint::Vector,
    ) {
        self.decoration_paths.insert(index, path);
    }
    pub fn record_visual_line(&mut self, start: usize) {
        if self.len() > start + 1 {
            self.visual_lines.push(start..self.len());
        }
    }

    /// DOM 按逻辑顺序访问不同颜色的行内元素，但同一行相邻文字的交叠
    /// 必须遵循 UAX #9 重排后的先后顺序，否则连接字形会被邻字反向覆盖。
    pub fn restore_visual_order(&self, scene: &mut Scene) {
        for group in self.emitted.chunk_by(|a, b| {
            a.line == b.line
                && a.command + 1 == b.command
                && a.legacy + 1 == b.legacy
                && a.raster == b.raster
        }) {
            if group.is_sorted_by_key(|e| e.visual) {
                continue;
            }
            let mut order: Vec<usize> = (0..group.len()).collect();
            order.sort_unstable_by_key(|&i| group[i].visual);
            let mut dest = vec![0; group.len()];
            for (to, from) in order.into_iter().enumerate() {
                dest[from] = to;
            }
            for i in 0..group.len() {
                while dest[i] != i {
                    let j = dest[i];
                    scene.commands.swap(group[i].command, group[j].command);
                    scene.legacy.swap(group[i].legacy, group[j].legacy);
                    dest.swap(i, j);
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn push(&mut self, (owner, item): (NodeId, DisplayItem)) {
        self.push_linear(owner, IDENTITY, item);
    }
    pub fn push_linear(&mut self, owner: NodeId, linear: Linear, item: DisplayItem) {
        self.indices
            .entry(owner)
            .or_default()
            .push(self.entries.len());
        self.entries.push((owner, linear, Some(item)));
    }
    /// 行内截断（`text-overflow` / line-clamp）需要就地隐藏一段区间内的字形与装饰线。
    /// 置为 `None` 的项与 [`Self::discard`] 一样不再绘制。
    pub(crate) fn items_mut(
        &mut self,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = (usize, &mut Option<DisplayItem>)> {
        let start = range.start;
        self.entries[range]
            .iter_mut()
            .enumerate()
            .map(move |(i, (_, _, item))| (start + i, item))
    }
    /// 中间的弹性项目重排时保留后续项目及其索引，避免撤销兄弟节点的绘制命令。
    pub fn discard(&mut self, range: std::ops::Range<usize>) {
        for (_, _, item) in &mut self.entries[range] {
            *item = None;
        }
    }
    /// 着重号的字形距正文基线有独立的偏移，实际绘制时必须共用行内片段的原点。
    pub fn record_mark(&mut self, start: usize, origin: f64) {
        if let Some(DisplayItem::GlyphRun { baseline_y, .. }) = &self.entries[start].2 {
            self.record_horizontal(start, baseline_y - origin);
        }
    }

    pub fn record_horizontal(&mut self, start: usize, local_baseline: f64) {
        if start < self.entries.len() {
            self.horizontal
                .push((start..self.entries.len(), local_baseline));
        }
    }

    /// 记录整列的物理起笔位置。此时正交父块的外边距可能尚未折叠完。
    pub fn record_vertical_column(&mut self, start: usize, top: f64) {
        for index in start..self.entries.len() {
            let (_, linear, item) = &self.entries[index];
            if let Some(DisplayItem::GlyphRun { glyphs, .. }) = item {
                // 纵中横采用自身横排盒的基线，不随直立和侧转文字重复校正。
                if linear[1] == 0.0 && glyphs.iter().all(|g| g.y_advance == 0.0) {
                    continue;
                }
                if let Some(first) = glyphs.first() {
                    // 先排的内层行盒（例如 ruby 基文）拥有自己的起点，外列不能再次吸附。
                    self.vertical.entry(index).or_insert(first.y - top);
                }
            }
        }
    }

    /// `sideways-lr` 的行内轴自下而上：把 `start` 起在排版阶段记录的文字与装饰线沿 y 轴镜像
    /// （`y' = sum − y`）。侧转字形的线性变换同时把 `b`、`d` 取反（与 [`Self::transform`] 的
    /// `sy = −1` 一致）；直立字形不翻转轮廓，只镜像原点。
    pub fn mirror_y_from(&mut self, start: usize, sum: f64) {
        for index in start..self.entries.len() {
            let (_, linear, item) = &mut self.entries[index];
            let Some(item) = item.as_mut() else {
                continue;
            };
            let rotated = linear[1] != 0.0;
            if rotated {
                let [a, b, c, d] = *linear;
                *linear = [a, -b, c, -d];
            }
            match item {
                DisplayItem::GlyphRun {
                    baseline_y, glyphs, ..
                } => {
                    // 竖排侧转 run 的 `baseline_y` 记的是物理 x 基线，不随 y 镜像。
                    if !rotated {
                        *baseline_y = sum - *baseline_y;
                    }
                    for g in glyphs {
                        g.y = sum - g.y;
                        if rotated {
                            g.y_advance = -g.y_advance;
                        }
                    }
                }
                DisplayItem::TextDecoration { y, .. } => {
                    *y = sum - *y;
                }
                _ => {}
            }
        }
    }

    /// 先完成折叠、弹性布局及分栏平移，再在 CSS 像素上对齐基线。
    /// 整段只平移一次，保留基字与附标、装饰线的相对位置，不动 L1 几何。
    pub fn snap_line_origins(&mut self) {
        // 与 Blink ComputePhysicalBoxGeometry 一致，横竖排都只对齐物理 y 轴上的行框原点。
        // 先还原最终列顶再平移整段，不单独吸附每个字形，也不改变选择范围的几何。
        let mut column_shift = BTreeMap::new();
        for (index, local_y) in std::mem::take(&mut self.vertical) {
            let Some(DisplayItem::GlyphRun { glyphs, .. }) = &mut self.entries[index].2 else {
                continue;
            };
            // 平移后消去局部字形偏移，先回到行框的 1/64 px 网格，避免半像素因相消误差翻转。
            let top = crate::text::snap_layout_unit(glyphs[0].y - local_y);
            let dy = (top + 0.5).floor() - top;
            for g in glyphs {
                g.y += dy;
            }
            column_shift.insert(index, dy);
        }
        // 竖排装饰线与所属字形 run 同步平移。
        for (&index, follows) in &self.vertical_rules {
            let Some(dy) = follows.and_then(|run| column_shift.get(&run)) else {
                continue;
            };
            if let Some(DisplayItem::TextDecoration { y, .. }) = &mut self.entries[index].2 {
                *y += dy;
            }
        }
        for (range, local_baseline) in std::mem::take(&mut self.horizontal) {
            let Some(y) = self.entries[range.clone()].iter().find_map(|(_, _, item)| {
                if let Some(DisplayItem::GlyphRun { baseline_y, .. }) = item {
                    Some(*baseline_y)
                } else {
                    None
                }
            }) else {
                continue;
            };
            // 只对齐行框绘制原点。上下标、vertical-align 及混排行内盒
            // 引入的相对偏移仍是 CSS 小数，最后由绘制器投到设备像素。
            let line_top = y - local_baseline;
            let dy = (line_top + 0.5).floor() - line_top;
            if dy != 0. {
                // 虚线按未对齐的几何中线吸附，不能先移动基线再吸附一次。
                for (_, path) in self.decoration_paths.range_mut(range.clone()) {
                    path.correct_line_origin(dy);
                }
                self.translate_lines(range, 0., dy);
            }
        }
    }

    pub fn truncate(&mut self, n: usize) {
        #[cfg(all(windows, feature = "windows-skia"))]
        if !self.vertical_marks.is_empty() {
            self.vertical_marks.split_off(&n);
        }
        if !self.ink_clips.is_empty() {
            self.ink_clips.split_off(&n);
        }
        if !self.decoration_paths.is_empty() {
            self.decoration_paths.split_off(&n);
        }
        if !self.glyph_strokes.is_empty() {
            self.glyph_strokes.split_off(&n);
        }
        if !self.fill_sources.is_empty() {
            self.fill_sources.split_off(&n);
        }
        if !self.vertical_rules.is_empty() {
            self.vertical_rules.split_off(&n);
        }
        if !self.vertical_paths.is_empty() {
            self.vertical_paths.split_off(&n);
        }
        while self.visual_lines.last().is_some_and(|range| range.end > n) {
            self.visual_lines.pop();
        }
        while self
            .horizontal
            .last()
            .is_some_and(|(range, _)| range.end > n)
        {
            self.horizontal.pop();
        }
        if !self.vertical.is_empty() {
            self.vertical.split_off(&n);
        }
        for (id, _, _) in self.entries.drain(n..).rev() {
            let indices = self.indices.get_mut(&id).expect("试排记录存在");
            indices.pop();
            if indices.is_empty() {
                self.indices.remove(&id);
            }
        }
    }
    /// 行盒布局时记录的连续绘制区间，保留 run 内的字距、缩放和字形朝向。
    pub(crate) fn translate_lines(&mut self, range: std::ops::Range<usize>, dx: f64, dy: f64) {
        for (_, _, item) in &mut self.entries[range] {
            match item {
                Some(DisplayItem::GlyphRun {
                    baseline_y, glyphs, ..
                }) => {
                    *baseline_y += dy;
                    for g in glyphs {
                        g.x += dx;
                        g.y += dy;
                    }
                }
                Some(DisplayItem::TextDecoration { x, y, .. }) => {
                    *x += dx;
                    *y += dy;
                }
                Some(DisplayItem::FillRect { rect, .. }) => {
                    rect.x += dx;
                    rect.y += dy;
                }
                _ => {}
            }
        }
    }
    pub fn transform(&mut self, id: NodeId, sx: f64, sy: f64, tx: f64, ty: f64) {
        let Some(indices) = self.indices.get(&id) else {
            return;
        };
        for &i in indices {
            let (_, linear, item) = &mut self.entries[i];
            let Some(item) = item.as_mut() else {
                continue;
            };
            let [a, b, c, d] = *linear;
            *linear = [a * sx, b * sy, c * sx, d * sy];
            match item {
                DisplayItem::GlyphRun {
                    baseline_y, glyphs, ..
                } => {
                    *baseline_y = *baseline_y * sy + ty;
                    for g in glyphs {
                        g.x = g.x * sx + tx;
                        g.y = g.y * sy + ty;
                        g.x_advance *= sx;
                        g.y_advance *= sy;
                    }
                }
                DisplayItem::TextDecoration {
                    x,
                    y,
                    width,
                    thickness,
                    ..
                } => {
                    *x = *x * sx + tx;
                    *y = *y * sy + ty;
                    *width *= sx;
                    *thickness *= sy.abs();
                }
                DisplayItem::FillRect { rect, .. } => {
                    let (x0, x1) = (rect.x * sx + tx, (rect.x + rect.width) * sx + tx);
                    let (y0, y1) = (rect.y * sy + ty, (rect.y + rect.height) * sy + ty);
                    rect.x = x0.min(x1);
                    rect.y = y0.min(y1);
                    rect.width = (x1 - x0).abs();
                    rect.height = (y1 - y0).abs();
                }
                _ => unreachable!("仅文字、装饰线与首行盒背景在排版时记录"),
            }
        }
    }
}

#[cfg(test)]
mod ink_tests {
    use super::*;

    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn scroll_layer_preserves_the_opaque_canvas_behind_it() {
        for (alpha, width, outside) in [(255, 40., true), (255, 39., false), (120, 40., false)] {
            let mut scene = Scene::new(1.5, RasterMode::Windows);
            scene.isolate_scroll = true;
            scene.box_item(
                Rect {
                    x: 0.,
                    y: 0.,
                    width,
                    height: 30.,
                },
                [[0.; 2]; 4],
                None,
                [9, 28, 47, alpha],
            );
            scene.box_item(
                Rect {
                    x: 3.,
                    y: 2.,
                    width: 14.,
                    height: 17.,
                },
                [[0.; 2]; 4],
                None,
                [99, 99, 99, 255],
            );
            let frame = scene.frame([40., 30.], 1.5, &FontRegistry::new()).unwrap();
            assert!(matches!(
                frame.commands[usize::from(outside)],
                Command::Push {
                    opacity: 1.,
                    clip: None,
                    ..
                }
            ));
            assert!(matches!(frame.commands.last(), Some(Command::Pop)));
        }
    }

    #[test]
    fn clipping_ink_uses_final_origin() {
        let mut runs = PaintRuns::default();
        let mut scene = Scene::new(2., RasterMode::Portable);
        runs.record_ink_clip(0, InkClip::Leading(-1. / 64.));
        runs.push((
            0,
            DisplayItem::TextDecoration {
                x: 0.,
                y: 10.,
                width: 0.,
                thickness: 1.,
                color: [0, 0, 0, 255],
                source: None,
            },
        ));
        // 模拟弹性布局中的最终平移。遮挡区的左界投到 20，而线起点在 19.96875。
        runs.translate_lines(0..1, 20. - 2. / 64., 4.);
        scene.text_shadowed(&mut runs, 0, &[]);
        assert!(scene.legacy.is_empty());
        let [Command::Box { rect, .. }] = scene.commands.as_slice() else {
            panic!("应保留裁剪处的首像素")
        };
        assert_eq!((rect.x, rect.y, rect.width), (19.96875, 14., 2. / 64.));
    }
}
