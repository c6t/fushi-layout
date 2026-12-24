//! 原生分页里行内尺寸不同的页：从该页的断点记号起按它的行内尺寸续排，再把各段拼接起来。
//!
//! Blink 的分页根（`PaginatedRootLayoutAlgorithm::Layout`）逐页调用 `LayoutPageContainer`：每页先按
//! 页面选择器求出页盒（`StyleForPage`），再以本页页面区域的尺寸为碎片容器，从上一页留下的断点记号
//! （`BlockBreakToken` / `InlineBreakToken`）续排。所以碎片容器的行内尺寸变化时，续排的块盒按新的
//! 可用行内尺寸求宽度，段落从断开处的文本偏移按新宽度重新断行；每页只排一次，总代价与页数成线性。
//!
//! 引擎先排版再碎片化，碎片容器的行内尺寸在一次排版里是固定的。这里按同样的语义分段：
//!
//! 1. 首段按首页页面区域排版整份文档并碎片化，同时记下每页起点的断点记号（`ResumeAt`：块级盒之前，
//!    或段落里某个行首的逻辑缓冲区位置；它们与行内尺寸无关）。
//! 2. 找到当前段里第一张行内尺寸与本段排版尺寸不同的页 k，以第 k 页的页面区域为视口从第 k 页的
//!    记号**续排**（`Window`）：段落在记号处强制断行（Blink 从文本偏移续排），碎片化时记号之前的
//!    内容进入胶片带外的前导区，从记号处断开（`column_layout::Resume`）。第 k 页起的页面接在已有页
//!    之后；第 k 页之前各页的断点在上一段里已经确定（Blink 也是先排完前一页才续排），不受影响。
//! 3. 重复第 2 步直到各页都按自己的行内尺寸排过。记号不能表示的起点（断在只有高度的块的
//!    块向尺寸里）沿用上一段的排版，从后面的页继续找。
//! 4. 拼接：每段只取自己负责的那些页。胶片带上各段占据互不重叠的区间，绘制命令包进裁剪到本段
//!    区间的图层，L1 的盒矩形与字素簇矩形按片段中点所在的区间取舍后合并。
//!
//! 只有一段时（各页行内尺寸相同）不做任何拼接，输出与逐段之前完全相同。
//!
//! ## 续排窗口（Blink 断点记号在本引擎里的对应物）
//!
//! Blink 的 `BlockBreakToken` 记下续排从哪个子盒开始、已经消耗的块向尺寸（`consumed_block_size`），
//! `InlineBreakToken` 记下段落里的文本偏移；续排时记号之前的兄弟不再排版，记号之后只排到碎片容器
//! 放满为止。本引擎的对应做法（`Window`）：
//!
//! - **记号之前**：碎片化根所在块流（`Analysis::chain`：从根元素起、可以在内部断开的普通块）里
//!   完全位于记号之前的兄弟块不再排版，按同一视口下记下的排版摘要（`Summary`：边框盒块向尺寸、
//!   折叠外边距、基线、留给后继的注解空白）推进块流。摘要就是 Blink 的 consumed block size 逐个兄弟
//!   的分量；按它推进，记号处的块流位置与把前面全部排一遍逐位相同，所以续排内容的几何不变。
//!   摘要只用于与位置无关的块（`Analysis::plain`：子树里没有浮动与脱流定位，且排版时本 BFC 里
//!   已有的浮动都在它上方、没有清除间隙）。没有摘要的兄弟照常排版并记下摘要，同一视口下每个块
//!   至多排一次（强制断行的段落除外）。
//! - **记号之后**：块流里先序序号不小于窗口末端的兄弟不排（Blink 碎片容器放满后不再排后面的子盒）。
//!   碎片化只依赖已经排过的内容：断点按文档顺序贪心确定，提前断点只回退到同一碎片容器里，
//!   所以由窗口内内容开出的页与整份排版逐位相同。窗口内找不到本段的下一张不同宽度的页时加倍
//!   窗口重排本段（`extend`），直到找到或排到文档末尾。
//!
//! 分段没有次数上限：每轮要么结束，要么把寻找起点推进到本轮找到的页之后（`from = k + 1`），
//! 而 k 小于末段的页数；每段排版的页数有限，所以循环终止，且每张页都按自己的行内尺寸排过，
//! 不会有页静默沿用前一段的视口。行内尺寸相同的各段共用同一视口下记下的摘要（`Shared::memo`
//! 按视口分键），左右页交替时同一宽度的段落在后续段里按摘要推进，不重复排版。
//!
//! 降级（按整份文档重排，结果与续排相同，只是代价不再线性：每段整份排版一次，P 张页、
//! N 个节点时最坏 O(P·N)，例如左右页宽度交替的长竖排文档；为保持结果精确不设上限）：主书写模式为竖排（块流沿 x 轴、
//! `vertical-rl` 的根元素按整份内容的宽度平移），文档里有脱流定位、粘性定位或按百分比偏移的相对定位
//! 元素（偏移按包含块碎片化后的尺寸求，取决于窗口之外的内容）。块流之外的容器（表格、弹性、
//! 网格、多栏、浮动、独立格式化上下文、列表项）不在 `chain` 里：它们整体作为一个兄弟按摘要跳过
//! 或整体排版，不在内部开窗。
use super::column_layout::{LineStart, PagedFragments, Resume, ResumeAt};
use super::{
    export, layout_run, page_margin_layout, union_rect, BlockResult, Display, DisplayList, Embed,
    FlowEntry, FragmentTree, InlineItem, LayoutConfig, LayoutContext, LayoutOutput, NodeId,
    NodeKind, PassObservations, Rect, RunEnv, RunOutput, Scene, TextNodeClusters, WritingMode,
};
use crate::display_list::DisplayItem;
use crate::frame::Clip;
use crate::paged::{Page, PageModel};
use crate::style::FloatSide;
use crate::style::Position;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// 行内尺寸相同的判定容差（页面区域由同一组声明求得，相同的页逐位相等）。
const SAME_SIZE: f64 = 1e-6;
/// 拼接裁剪的有限边界（2^22 px）。前导区在胶片带外 2^23 px 处，总在裁剪范围之外。
const CLIP_LIMIT: f64 = 4_194_304.;
/// 续排窗口的最小跨度（先序节点数）。
const MIN_WINDOW: usize = 16;

/// 行盒首个行内项在逻辑行缓冲区里的字节位置（`Tracks::line_starts`）。
pub(super) fn line_start_offset(items: &[InlineItem], start: usize) -> LineStart {
    let byte = items.get(start).map_or(usize::MAX, |item| item.buf_start);
    let mut ruby = None;
    for (i, item) in items[..start]
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, it)| it.ends_line_in_ruby())
    {
        if let super::InlinePayload::RubyColumn {
            base_items,
            rt_items,
            rtc_items,
            ..
        } = &item.payload
        {
            let offsets = ruby.get_or_insert([0; 3]);
            offsets[0] += base_items.len();
            // 上一片末尾的空格在下一片开头也有矩形，累计偏移时只计一次。
            for (k, track) in [(1, rt_items), (2, rtc_items)] {
                offsets[k] += track.len()
                    - if i > 0 && items[i - 1].ends_line_in_ruby() {
                        track.iter().take_while(|v| v.is_space()).count()
                    } else {
                        0
                    };
            }
        }
    }
    LineStart { byte, ruby }
}

/// 文档结构的一次性分析：先序序号、可开窗的块流与与位置无关的块。
pub(super) struct Analysis {
    /// 节点的先序序号；不在根元素子树里的节点为 `usize::MAX`。
    pre: Vec<usize>,
    /// 子树末端（最后一个后代的先序序号加一）。
    end: Vec<usize>,
    /// 碎片化根所在的块流：根元素，以及其中可以在内部断开的普通块（`display: block`、不浮动、
    /// 不脱流、不建立独立格式化上下文、与根同向）。只在这些容器的子盒之间开窗。
    chain: BTreeSet<NodeId>,
    /// 子树里没有浮动、脱流定位与粘性定位的元素：它的排版结果与所在位置无关，可以按摘要跳过。
    plain: BTreeSet<NodeId>,
    /// 能否续排（见模块注释的降级条件）。
    eligible: bool,
}

impl Analysis {
    fn new(ctx: &LayoutContext<'_>, root: NodeId, root_wm: WritingMode) -> Self {
        let dom = ctx.dom;
        let n = dom.nodes.len();
        let mut pre = vec![usize::MAX; n];
        let mut end = vec![usize::MAX; n];
        let mut count = 0;
        // 迭代式先序遍历；第二次出栈时记子树末端。
        let mut stack = vec![(root, false)];
        while let Some((id, done)) = stack.pop() {
            if done {
                end[id] = count;
                continue;
            }
            pre[id] = count;
            count += 1;
            stack.push((id, true));
            for &c in dom.node(id).children.iter().rev() {
                stack.push((c, false));
            }
        }
        // 与位置有关的元素：浮动、脱流定位、粘性定位，以及按包含块尺寸求偏移的相对定位
        // （百分比在包含块碎片化之后才解析，取决于窗口之外的内容）。按后序向上传递。
        let positioned = |id: NodeId| {
            ctx.styles.get(&id).is_some_and(|s| {
                s.display != Display::None
                    && match s.position {
                        Position::Absolute | Position::Fixed | Position::Sticky => true,
                        Position::Relative => s
                            .inset
                            .iter()
                            .flatten()
                            .any(|v| !matches!(v, crate::style::LengthPercentage::Px(_))),
                        Position::Static => false,
                    }
            })
        };
        let floating = |id: NodeId| {
            ctx.styles.get(&id).is_some_and(|s| {
                s.float != FloatSide::None
                    && !matches!(s.display, Display::None | Display::Contents)
            })
        };
        let mut order: Vec<NodeId> = (0..n).filter(|&id| pre[id] != usize::MAX).collect();
        order.sort_by_key(|&id| std::cmp::Reverse(pre[id]));
        let mut tainted = vec![false; n];
        let mut any_positioned = false;
        for &id in &order {
            if !matches!(dom.node(id).kind, NodeKind::Element { .. }) {
                continue;
            }
            let p = positioned(id);
            any_positioned |= p;
            let t = p || floating(id) || dom.node(id).children.iter().any(|&c| tainted[c]);
            tainted[id] = t;
        }
        let plain = order
            .iter()
            .copied()
            .filter(|&id| matches!(dom.node(id).kind, NodeKind::Element { .. }) && !tainted[id])
            .collect();
        let mut chain = BTreeSet::new();
        if ctx.styles.contains_key(&root) && ctx.style(root).display == Display::Block {
            let mut queue = vec![root];
            chain.insert(root);
            while let Some(id) = queue.pop() {
                for c in ctx.flatten_display_contents_readonly(&dom.node(id).children) {
                    if Self::continues_flow(ctx, c) && chain.insert(c) {
                        queue.push(c);
                    }
                }
            }
        }
        Self {
            pre,
            end,
            chain,
            plain,
            eligible: root_wm == WritingMode::HorizontalTb && !any_positioned,
        }
    }

    /// 块流里可以在内部断开、其子盒继续参与开窗的普通块。
    fn continues_flow(ctx: &LayoutContext<'_>, id: NodeId) -> bool {
        if !matches!(ctx.dom.node(id).kind, NodeKind::Element { .. }) {
            return false;
        }
        let style = ctx.style(id);
        style.display == Display::Block
            && style.float == FloatSide::None
            && matches!(style.position, Position::Static | Position::Relative)
            && !ctx.establishes_independent_fc(id)
            && !ctx.is_monolithic(id, WritingMode::HorizontalTb)
            && !matches!(
                ctx.dom.tag_name(id),
                Some("details" | "summary" | "fieldset" | "legend" | "button")
            )
    }

    /// `node` 完全位于先序序号 `at` 之前（不是它的祖先）。
    fn before(&self, node: NodeId, at: usize) -> bool {
        self.end.get(node).is_some_and(|&e| e <= at)
    }

    fn pre_of(&self, node: NodeId) -> usize {
        self.pre.get(node).copied().unwrap_or(usize::MAX)
    }

    /// `node` 的子树含有先序序号为 `at` 的节点。
    fn contains(&self, node: NodeId, at: usize) -> bool {
        let p = self.pre_of(node);
        p != usize::MAX && p <= at && at < self.end[node]
    }
}

/// 兄弟块排版摘要的键：同一视口、同一可用宽度、同一借入的注解空白下，与位置无关的块
/// 排出同样的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SlotKey {
    node: NodeId,
    viewport: [u64; 2],
    width: u64,
    annotation: [u64; 2],
    /// 条目的最后一个节点（匿名块的末个行内节点；兄弟块即自身）。
    last: NodeId,
    /// 匿名块之前已有流内兄弟（`anonymous_after_sibling`），决定首行能借用的注解空白。
    after_sibling: bool,
}

/// 一个兄弟块在块流里的全部作用（Blink 子盒对 consumed block size 的贡献）。
#[derive(Clone, Copy)]
pub(super) struct Summary {
    pub(super) result: BlockResult,
    /// 排完后留给后继兄弟的块轴结束侧注解空白（`horizontal_annotation_end`）。
    pub(super) annotation_end: f64,
    /// 排完后的 `anonymous_after_sibling`（匿名块的行内排版取走它）。
    pub(super) after_sibling: bool,
}

/// 各段共用的续排状态：文档分析与各视口下记下的排版摘要。
#[derive(Default)]
pub(super) struct Shared {
    analysis: OnceCell<Analysis>,
    memo: RefCell<BTreeMap<SlotKey, Summary>>,
}

/// 续排窗口：断点记号与窗口末端的先序序号。
#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    token: usize,
    end: usize,
}

/// 一次排版携带的续排状态。
pub(super) struct Reflow {
    shared: Rc<Shared>,
    /// 续排窗口；首段与降级时为 `None`（排整份文档，只记摘要）。
    window: Option<Window>,
    /// 窗口末端截掉了块流里的兄弟。
    pub(super) cut: bool,
    /// 推迟切分字素簇的块（本段可能按摘要跳过或截掉）。
    deferred: BTreeSet<NodeId>,
    /// 排版结束后仍推迟着的块（本段没有排版、没有任何几何），按节点下标标记，供之后的
    /// 整树遍历（碎片化后的平移、变换、绘制）直接跳过。
    absent: Vec<bool>,
}

impl Reflow {
    fn analysis(&self) -> Option<&Analysis> {
        self.shared.analysis.get()
    }
}

impl LayoutContext<'_> {
    /// 接续排版要求段落 `container` 在第 `next` 个行内项之前断行：它是逻辑缓冲区里起点等于
    /// 记号位置的第一个行内项。
    pub(super) fn resumes_line_at(
        &self,
        container: NodeId,
        items: &[InlineItem],
        next: usize,
    ) -> bool {
        let Some(&offset) = self.tracks.forced_line_starts.get(&container) else {
            return false;
        };
        next > 0
            && items
                .get(next)
                .is_some_and(|item| item.buf_start == offset.byte)
            && items[next - 1].buf_start < offset.byte
    }

    /// 装上续排状态。文档分析在首次排版时求一次，供各段共用。
    pub(super) fn attach_reflow(
        &mut self,
        shared: Rc<Shared>,
        window: Option<Window>,
        root: NodeId,
        root_wm: WritingMode,
    ) {
        shared
            .analysis
            .get_or_init(|| Analysis::new(self, root, root_wm));
        self.reflow = Some(Reflow {
            shared,
            window,
            cut: false,
            deferred: BTreeSet::new(),
            absent: Vec::new(),
        });
    }

    /// 窗口内的块流（续排时）。
    fn reflow_window(&self) -> Option<(&Analysis, Window)> {
        let reflow = self.reflow.as_ref()?;
        let analysis = reflow.analysis()?;
        Some((analysis, reflow.window?)).filter(|(a, _)| a.eligible)
    }

    /// 块流里先序序号不小于窗口末端的条目：本段不排，块流到此为止。
    pub(super) fn reflow_cuts(&mut self, container: NodeId, entry: &FlowEntry) -> bool {
        let Some((analysis, window)) = self.reflow_window() else {
            return false;
        };
        let first = match entry {
            FlowEntry::Block(child) => Some(*child),
            FlowEntry::Anonymous(nodes) => nodes.first().copied(),
        };
        let cut = analysis.chain.contains(&container)
            && first.is_some_and(|f| {
                analysis.pre_of(f) >= window.end && analysis.pre_of(f) != usize::MAX
            });
        if cut {
            if let Some(r) = self.reflow.as_mut() {
                r.cut = true;
            }
        }
        cut
    }

    /// 块流里的条目（兄弟块，或连续行内内容组成的匿名块）能否按摘要推进或记下摘要；
    /// 能时返回摘要的键。`floats_above` 为本 BFC 里已有的浮动都在它上方（不影响它的行盒，
    /// 也不产生清除间隙）。
    pub(super) fn reflow_slot(
        &self,
        container: NodeId,
        entry: &FlowEntry,
        width: f64,
        floats_above: bool,
    ) -> Option<SlotKey> {
        let reflow = self.reflow.as_ref()?;
        let analysis = reflow.analysis()?;
        if !analysis.eligible
            || !floats_above
            || self.fragmentainer.is_some()
            || !analysis.chain.contains(&container)
        {
            return None;
        }
        let plain = |id: NodeId| match self.dom.node(id).kind {
            NodeKind::Element { .. } => analysis.plain.contains(&id),
            _ => true,
        };
        let (node, last) = match entry {
            FlowEntry::Block(child) => (*child, *child),
            // 匿名块的行内内容属于容器本身：容器是续排起点的段落时不记摘要。
            FlowEntry::Anonymous(nodes) => {
                if self.tracks.forced_line_starts.contains_key(&container) {
                    return None;
                }
                (*nodes.first()?, *nodes.last()?)
            }
        };
        let nodes: &[NodeId] = match entry {
            FlowEntry::Block(child) => std::slice::from_ref(child),
            FlowEntry::Anonymous(nodes) => nodes,
        };
        if !nodes.iter().all(|&n| plain(n)) {
            return None;
        }
        // 强制断行的段落（续排的起点）只属于这一段，不记摘要。
        if self.tracks.forced_line_starts.keys().any(|&f| {
            let at = analysis.pre_of(f);
            nodes.iter().any(|&n| analysis.contains(n, at))
        }) {
            return None;
        }
        Some(SlotKey {
            node,
            last,
            viewport: [
                self.viewport_width.to_bits(),
                self.viewport_height.to_bits(),
            ],
            width: width.to_bits(),
            annotation: self.horizontal_annotation_space.key(),
            after_sibling: self.anonymous_after_sibling,
        })
    }

    /// 完全位于断点记号之前、已有摘要的兄弟块：不再排版，返回摘要。
    pub(super) fn reflow_replay(&self, key: &SlotKey) -> Option<Summary> {
        let (analysis, window) = self.reflow_window()?;
        if !analysis.before(key.last, window.token) {
            return None;
        }
        let reflow = self.reflow.as_ref()?;
        let summary = reflow.shared.memo.borrow().get(key).copied();
        #[cfg(test)]
        if summary.is_some() {
            note(|s| s.1 += 1);
        }
        summary
    }

    /// 记下刚排完的兄弟块的摘要。窗口末端已经截断过块流时不记：截断发生在正在排版的
    /// 祖先里，它们的结果只排到窗口末端。
    pub(super) fn reflow_record(&mut self, key: SlotKey, result: &BlockResult) {
        if let Some(reflow) = self.reflow.as_ref().filter(|r| !r.cut) {
            reflow.shared.memo.borrow_mut().insert(
                key,
                Summary {
                    result: *result,
                    annotation_end: self.horizontal_annotation_end,
                    after_sibling: self.anonymous_after_sibling,
                },
            );
        }
    }

    /// 切分字素簇时，块流里本段可能不排的块（记号之前已有摘要的块、窗口之后的块）推迟到
    /// 真正排版时再切分。
    pub(super) fn reflow_defers(&mut self, parent: NodeId, child: NodeId) -> bool {
        let Some((analysis, window)) = self.reflow_window() else {
            return false;
        };
        if !analysis.chain.contains(&parent)
            || !self.is_block_level(child)
            || self.is_float_box(child)
        {
            return false;
        }
        let later = analysis.pre_of(child) >= window.end;
        let summarized = analysis.plain.contains(&child)
            && analysis.before(child, window.token)
            && self.reflow.as_ref().is_some_and(|r| {
                let lo = SlotKey {
                    node: child,
                    viewport: [
                        self.viewport_width.to_bits(),
                        self.viewport_height.to_bits(),
                    ],
                    width: 0,
                    annotation: [0; 2],
                    last: 0,
                    after_sibling: false,
                };
                let hi = SlotKey {
                    width: u64::MAX,
                    annotation: [u64::MAX; 2],
                    last: usize::MAX,
                    after_sibling: true,
                    ..lo
                };
                r.shared.memo.borrow().range(lo..=hi).next().is_some()
            });
        if later || summarized {
            if let Some(r) = self.reflow.as_mut() {
                r.deferred.insert(child);
            }
            return true;
        }
        false
    }

    /// 排版结束：仍推迟着的块本段没有排版。
    pub(super) fn seal_reflow(&mut self) {
        let n = self.dom.nodes.len();
        if let Some(r) = self.reflow.as_mut().filter(|r| !r.deferred.is_empty()) {
            let mut absent = vec![false; n];
            for &id in &r.deferred {
                absent[id] = true;
            }
            r.absent = absent;
        }
    }

    /// 本段没有排版的子树（见 `seal_reflow`）。
    pub(super) fn reflow_absent(&self, id: NodeId) -> bool {
        self.reflow
            .as_ref()
            .is_some_and(|r| r.absent.get(id).copied().unwrap_or(false))
    }

    /// 即将排版的条目若推迟了字素簇切分，现在切分。
    pub(super) fn reflow_prepare(&mut self, entry: &FlowEntry) {
        let FlowEntry::Block(child) = entry else {
            return;
        };
        if self
            .reflow
            .as_mut()
            .is_some_and(|r| r.deferred.remove(child))
        {
            self.init_text_clusters(*child, false);
        }
    }
}

/// 一段排版及它负责的第一页（真实页序号）。
struct Segment {
    first: usize,
    run: RunOutput,
    /// 续排的起点与窗口；首段为 `None`。
    resume: Option<(Resume, [f64; 2], Option<Window>)>,
}

impl Segment {
    fn paged(&self) -> &PagedFragments {
        self.run.paged.as_ref().expect("分页排版带有碎片化结果")
    }

    /// 本段排到了文档末尾（没有被窗口截断）。
    fn complete(&self) -> bool {
        !self.run.cut
    }

    /// 本段里第一张页序号不小于 `from`、行内尺寸与本段排版尺寸不同、起点可以接续的页。
    fn candidate(&self, from: usize) -> Option<usize> {
        let paged = self.paged();
        paged
            .pages
            .iter()
            .find(|p| {
                p.index >= from.max(self.first + 1)
                    && (inline_size(p, paged.vertical) - paged.inline_size).abs() > SAME_SIZE
                    && matches!(paged.starts.get(&p.index), Some(Some(_)))
            })
            .map(|p| p.index)
    }
}

/// 页面区域沿行内轴的尺寸。
fn inline_size(page: &Page, vertical: bool) -> f64 {
    if vertical {
        page.page_area.height
    } else {
        page.page_area.width
    }
}

/// 一遍排版结果（分页时含各页）与本遍的观察结果（见 `layout::settle_layout`）。
pub(super) type PagedPass = ((LayoutOutput, Scene, Vec<Page>), PassObservations);

/// 记号所在的节点。
fn token_node(at: ResumeAt) -> NodeId {
    match at {
        ResumeAt::Before(id) | ResumeAt::Line(id, _) => id,
    }
}

/// 各段共用的排版入口。
struct Runner<'r, 'e, 'f> {
    env: &'r RunEnv<'e>,
    model: &'r PageModel,
    embed: &'r mut Embed<'f>,
    shared: Rc<Shared>,
}

impl Runner<'_, '_, '_> {
    fn run(
        &mut self,
        viewport: [f64; 2],
        resume: Option<&Resume>,
        window: Option<Window>,
    ) -> Result<Option<RunOutput>, String> {
        #[cfg(test)]
        if window.is_some() {
            note(|s| s.0 += 1);
        }
        layout_run(
            self.env,
            viewport,
            Some((self.model, resume)),
            self.embed,
            Some((self.shared.clone(), window)),
        )
    }

    fn analysis(&self) -> &Analysis {
        self.shared.analysis.get().expect("首段排版已分析文档")
    }

    /// 第 0 页之后的页里有没有行内尺寸不同于 `size` 的：页面上下文（页名、左右页）的
    /// 全部组合逐一求页面区域。页名取文档里出现过的 `page` 值与无名页。
    fn varies_after(&self, size: f64, vertical: bool) -> bool {
        let mut names: BTreeSet<Option<String>> = self
            .env
            .styles
            .values()
            .filter_map(|s| s.columns.page.clone())
            .map(Some)
            .collect();
        names.insert(None);
        names.iter().any(|name| {
            [false, true].into_iter().any(|left| {
                let area = self
                    .model
                    .setup(&crate::paged::PageKey {
                        name: name.clone(),
                        first: false,
                        left,
                    })
                    .area();
                let inline = if vertical { area[1] } else { area[0] };
                (inline - size).abs() > SAME_SIZE
            })
        })
    }

    /// 从记号 `at` 起的初始窗口：跨度取上一页内容的先序跨度的三倍（至少 `MIN_WINDOW`）；
    /// `open` 时不设末端（本段负责其后的全部页）。不能续排时为 `None`（排整份文档）。
    fn window(&self, at: ResumeAt, previous: Option<ResumeAt>, open: bool) -> Option<Window> {
        let analysis = self.analysis();
        #[cfg(test)]
        if FULL_REFLOW.with(|f| f.get()) {
            return None;
        }
        if !analysis.eligible {
            return None;
        }
        let token = analysis.pre_of(token_node(at));
        if token == usize::MAX {
            return None;
        }
        let page = previous
            .map(|p| analysis.pre_of(token_node(p)))
            .filter(|&p| p <= token)
            .map_or(0, |p| token - p);
        let span = if open {
            usize::MAX
        } else {
            page.saturating_mul(3).max(MIN_WINDOW)
        };
        Some(Self::sized(token, span))
    }

    fn sized(token: usize, span: usize) -> Window {
        Window {
            token,
            end: token.saturating_add(span),
        }
    }

    /// 把被截断的末段按加倍的窗口重排。
    fn extend(&mut self, segment: &mut Segment) -> Result<(), String> {
        let (resume, viewport, window) = segment.resume.as_ref().expect("被截断的段是续排段");
        let window = window.expect("被截断的段有窗口");
        #[cfg(test)]
        note(|s| s.2 += 1);
        let wider = Some(Self::sized(
            window.token,
            (window.end - window.token).saturating_mul(2),
        ));
        let (resume, viewport) = (resume.clone(), *viewport);
        let run = self
            .run(viewport, Some(&resume), wider)?
            .expect("同一记号在更宽的窗口里同样能接续");
        segment.run = run;
        segment.resume = Some((resume, viewport, wider));
        Ok(())
    }
}

/// 原生分页：逐段排版、碎片化并拼接，最后绘制页边距盒并导出。
pub(super) fn layout_pages(
    env: &RunEnv<'_>,
    source_dom: &crate::dom::DomTree,
    cfg: &LayoutConfig,
    model: &PageModel,
    embed: &mut Embed<'_>,
) -> Result<PagedPass, String> {
    let mut runner = Runner {
        env,
        model,
        embed,
        shared: Rc::new(Shared::default()),
    };
    let first = runner
        .run([cfg.viewport_width, cfg.viewport_height], None, None)?
        .expect("首段排版没有接续起点");
    let mut segments = vec![Segment {
        first: 0,
        run: first,
        resume: None,
    }];
    // 在最后一段里从这一页起寻找行内尺寸不同的页。每轮 `from` 严格增大且不超过末段页数，
    // 循环必然终止（见模块注释）。
    let mut from = 1;
    loop {
        let last = segments.last_mut().expect("至少有一段");
        // 窗口里找不到时加倍窗口重排末段（由窗口内内容开出的页与整份排版相同）。
        let k = loop {
            if let Some(k) = last.candidate(from) {
                break Some(k);
            }
            if last.complete() {
                break None;
            }
            runner.extend(last)?;
        };
        let Some(k) = k else {
            break;
        };
        let paged = last.paged();
        let page = &paged.pages[k];
        let at = paged.starts[&k].expect("已筛选出可接续的起点");
        let previous = paged.starts.get(&(k - 1)).copied().flatten();
        let resume = Resume {
            first: k,
            frames: paged.frames[..=k].to_vec(),
            at,
        };
        let viewport = [page.page_area.width, page.page_area.height];
        from = k + 1;
        // 其后各页的行内尺寸都与第 k 页相同时，本段负责其后的全部页，直接排到文档末尾。
        let open = !runner.varies_after(inline_size(page, paged.vertical), paged.vertical);
        let window = runner.window(at, previous, open);
        // 接续排版至少要排出第 k 页；否则第 k 页沿用当前段，继续向后找。
        if let Some(run) = runner
            .run(viewport, Some(&resume), window)?
            .filter(|run| run.paged.as_ref().is_some_and(|p| p.pages.len() > k))
        {
            segments.push(Segment {
                first: k,
                run,
                resume: Some((resume, viewport, window)),
            });
        }
    }
    // 末段负责其后的全部页，须排到文档末尾。
    while let Some(last) = segments.last_mut().filter(|s| !s.complete()) {
        runner.extend(last)?;
    }
    let Stitched {
        mut scene,
        box_rects,
        box_fragments,
        text_clusters,
        pages,
        doc_size,
        hit_map,
        script_geometry,
        observations,
    } = stitch(env, segments);

    // 页边距盒在页面内容之后绘制（Blink 的页容器先排页盒边框盒，再排页边距盒）。
    page_margin_layout::paint_margin_boxes(env, model, &pages, &mut scene);
    crate::style::generated::speech::collect(
        &mut scene.speech,
        env.dom,
        env.styles,
        env.source_len,
        crate::style::generated::speech::Geometry {
            box_rects: &box_rects,
            box_fragments: &box_fragments,
            text_clusters: &text_clusters,
        },
    );
    let display_list = DisplayList {
        width: doc_size.0,
        height: doc_size.1,
        items: std::mem::take(&mut scene.legacy),
    };
    let layout_dump = export::dump(
        cfg,
        FragmentTree {
            dom: source_dom,
            root: env.root,
            box_rects,
            box_fragments,
            text_clusters,
        },
    );
    Ok((
        (
            LayoutOutput {
                display_list,
                layout_dump,
                hit_map,
                script_geometry,
            },
            scene,
            pages,
        ),
        observations,
    ))
}

/// 拼接结果。命中区域、脚本几何与观察结果取首段（各段排的是同一份文档，首段覆盖首页）。
struct Stitched {
    scene: Scene,
    box_rects: BTreeMap<NodeId, Rect>,
    /// 跨段盒的逐段矩形（fl-tree/2 的 `fragments`）：各段落在本段区间里的片段按段序拼接。
    box_fragments: BTreeMap<NodeId, Vec<Rect>>,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    pages: Vec<Page>,
    doc_size: (f64, f64),
    hit_map: crate::transform3d::HitMap,
    script_geometry: export::ScriptGeometry,
    observations: PassObservations,
}

/// 胶片带上的一段区间 `[lo, hi)`（物理 x）。
#[derive(Clone, Copy)]
struct Span {
    lo: f64,
    hi: f64,
}

impl Span {
    fn contains(self, x: f64) -> bool {
        self.lo <= x && x < self.hi
    }

    fn contains_rect(self, r: Rect) -> bool {
        self.contains(r.x + r.width / 2.)
    }
}

/// 旧显示列表项的代表 x（矩形与装饰线取中点，字形段取首个字形的原点）。
fn item_x(item: &DisplayItem) -> Option<f64> {
    match item {
        DisplayItem::FillRect { rect, .. } | DisplayItem::BorderRect { rect, .. } => {
            Some(rect.x + rect.width / 2.)
        }
        DisplayItem::GlyphRun { glyphs, .. } => glyphs.first().map(|g| g.x),
        DisplayItem::TextDecoration { x, width, .. } => Some(x + width / 2.),
    }
}

fn stitch(env: &RunEnv<'_>, segments: Vec<Segment>) -> Stitched {
    if segments.len() == 1 {
        let segment = segments.into_iter().next().expect("恰有一段");
        let run = segment.run;
        let pages = run.paged.map(|p| p.pages).unwrap_or_default();
        return Stitched {
            scene: run.scene,
            box_rects: run.box_rects,
            box_fragments: run.fragments,
            text_clusters: run.text_clusters,
            pages,
            doc_size: run.doc_size,
            hit_map: run.hit_map,
            script_geometry: run.script_geometry,
            observations: run.observations,
        };
    }
    let leftward = segments[0].paged().leftward;
    // 各段负责的页：[first_i, first_{i+1})，末段到它的最后一页。
    let mut pages: Vec<Page> = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        let end = segments.get(i + 1).map_or(usize::MAX, |next| next.first);
        pages.extend(
            segment
                .paged()
                .pages
                .iter()
                .filter(|p| p.index >= segment.first && p.index < end)
                .cloned(),
        );
    }
    // 段与段之间的分界：前一段末页与后一段首页的页盒之间（有页间距时取间距中线）。
    let boundary = |k: usize| -> f64 {
        let (before, after) = (&pages[k - 1].page_box, &pages[k].page_box);
        if leftward {
            (before.x + after.x + after.width) / 2.
        } else {
            (before.x + before.width + after.x) / 2.
        }
    };
    let spans: Vec<Span> = (0..segments.len())
        .map(|i| {
            let start = (i > 0).then(|| boundary(segments[i].first));
            let end = segments.get(i + 1).map(|next| boundary(next.first));
            let (lo, hi) = if leftward { (end, start) } else { (start, end) };
            Span {
                lo: lo.unwrap_or(f64::NEG_INFINITY),
                hi: hi.unwrap_or(f64::INFINITY),
            }
        })
        .collect();

    // L1：各节点取各段落在本段区间里的片段（跨段盒的逐段矩形，否则整个盒），按段序求并集。
    // 逐段只走本段排过的节点（续排段只排了窗口），代价与各段内容之和成正比。
    let mut ids: BTreeSet<NodeId> = BTreeSet::new();
    for segment in &segments {
        ids.extend(segment.run.box_rects.keys().copied());
    }
    let mut gathered: BTreeMap<NodeId, (Option<Rect>, Vec<Rect>)> = BTreeMap::new();
    for (segment, span) in segments.iter().zip(&spans) {
        let run = &segment.run;
        let keys: BTreeSet<NodeId> = run
            .box_rects
            .keys()
            .chain(run.fragments.keys())
            .copied()
            .filter(|id| ids.contains(id))
            .collect();
        for id in keys {
            let parts: Vec<Rect> = match run.fragments.get(&id) {
                Some(parts) => parts.clone(),
                None => run.box_rects.get(&id).copied().into_iter().collect(),
            };
            let (acc, kept) = gathered.entry(id).or_default();
            for part in parts.into_iter().filter(|&r| span.contains_rect(r)) {
                *acc = Some(acc.map_or(part, |a| union_rect(a, part)));
                kept.push(part);
            }
        }
    }
    let mut box_rects = BTreeMap::new();
    let mut box_fragments = BTreeMap::new();
    for id in ids {
        let (acc, kept) = gathered.remove(&id).unwrap_or_default();
        if kept.len() > 1 {
            box_fragments.insert(id, kept);
        }
        // 不落在任何区间里的盒（如 display: none 的零矩形）沿用首段的矩形。
        if let Some(rect) = acc.or_else(|| segments[0].run.box_rects.get(&id).copied()) {
            box_rects.insert(id, rect);
        }
    }

    // 字素簇：逐簇取各段落在本段区间里的矩形（按段序拼接）。
    let mut segments = segments;
    let mut text_clusters = std::mem::take(&mut segments[0].run.text_clusters);
    for clusters in text_clusters.values_mut() {
        for rects in clusters.rects.iter_mut() {
            rects.retain(|&r| spans[0].contains_rect(r));
        }
    }
    for (segment, span) in segments.iter().zip(&spans).skip(1) {
        for (id, other) in &segment.run.text_clusters {
            let Some(clusters) = text_clusters.get_mut(id) else {
                continue;
            };
            for (rects, more) in clusters.rects.iter_mut().zip(&other.rects) {
                rects.extend(more.iter().copied().filter(|&r| span.contains_rect(r)));
            }
        }
    }

    // 绘制：每段的命令包进裁剪到本段区间的图层；旧显示列表按项的代表 x 取舍。
    let doc_size = segments[0].run.doc_size;
    let hit_map = std::mem::take(&mut segments[0].run.hit_map);
    let script_geometry = std::mem::take(&mut segments[0].run.script_geometry);
    let observations = std::mem::take(&mut segments[0].run.observations);
    let mut scene = Scene::new(env.dpr, env.mode);
    for (mut segment, span) in segments.into_iter().zip(spans) {
        // 只取当前接续段负责的标记。其他伪元素在拼接后的最终片段上统一收集。
        let markers = std::mem::take(&mut segment.run.scene.speech);
        scene.speech.extend(
            markers
                .into_iter()
                .filter(|(_, label)| label.marker_bounds().is_some_and(|r| span.contains_rect(r))),
        );
        let lo = span.lo.max(-CLIP_LIMIT);
        let hi = span.hi.min(CLIP_LIMIT);
        let clip = Clip {
            rect: Rect {
                x: lo,
                y: -CLIP_LIMIT,
                width: (hi - lo).max(0.),
                height: 2. * CLIP_LIMIT,
            },
            radii: [[0.; 2]; 4],
            transform: None,
        };
        scene.append_clipped(segment.run.scene, clip, |item| {
            item_x(item).is_some_and(|x| span.contains(x))
        });
    }
    Stitched {
        scene,
        box_rects,
        box_fragments,
        text_clusters,
        pages,
        doc_size,
        hit_map,
        script_geometry,
        observations,
    }
}

// 测试用：强制每段排整份文档（续排之前的做法），用来逐字节比对续排的结果。
#[cfg(test)]
thread_local! {
    static FULL_REFLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// （开窗续排的段数，按摘要推进的兄弟块数，加倍窗口的次数）。
    static STATS: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
}

#[cfg(test)]
fn note(f: impl FnOnce(&mut (usize, usize, usize))) {
    STATS.with(|s| {
        let mut v = s.get();
        f(&mut v);
        s.set(v);
    });
}

#[cfg(test)]
mod tests {
    use super::{FULL_REFLOW, STATS};
    use crate::paged::PageOptions;
    use crate::style::MatrixInjection;
    use crate::{render_html_paged, RenderOptions};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn options() -> RenderOptions {
        RenderOptions {
            case_id: "unit/page-reflow.html".into(),
            viewport_width: 360.,
            viewport_height: 540.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        }
    }

    fn corpus_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
    }

    /// 分页输出的全部可观察内容（显示列表、L1、页、命中区域、脚本几何），按 `Debug` 逐字节比较
    /// （f64 的 `Debug` 是可往返的最短表示，逐位不同即文本不同）。
    fn render(html: &str, base: &Path, full: bool) -> Result<String, String> {
        FULL_REFLOW.with(|f| f.set(full));
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_html_paged(html, base, &options(), &PageOptions::default())
        }));
        FULL_REFLOW.with(|f| f.set(false));
        let out = out.unwrap_or_else(|e| {
            let msg = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            Err(format!("panic: {msg}"))
        });
        out.map(|o| {
            format!(
                "{:?}\n{:?}\n{:?}\n{:?}\n{:?}",
                o.pages,
                o.output.display_list,
                o.output.layout_dump,
                o.output.hit_map,
                o.output.script_geometry
            )
        })
    }

    /// 续排与整份重排的结果逐字节相同；返回续排的统计。
    fn assert_same(name: &str, html: &str, base: &Path) -> (usize, usize, usize) {
        let full = render(html, base, true);
        STATS.with(|s| s.set((0, 0, 0)));
        let windowed = render(html, base, false);
        let stats = STATS.with(|s| s.get());
        match (&full, &windowed) {
            (Ok(a), Ok(b)) if a != b => {
                let line = a
                    .lines()
                    .zip(b.lines())
                    .position(|(x, y)| x != y)
                    .unwrap_or(0);
                let at = a
                    .chars()
                    .zip(b.chars())
                    .position(|(x, y)| x != y)
                    .unwrap_or(0);
                let lo = at.saturating_sub(200);
                panic!(
                    "{name}: 续排与整份重排不同（第 {line} 段输出，字符 {at}）\n整份：{}\n续排：{}",
                    a.chars().skip(lo).take(400).collect::<String>(),
                    b.chars().skip(lo).take(400).collect::<String>()
                );
            }
            (Err(a), Err(b)) => assert_eq!(a, b, "{name}"),
            (Ok(_), Err(e)) | (Err(e), Ok(_)) => panic!("{name}: 只有一边出错：{e}"),
            _ => {}
        }
        stats
    }

    fn chapter(paragraphs: usize) -> String {
        let src = std::fs::read_to_string(corpus_dir().join("fragmentation-page-reflow.html"))
            .expect("回归语料");
        let ps: Vec<&str> = src
            .split("<p>")
            .skip(1)
            .filter_map(|s| s.split("</p>").next())
            .collect();
        (0..paragraphs)
            .map(|i| format!("<p>{}</p>", ps[i % ps.len()]))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn doc(head: &str, body: &str) -> String {
        format!(
            r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<link rel="stylesheet" href="../../../../conformance/fonts/fonts.css"><style>
@page {{ size: 360px 540px; margin: 24px; }}
body {{ margin: 0; font-family: var(--fl-font-latin); font-size: 15px; line-height: 22px; }}
p {{ margin: 0 0 8px; text-align: justify; }}
{head}</style></head><body>{body}</body></html>"#
        )
    }

    const ALTERNATE: &str =
        "@page :left { margin-left: 60px; } @page :right { margin-right: 24px; }";
    const FIRST: &str = "@page :first { margin-left: 96px; }";

    #[test]
    fn resumed_pages_match_a_full_relayout_byte_for_byte() {
        let base = corpus_dir();
        let sections: String = (0..6)
            .map(|i| {
                format!(
                    "<section style=\"margin: 12px 0 20px; padding: {pad}px 0; border-top: {b}px solid #369\">\
                     <h2 style=\"margin: 10px 0\">Part {i}</h2>{}</section>",
                    chapter(5 + i),
                    pad = i % 3 * 4,
                    b = i % 2
                )
            })
            .collect();
        let cases: Vec<(&str, String)> = vec![
            ("alternate", doc(ALTERNATE, &chapter(30))),
            ("first", doc(FIRST, &chapter(30))),
            ("sections", doc(ALTERNATE, &sections)),
            (
                "widows",
                doc(
                    &format!("{ALTERNATE} p {{ orphans: 3; widows: 3; }} h2 {{ break-after: avoid }}"),
                    &sections,
                ),
            ),
            (
                "forced",
                doc(
                    &format!("{ALTERNATE} section:nth-child(3) {{ break-before: page }} section:nth-child(5) {{ break-before: right }}"),
                    &sections,
                ),
            ),
            (
                "named",
                doc(
                    "@page wide { size: 480px 540px; } section:nth-child(2n) { page: wide }",
                    &sections,
                ),
            ),
            (
                "clone",
                doc(
                    &format!("{ALTERNATE} section {{ box-decoration-break: clone; border: 3px solid; padding: 6px }}"),
                    &sections,
                ),
            ),
            (
                "float",
                doc(
                    ALTERNATE,
                    &format!(
                        "{}<div style=\"float:left;width:80px;height:300px;background:#ccc\"></div>{}",
                        chapter(12),
                        chapter(20)
                    ),
                ),
            ),
            (
                "rtl",
                doc(ALTERNATE, &chapter(24)).replace("<html lang=\"en\">", "<html lang=\"en\" dir=\"rtl\">"),
            ),
            (
                "mixed",
                doc(
                    ALTERNATE,
                    &format!(
                        "{}<ol><li>one</li><li>two {}</li></ol><table border=1><tr><td>a</td><td>{}</td></tr></table>\
                         <div style=\"height: 700px; background: #eef\"></div><hr>{}\
                         <div style=\"columns: 2; column-gap: 10px\">{}</div>{}\
                         <p>ruby <ruby>漢<rt>かん</rt>字<rt>じ</rt></ruby> text</p>{}",
                        chapter(8),
                        chapter(1),
                        chapter(1),
                        chapter(6),
                        chapter(3),
                        chapter(6),
                        chapter(10)
                    ),
                ),
            ),
            (
                "relative",
                doc(
                    ALTERNATE,
                    &format!(
                        "{}<div style=\"position: relative; top: 3px; left: 5px\">{}</div>{}",
                        chapter(10),
                        chapter(4),
                        chapter(10)
                    ),
                ),
            ),
            (
                "positioned",
                doc(
                    ALTERNATE,
                    &format!(
                        "{}<div style=\"position: relative; top: 10%\">{}<span style=\"position: absolute; bottom: 0\">x</span></div>{}",
                        chapter(10),
                        chapter(4),
                        chapter(10)
                    ),
                ),
            ),
            (
                "anonymous",
                doc(
                    ALTERNATE,
                    &format!("Loose text at the top. {} trailing text {}", chapter(10), chapter(10)),
                ),
            ),
        ];
        let mut windowed = 0;
        for (name, html) in &cases {
            let (segments, replays, _) = assert_same(name, html, &base);
            windowed += segments;
            println!("{name}: segments={segments} replays={replays}");
            if *name == "alternate" {
                assert!(
                    segments >= 3 && replays > 0,
                    "左右页交替时逐页续排：{segments} 段，{replays} 次摘要"
                );
            }
        }
        assert!(windowed > 0);
    }

    /// 渲染并取出各页与显示列表（不比对整份重排）。
    fn paged(html: &str) -> crate::paged::PagedOutput {
        render_html_paged(html, &corpus_dir(), &options(), &PageOptions::default())
            .expect("分页渲染成功")
    }

    /// 约 300 页、左右页页边距不同：每张页都按自己的页面区域排版，第 256 页之后也不例外
    /// （旧实现分段满 256 次后静默沿用末段视口，其后的页宽错）。按错误宽度排版的段落片段
    /// 与所在页的页面区域差 36px（左右页面区域的宽度差）。
    #[test]
    fn every_page_of_a_long_alternating_document_uses_its_own_inline_size() {
        // 矮页让页数多而内容少：页面区域只容约 4 行。
        let html = doc(
            &format!("@page {{ size: 360px 150px; }} {ALTERNATE}"),
            &chapter(1000),
        );
        STATS.with(|s| s.set((0, 0, 0)));
        let out = paged(&html);
        let (segments, replays, _) = STATS.with(|s| s.get());
        assert!(out.pages.len() >= 290, "页数 {}", out.pages.len());
        // L1 里各段落的逐页片段（胶片带坐标）。
        fn paragraphs(node: &fl_tree::BoxNode, acc: &mut Vec<fl_tree::Rect>) {
            if node.tag == "p" {
                acc.extend(node.fragment_rects().iter().cloned());
            }
            for child in &node.children {
                paragraphs(child, acc);
            }
        }
        let mut parts: Vec<fl_tree::Rect> = Vec::new();
        paragraphs(&out.output.layout_dump.root, &mut parts);
        let widths: BTreeSet<u64> = out
            .pages
            .iter()
            .map(|p| p.page_area.width.to_bits())
            .collect();
        assert_eq!(widths.len(), 2, "左右页的页面区域宽度不同");
        // 每张页上的段落片段都按本页页面区域的宽度排版，左缘对齐页面区域。
        let mut seen = vec![false; out.pages.len()];
        for r in &parts {
            if r.width <= 0. {
                continue;
            }
            let mid = r.x + r.width / 2.;
            let page = out
                .pages
                .iter()
                .find(|p| p.page_box.x <= mid && mid < p.page_box.x + p.page_box.width)
                .unwrap_or_else(|| panic!("段落片段 {r:?} 不在任何页上"));
            let area = page.page_area;
            assert!(
                (r.x - area.x).abs() < 0.01 && (r.width - area.width).abs() < 0.01,
                "第 {} 页（{:?}）的段落片段 {r:?} 与页面区域 {area:?} 不符",
                page.index,
                page.side
            );
            seen[page.index] = true;
        }
        let checked = seen.iter().filter(|&&s| s).count();
        assert!(checked + 1 >= out.pages.len(), "有文字的页 {checked} 张");
        // 左右页交替：首页之后每页都开一段续排，且后续段按摘要推进。
        assert!(segments + 1 >= out.pages.len() - 1, "续排 {segments} 段");
        assert!(replays > 0);
    }

    /// 全部对照语料与回归语料按左右页宽度交替分页：续排与整份重排逐字节相同。
    /// 用法：`cargo test --release -p fl_engine --lib page_reflow -- --ignored --nocapture`。
    #[test]
    #[ignore]
    fn resumed_pages_match_a_full_relayout_on_every_corpus_document() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files: Vec<PathBuf> = Vec::new();
        let mut stack = vec![root.join("conformance/corpus"), corpus_dir()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "html") {
                    files.push(path);
                }
            }
        }
        files.sort();
        let style = "<style>@page { size: 360px 480px; margin: 20px; } @page :left { margin-left: 56px; } @page :right { margin-right: 32px; }</style>";
        let (mut total, mut engaged) = (0, 0);
        let mut failures = Vec::new();
        for path in &files {
            let Ok(html) = std::fs::read_to_string(path) else {
                continue;
            };
            let html = match html.find("<head>") {
                Some(i) => format!("{}{style}{}", &html[..i + 6], &html[i + 6..]),
                None => format!("{style}{html}"),
            };
            let base = path.parent().expect("文件在目录里");
            let name = path.display().to_string();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                assert_same(&name, &html, base)
            }));
            total += 1;
            match result {
                Ok((segments, replays, extends)) => {
                    if segments > 0 {
                        engaged += 1;
                    }
                    println!("SAME {name} segments={segments} replays={replays} extends={extends}");
                }
                Err(e) => {
                    let msg = e
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    println!(
                        "DIFF {name}: {}",
                        msg.chars().take(1200).collect::<String>()
                    );
                    failures.push(name);
                }
            }
        }
        println!(
            "文档 {total} 份，开窗续排 {engaged} 份，不同 {} 份",
            failures.len()
        );
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
