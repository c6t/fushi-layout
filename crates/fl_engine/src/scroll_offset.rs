//! 滚动偏移：脚本写入 `scrollTop` / `scrollLeft` / `window.scrollTo` 之后的排版与绘制（CSSOM View §7）。
//!
//! **数据来源**：脚本会话把滚动偏移存在节点的内部状态里（`fl_script::node_state`），交给引擎的
//! 排版快照（序列化文档）在滚动容器上带保留属性 [`SCROLL_OFFSET_ATTR`]、在根元素上带视口滚动
//! [`VIEWPORT_SCROLL_ATTR`]，值都是 `"x y"`（CSS 像素，CSSOM 的滚动位置）。同步布局
//! （`script_layout.rs`）和最终渲染读的是同一份快照，所以脚本读到的几何与画面一致。
//!
//! **滚动原点**（Blink `ScrollableArea::ScrollOrigin`）：滚动位置 0 对应「内容起始边贴着滚动
//! 视口起始边」。横排 LTR 的原点在左上，滚动位置取 `[0, 溢出]`；内容向左溢出的容器（横排 RTL、
//! `vertical-rl`）原点在右侧，`scrollLeft` 取 `[−溢出, 0]`；竖排且 `direction: rtl` 时行内方向
//! 自下而上，原点在底部，`scrollTop` 取 `[−溢出, 0]`（[`scroll_origin`]）。排版本身已经把这类
//! 容器的溢出内容放在起始边之外（负方向），所以不论原点在哪一侧，滚动位置为 `(x, y)` 时都是把
//! 被滚动的内容平移 `(−x, −y)`。
//!
//! **机制**（对齐 Blink `PaintLayerScrollableArea`）：
//! 1. 范围。滚动视口是 padding box。可滚动溢出是 padding box 与以下几项的并集：被滚动后代的
//!    边框盒（流内直接子盒带上末端外边距），以及文本，最后再在末端（与原点相对的一侧，即行末 /
//!    块末）加上容器自身的内边距（LayoutNG 的 scrollable overflow 规则）。嵌套的裁剪容器只贡献
//!    自身边框盒。每个滚动容器的范围都记下来（[`ScrollOutcome::ranges`]），脚本据此夹取写入值、
//!    得出 `scrollWidth` / `scrollHeight`；
//!    滚动条与稳定槽（`scrollbar-gutter`）位于原点一侧之前时计入滚动原点（Blink
//!    `UpdateScrollOrigin` 的 `OriginAdjustmentForScrollbars`），而最大偏移按「溢出尺寸 − 可见
//!    尺寸」求、可见尺寸不扣稳定槽（`ComputeScrollableSize`），所以 RTL 横排带槽时 `scrollLeft` 的
//!    上限是负的（见 [`scroll_extent`]）；
//! 2. 夹取。`ClampScrollOffsetAfterLayout` 把偏移限制在上面的范围内。没写过偏移的容器按初始偏移
//!    0 夹取（RTL 带槽的容器因此初始就停在负的 `scrollLeft` 上，内容随之平移）；
//! 3. 平移。Blink 的 ScrollTranslation 节点位于容器自身的 transform 之内、后代的 paint offset
//!    之上。这里在定位完成之后、视觉变换之前，把被滚动的后代（盒、行内片段、文本字素簇、
//!    显示项、旋转面）整体平移 `(−x, −y)`。这样 `fl-tree/2` 转储（即 `getBoundingClientRect` /
//!    `getClientRects`）与绘制都反映滚动位置；
//! 4. 裁剪。沿用已有的 overflow 裁剪（`finish_paint` 按 padding box 推入 Clip），被滚走的内容
//!    在容器外不可见。
//!
//! 哪些后代随容器滚动：包含块链经过容器的后代。`position: fixed` 的后代不滚动；容器内没有定位
//! 祖先（容器自身也未定位、无变换）的绝对定位后代，其包含块在容器之外，也不滚动。
//!
//! **视口**（Blink 的 `LayoutView` 滚动区域）：滚动视口是 `(0, 0, 视口宽, 视口高)`，可滚动溢出是
//! 根元素（带末端外边距）及其所有非 `fixed` 后代的并集；根元素与 `<body>` 的 `overflow` 传播给
//! 视口，所以它们自身不作为滚动容器（[`propagates_to_viewport`]）。原点由视口的书写模式决定：
//! 书写模式与排版一致（根元素，根元素为横排时取 `<body>` 的），方向按 CSS Writing Modes §8 取
//! `<body>` 的（没有 `<body>` 时取根元素的）。视口滚动时除 `fixed` 子树外的所有内容（含根元素
//! 自身的盒）一起平移，绝对定位元素的初始包含块随文档滚动。视口先于元素滚动容器处理。
//!
//! **与其它几何调整的先后**（按 Blink 属性树的坐标空间）：
//! - 页边距（根元素 / `<body>` 的外边距、阅读器宿主注入的页边距样式）是排版几何本身，属于滚动
//!   内容：先排版，可滚动溢出把根元素的末端外边距算进去，滚动时随内容一起平移。
//! - 粘性定位：Blink 的 StickyTranslation 挂在粘性滚动容器的 ScrollTranslation 之下，偏移由
//!   `ComputeStickyOffset(scroll_position)` 在滚动内容空间里求。所以定位阶段先按滚动位置 0 施加，
//!   这里夹取出实际滚动位置后、平移被滚动内容之前，按该滚动位置重算并补差（`restick`），再随
//!   内容一起平移，粘住的元素在画面上留在约束矩形内。
//! - 视觉变换（`transform`）与子框架嵌入在滚动平移之后：ScrollTranslation 在容器自身的
//!   transform 之内，被滚动的后代先平移再随祖先变换。

use std::collections::BTreeMap;

use super::LayoutContext;
use crate::dom::{NodeId, NodeKind};
use crate::fragments::Rect;
use crate::style::{ComputedStyle, Direction, Display, Overflow, Position, WritingMode};
use crate::text::snap_layout_unit;

/// 排版快照里携带元素滚动偏移的保留属性的基础名。须与 `fl_script::SCROLL_OFFSET_ATTR` 一致；实际属性名
/// 带 fl_script 的进程级随机后缀（`fl_script::reserved_name`），页面自写的同名属性不起作用。
pub const SCROLL_OFFSET_ATTR: &str = fl_script::SCROLL_OFFSET_ATTR;

/// 排版快照里携带视口滚动偏移的保留属性（写在根元素上）的基础名，实际名字同样带随机后缀。须与
/// `fl_script::VIEWPORT_SCROLL_ATTR` 一致。
pub const VIEWPORT_SCROLL_ATTR: &str = fl_script::VIEWPORT_SCROLL_ATTR;

/// 每轴滚动位置的取值区间 `[[x_min, x_max], [y_min, y_max]]`（CSSOM 滚动位置，原点在右 / 下侧
/// 的轴取非正值）。
pub type ScrollRange = [[f64; 2]; 2];

/// 解析保留属性的值 `"x y"`；格式不对或不是有限数时为 `None`。
pub(crate) fn parse_offset(raw: &str) -> Option<[f64; 2]> {
    let mut it = raw.split_ascii_whitespace();
    let x: f64 = it.next()?.parse().ok()?;
    let y: f64 = it.next()?.parse().ok()?;
    if it.next().is_some() || !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some([x, y])
}

/// 滚动原点在每轴的哪一侧：`x_end` 为真表示在右侧，`y_end` 为真表示在底部。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollOrigin {
    pub x_end: bool,
    pub y_end: bool,
}

/// 书写模式与方向决定的滚动原点（Blink `LayoutBox::ScrollOrigin` 的物理映射）：块流方向与
/// 行内方向的起点分别落在哪条物理边上。
pub fn scroll_origin(wm: WritingMode, dir: Direction) -> ScrollOrigin {
    let rtl = dir == Direction::Rtl;
    match wm {
        // 行内方向水平：RTL 自右向左；块流自上而下。
        WritingMode::HorizontalTb => ScrollOrigin {
            x_end: rtl,
            y_end: false,
        },
        // 块流自右向左；行内方向竖直，RTL 自下而上。
        WritingMode::VerticalRl => ScrollOrigin {
            x_end: true,
            y_end: rtl,
        },
        // 块流自左向右；行内方向竖直，RTL 自下而上。
        WritingMode::VerticalLr => ScrollOrigin {
            x_end: false,
            y_end: rtl,
        },
    }
}

/// 一个滚动容器的几何（坐标与边框盒相同，未滚动）。
#[derive(Debug, Clone, Copy)]
struct Scrollport {
    /// 客户区：内边距盒扣掉滚动条与稳定槽（Blink `LayoutContentRect(kExcludeScrollbars)`）。
    client: Rect,
    /// 每轴的可见尺寸：内边距盒只扣真实滚动条，不扣稳定槽（Blink `ComputeScrollableSize` 的
    /// `OverflowClipRect(...).size`，`ExcludeScrollbars(..., kExcludeScrollbarGutter)`）。
    visible: [f64; 2],
}

/// 一个滚动容器的取值区间与可滚动溢出尺寸（`scrollWidth` / `scrollHeight`）。
#[derive(Debug, Clone, Copy)]
struct ScrollExtent {
    range: ScrollRange,
    size: [f64; 2],
}

/// 由滚动视口、可滚动溢出边界 `[左, 上, 右, 下]`（已并上客户区）与原点得出每轴的取值区间
/// 与可滚动溢出尺寸，对齐 Blink `PaintLayerScrollableArea`：
/// - 可滚动溢出 `overflow_rect_` 是内容与客户区的并集，原点一侧之外（与原点相对一侧的起始边外）
///   的溢出不可达、不计入；
/// - `UpdateScrollOrigin`：滚动原点 = −(溢出起点 − 内边距盒起点) + `OriginAdjustmentForScrollbars`
///   （原点一侧之前的滚动条与稳定槽，即左 / 上的槽宽），最小滚动偏移为它的相反数，等于
///   「溢出起点 − 客户区起点」；
/// - 最大滚动偏移 = 最小值 + max(0, 溢出尺寸 − 可见尺寸)。可见尺寸不扣稳定槽，所以有槽时
///   原点在右 / 下侧的轴最大值是 max(最小值, −槽宽之和)，不再是 0（初始偏移 0 被夹到它）。
fn scroll_extent(
    port: Scrollport,
    extent: [f64; 4],
    origin: ScrollOrigin,
    axes: [bool; 2],
) -> ScrollExtent {
    let c = port.client;
    let axis = |on: bool, end: bool, lo: f64, hi: f64, c0: f64, c1: f64, visible: f64| {
        let (o0, o1) = if end {
            (lo.min(c0), c1)
        } else {
            (c0, hi.max(c1))
        };
        let size = o1 - o0;
        if !on {
            return ([0.0, 0.0], size);
        }
        let min = o0 - c0;
        ([min, min + (size - visible).max(0.0)], size)
    };
    let (x, w) = axis(
        axes[0],
        origin.x_end,
        extent[0],
        extent[2],
        c.x,
        c.x + c.width,
        port.visible[0],
    );
    let (y, h) = axis(
        axes[1],
        origin.y_end,
        extent[1],
        extent[3],
        c.y,
        c.y + c.height,
        port.visible[1],
    );
    ScrollExtent {
        range: [x, y],
        size: [w, h],
    }
}

/// 把请求的滚动位置夹进区间（非有限值按 0）。
fn clamp_into(requested: [f64; 2], range: ScrollRange) -> [f64; 2] {
    let c = |v: f64, r: [f64; 2]| {
        if v.is_finite() {
            v.max(r[0]).min(r[1])
        } else {
            0.0
        }
    };
    [c(requested[0], range[0]), c(requested[1], range[1])]
}

/// CSS 2 §11.1.1。绝对定位后代不受它与包含块之间的 overflow 约束。
/// 对每类定位分别保存「最近包含块是否随本滚动口移动」和该包含块处的裁剪窗口。
/// 计算移动范围用窗口作负载，应用位移只需记录包含块是否在滚动口内。
#[derive(Clone, Copy)]
struct Scope<T> {
    absolute: Option<T>,
    fixed: Option<T>,
}

impl<T: Copy> Scope<T> {
    fn viewport(value: T) -> Self {
        Self {
            absolute: Some(value),
            fixed: None,
        }
    }

    fn container(s: &ComputedStyle, value: T) -> Self {
        Self {
            absolute: s.contains_absolute().then_some(value),
            fixed: s.contains_fixed().then_some(value),
        }
    }

    fn select(self, s: &ComputedStyle, flow: T) -> Option<T> {
        match s.display {
            Display::None => None,
            Display::Contents => Some(flow),
            _ => match s.position {
                Position::Fixed => self.fixed,
                Position::Absolute => self.absolute,
                _ => Some(flow),
            },
        }
    }

    fn descend(mut self, s: &ComputedStyle, value: T, root: bool) -> Self {
        if s.display != Display::Contents {
            if s.contains_absolute() {
                self.absolute = Some(value);
            }
            if s.contains_fixed_at(root) {
                self.fixed = Some(value);
            }
        }
        self
    }
}

type ClipWindow = [Option<[f64; 2]>; 2];
const UNCLIPPED: ClipWindow = [None, None];
impl Scope<ClipWindow> {
    /// 双轴裁剪只在所有可能的包含块链都已被截断后才允许停止下探。
    fn closed(self, flow: ClipWindow) -> bool {
        let both = |c: ClipWindow| c[0].is_some() && c[1].is_some();
        both(flow) && self.absolute.is_none_or(both) && self.fixed.is_none_or(both)
    }
}

/// 一次布局里滚动相关的结果（键为节点，含生成内容；导出时只保留源 DOM 节点）。
#[derive(Debug, Clone, Default)]
pub(crate) struct ScrollOutcome {
    pub ports: crate::scroll_context::Ports,
    /// 各滚动容器实际采用的偏移（夹取后，含 0）。列出排版快照里带了偏移的容器，以及初始偏移 0
    /// 落在区间外、被夹成非零值的容器（稳定槽让原点在右 / 下侧的轴最大值为负）。
    pub offsets: BTreeMap<NodeId, [f64; 2]>,
    /// 各滚动容器的滚动位置取值区间（所有生成盒子的滚动容器）。
    pub ranges: BTreeMap<NodeId, ScrollRange>,
    /// 各滚动容器的可滚动溢出尺寸（Blink `PaintLayerScrollableArea::ScrollWidth` /
    /// `ScrollHeight`，即 `overflow_rect_` 的尺寸）。
    pub sizes: BTreeMap<NodeId, [f64; 2]>,
    /// 各滚动容器边框与内边距之间的滚动条与稳定槽（物理上、右、下、左，Blink
    /// `ComputeScrollbarsInternal`），只列非零的；`clientWidth` / `clientHeight` 从内边距盒里扣掉它。
    pub scrollbars: BTreeMap<NodeId, [f64; 4]>,
    /// 视口实际采用的滚动位置。
    pub viewport_offset: [f64; 2],
    /// 视口的滚动位置取值区间。
    pub viewport_range: ScrollRange,
}

/// 在可滚动溢出计算里，一个起点节点：(节点, 容器内的包含块状态, 是否为流内直接子盒)。
type ExtentSeed = (NodeId, Scope<ClipWindow>, bool);

impl LayoutContext<'_> {
    /// 先视口、再按文档先序（外层容器先）应用所有滚动偏移。外层先平移时内层容器与其内容一起
    /// 移动，内层再相对自身平移，嵌套滚动自然叠加；范围按相对位置计算，不受外层平移影响。
    /// `root_wm` 是排版采用的视口书写模式（`layout_scene` 已按 `<body>` 传播算好）。
    pub(super) fn apply_scroll_offsets(
        &mut self,
        root: NodeId,
        root_wm: WritingMode,
        viewport: [f64; 2],
    ) -> ScrollOutcome {
        let mut out = ScrollOutcome::default();
        self.apply_viewport_scroll(root, root_wm, viewport, &mut out);
        out.ports.viewport(self.dom, root, self.styles);
        for id in self.collect_scroll_containers(root, &mut out.ports) {
            let Some(ScrollExtent { range, size }) = self.scroll_range(id) else {
                continue;
            };
            out.ports.add(id, self.style(id));
            out.ranges.insert(id, range);
            out.sizes.insert(id, size);
            let strut = self.scrollbar_strut(id, self.style(id));
            if strut != [0.0; 4] {
                out.scrollbars.insert(id, strut);
            }
            // 没写过偏移的容器停在初始偏移 0 夹进区间后的位置（Blink 布局后
            // `ClampScrollOffset(GetScrollOffset())`）。
            let requested = self
                .dom
                .attr(id, fl_script::reserved_name(SCROLL_OFFSET_ATTR))
                .and_then(parse_offset);
            let offset = clamp_into(requested.unwrap_or([0.0, 0.0]), range);
            if requested.is_none() && offset == [0.0, 0.0] {
                continue;
            }
            if offset != [0.0, 0.0] {
                self.restick(Some(id), offset);
                let positioned = Scope::container(self.style(id), ());
                let seeds = self.child_seeds(id, positioned);
                self.shift_scrolled_nodes(seeds, -offset[0], -offset[1]);
            }
            out.offsets.insert(id, offset);
        }
        out
    }

    /// 视口滚动：范围是根元素及其非 `fixed` 后代的并集超出视口的部分。
    fn apply_viewport_scroll(
        &mut self,
        root: NodeId,
        root_wm: WritingMode,
        viewport: [f64; 2],
        out: &mut ScrollOutcome,
    ) {
        if !matches!(self.dom.node(root).kind, NodeKind::Element { .. })
            || self.styles.get(&root).is_none()
        {
            return;
        }
        let direction = self
            .body_of(root)
            .and_then(|b| self.styles.get(&b))
            .unwrap_or_else(|| self.style(root))
            .direction;
        let origin = scroll_origin(root_wm, direction);
        let client = Rect {
            x: 0.0,
            y: 0.0,
            width: viewport[0].max(0.0),
            height: viewport[1].max(0.0),
        };
        let mut extent = [
            client.x,
            client.y,
            client.x + client.width,
            client.y + client.height,
        ];
        if let Some(content) = self.content_extent(
            vec![(root, Scope::viewport(UNCLIPPED), true)],
            origin,
            Some(root),
        ) {
            extent = union(extent, content);
        }
        // 视口自身不预留滚动条与稳定槽（传播来的 scrollbar-gutter 未建模），可见尺寸即视口尺寸。
        let port = Scrollport {
            client,
            visible: [client.width, client.height],
        };
        let range = scroll_extent(port, extent, origin, [true, true]).range;
        out.viewport_range = range;
        let Some(requested) = self
            .dom
            .attr(root, fl_script::reserved_name(VIEWPORT_SCROLL_ATTR))
            .and_then(parse_offset)
        else {
            return;
        };
        let offset = clamp_into(requested, range);
        if offset != [0.0, 0.0] {
            self.restick(None, offset);
            self.shift_scrolled_nodes(vec![(root, Scope::viewport(()))], -offset[0], -offset[1]);
        }
        out.viewport_offset = offset;
    }

    /// 以 `scroller`（`None` 为视口）为粘性滚动容器的粘性元素，按滚动位置 `offset` 重算粘性偏移，
    /// 补上与定位阶段（滚动位置 0）的差值。在平移被滚动内容之前、滚动内容坐标里进行：
    /// Blink 的 StickyTranslation 节点挂在滚动容器的 ScrollTranslation 之下，粘性偏移按
    /// `ComputeStickyOffset(scroll_position)` 在滚动内容空间里求，再随内容一起被滚动平移。
    /// 按施加顺序（祖先先于后代）处理，祖先补的差值已随子树带给后代。
    fn restick(&mut self, scroller: Option<NodeId>, offset: [f64; 2]) {
        for i in 0..self.sticky_applied.len() {
            let (id, applied) = self.sticky_applied[i];
            if self.sticky_scroller(id) != scroller {
                continue;
            }
            let Some(rect) = self.box_rects.get(&id).copied() else {
                continue;
            };
            let base = Rect {
                x: rect.x - applied[0],
                y: rect.y - applied[1],
                ..rect
            };
            let (dx, dy) = self.sticky_offset(id, base, offset);
            let delta = [dx - applied[0], dy - applied[1]];
            if delta != [0.0, 0.0] {
                self.move_positioned(id, delta[0], delta[1]);
            }
            self.sticky_applied[i].1 = [dx, dy];
        }
    }

    /// 根元素的 `<body>` 子元素。
    fn body_of(&self, root: NodeId) -> Option<NodeId> {
        self.dom
            .node(root)
            .children
            .iter()
            .copied()
            .find(|&c| self.dom.tag_name(c) == Some("body"))
    }

    /// `overflow` 传播给视口的元素（CSS Overflow 3 §3.3）：根元素总是；根元素 `overflow` 为
    /// `visible` 时还有 `<body>`。它们自身不是滚动容器。
    fn propagates_to_viewport(&self, id: NodeId, root: NodeId) -> bool {
        if id == root {
            return true;
        }
        let root_visible = self.styles.get(&root).is_some_and(|s| {
            s.overflow_x == Overflow::Visible && s.overflow_y == Overflow::Visible
        });
        root_visible && self.body_of(root) == Some(id)
    }

    /// 文档先序的滚动容器（跳过 `display: none` 子树；不含把 overflow 传给视口的元素）。
    fn collect_scroll_containers(
        &self,
        root: NodeId,
        ports: &mut crate::scroll_context::Ports,
    ) -> Vec<NodeId> {
        let dom = self.dom;
        let styles = self.styles;
        let mut out = Vec::new();
        let mut stack = vec![(root, Scope::viewport(root))];
        while let Some((id, scope)) = stack.pop() {
            if !matches!(dom.node(id).kind, NodeKind::Element { .. }) {
                continue;
            }
            let Some(s) = styles.get(&id) else {
                continue;
            };
            if s.display == Display::None {
                continue;
            }
            if (s.overflow_x.scrollable() || s.overflow_y.scrollable())
                && !self.propagates_to_viewport(id, root)
            {
                out.push(id);
            }
            // 沿用滚动位移和裁剪选包含块的规则。普通流无须为每个节点存一份父指针。
            if id != root
                && s.display != Display::Contents
                && matches!(s.position, Position::Fixed | Position::Absolute)
            {
                ports.jump(id, scope.select(s, root));
            }
            let next = scope.descend(s, id, id == root);
            stack.extend(
                dom.node(id)
                    .children
                    .iter()
                    .rev()
                    .map(|&child| (child, next)),
            );
        }
        out
    }

    /// 滚动容器的取值区间与可滚动溢出尺寸；不是滚动容器或没有盒子时为 `None`。
    fn scroll_range(&self, id: NodeId) -> Option<ScrollExtent> {
        let style = self.style(id);
        if matches!(style.display, Display::None | Display::Contents) {
            return None;
        }
        let axes = [style.overflow_x.scrollable(), style.overflow_y.scrollable()];
        if !axes[0] && !axes[1] {
            return None;
        }
        let rect = *self.box_rects.get(&id)?;
        let [bt, br, bb, bl] = style.border_width;
        let padding_box = [
            (rect.width - bl - br).max(0.0),
            (rect.height - bt - bb).max(0.0),
        ];
        // 客户区扣掉滚动条与稳定槽（物理上、右、下、左）；可见尺寸只扣真实滚动条。
        let [st, sr, sb, sl] = self.scrollbar_strut(id, style);
        let [bar_w, bar_h] = self.scrollbar_bars(id, style);
        let client = Rect {
            x: rect.x + bl + sl,
            y: rect.y + bt + st,
            width: (padding_box[0] - sl - sr).max(0.0),
            height: (padding_box[1] - st - sb).max(0.0),
        };
        let port = Scrollport {
            client,
            visible: [
                (padding_box[0] - bar_w).max(0.0),
                (padding_box[1] - bar_h).max(0.0),
            ],
        };
        let origin = scroll_origin(style.writing_mode, style.direction);
        let mut extent = [
            client.x,
            client.y,
            client.x + client.width,
            client.y + client.height,
        ];
        let positioned = Scope::container(style, UNCLIPPED);
        let seeds: Vec<ExtentSeed> = self
            .dom
            .node(id)
            .children
            .iter()
            .map(|&c| (c, positioned, true))
            .collect();
        if let Some(mut content) = self.content_extent(seeds, origin, None) {
            // 末端（与原点相对的一侧）补上容器自身已解析的内边距（兼容 `%` padding）。
            let pad = self.resolved_padding(id);
            if origin.x_end {
                content[0] -= pad[3];
            } else {
                content[2] += pad[1];
            }
            if origin.y_end {
                content[1] -= pad[0];
            } else {
                content[3] += pad[2];
            }
            extent = union(extent, content);
        }
        Some(scroll_extent(port, extent, origin, axes))
    }

    /// 被滚动内容（未平移时的坐标）的边界 `[左, 上, 右, 下]`；没有内容时为 `None`。
    /// 流内直接子盒带上末端外边距；向视口传播 `overflow` 的 `<html>`/`<body>` 不截断遍历；
    /// 嵌套单轴裁剪容器只夹紧被裁剪轴，未裁剪轴上的后代溢出仍计入滚动范围。
    fn content_extent(
        &self,
        seeds: Vec<ExtentSeed>,
        origin: ScrollOrigin,
        viewport_root: Option<NodeId>,
    ) -> Option<[f64; 4]> {
        let dom = self.dom;
        let styles = self.styles;
        let mut acc: Option<[f64; 4]> = None;
        let mut add = |r: [f64; 4], clip: [Option<[f64; 2]>; 2]| {
            let mut b = r;
            if let Some([cx0, cx1]) = clip[0] {
                b[0] = b[0].clamp(cx0, cx1);
                b[2] = b[2].clamp(cx0, cx1);
            }
            if let Some([cy0, cy1]) = clip[1] {
                b[1] = b[1].clamp(cy0, cy1);
                b[3] = b[3].clamp(cy0, cy1);
            }
            acc = Some(match acc {
                Some(a) => union(a, b),
                None => b,
            });
        };
        let intersect_axis = |cur: Option<[f64; 2]>, lo: f64, hi: f64| -> [f64; 2] {
            match cur {
                Some([a, b]) => {
                    let l = a.max(lo);
                    let r = b.min(hi).max(l);
                    [l, r]
                }
                None => [lo, hi.max(lo)],
            }
        };
        let mut stack: Vec<(NodeId, Scope<ClipWindow>, bool, ClipWindow)> = seeds
            .into_iter()
            .rev()
            .map(|(n, p, d)| (n, p, d, [None, None]))
            .collect();
        while let Some((n, positioned, direct, clip)) = stack.pop() {
            match &dom.node(n).kind {
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get(&n) {
                        for r in tc.rects.iter().flatten() {
                            add([r.x, r.y, r.x + r.width, r.y + r.height], clip);
                        }
                    }
                }
                NodeKind::Element { .. } => {
                    let Some(s) = styles.get(&n) else {
                        continue;
                    };
                    let Some(clip) = positioned.select(s, clip) else {
                        continue;
                    };
                    let mut next_clip = clip;
                    let is_vp_propagated =
                        viewport_root.is_some_and(|vr| self.propagates_to_viewport(n, vr));
                    if s.display != Display::Contents {
                        if let Some(r) = self.box_rects.get(&n) {
                            let mut b = [r.x, r.y, r.x + r.width, r.y + r.height];
                            if direct && !s.position.out_of_flow() {
                                let margin = self.resolved_margin(n);
                                // [上, 右, 下, 左]：只在末端加外边距（负外边距不收缩溢出）。
                                if origin.x_end {
                                    b[0] -= margin[3].max(0.0);
                                } else {
                                    b[2] += margin[1].max(0.0);
                                }
                                if origin.y_end {
                                    b[1] -= margin[0].max(0.0);
                                } else {
                                    b[3] += margin[2].max(0.0);
                                }
                            }
                            add(b, clip);
                            // 非传播容器按轴裁剪，未被裁剪的轴仍允许后代扩大可滚动范围。
                            if !is_vp_propagated {
                                if s.overflow_x.clips() || s.contains_paint() {
                                    next_clip[0] =
                                        Some(intersect_axis(next_clip[0], r.x, r.x + r.width));
                                }
                                if s.overflow_y.clips() || s.contains_paint() {
                                    next_clip[1] =
                                        Some(intersect_axis(next_clip[1], r.y, r.y + r.height));
                                }
                            }
                        }
                    }
                    let p = positioned.descend(s, next_clip, viewport_root == Some(n));
                    if p.closed(next_clip) {
                        continue;
                    }
                    let next_direct =
                        (direct && s.display == Display::Contents) || viewport_root == Some(n);
                    stack.extend(
                        dom.node(n)
                            .children
                            .iter()
                            .rev()
                            .map(|&c| (c, p, next_direct, next_clip)),
                    );
                }
                _ => {}
            }
        }
        acc
    }

    /// 容器子节点作为平移起点。
    fn child_seeds(&self, id: NodeId, positioned: Scope<()>) -> Vec<(NodeId, Scope<()>)> {
        self.dom
            .node(id)
            .children
            .iter()
            .map(|&c| (c, positioned))
            .collect()
    }

    /// 盒片段及绘制矩形以同一布局单位移位。旋转面保留自己的变换坐标。
    fn shift_scrolled_box(&mut self, n: NodeId, dx: f64, dy: f64) {
        let shift = |r: &mut Rect| {
            r.x = snap_layout_unit(r.x + dx);
            r.y = snap_layout_unit(r.y + dy);
        };
        if let Some(parts) = self.tracks.fragments.get_mut(&n) {
            parts.iter_mut().for_each(shift);
        }
        if let Some(r) = self.box_rects.get_mut(&n) {
            shift(r);
        }
        if let Some(r) = self.paint_boxes.get_mut(&n) {
            shift(r);
        }
        if let Some(surface) = self.rotated.get_mut(&n) {
            surface.transform(1., 1., dx, dy);
        }
    }

    /// 把起点节点及其随之滚动的后代平移 `(dx, dy)`。元素滚动容器以子节点为起点（容器自身的
    /// 盒、背景与边框不动）；视口以根元素为起点（根元素的盒一起移动）。
    fn shift_scrolled_nodes(&mut self, seeds: Vec<(NodeId, Scope<()>)>, dx: f64, dy: f64) {
        let dom = self.dom;
        let styles = self.styles;
        let mut stack: Vec<(NodeId, Scope<()>)> = seeds.into_iter().rev().collect();
        while let Some((n, positioned)) = stack.pop() {
            match &dom.node(n).kind {
                NodeKind::Text(_) => {
                    self.display_items.transform(n, 1., 1., dx, dy);
                    if let Some(tc) = self.text_clusters.get_mut(&n) {
                        for r in tc.rects.iter_mut().flatten() {
                            r.x = snap_layout_unit(r.x + dx);
                            r.y = snap_layout_unit(r.y + dy);
                        }
                    }
                }
                NodeKind::Element { .. } => {
                    let Some(s) = styles.get(&n) else {
                        continue;
                    };
                    if positioned.select(s, ()).is_none() {
                        continue;
                    }
                    self.display_items.transform(n, 1., 1., dx, dy);
                    if s.display != Display::Contents {
                        self.shift_scrolled_box(n, dx, dy);
                    }
                    let p = positioned.descend(
                        s,
                        (),
                        s.contains_fixed() && dom.document_element() == Some(n),
                    );
                    stack.extend(dom.node(n).children.iter().rev().map(|&c| (c, p)));
                }
                _ => {}
            }
        }
    }
}

/// 两个边界 `[左, 上, 右, 下]` 的并集。
fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_parse_strictly() {
        assert_eq!(parse_offset("0 40"), Some([0.0, 40.0]));
        assert_eq!(parse_offset("12.5 3"), Some([12.5, 3.0]));
        assert_eq!(parse_offset("-30 0"), Some([-30.0, 0.0]));
        assert_eq!(parse_offset("1"), None);
        assert_eq!(parse_offset("1 2 3"), None);
        assert_eq!(parse_offset("NaN 2"), None);
    }

    #[test]
    fn origins_follow_writing_mode() {
        use Direction::{Ltr, Rtl};
        use WritingMode::{HorizontalTb, VerticalLr, VerticalRl};
        let o = |x_end, y_end| ScrollOrigin { x_end, y_end };
        assert_eq!(scroll_origin(HorizontalTb, Ltr), o(false, false));
        assert_eq!(scroll_origin(HorizontalTb, Rtl), o(true, false));
        assert_eq!(scroll_origin(VerticalRl, Ltr), o(true, false));
        assert_eq!(scroll_origin(VerticalRl, Rtl), o(true, true));
        assert_eq!(scroll_origin(VerticalLr, Ltr), o(false, false));
        assert_eq!(scroll_origin(VerticalLr, Rtl), o(false, true));
    }

    #[test]
    fn ranges_extend_away_from_the_origin() {
        let client = Rect {
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 50.0,
        };
        // 内容向左溢出 40、向下溢出 30。
        let extent = [-30.0, 10.0, 110.0, 90.0];
        let ltr = ScrollOrigin {
            x_end: false,
            y_end: false,
        };
        let rtl = ScrollOrigin {
            x_end: true,
            y_end: false,
        };
        // 没有滚动条与稳定槽：可见尺寸即客户区尺寸。
        let port = Scrollport {
            client,
            visible: [100.0, 50.0],
        };
        let range = |origin, axes| scroll_extent(port, extent, origin, axes).range;
        assert_eq!(range(ltr, [true, true]), [[0.0, 0.0], [0.0, 30.0]]);
        assert_eq!(range(rtl, [true, true]), [[-40.0, 0.0], [0.0, 30.0]]);
        assert_eq!(range(rtl, [false, true]), [[0.0, 0.0], [0.0, 30.0]]);
        // 可滚动溢出：原点一侧之外的溢出不计入（LTR 左侧的 40 不可达）。
        assert_eq!(
            scroll_extent(port, extent, ltr, [true, true]).size,
            [100.0, 80.0]
        );
        assert_eq!(
            scroll_extent(port, extent, rtl, [true, true]).size,
            [140.0, 80.0]
        );
        assert_eq!(
            clamp_into([5.0, 99.0], [[-40.0, 0.0], [0.0, 30.0]]),
            [0.0, 30.0]
        );
        assert_eq!(
            clamp_into([-55.0, -1.0], [[-40.0, 0.0], [0.0, 30.0]]),
            [-40.0, 0.0]
        );
    }

    #[test]
    fn stable_gutters_shift_the_scroll_origin() {
        // 横排 RTL、`scrollbar-gutter: stable`（左侧槽 15）：内边距盒 [5, 205]，客户区 [20, 205]，
        // 可见尺寸 200（不扣槽）。CfT 158 实测（--hide-scrollbars）：内容 190 宽时 scrollLeft 恒为 −5，
        // 250 宽时取 [−65, −15]，初始 −15。
        let rtl = ScrollOrigin {
            x_end: true,
            y_end: false,
        };
        let port = Scrollport {
            client: Rect {
                x: 20.0,
                y: 5.0,
                width: 185.0,
                height: 10.0,
            },
            visible: [200.0, 10.0],
        };
        let fits = scroll_extent(port, [15.0, 5.0, 205.0, 15.0], rtl, [true, true]);
        assert_eq!(fits.range, [[-5.0, -5.0], [0.0, 0.0]]);
        assert_eq!(fits.size, [190.0, 10.0]);
        let wide = scroll_extent(port, [-45.0, 5.0, 205.0, 15.0], rtl, [true, true]);
        assert_eq!(wide.range, [[-65.0, -15.0], [0.0, 0.0]]);
        assert_eq!(clamp_into([0.0, 0.0], wide.range), [-15.0, 0.0]);
        // 横排 LTR、`stable both-edges`（两侧各 15）：客户区 [20, 190]；内容 250 宽时取 [0, 50]。
        let ltr = ScrollOrigin {
            x_end: false,
            y_end: false,
        };
        let both = Scrollport {
            client: Rect {
                x: 20.0,
                y: 5.0,
                width: 170.0,
                height: 10.0,
            },
            visible: [200.0, 10.0],
        };
        let ltr_wide = scroll_extent(both, [20.0, 5.0, 270.0, 15.0], ltr, [true, true]);
        assert_eq!(ltr_wide.range, [[0.0, 50.0], [0.0, 0.0]]);
        assert_eq!(ltr_wide.size, [250.0, 10.0]);
    }
}
