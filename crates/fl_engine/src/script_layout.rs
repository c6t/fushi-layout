//! 词典脚本的同步布局提供者：实现 [`fl_script::LayoutProvider`]，让脚本读到的几何与计算样式
//! 来自本引擎的真实排版（CSSOM View 的「读几何前先同步布局」）。
//!
//! 每次布局：按渲染同一套矩阵参数（视口、字号、注入方式）排一遍版，取 `fl-tree/2` 转储里的
//! border box、引擎的脚本几何补充（行内盒逐行片段、夹取后的滚动偏移，[`ScriptGeometry`]）；
//! 边框宽度与 `getComputedStyle` 的已解析长属性直接取排版时那次层叠的计算样式（简写由
//! `fl_script::shorthand` 从长属性拼出），不另外层叠。结果按元素路径（`fl_tree::BoxNode::path`
//! 口径）交给 `fl_script`，与脚本 DOM 的节点一一对应。
//!
//! 计算样式与 [`ScriptGeometry`] 都以排版所用、已做矩阵注入的同一棵 DOM 为准，所以几何的键
//! （源 DOM 节点）可以直接按元素路径查到。
//!
//! 只依赖输入 HTML 与构造时给定的参数：同一份文档在各平台得到逐字节相同的结果。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use fl_script::{ElementLayout, LayoutProvider, LayoutRect, LayoutSnapshot};
use fl_tree::BoxNode;

use crate::dom::{DomTree, NodeId, NodeKind};
use crate::export::ScriptGeometry;
use crate::fragments::Rect;
use crate::glyph_metrics::{self, GlyphMetricsBackend};
use crate::pipeline::{layout_for_script, Axes};
use crate::style::{
    BoxSizing, ComputedStyle, Direction, Display, FlexDirection, HangingPunctuation, Hyphens,
    LengthOrAuto, LengthPercentage, LineBreak, LineGrid, LineHeight, LineSnap, ListStylePosition,
    ListStyleType, MaxSize, MinSize, Overflow, OverflowWrap, Position, PunctuationStyle,
    RubyOverhang, TextAlign, TextAutospace, TextCombineUpright, TextSpacingTrim, TextTransform,
    WhiteSpace, WordBreak, WritingMode,
};
use crate::RenderOptions;

/// 矩阵层序注入元素的标记属性：它不计入元素路径（export、script_layout、container_query 共用）。
pub(crate) const MATRIX_LAYER_MARKER: &str = "data-fl-matrix-layer-order";

/// 记住最近这么多份文档的布局（布局是 HTML 的纯函数；交互步骤每步都从头重放脚本，
/// 前面步骤的中间状态会反复出现）。
const MEMO_ENTRIES: usize = 32;
#[path = "script_scroll.rs"]
pub(crate) mod script_scroll;
use fl_script::{PaintHitTest, ViewLayout};
use script_scroll::Feedback;

/// 只保存当前文档的命中图和源元素路径，不保存脚本 DOM 或节点句柄。
#[derive(Debug)]
struct ScriptHits {
    map: crate::transform3d::HitMap,
    paths: HashMap<NodeId, String>,
}

impl PaintHitTest for ScriptHits {
    fn paths_at(&self, point: [f64; 2], first_only: bool) -> Vec<&str> {
        let mut targets = Vec::new();
        for (region, _) in self.map.regions_at(point) {
            let Some(path) = self.paths.get(&region.node) else {
                continue;
            };
            // 同一源元素的多个相邻片段只交付一次。
            if targets.last().copied() != Some(path.as_str()) {
                targets.push(path.as_str());
            }
            if first_only {
                break;
            }
        }
        targets
    }
}

/// 以给定矩阵参数排版的布局提供者（矩阵轴与渲染相同，见 [`EngineLayout::with_axes`]）。
#[derive(Debug, Clone)]
pub struct EngineLayout {
    base_dir: PathBuf,
    opts: RenderOptions,
    /// 矩阵轴：书写模式、主题、界面缩放（`pipeline::Axes` 的自有副本）。
    writing_mode: String,
    theme: String,
    scale: f64,
    /// 构造线程的字形度量后端。后端是线程局部的（`glyph_metrics::set_backend`），而排版在脚本
    /// 会话的工作线程里同步调用，那里只有初始后端；不带过去，脚本读到的几何会按另一种前进宽度
    /// 断行，与渲染不一致（`--glyph-metrics freetype` 时实测断行不同）。
    glyph_metrics: GlyphMetricsBackend,
    package: Option<crate::local_resource::ResourceRoot>,
    pointers: crate::style::Pointers,
    srcdoc: bool,
    default_lang: Option<String>,
    host_matrix_css: Option<String>,
    memo: Arc<Mutex<Vec<(String, ViewLayout)>>>,
}

impl EngineLayout {
    /// 默认矩阵轴（横排、浅色、原始缩放）。
    pub fn new(base_dir: PathBuf, opts: RenderOptions) -> Self {
        Self::with_axes(base_dir, opts, &Axes::default())
    }

    /// 按给定矩阵轴排版：与渲染同一组轴，脚本读到的几何、颜色与参考端注入矩阵后的一致。
    pub fn with_axes(base_dir: PathBuf, opts: RenderOptions, axes: &Axes<'_>) -> Self {
        Self {
            base_dir,
            opts,
            writing_mode: axes.writing_mode.to_owned(),
            theme: axes.theme.to_owned(),
            scale: axes.scale,
            glyph_metrics: glyph_metrics::backend(),
            package: None,
            pointers: crate::style::Pointers::file_input(),
            srcdoc: false,
            default_lang: None,
            host_matrix_css: None,
            memo: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// 交互主文档只按宿主给出的包读取资源。保留返回的读权限直到本次调用完成。
    pub fn for_package(
        base_dir: PathBuf,
        opts: RenderOptions,
        axes: &Axes<'_>,
        root: &crate::local_resource::ResourceRoot,
    ) -> Option<(Self, crate::local_resource::ScriptReads)> {
        let (package, reads) = root.script_resources()?;
        let mut layout = Self::with_axes(base_dir, opts, axes);
        layout.package = Some(package);
        Some((layout, reads))
    }

    /// 保持同步读取与最终绘制使用相同的指针环境。改变能力后不得复用旧样式。
    pub fn with_pointers(mut self, pointers: crate::style::Pointers) -> Self {
        self.pointers = pointers;
        self.memo = Default::default();
        self
    }

    /// 保持同步读取与最终绘制使用相同的文档级默认语种回退。改变默认语种后不得复用旧样式。
    pub fn with_default_lang(mut self, default_lang: Option<String>) -> Self {
        self.default_lang = default_lang;
        self.memo = Default::default();
        self
    }

    /// 保持同步读取与最终绘制使用相同的宿主排版矩阵 CSS 规则。改变矩阵规则后不得复用旧样式。
    pub fn with_host_matrix_css(mut self, host_matrix_css: Option<String>) -> Self {
        self.host_matrix_css = host_matrix_css;
        self.memo = Default::default();
        self
    }

    /// 子文档保留当前脚本调用的临时读权限与设备环境。主文档的默认语种和宿主样式不穿透框架。
    pub fn package_child(&self, dir: PathBuf, srcdoc: bool) -> Option<Self> {
        self.package.as_ref()?;
        let mut child = self.clone();
        child.base_dir = dir;
        child.srcdoc = srcdoc;
        child.default_lang = None;
        child.host_matrix_css = None;
        child.memo = Default::default();
        Some(child)
    }

    fn compute(
        &self,
        html: &str,
        frames: Option<&mut HashMap<String, [f64; 2]>>,
    ) -> Result<ViewLayout, String> {
        let mut rules = BTreeMap::new();
        let mut paths = HashMap::new();
        let hit_map = std::cell::Cell::default();
        let snapshot = self.snapshot_with(
            html,
            Feedback {
                frames,
                rules: &mut rules,
                paths: &mut paths,
                hit_map: &hit_map,
            },
        )?;
        Ok(ViewLayout {
            scroll: Some(script_scroll::resolve(&snapshot, rules)),
            hits: Some(Arc::new(ScriptHits {
                map: hit_map.into_inner(),
                paths,
            })),
            snapshot,
        })
    }

    fn snapshot_with(&self, html: &str, feedback: Feedback<'_>) -> Result<LayoutSnapshot, String> {
        if self.package.is_some() && html.len() > 4 * 1024 * 1024 {
            return Err("同步排版文档超限".into());
        }
        let viewport = [self.opts.viewport_width, self.opts.viewport_height];
        if viewport.contains(&0.) {
            return Ok(LayoutSnapshot {
                viewport,
                ..Default::default()
            });
        }
        let mut document = DomTree::parse_document(html);
        if self.srcdoc {
            document.mode = html5ever::interface::QuirksMode::NoQuirks;
        }
        document.dom.set_default_lang(self.default_lang.as_deref());
        document
            .dom
            .set_host_matrix_css(self.host_matrix_css.as_deref());
        let axes = Axes {
            writing_mode: &self.writing_mode,
            theme: &self.theme,
            scale: self.scale,
        };
        let (output, styled_dom, styles) = glyph_metrics::with_backend(self.glyph_metrics, || {
            layout_for_script(
                document,
                &self.base_dir,
                feedback,
                &self.opts,
                &axes,
                self.package.as_ref(),
                self.pointers,
            )
        })?;
        let paths = element_paths(&styled_dom);
        let mut elements = HashMap::new();
        collect(
            &output.layout_dump.root,
            &Inputs {
                paths: &paths,
                styles: &styles,
                dom: &styled_dom,
                geometry: &output.script_geometry,
            },
            (true, false),
            &mut elements,
        );
        Ok(LayoutSnapshot {
            viewport: [self.opts.viewport_width, self.opts.viewport_height],
            elements,
            viewport_scroll: output.script_geometry.viewport_scroll,
            viewport_scroll_range: output.script_geometry.viewport_scroll_range,
        })
    }
}

impl EngineLayout {
    fn measured(
        &self,
        html: &str,
        frames: Option<&mut HashMap<String, [f64; 2]>>,
    ) -> Result<ViewLayout, String> {
        if self.package.is_some() {
            // 宿主会话只保留脚本桥的最近一次快照，避免积累 32 份动态页面。
            return self.compute(html, frames);
        }
        if let Ok(memo) = self.memo.lock() {
            if let Some((_, hit)) = memo.iter().find(|(k, _)| k == html) {
                return Ok(hit.clone());
            }
        }
        let snapshot = self.compute(html, None)?;
        if let Ok(mut memo) = self.memo.lock() {
            if memo.len() >= MEMO_ENTRIES {
                memo.remove(0);
            }
            memo.push((html.to_owned(), snapshot.clone()));
        }
        Ok(snapshot)
    }
}

impl LayoutProvider for EngineLayout {
    fn layout(&self, html: &str) -> Result<LayoutSnapshot, String> {
        self.measured(html, None).map(|v| v.snapshot)
    }
    fn layout_with_frames(
        &self,
        html: &str,
        frames: &mut HashMap<String, [f64; 2]>,
    ) -> Result<LayoutSnapshot, String> {
        self.measured(html, Some(frames)).map(|v| v.snapshot)
    }

    fn layout_with_scroll(
        &self,
        html: &str,
        frames: &mut HashMap<String, [f64; 2]>,
    ) -> Result<(LayoutSnapshot, Option<fl_script::scroll_view::Context>), String> {
        self.measured(html, Some(frames))
            .map(|v| (v.snapshot, v.scroll))
    }

    fn layout_for_view(
        &self,
        html: &str,
        frames: &mut HashMap<String, [f64; 2]>,
    ) -> Result<ViewLayout, String> {
        self.measured(html, Some(frames))
    }

    fn resized(&self, [width, height]: [f64; 2]) -> Option<Arc<dyn LayoutProvider>> {
        self.package.as_ref()?;
        let mut next = self.clone();
        next.opts.viewport_width = width;
        next.opts.viewport_height = height;
        next.memo = Default::default();
        Some(Arc::new(next))
    }

    fn media_text(&self, query: &str) -> String {
        crate::style::media::MediaQueryList::serialize(
            query,
            &crate::pipeline::script_media_env(&self.opts).with_pointers(self.pointers),
        )
    }

    fn transition_value(
        &self,
        property: &str,
        from: &str,
        to: &str,
        progress: f64,
        color: Option<&str>,
    ) -> Option<String> {
        crate::style::animation::transition_value(property, from, to, progress, color)
    }

    fn specified_style_value(&self, name: &str, value: &str) -> Option<String> {
        if crate::style::presentation::canonical(name).is_some() {
            return crate::style::presentation::specified(name, value);
        }
        Some(fl_script::shorthand::specified_value(name, value))
    }

    /// `matchMedia`：与样式级联同一份媒体查询实现（`style::media`）与同一个环境
    /// （[`crate::pipeline::script_media_env`]）。
    fn supports_condition(&self, query: &str) -> bool {
        crate::style::supports::enabled(query)
    }

    fn match_media(&self, query: &str) -> bool {
        crate::style::media::MediaQueryList::parse(query)
            .matches(&crate::pipeline::script_media_env(&self.opts).with_pointers(self.pointers))
    }
}

/// 先分配所有结果，再借用各自的槽位。未生成布局盒的子窗口保持零视口。
pub(crate) fn frame_sizes<'a>(
    dom: &DomTree,
    frames: &'a mut HashMap<String, [f64; 2]>,
) -> crate::layout::FrameSizes<'a> {
    frames.clear();
    if !(0..dom.nodes.len()).any(|id| dom.tag_name(id) == Some("iframe")) {
        return Default::default();
    }
    let paths = element_paths(dom);
    for (path, &id) in &paths {
        if dom.tag_name(id) == Some("iframe") {
            frames.insert(path.clone(), [0.; 2]);
        }
    }
    frames
        .iter_mut()
        .map(|(path, size)| (paths[path], std::cell::Cell::from_mut(size)))
        .collect()
}

fn path_element(dom: &DomTree, id: NodeId) -> bool {
    matches!(dom.node(id).kind, NodeKind::Element { .. })
        && dom.attr(id, MATRIX_LAYER_MARKER).is_none()
}

impl DomTree {
    /// 反查单一命中元素的脚本路径。跳过内部注入的样式标记，与整表导出使用同一判定。
    pub fn element_path(&self, mut id: NodeId) -> Option<String> {
        let root = self.document_element()?;
        let mut indices = Vec::new();
        while id != root {
            let parent = self.nodes.get(id)?.parent?;
            let index = self
                .node(parent)
                .children
                .iter()
                .filter(|&&child| path_element(self, child))
                .position(|&child| child == id)?;
            indices.push(index.to_string());
            id = parent;
        }
        indices.reverse();
        Some(indices.join("/"))
    }
}

/// 元素路径 → 节点（从 `<html>` 起，每层取「在父元素的元素子节点里的下标」）。
pub(crate) fn element_paths(dom: &DomTree) -> HashMap<String, NodeId> {
    let mut out = HashMap::new();
    let Some(root) = dom.document_element() else {
        return out;
    };
    let mut stack: Vec<(NodeId, String)> = vec![(root, String::new())];
    while let Some((id, path)) = stack.pop() {
        let mut index = 0usize;
        for &child in &dom.node(id).children {
            if !path_element(dom, child) {
                continue;
            }
            let child_path = if path.is_empty() {
                index.to_string()
            } else {
                format!("{path}/{index}")
            };
            stack.push((child, child_path));
            index += 1;
        }
        out.insert(path, id);
    }
    out
}

/// `getBoundingClientRect` / `getClientRects` 的取值精度：Blink 由 `AbsoluteQuads` 的 `gfx::QuadF`
/// 求包围盒（`QuadF::BoundingBox`，四边与宽高都是 `float`），再由 `DOMRect::FromRectF` 转成 double。
/// 布局单位（1/64 px）的坐标在 `f32` 里精确，只有旋转、斜切等一般变换映射出的边会被舍入。
fn client_rect_f32(r: &LayoutRect) -> LayoutRect {
    let (left, top) = (r.x as f32, r.y as f32);
    let (right, bottom) = ((r.x + r.width) as f32, (r.y + r.height) as f32);
    LayoutRect {
        x: f64::from(left),
        y: f64::from(top),
        width: f64::from(right - left),
        height: f64::from(bottom - top),
    }
}

fn rect(r: &fl_tree::Rect) -> LayoutRect {
    LayoutRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

/// 一个盒子及其后代（未被裁剪的部分）覆盖到的最右 / 最下边（可滚动溢出的来源）。
fn overflow_extent(
    node: &BoxNode,
    paths: &HashMap<String, NodeId>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> (f64, f64) {
    let r = &node.rect;
    let mut right = r.x + r.width;
    let mut bottom = r.y + r.height;
    let clips = paths
        .get(&node.path)
        .and_then(|id| styles.get(id))
        .is_some_and(|s| s.overflow_x != Overflow::Visible || s.overflow_y != Overflow::Visible);
    if !clips {
        let (cr, cb) = content_extent(node, paths, styles);
        right = right.max(cr);
        bottom = bottom.max(cb);
    }
    (right, bottom)
}

/// 子盒子与直接文本的覆盖范围（不含自身边框盒）。
fn content_extent(
    node: &BoxNode,
    paths: &HashMap<String, NodeId>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> (f64, f64) {
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for run in &node.texts {
        for cluster in &run.clusters {
            for r in &cluster.rects {
                right = right.max(r.x + r.width);
                bottom = bottom.max(r.y + r.height);
            }
        }
    }
    for child in &node.children {
        // 没有盒子的后代（display: none）转储为零矩形，不计入溢出。
        if child.rect.width == 0.0 && child.rect.height == 0.0 && child.children.is_empty() {
            continue;
        }
        let (cr, cb) = overflow_extent(child, paths, styles);
        right = right.max(cr);
        bottom = bottom.max(cb);
    }
    (right, bottom)
}

/// [`collect`] 的只读输入。
struct Inputs<'a> {
    paths: &'a HashMap<String, NodeId>,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    dom: &'a DomTree,
    geometry: &'a ScriptGeometry,
}

/// 元素自身带视觉变换（`transform` 列表、独立变换属性或旋转表面）。
fn has_visual_transform(s: &ComputedStyle) -> bool {
    !s.transforms.is_empty()
        || s.rotated_surface.is_some()
        || s.transform3d().is_some_and(|t| t.has_transform())
}

/// `(ancestors_rendered, in_transform)`：祖先都生成盒子；祖先（含自身之上）有视觉变换。
fn collect(
    node: &BoxNode,
    inp: &Inputs<'_>,
    (ancestors_rendered, ancestors_transformed): (bool, bool),
    out: &mut HashMap<String, ElementLayout>,
) {
    let id = inp.paths.get(&node.path).copied();
    let style = id.and_then(|id| inp.styles.get(&id));
    let rendered = ancestors_rendered && style.is_some_and(|s| s.display != Display::None);
    let has_box = rendered && style.is_some_and(|s| s.display != Display::Contents);
    let border = style.map_or([0.0; 4], |s| s.border_width);
    let client_box = rect(&node.rect);
    // 变换子树里的元素：offset* / client* / 已解析的 width、height 取变换前的布局盒
    // （ScriptGeometry::layout_rects）；getBoundingClientRect 仍取转储里变换后的包围盒。
    let transformed = ancestors_transformed || style.is_some_and(has_visual_transform);
    let layout_box = id
        .filter(|_| transformed && has_box)
        .and_then(|id| inp.geometry.layout_rects.get(&id))
        .map(|r| LayoutRect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        });
    let border_box = layout_box.unwrap_or(client_box);
    let padding_w = (border_box.width - border[1] - border[3]).max(0.0);
    let padding_h = (border_box.height - border[0] - border[2]).max(0.0);
    let (cr, cb) = content_extent(node, inp.paths, inp.styles);
    let origin_x = client_box.x + border[3];
    let origin_y = client_box.y + border[0];
    // 引擎已把被滚动的后代平移 (−x, −y)：可滚动溢出按未滚动的位置算，要把偏移加回来。
    let scroll_offset = id
        .and_then(|id| inp.geometry.scroll_offsets.get(&id))
        .copied()
        .unwrap_or([0.0, 0.0]);
    // 滚动容器的取值区间与可滚动溢出尺寸由引擎按滚动原点算好（scroll_offset.rs）：与夹取同一口径
    // （含末端内边距、RTL / 竖排向负方向的溢出、滚动条与稳定槽）。
    let scroll_range = id
        .and_then(|id| inp.geometry.scroll_ranges.get(&id))
        .copied()
        .filter(|_| has_box);
    let scroll_size = match id.and_then(|id| inp.geometry.scroll_sizes.get(&id)) {
        Some(&size) if scroll_range.is_some() => size,
        _ if has_box && scroll_range.is_none() => [
            padding_w.max(cr - origin_x + scroll_offset[0]),
            padding_h.max(cb - origin_y + scroll_offset[1]),
        ],
        _ => [0.0, 0.0],
    };
    let fragments = match id.and_then(|id| inp.geometry.fragments.get(&id)) {
        Some(parts) if has_box && parts.len() > 1 => parts
            .iter()
            .map(|r| {
                client_rect_f32(&LayoutRect {
                    x: r.x,
                    y: r.y,
                    width: r.width,
                    height: r.height,
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    let style_map = match (style, id) {
        (Some(s), Some(id)) => resolved_style(s, inp.dom, id, has_box.then_some(&border_box)),
        _ => BTreeMap::new(),
    };
    out.insert(
        node.path.clone(),
        ElementLayout {
            has_box,
            border_box: if has_box {
                client_rect_f32(&client_box)
            } else {
                LayoutRect::default()
            },
            layout_box,
            fragments,
            border,
            scroll_size,
            style: style_map,
            scroll_offset: if has_box { scroll_offset } else { [0.0, 0.0] },
            scroll_range: scroll_range.unwrap_or_default(),
            scrollbar: id
                .and_then(|id| inp.geometry.scrollbars.get(&id))
                .copied()
                .filter(|_| has_box)
                .unwrap_or_default(),
        },
    );
    for child in &node.children {
        collect(child, inp, (rendered, transformed), out);
    }
}

/// CSS 数值序列化（Blink `String::Number`：至多 6 位有效数字，去掉末尾的 0）。不用超越函数。
fn css_number(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let mut int_digits = 0i32;
    let mut a = v.abs();
    while a >= 1.0 {
        a /= 10.0;
        int_digits += 1;
    }
    let decimals = (6 - int_digits).clamp(0, 6) as usize;
    let mut s = format!("{v:.decimals$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".to_owned();
    }
    s
}

fn px(v: f64) -> String {
    format!("{}px", css_number(v))
}

/// `rgb()` / `rgba()`：alpha 取能经 8 位往返的最短两位小数，否则三位（Blink 的颜色序列化）。
fn css_color(c: [u8; 4]) -> String {
    if c[3] == 255 {
        return format!("rgb({}, {}, {})", c[0], c[1], c[2]);
    }
    let a = f64::from(c[3]) / 255.0;
    let two = (a * 100.0).round() / 100.0;
    let alpha = if (two * 255.0).round() as u8 == c[3] {
        css_number(two)
    } else {
        css_number((a * 1000.0).round() / 1000.0)
    };
    format!("rgba({}, {}, {}, {alpha})", c[0], c[1], c[2])
}

fn length_or_auto(v: LengthOrAuto) -> String {
    match v {
        LengthOrAuto::Auto => "auto".to_owned(),
        LengthOrAuto::Px(p) => px(p),
        LengthOrAuto::Percent(p) => format!("{}%", css_number(p)),
        LengthOrAuto::Cqw(p) => format!("{}cqw", css_number(p)),
        LengthOrAuto::Calc { percent, px: p } => {
            format!("calc({}% + {})", css_number(percent), px(p))
        }
    }
}

fn length_percentage(v: &LengthPercentage) -> String {
    match v {
        LengthPercentage::Px(p) => px(*p),
        LengthPercentage::Percent(p) => format!("{}%", css_number(*p)),
        LengthPercentage::Expr(expr) => expr.raw.clone(),
    }
}

fn display_keyword(s: &ComputedStyle) -> String {
    let inline = matches!(s.display, Display::Inline | Display::InlineBlock);
    let role = format!("{:?}", s.table.role);
    let table = match role.as_str() {
        "Table" => Some(if inline { "inline-table" } else { "table" }),
        "Group" => Some("table-row-group"),
        "Header" => Some("table-header-group"),
        "Footer" => Some("table-footer-group"),
        "Row" => Some("table-row"),
        "Cell" => Some("table-cell"),
        "Caption" => Some("table-caption"),
        _ => None,
    };
    if let (Some(t), false) = (table, s.display == Display::None) {
        return t.to_owned();
    }
    if s.grid.active && s.display != Display::None {
        return if inline { "inline-grid" } else { "grid" }.to_owned();
    }
    match s.display {
        Display::None => "none",
        Display::Block if s.flow_root => "flow-root",
        Display::Block => "block",
        Display::ListItem => "list-item",
        Display::Inline => "inline",
        Display::InlineBlock => "inline-block",
        Display::Flex => "flex",
        Display::InlineFlex => "inline-flex",
        Display::Contents => "contents",
        Display::Ruby => "ruby",
        Display::RubyText => "ruby-text",
    }
    .to_owned()
}

fn overflow_keyword(o: Overflow) -> &'static str {
    match o {
        Overflow::Visible => "visible",
        Overflow::Clip => "clip",
        Overflow::Hidden => "hidden",
        Overflow::Scroll => "scroll",
        Overflow::Auto => "auto",
    }
}

/// 字体族名序列化：通用族与合法标识符原样，其余（含空格等）加双引号（Blink 的 font-family 序列化）。
fn font_family(families: &[String]) -> String {
    const GENERIC: &[&str] = &[
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "math",
        "emoji",
        "fangsong",
        "ui-serif",
        "ui-sans-serif",
        "ui-monospace",
        "ui-rounded",
        "-webkit-body",
    ];
    families
        .iter()
        .map(|f| {
            let ident = !f.is_empty()
                && !f.starts_with(|c: char| c.is_ascii_digit())
                && f.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii());
            if GENERIC.contains(&f.as_str()) || ident {
                f.clone()
            } else {
                format!("\"{}\"", f.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn min_size(v: MinSize) -> String {
    match v {
        MinSize::Auto => "auto".to_owned(),
        MinSize::Px(p) => px(p),
        MinSize::Percent(p) => format!("{}%", css_number(p)),
        MinSize::Cqw(p) => format!("{}cqw", css_number(p)),
        MinSize::MinContent => "min-content".to_owned(),
        MinSize::MaxContent => "max-content".to_owned(),
    }
}

fn max_size(v: MaxSize) -> String {
    match v {
        MaxSize::None => "none".to_owned(),
        MaxSize::Px(p) => px(p),
        MaxSize::Percent(p) => format!("{}%", css_number(p)),
        MaxSize::Cqw(p) => format!("{}cqw", css_number(p)),
        MaxSize::MinContent => "min-content".to_owned(),
        MaxSize::MaxContent => "max-content".to_owned(),
        MaxSize::FitContent => "fit-content".to_owned(),
    }
}

/// `transform` 的已解析值（Blink `ComputedStyleUtils::ResolvedTransform`）：没有盒子或没有变换函数时为
/// `none`；否则以参照盒（`transform-box`）解析百分比，只取 `transform` 列表本身（不含 `transform-origin`
/// 与独立的 `translate` / `rotate` / `scale`），二维矩阵写成 `matrix()`，否则 `matrix3d()`
/// （`ComputedStyleUtils::ValueForTransform`）。动画中的值来自级联里插回的动画声明。
fn resolved_transform(s: &ComputedStyle, border_box: Option<&LayoutRect>) -> String {
    let Some(t) = s.transform3d().filter(|t| !t.functions.is_empty()) else {
        return "none".to_owned();
    };
    let Some(b) = border_box else {
        return "none".to_owned();
    };
    let border = Rect {
        x: 0.0,
        y: 0.0,
        width: b.width,
        height: b.height,
    };
    let content = Rect {
        x: s.border_width[3] + s.padding[3],
        y: s.border_width[0] + s.padding[0],
        width: (b.width - s.border_width[1] - s.border_width[3] - s.padding[1] - s.padding[3])
            .max(0.0),
        height: (b.height - s.border_width[0] - s.border_width[2] - s.padding[0] - s.padding[2])
            .max(0.0),
    };
    let m = t.function_matrix(border, content);
    let v = &m.m;
    if m.is_flat_affine() {
        let parts = [v[0][0], v[1][0], v[0][1], v[1][1], v[0][3], v[1][3]].map(css_number);
        format!("matrix({})", parts.join(", "))
    } else {
        // `matrix3d()` 的参数按列主序。
        let parts: Vec<String> = (0..16).map(|i| css_number(v[i % 4][i / 4])).collect();
        format!("matrix3d({})", parts.join(", "))
    }
}

fn hanging_punctuation(hp: HangingPunctuation) -> String {
    let mut parts = Vec::with_capacity(3);
    if hp.first {
        parts.push("first");
    }
    if hp.force_end {
        parts.push("force-end");
    } else if hp.allow_end {
        parts.push("allow-end");
    }
    if hp.last {
        parts.push("last");
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join(" ")
    }
}

/// `getComputedStyle` 的已解析值，全部取自引擎的真实级联（含继承、`var()` 代入、`!important`
/// 与层叠层）。只列本引擎能精确给出计算值的属性；引擎不保存、或保存的是使用值而不能还原计算值的
/// 属性（见 docs/script-engine.md「计算样式来源」）由 `fl_script` 的简化级联补。
fn resolved_style(
    s: &ComputedStyle,
    dom: &DomTree,
    id: NodeId,
    border_box: Option<&LayoutRect>,
) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let mut put = |k: &str, v: String| {
        m.insert(k.to_owned(), v);
    };
    let display = display_keyword(s);
    put("display", display.clone());
    // visibility 的计算值由引擎唯一的一份实现（visibility.rs，含表格的 collapse）求出。
    put("visibility", s.visibility.keyword().to_owned());
    let input = s.input();
    put("cursor", input.cursor.to_owned());
    put("touch-action", input.touch.css());
    put("-webkit-user-drag", input.drag.to_owned());
    put("user-drag", input.drag.to_owned());
    put(
        "-webkit-touch-callout",
        if input.callout { "default" } else { "none" }.to_owned(),
    );
    put(
        "-webkit-tap-highlight-color",
        css_color(s.tap_highlight().unwrap_or([0, 0, 0, 46])),
    );
    put("user-select", s.user_select.keyword().to_owned());
    put("-webkit-user-select", s.user_select.keyword().to_owned());
    put(
        "pointer-events",
        if s.pointer_events { "auto" } else { "none" }.to_owned(),
    );
    put(
        "position",
        match s.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
        }
        .to_owned(),
    );
    put("float", format!("{:?}", s.float).to_ascii_lowercase());
    put(
        "box-sizing",
        match s.box_sizing {
            BoxSizing::ContentBox => "content-box",
            BoxSizing::BorderBox => "border-box",
        }
        .to_owned(),
    );
    put("color", css_color(s.color));
    put("background-color", css_color(s.background_color));
    put("font-size", px(s.font_size));
    let adjust = s
        .text_size_adjust
        .percent()
        .map_or_else(|| "auto".to_owned(), |p| format!("{}%", css_number(p)));
    put("appearance", s.appearance.to_owned());
    put("text-size-adjust", adjust);
    put("font-weight", s.font_weight.to_string());
    put("font-style", s.font_style_keyword().serialize(css_number));
    put("clear", format!("{:?}", s.clear).to_ascii_lowercase());
    put("order", s.order.to_string());
    put("min-width", min_size(s.min_width));
    put("min-height", min_size(s.min_height));
    put("max-width", max_size(s.max_width));
    put("max-height", max_size(s.max_height));
    put("text-indent", length_percentage(&s.text_indent));
    put(
        "text-transform",
        match s.text_transform {
            TextTransform::None => "none",
            TextTransform::Uppercase => "uppercase",
            TextTransform::Lowercase => "lowercase",
            TextTransform::Capitalize => "capitalize",
            TextTransform::FullWidth => "full-width",
            TextTransform::FullSizeKana => "full-size-kana",
        }
        .to_owned(),
    );
    // 旧式 `word-break: break-word` 的计算值仍是 break-word；引擎为它把 overflow-wrap 改成
    // 使用值 anywhere，这时 overflow-wrap 的计算值无法还原，交给简化级联。
    put(
        "word-break",
        match (s.legacy_break_word, s.word_break) {
            (true, _) => "break-word",
            (false, WordBreak::Normal) => "normal",
            (false, WordBreak::KeepAll) => "keep-all",
            (false, WordBreak::BreakAll) => "break-all",
        }
        .to_owned(),
    );
    if !s.legacy_break_word {
        put(
            "overflow-wrap",
            match s.overflow_wrap {
                OverflowWrap::Normal => "normal",
                OverflowWrap::BreakWord => "break-word",
                OverflowWrap::Anywhere => "anywhere",
            }
            .to_owned(),
        );
    }
    put(
        "line-break",
        match s.line_break {
            LineBreak::Auto => "auto",
            LineBreak::Loose => "loose",
            LineBreak::Normal => "normal",
            LineBreak::Strict => "strict",
            LineBreak::Anywhere => "anywhere",
        }
        .to_owned(),
    );
    put(
        "hyphens",
        match s.hyphens {
            Hyphens::None => "none",
            Hyphens::Manual => "manual",
            Hyphens::Auto => "auto",
        }
        .to_owned(),
    );
    if !s.font_family.is_empty() {
        put("font-family", font_family(&s.font_family));
    }
    put(
        "line-height",
        match s.line_height {
            LineHeight::Normal => "normal".to_owned(),
            LineHeight::Number(n) => px(n * s.font_size),
            LineHeight::LengthPx(p) => px(p),
        },
    );
    put(
        "text-align",
        match s.text_align {
            TextAlign::Start => "start",
            TextAlign::End => "end",
            TextAlign::Left => "left",
            TextAlign::Right => "right",
            TextAlign::Center => "center",
            TextAlign::Justify => "justify",
        }
        .to_owned(),
    );
    put(
        "white-space",
        match s.white_space {
            WhiteSpace::Normal => "normal",
            WhiteSpace::Nowrap => "nowrap",
            WhiteSpace::Pre => "pre",
            WhiteSpace::PreWrap => "pre-wrap",
            WhiteSpace::PreLine => "pre-line",
            WhiteSpace::BreakSpaces => "break-spaces",
        }
        .to_owned(),
    );
    put(
        "direction",
        match s.direction {
            Direction::Ltr => "ltr",
            Direction::Rtl => "rtl",
        }
        .to_owned(),
    );
    put(
        "writing-mode",
        match s.writing_mode {
            WritingMode::HorizontalTb => "horizontal-tb",
            WritingMode::VerticalRl => "vertical-rl",
            WritingMode::VerticalLr => "vertical-lr",
        }
        .to_owned(),
    );
    put("opacity", css_number(s.opacity));
    put("transform", resolved_transform(s, border_box));
    let ox = overflow_keyword(s.overflow_x);
    let oy = overflow_keyword(s.overflow_y);
    put("overflow-x", ox.to_owned());
    put("overflow-y", oy.to_owned());
    crate::style::scroll_style::write_cssom(s, &mut put);
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];
    let border_colors = s.border_flat_colors();
    for (i, side) in SIDES.iter().enumerate() {
        put(&format!("padding-{side}"), px(s.padding[i]));
        put(&format!("border-{side}-width"), px(s.border_width[i]));
        // 边框颜色的计算值（currentcolor 已解析）与线型关键字（style_keywords.rs）。
        put(&format!("border-{side}-color"), css_color(border_colors[i]));
        put(
            &format!("border-{side}-style"),
            s.border_style_keyword(i).keyword().to_owned(),
        );
        if !s.margin_auto[i] {
            put(&format!("margin-{side}"), px(s.margin[i]));
        }
        // top / right / bottom / left：未定位元素与 auto 都是 auto。
        let inset = match (&s.inset[i], s.position) {
            (_, Position::Static) | (None, _) => "auto".to_owned(),
            (Some(v), _) => length_percentage(v),
        };
        put(side, inset);
        let [h, v] = &s.border_radius[i];
        let (h, v) = (length_percentage(h), length_percentage(v));
        put(
            &format!("border-{}-radius", CORNERS[i]),
            if h == v { h } else { format!("{h} {v}") },
        );
    }
    put("flex-grow", css_number(s.flex_grow));
    put("flex-shrink", css_number(s.flex_shrink));
    put("flex-basis", length_or_auto(s.flex_basis));
    put(
        "flex-direction",
        match s.flex_direction {
            FlexDirection::Row => "row",
            FlexDirection::RowReverse => "row-reverse",
            FlexDirection::Column => "column",
            FlexDirection::ColumnReverse => "column-reverse",
        }
        .to_owned(),
    );
    put(
        "flex-wrap",
        if s.flex_wrap { "wrap" } else { "nowrap" }.to_owned(),
    );
    // 间距 0 与 normal 在引擎里不可区分：只给非零值，其余由简化级联（初始 normal）给出。
    if s.row_gap > 0.0 {
        put("row-gap", px(s.row_gap));
    }
    if s.gap > 0.0 {
        put("column-gap", px(s.gap));
    }
    put(
        "list-style-type",
        match &s.list_style_type {
            ListStyleType::Disc => "disc".to_owned(),
            ListStyleType::None => "none".to_owned(),
            ListStyleType::DisclosureClosed => "disclosure-closed".to_owned(),
            ListStyleType::DisclosureOpen => "disclosure-open".to_owned(),
            ListStyleType::Circle => "circle".to_owned(),
            ListStyleType::Square => "square".to_owned(),
            // 计数器样式名（预定义或 @counter-style）原样；`symbols()` 匿名样式即其原文。
            ListStyleType::Counter(name) => name.clone(),
        },
    );
    put(
        "list-style-position",
        match s.list_style_position {
            ListStylePosition::Outside => "outside",
            ListStylePosition::Inside => "inside",
        }
        .to_owned(),
    );
    put(
        "text-combine-upright",
        match s.text_combine_upright {
            TextCombineUpright::None => "none".to_owned(),
            TextCombineUpright::All => "all".to_owned(),
            TextCombineUpright::Digits(2) => "digits".to_owned(),
            TextCombineUpright::Digits(n) => format!("digits {n}"),
        },
    );
    put(
        "text-autospace",
        match s.text_autospace {
            TextAutospace::Normal => "normal",
            TextAutospace::NoAutospace => "no-autospace",
        }
        .to_owned(),
    );
    put(
        "text-spacing-trim",
        match s.text_spacing_trim {
            TextSpacingTrim::Normal => "normal",
            TextSpacingTrim::SpaceAll => "space-all",
            TextSpacingTrim::SpaceFirst => "space-first",
            TextSpacingTrim::TrimStart => "trim-start",
        }
        .to_owned(),
    );
    put(
        "ruby-overhang",
        match s.ruby_overhang {
            RubyOverhang::Auto => "auto",
            RubyOverhang::Spaces => "spaces",
            RubyOverhang::None => "none",
        }
        .to_owned(),
    );
    put(
        "line-snap",
        match s.line_snap {
            LineSnap::None => "none",
            LineSnap::Baseline => "baseline",
            LineSnap::Contain => "contain",
        }
        .to_owned(),
    );
    put(
        "line-grid",
        match s.line_grid {
            LineGrid::MatchParent => "match-parent",
            LineGrid::Create => "create",
            LineGrid::CreateKihonHanmen => "create kihon-hanmen",
        }
        .to_owned(),
    );
    put(
        "hanging-punctuation",
        hanging_punctuation(s.hanging_punctuation),
    );
    put(
        "-fl-font-harmonize",
        if s.font_harmonize { "auto" } else { "none" }.to_owned(),
    );
    put(
        "-fl-punctuation-style",
        match s.punctuation_style {
            PunctuationStyle::Normal => "normal",
            PunctuationStyle::Kaiming => "kaiming",
            PunctuationStyle::Fullwidth => "fullwidth",
        }
        .to_owned(),
    );
    put(
        "z-index",
        s.z_index
            .map_or_else(|| "auto".to_owned(), |z| z.to_string()),
    );
    // width / height 的已解析值：生成盒子的非行内元素取使用值（按 box-sizing 取内容盒或边框盒），
    // 否则取计算值（CSSOM §9 resolved value）。
    let inline = display == "inline" || display == "ruby" || display == "ruby-text";
    match border_box {
        Some(b) if !inline && dom.tag_name(id).is_some() => {
            let (w, h) = match s.box_sizing {
                BoxSizing::BorderBox => (b.width, b.height),
                BoxSizing::ContentBox => (
                    b.width - s.border_width[1] - s.border_width[3] - s.padding[1] - s.padding[3],
                    b.height - s.border_width[0] - s.border_width[2] - s.padding[0] - s.padding[2],
                ),
            };
            put("width", px(w.max(0.0)));
            put("height", px(h.max(0.0)));
        }
        _ => {
            put("width", length_or_auto(s.width));
            put("height", length_or_auto(s.height));
        }
    }
    for (k, v) in s.custom_props.iter() {
        let key = if k.starts_with("--") {
            k.clone()
        } else {
            format!("--{k}")
        };
        m.insert(key, v.trim().to_owned());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_serialize_like_blink() {
        assert_eq!(css_number(16.0), "16");
        assert_eq!(css_number(16.666_666_7), "16.6667");
        assert_eq!(css_number(0.5), "0.5");
        assert_eq!(css_number(-0.0), "0");
        assert_eq!(css_color([0, 0, 0, 0]), "rgba(0, 0, 0, 0)");
        assert_eq!(css_color([255, 0, 0, 128]), "rgba(255, 0, 0, 0.5)");
        assert_eq!(css_color([1, 2, 3, 255]), "rgb(1, 2, 3)");
    }

    #[test]
    fn element_paths_skip_marker_elements() {
        let dom =
            DomTree::parse("<html><head></head><body><p></p><div><i></i></div></body></html>");
        let paths = element_paths(&dom);
        assert_eq!(dom.tag_name(paths["1/1/0"]), Some("i"));
        assert_eq!(dom.tag_name(paths[""]), Some("html"));
    }

    #[test]
    fn hanging_punctuation_and_host_matrix_serialize_for_script_layout() {
        assert_eq!(hanging_punctuation(HangingPunctuation::NONE), "none");
        assert_eq!(
            hanging_punctuation(HangingPunctuation {
                first: true,
                allow_end: true,
                ..HangingPunctuation::NONE
            }),
            "first allow-end"
        );
        assert_eq!(
            hanging_punctuation(HangingPunctuation {
                first: true,
                force_end: true,
                last: true,
                allow_end: false,
            }),
            "first force-end last"
        );

        let opts = RenderOptions {
            case_id: "script-layout-typography".to_owned(),
            viewport_width: 210.0,
            viewport_height: 320.0,
            device_pixel_ratio: 1.0,
            font_size_px: 20.0,
            line_height: "normal".to_owned(),
            matrix_injection: crate::style::MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: None,
        };
        let host_css = [
            "  :where(body) { line-grid: create kihon-hanmen; line-snap: baseline; }",
            "  :where(p, li, blockquote, dd) { hanging-punctuation: first allow-end; }",
            "  :where(:root) { -fl-font-harmonize: auto; }",
            "  :where(:root) { -fl-punctuation-style: kaiming; }",
        ]
        .join("\n");
        let layout = EngineLayout::new(PathBuf::from("."), opts)
            .with_default_lang(Some("zh-Hans".to_owned()))
            .with_host_matrix_css(Some(host_css));
        let html = concat!(
            "<!doctype html><style>p:lang(zh-hans){color:rgb(1,2,3)}</style><body>",
            "<p>A</p>",
            "<p style='hanging-punctuation:none;ruby-overhang:spaces;text-autospace:no-autospace;text-spacing-trim:trim-start;-fl-punctuation-style:fullwidth'>B</p>",
            "</body>"
        );
        let snap = layout.layout(html).unwrap();
        let root_style = &snap.elements[""].style;
        let body_style = &snap.elements["1"].style;
        let p_host = &snap.elements["1/0"].style;
        let p_author = &snap.elements["1/1"].style;

        assert_eq!(root_style["-fl-font-harmonize"], "auto");
        assert_eq!(root_style["-fl-punctuation-style"], "kaiming");
        assert_eq!(body_style["line-grid"], "create kihon-hanmen");
        assert_eq!(body_style["line-snap"], "baseline");
        assert_eq!(p_host["hanging-punctuation"], "first allow-end");
        assert_eq!(p_host["text-autospace"], "normal");
        assert_eq!(p_host["text-spacing-trim"], "normal");
        assert_eq!(p_host["ruby-overhang"], "auto");
        assert_eq!(p_host["color"], "rgb(1, 2, 3)");

        assert_eq!(p_author["hanging-punctuation"], "none");
        assert_eq!(p_author["ruby-overhang"], "spaces");
        assert_eq!(p_author["text-autospace"], "no-autospace");
        assert_eq!(p_author["text-spacing-trim"], "trim-start");
        assert_eq!(p_author["-fl-punctuation-style"], "fullwidth");
    }
}
