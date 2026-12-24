//! 脚本几何 / 计算样式查询与排版引擎之间的桥（CSSOM View「强制同步布局」）。
//!
//! `fl_script` 不依赖排版引擎（依赖方向是 `fl_engine → fl_script`），所以几何来源以
//! [`LayoutProvider`] 注入（[`crate::ScriptConfig::layout_provider`]）：
//!
//! - 脚本读 `getBoundingClientRect` / `offset*` / `client*` / `scroll*` / `getComputedStyle` 时，
//!   若 DOM 自上次布局以来变过（垫片在每个会改树的原生调用上推进「布局代」），就把当前文档
//!   序列化交给提供者排一次版，结果按代缓存；没变就直接读缓存。这与 Blink 的
//!   `Document::UpdateStyleAndLayout`（读几何前若样式 / 布局脏则同步重排）是同一个机制。
//! - 引擎结果按 `fl-tree/2` 的元素路径（从 `<html>` 起每层取「在父元素的元素子节点里的下标」）
//!   对回脚本 DOM 的节点：两端解析同一份序列化 HTML，路径天然一致，与 `fl_tree::BoxNode::path`
//!   同一口径，不依赖 id / class。
//! - 没有提供者时（单独使用 `fl_script`、单元测试）退回旧的近似：渲染中的元素 100×20、
//!   未渲染的 0×0，计算样式只有 `ScriptDom::computed_longhand_map` 的简化级联。
//!
//! **布局代与脏标记**（Blink `Document::UpdateStyleAndLayout` 只在布局脏时重排）：垫片只在
//! 影响已连入文档的节点的变更上置脏（改游离子树、模板内容、`DOMParser` 文档不置脏），
//! 下一次几何读取才把代加一。所以一次脚本任务里「改多处、读多次」只排一次版。Rust 侧再按
//! 排版快照（序列化文档）去重：代变了但快照与上次相同（同值写入、加了又删的类名）时直接复用。
//! 同一次宿主调用（一个脚本任务）里真正排版的次数有确定的上限（`ScriptConfig::max_sync_layouts`）。
//! 排版本身是原生代码，期间 QuickJS 不会轮询墙钟，超过上限后的读取沿用最近一次布局并记一条错误，
//! 「改一次读一次」的循环因此不会把墙钟预算耗在反复整页重排上。

use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;
use std::sync::Arc;

use serde::Serialize;

use crate::dom::{NodeHandle, NodeId, NodeKind, ScriptDom};
#[path = "scroll_anchor.rs"]
mod scroll_anchor;

/// 排版引擎标记层序的注入元素带这个属性，不计入元素路径（与 `fl_engine::export` 一致）。
pub const MATRIX_LAYER_MARKER: &str = "data-fl-matrix-layer-order";

/// 一个矩形（CSS 像素，视口坐标；视口滚动后与文档坐标相差 `LayoutSnapshot::viewport_scroll`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 单个元素的布局结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementLayout {
    /// 是否生成盒子（自身与祖先都不是 `display: none`，自身不是 `display: contents`）。
    /// 不生成盒子的元素 `getClientRects()` 为空、`offsetParent` 为 `null`、几何全为 0。
    pub has_box: bool,
    /// border box（视觉变换之后的包围盒，`getBoundingClientRect` 的取值）。
    pub border_box: LayoutRect,
    /// 视觉变换之前的 border box（布局盒）：`offset*` / `client*` / `scroll*` 的依据（CSS Transforms 1
    /// §1：变换不影响布局，Blink 的这些属性取 `LayoutBox` 几何）。`None` 表示与 `border_box` 相同
    /// （元素不在变换子树里）。
    pub layout_box: Option<LayoutRect>,
    /// 各片段的 border box（行内元素跨行时每行一个、跨列的块每列一个，供 `getClientRects`）；
    /// 空时只用 `border_box`。
    pub fragments: Vec<LayoutRect>,
    /// 上、右、下、左边框宽度（`clientTop` / `clientLeft` 与 `client*` 的扣减量）。
    pub border: [f64; 4],
    /// 可滚动溢出区域尺寸（`scrollWidth` / `scrollHeight`；至少为 padding box 尺寸）。
    pub scroll_size: [f64; 2],
    /// 已解析的计算样式（`getComputedStyle` 的取值，键为小写长属性名，含 `--*` 自定义属性）。
    /// 未列出的属性由 `ScriptDom::computed_longhand_map` 的简化级联补齐；简写由
    /// [`crate::shorthand`] 从长属性拼出。
    pub style: BTreeMap<String, String>,
    /// 引擎实际采用的滚动偏移（写入值经可滚动范围夹取后的结果；不是滚动容器时为 0）。
    pub scroll_offset: [f64; 2],
    /// 滚动位置的取值区间 `[[x_min, x_max], [y_min, y_max]]`（Blink 的 scroll origin 语义：
    /// 滚动原点在右侧的轴——横排 RTL、`vertical-rl`——`scrollLeft` 取 `[−溢出, 0]`；竖排 RTL 的
    /// `scrollTop` 取 `[−溢出, 0]`；其余取 `[0, 溢出]`）。不是滚动容器时全为 0（不能滚动）。
    pub scroll_range: [[f64; 2]; 2],
    /// 边框与内边距之间的滚动条与 `scrollbar-gutter` 稳定槽（物理上、右、下、左；Blink
    /// `LayoutBox::ComputeScrollbarsInternal`）。`clientWidth` / `clientHeight` 是内边距盒扣掉它
    /// （`LayoutBox::ClientWidth` / `ClientHeight`）。不是滚动容器时全为 0。
    pub scrollbar: [f64; 4],
}

/// 一次布局的结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayoutSnapshot {
    /// 视口宽高（`innerWidth` / `innerHeight`，根元素的 `clientWidth` / `clientHeight`）。
    pub viewport: [f64; 2],
    /// 元素路径 → 布局结果。
    pub elements: HashMap<String, ElementLayout>,
    /// 视口实际采用的滚动位置（`window.scrollX` / `scrollY`，夹取后）。
    pub viewport_scroll: [f64; 2],
    /// 视口滚动位置的取值区间（同 [`ElementLayout::scroll_range`]，原点由根元素的书写模式与
    /// `<body>` 的方向决定）。
    pub viewport_scroll_range: [[f64; 2]; 2],
}

/// 视口点落在的可交互盒，按绘制顺序从前到后给出源元素路径。
/// 在当前文档的嵌入元素处停下，不能返回另一个文档中的路径。
pub trait PaintHitTest: Send + Sync + Debug {
    /// 坐标为视口 CSS 像素。单目标查询可在首次命中时停止。
    fn paths_at(&self, point: [f64; 2], first_only: bool) -> Vec<&str>;

    /// 与命中几何同代的锚定抑制属性。只比较两次计算值是否相同，不把已用尺寸当成指定的宽高。
    fn anchor_properties(&self, _path: &str) -> Option<&str> {
        None
    }

    /// 把从屏幕位置还原的内容坐标对齐到本提供者的布局单位。任意精度的实现保留原值。
    fn anchor_coordinate(&self, value: f64) -> f64 {
        value
    }
}

/// 同一代布局的三个视图。保持已有 LayoutSnapshot 结构字面量和 LayoutProvider 实现可用。
#[derive(Clone, Debug, Default)]
pub struct ViewLayout {
    pub snapshot: LayoutSnapshot,
    pub scroll: Option<crate::scroll_view::Context>,
    pub hits: Option<Arc<dyn PaintHitTest>>,
}

/// 由宿主（排版引擎）实现的脚本↔布局接口：同步布局与媒体查询求值。
///
/// 在会话的工作线程里同步调用，期间不经过 QuickJS 轮询点：实现应当只做有界的排版工作。
/// 结果必须只由参数与构造时给定的环境决定（全平台逐字节一致），不得读真实时间或宿主环境。
pub trait LayoutProvider: Send + Sync + Debug {
    /// 解析滚动内边距中的长度百分比。提供者可在滚动口确定后求值含百分比的数学式。
    fn scroll_length(&self, value: &str, basis: f64, _em: f64, _root_fs: f64) -> Option<f64> {
        if let Some(percent) = value.strip_suffix('%') {
            return Some(percent.parse::<f64>().ok()? * basis / 100.);
        }
        value.strip_suffix("px")?.parse().ok()
    }

    /// 排版一份完整文档。`html` 与渲染快照同一形式（`anim::document_with_marker`）：
    /// 序列化的文档，脚本侧有仍有效果的动画时 `<head>` 末尾带 `<meta name="fushi-layout-animations">`
    /// 标记（当前虚拟时间与各动画的当前时间）。实现须在样式重算时把这些动画效果算进计算样式
    /// （Blink `Document::UpdateStyleAndLayout` → `StyleResolver::ApplyAnimatedStyle`），
    /// `getComputedStyle` 与几何读取因此反映当前时刻的动画值。
    fn layout(&self, html: &str) -> Result<LayoutSnapshot, String>;
    /// 用绘制端同一套插值取得被打断时的实际值。无渲染器时仍可处理同单位数值和离散属性。
    fn transition_value(
        &self,
        _property: &str,
        _from: &str,
        _to: &str,
        _progress: f64,
        _color: Option<&str>,
    ) -> Option<String> {
        None
    }

    /// 同步取得嵌入元素的内容盒尺寸，键沿用布局快照的元素路径。旧提供者无需支持子文档。
    fn layout_with_frames(
        &self,
        html: &str,
        _frames: &mut HashMap<String, [f64; 2]>,
    ) -> Result<LayoutSnapshot, String> {
        self.layout(html)
    }

    /// 与子窗口尺寸、元素几何一起交付同一代滚动上下文。仅有几何的外部实现可以保留默认方法。
    fn layout_with_scroll(
        &self,
        html: &str,
        frames: &mut HashMap<String, [f64; 2]>,
    ) -> Result<(LayoutSnapshot, Option<crate::scroll_view::Context>), String> {
        self.layout_with_frames(html, frames).map(|s| (s, None))
    }

    /// 同步取得命中图与几何，避免读位置后再重排一次。旧提供者未给出可命中的盒时，
    /// CSSOM View 的视口内查询仍按规范落到文档根元素。
    fn layout_for_view(
        &self,
        html: &str,
        frames: &mut HashMap<String, [f64; 2]>,
    ) -> Result<ViewLayout, String> {
        let (snapshot, scroll) = self.layout_with_scroll(html, frames)?;
        Ok(ViewLayout {
            snapshot,
            scroll,
            hits: None,
        })
    }

    /// 保持同一资源权限和环境，按嵌入视口重建样式及媒体查询提供者。
    fn resized(&self, _viewport: [f64; 2]) -> Option<std::sync::Arc<dyn LayoutProvider>> {
        None
    }

    /// 媒体查询列表求值（`window.matchMedia(query).matches`，Blink `MediaQueryMatcher::Evaluate`）。
    /// 求值环境（视口、设备像素比、`prefers-color-scheme`、`forced-colors` 等）必须与 [`Self::layout`]
    /// 样式级联用的是同一份。
    fn match_media(&self, query: &str) -> bool;

    /// 行内声明先用引擎的属性语法校验并序列化。返回 None 表示无效，保留原声明。
    /// 未接入具体语法的宿主沿用脚本层的 CSSOM 序列化，不需要发起排版。
    fn specified_style_value(&self, name: &str, value: &str) -> Option<String> {
        Some(crate::shorthand::specified_value(name, value))
    }

    /// 对 @supports 使用与布局相同的能力判断。未提供判断的宿主不激活条件块。
    fn supports_condition(&self, _query: &str) -> bool {
        false
    }

    /// CSSOM 的媒体查询列表文本。旧的自定义布局提供者没有 CSS 解析器时保持原值。
    fn media_text(&self, query: &str) -> String {
        query.to_owned()
    }
}

/// 节点在主文档里的元素路径（`fl-tree/2` 口径）；不是元素或未连入主文档时为 `None`。
pub fn element_path(dom: &ScriptDom, id: NodeId) -> Option<String> {
    let mut segments: Vec<usize> = Vec::new();
    let mut cur = id;
    loop {
        let node = dom.node(cur)?;
        if !matches!(node.kind, NodeKind::Element { .. }) {
            return None;
        }
        let parent = node.parent?;
        let parent_node = dom.node(parent)?;
        if matches!(parent_node.kind, NodeKind::Document) {
            // 到了根元素：必须是主文档的 `<html>`。
            if parent != dom.document || dom.document_element() != Some(cur) {
                return None;
            }
            break;
        }
        let mut index = 0usize;
        let mut found = false;
        for &sibling in &parent_node.children {
            if sibling == cur {
                found = true;
                break;
            }
            if dom.tag_name(sibling).is_some() && dom.attr(sibling, MATRIX_LAYER_MARKER).is_none() {
                index += 1;
            }
        }
        if !found {
            return None;
        }
        segments.push(index);
        cur = parent;
    }
    segments.reverse();
    let parts: Vec<String> = segments.iter().map(usize::to_string).collect();
    Some(parts.join("/"))
}

/// 一次 [`LayoutCache::refresh`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refresh {
    /// 代没变，或快照与上次相同：复用缓存。
    Reused,
    /// 调用了提供者。
    Laid,
    /// 本任务的排版次数已到上限，沿用最近一次布局（`true` 表示本任务里第一次撞上限）。
    Capped(bool),
}

#[derive(Debug)]
struct DeferredScroll {
    html: String,
    tree: Option<scroll_anchor::Tree>,
    focus: Option<NodeHandle>,
    epoch: u64,
    plan: Vec<scroll_anchor::Adjustment>,
}

/// 会话内的布局缓存：按垫片推进的「布局代」失效，按排版快照去重。
#[derive(Debug, Default)]
pub(crate) struct LayoutCache {
    epoch: Option<u64>,
    /// 与 `epoch` 同时记下的动画状态（垫片导出的 JSON）：DOM 没变而虚拟时钟推进时动画值也会变。
    animations: String,
    /// 最近一次交给提供者的排版快照（序列化文档）。
    html: Option<String>,
    view: Option<ViewLayout>,
    anchors: Option<scroll_anchor::Tree>,
    pub(crate) focus: Option<NodeHandle>,
    pub(crate) content_changed: bool,
    pub(crate) anchored: Vec<NodeHandle>,
    deferred: Option<DeferredScroll>,
    pub(crate) frames: HashMap<String, [f64; 2]>,
    /// 最近一次布局失败的原因（失败时退回近似几何，原因只上报一次）。
    pub(crate) last_error: Option<String>,
    /// 当前任务的标识（工作线程每处理一个宿主请求加一的单调序号）与本任务里已排版的次数。
    task: Option<u64>,
    layouts_in_task: usize,
    capped_in_task: bool,
}

impl LayoutCache {
    /// 第一次从原点滚开也要保存当前几何所对应的节点。多次连续写偏移不重建同一棵树。
    pub(crate) fn remember(&mut self, dom: &ScriptDom) {
        if dom.scroll_offsets.is_empty() {
            self.anchors = None;
        } else if self.anchors.is_none() && self.scroll().is_some() {
            self.anchors = scroll_anchor::Tree::capture(dom);
        }
    }

    /// 纯滚动改变几何代，但不改变内容。不能把滚动动画当成内容漂移，
    /// 也不能为了结算空队列让可平移复用的宿主帧重新布局。
    pub(crate) fn needs_anchor(&self, animations: &str) -> bool {
        self.anchors.is_some()
            && self.scroll().is_some()
            && (self.content_changed || self.animations != animations)
    }

    fn capped(&mut self) -> Refresh {
        let first = !self.capped_in_task;
        self.capped_in_task = true;
        Refresh::Capped(first)
    }

    fn adjustments(
        &self,
        dom: &ScriptDom,
        tree: Option<&scroll_anchor::Tree>,
        view: &ViewLayout,
    ) -> Vec<scroll_anchor::Adjustment> {
        match (self.anchors.as_ref(), self.view.as_ref(), tree) {
            (Some(before), Some(old), Some(after)) => {
                scroll_anchor::plan((before, old), (after, view), dom, self.focus)
            }
            _ => Vec::new(),
        }
    }

    fn queue_scroll(&mut self, handle: NodeHandle) {
        if !self.anchored.contains(&handle) {
            self.anchored.push(handle);
        }
    }

    fn sync_clamped(
        &mut self,
        dom: &mut ScriptDom,
        view: &ViewLayout,
        animations: &str,
        html: &mut String,
    ) {
        let Some(tree) = &self.anchors else {
            return;
        };
        let changes = scroll_anchor::clamped(tree, view, dom);
        if changes.is_empty() {
            return;
        }
        for step in changes {
            step.apply(dom, true);
            self.queue_scroll(dom.handle_of(step.id));
        }
        *html = crate::anim::document_with_marker(dom, animations);
    }

    fn apply_adjustments(
        &mut self,
        dom: &mut ScriptDom,
        provider: &dyn LayoutProvider,
        animations: &str,
        plan: &[scroll_anchor::Adjustment],
        source: &mut String,
    ) -> Result<ViewLayout, String> {
        for step in plan {
            step.apply(dom, true);
        }
        let html = crate::anim::document_with_marker(dom, animations);
        self.layouts_in_task += 1;
        self.frames.clear();
        match provider.layout_for_view(&html, &mut self.frames) {
            Ok(view) => {
                for step in plan {
                    self.queue_scroll(dom.handle_of(step.id));
                }
                *source = html;
                Ok(view)
            }
            Err(err) => {
                for step in plan {
                    step.apply(dom, false);
                }
                Err(err)
            }
        }
    }

    pub(crate) fn current_at(&self, epoch: u64, animations: &str) -> Option<&LayoutSnapshot> {
        self.current()
            .filter(|_| self.epoch == Some(epoch) && self.animations == animations)
    }

    /// 确保缓存是 `epoch` 代、动画状态为 `animations` 的布局：两者都没变直接复用；变了先序列化
    /// （带动画标记，与渲染快照同一形式），快照与上次相同也复用，否则同步调用提供者重排
    /// （受每任务 `max_layouts` 次的上限约束）。
    pub(crate) fn refresh(
        &mut self,
        epoch: u64,
        animations: &str,
        task: u64,
        max_layouts: usize,
        provider: &dyn LayoutProvider,
        dom: &mut ScriptDom,
    ) -> Refresh {
        if self.task != Some(task) {
            self.task = Some(task);
            self.layouts_in_task = 0;
            self.capped_in_task = false;
        }
        if self.epoch == Some(epoch) && self.animations == animations {
            return Refresh::Reused;
        }
        let mut html = crate::anim::document_with_marker(dom, animations);
        if self.html.as_deref() == Some(html.as_str()) {
            self.anchors = scroll_anchor::Tree::capture(dom);
            self.deferred = None;
            self.content_changed = false;
            self.epoch = Some(epoch);
            animations.clone_into(&mut self.animations);
            return Refresh::Reused;
        }
        if self.layouts_in_task >= max_layouts && (self.html.is_some() || self.layouts_in_task != 0)
        {
            // 不更新代：下一个任务里第一次读取仍会按最新文档重排。
            return self.capped();
        }
        // 每次真实重排都消耗一次配额。若只剩一次，可在下一任务直接兑现已算出的位移。
        // 相同 HTML 也可能换过节点，只有代和动画状态不变时才能复用计划。
        let tree = scroll_anchor::Tree::capture(dom);
        let pending = self.deferred.take().filter(|d| {
            d.epoch == epoch && d.html == html && d.focus == self.focus && d.tree == tree
        });
        let result = if let Some(d) = pending {
            self.apply_adjustments(dom, provider, animations, &d.plan, &mut html)
        } else {
            self.layouts_in_task += 1;
            let mut frames = HashMap::new();
            let preview = provider.layout_for_view(&html, &mut frames);
            let plan = if self.needs_anchor(animations) {
                preview
                    .as_ref()
                    .map(|v| self.adjustments(dom, tree.as_ref(), v))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if plan.is_empty() {
                self.frames = frames;
                preview
            } else if self.layouts_in_task >= max_layouts {
                self.deferred = Some(DeferredScroll {
                    epoch,
                    html,
                    tree,
                    focus: self.focus,
                    plan,
                });
                return self.capped();
            } else {
                self.apply_adjustments(dom, provider, animations, &plan, &mut html)
            }
        };
        self.epoch = Some(epoch);
        self.anchors = tree;
        self.content_changed = false;
        animations.clone_into(&mut self.animations);
        match result {
            Ok(view) => {
                self.sync_clamped(dom, &view, animations, &mut html);
                self.view = Some(view);
                self.last_error = None;
            }
            Err(e) => {
                self.frames.clear();
                self.view = None;
                self.last_error = Some(e);
            }
        }
        self.html = Some(html);
        Refresh::Laid
    }

    /// 跨窗口不能沿用当前窗口的布局代，仍可按同一份序列化快照去重。
    pub(crate) fn refresh_owner(&mut self) -> String {
        self.epoch = None;
        self.animations.clone()
    }

    pub(crate) fn set_owner_animations(&mut self, animations: String) {
        if self.animations != animations {
            self.epoch = None;
            self.animations = animations;
        }
    }

    /// 视口改变只让几何失效，不能借此重置当前任务的排版次数配额。
    pub(crate) fn invalidate_viewport(&mut self) {
        self.epoch = None;
        self.html = None;
        self.anchors = None;
        self.deferred = None;
    }

    /// 当前缓存的布局（最近一次布局失败时为 `None`）。
    pub(crate) fn current(&self) -> Option<&LayoutSnapshot> {
        self.view.as_ref().map(|v| &v.snapshot)
    }

    pub(crate) fn scroll(&self) -> Option<&crate::scroll_view::Context> {
        self.view.as_ref()?.scroll.as_ref()
    }

    /// 文档序列化相同也可能是替换成了一批新节点。命中图只记路径，每次用当前树映射，
    /// 每个父节点的子元素序列至多扫描一次。布局配额用尽后禁止把旧路径指向另一棵树。
    pub(crate) fn elements_at(
        &self,
        dom: &ScriptDom,
        epoch: u64,
        animations: &str,
        [x, y]: [f64; 2],
        first_only: bool,
    ) -> Vec<crate::dom::NodeHandle> {
        let Some(snapshot) = self.current_at(epoch, animations) else {
            return Vec::new();
        };
        let [w, h] = snapshot.viewport;
        if w <= 0. || h <= 0. || !(0.0..=w).contains(&x) || !(0.0..=h).contains(&y) {
            return Vec::new();
        }
        let Some(root) = dom.document_element() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(hits) = self.view.as_ref().and_then(|view| view.hits.as_ref()) {
            let mut siblings = HashMap::new();
            for path in hits.paths_at([x, y], first_only) {
                if let Some(id) = element_at_path(dom, root, path, &mut siblings) {
                    out.push(dom.handle_of(id));
                    if first_only {
                        return out;
                    }
                }
            }
        }
        let root = dom.handle_of(root);
        if out.last() != Some(&root) {
            out.push(root);
        }
        out
    }
}

/// 与 element_path 互逆，忽略注入层序标记与非元素节点。
fn element_at_path(
    dom: &ScriptDom,
    mut node: NodeId,
    path: &str,
    siblings: &mut HashMap<NodeId, Vec<NodeId>>,
) -> Option<NodeId> {
    if path.is_empty() {
        return Some(node);
    }
    for segment in path.split('/') {
        let index = segment.parse::<usize>().ok()?;
        let elements = siblings.entry(node).or_insert_with(|| {
            dom.element_children(node)
                .into_iter()
                .filter(|&id| dom.attr(id, MATRIX_LAYER_MARKER).is_none())
                .collect()
        });
        node = *elements.get(index)?;
    }
    Some(node)
}

/// 交给垫片的单个元素几何（JSON）。坐标都相对视口。
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct GeometryReply {
    /// 是否生成盒子。
    pub has_box: bool,
    /// 布局盒（变换之前），供 `offset*` / `client*` / `scroll*`。
    pub rect: LayoutRect,
    /// 变换之后的包围盒，供 `getBoundingClientRect`（`getClientRects` 无片段时同样用它）。
    pub client_rect: LayoutRect,
    pub fragments: Vec<LayoutRect>,
    /// 上、右、下、左边框宽度。
    pub border: [f64; 4],
    /// 上、右、下、左的滚动条与稳定槽（见 [`ElementLayout::scrollbar`]）。
    pub scrollbar: [f64; 4],
    pub scroll_width: f64,
    pub scroll_height: f64,
    /// 视口宽高。
    pub viewport: [f64; 2],
    /// 计算样式里决定 `offsetParent` 的两项（`position`、`display`）。
    pub position: String,
    pub display: String,
    /// `overflow-x` / `overflow-y`（决定元素是否为滚动容器，`scrollTop` 能否设置）。
    pub overflow: [String; 2],
    /// 当前滚动偏移（`scrollLeft`、`scrollTop`）：有引擎时取引擎夹取后的值，否则取记录值。
    pub scroll_offset: [f64; 2],
    /// 滚动位置的取值区间（见 [`ElementLayout::scroll_range`]）。
    pub scroll_range: [[f64; 2]; 2],
    /// 当前滚动口的 scroll-behavior 计算值是否为 smooth。
    pub smooth: bool,
    /// 是否由引擎排版得出（`false` 为无提供者时的近似）。
    pub exact: bool,
}

/// 无提供者时的近似几何（保持引入提供者之前的行为：渲染中 100×20，否则 0×0）。
pub(crate) fn approximate_geometry(dom: &ScriptDom, id: NodeId) -> GeometryReply {
    let rendered = dom.is_rendered(id);
    let (w, h) = if rendered { (100.0, 20.0) } else { (0.0, 0.0) };
    let style = dom.computed_style_map(id);
    let rect = LayoutRect {
        x: 0.0,
        y: 0.0,
        width: w,
        height: h,
    };
    GeometryReply {
        has_box: rendered,
        rect,
        client_rect: rect,
        fragments: Vec::new(),
        border: [0.0; 4],
        scrollbar: [0.0; 4],
        scroll_width: w,
        scroll_height: h,
        viewport: [360.0, 640.0],
        position: style
            .get("position")
            .cloned()
            .unwrap_or_else(|| "static".into()),
        display: style
            .get("display")
            .cloned()
            .unwrap_or_else(|| "inline".into()),
        overflow: overflow_pair(&style),
        scroll_offset: dom.scroll_offset(id),
        // 近似几何的内容恰好填满盒子，没有可滚动的溢出。
        scroll_range: [[0.0; 2]; 2],
        smooth: style.get("scroll-behavior").is_some_and(|v| v == "smooth"),
        exact: false,
    }
}

/// 从布局快照取一个元素的几何；元素不在快照里（未连入主文档、子文档里的节点）时按无盒处理。
pub(crate) fn geometry_from_snapshot(
    snapshot: &LayoutSnapshot,
    dom: &ScriptDom,
    id: NodeId,
) -> GeometryReply {
    let fallback_style = dom.computed_style_map(id);
    let entry = element_path(dom, id).and_then(|p| snapshot.elements.get(&p));
    let pick = |key: &str, default: &str| -> String {
        entry
            .and_then(|e| e.style.get(key))
            .or_else(|| fallback_style.get(key))
            .cloned()
            .unwrap_or_else(|| default.to_owned())
    };
    let position = pick("position", "static");
    let display = pick("display", "inline");
    let overflow = [pick("overflow-x", ""), pick("overflow-y", "")];
    let overflow = if overflow[0].is_empty() && overflow[1].is_empty() {
        overflow_pair(&fallback_style)
    } else {
        overflow
    };
    match entry {
        Some(e) if e.has_box => GeometryReply {
            has_box: true,
            rect: e.layout_box.unwrap_or(e.border_box),
            client_rect: e.border_box,
            fragments: e.fragments.clone(),
            border: e.border,
            scrollbar: e.scrollbar,
            scroll_width: e.scroll_size[0],
            scroll_height: e.scroll_size[1],
            viewport: snapshot.viewport,
            position,
            display,
            overflow,
            scroll_offset: e.scroll_offset,
            scroll_range: e.scroll_range,
            smooth: e
                .style
                .get("scroll-behavior")
                .is_some_and(|v| v == "smooth"),
            exact: true,
        },
        _ => GeometryReply {
            viewport: snapshot.viewport,
            position,
            display,
            overflow,
            exact: true,
            ..GeometryReply::default()
        },
    }
}

/// 交给垫片的视口滚动状态（JSON）：`window.scrollX` / `scrollY` 与 `window.scrollTo` 的夹取区间。
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct ViewportScrollReply {
    /// 视口取根元素的 scroll-behavior。body 的该属性不传播。
    pub smooth: bool,
    /// 当前滚动位置：有引擎时取引擎夹取后的值，否则取记录值。
    pub scroll: [f64; 2],
    /// 取值区间（无提供者时使用宿主最近同步的范围，默认全为 0）。
    pub range: [[f64; 2]; 2],
}

/// 视口滚动状态：有布局快照时取引擎结果，否则取 `ScriptDom` 里的记录值。
pub(crate) fn viewport_scroll_reply(
    snapshot: Option<&LayoutSnapshot>,
    dom: &ScriptDom,
    fallback_range: [[f64; 2]; 2],
) -> ViewportScrollReply {
    match snapshot {
        Some(s) => ViewportScrollReply {
            smooth: s
                .elements
                .get("")
                .and_then(|e| e.style.get("scroll-behavior"))
                .is_some_and(|v| v == "smooth"),
            scroll: s.viewport_scroll,
            range: s.viewport_scroll_range,
        },
        None => ViewportScrollReply {
            smooth: false,
            scroll: dom.viewport_scroll(),
            range: fallback_range,
        },
    }
}

/// 简化级联里的 `overflow-x` / `overflow-y`（缺省时由 `overflow` 简写给出，再缺省为 `visible`）。
fn overflow_pair(style: &BTreeMap<String, String>) -> [String; 2] {
    let short = style
        .get("overflow")
        .map(String::as_str)
        .unwrap_or("visible");
    let mut parts = short.split_ascii_whitespace();
    let x = parts.next().unwrap_or("visible").to_owned();
    let y = parts.next().map_or_else(|| x.clone(), str::to_owned);
    [
        style.get("overflow-x").cloned().unwrap_or(x),
        style.get("overflow-y").cloned().unwrap_or(y),
    ]
}

/// 交给垫片的计算样式：`values` 含长属性与由它们序列化出的简写，`longhands` 是枚举顺序
/// （`length` / `item` 只列长属性，与 Chromium 一致）。
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct ComputedStyleReply {
    pub values: BTreeMap<String, String>,
    pub longhands: Vec<String>,
}

/// `getComputedStyle` 的取值：简化级联（简写已展开成长属性）打底，引擎的已解析长属性覆盖其上，
/// 再解析 `currentcolor`、由长属性序列化简写（Blink `ComputedStyleUtils::ValuesFor*Shorthand`）。
pub(crate) fn computed_style_from_snapshot(
    snapshot: Option<&LayoutSnapshot>,
    dom: &ScriptDom,
    id: NodeId,
    limit: usize,
    provider: Option<&dyn LayoutProvider>,
) -> Option<ComputedStyleReply> {
    let mut map = dom.longhands_for(id, provider);
    if let Some(entry) = snapshot
        .zip(element_path(dom, id))
        .and_then(|(s, p)| s.elements.get(&p))
    {
        for (k, v) in &entry.style {
            if !crate::shorthand::is_shorthand(k) {
                map.insert(k.clone(), v.clone());
            }
        }
    }
    crate::shorthand::resolve_current_color(&mut map);
    let longhands: Vec<String> = map
        .keys()
        .filter(|k| !crate::shorthand::is_shorthand(k))
        .cloned()
        .collect();
    crate::shorthand::serialize_for_script(&mut map, limit)?;
    Some(ComputedStyleReply {
        values: map,
        longhands,
    })
}
