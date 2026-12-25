//! 块格式化上下文、行内格式化上下文、显示列表生成与 `fl-tree/2` 转储导出。
//!
//! 实现特性：
//! - 块级布局：CSS 2.1 垂直外边距折叠（相邻兄弟、父子首尾外边距折叠、根元素 BFC 隔离）、
//!   `width` / `height`（`px` / `em` / `rem` / `%` / `auto`）、`padding`、`border`、
//!   RTL 块级元素右对齐（与 Chromium `dir="rtl"` 一致）；
//! - 行内布局：CSS Text 3 空白折叠、跨行内元素（`<span>` / `<u>` / `<s>` 等）连续断行、
//!   ICU4X 词典断行、UAX #9 双向视觉重排、按字素簇字体回退栈 + `rustybuzz` HarfBuzz 整形、
//!   `text-align: start / end / left / right / center / justify`、`letter-spacing`、`word-spacing`；
//! - 输出：同时产出平台无关 [`DisplayList`] 与符合公共契约的 L1 转储（`fl-tree/2`）。

#[path = "decoration_geometry.rs"]
pub(crate) mod decoration_geometry;
#[path = "decoration_paint.rs"]
pub(crate) mod decoration_paint;
#[path = "decoration_scope.rs"]
pub(crate) mod decoration_scope;
#[path = "replaced_paint.rs"]
mod replaced_paint;
#[path = "text_stroke.rs"]
mod text_stroke;
#[path = "vertical_decoration.rs"]
mod vertical_decoration;

use std::collections::{BTreeMap, BTreeSet};

#[path = "aspect_ratio.rs"]
mod aspect_ratio;
use aspect_ratio::InlineSpace;
#[path = "chapter_flow.rs"]
mod chapter_flow;
#[path = "cjk_spacing_layout.rs"]
mod cjk_spacing_layout;
pub use chapter_flow::ChapterFlow;
#[path = "column_layout.rs"]
mod column_layout;
#[path = "inline_clone.rs"]
mod inline_clone;
#[path = "page_margin_layout.rs"]
mod page_margin_layout;
#[path = "page_reflow.rs"]
mod page_reflow;
#[path = "transform_layout.rs"]
mod transform_layout;
use page_reflow::line_start_offset;
#[path = "transform_paint.rs"]
mod transform_paint;
use line_height_quirk::StrutSource;
use transform_paint::BoxScale;

#[path = "fieldset_layout.rs"]
mod fieldset_layout;
#[path = "form_layout.rs"]
mod form_layout;
#[path = "overflow_layout.rs"]
mod overflow_layout;
#[path = "vertical_line_box.rs"]
mod vertical_line_box;
use vertical_line_box::vertical_pass_sides;
#[path = "position_layout.rs"]
mod position_layout;
#[path = "stacking.rs"]
mod stacking;

#[path = "client_rects.rs"]
mod client_rects;
pub use overflow_layout::ScrollbarTheme;
#[path = "scroll_offset.rs"]
pub(crate) mod scroll_offset;

use crate::export;
pub use crate::export::{LayoutOutput, ScriptGeometry};
use crate::fragments::{FragmentTree, Rect, TextNodeClusters};

use crate::case_map::transform_text_node;
use crate::display_list::{DisplayItem, DisplayList, PositionedGlyph};
use crate::dom::{DomTree, NodeId, NodeKind};
use crate::fonts::{FontMetrics, FontRegistry, LoadedFont};
use crate::frame::{Clip, Command, PaintRuns, Scene, IDENTITY};
use crate::hyphenation::HyphenationRegistry;
use crate::ruby::{
    horizontal_rt_vertical_span, ruby_expansion_gap, shape_combined_glyphs,
    vertical_rl_rt_horizontal_span,
};
#[path = "annotation_overflow.rs"]
mod annotation_overflow;
#[path = "emphasis.rs"]
mod emphasis;
#[path = "flex_layout.rs"]
mod flex_layout;
#[path = "floats.rs"]
mod floats;
#[path = "grid.rs"]
mod grid;
#[path = "initial_letter.rs"]
mod initial_letter;
#[path = "inline_lines.rs"]
mod inline_lines;
#[path = "line_height_quirk.rs"]
mod line_height_quirk;
#[path = "marker.rs"]
mod marker;
#[path = "page_anon.rs"]
mod page_anon;
#[path = "quirky_sizing.rs"]
mod quirky_sizing;
#[path = "ruby_overhang.rs"]
mod ruby_overhang;
#[path = "shapes.rs"]
mod shapes;
#[path = "sticky_images.rs"]
mod sticky_images;
#[path = "tab_stops.rs"]
mod tab_stops;
#[path = "table_algo.rs"]
mod table_algo;
#[path = "table_anon.rs"]
mod table_anon;
#[path = "table_borders.rs"]
mod table_borders;
#[path = "table_collapse.rs"]
mod table_collapse;
#[path = "table_columns.rs"]
mod table_columns;
#[path = "table_grid.rs"]
mod table_grid;
#[path = "table_layout.rs"]
mod table_layout;
#[path = "table_paint.rs"]
mod table_paint;
#[path = "table_rows.rs"]
mod table_rows;
#[path = "table_vertical.rs"]
mod table_vertical;
#[path = "text_wrap.rs"]
mod text_wrap;
#[path = "vertical_baseline.rs"]
mod vertical_baseline;
#[path = "vertical_floats.rs"]
mod vertical_floats;
#[path = "visibility_paint.rs"]
mod visibility_paint;
use crate::style::FloatSide;
use crate::style::{
    AlignItems, BoxSizing, ComputedStyle, Direction, Display, FlexDirection, Hyphens,
    JustifyContent, LengthOrAuto, LineHeight, ListStylePosition, ListStyleType, MaxSize, MinSize,
    OverflowWrap, RubyPosition, TextAlign, TextCombineUpright, TextTransform, TransformOp,
    WhiteSpace, WritingMode,
};
use crate::text::cjk_spacing::{should_trim_adjacent, should_trim_end};
use crate::text::{
    bidi_visual_runs, capitalize_boundaries, capitalize_cluster, ceil_layout_unit,
    floor_layout_unit, is_vertical_upright, line_break_opportunities_with_white_space,
    pick_font_for_cluster, segment_graphemes, shape_run, snap_layout_unit, ShapeOptions,
};
use text_wrap::BreakProbe;

/// 不参与正文排版的标签集合（`noscript` 另看文档是否启用脚本，见 `init_text_clusters`）。
fn is_skip_text_tag(tag: &str) -> bool {
    matches!(tag, "head" | "script" | "style" | "title" | "template")
}

/// 视口与矩阵参数。
#[derive(Debug, Clone)]
pub struct LayoutConfig {
    pub case_id: String,
    pub variant: String,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_pixel_ratio: f64,
    /// 滚动条主题。参考端为经典主题加 `--hide-scrollbars`（默认值）。
    pub scrollbar_theme: ScrollbarTheme,
    /// 文档模式（HTML DOCTYPE 判定），决定表格、行高等 quirk 是否生效。
    pub mode: crate::document_mode::DocumentMode,
}

/// 逻辑行内格式化流里的单个项的载体。
#[derive(Debug, Clone, PartialEq)]
enum InlinePayload {
    /// 普通 DOM 文本字素簇。
    Text {
        text_node_id: NodeId,
        cluster_idx: usize,
        is_space: bool,
        is_soft_hyphen: bool,
    },
    /// 单个 `<ruby>` 内部的一组（基文 + 可选主 `<rt>` + 可选第二侧 `<rtc>`）。先作为整体参与断行，
    /// 放不下时可在基文与注音内同步拆成前后两列（见 `break_ruby_lines`）。
    RubyColumn {
        ruby_elem: NodeId,
        is_first_in_ruby: bool,
        is_last_in_ruby: bool,
        base_items: Vec<InlineItem>,
        rt_elem: Option<NodeId>,
        rt_items: Vec<InlineItem>,
        /// 可选的第二侧/双层注音轨道（`<rtc>` 或同一基文后的第二个 `<rt>`，CSS Ruby 1）。
        rtc_elem: Option<NodeId>,
        rtc_items: Vec<InlineItem>,
        /// 该列是在 ruby 柱内断开后的前半列：Blink 在柱内断行后结束当前行（`LineBreakState::kDone`）。
        ends_line: bool,
    },
    /// 竖排纵中横（`text-combine-upright: all`）原子单元：同一父元素下相邻文本节点的一段
    /// （Blink 为每个这样的 `LayoutText` 段包一个 `LayoutTextCombine`）。
    TextCombine {
        /// 文本段的父元素（取字号与装饰）。
        elem_id: NodeId,
        /// 声明纵中横的最外层元素；`elem_id` 到它之间的行内盒都包含这个组合盒。
        root: NodeId,
        children: Vec<InlineItem>,
    },
    /// `<br>` 强制断行。
    ForcedBreak {
        elem_id: NodeId,
        cluster: Option<usize>,
    },
    /// 原子行内盒（`display: inline-block` / `inline-flex` / `<svg>`）。
    Atomic { elem_id: NodeId },
    /// 行内列表标记（`display: list-item` + `list-style-position: inside` 的标记）。
    ListMarker { width: f64 },
}

/// 逻辑行内格式化流里的单个可见项（字素簇、Ruby 列或纵中横单元）。
#[derive(Debug, Clone, PartialEq)]
struct InlineItem {
    /// 附着在首尾可见项上的水平盒边。断成多行后只在元素的真正首尾占宽。
    edges: Vec<InlineEdge>,
    /// 所属直接父元素（用于行内元素 `getBoundingClientRect` 合并与样式读取）。
    owner_elem: NodeId,
    /// 经过空白折叠与 `text-transform` 处理后用于断行与整形的文本。
    shaped_text: String,
    /// 该项在逻辑行缓冲区里的字节起止位置（用于断行与 bidi）。
    buf_start: usize,
    buf_end: usize,
    payload: InlinePayload,
}

/// 收集行内项（含 ruby 基文 / 注音与纵中横内部）引用的文本节点。
fn collect_item_text_nodes(items: &[InlineItem], out: &mut BTreeSet<NodeId>) {
    for it in items {
        match &it.payload {
            InlinePayload::Text { text_node_id, .. } => {
                out.insert(*text_node_id);
            }
            InlinePayload::RubyColumn {
                base_items,
                rt_items,
                rtc_items,
                ..
            } => {
                collect_item_text_nodes(base_items, out);
                collect_item_text_nodes(rt_items, out);
                collect_item_text_nodes(rtc_items, out);
            }
            InlinePayload::TextCombine { children, .. } => collect_item_text_nodes(children, out),
            _ => {}
        }
    }
}

/// 断点选定后，同一行内属于相同 DOM 字素簇的片段必须先合并再整形、分配字宽。
/// 跨行片段则保留相同的簇下标，分别追加 rect。
fn rejoin_cluster_fragments(items: &[InlineItem]) -> std::borrow::Cow<'_, [InlineItem]> {
    fn same_cluster(a: &InlineItem, b: &InlineItem) -> bool {
        matches!((&a.payload,&b.payload),
            (InlinePayload::Text{text_node_id:x,cluster_idx:i,..},InlinePayload::Text{text_node_id:y,cluster_idx:j,..})
             if x==y && i==j)
    }
    if !items.windows(2).any(|w| same_cluster(&w[0], &w[1])) {
        return std::borrow::Cow::Borrowed(items);
    }
    let mut out: Vec<InlineItem> = Vec::with_capacity(items.len());
    for item in items {
        if let Some(prev) = out.last_mut().filter(|prev| same_cluster(prev, item)) {
            prev.shaped_text.push_str(&item.shaped_text);
            prev.buf_end = item.buf_end;
            prev.edges.extend_from_slice(&item.edges);
        } else {
            out.push(item.clone());
        }
    }
    std::borrow::Cow::Owned(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct InlineEdge {
    elem: NodeId,
    side: usize,
    advance: f64,
}

impl InlineItem {
    /// 行内标记在断行、双向重排和内在尺寸计算中都占用一个对象替换字符。
    fn with_marker(owner_elem: NodeId, marker: Option<f64>) -> (Vec<Self>, String) {
        let Some(width) = marker else {
            return (Vec::new(), String::new());
        };
        let text = "\u{fffc}".to_owned();
        let item = Self {
            edges: Vec::new(),
            owner_elem,
            buf_start: 0,
            buf_end: text.len(),
            shaped_text: text.clone(),
            payload: InlinePayload::ListMarker { width },
        };
        (vec![item], text)
    }

    fn edge_width(&self, side: usize) -> f64 {
        self.edges
            .iter()
            .filter(|e| e.side == side)
            .map(|e| e.advance)
            .sum()
    }

    // 匿名块、行内兄弟和弹性项目会分别平移，字形必须跟随实际文本节点。
    fn paint_owner(&self) -> NodeId {
        match self.payload {
            InlinePayload::Text { text_node_id, .. } => text_node_id,
            _ => self.owner_elem,
        }
    }

    #[inline]
    fn is_space(&self) -> bool {
        matches!(self.payload, InlinePayload::Text { is_space: true, .. })
    }

    #[inline]
    fn is_soft_hyphen(&self) -> bool {
        matches!(
            self.payload,
            InlinePayload::Text {
                is_soft_hyphen: true,
                ..
            }
        )
    }

    #[inline]
    fn is_forced_break(&self) -> bool {
        matches!(self.payload, InlinePayload::ForcedBreak { .. })
    }

    /// 是否为在 ruby 柱内断开后的前半列（其后必须断行）。
    #[inline]
    fn ends_line_in_ruby(&self) -> bool {
        matches!(
            self.payload,
            InlinePayload::RubyColumn {
                ends_line: true,
                ..
            }
        )
    }

    #[inline]
    fn is_plain_text(&self) -> bool {
        matches!(self.payload, InlinePayload::Text { .. })
    }
}

/// 排版上下文（贯穿整棵树的盒几何、文本字素簇矩形与显示列表收集）。
struct LayoutContext<'a> {
    ink: decoration_paint::InkSource,
    dom: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    boxes: &'a context::BoxRelations,
    fonts: &'a FontRegistry,
    face_pool: crate::text::FacePool<'a>,
    hyphenation: &'a HyphenationRegistry,
    viewport_width: f64,
    viewport_height: f64,
    // 单轴溢出裁剪的另一轴必须覆盖全部页盒，不能拿首页的排版视口代替。
    paint_extent: Rect,
    /// 设备像素比。Blink 以 zoom-for-DSF 排版，少数按设备像素取整的量（如日期 / 时间编辑区宽度）需要它。
    dpr: f64,
    /// 正在为行内块求基线（Blink `BaselineAlgorithmType::kInlineBlock`）：行内块的块流后代沿用，
    /// 弹性 / 网格 / 表格容器为其内部恢复默认。
    inline_block_baseline: bool,
    /// 当前最近的 `container-type: inline-size` 容器内联宽度（供 `cqw` 单位解析）。
    container_inline_width: f64,
    /// 正在进行的块排版的行内轴悬挂标点安全留白 `(start_clear, end_clear)`（防止标点挂出裁剪或视口边缘）。
    active_hang_clearance: Option<(f64, f64)>,
    /// 最近一行放置时合法悬挂于版心外侧的标点总宽，避免 `finish_line_overflow` 将悬挂标点误判为溢出。
    last_line_hung_inline: f64,
    box_rects: BTreeMap<NodeId, Rect>,
    /// 盒排版时按包含块行内尺寸解析出的物理 `(padding, margin)`（避免 `%` 在分页 / 滚动阶段读回 0）。
    resolved_insets: BTreeMap<NodeId, ([f64; 4], [f64; 4])>,
    /// 包含块与分配宽度不同的项目只在含百分比边距时保留使用值，原始层叠结果不变。
    item_styles: BTreeMap<NodeId, Box<ComputedStyle>>,
    /// 变换子树独立保留绘制盒。L1 使用未对齐像素的布局矩形。
    paint_boxes: BTreeMap<NodeId, Rect>,
    // 标记相对内容盒行进起点的偏移与首行基线（竖排为距内容块起点的列中线）。外边距折叠或 flex 平移后仍相对同一盒。
    marker_edges: BTreeMap<NodeId, (f64, f64)>,
    vector_images: BTreeMap<NodeId, String>,
    /// 已排版、绘制好的子框架文档（键为 `<iframe>` 元素）。
    subframes: BTreeMap<NodeId, crate::subframe::Subframe>,
    /// `img` 按 srcset / picture 选中的来源、`video` 的 poster 与内联 SVG `<image>` 的位图来源。
    image_sources: BTreeMap<NodeId, crate::images::srcset::Selected>,
    rotated: BTreeMap<NodeId, crate::rotated_surface::Surface>,
    pointer_styles: crate::transform3d::Pointers,
    /// 一般变换（旋转、斜切、矩阵、3D、透视）元素的矩阵与绘制分组。
    general: BTreeMap<NodeId, transform_layout::General>,
    /// 整页平移时保留文档原点。一般变换的行内片段先在同一坐标系求并集，再投到视口。
    transform_scroll: [f64; 2],
    split_inlines: BTreeSet<NodeId>,
    /// `inline-block` 原子盒的外边距盒尺寸（行内排版前测得）。
    atomic_boxes: BTreeMap<NodeId, AtomicBox>,
    /// 由父级（flex / inline-block 收缩适应）指定的内容区宽度。
    width_override: BTreeMap<NodeId, f64>,
    /// 由父级（flex 交叉轴拉伸 / 主轴尺寸）指定的内容区高度。
    height_override: BTreeMap<NodeId, f64>,
    /// 块盒最近一次排版的内在块尺寸（内容区，不受 `height` / min / max 影响；Blink
    /// `LayoutResult::IntrinsicBlockSize` 去掉边框内边距）。列方向 `flex-basis: content` 用它。
    intrinsic_content_heights: BTreeMap<NodeId, f64>,
    /// 父网格交给 subgrid 子网格的轨道与回传的行贡献（见 `grid::Subgrid`）。
    grid_subgrid: BTreeMap<NodeId, grid::Subgrid>,
    /// 网格项目的包含块（网格区域）物理高度，供项目自身与后代解析百分比高度（见 grid.rs）。
    grid_area_heights: BTreeMap<NodeId, f64>,
    /// 以网格容器为包含块的脱流子元素的网格区域（见 grid_oof.rs）。
    grid_oof_areas: BTreeMap<NodeId, grid::GridOofArea>,
    /// 行内轴 min / max 尺寸使用固有尺寸关键字的元素，其内容区 `(min-content, max-content)`
    /// 行内尺寸（横排为宽度，竖排为高度）。排版前由 [`Self::prepare_size_keywords`] 求得。
    size_intrinsic: BTreeMap<NodeId, (f64, f64)>,
    /// 当前水平行内格式化上下文收集时记下的折叠空白与空行内元素（见 [`CollapsedMark`]）。
    collapse_log: Option<Vec<CollapsedMark>>,
    /// 行内格式化上下文里原为行内级的脱流盒的静态位置（Blink `PlaceOutOfFlowObjects`）：
    /// 以行内某个项为锚点保存，之后的各种平移都作用在锚点上，由定位阶段读取。
    oof_static: BTreeMap<NodeId, OofStatic>,
    /// 正在收集横排 ruby 基文（`<rb>` 等）的嵌套层数。基文里的流内块（block-in-inline）按 Blink
    /// 的行为像原子行内盒一样参与基文行（下外边距边落在基线上、按宽度参与列宽与对齐）。
    ruby_base_depth: usize,
    /// 记录实际视觉段方向及直接改写矩形时丢失的两轴镜像符号。
    caret_mirrors: BTreeMap<NodeId, [bool; 2]>,
    /// 当前注音轨中被其他元素分隔的行内盒。提交行片段时取走。
    ruby_fragments: BTreeMap<NodeId, Vec<Rect>>,
    caret_runs: std::cell::RefCell<CaretRuns>,
    /// 仅最后的横排行排布可以发布视觉方向，候选断点试排不得写入。
    placing_horizontal_line: bool,
    /// 水平行内字素簇未取整的行内末端（逻辑方向），供折叠空白定位光标。
    cluster_caret_end: BTreeMap<(NodeId, usize), f64>,
    /// 竖排字素簇的逻辑起始光标位置（排版时的 y）：RTL 段的字素簇起始在行右（下边），
    /// 供换列处折叠空白的零高度矩形取下一列首字素簇的光标。
    vertical_caret_start: BTreeMap<(NodeId, usize), f64>,
    /// 横排块格式化上下文中，前一个流内兄弟块留给当前块首行的注解空白：该兄弟末行
    /// 下侧的富余仅供当前块借用，只有折叠外边距可沿开放的块起始边继续传递。
    horizontal_annotation_space: AnnotationSpace,
    /// 横排中最近排完的流内内容在块轴结束侧留下的注解空白，由下一个兄弟换算成
    /// [`Self::horizontal_annotation_space`]。独立格式化上下文、边框或没有行盒的内容会清零。
    horizontal_annotation_end: f64,
    /// 竖排中与 [`Self::horizontal_annotation_space`] 对应的块轴起始侧注解空白。
    vertical_annotation_space: AnnotationSpace,
    /// 竖排中与 [`Self::horizontal_annotation_end`] 对应的块轴结束侧注解空白。
    vertical_annotation_end: f64,
    /// 正在排布的竖排列以 alphabetic 为主基线时（`text-orientation: sideways` 或 `sideways-*`），
    /// 该列 strut 基线的物理 x；侧转文字共用它。central 主基线时为 `None`，各段按自身字体居中。
    vertical_alphabetic_baseline: Option<f64>,
    /// 竖排盒的 (首, 末) central 基线：距边框盒块起点（rl 右缘 / lr 左缘）的物理 x 距离。
    /// 竖排行内排版先写入相对内容块起点的值，`layout_vertical_block` 收尾时换算到边框盒；
    /// 查询见 `vertical_baseline.rs`。
    vertical_baselines: BTreeMap<NodeId, (f64, f64)>,
    /// 即将排版的匿名块之前已有流内兄弟（块排版设置，行内排版开始时取走）。匿名块自身
    /// 没有内边距与边框，此时首行只能借用前一兄弟留下的空白，父盒起始内边距与祖先外边距
    /// 都已被前一兄弟占据。
    anonymous_after_sibling: bool,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    /// Blink 文本片段项：每个文本节点按片段顺序记录组成各项的字素簇矩形下标 `(簇, 第几个矩形)`。
    /// 只存下标，取用时再求并集，平移、分栏与变换对字素簇矩形的修改自动生效。
    text_items: BTreeMap<NodeId, Vec<client_rects::TextItem>>,
    /// 块包在行内时，匿名块（以首个子节点为键）各行属于外层行内盒的片段。
    split_lines: BTreeMap<NodeId, Vec<client_rects::LineAnchor>>,
    display_items: PaintRuns,
    tracks: column_layout::Tracks,
    /// 溢出、截断与包含的排版状态（见 `overflow_layout`）。
    overflow: overflow_layout::OverflowState,
    /// 文档模式（见 document_mode.rs）。
    mode: crate::document_mode::DocumentMode,
    /// 因排版而隐藏、不绘制的盒（Blink `IsHiddenDueToLayout`）：`visibility: collapse` 的行
    /// 与行组，以及所跨列全部折叠的单元格。见 table_collapse.rs。
    hidden_by_layout: BTreeSet<NodeId>,
    /// 定位阶段按滚动位置 0 施加的粘性偏移（按施加顺序，即祖先先于后代）。脚本写入滚动偏移后，
    /// `scroll_offset.rs` 按实际滚动位置重算并补上差值。
    sticky_applied: Vec<(NodeId, [f64; 2])>,
    /// 当前块格式化上下文的浮动排除区（见 floats.rs）。
    exclusions: floats::ExclusionSpace,
    /// 断行期间第 i 行的可用区间（浮动逐行排除区）；只在断行调用前后短暂存在，
    /// 断行代码经 [`Self::line_width_at`] 读取。
    line_slots: Option<Vec<floats::LineSlot>>,
    /// 有浮动时块流重排的本盒外边距预估与已重排次数（由重排方设置，块流入口取走）。
    flow_guess: Option<(f64, u8)>,
    /// 收集行内项期间遇到的浮动（浮动, 它之前的行内项数）；只在行内排版收集时存在，
    /// 其余收集（内在尺寸测量等）为 `None`，浮动直接跳过（见 floats.rs 的行内浮动）。
    inline_float_anchors: Option<Vec<(NodeId, usize)>>,
    /// 正在排版的顺序填充分栏容器的栏（排版期长条坐标），供不可拆分浮动断在栏前。
    fragmentainer: Option<floats::Fragmentainer>,
    /// 分栏容器交给块流入口的栏高（块流入口取走，并以自己的临时原点为长条顶边）。
    pending_column_height: Option<f64>,
    /// 竖排块格式化上下文的浮动排除区（逻辑坐标：块向为距 BFC 根内容区块起始边的距离，
    /// 行内向为距内容区顶边的距离；见 vertical_floats.rs）。
    vertical_exclusions: floats::ExclusionSpace,
    /// 当前竖排容器内容区块起始边在所属竖排 BFC 中的块向偏移。
    vertical_flow_base: f64,
    /// 原生分页的续排状态（page_reflow.rs）：首段记下兄弟块的排版摘要，续排段只排窗口内的块。
    reflow: Option<page_reflow::Reflow>,
    /// 首行样式替换、逐行浮动避让与首字下沉（inline_lines.rs）。
    lines: inline_lines::LineState,
    paragraphs: Option<chapter_flow::paragraphs::Plans>,
}

/// 外边距折叠量（CSS 2.1 §8.3.1：相邻外边距中正值取最大、负值取最小，二者相加）。
///
/// 用「正 / 负两路」而不是单个数值累积，保证三个以上外边距（含负值）折叠时满足结合律。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct MarginStrut {
    positive: f64,
    negative: f64,
}

impl MarginStrut {
    fn from_margin(m: f64) -> Self {
        let mut s = Self::default();
        s.append(m);
        s
    }

    fn append(&mut self, m: f64) {
        if m > 0.0 {
            self.positive = self.positive.max(m);
        } else {
            self.negative = self.negative.min(m);
        }
    }

    fn append_strut(&mut self, other: MarginStrut) {
        self.positive = self.positive.max(other.positive);
        self.negative = self.negative.min(other.negative);
    }

    fn joined(mut self, other: MarginStrut) -> Self {
        self.append_strut(other);
        self
    }

    fn value(self) -> f64 {
        self.positive + self.negative
    }
}

/// 单个水平块盒排版后的外边距折叠摘要。
#[derive(Clone, Copy)]
struct BlockResult {
    /// 不含本盒外边距的 border-box 高度。
    border_height: f64,
    /// 向上传递的顶部折叠外边距。
    margin_top: MarginStrut,
    /// 向下传递的底部折叠外边距。
    margin_bottom: MarginStrut,
    /// CSS 2.1 §8.3.1：本盒没有行盒、高度为 0 且上下都没有边框 / 内边距时，
    /// 上下外边距相邻并「穿透」，与前后兄弟的外边距一起折叠。
    collapsed_through: bool,
    /// 首末行基线，相对本盒 border-box 顶边（用于弹性及行内基线对齐）。
    first_baseline: Option<f64>,
    last_baseline: Option<f64>,
}

impl BlockResult {
    fn empty() -> Self {
        Self {
            border_height: 0.0,
            margin_top: MarginStrut::default(),
            margin_bottom: MarginStrut::default(),
            collapsed_through: true,
            first_baseline: None,
            last_baseline: None,
        }
    }
}

/// 块容器内一组流内子节点的排版结果。
struct FlowResult {
    box_y: f64,
    content_height: f64,
    margin_top: MarginStrut,
    margin_bottom: MarginStrut,
    /// 末个非穿透子盒之后尚未落定的外边距（其下外边距与之后穿透的空块）。其后的空行按
    /// CSS 2.1 §8.3.1「假设有下边框时上边框边所在的位置」落在这些外边距之后。
    end_strut: MarginStrut,
    /// 没有任何不可穿透的内容（无行盒、子盒全部穿透）。
    content_collapsible: bool,
    /// 首末行盒基线的绝对 y。
    first_baseline: Option<f64>,
    last_baseline: Option<f64>,
}

/// 块容器子节点在块格式化上下文中的流内条目。
enum FlowEntry {
    /// 块级子元素。
    Block(NodeId),
    /// 连续的行内级内容（文本、行内元素），包成匿名块盒（CSS 2.1 §9.2.1.1）。
    Anonymous(Vec<NodeId>),
}

/// 行内格式化结果。
struct InlineResult {
    height: f64,
    line_count: usize,
    /// 首末行盒基线的绝对 y。
    first_baseline: Option<f64>,
    last_baseline: Option<f64>,
}

/// 原子行内盒（`inline-block`）在行内方向排版前测得的外边距盒尺寸。
#[derive(Debug, Clone, Copy)]
struct AtomicBox {
    margin_width: f64,
    margin_height: f64,
    /// 基线距外边距盒顶边的距离（CSS 2.1 §10.8.1：最后一个行盒基线，没有则取下外边距边）。
    baseline: f64,
}

/// 行盒内某个盒在基线上下占用的高度（含半行距，Blink `FontHeight`）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct VExtent {
    ascent: f64,
    descent: f64,
}

impl VExtent {
    fn unite(&mut self, other: VExtent) {
        self.ascent = self.ascent.max(other.ascent);
        self.descent = self.descent.max(other.descent);
    }
}

/// 区分直接兄弟提供的行盒留白和可沿首个流内子块继续折叠的外边距。
#[derive(Default, Debug, Clone, Copy)]
struct AnnotationSpace {
    trailing: f64,
    margin: f64,
}

impl AnnotationSpace {
    fn inherited(self) -> Self {
        Self {
            trailing: 0.,
            margin: self.margin,
        }
    }
    fn total(self) -> f64 {
        self.trailing + self.margin
    }
    fn key(self) -> [u64; 2] {
        [self.trailing.to_bits(), self.margin.to_bits()]
    }
}

/// 行间避让和注音定位使用同一次度量，避免混合字号的注音各自选择基线。
#[derive(Debug, Default, Clone, Copy)]
struct LineAnnotations {
    gap_before: f64,
    /// 本行在碎片起点无法借用上一行留白时，注音在行盒之前需要的空间。
    fragment_lead: f64,
    /// 同行上置注音共用的基线相对行基线的偏移（向下为正）。
    over_offset: Option<f64>,
    under_offset: Option<f64>,
}

/// 单行几何。
#[derive(Debug, Clone, Copy)]
struct LineGeom {
    fragment_lead: f64,
    fragment_gap: f64,
    top: f64,
    bottom: f64,
    baseline: f64,
    /// 同行上置注音共用的基线（Blink 同一注音层的各列一起移动）。
    over_rt_baseline: Option<f64>,
    under_rt_baseline: Option<f64>,
}

/// 行内格式化上下文里脱流盒的静态位置锚点。
#[derive(Debug, Clone, Copy)]
enum OofAnchor {
    /// 没有行内项可锚定（整个行内内容被折叠）：`dx` / `dy` 为绝对坐标，随祖先子树平移。
    Abs,
    /// 文本节点第 `cluster` 个字素簇的第 `rect` 个矩形。
    Cluster(NodeId, usize, usize),
    /// 原子行内盒的边框盒。
    Box(NodeId),
}

/// 原为行内级的脱流盒的静态位置：锚点左上角加 `(dx, dy)`；`rtl` 时为盒的右缘。
#[derive(Debug, Clone, Copy)]
struct OofStatic {
    anchor: OofAnchor,
    dx: f64,
    dy: f64,
    rtl: bool,
}

/// 行内收集时没有生成行内项、但 Blink `getClientRects()` 仍给出零宽矩形的对象：
/// 被折叠的空白字素簇（所在文本节点另有可见字符时）与不含可见内容的行内元素。
/// 二者都落在其逻辑位置的光标处（前一个可见项的行内末端；没有时取下一个可见项的起点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollapsedMark {
    Space {
        text_node: NodeId,
        cluster_idx: usize,
        owner: NodeId,
        after_item: Option<usize>,
    },
    EmptyInline {
        elem: NodeId,
        after_item: Option<usize>,
    },
    /// 原为行内级的脱流盒在行内项序列中的位置（Blink 的 `kOutOfFlowPositioned` 不透明项）。
    OutOfFlow {
        elem: NodeId,
        after_item: Option<usize>,
    },
}

/// `hyphens: auto` 的一个断字点。
#[derive(Debug, Clone, Copy)]
struct HyphenPoint {
    /// 连字符取样式的元素（断点前一个字素簇所属元素）。
    owner: NodeId,
    /// 所在词首字节偏移。
    word_start: usize,
    /// 所在词是段落最后一个词，且段落不止一个词（Blink 不在行中断开它）。
    last_word_of_paragraph: bool,
}

/// 断行结果中的一行。
#[derive(Debug, Clone)]
struct LineInfo {
    range: std::ops::Range<usize>,
    /// 行首开标点按 `text-spacing-trim` 挤压（见 `cjk_spacing_layout::line_start_trim`）。
    trim_start: bool,
    /// 行尾因断字（`hyphens: auto` 或软连字符）插入连字符时，取其样式的元素。
    hyphen_owner: Option<NodeId>,
}

/// 单个竖排（`vertical-rl`）块盒排版后的水平外边距折叠摘要。
struct VerticalBlockResult {
    /// 不含本盒外边距的 border-box 宽度。
    border_width: f64,
    /// 向右侧（block-start）传递的折叠外边距。
    margin_right: f64,
    /// 向左侧（block-end）传递的折叠外边距。
    margin_left: f64,
}

/// 对已解析与计算样式的 DOM 树执行布局并导出显示列表与 `fl-tree/2`。
pub fn layout_document(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
) -> Result<LayoutOutput, String> {
    layout_scene(
        dom,
        styles,
        fonts,
        hyphenation,
        cfg,
        crate::frame::RasterMode::Portable,
        &mut |_| Ok(None),
    )
    .map(|(out, _)| out)
}

pub(crate) fn layout_scene(
    source_dom: &DomTree,
    source_styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
    mode: crate::frame::RasterMode,
    embed: &mut dyn FnMut(
        crate::subframe::FrameRequest<'_>,
    ) -> Result<Option<crate::subframe::Subframe>, String>,
) -> Result<(LayoutOutput, Scene), String> {
    layout_scene_paged(
        source_dom,
        source_styles,
        fonts,
        hyphenation,
        cfg,
        mode,
        embed,
        None,
        None,
    )
    .map(|(output, scene, _)| (output, scene))
}

/// 仅同步脚本布局关心的 iframe 视口。按源节点回写，不依赖子文档是否命中绘制缓存。
pub(crate) type FrameSizes<'a> = BTreeMap<NodeId, &'a std::cell::Cell<[f64; 2]>>;

#[derive(Clone, Copy)]
pub(crate) struct ImageResources<'a> {
    pub frame_sizes: &'a FrameSizes<'a>,
    pub root: &'a crate::local_resource::ResourceRoot,
    pub dir: &'a std::path::Path,
    pub pointers: crate::style::Pointers,
}

/// 同 [`layout_scene`]；给出 `page` 时按原生分页排版（视口即页面区域），并返回各页信息。
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_scene_paged(
    source_dom: &DomTree,
    source_styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
    mode: crate::frame::RasterMode,
    embed: &mut dyn FnMut(
        crate::subframe::FrameRequest<'_>,
    ) -> Result<Option<crate::subframe::Subframe>, String>,
    page: Option<&crate::paged::PageModel>,
    resources: Option<ImageResources<'_>>,
) -> Result<(LayoutOutput, Scene, Vec<crate::paged::Page>), String> {
    // 子框架按（树序下标, 视口）缓存：多遍排版中视口不变的 iframe 只排一次，
    // 不重复消耗框架预算（`subframe::MAX_FRAMES`）。
    let mut frames: BTreeMap<(usize, [u64; 2]), Option<crate::subframe::Subframe>> =
        BTreeMap::new();
    let mut cached_embed = |request: crate::subframe::FrameRequest<'_>| {
        let key = (
            request.ordinal,
            [request.viewport[0].to_bits(), request.viewport[1].to_bits()],
        );
        if let Some(frame) = frames.get(&key) {
            return Ok(frame.clone());
        }
        let frame = embed(request)?;
        frames.insert(key, frame.clone());
        Ok(frame)
    };
    settle_layout(|inputs| {
        layout_scene_pass(
            source_dom,
            source_styles,
            fonts,
            hyphenation,
            cfg,
            mode,
            inputs,
            &mut cached_embed,
            page,
            resources,
        )
    })
}

/// 「排版 → 观察 → 重排」外层循环的迭代上限。各观察者的累积状态单调增长，正常在此之前
/// 收敛；达到上限时采用最后一遍的结果（安全阀，防止观察结果来回振荡）。
const MAX_LAYOUT_PASSES: usize = 16;

/// 单遍排版的跨遍输入：由此前各遍的观察结果累积而成，首遍为默认值。
#[derive(Debug, Default, Clone)]
pub(crate) struct PassInputs {
    /// 已收到「与视口相交」通知而解锁的 `content-visibility: auto` 元素（见 `overflow_layout`）。
    pub(crate) cv_unlocked: BTreeSet<NodeId>,
}

/// 单遍排版结束时的观察结果。每类观察由各自的观察者并入 [`PassInputs`]，
/// 任一观察者报告输入变化即再排一遍。
#[derive(Debug, Default)]
pub(crate) struct PassObservations {
    /// 本遍首次参与排版（未嵌在锁定子树中）的 `content-visibility: auto` 元素及其是否与视口相交。
    pub(crate) content_visibility: Vec<(NodeId, bool)>,
}

/// 跨遍累积状态：各观察者记住自己已经处理过的通知。
#[derive(Default)]
struct PassObservers {
    content_visibility: overflow_layout::ContentVisibilityObserver,
}

impl PassObservers {
    /// 把一遍的观察结果并入下一遍的输入；返回输入是否变化（需要重排）。
    fn absorb(&mut self, observed: PassObservations, inputs: &mut PassInputs) -> bool {
        self.content_visibility
            .absorb(observed.content_visibility, &mut inputs.cv_unlocked)
    }
}

/// 唯一的多遍排版驱动：反复调用单遍排版 `pass`，直到观察结果不再改变输入或达到
/// [`MAX_LAYOUT_PASSES`]。新的「排版后观察、再重排」机制（分页重排、`@container` 多轮等）
/// 只需在 [`PassInputs`] / [`PassObservations`] / [`PassObservers`] 上各加一项。
fn settle_layout<T>(
    mut pass: impl FnMut(&PassInputs) -> Result<(T, PassObservations), String>,
) -> Result<T, String> {
    let mut inputs = PassInputs::default();
    let mut observers = PassObservers::default();
    let mut passes = 1;
    loop {
        let (out, observed) = pass(&inputs)?;
        if passes >= MAX_LAYOUT_PASSES || !observers.absorb(observed, &mut inputs) {
            return Ok(out);
        }
        passes += 1;
    }
}

/// 子框架嵌入回调（见 `pipeline::FrameEnv::subframe`）。
pub(super) type Embed<'f> = dyn FnMut(crate::subframe::FrameRequest<'_>) -> Result<Option<crate::subframe::Subframe>, String>
    + 'f;

/// 单遍完整排版。`inputs` 为此前各遍观察结果累积出的输入；返回值附带本遍的观察结果。
/// 给出 `page` 时按原生分页逐段排版（`page_reflow.rs`），否则排版一次。
#[allow(clippy::too_many_arguments)]
fn layout_scene_pass(
    source_dom: &DomTree,
    source_styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &FontRegistry,
    hyphenation: &HyphenationRegistry,
    cfg: &LayoutConfig,
    mode: crate::frame::RasterMode,
    inputs: &PassInputs,
    embed: &mut Embed<'_>,
    page: Option<&crate::paged::PageModel>,
    resources: Option<ImageResources<'_>>,
) -> Result<page_reflow::PagedPass, String> {
    let root_id = source_dom
        .document_element()
        .ok_or_else(|| "文档缺少 <html> 根元素".to_owned())?;

    // 生成内容使用独立的排版树；FragmentTree 继续引用未扩充的源 DOM。
    let generated =
        crate::style::generated::expand(source_dom, source_styles, cfg.device_pixel_ratio);
    let (dom, styles) = generated
        .as_ref()
        .map_or((source_dom, source_styles), |g| (&g.dom, &g.styles));
    // 匿名表格对象同样只进排版树（CSS 2.2 §17.2.1）。
    let anonymous = table_anon::expand(dom, styles);
    let (dom, styles) = anonymous.as_ref().map_or((dom, styles), |(d, s)| (d, s));
    let mixed = page.and_then(|_| page_anon::expand(dom, styles));
    let (dom, styles) = mixed.as_ref().map_or((dom, styles), |(d, s)| (d, s));
    let env = RunEnv {
        boxes: &context::BoxRelations::new(dom, styles),
        resources,
        dom,
        styles,
        fonts,
        hyphenation,
        cfg,
        inputs,
        dpr: cfg.device_pixel_ratio,
        mode,
        root: root_id,
        source_len: source_dom.nodes.len(),
        letter_splits: generated.as_ref().map_or(&[], |g| g.splits.as_slice()),
        generated_images: generated.as_ref().map(|g| &g.images),
    };
    if let Some(model) = page {
        // 各页行内尺寸不同时逐段重排后拼接（Blink 每页按自己的页面区域排版）。
        return page_reflow::layout_pages(&env, source_dom, cfg, model, embed);
    }
    let run = layout_run(
        &env,
        [cfg.viewport_width, cfg.viewport_height],
        None,
        embed,
        None,
    )?
    .expect("不分页的排版没有接续起点");
    let mut scene = run.scene;
    crate::style::generated::speech::collect(
        &mut scene.speech,
        env.dom,
        env.styles,
        env.source_len,
        crate::style::generated::speech::Geometry {
            box_rects: &run.box_rects,
            box_fragments: &run.fragments,
            text_clusters: &run.text_clusters,
        },
    );
    let display_list = DisplayList {
        width: run.doc_size.0,
        height: run.doc_size.1,
        items: std::mem::take(&mut scene.legacy),
    };
    let layout_dump = export::dump(
        cfg,
        FragmentTree {
            dom: source_dom,
            root: root_id,
            box_rects: run.box_rects,
            box_fragments: run.fragments,
            text_clusters: run.text_clusters,
        },
    );
    Ok((
        (
            LayoutOutput {
                display_list,
                layout_dump,
                hit_map: run.hit_map,
                script_geometry: run.script_geometry,
            },
            scene,
            Vec::new(),
        ),
        run.observations,
    ))
}

/// 一次排版的共同输入。
pub(super) struct RunEnv<'e> {
    resources: Option<ImageResources<'e>>,
    dom: &'e DomTree,
    styles: &'e BTreeMap<NodeId, ComputedStyle>,
    boxes: &'e context::BoxRelations,
    fonts: &'e FontRegistry,
    hyphenation: &'e HyphenationRegistry,
    cfg: &'e LayoutConfig,
    inputs: &'e PassInputs,
    dpr: f64,
    mode: crate::frame::RasterMode,
    root: NodeId,
    /// 源 DOM 的节点数：生成内容节点接在其后编号，脚本几何只保留源 DOM 的节点。
    source_len: usize,
    /// `::first-letter` 从源文本节点拆出的片段（排版后并回源节点的字素簇）。
    letter_splits: &'e [crate::style::first_letter::Split],
    generated_images: Option<&'e BTreeMap<NodeId, crate::images::srcset::Selected>>,
}

/// 一次排版（分页时可能是从某一页起的接续排版）的产物。
pub(super) struct RunOutput {
    scene: Scene,
    box_rects: BTreeMap<NodeId, Rect>,
    /// 碎片化后跨段盒的逐段矩形（块盒跨页 / 跨栏、行内盒跨行）。
    fragments: BTreeMap<NodeId, Vec<Rect>>,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    doc_size: (f64, f64),
    paged: Option<column_layout::PagedFragments>,
    hit_map: crate::transform3d::HitMap,
    script_geometry: export::ScriptGeometry,
    observations: PassObservations,
    /// 续排窗口截掉了块流末尾的兄弟（本次排版没有排到文档末尾）。
    cut: bool,
}

/// 按视口 `viewport` 排版整份文档。分页时（`env` 之外另给 `model`）碎片化到页，`resume` 给出时
/// 从第 k 页起接续（见 `column_layout::Resume`）；接续的起点在本次排版里找不到时返回 `Ok(None)`。
///
/// `reflow` 为原生分页的续排状态（各段共用的摘要，与本段的窗口），见 `page_reflow::Window`。
fn layout_run(
    env: &RunEnv<'_>,
    viewport: [f64; 2],
    paged: Option<(&crate::paged::PageModel, Option<&column_layout::Resume>)>,
    embed: &mut Embed<'_>,
    reflow: Option<(
        std::rc::Rc<page_reflow::Shared>,
        Option<page_reflow::Window>,
    )>,
) -> Result<Option<RunOutput>, String> {
    let (dom, styles, root_id) = (env.dom, env.styles, env.root);
    let flow = chapter_flow::candidate(env);
    let full_page = matches!(paged, Some((_, None)))
        && !reflow.as_ref().is_some_and(|(_, window)| window.is_some());
    // 分栏、原生分页及为分页保留的连续排版都要记录行盒，供碎片化按行断开。
    let mut ctx = LayoutContext::new(
        env,
        viewport,
        paged.is_some() || flow.is_some() || styles.values().any(|s| s.columns.active()),
    );
    // 接续排版在上一段排版断开的行首处强制断行（Blink 从 InlineBreakToken 的文本偏移续排）。
    if let Some((_, Some(resume))) = paged {
        if let column_layout::ResumeAt::Line(id, offset) = resume.at {
            ctx.tracks.forced_line_starts.insert(id, offset);
        }
    }

    // CSS Writing Modes §8：若 <html> 为默认 horizontal-tb 而 <body> 为竖排，则将 <body> 的
    // 书写方向传播到初始包含块（<html>）。分页时根元素按同一个使用值参与碎片化。
    let root_wm = column_layout::principal_writing_mode(dom, styles, root_id).0;
    if let Some((shared, window)) = reflow {
        ctx.attach_reflow(shared, window, root_id, root_wm);
    }

    // 滚动改变的是后续的平移和绘制相位。只取回分片前的连续流，
    // 在放置定位后代、视口裁切和文字基线吸附之前重新保存它。
    let restored = flow
        .filter(|_| full_page || paged.is_none())
        .and_then(|slot| slot.restore(env, &mut ctx));
    if let Some(slot) = flow.filter(|_| paged.is_none() && restored.is_none()) {
        slot.begin_paragraphs(env, &mut ctx);
    }
    let (doc_width, doc_height) =
        restored.unwrap_or_else(|| layout_flow(&mut ctx, viewport, root_id, root_wm));
    if let Some(slot) = flow.filter(|_| paged.is_none()) {
        slot.save(env, &mut ctx, (doc_width, doc_height), restored.is_some());
    }

    // CSS Transforms 1：transform 仅改变视觉与 getBoundingClientRect 坐标，不参与流内布局。
    ctx.seal_reflow();
    ctx.fragment_columns(paged.map(|_| root_wm));
    let fragments = match paged {
        Some((model, resume)) => match ctx.fragment_pages(root_id, model, resume) {
            Some(f) => Some(f),
            None => return Ok(None),
        },
        None => None,
    };
    ctx.resolve_split_inlines();
    ctx.position_descendants(root_id);
    if let Some(f) = &fragments {
        // 页面区域在页盒内按页边距偏移（css-page-3 §3.2）。碎片化与定位都在参照页的坐标里
        // 完成（其余各页相对参照页的平移已在碎片化时施加），最后整体平移一次。
        if let Some(extent) = f.pages.iter().map(|p| p.page_box).reduce(union_rect) {
            ctx.paint_extent = extent;
        }
        let (left, top) = f.origin;
        if left != 0. {
            ctx.shift_subtree_x(root_id, left);
        }
        if top != 0. {
            ctx.shift_subtree_y(root_id, top);
        }
    }
    // CSSOM View：脚本写入的元素滚动偏移（scroll_offset.rs）。在视觉变换之前平移被滚动的内容，
    // 与 Blink 的 ScrollTranslation 位于容器 transform 之内、后代 paint offset 之上一致。
    let scroll = ctx.apply_scroll_offsets(root_id, root_wm, viewport);
    // 替换元素的实际内容盒已确定，先把图形放回 CSS 坐标系，再让外层变换作用于整棵子树。
    ctx.vector_images =
        crate::inline_svg::layout(dom, styles, &ctx.image_sources, &mut ctx.box_rects);
    ctx.display_items.snap_line_origins();
    // 嵌套浏览上下文：内容盒确定后、视觉变换之前，子文档以内容盒为视口独立排版。
    ctx.subframes = ctx.layout_subframes(embed, env.resources.map(|r| r.frame_sizes))?;
    // 脚本的 offset* / client* 取变换前的布局盒（见 ScriptGeometry::layout_rects）。
    let layout_rects: BTreeMap<NodeId, Rect> = ctx
        .box_rects
        .iter()
        .filter(|(id, _)| **id < env.source_len)
        .map(|(id, r)| (*id, *r))
        .collect();
    if scroll.viewport_offset != [0.; 2] && styles.values().all(|s| s.follows_viewport_scroll()) {
        ctx.transform_scroll = scroll.viewport_offset;
    }
    ctx.apply_visual_transforms(root_id);
    // 被剔除的行内盒改用后代片段项，须在所有几何调整之后取最终矩形。
    ctx.resolve_culled_inline_fragments();
    ctx.prepare_general_paint(root_id);
    if root_wm == WritingMode::VerticalRl && doc_width > viewport[0] {
        // 右侧为初始滚动位置。合成时，先求整数 CSS 滚动原点，再把滚动量
        // 对齐到设备像素。保留 L1 的视口坐标，只平移用于绘制的文字与装饰。
        let dpr = env.dpr;
        let scroll = (doc_width - viewport[0]).floor() * dpr;
        let delta = (scroll - scroll.round()) / dpr;
        if delta.is_finite() && delta != 0.0 {
            ctx.adjust_vertical_scroll_origin(root_id, delta);
        }
    }

    let observations = PassObservations {
        content_visibility: ctx.content_visibility_observations(),
    };
    let mut scene = ctx.finish_paint(root_id, doc_width, doc_height, env.dpr, env.mode);
    // 一般变换的 L1 几何在绘制之后才映射：绘制始终使用变换前的局部坐标。
    let hit_map = ctx.map_general_geometry(
        root_id,
        &std::mem::take(&mut scene.paint_order),
        env.source_len,
        &mut scene.speech,
    );
    // 生成内容节点接在源 DOM 之后编号，脚本几何只保留源 DOM 的节点。逐片段矩形与 fl-tree/2 的
    // `fragments` 是同一份（client_rects.rs，已经过一般变换映射），这里只复制一份给脚本按节点查。
    let source_len = env.source_len;
    let script_geometry = export::ScriptGeometry {
        fragments: ctx
            .tracks
            .fragments
            .iter()
            .filter(|(id, _)| **id < source_len)
            .map(|(id, parts)| (*id, parts.clone()))
            .collect(),
        scroll_offsets: scroll
            .offsets
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        scroll_ranges: scroll
            .ranges
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        scroll_sizes: scroll
            .sizes
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        scrollbars: scroll
            .scrollbars
            .into_iter()
            .filter(|(id, _)| *id < source_len)
            .collect(),
        layout_rects,
        viewport_scroll: scroll.viewport_offset,
        viewport_scroll_range: scroll.viewport_range,
        principal_writing_mode: root_wm,
    };
    // 首字母拆出的片段并回源文本节点，导出仍按原文逐簇对应。
    crate::style::first_letter::merge_clusters(&mut ctx.text_clusters, env.letter_splits);
    let cut = ctx.reflow.as_ref().is_some_and(|r| r.cut);
    Ok(Some(RunOutput {
        cut,
        scene,
        box_rects: ctx.box_rects,
        fragments: ctx.tracks.fragments,
        text_clusters: ctx.text_clusters,
        doc_size: (doc_width, doc_height),
        paged: fragments,
        hit_map,
        script_geometry,
        observations,
    }))
}

mod block_children;
mod block_flow;
mod breaking;
mod context;
mod flex_items;
mod font_runs;
mod horizontal_line;
mod inline_flow;
mod inline_items;
mod intrinsic;
mod korean;
mod optimal;
mod orthogonal_flow;
mod paint;
mod ruby_bidi;
mod ruby_line;
mod shaping;
mod vertical_flow;
mod vertical_line;

/// UAX #24 的 Common / Inherited 不自行开启新的文字系统段。
fn crosses_script_boundary(left: &InlineItem, right: &InlineItem) -> bool {
    use icu_properties::{maps, Script};
    let scripts = maps::script();
    let strong = |ch: char| {
        let script = scripts.get(ch);
        (!matches!(script, Script::Common | Script::Inherited | Script::Unknown)).then_some(script)
    };
    let before = left.shaped_text.chars().rev().find_map(strong);
    let after = right.shaped_text.chars().find_map(strong);
    matches!((before, after), (Some(a), Some(b)) if a != b)
}

#[test]
fn neutral_clusters_preserve_script_and_leading_joiner() {
    let item = |text: &str| InlineItem {
        edges: Vec::new(),
        owner_elem: 0,
        shaped_text: text.to_owned(),
        buf_start: 0,
        buf_end: text.len(),
        payload: InlinePayload::Text {
            text_node_id: 0,
            cluster_idx: 0,
            is_space: false,
            is_soft_hyphen: false,
        },
    };
    // 强文字系统切换才算边界。
    assert!(crosses_script_boundary(&item("A"), &item("ب")));
    assert!(!crosses_script_boundary(&item("A"), &item("b")));
    // 数字与标点是中性簇：既不结束前一段，也不开启新段。
    assert!(!crosses_script_boundary(&item("A"), &item("1.9:")));
    assert!(!crosses_script_boundary(&item("1.9:"), &item("ب")));
    assert!(!crosses_script_boundary(&item("1."), &item("2.")));
    // 左侧取最后一个强字符：前文已切到阿拉伯文时，后续阿拉伯字母不再是边界。
    assert!(crosses_script_boundary(&item("A 1."), &item("ب")));
    assert!(!crosses_script_boundary(&item("A ب1"), &item("ج")));
    // 行首 ZWJ 属于 Inherited，跳过后由其后的字母决定文字系统。
    assert!(crosses_script_boundary(&item("A "), &item("\u{200d}ب")));
    assert!(!crosses_script_boundary(&item("\u{200d}"), &item("ب")));
}

/// 竖排文字片段在行内方向的末端：与横排一样，片段的行内尺寸是 LayoutUnit 上取整后的
/// 整形宽度（Blink `ShapeResult::SnappedWidth`，见横排片段末端的 `ceil_layout_unit`），
/// 装饰线沿片段的行内尺寸延伸，不取字形前进量的原始和。
fn vertical_fragment_end(top: f64, bottom: f64) -> f64 {
    top + ceil_layout_unit(bottom - top)
}

/// 竖排字形片段：同一绘制归属的字形、各字形的首字符与装饰覆盖的行内范围。
/// 建立连续流。至此没有应用分页、列碎片化、相对位移或视觉变换。
fn layout_flow(
    ctx: &mut LayoutContext<'_>,
    viewport: [f64; 2],
    root_id: NodeId,
    root_wm: WritingMode,
) -> (f64, f64) {
    // 预切分文档中所有可见文本节点的原始字素簇（确保即使 display:none 或空白被折叠，
    // fl-tree/2 中的 clusters 文本与 UTF-16 offset 也与 Chromium 完全一致）。
    ctx.init_text_clusters(root_id, false);

    if root_wm.is_vertical() {
        let res =
            ctx.layout_vertical_block(root_id, 0.0, 0.0, viewport[1], true, true, None, root_wm);
        if root_wm == WritingMode::VerticalRl {
            let dx = viewport[0] - res.border_width;
            if dx.abs() > 1e-6 {
                ctx.shift_subtree_x(root_id, dx);
            }
        }
        (res.border_width.max(viewport[0]), viewport[1])
    } else {
        let root_res = ctx.layout_block(root_id, 0.0, 0.0, viewport[0], true);
        (viewport[0], root_res.border_height.max(viewport[1]))
    }
}

/// 竖排字形片段的归属：样式取 `owner_elem`，绘制命令挂在 `paint_owner`；
/// `decorated` 为假时（生成的省略号）不画装饰线。
#[derive(Clone, Copy)]
struct VerticalOwner {
    owner_elem: NodeId,
    paint_owner: NodeId,
    decorated: bool,
}

struct VerticalFragment {
    center_x: f64,
    top: f64,
    bottom: f64,
    glyphs: Vec<PositionedGlyph>,
    /// 与 `glyphs` 一一对应：合成小型大写字形的缩小字号。
    sizes: Vec<Option<f64>>,
    chars: Vec<char>,
    /// 与 `glyphs` 一一对应：笔位、前进量与所属 HarfBuzz 簇，供行内截断按簇处理。
    units: Vec<(f64, f64, usize)>,
}

/// 一行的一个视觉段：`items` 为逻辑顺序的 `line_items` 下标。
struct LineVisualRun {
    rtl: bool,
    items: Vec<usize>,
}

/// [`LayoutContext::line_visual_runs`] 的结果：视觉段从行左到行右；`has_rtl` 表示 UAX #9
/// 解出了 RTL 段（不计只为 `<br>` 补的基础方向段）。
struct LineVisualOrder {
    runs: Vec<LineVisualRun>,
    has_rtl: bool,
}

#[derive(Default, Clone)]
struct CaretRuns {
    directions: BTreeMap<(NodeId, u32), bool>,
    starts: BTreeSet<(NodeId, usize)>,
}

impl LayoutContext<'_> {
    /// 保留最终视觉段的奇偶性。数字、孤立段与覆盖方向不能从字素自身推断。
    fn record_caret_runs(&self, items: &[InlineItem], order: &LineVisualOrder) {
        let mut record = self.caret_runs.borrow_mut();
        for run in &order.runs {
            for &i in &run.items {
                let item = &items[i];
                let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = item.payload
                else {
                    continue;
                };
                let Some(slice) = self
                    .text_clusters
                    .get(&text_node_id)
                    .and_then(|v| v.slices.get(cluster_idx))
                else {
                    continue;
                };
                let start = (text_node_id, cluster_idx);
                if order.runs.len() > 1 && run.items.first() == Some(&i) {
                    record.starts.insert(start);
                } else if !record.starts.is_empty() {
                    record.starts.remove(&start);
                }
                let key = (text_node_id, slice.utf16_offset);
                if run.rtl != (self.style(item.owner_elem).direction == Direction::Rtl) {
                    record.directions.insert(key, run.rtl);
                } else if !record.directions.is_empty() {
                    record.directions.remove(&key);
                }
            }
        }
    }
}

impl LineVisualOrder {
    /// 按视觉顺序（行左到行右）列出 `(项下标, 视觉段下标)`：RTL 段内逻辑倒序。
    fn visual_items(&self) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (run_idx, run) in self.runs.iter().enumerate() {
            if run.rtl {
                out.extend(run.items.iter().rev().map(|&li| (li, run_idx)));
            } else {
                out.extend(run.items.iter().map(|&li| (li, run_idx)));
            }
        }
        out
    }
}

struct StyledFontSubrun {
    owner_elem: NodeId,
    font_family: String,
    upright: bool,
    text: String,
    item_indices: Vec<usize>,
    local_ranges: Vec<(usize, usize)>,
}

fn visible_ruby_text(mut items: &[InlineItem]) -> &[InlineItem] {
    while items.first().is_some_and(InlineItem::is_space) {
        items = &items[1..];
    }
    &items[..trim_trailing_spaces(items, 0, items.len())]
}

/// 在 `Exact` 模式下，判断竖排单字基文与注音轨道是否构成 CLREQ §3.4 台湾注音符号（Bopomofo）单音节。
fn parse_vertical_bopomofo(
    base_items: &[InlineItem],
    ann_items: &[InlineItem],
) -> Option<crate::ruby::BopomofoSyllable> {
    if crate::glyph_metrics::backend() != crate::glyph_metrics::GlyphMetricsBackend::Exact {
        return None;
    }
    let mut visible_base = base_items.iter().filter(|it| !it.is_space());
    let single_base = visible_base.next()?;
    if !single_base.is_plain_text() || visible_base.next().is_some() {
        return None;
    }
    if ann_items.is_empty() || !ann_items.iter().all(InlineItem::is_plain_text) {
        return None;
    }
    let clusters: Vec<&str> = ann_items.iter().map(|it| it.shaped_text.as_str()).collect();
    crate::ruby::parse_bopomofo_clusters(&clusters)
}

#[derive(Default)]
struct RubyRun {
    visual: Option<ruby_bidi::VisualTrack>,
    advances: Vec<f64>,
    inset: f64,
    shaped: Vec<(StyledFontSubrun, crate::text::ShapedRun)>,
}

impl RubyRun {
    /// `inset_cap`：注音（`JustificationTarget::kRubyText`）首尾合计内缩的上限，基文为 `None`。
    fn justify_in_visual_order(
        &mut self,
        items: &[InlineItem],
        size: f64,
        align: crate::style::RubyAlign,
        inset_cap: Option<f64>,
        slots: &[usize],
    ) {
        use crate::style::RubyAlign;
        if items.is_empty() {
            return;
        }
        let extra = size - ceil_layout_unit(self.advances.iter().sum());
        if extra <= 0.0 {
            return;
        }
        if align == RubyAlign::Start {
            // Blink `ApplyRubyAlign`：start 把全部余量放在行尾一侧，
            // 由逻辑顺序的末项承担，首侧内缩为零。
            let last = items.len() - 1;
            self.advances[last] += extra;
            return;
        }
        let at = |i| &items[slots.get(i).copied().unwrap_or(i)];
        let gaps: Vec<_> = (0..items.len() - 1)
            .filter(|&i| ruby_expansion_gap(&at(i).shaped_text, &at(i + 1).shaped_text))
            .collect();
        // 先按 LayoutUnit 整除得到首尾的合计内缩，再分给两侧。
        let outer = if gaps.is_empty() || align == RubyAlign::Center {
            extra
        } else if align == RubyAlign::SpaceBetween {
            0.0
        } else {
            let outer = floor_layout_unit(extra / ((gaps.len() + 1) as f64));
            inset_cap.map_or(outer, |cap| outer.min(cap))
        };
        self.inset = floor_layout_unit(outer / 2.0);
        self.advances[0] += self.inset;
        // Exact 按三轨最大宽度占位，末端补足奇数个布局单位的余量，
        // 保持选择范围、占用框和后文的起点一致。首字笔尖和字间距不变。
        // 平台对照模式沿用 Blink 两端分别向下取整的行为。
        let trailing = if crate::glyph_metrics::backend()
            == crate::glyph_metrics::GlyphMetricsBackend::Exact
        {
            outer - self.inset
        } else {
            self.inset
        };
        self.advances[items.len() - 1] += trailing;
        if !gaps.is_empty() {
            let step = (extra - outer) / gaps.len() as f64;
            for i in gaps {
                self.advances[i] += step;
            }
        }
    }
}

/// ruby 基文或注音的一条子行（Blink `HandleRuby` 中的 `LineInfo`），供 ruby 柱拆分使用。
/// 项数与下标都按原始项序列计（含 `lead` 个已折叠的行首空格）。
struct RubySubLine {
    lead: usize,
    items: Vec<InlineItem>,
    advances: Vec<f64>,
    /// `breaks[j]`：第 `lead + j` 项之后是否为合法断点。
    breaks: Vec<bool>,
    glyphs: usize,
    independent: bool,
}

impl RubySubLine {
    /// 原始项数。
    fn len(&self) -> usize {
        self.lead + self.items.len()
    }

    /// 前 `k` 项（行尾折叠空格不计）的 LayoutUnit 宽度。
    fn width(&self, k: usize) -> f64 {
        let k = k.saturating_sub(self.lead).min(self.items.len());
        let end = trim_trailing_spaces(&self.items, 0, k);
        ceil_layout_unit(self.advances[..end].iter().sum())
    }

    /// 贪心断行：最后一个宽度不超过 `limit`（另加 1 个 LayoutUnit 容差）的合法断点；
    /// 一个都放不下时取第一个合法断点（首段溢出）。返回前半段的原始项数。
    fn break_at(&self, limit: f64) -> usize {
        let n = self.items.len();
        let legal = |k: usize| k == n || self.breaks[k - 1];
        let mut first = None;
        let mut best = None;
        for k in (1..=n).filter(|&k| legal(k)) {
            first.get_or_insert(k);
            if self.width(self.lead + k) <= limit + 1.0 / 64.0 {
                best = Some(k);
            } else {
                break;
            }
        }
        self.lead + best.or(first).unwrap_or(n)
    }

    /// Blink `IsMonolithicRuby`：基文宽为零，或基文不超过 4 个字形且注音不超过 8 个字形时整列不拆。
    fn is_monolithic(&self, annotation: &RubySubLine) -> bool {
        self.width(self.len()) <= 0.0 || (self.glyphs <= 4 && annotation.glyphs <= 8)
    }
}

struct MeasuredRuby {
    col_size: f64,
    start_overhang: f64,
    /// 已提交的末端探出（`ruby-overhang: spaces` 的后一 ruby 首端据此避让）。
    end_overhang: f64,
    advance: f64,
    base: RubyRun,
    rt: RubyRun,
    rtc: RubyRun,
}

impl MeasuredRuby {
    fn empty() -> Self {
        Self {
            col_size: 0.0,
            start_overhang: 0.0,
            end_overhang: 0.0,
            advance: 0.0,
            base: RubyRun::default(),
            rt: RubyRun::default(),
            rtc: RubyRun::default(),
        }
    }
}

/// 弹性项目的来源。
#[derive(Debug, Clone)]
enum FlexItemKind {
    Element(NodeId),
    /// 连续文本合成的匿名弹性项目。
    Anonymous(Vec<NodeId>),
}

/// 弹性项目在 §9.7 解析过程中的状态（尺寸均为内容区主尺寸）。
#[derive(Debug, Clone)]
struct FlexItem {
    kind: FlexItemKind,
    order: i32,
    /// 主轴方向外边距 + 边框 + 内边距之和。
    main_mbp: f64,
    base: f64,
    hypothetical: f64,
    min_main: f64,
    max_main: f64,
    grow: f64,
    shrink: f64,
    target: f64,
    frozen: bool,
    violation: f64,
    /// 排版后的 border-box 交叉尺寸（行方向）或高度（列方向）。
    border_cross: f64,
    /// 自然尺寸下生成的绘制命令；交叉轴拉伸需要重排时撤销。
    paint_range: std::ops::Range<usize>,
    /// 首行基线距项目上边框的距离；没有行盒时从下边框合成。
    baseline: Option<f64>,
    /// 末行基线距项目上边框的距离（`last baseline` 对齐与容器末基线）。
    last_baseline: Option<f64>,
    /// 列方向时的内容区宽度。
    cross_content: f64,
}

impl FlexItem {
    fn new(kind: FlexItemKind, order: i32) -> Self {
        Self {
            kind,
            order,
            main_mbp: 0.0,
            base: 0.0,
            hypothetical: 0.0,
            min_main: 0.0,
            max_main: f64::INFINITY,
            grow: 0.0,
            shrink: 1.0,
            target: 0.0,
            frozen: false,
            violation: 0.0,
            border_cross: 0.0,
            paint_range: 0..0,
            baseline: None,
            last_baseline: None,
            cross_content: 0.0,
        }
    }

    fn nodes(&self) -> Vec<NodeId> {
        match &self.kind {
            FlexItemKind::Element(c) => vec![*c],
            FlexItemKind::Anonymous(n) => n.clone(),
        }
    }
}

fn zero_rect() -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    }
}

fn apply_affine_to_rect(r: &mut Rect, sx: f64, sy: f64, tx: f64, ty: f64) {
    let x0 = sx * r.x + tx;
    let x1 = sx * (r.x + r.width) + tx;
    let y0 = sy * r.y + ty;
    let y1 = sy * (r.y + r.height) + ty;
    r.x = x0.min(x1);
    r.width = (x1 - x0).abs();
    r.y = y0.min(y1);
    r.height = (y1 - y0).abs();
}

/// CSS Text §8.1：段落的第一行在逻辑起点缩进，负值向外伸出。
/// 百分比在内在尺寸测量时按零处理，具体排版时使用包含块行内尺寸。
fn line_indent(style: &ComputedStyle, inline_size: f64, first: bool) -> f64 {
    if !first {
        return 0.;
    }
    let value = style
        .text_indent
        .resolve(inline_size.is_finite().then_some(inline_size));
    (value * 64.).trunc() / 64.
}

fn compute_horizontal_start_x(
    origin_x: f64,
    max_width: f64,
    aligned_width: f64,
    text_align: TextAlign,
    direction: Direction,
) -> f64 {
    // 行内内容溢出时按段落起始方向对齐，避免居中或尾对齐把行首推到不可见的一侧。
    let text_align = if aligned_width > max_width {
        TextAlign::Start
    } else {
        text_align
    };
    match text_align {
        TextAlign::Left => origin_x,
        TextAlign::Right => origin_x + (max_width - aligned_width),
        // 对齐 Blink `LayoutUnit` 居中整除：半余量向零截断到 1/64 px。
        TextAlign::Center => origin_x + (((max_width - aligned_width) * 0.5) * 64.0).trunc() / 64.0,
        TextAlign::Start | TextAlign::Justify => match direction {
            Direction::Ltr => origin_x,
            Direction::Rtl => origin_x + (max_width - aligned_width),
        },
        TextAlign::End => match direction {
            Direction::Ltr => origin_x + (max_width - aligned_width),
            Direction::Rtl => origin_x,
        },
    }
}

/// 块盒留给后继兄弟的块轴结束侧注解空白，对齐 Blink `BlockLayoutAlgorithm::Layout` 中
/// `SetBlockEndAnnotationSpace` 一段：只在末个流内内容留下正的空白（`content_end`）时设置，
/// 值为 `container_end_offset - (BorderScrollbarPadding().block_start + logical_block_offset
/// - space)`。`logical_block_offset` 已从边框盒起点量起，再加一次起始边框与内边距，于是
/// 结果等于空白加内容区余量（`extra`）与结束内边距，再减去起始边框与内边距，不低于零。
fn block_end_annotation_space(
    content_end: f64,
    extra: f64,
    end_padding: f64,
    start_edge: f64,
) -> f64 {
    if content_end <= 0.0 {
        return 0.0;
    }
    (content_end + extra + end_padding - start_edge).max(0.0)
}

fn record_inline_bound(bounds: &mut BTreeMap<NodeId, Rect>, elem: NodeId, rect: Rect) {
    bounds
        .entry(elem)
        .and_modify(|b| *b = union_rect(*b, rect))
        .or_insert(rect);
}

/// [`LayoutContext::overflow_break_floor`] 在行首前后整形的行内项数上限。字形簇（含音节重排合并的
/// 缅、高棉文簇）远短于此，限制只用于避免长串无空格文本在每次溢出时整段重新整形。
const OVERFLOW_CLUSTER_WINDOW: usize = 16;

fn prev_line_char(items: &[InlineItem], idx: usize) -> Option<char> {
    if idx == 0 {
        return None;
    }
    items[idx - 1].shaped_text.chars().next_back()
}

fn next_line_char(items: &[InlineItem], next_idx: usize) -> Option<char> {
    items.get(next_idx)?.shaped_text.chars().next()
}

// HarfBuzz 缓冲区前后文各最多保留的字符数，与整形缓存键的截断共用一个上限。
use crate::text::SHAPE_CONTEXT_CHARS;

/// 非文本项在 Blink 文本内容里的占位字符：`<br>` 为换行，其余原子项为 U+FFFC。
fn context_placeholder(item: &InlineItem) -> char {
    match item.payload {
        InlinePayload::ForcedBreak { .. } => '\n',
        _ => '\u{FFFC}',
    }
}

/// 一行（或一列、断行候选切片）在整段行内项里的两侧：行首之前与行尾之后的项。
///
/// Blink 先按整段文本内容整形再断行，断行后重整形的行（`ShapingLineBreaker::ShapeLine`）
/// 也只是取整段文本的 `[start, end)`，行外字符仍是 HarfBuzz 的 pre/post context。
/// 所以行首的字能看到上一行末尾的字符，行尾的字也能看到下一行开头的字符。
#[derive(Debug, Clone, Copy)]
struct ParagraphContext<'a> {
    /// 行首之前的整段项（逻辑顺序）。
    before: &'a [InlineItem],
    /// 行尾之后的整段项（含行尾被裁掉的空格）。
    after: &'a [InlineItem],
    /// 行内起点在制表位坐标系里的位置：Blink 断行器的 `position_` 从 `text-indent` 起算
    /// （`LineBreaker::PrepareNextLine`），制表位再加上浮动让出的偏移
    /// （`ComputeFloatOffset`，`TabAlignmentWithFloats` 已稳定）。只影响制表符前进量。
    tab_origin: f64,
}

impl<'a> ParagraphContext<'a> {
    /// 整段 `items` 中切片 `[start, end)` 的两侧。
    fn around(items: &'a [InlineItem], start: usize, end: usize) -> Self {
        let start = start.min(items.len());
        Self {
            before: &items[..start],
            after: items.get(end.max(start)..).unwrap_or(&[]),
            tab_origin: 0.0,
        }
    }

    /// 同一上下文，制表位起点改为 `origin`（缩进 + 浮动偏移）。
    fn with_tab_origin(self, origin: f64) -> Self {
        Self {
            tab_origin: origin,
            ..self
        }
    }
}

/// 子段 `items[first..end]` 两侧相邻项的文本，作 HarfBuzz 整形前后文。
///
/// 对齐 Blink：`HarfBuzzShaper` 持有整个行内格式化上下文的文本内容，分段整形时段外字符
/// 仍是 pre/post context，所以连写文字在不能合并整形的元素边界两侧照常取连接形。
/// 行内项取完后接着取 `para` 里行外的项，行首 / 行尾因此与段中位置一致。
/// 遇到非文本项时只放入它在文本内容里的占位字符并停止（占位字符不参与连写）。
fn line_shape_context(
    items: &[InlineItem],
    first: usize,
    end: usize,
    para: ParagraphContext<'_>,
) -> (String, String) {
    let mut before: Vec<char> = Vec::with_capacity(SHAPE_CONTEXT_CHARS);
    let line_before = items[..first.min(items.len())].iter().rev();
    'before: for item in line_before.chain(para.before.iter().rev()) {
        if !item.is_plain_text() {
            before.push(context_placeholder(item));
            break;
        }
        for ch in item.shaped_text.chars().rev() {
            if before.len() >= SHAPE_CONTEXT_CHARS {
                break 'before;
            }
            before.push(ch);
        }
    }
    before.truncate(SHAPE_CONTEXT_CHARS);
    before.reverse();
    let mut after: Vec<char> = Vec::with_capacity(SHAPE_CONTEXT_CHARS);
    let line_after = items.get(end..).unwrap_or(&[]).iter();
    'after: for item in line_after.chain(para.after.iter()) {
        if !item.is_plain_text() {
            after.push(context_placeholder(item));
            break;
        }
        for ch in item.shaped_text.chars() {
            if after.len() >= SHAPE_CONTEXT_CHARS {
                break 'after;
            }
            after.push(ch);
        }
    }
    after.truncate(SHAPE_CONTEXT_CHARS);
    (before.into_iter().collect(), after.into_iter().collect())
}

/// 将 HarfBuzz 整形字形的前进宽度按 cluster 映射到子段内的每个字素簇；
/// 当单个连字字形覆盖多个连续字素簇（如 `ff`、`fi`）时，仅在起始文本节点内均分给所跨非空字素簇。
fn distribute_glyph_advances(
    owner: impl Fn(usize) -> NodeId,
    glyphs: &[crate::text::ShapedGlyph],
    ranges: &[(usize, usize)],
    rtl: bool,
    vertical: bool,
) -> Vec<f64> {
    let n = ranges.len();
    let mut advs = vec![0.0_f64; n];
    if n == 0 || glyphs.is_empty() {
        return advs;
    }

    // 按逻辑顺序收集每个 HarfBuzz cluster 组对应的 `(起始 item 下标, 组总前进宽度)`。
    let mut groups: Vec<(usize, f64)> = Vec::new();
    let iter: Box<dyn Iterator<Item = &crate::text::ShapedGlyph>> = if rtl {
        Box::new(glyphs.iter().rev())
    } else {
        Box::new(glyphs.iter())
    };
    for g in iter {
        let Some(pos) = find_sub_item_for_byte(ranges, g.cluster_byte) else {
            continue;
        };
        let adv = g.inline_advance(vertical);
        if let Some(last) = groups.last_mut() {
            if last.0 == pos {
                last.1 += adv;
                continue;
            }
        }
        groups.push((pos, adv));
    }

    for (gi, &(start_pos, total_adv)) in groups.iter().enumerate() {
        let end_pos = groups.get(gi + 1).map_or(n, |&(next_pos, _)| next_pos);
        if end_pos <= start_pos + 1 {
            advs[start_pos] += total_adv;
            continue;
        }
        // 连字可以跨文本节点整形，但归第一个文本片段绘制。后续节点没有自己的
        // 字形，不应分走前进宽度。只在第一个节点内按非空字素分配插入位置。
        let first = owner(start_pos);
        let spanned: Vec<usize> = (start_pos..end_pos.min(n))
            .filter(|&p| ranges[p].0 < ranges[p].1)
            .take_while(|&p| owner(p) == first)
            .collect();
        if spanned.is_empty() {
            advs[start_pos] += total_adv;
        } else {
            let share = total_adv / (spanned.len() as f64);
            for p in spanned {
                advs[p] += share;
            }
        }
    }
    advs
}

fn find_sub_item_for_byte(ranges: &[(usize, usize)], byte: usize) -> Option<usize> {
    // 子段按逻辑次序追加，空项与上一项共用末端。按上界找首个覆盖字节的项。
    let index = ranges.partition_point(|&(_, end)| end <= byte);
    ranges
        .get(index)
        .filter(|&&(start, _)| start <= byte)
        .map(|_| index)
        .or_else(|| ranges.iter().rposition(|&(s, e)| s < e))
}

fn trim_trailing_spaces(items: &[InlineItem], start: usize, mut end: usize) -> usize {
    while end > start && items[end - 1].is_space() {
        end -= 1;
    }
    end
}

/// 断行时判断「能否放下」所用的行尾：在 [`trim_trailing_spaces`] 的基础上，再让行尾的
/// U+3000 悬挂（CSS Text 3 §4.1.3 第 4 步：行尾的其他空格分隔符悬挂；Blink
/// `IsOtherSpaceSeparator` 只认 U+3000）。悬挂的 U+3000 仍留在行内正常排布，只是不计入
/// 行宽判断；其后若还有可折叠空白，一并跳过。
fn hang_trailing_white_space(items: &[InlineItem], buf: &str, start: usize, end: usize) -> usize {
    let mut end = trim_trailing_spaces(items, start, end);
    while end > start
        && buf.get(items[end - 1].buf_start..items[end - 1].buf_end) == Some("\u{3000}")
    {
        end = trim_trailing_spaces(items, start, end - 1);
    }
    end
}

/// 因溢出而软折行时，Blink 实际的行尾：断行机会前若是一串空白，行先断在这串空白开头，
/// 再由行尾空白处理决定吞掉多少。
///
/// Blink `ShapingLineBreaker::PreviousBreakOpportunity` 取到断行机会后，若其前一字符是
/// `IsBreakableSpace`（空格、制表符、换行或 `IsOtherSpaceSeparator` 即 U+3000），用
/// `FindNonHangableEnd` 向前跳过整串这类字符，`ShapeLine` 把断点改到这串的开头
/// （`max(start + 1, non_hangable_run_end)`）。随后 `LineBreaker::HandleTrailingSpaces`
/// 从这里接着处理：
/// - 开头是可折叠空格（`ShouldCollapseWhiteSpaces` 且不是 U+3000）：只跳过这一个空格
///   （折叠后只剩一个），其后的 U+3000 留到下一行行首；
/// - 开头是 U+3000 或保留的空白：整串空白与 U+3000 悬挂在本行。
///
/// 所以 `山␠\u{3000}川` 在「山␠\u{3000}」放得下、「川」放不下时断成 `山␠|\u{3000}川`，
/// 而 `空\u{3000}␠\u{3000}青` 整串悬挂、断在「青」前。
fn break_at_non_hangable_run_end(
    items: &[InlineItem],
    buf: &str,
    line_start: usize,
    end: usize,
) -> usize {
    let breakable_space = |item: &InlineItem| {
        item.is_space()
            || (item.is_plain_text()
                && matches!(
                    buf.get(item.buf_start..item.buf_end),
                    Some(" " | "\t" | "\u{3000}")
                ))
    };
    let mut run_start = end;
    while run_start > 0 && breakable_space(&items[run_start - 1]) {
        run_start -= 1;
    }
    let run_start = run_start.max(line_start + 1);
    if run_start < end && items[run_start].is_space() {
        run_start + 1
    } else {
        end
    }
}

fn order_vertical_sides<T>(is_lr: bool, right: T, left: T) -> (T, T) {
    if is_lr {
        (left, right)
    } else {
        (right, left)
    }
}

fn resolve_vertical_end_margin(
    has_flow_child: bool,
    has_end_barrier: bool,
    cursor_b: f64,
    prev_end: f64,
    self_end: f64,
) -> (f64, f64) {
    if !has_flow_child {
        (0.0, self_end)
    } else if has_end_barrier {
        (cursor_b + prev_end, self_end)
    } else {
        (cursor_b, collapse_margins(self_end, prev_end))
    }
}

/// 浮动相关几何比较的容差（坐标都在 1/64 网格上，只需吸收浮点误差）。
const FLOW_EPS: f64 = 1e-9;

/// 流内条目边框盒顶相对本盒临时原点的位置：清除 / 避让强制的位置，与本盒折叠时贴住
/// 内容顶，否则为当前位置加上待折叠的外边距。
fn entry_rel_y(
    forced: Option<f64>,
    collapses_with_self: bool,
    cursor: f64,
    pending: MarginStrut,
) -> f64 {
    match forced {
        Some(rel) => rel,
        None if collapses_with_self => 0.0,
        None => cursor + pending.value(),
    }
}

fn collapse_margins(a: f64, b: f64) -> f64 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a <= 0.0 && b <= 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

fn union_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    Rect {
        x: x0,
        y: y0,
        width: snap_layout_unit(x1 - x0),
        height: snap_layout_unit(y1 - y0),
    }
}

#[cfg(test)]
mod advance_tests {
    use super::distribute_glyph_advances;
    use crate::text::ShapedGlyph;

    #[test]
    fn advance_belongs_to_first_text_fragment_of_a_shaping_cluster() {
        for (text, owners, expected) in [
            ("👩‍💻", vec![0, 1, 1], vec![24., 0., 0.]),
            ("🇯🇵", vec![0, 1], vec![24., 0.]),
            ("စာ", vec![0, 1], vec![24., 0.]),
            ("စာ", vec![0, 0], vec![12., 12.]),
            ("fi", vec![0, 0], vec![12., 12.]),
            ("fi", vec![0, 1], vec![24., 0.]),
            ("ffi", vec![0, 0, 1], vec![12., 12., 0.]),
        ] {
            let ranges: Vec<_> = text
                .char_indices()
                .map(|(i, c)| (i, i + c.len_utf8()))
                .collect();
            let glyph = ShapedGlyph {
                glyph_id: 1,
                cluster_byte: 0,
                x_advance: 24.,
                y_advance: -24.,
                x_offset: 0.,
                y_offset: 0.,
                synthetic_size: None,
                unsafe_to_break: false,
            };
            for (rtl, vertical) in [(false, false), (true, false), (false, true)] {
                assert_eq!(
                    distribute_glyph_advances(
                        |pos| owners[pos],
                        std::slice::from_ref(&glyph),
                        &ranges,
                        rtl,
                        vertical
                    ),
                    expected
                );
            }
        }
    }

    fn glyph_with_adv(cluster_byte: usize, x_advance: f64) -> ShapedGlyph {
        ShapedGlyph {
            glyph_id: 1,
            cluster_byte,
            x_advance,
            y_advance: 0.0,
            x_offset: 0.0,
            y_offset: 0.0,
            synthetic_size: None,
            unsafe_to_break: false,
        }
    }

    /// `parts` 为（文本节点, 字素簇），返回每簇分到的前进宽度。
    fn advances_for_parts(parts: &[(usize, &str)], glyphs: &[ShapedGlyph], rtl: bool) -> Vec<f64> {
        let mut end = 0;
        let ranges: Vec<_> = parts
            .iter()
            .map(|(_, text)| {
                let start = end;
                end += text.len();
                (start, end)
            })
            .collect();
        let owners: Vec<_> = parts.iter().map(|&(owner, _)| owner).collect();
        distribute_glyph_advances(|pos| owners[pos], glyphs, &ranges, rtl, false)
    }

    #[test]
    fn ligature_within_a_text_node_is_shared_evenly() {
        assert_eq!(
            advances_for_parts(
                &[(1, "f"), (1, "f"), (1, "i")],
                &[glyph_with_adv(0, 30.0)],
                false
            ),
            [10.0, 10.0, 10.0]
        );
        // 零长的软连字符不占份额。
        assert_eq!(
            advances_for_parts(
                &[(1, "f"), (1, ""), (1, "i")],
                &[glyph_with_adv(0, 30.0)],
                false
            ),
            [15.0, 0.0, 15.0]
        );
        assert_eq!(
            advances_for_parts(&[(1, "စ"), (1, "ာ")], &[glyph_with_adv(0, 18.0)], false),
            [9.0, 9.0]
        );
    }

    #[test]
    fn advance_stays_in_the_text_node_where_the_glyph_starts() {
        // 高棉文 coeng、缅文介音与独立字素簇的元音、藏文叠字、emoji ZWJ 序列与旗帜。
        for parts in [
            &[(1, "ស"), (2, "្"), (2, "ត្រី")][..],
            &[(1, "က"), (2, "ျွ")],
            &[(1, "စ"), (2, "ာ")],
            &[(1, "ས"), (2, "ྐྱ"), (3, "ོ")],
            &[(1, "👩"), (2, "\u{200d}"), (2, "💻")],
            &[(1, "🇯"), (2, "🇵")],
        ] {
            let got = advances_for_parts(parts, &[glyph_with_adv(0, 24.0)], false);
            assert_eq!(got[0], 24.0, "{parts:?}");
            assert!(got[1..].iter().all(|&a| a == 0.0), "{parts:?}: {got:?}");
        }
        // 起始节点内有两簇时，两簇均分，后一节点仍为 0。
        assert_eq!(
            advances_for_parts(
                &[(1, "f"), (1, "f"), (2, "i")],
                &[glyph_with_adv(0, 30.0)],
                false
            ),
            [15.0, 15.0, 0.0]
        );
    }

    #[test]
    fn rtl_glyphs_follow_logical_order() {
        // 视觉顺序的字形：后一个字母在前；另一节点里的组合记号不分走底字的宽度。
        assert_eq!(
            advances_for_parts(
                &[(1, "ب"), (2, "\u{64e}"), (3, "ت")],
                &[glyph_with_adv(4, 9.0), glyph_with_adv(0, 7.0)],
                true
            ),
            [7.0, 0.0, 9.0]
        );
    }
}
