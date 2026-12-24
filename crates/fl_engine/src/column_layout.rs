//! 分栏与原生分页的碎片化（CSS Fragmentation 3、CSS Multi-column Layout 1、CSS Paged Media 3）。
//! 先得到实际行盒和块流，再按合法断点规划各段，最后按段移动。
//! 分栏的碎片容器行内尺寸相同，跨栏无需重做整形；分页时行内尺寸不同的页由 `page_reflow`
//! 按该页的行内尺寸重排后接续（Blink 每页按自己的页面区域排版）。
//!
//! 机制（规范见 docs/pagination.md）：
//! - **断点吸引力与提前断点**：对齐 Blink 的 `BreakAppeal` / `EarlyBreak`。每层碎片化盒记录
//!   同一碎片容器里已经过的最佳断点；自然断点比它差时，把它记为提前断点从头重排（`settle`）。
//!   孤行寡行、兄弟间的避免断开、把已分段兄弟的末尾几行挪到下一栏都由这一个机制处理。
//! - **列平衡**：对齐 Blink `ColumnBalancer`。先只按强制断点切出内容段，把隐式断点分给最高的段
//!   得到初始栏高；放不进给定栏数时逐次加上最小空间缺口（MinimumSpaceShortage）。
//! - **书写模式**：块轴与碎片容器的推进方向由 `Flow` 抽象；竖排分栏沿物理 x 轴断开，
//!   各栏沿行内方向（物理 y 轴）排开。根元素按主书写模式（body 传播来的值）参与分页。
//! - **`box-decoration-break: clone`**：每段重复块轴两端的边框与内边距，占用碎片容器空间。
//! - **逐页的页面区域**（`PageChain`）：`@page :first` / `:left` / `:right` 与具名页
//!   让各页的页盒与页边距不同。某页的页名由第一个放进该页的盒决定，该页的块向尺寸与位置随之确定。
//! - **接续排版**（`Resume`）：从第 k 页起按新的行内尺寸重排时，第 k 页起点之前的内容全部放进
//!   一个块向尺寸无限、位于胶片带之外的前导区（碎片容器 0），在第 k 页的起点（Blink 的断点记号）
//!   断开，其后照常碎片化。前导区里不发生任何断开。
//! - **按块向尺寸拆开**：只有高度、没有内容的块，以及显式块向尺寸超出内容的块，剩余的块向
//!   尺寸继续占用后面的碎片容器（Blink 的 consumed block size），而不是整块挪走。
//! - **浮动**：浮动不参与块流断点。浮动是平行流，从块起点所在的碎片容器起单独碎片化，
//!   越过末端的部分续到下一个碎片容器（`fragment_float`）。含浮动的定高顺序填充分栏在排版期
//!   已按栏坐标排行盒（floats.rs 的 `Fragmentainer::align_lines`），续接部分的排除区因此落在
//!   下一栏的行盒旁边。
//!
//! 碎片化种类做成参数，原生分页（`fragment_pages`）复用同一套规则。
use super::{
    union_rect, ComputedStyle, Direction, Display, DomTree, FloatSide, LayoutContext, LengthOrAuto,
    NodeId, NodeKind, Rect, WritingMode,
};
use crate::paged::{is_left_page, Page, PageKey, PageModel, PageSetup, PageSide};
use crate::style::{BoxDecorationBreak, BreakBetween, ColumnStride, FragmentationKind};
use crate::text::ceil_layout_unit;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// 空间缺口小于它时视为没有缺口，吸收 1/64 px 网格上的舍入误差。
const EPSILON: f64 = 1e-6;

#[path = "column_pages.rs"]
mod column_pages;
use column_pages::Rows;

#[derive(Default, Clone)]
pub(super) struct Tracks {
    pub enabled: bool,
    /// 连续媒体里需要响应 all 的内层多栏。由外层按排分片，避免分别排版丢失外层断点。
    pub(super) through: BTreeSet<NodeId>,
    /// 只在正式碎片化后记录。坐标相对于每个容器片段，外部平移和变换由绘制阶段施加。
    pub rules: BTreeMap<NodeId, Vec<super::column_rules::Mark>>,
    /// 记录实际使用连字符的行，碎片化时才知道下一行是否换栏、翻页或跨对页。
    pub hyphen_ends: BTreeMap<NodeId, BTreeMap<usize, crate::style::HyphenateLimitLast>>,
    /// 每个行内格式化上下文的行盒：（行盒块起点相对内容区块起点的逻辑偏移，该行首个绘制项序号），
    /// 末尾再追加一项（内容块终点，绘制项总数）。
    pub lines: BTreeMap<NodeId, Vec<(f64, usize)>>,
    /// 正常连续排版可消耗上行空白。换栏或换页后要按当前碎片的可用空间重新判断。
    pub annotation_leads: BTreeMap<NodeId, Vec<f64>>,
    /// 行前的浮动避让不属于上一行。分栏要保留它跨过栏界后剩下的距离。
    pub float_gaps: BTreeMap<NodeId, Vec<f64>>,
    pub fragments: BTreeMap<NodeId, Vec<Rect>>,
    /// 绘制后需要按源节点接回的栏组和祖先片段。
    pub column_parts: Vec<(NodeId, Option<NodeId>)>,
    /// 块中断行内盒时，匿名块占位段参与 CSSOM 几何，但不绘制行内装饰。
    pub block_slots: BTreeMap<NodeId, BTreeSet<usize>>,
    /// 平衡后的栏高（碎片容器的块向尺寸）。排版阶段写入，碎片化阶段按它切栏。
    pub balanced: BTreeMap<NodeId, f64>,
    /// 与 `lines` 一一对应：每个行盒首个行内项在逻辑行缓冲区里的字节位置（不含末尾那一项）。
    /// 宽度不同的重排里同一段落的逻辑缓冲区不变，接续排版按它找回断开处的行首
    /// （Blink `InlineBreakToken` 的文本偏移）。
    pub line_starts: BTreeMap<NodeId, Vec<LineStart>>,
    /// 接续排版：段落里必须在该逻辑缓冲区字节位置之前断行（`page_reflow`）。
    pub forced_line_starts: BTreeMap<NodeId, LineStart>,
    /// 排版期按栏坐标排行盒的顺序填充分栏容器（含浮动，见 floats.rs 的 `Fragmentainer`）。
    pub aligned: BTreeSet<NodeId>,
    /// 碎片化取用的子盒列表（只依赖文档与样式，一次排版里不变）。
    pub child_cache: RefCell<ChildCache>,
}

/// `column_blocks` / `float_children` 的结果缓存。
#[derive(Default, Clone)]
pub(super) struct ChildCache {
    blocks: BTreeMap<NodeId, Option<Vec<NodeId>>>,
    floats: BTreeMap<NodeId, Vec<NodeId>>,
}

impl Tracks {
    fn fragment_appeal(
        &self,
        id: NodeId,
        stop: usize,
        column: usize,
        cols: Columns<'_>,
        normal: Appeal,
    ) -> Appeal {
        use crate::style::HyphenateLimitLast::*;
        let Some(limit) = self.hyphen_ends.get(&id).and_then(|map| map.get(&stop)) else {
            return normal;
        };
        let avoid = match limit {
            None => false,
            Always | Column => true,
            Page => cols.page_edge(column).is_some(),
            // 首页是单独的封面，之后每两页构成一组。接续重排必须使用真实页序号。
            Spread => cols.page_edge(column).is_some_and(|page| page % 2 == 0),
        };
        if avoid {
            normal.min(Appeal::ViolatingHyphenLimit)
        } else {
            normal
        }
    }

    pub(super) fn record_float_gaps(
        &mut self,
        id: NodeId,
        slots: &[super::floats::LineSlot],
        count: usize,
    ) {
        let rows = &slots[..slots.len().min(count)];
        if rows.iter().any(|s| s.skip > 0.) {
            self.float_gaps
                .insert(id, rows.iter().map(|s| s.skip).collect());
        } else {
            self.float_gaps.remove(&id);
        }
    }

    fn float_gaps(&self, id: NodeId, cols: Columns<'_>) -> &[f64] {
        if cols.aligned && cols.pages.is_none() {
            self.float_gaps.get(&id).map_or(&[], Vec::as_slice)
        } else {
            &[]
        }
    }

    pub(super) fn record_leads(
        &mut self,
        id: NodeId,
        lines: &mut [(f64, usize)],
        leads: impl Iterator<Item = (f64, f64)> + Clone,
    ) {
        if !leads.clone().any(|(lead, _)| lead > 0.) {
            self.annotation_leads.remove(&id);
            return;
        }
        // 两行间专为下一行上置注音补出的间隙随该行走，不能算进上一行的容量。
        // 首行之前的已有空间（含内边距）由盒起点和行起点的差值给出。
        let mut missing = Vec::with_capacity(lines.len() - 1);
        for (i, (lead, gap)) in leads.enumerate() {
            let own = if i == 0 { 0. } else { gap.min(lead) };
            lines[i].0 -= own;
            missing.push(lead - own);
        }
        self.annotation_leads.insert(id, missing);
    }

    fn missing_lead(
        &self,
        id: NodeId,
        line: usize,
        at: f64,
        cols: Columns<'_>,
        column: usize,
    ) -> f64 {
        if column == 0 || cols.in_preamble(column) {
            return 0.;
        }
        let Some(lead) = self.annotation_leads.get(&id).and_then(|v| v.get(line)) else {
            return 0.;
        };
        (lead - (at - cols.top).max(0.)).max(0.)
    }

    /// 隐藏的 details 内容和正交子树试排会撤销临时绘制命令。
    /// 同时撤销对应的行号索引，防止将后续复用这些槽位的字形误当成试排内容。
    pub(super) fn rollback(&mut self, retained: usize) {
        if self.enabled {
            self.lines
                .retain(|_, lines| lines.last().is_some_and(|&(_, end)| end <= retained));
            let lines = &self.lines;
            self.line_starts.retain(|id, _| lines.contains_key(id));
            self.annotation_leads.retain(|id, _| lines.contains_key(id));
            self.float_gaps.retain(|id, _| lines.contains_key(id));
        }
    }
}

/// 文档的主书写模式与方向。根元素的使用值决定分页和脚本滚动的逻辑轴，
/// 不改变子元素继承的计算值（CSS Writing Modes §8）。
pub(crate) fn principal_writing_mode(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    root: NodeId,
) -> (WritingMode, Direction) {
    // HTML 从第一个 body 传播书写模式和方向（CSS Writing Modes 4 §8）。
    let style = dom
        .node(root)
        .children
        .iter()
        .find(|&&id| dom.tag_name(id) == Some("body"))
        .and_then(|id| styles.get(id))
        .unwrap_or(&styles[&root]);
    (style.writing_mode, style.direction)
}

fn progresses_left(wm: WritingMode, direction: Direction) -> bool {
    match Flow::of(wm) {
        Flow::Down => direction == Direction::Rtl,
        Flow::Left => true,
        Flow::Right => false,
    }
}

/// 找到首个流内盒，行内内容先于块时停在该处（匿名块没有强制断点或独立页名）。
/// `display: contents` 自身没有盒，只把它的子盒接入当前层。
fn first_in_flow(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    parent: NodeId,
) -> Option<NodeId> {
    dom.node(parent)
        .children
        .iter()
        .copied()
        .find_map(|id| match &dom.node(id).kind {
            NodeKind::Text(t) => {
                super::page_anon::significant(t, styles[&parent].white_space).then_some(id)
            }
            NodeKind::Element { .. } => {
                let style = styles.get(&id)?;
                match style.display {
                    Display::None => None,
                    Display::Contents => first_in_flow(dom, styles, id),
                    _ if style.float != FloatSide::None || style.position.out_of_flow() => None,
                    _ => Some(id),
                }
            }
            _ => None,
        })
}

/// 首页前的断点遵循 CSS Paged Media 3 §3.3，抑制前置空页，第一张输出的页仍是 :first。
/// 预先选择排版视口和实际碎片化共用此计算，避免按错误一侧的页宽排首段。
pub(crate) fn first_page_key(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    root: NodeId,
) -> PageKey {
    let (wm, direction) = principal_writing_mode(dom, styles, root);
    let rtl = progresses_left(wm, direction);
    let mut id = root;
    let mut name = styles[&root].columns.page.clone();
    let mut before = styles[&root]
        .columns
        .before
        .applicable(FragmentationKind::Page, true);
    let mut in_columns = false;
    while let Some(next) = first_in_flow(dom, styles, id) {
        let Some(child) = styles.get(&next) else {
            break;
        };
        if !matches!(
            child.display,
            Display::Block | Display::ListItem | Display::Flex
        ) {
            break;
        }
        if child.columns.page.is_some() {
            name.clone_from(&child.columns.page);
        }
        in_columns |= styles[&id].columns.active();
        let at = child
            .columns
            .before
            .applicable(FragmentationKind::Page, true);
        before = before.join(if in_columns { at.through_columns() } else { at });
        if child.writing_mode != wm
            || child.display == Display::Flex
            || child.grid.active
            || crate::images::is_replaced(dom.tag_name(next))
            || dom.tag_name(next) == Some("table")
        {
            break;
        }
        id = next;
    }
    let left = before.required_left(rtl).unwrap_or_else(|| {
        if before.forces(FragmentationKind::Page) {
            !rtl
        } else {
            rtl
        }
    });
    PageKey {
        name,
        left,
        first: true,
        blank: false,
    }
}

/// 碎片化上下文的块流方向：横排向下，`vertical-rl` 向左，`vertical-lr` 向右。
/// 逻辑块坐标沿块流方向递增；`vertical-rl` 取物理右边沿的相反数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flow {
    Down,
    Left,
    Right,
}

impl Flow {
    pub(super) fn of(wm: WritingMode) -> Self {
        match wm {
            WritingMode::HorizontalTb => Self::Down,
            WritingMode::VerticalRl => Self::Left,
            WritingMode::VerticalLr => Self::Right,
        }
    }

    /// 矩形的逻辑块起点。
    pub(super) fn start(self, r: Rect) -> f64 {
        match self {
            Self::Down => r.y,
            Self::Right => r.x,
            Self::Left => -(r.x + r.width),
        }
    }

    /// 矩形的块向尺寸。
    pub(super) fn size(self, r: Rect) -> f64 {
        match self {
            Self::Down => r.height,
            Self::Left | Self::Right => r.width,
        }
    }

    /// 块轴起始侧在 `[上, 右, 下, 左]` 中的下标。
    pub(super) fn start_side(self) -> usize {
        match self {
            Self::Down => 0,
            Self::Left => 1,
            Self::Right => 3,
        }
    }

    /// 块轴结束侧在 `[上, 右, 下, 左]` 中的下标。
    pub(super) fn end_side(self) -> usize {
        match self {
            Self::Down => 2,
            Self::Left => 3,
            Self::Right => 1,
        }
    }

    /// 保留 `r` 的行内范围，把块轴范围换成逻辑区间 `[start, end]`。
    pub(super) fn with_range(self, r: Rect, start: f64, end: f64) -> Rect {
        let size = libm::fmax(end - start, 0.);
        match self {
            Self::Down => Rect {
                y: start,
                height: size,
                ..r
            },
            Self::Right => Rect {
                x: start,
                width: size,
                ..r
            },
            Self::Left => Rect {
                x: -(start + size),
                width: size,
                ..r
            },
        }
    }

    /// 逻辑块轴平移 `d` 对应的物理位移。
    fn block_delta(self, d: f64) -> (f64, f64) {
        match self {
            Self::Down => (0., d),
            Self::Right => (d, 0.),
            Self::Left => (-d, 0.),
        }
    }

    /// 盒的块向尺寸属性是否为 `auto`。
    fn block_size_auto(self, style: &ComputedStyle) -> bool {
        let size = match self {
            Self::Down => &style.height,
            Self::Left | Self::Right => &style.width,
        };
        matches!(size, LengthOrAuto::Auto)
    }
}

/// 原生分页的一页（碎片化过程中逐页确定）。
#[derive(Clone, Debug)]
pub(super) struct PageFrame {
    name: Option<String>,
    blank: bool,
    setup: PageSetup,
    /// 页盒左边沿的物理 x。
    box_x: f64,
}

impl PageFrame {
    /// 页面区域在胶片带坐标里的矩形。
    fn area(&self) -> Rect {
        let [w, h] = self.setup.area();
        Rect {
            x: self.box_x + self.setup.margin[3],
            y: self.setup.margin[0],
            width: w,
            height: h,
        }
    }
}

/// 分栏中各栏相对第 0 栏的物理位移（[`ColumnStride::offset`] 的逻辑偏移，`direction: rtl` 时
/// 向反方向排开）。分页不用它。
#[derive(Clone, Copy, Debug, Default)]
struct Stride {
    columns: ColumnStride,
    sign: f64,
    vertical: bool,
}

impl Stride {
    fn at(self, index: usize) -> (f64, f64) {
        let d = self.sign * self.columns.offset(index);
        if self.vertical {
            (0., d)
        } else {
            (d, 0.)
        }
    }
}

/// 前导区离胶片带的距离（2^23 px）。前导区沿块轴延伸的长度远小于它，不会与任何页重叠；
/// 取 2 的幂，平移不引入舍入。
const PREAMBLE_OFFSET: f64 = 8_388_608.;

/// 接续排版：从真实页序号 `first`（k ≥ 1）起，按第 k 页的行内尺寸重排后碎片化。
#[derive(Clone)]
pub(super) struct Resume {
    pub first: usize,
    /// 之前的排版已经确定的页（真实序号 0..=k），接续胶片带位置与页名。第 k 页也沿用：它是参照
    /// 碎片容器，定位时先于内容被取用；页名取自起点处的内容，与行内尺寸无关，上一段已求得。
    pub frames: Vec<PageFrame>,
    /// 第 k 页的起点。
    pub at: ResumeAt,
}

/// 同一个基文字节位置可能对应不同的注音分配。换页必须恢复全部轨道的断点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LineStart {
    pub byte: usize,
    pub ruby: Option<[usize; 3]>,
}

/// 碎片容器起点的断点记号（Blink `BlockBreakToken` / `InlineBreakToken` 的子集），
/// 与行内尺寸无关，因此可以带到按另一行内尺寸重排的排版里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResumeAt {
    /// 在块级盒之前断开。
    Before(NodeId),
    /// 在段落里逻辑缓冲区字节位置为该值的行内项处断开（该行内项是新行的行首）。
    Line(NodeId, LineStart),
}

/// 原生分页的碎片化结果。
pub(super) struct PagedFragments {
    /// 真实页序号 0..=最后一页（接续排版时前 k 页是沿用的页框，内容不在本次排版里）。
    pub pages: Vec<Page>,
    /// 参照碎片容器的平移，由调用方在定位完成后整体施加（见 `PageChain::delta`）。
    pub origin: (f64, f64),
    /// 各页的页框（真实序号），供接续排版沿用。
    pub frames: Vec<PageFrame>,
    /// 每页起点的断点记号（真实序号）。`None` 为不能表示的断点（只有高度的块被拆开等）。
    pub starts: BTreeMap<usize, Option<ResumeAt>>,
    /// 内容按它排版的行内尺寸（排版视口沿行内轴的尺寸）。
    pub inline_size: f64,
    /// 行内轴是物理 y 轴（竖排）：页的行内尺寸取页面区域的高度。
    pub vertical: bool,
    /// 胶片带向左排（横排 RTL、`vertical-rl`）。
    pub leftward: bool,
}

/// 原生分页的页序列（css-page-3 §3、§4）。每页按页面选择器（Blink `PageRuleCollector`：
/// `:first`、`:left` / `:right`、具名页）求得页盒与页边距，所以各页的
/// 碎片容器块向尺寸与位置可以不同。某页在碎片化第一次往里放内容时确定，页名取该内容的起始页名
/// （Blink 同样按页内第一个内容的页名为整页求样式）。
///
/// 内容按排版视口（本次排版第一页的页面区域）的行内尺寸排版；行内尺寸不同的后续页由
/// `page_reflow` 从该页起接续重排（Blink 逐页按各自的页面区域排版）。
///
/// 真实页序号为 `base + c` 加上碎片容器 `c` 前的新增空白页数。接续排版时 `base = k - 1`，碎片容器 0 是前导区。
pub(super) struct PageChain<'m> {
    model: &'m PageModel,
    flow: Flow,
    /// 胶片带向左排（横排 RTL、`vertical-rl`）。决定页盒位置和 recto / verso。
    rtl: bool,
    /// 首页页侧可能由传播到根的强制断点指定。
    first_left: bool,
    /// 主方向为 rtl：横排的行内起始边在右，竖排在下。
    inline_rtl: bool,
    /// 排版视口尺寸，内容按它排版。
    layout_area: [f64; 2],
    base: usize,
    /// 碎片容器 0 是接续排版的前导区。
    preamble: bool,
    /// 沿用的页框数（真实序号 0..seed），重排时保留。
    seed: usize,
    /// 按真实页序号排列的页框。
    frames: RefCell<Vec<PageFrame>>,
    /// 每张新增空白页后面的首个碎片容器序号。空白页没有排版容量，不参与行、栏、
    /// 浮动与跨页盒的几何运算；只有映射到实际页框时才计入。
    blanks: RefCell<Vec<usize>>,
    column_trials: Option<RefCell<column_pages::Trials>>,
}

impl PageChain<'_> {
    fn real(&self, column: usize) -> usize {
        self.base + column + self.blanks.borrow().partition_point(|&at| at <= column)
    }

    /// 平衡试排和嵌套分栏会回退到不同的页框前缀，页框与空页映射必须一起回退。
    fn truncate(&self, len: usize) {
        self.frames.borrow_mut().truncate(len);
        let mut blanks = self.blanks.borrow_mut();
        while blanks
            .last()
            .is_some_and(|&at| self.base + at + blanks.len() > len)
        {
            blanks.pop();
        }
    }

    fn reset(&self) {
        self.truncate(self.seed);
    }

    fn force_page(&self, current: usize, at: BreakBetween) {
        let Some(left) = at.required_left(self.rtl) else {
            return;
        };
        // 前导区后的参照页和它前面的空页已在续排种子中。
        if self.is_preamble(current) {
            return;
        }
        let next = self.real(current) + 1;
        if is_left_page(next, self.first_left) == left {
            return;
        }
        self.frame(current);
        self.truncate(next);
        let mut frames = self.frames.borrow_mut();
        let blank = self.make(next, None, true, frames.last());
        frames.push(blank);
        self.blanks.borrow_mut().push(current + 1);
    }

    fn make(
        &self,
        real: usize,
        name: Option<String>,
        blank: bool,
        prev: Option<&PageFrame>,
    ) -> PageFrame {
        let key = PageKey {
            name,
            first: real == 0,
            blank,
            left: is_left_page(real, self.first_left),
        };
        let setup = self.model.setup(&key);
        let box_x = match prev {
            None => 0.,
            Some(p) if self.rtl => p.box_x - setup.size[0] - setup.gap,
            Some(p) => p.box_x + p.setup.size[0] + p.setup.gap,
        };
        PageFrame {
            name: key.name,
            blank,
            setup,
            box_x,
        }
    }

    /// 确定碎片容器 `column` 所在的页。之前还没确定的页沿用前一页的页名。已确定的页不变。
    fn open(&self, column: usize, name: Option<&str>) {
        let target = self.real(column);
        let mut frames = self.frames.borrow_mut();
        while frames.len() <= target {
            let i = frames.len();
            let n = if i == target {
                name.map(str::to_owned)
            } else {
                frames
                    .last()
                    .map_or_else(|| name.map(str::to_owned), |f| f.name.clone())
            };
            let frame = self.make(i, n, false, frames.last());
            frames.push(frame);
        }
    }

    fn is_preamble(&self, column: usize) -> bool {
        self.preamble && column == 0
    }

    fn frame(&self, column: usize) -> PageFrame {
        let real = self.real(column);
        if self.frames.borrow().len() <= real {
            let last = self.frames.borrow().last().and_then(|f| f.name.clone());
            self.open(column, last.as_deref());
        }
        self.frames.borrow()[real].clone()
    }

    /// 碎片容器 `column` 的块向尺寸。前导区不断开，块向尺寸无限。
    fn block_size(&self, column: usize) -> f64 {
        if self.is_preamble(column) {
            return f64::INFINITY;
        }
        let area = self.frame(column).area();
        match self.flow {
            Flow::Down => area.height,
            Flow::Left | Flow::Right => area.width,
        }
    }

    /// 把排版坐标（排版视口、原点在左上）映射到碎片容器 `column` 所在页的平移：块起始边对齐页面
    /// 区域的块起始边，行内起始边对齐页面区域的行内起始边。前导区在它那一页的基础上沿胶片带
    /// 反方向移到带外。
    fn translate(&self, column: usize) -> (f64, f64) {
        let a = self.frame(column).area();
        let [w0, h0] = self.layout_area;
        let inline_y = if self.inline_rtl {
            a.y + a.height - h0
        } else {
            a.y
        };
        let (x, y) = match self.flow {
            Flow::Down => (
                if self.inline_rtl {
                    a.x + a.width - w0
                } else {
                    a.x
                },
                a.y,
            ),
            Flow::Left => (a.x + a.width - w0, inline_y),
            Flow::Right => (a.x, inline_y),
        };
        if self.is_preamble(column) {
            let away = if self.rtl {
                PREAMBLE_OFFSET
            } else {
                -PREAMBLE_OFFSET
            };
            (x + away, y)
        } else {
            (x, y)
        }
    }

    /// 参照碎片容器：首次排版是 0，接续排版是第 k 页（碎片容器 1）。
    fn reference(&self) -> usize {
        usize::from(self.preamble)
    }

    /// 碎片容器 `column` 相对参照碎片容器的平移。参照碎片容器的平移在定位完成后整体施加
    /// （`layout_scene_paged`），所以页内内容的坐标与只差整页平移的首次排版用同样的算术求得。
    fn delta(&self, column: usize) -> (f64, f64) {
        let (x0, y0) = self.translate(self.reference());
        let (x, y) = self.translate(column);
        (x - x0, y - y0)
    }

    /// 真实页序号 0..=`real(last)` 的页。
    fn pages(&self, last: usize) -> Vec<Page> {
        let last_real = self.real(last);
        if self.frames.borrow().len() <= last_real {
            self.frame(last);
        }
        let frames = self.frames.borrow();
        (0..=last_real)
            .map(|index| {
                let frame = &frames[index];
                Page {
                    index,
                    side: if is_left_page(index, self.first_left) {
                        PageSide::Left
                    } else {
                        PageSide::Right
                    },
                    page_box: Rect {
                        x: frame.box_x,
                        y: 0.,
                        width: frame.setup.size[0],
                        height: frame.setup.size[1],
                    },
                    page_area: frame.area(),
                    name: frame.name.clone(),
                    blank: frame.blank,
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
struct Columns<'p> {
    /// 碎片容器内容区的逻辑块起点与块向尺寸（逐页尺寸不同时由 `pages` 给出）。
    top: f64,
    height: f64,
    /// `box-decoration-break: clone` 在每段两端让出的块向尺寸之和。
    shrink: f64,
    /// 各栏的物理位移（只用于分栏；分页由 `pages` 逐页给出）。
    stride: Stride,
    /// 碎片化上下文种类，决定哪些 `break-*` 取值构成强制断点或避免断开。
    kind: FragmentationKind,
    flow: Flow,
    /// 碎片化上下文的书写模式。与它正交的盒不可分。
    wm: WritingMode,
    pages: Option<&'p PageChain<'p>>,
    /// 当前栏组位于另一碎片化流内。栏号先映射到外层碎片，再在该碎片内按行内轴推进。
    rows: Option<&'p Rows<'p>>,
    /// 排版期已按栏坐标排好行盒（`Tracks::aligned`）：长条上的位置就是栏内位置。
    aligned: bool,
}

impl Columns<'_> {
    /// 碎片容器 `index` 的逻辑块终点。
    fn end_at(self, index: usize) -> f64 {
        let height = if let Some(rows) = self.rows {
            rows.height(index)
        } else {
            self.pages.map_or(self.height, |p| p.block_size(index))
        };
        self.top + libm::fmax(height - self.shrink, 0.)
    }

    /// `box-decoration-break: clone` 的盒在每段重复块轴两端的边框与内边距，
    /// 其内容在每个碎片容器里可用的块向范围相应缩小。
    fn inset(self, start: f64, end: f64) -> Self {
        Self {
            top: self.top + start,
            shrink: self.shrink + start + end,
            ..self
        }
    }

    /// 碎片容器 `index` 相对参照碎片容器（分栏为第 0 栏）的物理位移。
    fn origin(self, index: usize) -> (f64, f64) {
        if let Some(rows) = self.rows {
            return rows.origin(index, self.stride);
        }
        match self.pages {
            Some(p) => p.delta(index),
            None => self.stride.at(index),
        }
    }

    /// 是否为接续排版的前导区：其中只在接续的起点断开，强制断点不生效。
    fn in_preamble(self, index: usize) -> bool {
        self.rows.map_or_else(
            || self.pages.is_some_and(|p| p.is_preamble(index)),
            |rows| rows.in_preamble(index),
        )
    }

    /// 页级指令穿过嵌套分栏，最终由页链决定下一张正文页的页侧。
    fn force_page(self, current: usize, at: BreakBetween) {
        if let Some(rows) = self.rows {
            rows.force_page(current, at);
        } else if let Some(pages) = self.pages {
            pages.force_page(current, at);
        }
    }

    /// 内容放进碎片容器 `index`：分页时若该页尚未确定，按内容的页名确定它。
    fn claim(self, index: usize, name: Option<&str>) {
        if let Some(rows) = self.rows {
            rows.claim(index, name);
        } else if let Some(p) = self.pages {
            if p.frames.borrow().len() <= p.real(index) {
                p.open(index, name);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Offset {
    column: usize,
    dy: f64,
}

impl Offset {
    /// 推进到下一个碎片容器，使源位置 `source` 落在其块起点。
    fn advance(&mut self, source: f64, cols: Columns<'_>) {
        self.column += 1;
        self.dy = cols.top - source;
    }

    /// 物理位移：碎片容器的位移加上逻辑块轴平移。
    fn delta(self, cols: Columns<'_>) -> (f64, f64) {
        let (bx, by) = cols.flow.block_delta(self.dy);
        let (ox, oy) = cols.origin(self.column);
        (ox + bx, oy + by)
    }
}

/// 断点吸引力（Blink `BreakAppeal`），越大越好。放宽顺序：先孤行寡行，再避免断开。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Appeal {
    ViolatingAvoid,
    ViolatingOrphansWidows,
    ViolatingHyphenLimit,
    Perfect,
}

/// 可选断点：块级兄弟之前（A 类），或段落第 n 个行盒之前（B 类）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BreakAt {
    Before(NodeId),
    Line(NodeId, usize),
}

#[derive(Clone, Copy)]
struct Candidate {
    at: BreakAt,
    appeal: Appeal,
    column: usize,
}

/// 正在碎片化的一层盒。`avoid` 为盒自身的 `break-inside` 在当前上下文要求避免断开：
/// 盒内断点的吸引力在本层内照常比较，交给外层比较时不高于「违反避免断开」。
struct Level {
    avoid: bool,
    best: Option<Candidate>,
}

/// 试排统计，供列平衡使用。
#[derive(Default)]
struct Probe {
    /// 每个碎片容器里内容到达的最远逻辑块位置（相对碎片化根的块起点）。
    extents: Vec<f64>,
    /// 各自然断点处「再多多少空间就能多放下一个片段」的最小值（Blink MinimumSpaceShortage）。
    shortage: Option<f64>,
}

/// 一次碎片化排版的状态。试排（`dry`）只做判断与统计，不移动任何几何。
pub(super) struct Pass {
    dry: bool,
    /// 是否允许因更好的断点而中止重排。正式排版与放弃回退后的兜底试排都不允许。
    rewindable: bool,
    early: BTreeSet<BreakAt>,
    levels: Vec<Level>,
    rewind: Option<BreakAt>,
    probe: Probe,
    /// 只记录有规则线且需要绘制的栏，不按作者给的 column-count 预分配。
    occupied: Option<Vec<bool>>,
    /// 碎片化根的逻辑块起点。
    origin: f64,
    /// 排完后的位置（最后一段所在的碎片容器）。
    end: Offset,
    /// 每次换到下一个碎片容器时的（源位置，位置），按源位置递增。浮动按它查块起点所在的碎片容器。
    segments: Vec<(f64, Offset)>,
    /// 各碎片容器起点的断点记号（碎片容器序号 → 记号），供分页的接续排版使用。
    starts: BTreeMap<usize, Option<ResumeAt>>,
}

impl Pass {
    fn new(dry: bool, rewindable: bool, early: BTreeSet<BreakAt>, origin: f64) -> Self {
        Self {
            dry,
            rewindable,
            early,
            levels: vec![Level {
                avoid: false,
                best: None,
            }],
            rewind: None,
            probe: Probe::default(),
            occupied: None,
            origin,
            end: Offset::default(),
            segments: Vec::new(),
            starts: BTreeMap::new(),
        }
    }

    /// 记下碎片容器 `column` 起点的断点记号。
    fn mark_start(&mut self, column: usize, at: Option<ResumeAt>) {
        self.starts.insert(column, at);
    }

    fn aborted(&self) -> bool {
        self.rewind.is_some()
    }

    fn enter(&mut self, avoid: bool) {
        self.levels.push(Level { avoid, best: None });
    }

    /// 离开一层盒：它的最佳断点按 `break-inside` 约束后并入外层（Blink 子盒上报 EarlyBreak）。
    fn leave(&mut self) {
        let Some(level) = self.levels.pop() else {
            return;
        };
        if let Some(mut best) = level.best {
            if level.avoid {
                best.appeal = best.appeal.min(Appeal::ViolatingAvoid);
            }
            self.offer(best.at, best.appeal, best.column);
        }
    }

    /// 登记经过的可选断点。同一碎片容器里吸引力不低于已有者的较后断点胜出。
    fn offer(&mut self, at: BreakAt, appeal: Appeal, column: usize) {
        // 已兑现的断点不能作为另一次回退的候选。
        if self.early.contains(&at) {
            return;
        }
        let Some(level) = self.levels.last_mut() else {
            return;
        };
        if level
            .best
            .is_none_or(|b| b.column != column || appeal >= b.appeal)
        {
            level.best = Some(Candidate { at, appeal, column });
        }
    }

    /// 即将在 `column` 里以吸引力 `appeal` 自然断开：由内向外逐层比较，同一碎片容器里
    /// 已经过更好的断点时返回它（Blink `kNeedsEarlierBreak`）。
    fn earlier(&self, appeal: Appeal, column: usize) -> Option<BreakAt> {
        if !self.rewindable {
            return None;
        }
        let mut appeal = appeal;
        for level in self.levels.iter().rev() {
            if let Some(best) = level.best {
                if best.column == column && best.appeal > appeal {
                    return Some(best.at);
                }
            }
            if level.avoid {
                appeal = appeal.min(Appeal::ViolatingAvoid);
            }
        }
        None
    }

    /// 记录一个自然断点。需要回退到更早的断点时中止本次排版并返回 true。
    fn natural_break(&mut self, appeal: Appeal, column: usize, shortage: Option<f64>) -> bool {
        if let Some(s) = shortage {
            self.note_shortage(s);
        }
        match self.earlier(appeal, column) {
            Some(at) => {
                self.rewind = Some(at);
                true
            }
            None => false,
        }
    }

    fn note_shortage(&mut self, s: f64) {
        if s > EPSILON {
            self.probe.shortage = Some(self.probe.shortage.map_or(s, |o| libm::fmin(o, s)));
        }
    }

    fn occupy(&mut self, column: usize) {
        if let Some(items) = &mut self.occupied {
            if items.len() <= column {
                items.resize(column + 1, false);
            }
            items[column] = true;
        }
    }

    fn separates(&self, index: usize) -> bool {
        index > 0
            && self
                .occupied
                .as_ref()
                .is_some_and(|v| v.get(index) == Some(&true) && v[index - 1])
    }

    fn note_extent(&mut self, column: usize, bottom: f64) {
        if bottom > self.origin + EPSILON {
            self.occupy(column);
        }
        if self.probe.extents.len() <= column {
            self.probe.extents.resize(column + 1, 0.);
        }
        let extent = &mut self.probe.extents[column];
        *extent = libm::fmax(*extent, bottom - self.origin);
    }

    /// 源位置 `source` 所在的碎片容器与平移。
    fn offset_at(&self, source: f64) -> Offset {
        let i = self.segments.partition_point(|&(s, _)| s <= source);
        if i == 0 {
            Offset::default()
        } else {
            self.segments[i - 1].1
        }
    }
}

/// 碎片化根。
#[derive(Clone, Copy)]
enum Root {
    /// 多栏容器的块级子盒。
    Children(NodeId),
    /// 只含行内内容的多栏容器自身的行盒。
    Lines(NodeId),
    /// 整个盒参与碎片化（分页时的根元素）。
    Block(NodeId),
}

/// 行盒之间断点的吸引力：碎片容器里断点前至少 `orphans` 行、断点后至少 `widows` 行才是完美断点。
fn line_appeal(before: usize, after: usize, orphans: usize, widows: usize) -> Appeal {
    if before >= orphans && after >= widows {
        Appeal::Perfect
    } else {
        Appeal::ViolatingOrphansWidows
    }
}

/// Blink `ContentRuns::DistributeImplicitBreaks`：强制断点切出的内容段之外，剩余的隐式断点
/// 逐个分给当前单栏最高的段，返回分配后最高的单栏高度。
fn distribute_implicit_breaks(runs: &[f64], count: usize) -> f64 {
    let mut breaks = vec![0usize; runs.len()];
    let column = |i: usize, breaks: &[usize]| runs[i] / (breaks[i] + 1) as f64;
    for _ in runs.len()..count {
        let mut tallest: Option<usize> = None;
        for i in 0..runs.len() {
            if tallest.is_none_or(|t| column(i, &breaks[..]) > column(t, &breaks[..])) {
                tallest = Some(i);
            }
        }
        match tallest {
            Some(i) => breaks[i] += 1,
            None => break,
        }
    }
    (0..runs.len())
        .map(|i| column(i, &breaks[..]))
        .fold(0., libm::fmax)
}

impl LayoutContext<'_> {
    /// 从边框盒还原排栏时使用的内容盒。真实滚动条和稳定槽都占据内边距外侧的位置。
    pub(super) fn column_insets(&self, id: NodeId) -> [f64; 4] {
        let style = self.style(id);
        let pad = self.resolved_padding(id);
        let gutter = self.scrollbar_strut(id, style);
        std::array::from_fn(|i| {
            let p = if !style.writing_mode.is_vertical() && i % 2 == 1 {
                super::floor_layout_unit(pad[i])
            } else {
                pad[i]
            };
            p + style.border_width[i] + gutter[i]
        })
    }

    pub(super) fn fragment_columns(&mut self, page_mode: Option<WritingMode>) {
        if !self.tracks.enabled {
            return;
        }
        for (&id, style) in self.styles {
            if !style.columns.active()
                || self.tracks.through.contains(&id)
                || page_mode.is_some_and(|wm| self.page_column_path(id, wm))
                || !matches!(
                    style.display,
                    Display::Block | Display::ListItem | Display::InlineBlock
                )
            {
                continue;
            }
            let Some(&r) = self.box_rects.get(&id) else {
                continue;
            };
            let flow = Flow::of(style.writing_mode);
            let insets = self.column_insets(id);
            let edge = |i: usize| insets[i];
            let (inline_size, block_auto) = match flow {
                Flow::Down => (
                    r.width - edge(1) - edge(3),
                    matches!(style.height, LengthOrAuto::Auto),
                ),
                Flow::Left | Flow::Right => (
                    r.height - edge(0) - edge(2),
                    matches!(style.width, LengthOrAuto::Auto),
                ),
            };
            let content = flow.size(r) - edge(flow.start_side()) - edge(flow.end_side());
            let height = match self.tracks.balanced.get(&id) {
                Some(&h) => h,
                None if style.columns.sequential()
                    && (!block_auto || self.sized_column_line(id)) =>
                {
                    content
                }
                None => continue,
            };
            if inline_size <= 0. || height <= 0. {
                continue;
            }
            let top = flow.start(r) + edge(flow.start_side());
            let mut cols =
                Self::column_context(style, style.writing_mode, inline_size, top, height);
            cols.aligned = self.tracks.aligned.contains(&id);
            // 首个子盒的 break-before 传播到多栏容器本身，在碎片化根上不再生效（§4.1）。
            let root = match self.column_blocks(id) {
                Some(blocks) if blocks.is_empty() => Root::Lines(id),
                Some(_) => Root::Children(id),
                None => continue,
            };
            let settled = self.settle(root, cols);
            let done = self.run_pass(root, cols, false, false, settled.early);
            let insets = [edge(flow.start_side()), edge(flow.end_side())];
            if let Some(used) = &done.occupied {
                self.record_rules(
                    id,
                    (0, r),
                    insets,
                    (1..used.len()).filter(|&rank| done.separates(rank)),
                );
            }
        }
    }

    /// 多栏容器的碎片化上下文：栏宽、栏距与推进方向取自容器样式。
    fn column_context(
        style: &ComputedStyle,
        wm: WritingMode,
        available: f64,
        top: f64,
        height: f64,
    ) -> Columns<'static> {
        let flow = Flow::of(wm);
        Columns {
            top,
            height,
            shrink: 0.,
            stride: Stride {
                columns: style.columns.stride(available, style.font_size),
                sign: if crate::writing_modes::inline_axis_direction(style) == Direction::Rtl {
                    -1.
                } else {
                    1.
                },
                vertical: !matches!(flow, Flow::Down),
            },
            kind: FragmentationKind::Column,
            flow,
            wm,
            pages: None,
            rows: None,
            aligned: false,
        }
    }

    /// 列平衡（CSS Multi-column Layout 1 §7.1，Blink `ColumnBalancer`）。只试排，不移动任何东西。
    /// `available` 为容器内容区的行内尺寸，`top` 为内容区的逻辑块起点，`content_end` 为单栏排版时
    /// 内容（含末子盒外边距）的逻辑块终点，`cap` 为栏高上限（显式块向尺寸或 max 约束）。
    pub(super) fn balance_columns(
        &mut self,
        id: NodeId,
        wm: WritingMode,
        available: f64,
        top: f64,
        content_end: f64,
        cap: f64,
    ) -> f64 {
        let styles = self.styles;
        let style = &styles[&id];
        let single = libm::fmin(libm::fmax(content_end - top, 0.), cap);
        let root = match self.column_blocks(id) {
            Some(blocks) if blocks.is_empty() => Root::Lines(id),
            Some(_) => Root::Children(id),
            // 不能拆开的内容只能整体放在第一栏。
            None => return single,
        };
        let count = style.columns.used_count(available, style.font_size).max(1);
        let mut cols = Self::column_context(style, wm, available, top, f64::INFINITY);
        // 1. 栏高不受限的试排只在强制断点处换栏，得到各内容段（Blink 的初始平衡排版）。
        let initial = self.settle(root, cols);
        let mut runs = initial.probe.extents.clone();
        let last = initial.end.column;
        if runs.len() <= last {
            runs.resize(last + 1, 0.);
        }
        runs[last] = libm::fmax(runs[last], content_end + initial.end.dy - top);
        // column-fill: auto 而块向尺寸不确定：不平衡，栏高取最高的内容段并受 max-height 约束，
        // 也不再按缺口加高（Blink `ResolveColumnAutoBlockSizeInternal` 只在 `balance_columns`
        // 时 `DistributeImplicitBreaks`，`LayoutLine` 只在平衡时 `StretchColumnBlockSize`）。
        if style.columns.sequential() {
            let tallest = runs.iter().copied().fold(0., libm::fmax);
            return libm::fmax(libm::fmin(ceil_layout_unit(tallest), cap), 0.);
        }
        // 2. 隐式断点分给最高的内容段；栏高至少容下最高的不可分片段。
        let guess = libm::fmax(
            distribute_implicit_breaks(&runs, count),
            self.tallest_unbreakable(root, wm)
                .max(self.line_edge_minimum(id, wm, top)),
        );
        let mut height = libm::fmax(libm::fmin(ceil_layout_unit(guess), cap), 0.);
        // 3. 放不进给定栏数时按最小空间缺口加高，直到放下或不能再加高
        //    （Blink `StretchColumnBlockSize`）。
        // 只有实际栏高严格增加才会再试，且每轮至少越过一个不可分片段的缺口。
        loop {
            cols.height = height;
            let pass = self.settle(root, cols);
            if pass.end.column < count {
                break;
            }
            let Some(shortage) = pass.probe.shortage else {
                break;
            };
            let next = libm::fmin(ceil_layout_unit(height + shortage), cap);
            if !next.is_finite() || next <= height {
                break;
            }
            height = next;
        }
        height
    }

    /// 原生分页：根元素是 `FragmentationKind::Page` 的碎片化根，页面区域就是碎片容器。
    /// 各页的页盒与页边距由 `model` 按页面选择器给出；页面沿页面推进方向排成一条胶片带
    /// （横排按 `direction`，竖排按块流方向）。内容按排版视口排版，碎片化把各碎片容器的内容平移到
    /// 所在页的页面区域；参照碎片容器的平移（`PagedFragments::origin`）由调用方在定位完成后整体施加。
    ///
    /// `resume` 给出时是接续排版（见 `Resume`）：第 k 页起点之前的内容进入前导区。起点在本次排版里
    /// 找不到（段落的行首对不上）时返回 `None`。
    pub(super) fn fragment_pages(
        &mut self,
        root: NodeId,
        model: &PageModel,
        resume: Option<&Resume>,
    ) -> Option<PagedFragments> {
        let root_style = self.style(root);
        let (wm, direction) = (root_style.writing_mode, root_style.direction);
        let flow = Flow::of(wm);
        let area = Rect {
            x: 0.,
            y: 0.,
            width: self.viewport_width,
            height: self.viewport_height,
        };
        let rtl = progresses_left(wm, direction);
        let early: BTreeSet<BreakAt> = match resume.map(|r| r.at) {
            None => BTreeSet::new(),
            Some(ResumeAt::Before(id)) => BTreeSet::from([BreakAt::Before(id)]),
            Some(ResumeAt::Line(id, offset)) => {
                // 行首必须是本次排版里某一行（不是首行）的开头：排版时已在该处强制断行。
                let line = self
                    .tracks
                    .line_starts
                    .get(&id)?
                    .iter()
                    .position(|&o| o == offset)
                    .filter(|&n| n > 0)?;
                BTreeSet::from([BreakAt::Line(id, line)])
            }
        };
        let frames = resume.map_or_else(Vec::new, |r| r.frames.clone());
        let seed = frames.len();
        let chain = PageChain {
            model,
            flow,
            rtl,
            first_left: first_page_key(self.dom, self.styles, root).left,
            inline_rtl: direction == Direction::Rtl,
            layout_area: [area.width, area.height],
            base: resume.map_or(0, |r| r.first - 1),
            preamble: resume.is_some(),
            seed,
            frames: RefCell::new(frames),
            blanks: RefCell::default(),
            column_trials: (resume.is_none()
                && !self.styles.values().any(|s| s.columns.page.is_some()))
            .then(RefCell::default),
        };
        let cols = Columns {
            top: flow.start(area),
            height: flow.size(area),
            shrink: 0.,
            stride: Stride::default(),
            kind: FragmentationKind::Page,
            flow,
            wm,
            pages: Some(&chain),
            rows: None,
            aligned: false,
        };
        // 根元素按主书写模式参与碎片化，与 body 竖排时同样整体分页。
        let target = Root::Block(root);
        let settled = self.settle_from(target, cols, early);
        let pass = self.run_pass(target, cols, false, false, settled.early);
        let starts = pass
            .starts
            .iter()
            .map(|(&column, &at)| (chain.real(column), at))
            .collect();
        // 取出各页框：`borrow()` 的临时 `Ref` 若留在尾表达式里，会活得比 `chain` 更久。
        let frames = chain.frames.borrow().clone();
        let last_col = pass
            .end
            .column
            .max(pass.probe.extents.len().saturating_sub(1));
        Some(PagedFragments {
            pages: chain.pages(last_col),
            origin: chain.translate(chain.reference()),
            frames,
            starts,
            inline_size: match flow {
                Flow::Down => area.width,
                Flow::Left | Flow::Right => area.height,
            },
            vertical: flow != Flow::Down,
            leftward: rtl,
        })
    }

    /// 反复试排，直到不再需要回退到更早的断点。返回最后一次完整试排（含提前断点集合与统计）。
    fn settle(&mut self, root: Root, cols: Columns<'_>) -> Pass {
        self.settle_from(root, cols, BTreeSet::new())
    }

    /// 同 `settle`，从给定的提前断点集合开始（接续排版的起点总在其中）。
    fn settle_from(&mut self, root: Root, cols: Columns<'_>, initial: BTreeSet<BreakAt>) -> Pass {
        let mut early = initial;
        let mut shortage: Option<f64> = None;
        // 可选断点由有限的兄弟边界和行首组成。offer 排除了已经兑现的断点，
        // 因此未完成的每遍都严格扩大 early，无需按次数截掉后面的回退。
        loop {
            let mut pass = self.run_pass(root, cols, true, true, early);
            if let Some(s) = pass.probe.shortage {
                shortage = Some(shortage.map_or(s, |o| libm::fmin(o, s)));
            }
            let Some(at) = pass.rewind else {
                pass.probe.shortage = shortage;
                return pass;
            };
            early = pass.early;
            let added = early.insert(at);
            debug_assert!(added);
        }
    }

    fn run_pass(
        &mut self,
        root: Root,
        cols: Columns<'_>,
        dry: bool,
        rewindable: bool,
        early: BTreeSet<BreakAt>,
    ) -> Pass {
        // 每次排版重新确定各页：提前断点改变了页首内容，页名与页面区域随之可能不同。
        if let Some(p) = cols.pages {
            p.reset();
        }
        if let Some(rows) = cols.rows {
            rows.reset();
        }
        let mut pass = Pass::new(dry, rewindable, early, cols.top);
        if !dry {
            if let Root::Children(id) | Root::Lines(id) = root {
                if self.style(id).has_column_rule() {
                    pass.occupied = Some(Vec::new());
                }
            }
        }
        let mut pos = Offset::default();
        match root {
            Root::Children(id) => {
                if let Some(blocks) = self.column_blocks(id) {
                    self.fragment_siblings(&blocks, cols, &mut pos, Appeal::Perfect, &mut pass);
                }
                if !pass.aborted() {
                    self.place_floats(id, cols, &mut pass);
                }
            }
            Root::Lines(id) => {
                self.fragment_lines(id, cols.top, cols, &mut pos, Appeal::Perfect, &mut pass);
                if !pass.aborted() {
                    self.place_floats(id, cols, &mut pass);
                }
            }
            Root::Block(id) => {
                self.fragment_block(id, cols, &mut pos, false, Appeal::Perfect, &mut pass);
            }
        }
        pass.end = pos;
        pass
    }

    /// 换到下一个碎片容器，并记下换栏处的源位置。
    fn step(pos: &mut Offset, source: f64, cols: Columns<'_>, pass: &mut Pass) {
        pos.advance(source, cols);
        pass.segments.push((source, *pos));
    }

    /// 按栏坐标排版的分栏里，整个落在当前栏之后的内容（被续到后面几栏的浮动挤下去的行或块）
    /// 留在长条位置所在的那一栏、保持栏内位置，而不是移到下一栏的栏顶：这不是断点，
    /// 是排除区把它推到了那里（Blink 在各栏带着延续的排除区排版）。返回是否这样跳过了。
    fn jump(pos: &mut Offset, source: f64, cols: Columns<'_>, pass: &mut Pass) -> bool {
        if !cols.aligned || cols.pages.is_some() {
            return false;
        }
        let height = cols.end_at(pos.column) - cols.top;
        let local = source + pos.dy;
        if height <= EPSILON || local < cols.top + height - EPSILON {
            return false;
        }
        let n = libm::floor((local - cols.top) / height + EPSILON);
        for _ in 0..n as usize {
            pos.column += 1;
            pass.mark_start(pos.column, None);
        }
        pos.dy -= n * height;
        pass.segments.push((source, *pos));
        true
    }

    // 混合匿名块与独立格式化上下文不拆开，避免以 DOM 顺序替代实际阅读顺序。
    // 浮动不在块流里，另由 `place_floats` 放置。
    fn column_blocks(&self, id: NodeId) -> Option<Vec<NodeId>> {
        // 文档与样式在一次排版里不变：按节点缓存（碎片化的每遍试排都要反复取同一个盒的子盒）。
        if let Some(hit) = self.tracks.child_cache.borrow().blocks.get(&id) {
            return hit.clone();
        }
        let blocks = self.column_blocks_uncached(id);
        self.tracks
            .child_cache
            .borrow_mut()
            .blocks
            .insert(id, blocks.clone());
        blocks
    }

    fn column_blocks_uncached(&self, id: NodeId) -> Option<Vec<NodeId>> {
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let mut blocks = Vec::new();
        let mut inline = false;
        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Element { .. } if self.style(child).display == Display::None => {}
                NodeKind::Element { .. } if self.is_float(child) => {}
                NodeKind::Element { .. } if self.is_block_level(child) => blocks.push(child),
                NodeKind::Element { .. } => inline = true,
                NodeKind::Text(t)
                    if super::page_anon::significant(
                        t,
                        self.style(self.dom.node(child).parent.unwrap_or(id))
                            .white_space,
                    ) =>
                {
                    inline = true
                }
                _ => {}
            }
        }
        if inline && !blocks.is_empty() {
            None
        } else {
            Some(blocks)
        }
    }

    fn is_float(&self, id: NodeId) -> bool {
        let style = self.style(id);
        style.float != FloatSide::None
            && !style.position.out_of_flow()
            && !matches!(style.display, Display::None | Display::Contents)
    }

    /// 以 `id` 为包含块的浮动：直接子盒，以及经过行内盒（不建立新块容器）的后代。
    fn float_children(&self, id: NodeId) -> Vec<NodeId> {
        if let Some(hit) = self.tracks.child_cache.borrow().floats.get(&id) {
            return hit.clone();
        }
        let floats = self.float_children_uncached(id);
        self.tracks
            .child_cache
            .borrow_mut()
            .floats
            .insert(id, floats.clone());
        floats
    }

    fn float_children_uncached(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        for child in self.flatten_display_contents_readonly(&self.dom.node(id).children) {
            if !matches!(self.dom.node(child).kind, NodeKind::Element { .. }) {
                continue;
            }
            if self.is_float(child) {
                out.push(child);
            } else if self.style(child).display == Display::Inline {
                out.extend(self.float_children(child));
            }
        }
        out
    }

    /// 不可在内部断开的盒：嵌套碎片化上下文、与碎片化上下文正交的书写模式、非块容器、网格、
    /// 替换元素与表格。断点值也不跨过它们向上传播。
    pub(super) fn is_monolithic(&self, id: NodeId, wm: WritingMode) -> bool {
        let style = self.style(id);
        // 浮动的 display 按 CSS Display 3 §2.7 块化：行内与行内块的浮动是块容器，可以断开。
        let display = match style.display {
            Display::Inline | Display::InlineBlock if style.float != FloatSide::None => {
                Display::Block
            }
            d => d,
        };
        style.columns.active()
            || style.writing_mode != wm
            || !matches!(display, Display::Block | Display::ListItem)
            || style.grid.active
            || crate::images::is_replaced(self.dom.tag_name(id))
            || self.dom.tag_name(id) == Some("table")
    }

    /// `page` 属性的使用值（css-page-3 §4.1）：`auto` 取父盒的使用值，根元素的 `auto` 为无名页。
    fn used_page(&self, id: NodeId) -> Option<String> {
        let mut current = Some(id);
        while let Some(n) = current {
            if let Some(name) = self.styles.get(&n).and_then(|s| s.columns.page.clone()) {
                return Some(name);
            }
            current = self.dom.node(n).parent;
        }
        None
    }

    /// 起始页名：首个流内块子盒的起始页名，没有时取自身的使用值（css-page-3 §4.2）。
    fn start_page(&self, id: NodeId) -> Option<String> {
        match self.column_blocks(id).and_then(|b| b.first().copied()) {
            Some(first) => self.start_page(first),
            None => self.used_page(id),
        }
    }

    /// 结束页名：末个流内块子盒的结束页名，没有时取自身的使用值。
    fn end_page(&self, id: NodeId) -> Option<String> {
        match self.column_blocks(id).and_then(|b| b.last().copied()) {
            Some(last) => self.end_page(last),
            None => self.used_page(id),
        }
    }

    /// 兄弟之间页名改变构成强制分页（css-page-3 §4.2；Blink 在分页时比较子盒与当前页的页名）。
    fn page_name_changes(&self, prev: NodeId, next: NodeId, kind: FragmentationKind) -> bool {
        kind == FragmentationKind::Page && self.end_page(prev) != self.start_page(next)
    }

    /// 盒前方断点的有效取值：首个流内块子盒的 `break-before` 传播到父盒（§4.1），
    /// 与父盒自身的取值按优先级合并，流中较后者（子盒）在平级时胜出。
    fn break_before(&self, id: NodeId, cols: Columns<'_>) -> BreakBetween {
        let own = cols.applicable(self.style(id).columns.before);
        if self.is_monolithic(id, cols.wm) && !self.column_box(id, cols.wm) {
            return own;
        }
        match self.column_blocks(id).and_then(|b| b.first().copied()) {
            Some(first) => own.join(self.propagate_break(id, self.break_before(first, cols))),
            None => own,
        }
    }

    /// 盒后方断点的有效取值：末个流内块子盒的 `break-after` 传播到父盒，父盒自身的取值在流中更晚。
    fn break_after(&self, id: NodeId, cols: Columns<'_>) -> BreakBetween {
        let own = cols.applicable(self.style(id).columns.after);
        if self.is_monolithic(id, cols.wm) && !self.column_box(id, cols.wm) {
            return own;
        }
        match self.column_blocks(id).and_then(|b| b.last().copied()) {
            Some(last) => self
                .propagate_break(id, self.break_after(last, cols))
                .join(own),
            None => own,
        }
    }

    /// 子树内部的兄弟之间是否有强制断点（含分页时的页名改变）。有则即使整盒放得下也必须逐个子盒排。
    fn has_forced_break(&self, id: NodeId, cols: Columns<'_>) -> bool {
        // 即使外盒放得下，内部强制换栏或换页也可能产生新的一排。
        if self.needs_page_columns(id, cols) {
            return true;
        }
        if self.is_monolithic(id, cols.wm) {
            return false;
        }
        let Some(children) = self.column_blocks(id) else {
            return false;
        };
        children.windows(2).any(|w| {
            let at = self
                .break_after(w[0], cols)
                .join(self.break_before(w[1], cols));
            at.forces(cols.kind) || self.forces_page(w[0], w[1], cols, at)
        }) || children.iter().any(|&c| self.has_forced_break(c, cols))
    }

    /// 提前断点 `at` 是否位于 `id` 的子树内部（`Before(id)` 本身在盒外）。
    fn early_within(&self, id: NodeId, at: BreakAt) -> bool {
        let (node, inclusive) = match at {
            BreakAt::Before(n) => (n, false),
            BreakAt::Line(n, _) => (n, true),
        };
        if node == id {
            return inclusive;
        }
        let mut current = self.dom.node(node).parent;
        while let Some(p) = current {
            if p == id {
                return true;
            }
            current = self.dom.node(p).parent;
        }
        false
    }

    /// 盒在碎片容器 `column` 的逻辑块位置 `y` 起排时，首个不可分片段在当前碎片容器里放不下。
    /// 只做判断，不移动任何东西。
    fn starts_in_next(&self, id: NodeId, y: f64, cols: Columns<'_>, column: usize) -> bool {
        let end = cols.end_at(column);
        if y >= end {
            return true;
        }
        let Some(&r) = self.box_rects.get(&id) else {
            return false;
        };
        let flow = cols.flow;
        let size = flow.size(r);
        let style = self.style(id);
        if self.needs_page_columns(id, cols) && !cols.avoid_inside(style, column) {
            return y + self.first_column_extent(id, cols.wm) > end + EPSILON;
        }
        if self.is_monolithic(id, cols.wm) || cols.avoid_inside(style, column) {
            return y + size > end;
        }
        if y + size <= end {
            return false;
        }
        let Some(children) = self.column_blocks(id) else {
            return false;
        };
        if let Some(&first) = children.first() {
            return match self.box_rects.get(&first) {
                Some(&c) => {
                    self.starts_in_next(first, y + flow.start(c) - flow.start(r), cols, column)
                }
                None => false,
            };
        }
        // 没有行盒也没有块级子盒的盒（如只有高度的空块）可在块向尺寸内任意处断开（Blink 拆开它），
        // 只要块起始侧的边框与内边距放得下就从这里开始。
        let Some(lines) = self.tracks.lines.get(&id) else {
            return y + self.box_start_inset(flow, id) > end;
        };
        let gap = self
            .tracks
            .float_gaps(id, cols)
            .get(1)
            .copied()
            .unwrap_or(0.);
        y + self.box_start_inset(flow, id) + lines[1].0 - gap > end
    }

    /// 盒在块轴起始侧的边框与已解析内边距之和（兼容 `%` padding）。
    fn box_start_inset(&self, flow: Flow, id: NodeId) -> f64 {
        let side = flow.start_side();
        self.style(id).border_width[side] + self.resolved_padding(id)[side]
    }

    /// 盒在块轴结束侧的边框与已解析内边距之和（兼容 `%` padding）。
    fn box_end_inset(&self, flow: Flow, id: NodeId) -> f64 {
        let side = flow.end_side();
        self.style(id).border_width[side] + self.resolved_padding(id)[side]
    }

    /// 块轴是否裁剪溢出内容。
    fn block_axis_clips(style: &ComputedStyle, flow: Flow) -> bool {
        match flow {
            Flow::Down => style.overflow_y.clips(),
            Flow::Left | Flow::Right => style.overflow_x.clips(),
        }
    }

    /// 盒及其流内未裁剪后代在块轴上的最远末端坐标（用于判断固定高度盒的溢出内容是否需要分页拆开）。
    fn block_content_end(&self, id: NodeId, flow: Flow, wm: WritingMode) -> f64 {
        let Some(&r) = self.box_rects.get(&id) else {
            return f64::NEG_INFINITY;
        };
        let start = flow.start(r);
        let mut end = start + flow.size(r);
        let style = self.style(id);
        if self.is_monolithic(id, wm) || Self::block_axis_clips(style, flow) {
            return end;
        }
        if let Some(lines) = self.tracks.lines.get(&id) {
            if let Some(&(last_offset, _)) = lines.last() {
                end = end.max(start + self.box_start_inset(flow, id) + last_offset);
            }
        }
        if let Some(children) = self.column_blocks(id) {
            for child in children {
                end = end.max(self.block_content_end(child, flow, wm));
            }
        }
        end
    }

    /// 盒在逻辑块位置 `y` 起排时，第一个越过碎片容器末端的不可分片段超出多少，
    /// 即再多多少空间就能把它放下（Blink `PropagateSpaceShortage`）。
    fn first_overflow(&self, id: NodeId, y: f64, cols: Columns<'_>, column: usize) -> Option<f64> {
        let end = cols.end_at(column);
        let &r = self.box_rects.get(&id)?;
        let flow = cols.flow;
        let size = flow.size(r);
        if y + size <= end {
            return None;
        }
        if !self.is_monolithic(id, cols.wm) {
            match self.column_blocks(id) {
                Some(children) if !children.is_empty() => {
                    for &c in &children {
                        let Some(&cr) = self.box_rects.get(&c) else {
                            continue;
                        };
                        let shortage = self.first_overflow(
                            c,
                            y + flow.start(cr) - flow.start(r),
                            cols,
                            column,
                        );
                        if shortage.is_some() {
                            return shortage;
                        }
                    }
                }
                Some(_) => {
                    // 空块按块向尺寸断开，没有不可分片段。
                    let lines = self.tracks.lines.get(&id)?;
                    let text_top = y + self.box_start_inset(flow, id);
                    if let Some(w) = lines.windows(2).find(|w| text_top + w[1].0 > end) {
                        return Some(text_top + w[1].0 - end);
                    }
                }
                None => {}
            }
        }
        Some(y + size - end)
    }

    /// 最高的不可分片段（Blink 初始平衡排版里的 `TallestUnbreakableBlockSize`）：
    /// 不可分盒取整盒，段落取最高的行盒。
    fn tallest_unbreakable(&self, root: Root, wm: WritingMode) -> f64 {
        match root {
            Root::Children(id) => self
                .column_blocks(id)
                .unwrap_or_default()
                .iter()
                .chain(self.float_children(id).iter())
                .map(|&c| self.unbreakable_in(c, wm))
                .fold(0., libm::fmax),
            Root::Lines(id) => self.tallest_line(id).unwrap_or(0.),
            Root::Block(id) => self.unbreakable_in(id, wm),
        }
    }

    fn unbreakable_in(&self, id: NodeId, wm: WritingMode) -> f64 {
        let size = self
            .box_rects
            .get(&id)
            .map_or(0., |&r| Flow::of(wm).size(r));
        if self.is_monolithic(id, wm)
            || self.is_float(id)
            || self
                .style(id)
                .columns
                .inside
                .avoids(FragmentationKind::Column)
        {
            return size;
        }
        let floats = self
            .float_children(id)
            .iter()
            .map(|&f| self.unbreakable_in(f, wm))
            .fold(0., libm::fmax);
        let own = match self.column_blocks(id) {
            None => size,
            Some(children) if !children.is_empty() => children
                .iter()
                .map(|&c| self.unbreakable_in(c, wm))
                .fold(0., libm::fmax),
            // 没有行盒的空块按块向尺寸断开。
            Some(_) => self.tallest_line(id).unwrap_or(0.),
        };
        libm::fmax(own, floats)
    }

    /// 跨栏处即使没有正文，祖先的首片仍须容纳起始外边距、边框和内边距。
    /// 末片也不能把末行后的装饰算成可自由均分的空白。按实际子盒起止位置
    /// 递归到首末断点，已折叠的外边距只计一次。显式尺寸的空块自身仍可断开。
    fn line_edge_minimum(&self, id: NodeId, wm: WritingMode, top: f64) -> f64 {
        if !self.style(id).columns.is_line() {
            return 0.;
        }
        // 连续布局中，试算发生在本栏组写入 box_rects 之前。外层末尾的
        // 空白可以折到断点外，故只取末子盒自己的不可分尺寸。
        let Some(blocks) = self.column_blocks(id) else {
            return 0.;
        };
        let (Some(&first), Some(&last)) = (blocks.first(), blocks.last()) else {
            return 0.;
        };
        let offset = self
            .box_rects
            .get(&first)
            .map_or(0., |&r| Flow::of(wm).start(r) - top);
        (offset + self.edge_extent(first, wm, true)).max(self.edge_extent(last, wm, false))
    }

    fn edge_extent(&self, id: NodeId, wm: WritingMode, first: bool) -> f64 {
        let flow = Flow::of(wm);
        let s = self.style(id);
        let Some(&r) = self.box_rects.get(&id) else {
            return 0.;
        };
        if self.is_monolithic(id, wm) || s.columns.inside.avoids(FragmentationKind::Column) {
            return flow.size(r);
        }
        let endpoint = |r: Rect| {
            if first {
                flow.start(r)
            } else {
                -flow.start(r) - flow.size(r)
            }
        };
        if let Some(blocks) = self.column_blocks(id) {
            let child = if first { blocks.first() } else { blocks.last() };
            if let Some(&child) = child {
                if let Some(&cr) = self.box_rects.get(&child) {
                    return endpoint(cr) - endpoint(r) + self.edge_extent(child, wm, first);
                }
            }
        }
        let edge = if first {
            self.box_start_inset(flow, id)
        } else {
            self.box_end_inset(flow, id)
        };
        let lines = self.tracks.lines.get(&id);
        edge + lines
            .and_then(|v| {
                let mut pairs = v.windows(2);
                if first {
                    pairs.next()
                } else {
                    pairs.next_back()
                }
            })
            .map_or(0., |p| p[1].0 - p[0].0)
    }

    fn tallest_line(&self, id: NodeId) -> Option<f64> {
        let lines = self.tracks.lines.get(&id)?;
        Some(
            lines
                .windows(2)
                .map(|w| w[1].0 - w[0].0)
                .fold(0., libm::fmax),
        )
    }

    /// 整块放下的盒内部也有可选断点（Blink 排完子盒后上报其 EarlyBreak）。按出现顺序登记，
    /// 供后面的自然断点回退；不在碎片容器顶部的断点才可用。
    fn offer_inside(&self, id: NodeId, dy: f64, cols: Columns<'_>, column: usize, pass: &mut Pass) {
        if self.is_monolithic(id, cols.wm) {
            return;
        }
        let Some(children) = self.column_blocks(id) else {
            return;
        };
        let Some(&r) = self.box_rects.get(&id) else {
            return;
        };
        let style = self.style(id);
        let flow = cols.flow;
        pass.enter(cols.avoid_inside(style, column));
        if children.is_empty() {
            if let Some(lines) = self.tracks.lines.get(&id) {
                let count = lines.len() - 1;
                let text_top = flow.start(r) + self.box_start_inset(flow, id) + dy;
                let (orphans, widows) = (style.orphans as usize, style.widows as usize);
                for (k, &(offset, _)) in lines.iter().enumerate().take(count).skip(1) {
                    if text_top + offset > cols.top {
                        let appeal = line_appeal(k, count - k, orphans, widows);
                        pass.offer(BreakAt::Line(id, k), appeal, column);
                    }
                }
            }
        } else {
            let mut prev: Option<NodeId> = None;
            for &child in &children {
                if let (Some(p), Some(&c)) = (prev, self.box_rects.get(&child)) {
                    let junction = self
                        .break_after(p, cols)
                        .join(self.break_before(child, cols));
                    if flow.start(c) + dy > cols.top {
                        let appeal = if cols.avoid_break(junction, column) {
                            Appeal::ViolatingAvoid
                        } else {
                            Appeal::Perfect
                        };
                        pass.offer(BreakAt::Before(child), appeal, column);
                    }
                }
                prev = Some(child);
                self.offer_inside(child, dy, cols, column, pass);
            }
        }
        pass.leave();
    }

    /// 依次排一组块级兄弟，处理兄弟之间的 A 类断点（§4.1、§4.4）。
    /// `entry` 是首个兄弟之前断点的吸引力：在首个子盒之前断开等于在父盒之前断开。
    fn fragment_siblings(
        &mut self,
        children: &[NodeId],
        cols: Columns<'_>,
        pos: &mut Offset,
        entry: Appeal,
        pass: &mut Pass,
    ) {
        let mut prev: Option<NodeId> = None;
        for (index, &child) in children.iter().enumerate() {
            if pass.aborted() {
                return;
            }
            let before = prev.replace(child);
            // 没有排版的兄弟（分页续排时按摘要跳过或在窗口之外的块）不参与碎片化。
            let Some(&r) = self.box_rects.get(&child) else {
                continue;
            };
            let junction = before.map_or(BreakBetween::Auto, |p| {
                self.break_after(p, cols)
                    .join(self.break_before(child, cols))
            });
            let page_break = before.is_some_and(|p| self.forces_page(p, child, cols, junction));
            let forced = index > 0
                && (junction.forces(cols.kind) || page_break)
                && (!cols.in_preamble(pos.column) || pass.early.contains(&BreakAt::Before(child)));
            let appeal = if index == 0 {
                entry
            } else if cols.avoid_break(junction, pos.column) {
                Appeal::ViolatingAvoid
            } else {
                Appeal::Perfect
            };
            if !forced && index > 0 && cols.flow.start(r) + pos.dy > cols.top {
                pass.offer(BreakAt::Before(child), appeal, pos.column);
            }
            if forced && page_break {
                cols.force_page(pos.column, junction);
            }
            self.fragment_block(child, cols, pos, forced, appeal, pass);
        }
    }

    /// 只有首个流内子块能通过可折叠边继承外部空白。换栏时即使父盒能放下，
    /// 也要进入这个子块重新检查空白，父盒的高度随内容一起更新。
    fn needs_annotation_space(&self, id: NodeId, y: f64, cols: Columns<'_>, column: usize) -> bool {
        if column == 0 || self.tracks.annotation_leads.is_empty() || self.is_monolithic(id, cols.wm)
        {
            return false;
        }
        if let Some(lines) = self.tracks.lines.get(&id) {
            return self.tracks.missing_lead(
                id,
                0,
                y + self.box_start_inset(cols.flow, id) + lines[0].0,
                cols,
                column,
            ) > 0.;
        }
        if y > cols.top + EPSILON {
            return false;
        }
        let Some(first) = self.column_blocks(id).and_then(|v| v.first().copied()) else {
            return false;
        };
        let (Some(&child), Some(&parent)) = (self.box_rects.get(&first), self.box_rects.get(&id))
        else {
            return false;
        };
        self.needs_annotation_space(
            first,
            y + cols.flow.start(child) - cols.flow.start(parent),
            cols,
            column,
        )
    }

    /// 排一个块级盒。`forced` 表示它前面是强制断点，`entry` 是它前面断点的吸引力。
    fn fragment_block(
        &mut self,
        id: NodeId,
        cols: Columns<'_>,
        pos: &mut Offset,
        forced: bool,
        entry: Appeal,
        pass: &mut Pass,
    ) {
        let Some(&r) = self.box_rects.get(&id) else {
            return;
        };
        let styles = self.styles;
        let style = &styles[&id];
        let flow = cols.flow;
        let (start, size) = (flow.start(r), flow.size(r));
        let overflow_size = (self.block_content_end(id, flow, cols.wm) - start).max(size);
        let multicol = self.needs_page_columns(id, cols);
        let atom = !multicol && self.is_monolithic(id, cols.wm);
        let avoid = cols.avoid_inside(style, pos.column);
        let name = self.start_page(id);
        cols.claim(pos.column, name.as_deref());
        let mut y = start + pos.dy;
        if forced {
            // §5.2：强制断点之前的外边距截断，之后的外边距保留。
            let start_margin = self.resolved_margin(id)[flow.start_side()];
            Self::step(pos, start - start_margin, cols, pass);
            pass.mark_start(pos.column, Some(ResumeAt::Before(id)));
            cols.claim(pos.column, name.as_deref());
            y = start + pos.dy;
        } else if y > cols.top {
            let early = pass.early.contains(&BreakAt::Before(id));
            let fits = y + overflow_size <= cols.end_at(pos.column);
            if early || (!fits && (avoid || atom || self.starts_in_next(id, y, cols, pos.column))) {
                if !early {
                    // 首段放不下：这是在本盒之前的自然断点。
                    let shortage = self.first_overflow(id, y, cols, pos.column).or_else(|| {
                        // 没有行盒的 avoid 块也要为平衡试排上报缺口。
                        avoid.then(|| y + size - cols.end_at(pos.column))
                    });
                    if pass.natural_break(entry, pos.column, shortage) {
                        return;
                    }
                }
                // 移到下一个碎片容器；avoid 盒若独占一个碎片容器仍放不下，允许在内部断开。
                Self::step(pos, start, cols, pass);
                pass.mark_start(pos.column, Some(ResumeAt::Before(id)));
                cols.claim(pos.column, name.as_deref());
                y = cols.top;
            }
        }
        // 栏高未定的第一遍测量按独立块累计高度。最终顺序填充仍按实际栏内位置借用空白。
        if multicol {
            self.fragment_page_columns(id, cols, pos, pass);
            return;
        }
        if pass.dry
            && cols.pages.is_none()
            && cols.height.is_infinite()
            && !atom
            && flow.block_size_auto(style)
        {
            if let (Some(leads), Some(lines)) = (
                self.tracks.annotation_leads.get(&id),
                self.tracks.lines.get(&id),
            ) {
                let extra = (leads[0] - self.box_start_inset(flow, id) - lines[0].0).max(0.);
                pos.dy += extra;
                y += extra;
            }
        }
        // 即使整段能放下，换栏首行也可能要补回前一栏借出的注音空间。
        let adjust_lead = self.needs_annotation_space(id, y, cols, pos.column);
        let split = !atom
            && (adjust_lead
                || y + overflow_size > cols.end_at(pos.column)
                || pass.early.iter().any(|&at| self.early_within(id, at))
                || self.has_forced_break(id, cols));
        let children = if split { self.column_blocks(id) } else { None };
        let Some(children) = children else {
            if !atom {
                self.offer_inside(id, pos.dy, cols, pos.column, pass);
            }
            pass.note_extent(pos.column, y + size);
            if !pass.dry {
                self.move_column_box(id, *pos, cols);
            }
            return;
        };
        let has_lines = self.tracks.lines.contains_key(&id);
        let start_inset = self.box_start_inset(flow, id);
        let end_inset = self.box_end_inset(flow, id);
        // clone 的盒在每段重复块轴两端的边框与内边距，内容可用范围缩小（§5.4）。
        let inner = if style.columns.decoration == BoxDecorationBreak::Clone {
            cols.inset(start_inset, end_inset)
        } else {
            cols
        };
        let mut first = *pos;
        pass.enter(avoid);
        if !children.is_empty() {
            self.fragment_siblings(&children, inner, pos, entry, pass);
        } else if has_lines {
            let text_top = start + start_inset;
            first = self.fragment_lines(id, text_top, inner, pos, entry, pass);
        }
        // 固定块尺寸不会被内容撑大。未跨段时新增间隙仅移动内容。
        if !flow.block_size_auto(style) && first.column == pos.column {
            pos.dy = first.dy;
        }
        pass.leave();
        if pass.aborted() {
            return;
        }
        // 固定块尺寸盒（如 EPUB 常见的 `html, body { height: 100%; }`）的子孙超出自身高度而跨入后续
        // 页时，子孙已在后续页排布并登记了页数；本盒自身边框盒只消耗 `size`，不得生成负高度段或把
        // 后续兄弟拖到负坐标。
        let mut overflowed_fixed = false;
        let mut box_end_pos = *pos;
        let mut bottom = start + size + pos.dy;
        if !flow.block_size_auto(style) && pos.column > first.column && bottom < cols.top - EPSILON
        {
            let mut cur = first;
            let mut cur_bottom = start + size + cur.dy;
            while cur.column < pos.column
                && cur_bottom > cols.end_at(cur.column) + EPSILON
                && inner.end_at(cur.column) - inner.top > EPSILON
            {
                let cut = inner.end_at(cur.column);
                cur.column += 1;
                cur.dy += inner.top - cut;
                cur_bottom = start + size + cur.dy;
            }
            box_end_pos = cur;
            bottom = cur_bottom.max(if cur.column == first.column {
                start + first.dy
            } else {
                cols.top
            });
            overflowed_fixed = true;
        }
        // 盒自身的块向尺寸超出内容时（只有高度的空块、显式块向尺寸），剩余的块向尺寸继续占用
        // 后面的碎片容器（Blink 的 consumed block size）。内容排完后越出碎片容器的部分是溢出，
        // 不再拆开。
        let sized = !overflowed_fixed
            && ((children.is_empty() && !has_lines) || !flow.block_size_auto(style));
        if sized {
            let used = self.used_page(id);
            loop {
                let end = cols.end_at(pos.column);
                // clone 的盒在每段两端重复块轴的边框与内边距：断在 `inner` 的末端（让出结束侧），
                // 下一段的内容从 `inner` 的起点（让出起始侧）续上，消耗的块向尺寸只算内容部分
                // （Blink `BlockLayoutAlgorithm` 对 clone 的 `consumed_block_size` 不计重复的盒边）。
                let cut = inner.end_at(pos.column);
                // 碎片容器没有块向空间时不再推进，避免死循环。
                if bottom <= end + EPSILON || cut - inner.top <= EPSILON {
                    break;
                }
                let appeal = if avoid {
                    Appeal::ViolatingAvoid
                } else {
                    Appeal::Perfect
                };
                if pass.natural_break(appeal, pos.column, None) {
                    return;
                }
                Self::step(pos, cut - pos.dy, inner, pass);
                // 断在盒自身的块向尺寸里（Blink 的 consumed block size），没有可带走的记号。
                pass.mark_start(pos.column, None);
                cols.claim(pos.column, used.as_deref());
                bottom = start + size + pos.dy;
            }
            box_end_pos = *pos;
        }
        pass.note_extent(box_end_pos.column, bottom);
        self.place_floats(id, cols, pass);
        if overflowed_fixed {
            *pos = box_end_pos;
        }
        if pass.dry {
            return;
        }
        // 断开的盒在中间各段延伸到碎片容器末端（slice 与 clone 相同；clone 的边框画在段的两端）。
        let mut fragments = Vec::new();
        for index in first.column..=box_end_pos.column {
            let top = if index == first.column {
                start + first.dy
            } else {
                cols.top
            };
            let bottom = if index == box_end_pos.column {
                bottom
            } else {
                cols.end_at(index)
            };
            // 一个有高度的空盒也会在中间栏产生片段，不能只看它的最后一栏。
            if bottom > top + EPSILON {
                pass.occupy(index);
            }
            let rect = flow.with_range(r, top, bottom);
            let (ox, oy) = cols.origin(index);
            fragments.push(Rect {
                x: rect.x + ox,
                y: rect.y + oy,
                ..rect
            });
        }
        self.box_rects
            .insert(id, fragments.iter().copied().reduce(union_rect).unwrap());
        if fragments.len() > 1 {
            self.tracks.fragments.insert(id, fragments);
        } else {
            self.tracks.fragments.remove(&id);
        }
    }

    fn move_column_box(&mut self, id: NodeId, pos: Offset, cols: Columns<'_>) {
        // 逐段记录只由本轮分栏决定：重新分栏（例如列高平衡的多轮试排）后整体落在一栏里的块
        // 不能沿用上一轮的段，否则绘制与 fl-tree/2 导出会拿到过期的段（拆开的块在
        // 拆分处按本轮结果重写或撤掉）。
        self.tracks.fragments.remove(&id);
        let (dx, dy) = pos.delta(cols);
        if dx != 0. {
            self.shift_subtree_x(id, dx);
        }
        if dy != 0. {
            self.shift_subtree_y(id, dy);
        }
    }

    /// 以 `id` 为包含块、在本次碎片化里还没随祖先整体移动的浮动：按块起点查到所在的碎片容器。
    fn place_floats(&mut self, id: NodeId, cols: Columns<'_>, pass: &mut Pass) {
        for float in self.float_children(id) {
            let Some(&r) = self.box_rects.get(&float) else {
                continue;
            };
            let at = pass.offset_at(cols.flow.start(r));
            self.fragment_float(float, cols, at, pass);
        }
    }

    /// 浮动的块分片（Blink 对浮动的 block fragmentation）。浮动是平行流：从块起点所在的碎片
    /// 容器 `at` 起，像普通块一样在内部断开（行间断点、只有高度的块按块向尺寸拆开），越过
    /// 碎片容器末端的部分续到下一个碎片容器的块起点；不可分的浮动（替换元素等）整体放置。
    ///
    /// 浮动不推进普通流，也不参与普通流的提前断点：它在独立的一次碎片化里排（`Pass` 只继承
    /// 是否试排与块起点），其碎片容器用量并入外层供列平衡使用。续接部分在下一栏占据的排除区
    /// 已在排版期按栏坐标求得（`Fragmentainer::align_lines`），这里只按同一断点移动几何。
    fn fragment_float(&mut self, id: NodeId, cols: Columns<'_>, at: Offset, pass: &mut Pass) {
        let Some(&r) = self.box_rects.get(&id) else {
            return;
        };
        let flow = cols.flow;
        if self.is_monolithic(id, cols.wm) {
            pass.note_extent(at.column, flow.start(r) + flow.size(r) + at.dy);
            if !pass.dry {
                self.move_column_box(id, at, cols);
            }
            return;
        }
        let mut sub = Pass::new(pass.dry, false, BTreeSet::new(), pass.origin);
        sub.occupied = pass.occupied.as_ref().map(|_| Vec::new());
        sub.segments.push((f64::NEG_INFINITY, at));
        let mut pos = at;
        self.fragment_block(id, cols, &mut pos, false, Appeal::Perfect, &mut sub);
        if let Some(used) = sub.occupied {
            for (i, occupied) in used.into_iter().enumerate() {
                if occupied {
                    pass.occupy(i);
                }
            }
        }
        for (column, &extent) in sub.probe.extents.iter().enumerate() {
            if extent > 0. {
                pass.note_extent(column, extent + pass.origin);
            }
        }
        if let Some(s) = sub.probe.shortage {
            pass.note_shortage(s);
        }
    }

    /// 按行盒断开段落（B 类断点）。返回首行所在的位置。
    fn fragment_lines(
        &mut self,
        id: NodeId,
        top: f64,
        cols: Columns<'_>,
        pos: &mut Offset,
        entry: Appeal,
        pass: &mut Pass,
    ) -> Offset {
        let lines = if pass.dry {
            self.tracks.lines.get(&id).cloned()
        } else {
            self.tracks.lines.remove(&id)
        };
        let Some(lines) = lines else {
            return *pos;
        };
        let count = lines.len() - 1;
        let gaps = self.tracks.float_gaps(id, cols);
        let gap = |i: usize| gaps.get(i).copied().unwrap_or(0.);
        let bottom = |i: usize| top + lines[i].0 - gap(i);
        let style = self.style(id);
        let (orphans, widows) = (style.orphans as usize, style.widows as usize);
        let used = self.used_page(id);
        let entry_pos = *pos;
        // 首行被排除区推到后面的栏（`jump`）：盒仍从原处开始。
        let mut jumped = false;
        let mut first_lead = 0.;
        let cloned_inset =
            if style.columns.decoration == BoxDecorationBreak::Clone && !style.columns.active() {
                self.box_start_inset(cols.flow, id)
            } else {
                0.
            };
        let mut start = 0;
        let mut shifts: Vec<Offset> = Vec::with_capacity(count);
        while start < count {
            if pass.aborted() {
                return *pos;
            }
            let end = cols.end_at(pos.column);
            let at = top + lines[start].0 + pos.dy;
            let extra = self
                .tracks
                .missing_lead(id, start, at + cloned_inset, cols, pos.column);
            // 先用试排位置做容量检查。发生回退时不能把本栏留白带去下一栏。
            let dy = pos.dy + extra;
            let mut stop = start;
            let mut early = false;
            while stop < count && bottom(stop + 1) + dy <= end {
                stop += 1;
                if stop < count {
                    let at = BreakAt::Line(id, stop);
                    if pass.early.contains(&at) {
                        early = true;
                        break;
                    }
                    let appeal = self.tracks.fragment_appeal(
                        id,
                        stop,
                        pos.column,
                        cols,
                        line_appeal(stop - start, count - stop, orphans, widows),
                    );
                    pass.offer(at, appeal, pos.column);
                }
            }
            // 排除区把后继行送到后栏是避让结果。保留已在栏坐标系排好的
            // 位置，不能将它当成可回退的孤行断点再吸到后栏的栏顶。
            let across = stop > start
                && stop < count
                && !early
                && gap(stop) > 0.
                && top + lines[stop].0 + dy >= end - EPSILON;
            if stop < count && !early && !across {
                let shortage = bottom(stop + 1) + dy - end;
                if stop == start {
                    if Self::jump(pos, top + lines[start].0, cols, pass) {
                        if start == 0 {
                            jumped = true;
                        }
                        cols.claim(pos.column, used.as_deref());
                        continue;
                    }
                    if top + lines[start].0 + pos.dy > cols.top {
                        // 一行也放不下且不在碎片容器顶部：等于在本盒之前断开。
                        if pass.natural_break(entry, pos.column, Some(shortage)) {
                            return *pos;
                        }
                        Self::step(pos, top + lines[start].0, cols, pass);
                        let at = self.line_resume(id, start);
                        pass.mark_start(pos.column, at);
                        cols.claim(pos.column, used.as_deref());
                        continue;
                    }
                    // 碎片容器顶部至少放一行，保证推进。
                    pass.note_shortage(shortage);
                    stop = start + 1;
                } else {
                    let appeal = self.tracks.fragment_appeal(
                        id,
                        stop,
                        pos.column,
                        cols,
                        line_appeal(stop - start, count - stop, orphans, widows),
                    );
                    if pass.natural_break(appeal, pos.column, Some(shortage)) {
                        return *pos;
                    }
                }
            }
            if start == 0 {
                first_lead = extra;
            }
            pos.dy = dy;
            pass.note_extent(pos.column, bottom(stop) + pos.dy);
            if !pass.dry {
                let (dx, dy) = pos.delta(cols);
                self.display_items
                    .translate_lines(lines[start].1..lines[stop].1, dx, dy);
            }
            shifts.resize(stop, *pos);
            start = stop;
            if start < count {
                let source = top + lines[start].0;
                if !across || !Self::jump(pos, source, cols, pass) {
                    Self::step(pos, source, cols, pass);
                    let at = self.line_resume(id, start);
                    pass.mark_start(pos.column, at);
                }
                cols.claim(pos.column, used.as_deref());
            }
        }
        if shifts.is_empty() {
            return *pos;
        }
        if !pass.dry {
            let shift_at = |y: f64| {
                let i = lines
                    .partition_point(|(v, _)| top + v <= y)
                    .saturating_sub(1)
                    .min(count - 1);
                shifts[i]
            };
            self.move_inline_fragments(id, cols, &shift_at);
        }
        if jumped {
            entry_pos
        } else {
            Offset {
                dy: shifts[0].dy - first_lead,
                ..shifts[0]
            }
        }
    }

    /// 段落 `id` 第 `line` 个行盒之前的断点记号。首行之前的断点等于在段落之前断开，
    /// 但行盒之间的源位置不同于盒的块起点，不作为接续的起点。
    fn line_resume(&self, id: NodeId, line: usize) -> Option<ResumeAt> {
        if line == 0 {
            return None;
        }
        let offset = *self.tracks.line_starts.get(&id)?.get(line)?;
        Some(ResumeAt::Line(id, offset))
    }

    /// 行内内容按所在行盒移动。跨行的行内盒逐行登记了片段（横排与竖排都在行内排版时记录），
    /// 各片段跟随自己那一行，盒的并集由移动后的片段重新求得。
    fn move_inline_fragments(
        &mut self,
        id: NodeId,
        cols: Columns<'_>,
        shift: &dyn Fn(f64) -> Offset,
    ) {
        let flow = cols.flow;
        let middle = move |r: Rect| flow.start(r) + flow.size(r) / 2.;
        for child in self.dom.node(id).children.clone() {
            // 浮动由 `place_floats` 按块起点放置，不跟随行盒。
            if self.is_out_of_flow(child)
                || (matches!(self.dom.node(child).kind, NodeKind::Element { .. })
                    && self.is_float(child))
            {
                continue;
            }
            match self.dom.node(child).kind {
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&child) {
                        for rect in tc.rects.iter_mut().flatten() {
                            let (dx, dy) = shift(middle(*rect)).delta(cols);
                            rect.x += dx;
                            rect.y += dy;
                        }
                    }
                }
                // 与整块平移保持一致。隐藏子树无片段，contents 只有后代参与分栏。
                NodeKind::Element { .. } if self.style(child).display == Display::None => {}
                NodeKind::Element { .. } if self.style(child).display == Display::Contents => {
                    self.move_inline_fragments(child, cols, shift);
                }
                NodeKind::Element { .. } => {
                    if let Some(r) = self.box_rects.get(&child).copied() {
                        let pos = shift(middle(r));
                        if matches!(
                            self.style(child).display,
                            Display::InlineBlock | Display::InlineFlex
                        ) {
                            self.move_column_box(child, pos, cols);
                            continue;
                        }
                        // 跨行的行内盒可以落在不同的栏，不能整盒跟随中线所在的栏。
                        let moved = self.tracks.fragments.get_mut(&child).map(|parts| {
                            for part in parts.iter_mut() {
                                let (dx, dy) = shift(middle(*part)).delta(cols);
                                part.x += dx;
                                part.y += dy;
                            }
                            parts.iter().copied().reduce(union_rect)
                        });
                        let bounds = match moved.flatten() {
                            Some(b) => b,
                            None => {
                                let (dx, dy) = pos.delta(cols);
                                Rect {
                                    x: r.x + dx,
                                    y: r.y + dy,
                                    ..r
                                }
                            }
                        };
                        self.box_rects.insert(child, bounds);
                        // 未跨行的 `<ruby>` 内部 `<rt>`/`<rtc>` 可能探出基文行盒之外；
                        // 统一沿用 `<ruby>` 自身所在行的位移，避免注音字素矩形被误判到上一页。
                        if self.dom.tag_name(child) == Some("ruby")
                            && !self.tracks.fragments.contains_key(&child)
                        {
                            self.move_inline_fragments(child, cols, &|_| pos);
                            continue;
                        }
                    }
                    self.move_inline_fragments(child, cols, shift);
                }
                _ => {}
            }
        }
    }
}
