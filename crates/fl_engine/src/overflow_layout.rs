//! 溢出与包含的布局机制（对照 Blink / Chromium 分支 8127）：
//!
//! - 滚动条占位：`LayoutBox::ComputeScrollbarsInternal` 与 `HasScrollbarGutters`。
//!   参考端以 `--hide-scrollbars` 启动，`ComputeScrollbarExistence` 因此不产生真实滚动条；
//!   但 `scrollbar-gutter: stable` 仍按主题的假想厚度（Linux 经典 Aura 主题 15px，
//!   `scrollbar-width: thin` 为 2/3 取整得 10px）预留，覆盖式（overlay）主题不预留。
//!   见 [`ScrollbarTheme`]。
//! - `text-overflow`：`LineTruncator::TruncateLine`，在行盒放置完成后沿行内轴（横排为 x、
//!   竖排为 y）隐藏越界的内容并把省略号紧贴在剩余内容末端。文字按 HarfBuzz 簇截断
//!   （`ShapeResult::OffsetToFit` 用 `BreakGlyphsOption(false)`：连字与基字 + 组合附标
//!   整体保留或整体隐藏），原子行内盒整体处理。
//! - `-webkit-line-clamp`（旧式行为，`CSSLineClamp` 未启用）：`BlockLineClampData`。
//!   行数跨非独立格式化上下文的后代块累计；到达截断行且其后仍有内容时在该行放省略号，
//!   截断链上每个块的自动块尺寸取截断时的流内位置加自身块轴结束侧内边距与边框
//!   （横排为高度；竖排为宽度，rl 的块轴结束侧在左）；
//!   截断点之后的内容仍然排版、绘制（溢出由 overflow 裁剪）。
//! - 尺寸包含与 `content-visibility`：`EffectiveContainment`、`contain-intrinsic-size`。
//!   被跳过的内容仍做强制布局（参考端读取几何会触发），但不绘制。
//!   `auto` 按 Blink `DisplayLockContext` / `DisplayLockDocumentState`：元素一开始全部锁定，
//!   排版后由交叉观察器（目标矩形按视口尺寸 150% 外扩）判定；每个元素的第一次通知同步
//!   生效，相交的解锁并重新排版，直到不再有新的首次通知解锁元素。之后的通知是异步的
//!   （下一帧），参考端在固定视口下只取首帧，见 [`ContentVisibilityObserver`]；
//!   重排由 `layout` 的多遍排版驱动 `settle_layout` 执行。
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use super::{
    snap_layout_unit, BlockResult, DisplayItem, InlineItem, InlinePayload, LayoutContext, LineGeom,
    MarginStrut, NodeId, PositionedGlyph, Rect, StyledFontSubrun, VerticalBlockResult, IDENTITY,
};
use crate::style::overflow_style::{ClipBox, ContentVisibility, ScrollbarWidth, TextOverflow};
use crate::style::{ComputedStyle, Direction, LengthOrAuto, Overflow, WritingMode};
use crate::text::{ceil_layout_unit, is_vertical_upright, shape_run, ShapeOptions};

/// 滚动条主题。决定真实滚动条是否占位，以及 `scrollbar-gutter` 的预留厚度。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScrollbarTheme {
    /// 参考端：经典 Aura 主题 + `--hide-scrollbars`。真实滚动条不存在，稳定槽仍预留。
    #[default]
    HiddenClassic,
    /// 经典（非覆盖式）滚动条：`scroll` 恒定占位，`auto` 溢出时占位。
    Classic,
    /// 覆盖式滚动条：既不占位，也不预留稳定槽。
    Overlay,
}

impl ScrollbarTheme {
    /// `ScrollbarThemeAura::ScrollbarThickness`：轨道宽度乘比例后截断为整数。
    fn thickness(self, width: ScrollbarWidth) -> f64 {
        width.classic_thickness()
    }
}

/// 截断行的块轴结束位置。绝对坐标会被之后的外边距折叠平移，所以挂在随子树移动的锚上。
/// `d` 为相对锚点盒在块轴上的偏移（横排为 y，竖排为 x）。
#[derive(Debug, Clone, Copy)]
enum Anchor {
    Text {
        node: NodeId,
        cluster: usize,
        d: f64,
    },
    Box {
        id: NodeId,
        d: f64,
    },
    Abs(f64),
}

#[derive(Debug, Clone, Copy)]
struct Clamp {
    root: NodeId,
    /// 截断根的块轴为物理 x（竖排书写模式）。
    vertical: bool,
    /// Blink `lines_until_clamp`：为 1 时当前行就是截断行，可以变成负数。
    lines_until_clamp: i64,
    /// 截断后的流内位置（截断行的块轴结束边，或链上已截断块的边框盒块轴结束边）。
    bottom: Option<Anchor>,
    /// 截断行的基线（仅横排）。
    baseline: Option<Anchor>,
    /// 截断之后才开始排版的块里第一个流内片段（行或子块）的块轴结束位置与基线：
    /// Blink `LineClampData::UpdateAfterLayout` 在 `IsPastClampPoint()` 时把第一个子片段之后的
    /// 流内位置记为 `previous_inflow_position_when_clamped`，旧式行为下该块的自动块尺寸就
    /// 取这个位置（`BlockLayoutAlgorithm::FinishLayout`），所以截断之后的每个块只保留首个片段的尺寸。
    first_end: Option<(Anchor, Option<Anchor>)>,
}

/// 行内截断的最小单元：同一 HarfBuzz 簇的全部字形（Blink 的「字形序列」）。
/// `start..end` 为单元在行内轴上的笔位区间（不含附标偏移等墨迹位移）。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct GlyphUnit {
    pub(super) glyphs: Range<usize>,
    pub(super) start: f64,
    pub(super) end: f64,
}

/// 把逐字形的 `(笔位, 行内前进量, 簇)` 按簇合并成截断单元。整形结果里同一簇的字形相邻
/// （RTL 也一样），所以只需合并相邻的同簇字形。
pub(super) fn group_glyph_units(pens: &[(f64, f64, usize)]) -> Vec<GlyphUnit> {
    let mut out: Vec<GlyphUnit> = Vec::new();
    let mut last_cluster = None;
    for (i, &(pen, advance, cluster)) in pens.iter().enumerate() {
        let (start, end) = (pen.min(pen + advance), pen.max(pen + advance));
        if last_cluster == Some(cluster) {
            if let Some(unit) = out.last_mut() {
                unit.glyphs.end = i + 1;
                unit.start = unit.start.min(start);
                unit.end = unit.end.max(end);
                continue;
            }
        }
        out.push(GlyphUnit {
            glyphs: i..i + 1,
            start,
            end,
        });
        last_cluster = Some(cluster);
    }
    out
}

/// Blink `ShapeResult::OffsetToFit`（不拆字形）：LTR 时单元结束端不越过 `limit` 才保留，
/// RTL 时单元起始端不越过 `limit` 才保留。落在单元内部的位置整体舍弃该单元。
fn unit_fits(start: f64, end: f64, limit: f64, rtl: bool) -> bool {
    if rtl {
        start >= limit - ellipsis_eps()
    } else {
        end <= limit + ellipsis_eps()
    }
}

/// 本模块在排版期间维护的状态。
#[derive(Debug, Default)]
pub(super) struct OverflowState {
    pub(super) theme: ScrollbarTheme,
    clamp: Option<Clamp>,
    /// 被 `text-overflow` / line-clamp 省略号隐藏的原子行内盒（Blink `SetIsTruncated`）。
    pub(super) truncated: BTreeSet<NodeId>,
    /// `content-visibility` 跳过内容的元素：自身照常绘制，后代不绘制。
    pub(super) skipped: BTreeSet<NodeId>,
    /// 已收到「与视口相交」首次通知而解锁的 `content-visibility: auto` 元素（本次排版的输入）。
    pub(super) cv_unlocked: BTreeSet<NodeId>,
    /// 本次排版中不在锁定子树内、因而会被交叉观察器计算的 `auto` 元素。
    cv_observed: BTreeSet<NodeId>,
    /// 当前所在的锁定（跳过内容）祖先层数。
    lock_depth: usize,
    /// 经典滚动条主题下因 `overflow: auto` 溢出而出现竖向滚动条的元素。
    auto_scrollbar: BTreeSet<NodeId>,
    /// 文字字形绘制项（显示项下标）的截断单元，行放置完成后由截断逻辑取走。
    glyph_units: BTreeMap<usize, Vec<GlyphUnit>>,
    /// 被省略号截断、因而另有一份截断副本片段的文字子项的首个字素簇 `(文本节点, 簇下标)`
    /// （Blink `LineTruncator::TruncateLine` 隐藏原片段并插入截断副本）。
    pub(super) truncated_copy_starts: BTreeSet<(NodeId, usize)>,
}

impl OverflowState {
    /// 仅保留成行所需的溢出信息。绘制滚动条等页内状态由新布局重新生成。
    pub(super) fn copy_flow(&self) -> Self {
        Self {
            clamp: self.clamp,
            truncated: self.truncated.clone(),
            skipped: self.skipped.clone(),
            cv_observed: self.cv_observed.clone(),
            lock_depth: self.lock_depth,
            auto_scrollbar: self.auto_scrollbar.clone(),
            glyph_units: self.glyph_units.clone(),
            truncated_copy_starts: self.truncated_copy_starts.clone(),
            ..Self::new(self.theme, self.cv_unlocked.clone())
        }
    }

    /// 单遍排版的初始状态：滚动条主题与此前各遍累积解锁的 `content-visibility: auto` 元素。
    pub(super) fn new(theme: ScrollbarTheme, cv_unlocked: BTreeSet<NodeId>) -> Self {
        Self {
            theme,
            cv_unlocked,
            ..Default::default()
        }
    }
}

/// 行的书写轴与绘制参数。
#[derive(Debug, Clone, Copy)]
pub(super) enum LineAxis {
    /// 横排：行内轴为 x。
    Horizontal(LineGeom),
    /// 竖排：行内轴为 y，自上而下；`center_x` 为列中线（字形绘制原点）。
    Vertical { center_x: f64 },
}

/// 一行放置完成后交给 [`LayoutContext::finish_line_overflow`] 的信息。
/// 行内坐标沿 [`LineAxis`] 的行内轴取物理值。
pub(super) struct LineOverflow<'x> {
    pub(super) container_id: NodeId,
    pub(super) style: &'x ComputedStyle,
    /// 本行开始放置前的显示项数。
    pub(super) paint_start: usize,
    /// 扣除 `text-indent` 后的行内可用区间起点与长度。
    pub(super) line_left: f64,
    pub(super) line_width: f64,
    /// 本行内容在行内轴上的两端。
    pub(super) edges: (f64, f64),
    /// 合法悬挂于版心外缘的标点总行进宽度（不计入 `text-overflow: ellipsis` 溢出判定）。
    pub(super) hung_inline: f64,
    pub(super) line_items: &'x [InlineItem],
    /// 同一行内格式化上下文中本行之后还有行。
    pub(super) more_lines: bool,
    /// 本行内格式化上下文的最后一个子节点（用来向后查找截断点之后的内容）。
    pub(super) last_child: Option<NodeId>,
    /// 行在块轴上的结束坐标（横排为行底；竖排 rl 为列左缘，lr 为列右缘）。
    pub(super) block_end: f64,
    pub(super) axis: LineAxis,
}

/// `content-visibility: auto` 的首帧：先按全部锁定排版，交叉观察器对每个元素的第一次
/// 通知同步生效（`ProcessDisplayLockActivationObservation` 中
/// `!HadAnyViewportIntersectionNotifications()` 的分支），相交的解锁后在同一生命周期内
/// 重新排版。新排进来的元素（原先嵌在锁定子树内）在下一次排版后同样收到首次通知；
/// 已通知过的元素之后的变化要等下一帧，不在首帧快照里。
#[derive(Debug, Default)]
pub(super) struct ContentVisibilityObserver {
    /// 已收到过首次通知的元素（之后的通知属于下一帧）。
    notified: BTreeSet<NodeId>,
}

impl ContentVisibilityObserver {
    /// 并入一遍排版的观察结果 `(元素, 是否与视口相交)`：首次通知且相交的元素加入 `unlocked`。
    /// 返回是否有新解锁的元素（需要重排）。
    pub(super) fn absorb(
        &mut self,
        observed: Vec<(NodeId, bool)>,
        unlocked: &mut BTreeSet<NodeId>,
    ) -> bool {
        let mut changed = false;
        for (id, intersects) in observed {
            if self.notified.insert(id) && intersects {
                unlocked.insert(id);
                changed = true;
            }
        }
        changed
    }
}

fn ellipsis_eps() -> f64 {
    1. / 128.
}

/// `DisplayLockDocumentState` 的交叉观察器：目标矩形四周各外扩视口宽 / 高的 150%
/// （`kApplyMarginToTarget` 的百分比以根矩形即视口为基准），与视口 `[0, w] × [0, h]`
/// 按 `InclusiveIntersect` 求交，相邻也算相交（`isIntersecting` 为真）。
fn viewport_relevant(r: Rect, viewport_width: f64, viewport_height: f64) -> bool {
    const MARGIN: f64 = 1.5;
    let mx = viewport_width * MARGIN;
    let my = viewport_height * MARGIN;
    let (l, t) = (r.x - mx, r.y - my);
    let (rt, b) = (r.x + r.width + mx, r.y + r.height + my);
    l.max(0.) <= rt.min(viewport_width) && t.max(0.) <= b.min(viewport_height)
}

impl LayoutContext<'_> {
    /// Blink `LayoutBox::ComputeScrollbarsInternal`（含稳定槽），物理上、右、下、左。
    pub(super) fn scrollbar_strut(&self, id: NodeId, style: &ComputedStyle) -> [f64; 4] {
        let mut strut = [0.; 4];
        if !self.respects_scrollbars(id, style) {
            return strut;
        }
        let thickness = self
            .overflow
            .theme
            .thickness(style.overflow_ext.scrollbar_width);
        let scrollable = Overflow::scrollable;
        let horizontal = style.writing_mode == WritingMode::HorizontalTb;
        let x = &style.overflow_ext;
        let gutter = x.scrollbar_gutter_stable && self.overflow.theme != ScrollbarTheme::Overlay;
        let left = horizontal && style.direction == Direction::Rtl;
        let [vertical_bar, horizontal_bar] = self.scrollbar_bars(id, style);
        // 竖向滚动条（右侧，RTL 横排在左侧）。
        let vertical = if gutter && horizontal && scrollable(style.overflow_y) {
            Some(x.scrollbar_gutter_both)
        } else if vertical_bar > 0. {
            Some(false)
        } else {
            None
        };
        if let Some(both) = vertical {
            if left || both {
                strut[3] = thickness;
            }
            if !left || both {
                strut[1] = thickness;
            }
        }
        // 横向滚动条（底部），稳定槽只对竖排生效。
        if gutter && !horizontal && scrollable(style.overflow_x) {
            strut[2] = thickness;
            if x.scrollbar_gutter_both {
                strut[0] = thickness;
            }
        } else if horizontal_bar > 0. {
            strut[2] = horizontal_bar;
        }
        strut
    }

    /// 真实存在的滚动条：竖向滚动条宽度与横向滚动条高度（Blink
    /// `PaintLayerScrollableArea::VerticalScrollbarWidth` / `HorizontalScrollbarHeight`）。
    /// 只有经典主题才有占位的滚动条；参考端的 `--hide-scrollbars` 与覆盖式主题都为 0，稳定槽
    /// （`scrollbar-gutter`）不算滚动条。
    pub(super) fn scrollbar_bars(&self, id: NodeId, style: &ComputedStyle) -> [f64; 2] {
        if self.overflow.theme != ScrollbarTheme::Classic || !self.respects_scrollbars(id, style) {
            return [0.; 2];
        }
        let thickness = self
            .overflow
            .theme
            .thickness(style.overflow_ext.scrollbar_width);
        let vertical = style.overflow_y == Overflow::Scroll
            || (style.overflow_y == Overflow::Auto && self.overflow.auto_scrollbar.contains(&id));
        let horizontal = style.overflow_x == Overflow::Scroll;
        [
            if vertical { thickness } else { 0. },
            if horizontal { thickness } else { 0. },
        ]
    }

    /// 盒子自身能否显示滚动条：非原子行内盒不遵从 overflow（`RespectsCSSOverflow`）；视口定义元素的
    /// overflow 与 scrollbar-gutter 传播给视口，本身不预留。
    fn respects_scrollbars(&self, id: NodeId, style: &ComputedStyle) -> bool {
        !matches!(
            style.display,
            crate::style::Display::Inline | crate::style::Display::Contents
        ) && !self.is_viewport_defining(id)
    }

    /// Blink `Document::ViewportDefiningElement`：根元素；根为 visible 时其 body。
    pub(super) fn is_viewport_defining(&self, id: NodeId) -> bool {
        let Some(root) = self.dom.document_element() else {
            return false;
        };
        if id == root {
            return true;
        }
        let root_style = self.style(root);
        self.dom.tag_name(id) == Some("body")
            && self.dom.node(id).parent == Some(root)
            && !root_style.overflow_x.clips()
            && !root_style.overflow_y.clips()
    }

    /// 块盒排版入口：在 [`Self::layout_block_box_flow`] 外处理 line-clamp 状态、
    /// 尺寸包含、`content-visibility` 与经典滚动条的 auto 重排。
    pub(super) fn layout_block_box(
        &mut self,
        id: NodeId,
        avail_x: f64,
        avail_y: f64,
        containing_width: f64,
        is_bfc_root: bool,
    ) -> BlockResult {
        let style = self.style(id);
        let clamp_lines = style.overflow_ext.line_clamp;
        let horizontal = style.writing_mode == WritingMode::HorizontalTb;
        let independent = is_bfc_root || style.flow_root || self.establishes_independent_fc(id);
        // 独立格式化上下文内的行不计入外层 line-clamp（Blink `IsFormattingContextRoot`）。
        // 竖排截断根交给竖排入口 [`Self::layout_vertical_block`] 建立。
        let saved_clamp = if clamp_lines > 0 && horizontal {
            Some(self.overflow.clamp.replace(Clamp {
                root: id,
                vertical: false,
                lines_until_clamp: i64::from(clamp_lines),
                bottom: None,
                baseline: None,
                first_end: None,
            }))
        } else if independent {
            Some(self.overflow.clamp.take())
        } else {
            None
        };
        let clamped_before = self.overflow.clamp.is_some_and(|c| c.bottom.is_some());
        let outer_first = self.enter_past_clamp(clamped_before);
        let paint_start = self.display_items.len();
        let locked = self.enter_display_lock(id);

        let mut result =
            self.layout_block_box_flow(id, avail_x, avail_y, containing_width, is_bfc_root);
        if self.wants_auto_scrollbar(id) {
            // 经典主题：auto 溢出后出现竖向滚动条，按缩窄后的内容宽度重排一次。
            self.tracks.rollback(paint_start);
            self.display_items.truncate(paint_start);
            self.overflow.auto_scrollbar.insert(id);
            if let Some(c) = self.overflow.clamp.as_mut() {
                if !clamped_before {
                    c.bottom = None;
                    c.baseline = None;
                }
            }
            result =
                self.layout_block_box_flow(id, avail_x, avail_y, containing_width, is_bfc_root);
        }
        if locked {
            self.overflow.lock_depth -= 1;
        }
        if !clamped_before {
            self.apply_clamp_size(id, &mut result);
        } else {
            if let Some((end, baseline)) = self.take_first_fragment_end() {
                self.clamp_block_size_at(id, &mut result, end, baseline, false);
            }
            self.leave_past_clamp(id, outer_first, false);
        }
        if let Some(saved) = saved_clamp {
            self.overflow.clamp = saved;
        }
        self.apply_size_containment(id, paint_start, &mut result);
        result
    }

    /// 竖排块盒排版入口：在 [`Self::layout_vertical_block_flow`] 外处理 line-clamp。
    /// 竖排时块轴为 x，截断链上的块以截断列的块轴结束边确定自动宽度。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_vertical_block(
        &mut self,
        id: NodeId,
        origin_x: f64,
        avail_y: f64,
        containing_height: f64,
        is_bfc_root: bool,
        is_root_html: bool,
        content_height_override: Option<f64>,
        parent_wm: WritingMode,
    ) -> VerticalBlockResult {
        let style = self.style(id);
        let clamp_lines = style.overflow_ext.line_clamp;
        let vertical = style.writing_mode != WritingMode::HorizontalTb;
        // 入口分派：竖排表格走表格算法（列沿物理竖直方向排列，行沿块轴推进，见
        // table_vertical.rs），其余走块流。表格是独立格式化上下文，仍在下面的截断作用域内。
        let table = !is_root_html
            && style.display != crate::style::Display::None
            && vertical
            && style.table.role == crate::style::TableRole::Table;
        let independent = is_bfc_root || style.flow_root || self.establishes_independent_fc(id);
        let saved_clamp = if clamp_lines > 0 && vertical {
            Some(self.overflow.clamp.replace(Clamp {
                root: id,
                vertical: true,
                lines_until_clamp: i64::from(clamp_lines),
                bottom: None,
                baseline: None,
                first_end: None,
            }))
        } else if independent {
            Some(self.overflow.clamp.take())
        } else {
            None
        };
        let clamped_before = self.overflow.clamp.is_some_and(|c| c.bottom.is_some());
        let outer_first = self.enter_past_clamp(clamped_before);
        let mut result = if table {
            self.layout_vertical_table(
                id,
                origin_x,
                avail_y,
                containing_height,
                is_bfc_root,
                content_height_override,
            )
        } else {
            self.layout_vertical_block_flow(
                id,
                origin_x,
                avail_y,
                containing_height,
                is_bfc_root,
                is_root_html,
                content_height_override,
                parent_wm,
            )
        };
        if !clamped_before && vertical {
            self.apply_vertical_clamp_size(id, &mut result);
        } else if clamped_before {
            if let Some((end, _)) = self.take_first_fragment_end().filter(|_| vertical) {
                self.clamp_vertical_block_size_at(id, &mut result, end, false);
            }
            self.leave_past_clamp(id, outer_first, vertical);
        }
        if let Some(saved) = saved_clamp {
            self.overflow.clamp = saved;
        }
        result
    }

    /// 竖排版的 [`Self::apply_clamp_size`]：自动宽度截到截断列的块轴结束边。
    /// rl 的块轴起点在右，缩窄后内容整体随右边框左移；lr 保持左边不动。
    fn apply_vertical_clamp_size(&mut self, id: NodeId, result: &mut VerticalBlockResult) {
        let Some(clamp) = self.overflow.clamp else {
            return;
        };
        if !clamp.vertical {
            return;
        }
        let Some(end) = clamp.bottom else {
            return;
        };
        self.clamp_vertical_block_size_at(id, result, end, true);
    }

    /// 截断链上（或截断之后）的竖排块：自动宽度截到 `end` 所指的块轴位置。
    fn clamp_vertical_block_size_at(
        &mut self,
        id: NodeId,
        result: &mut VerticalBlockResult,
        end: Anchor,
        chain: bool,
    ) {
        let Some(end) = self.anchor_pos(end, true) else {
            return;
        };
        let style = self.style(id).clone();
        if !matches!(style.width, LengthOrAuto::Auto) || self.width_override.contains_key(&id) {
            return;
        }
        let Some(mut rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        let lr = style.writing_mode == WritingMode::VerticalLr;
        let [_, pr, _, pl] = style.padding;
        let [_, br, _, bl] = style.border_width;
        let hp = pl + pr + bl + br;
        let content = if lr {
            end - (rect.x + bl + pl)
        } else {
            rect.x + rect.width - br - pr - end
        }
        .max(0.);
        let base = self.containing_block_definite_width(id);
        let min = self
            .resolve_min_size_content(style.min_width, base, hp, style.box_sizing, None)
            .unwrap_or(0.);
        let max = self
            .resolve_max_size_content(style.max_width, base, hp, style.box_sizing, None)
            .unwrap_or(f64::INFINITY);
        let width = snap_layout_unit(content.min(max).max(min) + hp);
        if !lr {
            let dx = width - rect.width;
            if dx.abs() > 1e-9 {
                self.shift_subtree_x(id, dx);
            }
        }
        rect.width = width;
        self.box_rects.insert(id, rect);
        result.border_width = width;
        // 截断后块轴结束侧的外边距不再与子盒折叠。
        if lr {
            result.margin_right = style.margin[1];
        } else {
            result.margin_left = style.margin[3];
        }
        // 截断链上的块：外层块的截断位置改为本块的块轴结束边。
        if chain {
            if let Some(c) = self.overflow.clamp.as_mut() {
                c.bottom = Some(Anchor::Box {
                    id,
                    d: if lr { width } else { 0. },
                });
            }
        }
    }

    /// `content-visibility` 是否跳过元素内容：hidden 总是跳过；auto 在收到相交通知前锁定。
    fn cv_skips(&self, id: NodeId, style: &ComputedStyle) -> bool {
        match style.overflow_ext.content_visibility {
            ContentVisibility::Hidden => true,
            ContentVisibility::Auto => !self.overflow.cv_unlocked.contains(&id),
            ContentVisibility::Visible => false,
        }
    }

    /// 进入元素子树前：登记会被交叉观察的 `auto` 元素（锁定子树内的元素在 Blink 中
    /// 没有排版结果，观察器不会为它们给出首次通知），并在元素锁定时增加锁定层数。
    fn enter_display_lock(&mut self, id: NodeId) -> bool {
        let style = self.style(id);
        if !style.eligible_for_size_containment() {
            return false;
        }
        let auto = style.overflow_ext.content_visibility == ContentVisibility::Auto;
        let locked = self.cv_skips(id, style);
        if auto && self.overflow.lock_depth == 0 {
            self.overflow.cv_observed.insert(id);
        }
        if locked {
            self.overflow.lock_depth += 1;
        }
        locked
    }

    /// 排版结束后交叉观察器对每个被观察元素的判定：目标矩形（边框盒）四周按视口尺寸的
    /// 150%（`kViewportMarginPercentage`，`kApplyMarginToTarget`）外扩，与视口相交或
    /// 相邻即为相交（`InclusiveIntersect`）。
    pub(super) fn content_visibility_observations(&self) -> Vec<(NodeId, bool)> {
        self.overflow
            .cv_observed
            .iter()
            .filter_map(|&id| {
                let r = self.box_rects.get(&id)?;
                Some((id, self.relevant_to_viewport(*r)))
            })
            .collect()
    }

    fn wants_auto_scrollbar(&self, id: NodeId) -> bool {
        let style = self.style(id);
        if self.overflow.theme != ScrollbarTheme::Classic
            || style.overflow_y != Overflow::Auto
            || style.writing_mode != WritingMode::HorizontalTb
            || style.overflow_ext.scrollbar_gutter_stable
            || style.overflow_ext.scrollbar_width == ScrollbarWidth::None
            || self.overflow.auto_scrollbar.contains(&id)
            || self.is_viewport_defining(id)
        {
            return false;
        }
        let Some(r) = self.box_rects.get(&id) else {
            return false;
        };
        let [bt, _, bb, _] = style.border_width;
        let bottom = (r.y + r.height - bb).round();
        r.height - bt - bb > 0. && self.scrolls_past(id, [f64::INFINITY, bottom])
    }

    /// 锚点在块轴上的当前坐标（`vertical` 时取 x）。
    fn anchor_pos(&self, anchor: Anchor, vertical: bool) -> Option<f64> {
        let axis = |r: &Rect| if vertical { r.x } else { r.y };
        match anchor {
            Anchor::Text { node, cluster, d } => self
                .text_clusters
                .get(&node)?
                .rects
                .get(cluster)?
                .last()
                .map(|r| axis(r) + d),
            Anchor::Box { id, d } => self.box_rects.get(&id).map(|r| axis(r) + d),
            Anchor::Abs(p) => Some(p),
        }
    }

    /// 把块轴上的绝对坐标 `pos` 挂到本行第一个有几何的项上。
    fn line_anchor(&self, items: &[InlineItem], pos: f64, vertical: bool) -> Anchor {
        let axis = |r: &Rect| if vertical { r.x } else { r.y };
        for it in items {
            match it.payload {
                InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } => {
                    if let Some(r) = self
                        .text_clusters
                        .get(&text_node_id)
                        .and_then(|tc| tc.rects.get(cluster_idx))
                        .and_then(|rs| rs.last())
                    {
                        return Anchor::Text {
                            node: text_node_id,
                            cluster: cluster_idx,
                            d: pos - axis(r),
                        };
                    }
                }
                InlinePayload::Atomic { elem_id } => {
                    if let Some(r) = self.box_rects.get(&elem_id) {
                        return Anchor::Box {
                            id: elem_id,
                            d: pos - axis(r),
                        };
                    }
                }
                _ => {}
            }
        }
        Anchor::Abs(pos)
    }

    /// Blink 旧式 line-clamp：截断链上的块以截断时的流内位置为自动高度，
    /// 不再吸收后续子盒的外边距，也不再从截断点之后取基线。
    fn apply_clamp_size(&mut self, id: NodeId, result: &mut BlockResult) {
        let Some(clamp) = self.overflow.clamp else {
            return;
        };
        if clamp.vertical {
            return;
        }
        let Some(bottom) = clamp.bottom else {
            return;
        };
        self.clamp_block_size_at(id, result, bottom, clamp.baseline, true);
    }

    /// 截断链上（或截断之后）的横排块：自动高度取 `bottom` 所指的流内位置。
    fn clamp_block_size_at(
        &mut self,
        id: NodeId,
        result: &mut BlockResult,
        bottom: Anchor,
        baseline: Option<Anchor>,
        chain: bool,
    ) {
        let Some(bottom) = self.anchor_pos(bottom, false) else {
            return;
        };
        let style = self.style(id).clone();
        if style.writing_mode != WritingMode::HorizontalTb
            || !matches!(style.height, LengthOrAuto::Auto)
            || self.height_override.contains_key(&id)
        {
            return;
        }
        let Some(mut rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        let [pt, _, pb, _] = style.padding;
        let [bt, _, bb, _] = style.border_width;
        let strut = self.scrollbar_strut(id, &style);
        let vp = pt + pb + bt + bb;
        let content_top = rect.y + bt + pt + strut[0];
        let content = self.clamp_content_height((bottom - content_top).max(0.), &style, None, vp);
        let height = snap_layout_unit(content + vp + strut[0] + strut[2]);
        rect.height = height;
        self.box_rects.insert(id, rect);
        result.border_height = height;
        result.margin_bottom = MarginStrut::from_margin(style.margin[2]);
        result.collapsed_through = false;
        if let Some(b) = baseline.and_then(|a| self.anchor_pos(a, false)) {
            result.last_baseline = Some(b - rect.y);
        }
        // 截断链上的块：外层块的截断位置改为本块的边框盒底边。
        if chain {
            if let Some(c) = self.overflow.clamp.as_mut() {
                c.bottom = Some(Anchor::Box { id, d: height });
            }
        }
    }

    /// 进入截断之后才开始排版的块：清空首个片段记录，返回外层块的记录以便退出时恢复。
    fn enter_past_clamp(&mut self, past: bool) -> Option<(Anchor, Option<Anchor>)> {
        let c = self.overflow.clamp.as_mut().filter(|_| past)?;
        c.first_end.take()
    }

    /// 截断之后的块排完：取出本块首个片段的结束位置与基线。
    fn take_first_fragment_end(&mut self) -> Option<(Anchor, Option<Anchor>)> {
        self.overflow.clamp.as_mut()?.first_end.take()
    }

    /// 退出截断之后的块（已按首个片段截好尺寸）：外层块若还没有首个片段，本块就是。
    fn leave_past_clamp(
        &mut self,
        id: NodeId,
        outer: Option<(Anchor, Option<Anchor>)>,
        vertical: bool,
    ) {
        let lr = self.style(id).writing_mode == WritingMode::VerticalLr;
        let rect = self.box_rects.get(&id).copied();
        let Some(c) = self.overflow.clamp.as_mut() else {
            return;
        };
        c.first_end = outer.or_else(|| {
            rect.map(|r| {
                let d = match (vertical, lr) {
                    (false, _) => r.height,
                    (true, true) => r.width,
                    (true, false) => 0.,
                };
                (Anchor::Box { id, d }, None)
            })
        });
    }

    /// `contain: size`、`content-visibility: hidden`，以及首帧不与视口相交的 `auto`。
    fn apply_size_containment(&mut self, id: NodeId, paint_start: usize, result: &mut BlockResult) {
        let style = self.style(id).clone();
        let visibility = style.overflow_ext.content_visibility;
        let eligible = style.eligible_for_size_containment();
        let size_contained = style.contains_size();
        if !eligible || (!size_contained && visibility == ContentVisibility::Visible) {
            self.overflow.skipped.remove(&id);
            return;
        }
        let Some(rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        let horizontal = style.writing_mode == WritingMode::HorizontalTb;
        let auto_height = horizontal
            && matches!(style.height, LengthOrAuto::Auto)
            && !self.height_override.contains_key(&id);
        let [pt, _, pb, _] = style.padding;
        let [bt, _, bb, _] = style.border_width;
        let strut = self.scrollbar_strut(id, &style);
        let vp = pt + pb + bt + bb;
        let locked_height = if auto_height {
            let content = self.clamp_content_height(
                style.overflow_ext.contain_intrinsic[1].px(),
                &style,
                None,
                vp,
            );
            snap_layout_unit(content + vp + strut[0] + strut[2])
        } else {
            rect.height
        };
        // 锁定状态在排版前已确定（`auto` 由上一次排版后的首次相交通知解锁）。
        let skip = self.cv_skips(id, &style);
        if skip {
            // 被跳过的后代不绘制；它们的几何仍保留（参考端读取几何会强制布局）。
            let end = self.display_items.len();
            self.display_items.discard(paint_start..end);
            self.overflow.skipped.insert(id);
            result.first_baseline = None;
            result.last_baseline = None;
        } else {
            self.overflow.skipped.remove(&id);
        }
        if !(skip || size_contained) || !auto_height {
            return;
        }
        let rect = Rect {
            height: locked_height,
            ..rect
        };
        self.box_rects.insert(id, rect);
        result.border_height = locked_height;
        result.margin_bottom = MarginStrut::from_margin(style.margin[2]);
        result.collapsed_through = false;
    }

    /// Blink 内容可见性交叉观察：目标按视口尺寸的 150% 外扩，与视口相交或相邻即相关。
    fn relevant_to_viewport(&self, r: Rect) -> bool {
        viewport_relevant(r, self.viewport_width, self.viewport_height)
    }

    /// 尺寸包含的元素以 `contain-intrinsic-*` 作为内在行内尺寸；滚动条占位计入内在尺寸。
    pub(super) fn intrinsic_widths(&mut self, id: NodeId) -> (f64, f64) {
        let style = self.style(id);
        let horizontal = style.writing_mode == WritingMode::HorizontalTb;
        let contained = style.contains_size() || style.contains_inline_size();
        let strut = self.scrollbar_strut(id, style);
        let gutter = strut[1] + strut[3];
        if contained {
            let w = style.overflow_ext.contain_intrinsic[if horizontal { 0 } else { 1 }].px();
            return (w + gutter, w + gutter);
        }
        let (min, max) = self.intrinsic_widths_flow(id);
        (min + gutter, max + gutter)
    }

    /// 截断点之后是否还有内容：本行之后的兄弟及祖先的后续兄弟（直到截断根）。
    fn content_follows(&self, root: NodeId, after: Option<NodeId>) -> bool {
        let Some(mut node) = after else {
            return false;
        };
        while node != root {
            let Some(parent) = self.dom.node(node).parent else {
                return false;
            };
            let siblings = &self.dom.node(parent).children;
            let after = siblings
                .iter()
                .position(|&c| c == node)
                .map_or(0, |i| i + 1);
            if siblings[after..].iter().any(|&n| self.has_flow_content(n)) {
                return true;
            }
            node = parent;
        }
        false
    }

    fn has_flow_content(&self, id: NodeId) -> bool {
        match &self.dom.node(id).kind {
            crate::dom::NodeKind::Text(t) => !t
                .chars()
                .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')),
            crate::dom::NodeKind::Element { .. } => self.styles.get(&id).is_some_and(|s| {
                s.display != crate::style::Display::None && !s.position.out_of_flow()
            }),
            _ => false,
        }
    }

    /// 记录一个文字绘制项（显示项下标 `index`）的截断单元。下标单调增长，
    /// 不小于 `index` 的旧记录来自已回滚的排版，一并丢弃。
    pub(super) fn note_glyph_units(&mut self, index: usize, pens: &[(f64, f64, usize)]) {
        let _ = self.overflow.glyph_units.split_off(&index);
        self.overflow
            .glyph_units
            .insert(index, group_glyph_units(pens));
    }

    /// 一行放置完成后：推进 line-clamp 计数，并按 Blink `GetLineClampState` 决定是否截断。
    pub(super) fn finish_line_overflow(&mut self, line: LineOverflow<'_>) {
        // 本行的截断单元只在这里使用；更早的记录属于已经处理过的行。
        let units = std::mem::take(&mut self.overflow.glyph_units).split_off(&line.paint_start);
        // 试排可能已把本行的原子盒标成截断，按本次放置结果重新判断。
        for it in line.line_items {
            if let InlinePayload::Atomic { elem_id } = it.payload {
                self.overflow.truncated.remove(&elem_id);
            }
        }
        let vertical = matches!(line.axis, LineAxis::Vertical { .. });
        let mut clamp_here = false;
        if let Some(mut c) = self.overflow.clamp {
            // 截断之后的行：所在块若还没有首个片段，这一行就是。
            if c.bottom.is_some() && c.first_end.is_none() {
                let end = self.line_anchor(line.line_items, line.block_end, vertical);
                let baseline = match line.axis {
                    LineAxis::Horizontal(geom) => {
                        Some(self.line_anchor(line.line_items, geom.baseline, false))
                    }
                    LineAxis::Vertical { .. } => None,
                };
                c.first_end = Some((end, baseline));
            }
            if c.lines_until_clamp == 1 {
                let more = line.more_lines || self.content_follows(c.root, line.last_child);
                if more {
                    clamp_here = true;
                    c.bottom = Some(self.line_anchor(line.line_items, line.block_end, vertical));
                    c.baseline = match line.axis {
                        LineAxis::Horizontal(geom) => {
                            Some(self.line_anchor(line.line_items, geom.baseline, false))
                        }
                        LineAxis::Vertical { .. } => None,
                    };
                }
            }
            c.lines_until_clamp -= 1;
            self.overflow.clamp = Some(c);
        }
        let style = line.style;
        let text = if clamp_here {
            None
        } else {
            let effective_span = (line.edges.1 - line.edges.0 - line.hung_inline).max(0.0);
            let overflows = effective_span > line.line_width + ellipsis_eps();
            if !overflows || !style.has_non_visible_overflow() {
                return;
            }
            match &style.overflow_ext.text_overflow {
                TextOverflow::Clip => return,
                TextOverflow::Ellipsis => None,
                TextOverflow::Text(s) => Some(s.clone()),
            }
        };
        self.truncate_line(&line, text, units);
    }

    /// Blink `LineTruncator::TruncateLine`。`custom` 为 `text-overflow` 字符串，否则用省略号。
    /// 所有坐标沿行内轴：横排为 x，竖排为 y（列自上而下排列，没有反向）。
    fn truncate_line(
        &mut self,
        line: &LineOverflow<'_>,
        custom: Option<String>,
        mut units: BTreeMap<usize, Vec<GlyphUnit>>,
    ) {
        let style = line.style;
        let Some(font) = self.fonts.primary_font(&style.font_family) else {
            return;
        };
        let text = custom.unwrap_or_else(|| {
            if font.has_glyph('\u{2026}') {
                "\u{2026}".to_owned()
            } else {
                "...".to_owned()
            }
        });
        let vertical = matches!(line.axis, LineAxis::Vertical { .. });
        // 行内截断在重排后的视觉行上进行（Blink `LineTruncator`）：RTL 行的省略号在行左。
        // 竖排的行左是排版时的上边（`sideways-lr` 镜像前），与横排同一判断。
        let rtl = style.direction == Direction::Rtl;
        // 竖排省略号由 `HarfBuzzShaper::Shape(font, direction)` 整形：全是 Latin-1 的 8 位字符串
        // 不做分段，方向取 `kKeep`（沿用竖排字体的直立方向，如 `"..."` 与 `'~'`）；
        // 其余字符串经 `RunSegmenter` 按 UAX #50 决定直立或侧转。
        let upright = vertical
            && (text.chars().all(|c| u32::from(c) <= 0xFF)
                || text
                    .chars()
                    .find(|c| !c.is_control())
                    .is_some_and(is_vertical_upright));
        let lang = self.dom.effective_lang(line.container_id);
        let run = shape_run(
            &text,
            font,
            ShapeOptions {
                font_size: style.font_size,
                font_weight: style.font_weight,
                rtl,
                vertical: upright,
                lang: lang.as_deref(),
                letter_spacing: 0.0,
                word_spacing: 0.0,
                han_kerning: false,
                prev_char: None,
                next_char: None,
                extra_features: &[],
                font: crate::font_features::FontContext::new(style, self.fonts),
            },
        );
        // Blink `SnappedWidth`：省略号宽度向上取整到 LayoutUnit。
        let width = ceil_layout_unit(run.glyphs.iter().map(|g| g.inline_advance(upright)).sum());
        let range = line.paint_start..self.display_items.len();
        // 省略号之前允许保留的行内区间端点。
        let limit = if rtl {
            line.line_left + width
        } else {
            line.line_left + line.line_width - width
        };
        let extent = |r: &Rect| {
            if vertical {
                (r.y, r.y + r.height)
            } else {
                (r.x, r.x + r.width)
            }
        };
        let atomics: Vec<(NodeId, (f64, f64))> = line
            .line_items
            .iter()
            .filter_map(|it| match it.payload {
                InlinePayload::Atomic { elem_id } => {
                    self.box_rects.get(&elem_id).map(|r| (elem_id, extent(r)))
                }
                _ => None,
            })
            .collect();
        let content_fits = if rtl {
            line.edges.0 >= limit - ellipsis_eps()
        } else {
            line.edges.1 <= limit + ellipsis_eps()
        };
        // 省略号片段项挂在哪个文字子项上（截断副本或紧邻省略号的末个子项）。
        let ellipsis_owner;
        let anchor = if content_fits {
            ellipsis_owner = self.last_text_anchor(line.line_items);
            // 内容放得下省略号（只会出现在 line-clamp 截断行）：省略号紧随内容末端。
            if rtl {
                line.edges.0
            } else {
                line.edges.1
            }
        } else {
            // 每个文字绘制项的截断单元。没有整形簇信息的绘制项（着重号、行尾连字符等）
            // 逐字形处理。
            let mut runs: Vec<(usize, Vec<GlyphUnit>)> = Vec::new();
            for (index, item) in self.display_items.items_mut(range.clone()) {
                let Some(DisplayItem::GlyphRun { glyphs, .. }) = item else {
                    continue;
                };
                let run_units = units.remove(&index).unwrap_or_else(|| {
                    let pens: Vec<(f64, f64, usize)> = glyphs
                        .iter()
                        .enumerate()
                        .map(|(i, g)| {
                            if vertical {
                                // 直立字形沿 y 前进；侧转字形的前进量仍记在 x_advance。
                                let advance = if g.y_advance != 0. {
                                    -g.y_advance
                                } else {
                                    g.x_advance
                                };
                                (g.y, advance, i)
                            } else {
                                (g.x, g.x_advance, i)
                            }
                        })
                        .collect();
                    group_glyph_units(&pens)
                });
                runs.push((index, run_units));
            }
            // 逻辑上的首个单元（LTR 最左、RTL 最右）：放不下任何单元时 Blink 仍保留它
            // （`TruncateChild` 的 `is_first_child`：文字保留首个字符所在的簇，原子盒整体保留）。
            let lead = |start: f64, end: f64| if rtl { -end } else { start };
            let any_fits = atomics
                .iter()
                .any(|&(_, (s, e))| unit_fits(s, e, limit, rtl))
                || runs
                    .iter()
                    .flat_map(|(_, us)| us)
                    .any(|u| unit_fits(u.start, u.end, limit, rtl));
            let mut forced_unit: Option<(usize, usize)> = None;
            let mut forced_atomic: Option<NodeId> = None;
            if !any_fits {
                let first_text = runs
                    .iter()
                    .flat_map(|(index, us)| {
                        us.iter().enumerate().map(move |(ui, u)| (*index, ui, u))
                    })
                    .min_by(|a, b| lead(a.2.start, a.2.end).total_cmp(&lead(b.2.start, b.2.end)));
                let first_atomic = atomics
                    .iter()
                    .min_by(|a, b| lead(a.1 .0, a.1 .1).total_cmp(&lead(b.1 .0, b.1 .1)));
                match (first_atomic, first_text) {
                    (Some(a), Some(t)) if lead(a.1 .0, a.1 .1) <= lead(t.2.start, t.2.end) => {
                        forced_atomic = Some(a.0);
                    }
                    (Some(a), None) => forced_atomic = Some(a.0),
                    (_, Some(t)) => forced_unit = Some((t.0, t.1)),
                    _ => {}
                }
            }
            let mut kept: Option<f64> = None;
            let mut keep_edge = |start: f64, end: f64| {
                let edge = if rtl { start } else { end };
                kept =
                    Some(kept.map_or(edge, |k: f64| if rtl { k.min(edge) } else { k.max(edge) }));
            };
            // 保留下来的单元区间与强制保留的首个单元区间，供截断副本的几何使用。
            let mut kept_spans: Vec<(f64, f64)> = Vec::new();
            let mut forced_span: Option<(f64, f64)> = None;
            // 按单元决定每个字形的去留：同一簇的字形（连字、基字与组合附标）同进同退。
            let mut keep_glyphs: BTreeMap<usize, Vec<bool>> = BTreeMap::new();
            for (index, run_units) in &runs {
                let mut keep = Vec::new();
                for (ui, u) in run_units.iter().enumerate() {
                    let forced = forced_unit == Some((*index, ui));
                    let ok = unit_fits(u.start, u.end, limit, rtl) || forced;
                    if ok {
                        keep_edge(u.start, u.end);
                    }
                    if forced {
                        forced_span = Some((u.start, u.end));
                    } else if ok {
                        kept_spans.push((u.start, u.end));
                    }
                    if keep.len() < u.glyphs.end {
                        keep.resize(u.glyphs.end, false);
                    }
                    for flag in &mut keep[u.glyphs.clone()] {
                        *flag = ok;
                    }
                }
                keep_glyphs.insert(*index, keep);
            }
            for (index, item) in self.display_items.items_mut(range.clone()) {
                let Some(keep) = keep_glyphs.get(&index) else {
                    continue;
                };
                let Some(DisplayItem::GlyphRun { glyphs, .. }) = item.as_mut() else {
                    continue;
                };
                let mut gi = 0;
                glyphs.retain(|_| {
                    let ok = keep.get(gi).copied().unwrap_or(false);
                    gi += 1;
                    ok
                });
                // 整个绘制项都被隐藏时移除，竖排的列原点对齐依赖首个字形。
                if glyphs.is_empty() {
                    *item = None;
                }
            }
            for &(elem, (s, e)) in &atomics {
                if unit_fits(s, e, limit, rtl) || forced_atomic == Some(elem) {
                    keep_edge(s, e);
                } else {
                    self.overflow.truncated.insert(elem);
                }
            }
            let copy = self.copy_truncated_child_rects(
                line.line_items,
                &kept_spans,
                forced_span,
                vertical,
            );
            ellipsis_owner = copy.map(|c| c.0);
            let Some(mut edge) = kept else {
                return;
            };
            // 截断副本的行内尺寸是 `ShapeResult::SnappedWidth()`（向上取整到 LayoutUnit），
            // 省略号紧接在副本之后（`PlaceEllipsisNextTo`）。
            if let Some((_, (s, e))) = copy {
                let w = ceil_layout_unit(e - s);
                edge = if rtl { e - w } else { s + w };
            }
            // 装饰线截到剩余内容的末端（竖排的装饰线不在这条路径上生成）。
            if !vertical {
                for (_, item) in self.display_items.items_mut(range.clone()) {
                    let mut remove = false;
                    if let Some(DisplayItem::TextDecoration { x, width: w, .. }) = item.as_mut() {
                        if rtl {
                            let right = *x + *w;
                            if right <= edge {
                                remove = true;
                            } else if *x < edge {
                                *w = right - edge;
                                *x = edge;
                            }
                        } else if *x >= edge {
                            remove = true;
                        } else {
                            *w = w.min(edge - *x);
                        }
                    }
                    if remove {
                        *item = None;
                    }
                }
            }
            edge
        };
        let start = if rtl { anchor - width } else { anchor };
        if let Some((node, cluster, idx)) = ellipsis_owner {
            if let Some(at) = self
                .text_clusters
                .get(&node)
                .and_then(|tc| tc.rects.get(cluster)?.get(idx).copied())
            {
                let rect = if vertical {
                    Rect {
                        y: start,
                        height: width,
                        ..at
                    }
                } else {
                    Rect {
                        x: start,
                        width,
                        ..at
                    }
                };
                self.push_ellipsis_item(node, cluster, idx, rect);
            }
        }
        match line.axis {
            LineAxis::Horizontal(geom) => self.paint_horizontal_ellipsis(line, &run, start, geom),
            LineAxis::Vertical { center_x } => {
                // 与正文同一套竖排字形原点（直立字形的 vmtx 顶边距、侧转字形的旋转）。
                let sub = StyledFontSubrun {
                    owner_elem: line.container_id,
                    font_family: run.font_family.clone(),
                    upright,
                    text: text.clone(),
                    item_indices: Vec::new(),
                    local_ranges: vec![(0, text.len())],
                };
                self.paint_vertical_run(&[], &sub, &run, center_x, start, None);
            }
        }
    }

    /// Blink `LineTruncator::TruncateLine`：被截断的文字子项（`TruncateChild` 成功的那个）原片段
    /// 只是隐藏（`HideChild`，几何仍在），另插入一份只含保留部分的截断副本片段，
    /// 所以 `Range::getClientRects()` 对副本覆盖的每个字素簇多给一个同样的矩形。
    /// 整个放得下的子项（`EllipsizeChild` 直接返回）与整个被隐藏的子项都没有副本。
    ///
    /// 文字子项按行内项里连续的同一文本节点划分；字素簇是否保留按它在本行的矩形中点
    /// 是否落在某个保留的字形单元内判断（连字内的各字素簇随连字同进同退）。
    /// `forced` 是放不下任何单元时强制保留的首个单元：`TruncateChild` 对首个子项只保留
    /// 首个字素簇，即使它与后续字素簇同属一个连字。
    fn copy_truncated_child_rects(
        &mut self,
        items: &[InlineItem],
        kept: &[(f64, f64)],
        forced: Option<(f64, f64)>,
        vertical: bool,
    ) -> Option<TruncatedCopy> {
        let eps = ellipsis_eps();
        let center = |r: &Rect| {
            if vertical {
                r.y + r.height / 2.
            } else {
                r.x + r.width / 2.
            }
        };
        let inside = |c: f64, (s, e): (f64, f64)| c >= s - eps && c <= e + eps;
        // (文本节点, 簇下标, 本行矩形, 是否保留)
        let mut infos: Vec<Option<(NodeId, usize, Rect, bool)>> = items
            .iter()
            .map(|it| {
                let InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                } = it.payload
                else {
                    return None;
                };
                let r = *self
                    .text_clusters
                    .get(&text_node_id)?
                    .rects
                    .get(cluster_idx)?
                    .last()?;
                let c = center(&r);
                Some((
                    text_node_id,
                    cluster_idx,
                    r,
                    kept.iter().any(|&k| inside(c, k)),
                ))
            })
            .collect();
        // 截断副本里每个字素簇的矩形；强制保留的首个字素簇单独记录：副本只含它一个字素簇，
        // 而截断位置落在字形中间时副本仍保留整个字形（`ShapeResult::SubRange` 不拆字形），
        // 所以它的矩形覆盖整个字形单元。
        let mut forced_rect: Option<(NodeId, usize, Rect)> = None;
        if let Some(f) = forced {
            if let Some(first) = infos.iter_mut().flatten().find(|x| inside(center(&x.2), f)) {
                first.3 = true;
                let mut r = first.2;
                if vertical {
                    r.y = f.0;
                    r.height = f.1 - f.0;
                } else {
                    r.x = f.0;
                    r.width = f.1 - f.0;
                }
                forced_rect = Some((first.0, first.1, r));
            }
        }
        let mut anchor = None;
        let mut i = 0;
        while i < infos.len() {
            let Some((node, first_cluster, ..)) = infos[i] else {
                i += 1;
                continue;
            };
            let mut j = i + 1;
            while infos.get(j).is_some_and(|x| x.is_some_and(|x| x.0 == node)) {
                j += 1;
            }
            let group = &infos[i..j];
            let any_kept = group.iter().flatten().any(|x| x.3);
            let all_kept = group.iter().flatten().all(|x| x.3);
            // 强制保留首个字素簇的子项总有截断副本（`TruncateChild` 对首个子项即使保留的
            // 就是全部文字也照样生成副本）。
            let has_forced = forced_rect
                .is_some_and(|(n, c, _)| n == node && group.iter().flatten().any(|x| x.1 == c));
            if any_kept && (!all_kept || has_forced) {
                self.overflow
                    .truncated_copy_starts
                    .insert((node, first_cluster));
                let mut ids = Vec::new();
                let mut span: Option<(f64, f64)> = None;
                if let Some(tc) = self.text_clusters.get_mut(&node) {
                    for &(_, cluster, rect, _) in group.iter().flatten().filter(|x| x.3) {
                        let rect = match forced_rect {
                            Some((n, c, r)) if n == node && c == cluster => r,
                            _ => rect,
                        };
                        let (s, e) = if vertical {
                            (rect.y, rect.y + rect.height)
                        } else {
                            (rect.x, rect.x + rect.width)
                        };
                        span = Some(span.map_or((s, e), |(a, b)| (a.min(s), b.max(e))));
                        ids.push((cluster, tc.rects[cluster].len()));
                        tc.rects[cluster].push(rect);
                    }
                }
                if let (Some(&(cluster, idx)), Some(span)) = (ids.first(), span) {
                    anchor = Some(((node, cluster, idx), span));
                }
                self.push_text_item(node, ids);
            }
            i = j;
        }
        anchor
    }

    /// 省略号紧随整个放得下的末个子项（只会出现在 line-clamp 截断行）时，省略号片段挂在
    /// 逻辑上最后一个文字子项上；返回它最后一个字素簇在本行的矩形下标。
    fn last_text_anchor(&self, items: &[InlineItem]) -> Option<(NodeId, usize, usize)> {
        let last = items
            .iter()
            .rev()
            .find(|it| !matches!(it.payload, InlinePayload::Text { is_space: true, .. }))?;
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            ..
        } = last.payload
        else {
            return None;
        };
        let n = self
            .text_clusters
            .get(&text_node_id)?
            .rects
            .get(cluster_idx)?
            .len();
        (n > 0).then(|| (text_node_id, cluster_idx, n - 1))
    }

    /// 横排省略号：放在行盒基线上，从 `start` 起笔。
    fn paint_horizontal_ellipsis(
        &mut self,
        line: &LineOverflow<'_>,
        run: &crate::text::ShapedRun,
        start: f64,
        geom: LineGeom,
    ) {
        let style = line.style;
        let baseline_y = snap_layout_unit(geom.baseline);
        let mut pen = start;
        let glyphs = run
            .glyphs
            .iter()
            .map(|g| {
                let p = PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: snap_layout_unit(pen + g.x_offset),
                    y: snap_layout_unit(baseline_y - g.y_offset),
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                };
                pen += g.x_advance;
                p
            })
            .collect();
        let paint_start = self.display_items.len();
        self.display_items.push_linear(
            line.container_id,
            self.glyph_transform(style, &run.font_family, IDENTITY),
            DisplayItem::GlyphRun {
                font_family: run.font_family.clone(),
                font_size: style.font_size,
                font_weight: style.font_weight,
                color: style.glyph_color(),
                baseline_y,
                glyphs,
                source: style.glyph_paint().source,
            },
        );
        self.display_items
            .record_horizontal(paint_start, baseline_y - geom.top);
    }

    /// 绘制时的溢出裁剪轴：overflow 非 visible 的轴，paint 包含时两轴都裁剪。
    pub(super) fn clip_axes(&self, style: &ComputedStyle) -> (bool, bool) {
        if style.contains_paint() {
            return (true, true);
        }
        (style.overflow_x.clips(), style.overflow_y.clips())
    }

    /// Blink `LayoutBox::OverflowClipRect` 中的 `overflow-clip-margin`：只在两轴均为
    /// `clip`（或 paint 包含且非滚动容器）时生效。返回 `(裁剪矩形, 圆角)`；
    /// `None` 表示沿用内边距盒。`rect` 为边框盒，`widths` 为已缩放的边框宽度。
    pub(super) fn overflow_clip_margin(
        &self,
        style: &ComputedStyle,
        rect: Rect,
        widths: [f64; 4],
        padding: [f64; 4],
        outer_radii: [[f64; 2]; 4],
    ) -> Option<(Rect, [[f64; 2]; 4])> {
        let (reference, margin) = style.overflow_ext.clip_margin?;
        let scroll_container = [style.overflow_x, style.overflow_y]
            .iter()
            .any(|o| o.scrollable());
        let clip_both = style.overflow_x == Overflow::Clip && style.overflow_y == Overflow::Clip;
        if scroll_container || !(clip_both || style.contains_paint()) {
            return None;
        }
        let inset = match reference {
            ClipBox::Border => [0.; 4],
            ClipBox::Padding => widths,
            ClipBox::Content => std::array::from_fn(|i| widths[i] + padding[i]),
        };
        let [t, r, b, l] = inset;
        let bounds = Rect {
            x: rect.x + l - margin,
            y: rect.y + t - margin,
            width: (rect.width - l - r + 2. * margin).max(0.),
            height: (rect.height - t - b + 2. * margin).max(0.),
        };
        let mut radii = crate::style::inset_radii(outer_radii, inset);
        for corner in &mut radii {
            if corner[0] > 0. && corner[1] > 0. {
                corner[0] += margin;
                corner[1] += margin;
            }
        }
        Some((bounds, radii))
    }

    /// 被 `content-visibility` 跳过内容的元素不绘制后代。
    pub(super) fn skips_contents(&self, id: NodeId) -> bool {
        self.overflow.skipped.contains(&id)
    }
}

/// 截断副本：省略号的归属（文本节点、字素簇、矩形下标）与副本在行内轴上的范围。
type TruncatedCopy = ((NodeId, usize, usize), (f64, f64));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ligature_glyph_is_a_single_unit() {
        // 「ffi」连字：一个字形覆盖三个字符，簇为 0；其后「x」簇为 3。
        let units = group_glyph_units(&[(0., 30., 0), (30., 10., 3)]);
        assert_eq!(
            units,
            vec![
                GlyphUnit {
                    glyphs: 0..1,
                    start: 0.,
                    end: 30.
                },
                GlyphUnit {
                    glyphs: 1..2,
                    start: 30.,
                    end: 40.
                },
            ]
        );
        // 截断位置落在连字内部（20 < 30）时整个连字舍弃，不按字素拆分。
        assert!(!unit_fits(units[0].start, units[0].end, 20., false));
    }

    #[test]
    fn combining_mark_follows_its_base() {
        // 基字 + 零前进量的组合附标同属簇 0：两字形合成一个单元，一起保留或隐藏。
        let units = group_glyph_units(&[(0., 10., 0), (10., 0., 0), (10., 10., 2)]);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].glyphs, 0..2);
        assert_eq!((units[0].start, units[0].end), (0., 10.));
        assert!(unit_fits(units[0].start, units[0].end, 10., false));
        assert!(!unit_fits(units[1].start, units[1].end, 15., false));
    }

    #[test]
    fn rtl_units_keep_the_right_side() {
        // RTL 视觉顺序：簇号递减。保留起点不小于界限的单元。
        let units = group_glyph_units(&[(0., 10., 4), (10., 10., 2), (20., 10., 0)]);
        assert_eq!(units.len(), 3);
        assert!(!unit_fits(units[0].start, units[0].end, 15., true));
        assert!(!unit_fits(units[1].start, units[1].end, 15., true));
        assert!(unit_fits(units[2].start, units[2].end, 15., true));
    }

    #[test]
    fn viewport_margin_is_one_and_a_half_viewports() {
        let rect = |y: f64| Rect {
            x: 0.,
            y,
            width: 100.,
            height: 40.,
        };
        // 视口 300 高：外扩 450，目标顶边不超过 750 即相关（相邻也算）。
        assert!(viewport_relevant(rect(749.), 400., 300.));
        assert!(viewport_relevant(rect(750.), 400., 300.));
        assert!(!viewport_relevant(rect(751.), 400., 300.));
        // 视口上方：底边 -450 时相邻。
        assert!(viewport_relevant(rect(-490.), 400., 300.));
        assert!(!viewport_relevant(rect(-491.), 400., 300.));
    }

    #[test]
    fn first_notification_unlocks_and_nested_elements_settle_later() {
        // 第一次排版：外层元素 1 相交；它解锁后嵌套元素 2 才被观察并相交；元素 3 不相交。
        let mut passes = 0;
        let unlocked = crate::layout::settle_layout(|inputs| {
            passes += 1;
            let mut observed = vec![(1, true), (3, false)];
            if inputs.cv_unlocked.contains(&1) {
                observed.push((2, true));
            }
            Ok((
                inputs.cv_unlocked.clone(),
                crate::layout::PassObservations {
                    content_visibility: observed,
                },
            ))
        })
        .unwrap();
        assert_eq!(passes, 3);
        assert!(unlocked.contains(&1));
        assert!(unlocked.contains(&2));
        assert!(!unlocked.contains(&3));
    }
}
