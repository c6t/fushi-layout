//! 按 Blink 的片段生成机制产出 `getClientRects()` 的逐段矩形（fl-tree/2 `fragments`）。
//!
//! 对应的 Blink 机制：
//! - **行内盒是否被剔除**（culled）：`LayoutInline::ComputeInitialShouldCreateBoxFragment`
//!   加上 `InlineItemsBuilder` 的追加条件（子盒有外边距、非基线对齐、文字度量不同，
//!   直接包含原子行内盒或块，盒内只有空项）。生成盒片段的行内盒每行、每个视觉连续段
//!   各有一个盒片段；被剔除的行内盒没有自己的片段，`InlineCursor::MoveToIncludingCulledInline`
//!   依 DOM 顺序逐个列出后代的片段项（文本片段项、未被剔除的子盒片段、原子盒与块）。
//! - **双向重排切段**：`InlineLayoutStateStack::UpdateBoxDataFragmentRange` 在重排后的视觉
//!   顺序里找同一盒的连续项，连续的合成一段，被别的项隔开就再建一段。
//!   文本片段项在双向层级变化处同样断开。
//! - **行尾只剩折叠空白**：起始标签落在本行而内容全被行尾折叠的行内盒，若生成盒片段，
//!   本行仍有一个只含起始侧边框与内边距的片段（宽度可能为零）。
//! - **块包在行内**：块所在的匿名块占一行，是包含它的行内盒的一个片段，行内尺寸为整个
//!   可用宽度，块向尺寸为该匿名块。
//! - **变换**：`LayoutInline::QuadsForSelfInternal` 把每段矩形单独映射成 quad，
//!   `getClientRects()` 取每个 quad 的包围盒，不先合并再映射。

use super::{
    record_inline_bound, union_rect, Direction, Display, FlowEntry, InlineEdge, InlineItem,
    InlinePayload, LayoutContext, LineGeom, NodeId, NodeKind, Rect, WhiteSpace,
};
use crate::text::snap_layout_unit;
use std::collections::{BTreeMap, BTreeSet};

/// 空片段不扩张总框。全部退化时保留第一段起点。
pub(super) fn client_bounds(parts: &[Rect]) -> Rect {
    let mut visible = parts.iter().filter(|r| r.width > 0. && r.height > 0.);
    let Some(&first) = visible.next() else {
        return parts.first().copied().unwrap_or_default();
    };
    let (mut x, mut y) = (first.x, first.y);
    let (mut right, mut bottom) = (x + first.width, y + first.height);
    for r in visible {
        x = x.min(r.x);
        y = y.min(r.y);
        right = right.max(r.x + r.width);
        bottom = bottom.max(r.y + r.height);
    }
    Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    }
}

/// 行内的一个文本片段项：`(文本节点, 所在双向段, 最后所在槽, 组成该项的字素簇矩形下标)`。
type LineTextItem = (NodeId, usize, usize, Vec<(usize, usize)>);

/// 文本节点的一个片段项。
#[derive(Debug, Clone)]
pub(super) enum TextItem {
    /// 文本片段项：组成它的字素簇矩形下标 `(簇, 第几个矩形)`。
    Clusters(Vec<(usize, usize)>),
    /// 省略号片段项：Blink `LineTruncator::PlaceEllipsisNextTo` 把省略号片段挂在被截断
    /// （或紧邻省略号）的文字子项的布局对象上，以该子项的一个字素簇矩形为锚点。
    Ellipsis(LineAnchor),
}

/// 一行（竖排为一列）里按视觉顺序收集的盒片段与文本片段项。
#[derive(Default)]
pub(super) struct LineFragments {
    /// 当前视觉槽的序号（每个整形段、原子盒、`<br>` 各占一槽）。
    slot: usize,
    /// 当前槽所在的双向段序号；文本片段项不跨双向层级合并。
    run: usize,
    /// 视觉上仍与上一槽连续、可继续并入最后一段的行内盒。
    open: BTreeSet<NodeId>,
    /// 每个行内盒在本行的盒片段，按视觉顺序。
    pub(super) boxes: BTreeMap<NodeId, Vec<Rect>>,
    /// 本行的文本片段项，按视觉顺序。
    texts: Vec<LineTextItem>,
}

impl LineFragments {
    /// 进入下一个视觉槽。`chain` 是该槽从最内层到容器前一层的行内盒链；
    /// 不在链上的盒在视觉顺序里被隔断，之后再出现时另起一段（Blink 的 bidi 切段）。
    pub(super) fn enter_slot(&mut self, chain: &[NodeId], starts_run: bool) {
        self.slot += 1;
        if starts_run {
            self.run += 1;
        }
        self.open.retain(|elem| chain.contains(elem));
    }

    /// 记录行内盒在当前槽的矩形：仍连续则并入最后一段，否则新建一段。
    pub(super) fn record_box(&mut self, elem: NodeId, rect: Rect) {
        let parts = self.boxes.entry(elem).or_default();
        match parts.last_mut() {
            Some(last) if self.open.contains(&elem) => *last = union_rect(*last, rect),
            _ => parts.push(rect),
        }
        self.open.insert(elem);
    }

    /// 记录文本节点在当前槽写入的一个字素簇矩形。同一文本节点、同一双向段、
    /// 相邻槽（字体回退切开的整形段）属于同一个文本片段项。
    pub(super) fn record_text(&mut self, node: NodeId, cluster: usize, rect_idx: usize) {
        let (slot, run) = (self.slot, self.run);
        match self.texts.last_mut() {
            Some((n, r, last_slot, ids)) if *n == node && *r == run && *last_slot + 1 >= slot => {
                *last_slot = slot;
                ids.push((cluster, rect_idx));
            }
            _ => self
                .texts
                .push((node, run, slot, vec![(cluster, rect_idx)])),
        }
    }
}

/// 块包在行内时，匿名块中一行的行内盒片段。几何以行内某个项为锚点保存相对偏移，
/// 之后的平移、分栏都作用在锚点上，取用时再还原，不必让每条平移路径额外认识它。
#[derive(Debug, Clone, Copy)]
pub(super) struct LineAnchor {
    anchor: Anchor,
    dx: f64,
    dy: f64,
    width: f64,
    height: f64,
}

#[derive(Debug, Clone, Copy)]
enum Anchor {
    /// 文本节点第 `cluster` 个字素簇的第 `rect_idx` 个矩形。
    Cluster(NodeId, usize, usize),
    /// 原子行内盒的边框盒。
    Box(NodeId),
}

impl LayoutContext<'_> {
    /// Blink 的行内盒是否生成自己的盒片段（不被剔除）。
    pub(super) fn creates_box_fragment(&self, id: NodeId) -> bool {
        let style = self.style(id);
        // `ComputeInitialShouldCreateBoxFragment`：盒装饰背景（背景、边框、阴影、外观）、
        // 内边距、外边距，以及自绘层（定位、透明度、滤镜）都需要自己的片段。
        let decorated = style.background_color[3] > 0
            || style.backgrounds.is_some()
            || style.border_width.iter().any(|&w| w > 0.)
            || !style.shadows.is_empty()
            || style.button.is_some();
        let spaced = style.padding.iter().any(|&p| p != 0.)
            || style.margin.iter().any(|&m| m != 0.)
            || style.margin_auto.iter().any(|&a| a);
        let layered = style.position != crate::style::Position::Static
            || style.opacity < 1.
            || !style.color_filters.is_empty();
        // `CanBeHitTestTargetPseudoNodeStyle`：::before / ::after 总生成自己的盒片段。
        let hit_test_pseudo = matches!(self.dom.tag_name(id), Some("::before" | "::after"));
        if decorated || spaced || layered || hit_test_pseudo {
            return true;
        }
        // `InlineItemsBuilder`：子盒打开时按 `ShouldCreateBoxFragmentForChild` 取消父盒剔除；
        // 原子行内盒与块包在行内令直接父盒保留片段；`ExitInline` 时盒内只有空项也保留。
        let metrics = self.box_extent(style);
        let mut has_content = false;
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Text(text) => {
                    let collapsible = matches!(
                        style.white_space,
                        WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
                    );
                    let only_space = text.chars().all(|c| {
                        matches!(c, ' ' | '\t' | '\x0C')
                            || (style.white_space != WhiteSpace::PreLine
                                && matches!(c, '\n' | '\r'))
                    });
                    if !(collapsible && only_space) {
                        has_content = true;
                    }
                }
                NodeKind::Element { .. } => {
                    let cs = self.style(child);
                    // 浮动、绝对定位与 display:none 是空项，不算内容。
                    if cs.display == Display::None
                        || cs.float != crate::style::FloatSide::None
                        || self.is_out_of_flow(child)
                    {
                        continue;
                    }
                    has_content = true;
                    let tag = self.dom.tag_name(child);
                    if tag == Some("br") {
                        continue;
                    }
                    // `<rt>` 也是行内盒（Blink 的 ruby-text 在 `EnterInline` 里同样按
                    // `ShouldCreateBoxFragmentForChild` 比较度量）：注音字号与 ruby 不同时
                    // ruby 生成盒片段，相同时 ruby 被剔除。
                    if !matches!(
                        cs.display,
                        Display::Inline | Display::Ruby | Display::RubyText
                    ) || crate::images::is_replaced(tag)
                    {
                        return true;
                    }
                    let child_metrics = self.box_extent(cs);
                    if cs.margin.iter().any(|&m| m != 0.)
                        || cs.baseline_shift != 0.
                        || cs.align_middle
                        || cs.align_top
                        || cs.align_bottom
                        || cs.align_text_bottom
                        || child_metrics.ascent != metrics.ascent
                        || child_metrics.descent != metrics.descent
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        !has_content
    }

    /// 行内盒从 `owner` 到容器前一层的祖先链（含 `owner` 自身）。
    pub(super) fn inline_chain(&self, mut owner: NodeId, container: NodeId) -> Vec<NodeId> {
        let mut chain = Vec::new();
        while owner != container {
            if self.style(owner).display != Display::Contents {
                chain.push(owner);
            }
            let Some(parent) = self.box_parent(owner) else {
                break;
            };
            owner = parent;
        }
        chain
    }

    /// 与 `record_inline_ancestors` 相同的祖先矩形，同时写入整行并集与视觉分段。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_line_ancestors(
        &self,
        bounds: &mut BTreeMap<NodeId, Rect>,
        frags: &mut LineFragments,
        owner: NodeId,
        container: NodeId,
        xs: [f64; 2],
        geom: LineGeom,
        edges: &[InlineEdge],
    ) {
        let mut scratch = BTreeMap::new();
        self.record_inline_ancestors(&mut scratch, owner, container, xs, geom, edges);
        for (elem, rect) in scratch {
            record_inline_bound(bounds, elem, rect);
            frags.record_box(elem, rect);
        }
    }

    /// 行尾被折叠的空白里打开的行内盒：生成盒片段时在本行行尾留下起始边片段。
    /// `trimmed` 是本行被裁掉的行尾空白项在 `items` 里的区间（逻辑顺序），`line_edges` 为本行
    /// 内容的左右端。
    ///
    /// Blink 的起始标签是独立的行内项（`kOpenTag`），落在哪一行就在哪一行生成盒片段，与盒有没有
    /// 起始侧的边框、内边距或外边距无关；`InlineEdge` 只记非零宽的盒边，所以这里按项的行内盒链
    /// 判定：某盒在前一项的链上没有、在本项的链上出现，它的起始标签就落在本项之前。
    /// 同一位置打开的多个盒按起始标签的顺序（由外到内）排列。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_trailing_open_edges(
        &self,
        items: &[InlineItem],
        trimmed: std::ops::Range<usize>,
        container: NodeId,
        direction: Direction,
        line_edges: (f64, f64),
        geom: LineGeom,
        frags: &mut LineFragments,
    ) {
        // 项所在的行内盒链，由外到内。
        let boxes_of = |idx: usize| -> Vec<NodeId> {
            let mut chain = self.inline_chain(items[idx].owner_elem, container);
            chain.retain(|&elem| self.style(elem).display == Display::Inline);
            chain.reverse();
            chain
        };
        // 结束标签也落在这段空白里的盒（下一项已不在盒内）。
        let after = items
            .get(trimmed.end)
            .map_or_else(Vec::new, |_| boxes_of(trimmed.end));
        let ltr = direction == Direction::Ltr;
        let mut pen = if ltr { line_edges.1 } else { line_edges.0 };
        let mut opened: Vec<NodeId> = Vec::new();
        for idx in trimmed {
            let before = if idx > 0 {
                boxes_of(idx - 1)
            } else {
                Vec::new()
            };
            for elem in boxes_of(idx) {
                if before.contains(&elem)
                    || frags.boxes.contains_key(&elem)
                    || !self.creates_box_fragment(elem)
                {
                    continue;
                }
                let style = self.style(elem);
                let start = if style.direction == Direction::Ltr {
                    3
                } else {
                    1
                };
                // 同一段空白里也闭合时，结束侧边框与内边距一并计入。
                let end = 4 - start;
                let mut width = style.padding[start] + style.border_width[start];
                if !after.contains(&elem) {
                    width += style.padding[end] + style.border_width[end];
                }
                let margin = style.margin[start];
                let x = if ltr {
                    pen + margin
                } else {
                    pen - margin - width
                };
                pen = if ltr { x + width } else { x };
                let m = self.resolve_font_metrics(style);
                let top = style.padding[0] + style.border_width[0];
                let bottom = style.padding[2] + style.border_width[2];
                let rect = Rect {
                    x: snap_layout_unit(x),
                    y: snap_layout_unit(
                        geom.baseline
                            - self.inline_shift(elem, container, Some(geom))
                            - m.ascent
                            - top,
                    ),
                    width: snap_layout_unit(width),
                    height: snap_layout_unit(m.ascent + m.descent + top + bottom),
                };
                // 外层盒的起始边片段包住随后打开的内层盒。
                for &outer in &opened {
                    if self
                        .inline_chain(elem, outer)
                        .last()
                        .is_some_and(|&top| self.dom.node(top).parent == Some(outer))
                    {
                        if let Some(last) = frags.boxes.get_mut(&outer).and_then(|p| p.last_mut()) {
                            *last = union_rect(*last, rect);
                        }
                    }
                }
                frags.boxes.entry(elem).or_default().push(rect);
                opened.push(elem);
            }
        }
    }

    /// 一行排完后，把本行的文本片段项按视觉顺序追加到各文本节点。
    pub(super) fn flush_line_texts(&mut self, frags: &mut LineFragments) {
        for (node, _, _, ids) in frags.texts.drain(..) {
            self.text_items
                .entry(node)
                .or_default()
                .push(TextItem::Clusters(ids));
        }
    }

    /// 行内格式化上下文开始排版时清掉其文本节点上一轮的文本片段项（含 ruby 基文与注音）。
    pub(super) fn reset_text_items(&mut self, items: &[InlineItem]) {
        let mut nodes = BTreeSet::new();
        super::collect_item_text_nodes(items, &mut nodes);
        for node in nodes {
            self.text_items.remove(&node);
        }
    }

    /// 各文本项所在字素簇当前的矩形数，供 [`Self::record_texts_since`] 找出本行新写入的矩形。
    /// 顺序与 [`flat_text_items`] 一致。
    pub(super) fn cluster_rect_counts(&self, items: &[InlineItem]) -> Vec<usize> {
        let mut flat = Vec::new();
        flat_text_items(items, &mut flat);
        flat.iter()
            .map(|item| match item.map(|it| &it.payload) {
                Some(InlinePayload::Text {
                    text_node_id,
                    cluster_idx,
                    ..
                }) => self
                    .text_clusters
                    .get(text_node_id)
                    .and_then(|tc| tc.rects.get(*cluster_idx))
                    .map_or(0, Vec::len),
                _ => 0,
            })
            .collect()
    }

    /// 不经过 [`LineFragments`] 的排布路径（竖排列、含 Ruby 的横排行）：一行 / 一列里同一
    /// 文本节点连续的项合成一个文本片段项，取本行新写入的那个矩形。Ruby 柱的基文与注音
    /// 各自是独立的文本片段项（Blink 在柱内另排基文行与注音行），按 DOM 顺序先基文后注音。
    pub(super) fn record_texts_since(&mut self, items: &[InlineItem], before: &[usize]) {
        let mut flat = Vec::new();
        flat_text_items(items, &mut flat);
        let mut current: Option<(NodeId, Vec<(usize, usize)>)> = None;
        let mut done: Vec<(NodeId, Vec<(usize, usize)>)> = Vec::new();
        let runs = self.caret_runs.borrow();
        for (item, &count) in flat.iter().zip(before) {
            let Some(InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            }) = item.map(|it| &it.payload)
            else {
                // 原子盒、ruby 柱边界等非文本项隔断文本片段项。
                done.extend(current.take());
                continue;
            };
            let (text_node_id, cluster_idx) = (*text_node_id, *cluster_idx);
            let now = self
                .text_clusters
                .get(&text_node_id)
                .and_then(|tc| tc.rects.get(cluster_idx))
                .map_or(0, Vec::len);
            if now <= count {
                continue;
            }
            let id = (cluster_idx, count);
            match current.as_mut() {
                // 一个源节点可跨越多个视觉段。跨段合并会把中间其他节点的
                // 可见文字纳入该节点的命中区域。
                Some((node, ids))
                    if *node == text_node_id
                        && !runs.starts.contains(&(text_node_id, cluster_idx)) =>
                {
                    ids.push(id)
                }
                _ => {
                    done.extend(current.take());
                    current = Some((text_node_id, vec![id]));
                }
            }
        }
        done.extend(current);
        for (node, ids) in done {
            self.text_items
                .entry(node)
                .or_default()
                .push(TextItem::Clusters(ids));
        }
    }

    /// 文本节点的文本片段项矩形（按片段顺序）。没有记录时返回 `None`。
    fn text_item_rects(&self, node: NodeId) -> Option<Vec<Rect>> {
        let items = self.text_items.get(&node)?;
        let tc = self.text_clusters.get(&node)?;
        Some(
            items
                .iter()
                .filter_map(|item| match item {
                    TextItem::Clusters(ids) => ids
                        .iter()
                        .filter_map(|&(c, i)| tc.rects.get(c)?.get(i).copied())
                        .reduce(union_rect),
                    TextItem::Ellipsis(anchor) => self.resolve_anchor(anchor),
                })
                .collect(),
        )
    }

    /// 文本节点的省略号片段项矩形。
    fn text_ellipsis_rects(&self, node: NodeId) -> Vec<Rect> {
        self.text_items.get(&node).map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter_map(|item| match item {
                    TextItem::Ellipsis(anchor) => self.resolve_anchor(anchor),
                    TextItem::Clusters(_) => None,
                })
                .collect()
        })
    }

    /// 被剔除的行内盒：依 DOM 顺序逐个列出后代片段项。遇到未被剔除的子盒取其盒片段，
    /// 不再深入；被剔除的子盒继续展开。返回 `false` 表示有文本缺少片段项记录。
    ///
    /// `ellipses` 另收集其中的省略号片段项矩形（它们也计入 `getBoundingClientRect()`）。
    fn collect_culled_rects(
        &self,
        id: NodeId,
        out: &mut Vec<Rect>,
        ellipses: &mut Vec<Rect>,
    ) -> bool {
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        for child in children {
            match &self.dom.node(child).kind {
                NodeKind::Text(_) => match self.text_item_rects(child) {
                    Some(rects) => {
                        out.extend(rects);
                        ellipses.extend(self.text_ellipsis_rects(child));
                    }
                    None => {
                        // 整个文本节点被折叠时没有片段项；还有非零宽矩形却没记录则无法还原。
                        let laid_out = self.text_clusters.get(&child).is_some_and(|tc| {
                            tc.rects
                                .iter()
                                .flatten()
                                .any(|r| r.width > 0. || r.height > 0.)
                        });
                        if laid_out && self.participates_in_flow(child) {
                            return false;
                        }
                    }
                },
                NodeKind::Element { .. } => {
                    if !self.participates_in_flow(child) && self.dom.tag_name(child) != Some("br") {
                        continue;
                    }
                    let cs = self.style(child);
                    // ruby 与 `<rt>` 也是可剔除的行内盒：`CulledInlineTraversal` 遇到被剔除的
                    // ruby 时继续深入，依 DOM 顺序列出基文项与注音（被剔除的 `<rt>` 再列其文本项）。
                    let plain_inline = matches!(
                        cs.display,
                        Display::Inline | Display::Ruby | Display::RubyText
                    ) && !crate::images::is_replaced(self.dom.tag_name(child))
                        && self.dom.tag_name(child) != Some("br");
                    if plain_inline && !self.creates_box_fragment(child) {
                        if !self.collect_culled_rects(child, out, ellipses) {
                            return false;
                        }
                    } else if let Some(parts) =
                        self.tracks.fragments.get(&child).filter(|_| plain_inline)
                    {
                        out.extend(parts.iter().copied());
                    } else if let Some(&rect) = self.box_rects.get(&child) {
                        out.push(rect);
                    }
                }
                _ => {}
            }
        }
        true
    }

    /// SVG 内容元素不是 CSS 行内盒：Blink 的 `LayoutSVGModelObject::AbsoluteQuads`
    /// 只给出一个包围盒 quad，`getClientRects()` 恒为一段。
    fn in_svg_subtree(&self, id: NodeId) -> bool {
        let mut cur = self.dom.node(id).parent;
        while let Some(p) = cur {
            if self.dom.tag_name(p) == Some("svg") {
                return true;
            }
            cur = self.dom.node(p).parent;
        }
        false
    }

    /// 弹性 / 网格项目在样式表里仍记 `display: inline`，但按 CSS Display 3 §2.7 已块化，
    /// 是块盒而不是行内盒，`getClientRects()` 只有一段边框盒。
    fn is_flex_or_grid_item(&self, id: NodeId) -> bool {
        self.dom.node(id).parent.is_some_and(|parent| {
            self.styles.get(&parent).is_some_and(|ps| {
                ps.grid.active || matches!(ps.display, Display::Flex | Display::InlineFlex)
            })
        })
    }

    /// 排版、分栏、定位与变换全部结束后，被剔除的行内盒改用后代片段项作为逐段矩形。
    /// 文本片段项只存字素簇矩形下标，这里取到的是最终几何。
    pub(super) fn resolve_culled_inline_fragments(&mut self) {
        let culled: Vec<NodeId> = self
            .styles
            .iter()
            .filter(|&(&id, style)| {
                // 被剔除的 ruby 自身的 `getClientRects()` 只取基文（各行的柱基文范围），
                // 不列注音，沿用排版时的逐行片段；被剔除的 `<rt>` 与普通行内盒一样列后代片段项。
                matches!(style.display, Display::Inline | Display::RubyText)
                    && self.box_rects.contains_key(&id)
                    && matches!(self.dom.node(id).kind, NodeKind::Element { .. })
                    && !crate::images::is_replaced(self.dom.tag_name(id))
                    && self.dom.tag_name(id) != Some("br")
            })
            .map(|(&id, _)| id)
            .filter(|&id| {
                !self.in_svg_subtree(id)
                    && !self.is_flex_or_grid_item(id)
                    && !self.creates_box_fragment(id)
            })
            .collect();
        for id in culled {
            let mut parts = Vec::new();
            let mut ellipses = Vec::new();
            if !self.collect_culled_rects(id, &mut parts, &mut ellipses) || parts.is_empty() {
                continue;
            }
            // `getBoundingClientRect()` 是各片段的并集，省略号片段可能越出文字片段。
            if let Some(bounds) = self.box_rects.get_mut(&id) {
                for r in ellipses {
                    *bounds = union_rect(*bounds, r);
                }
            }
            if parts.len() > 1 {
                self.tracks.fragments.insert(id, parts);
            } else {
                self.tracks.fragments.remove(&id);
            }
        }
    }

    /// 在文本节点上追加一个文本片段项（省略号截断插入的截断副本）。
    pub(super) fn push_text_item(&mut self, node: NodeId, ids: Vec<(usize, usize)>) {
        self.text_items
            .entry(node)
            .or_default()
            .push(TextItem::Clusters(ids));
    }

    /// 在文本节点上追加省略号片段项：`rect` 为省略号矩形，锚定在第 `cluster` 个字素簇的
    /// 第 `rect_idx` 个矩形上，之后的平移与变换随锚点生效。
    pub(super) fn push_ellipsis_item(
        &mut self,
        node: NodeId,
        cluster: usize,
        rect_idx: usize,
        rect: Rect,
    ) {
        let Some(at) = self
            .text_clusters
            .get(&node)
            .and_then(|tc| tc.rects.get(cluster)?.get(rect_idx).copied())
        else {
            return;
        };
        self.text_items
            .entry(node)
            .or_default()
            .push(TextItem::Ellipsis(LineAnchor {
                anchor: Anchor::Cluster(node, cluster, rect_idx),
                dx: rect.x - at.x,
                dy: rect.y - at.y,
                width: rect.width,
                height: rect.height,
            }));
    }

    /// 匿名块里的一行：保存包含块（块包在行内的行内盒）在该行的片段，以行内首个项为锚点。
    pub(super) fn anchor_line(&self, line_items: &[InlineItem], rect: Rect) -> Option<LineAnchor> {
        let (anchor, at) = line_items.iter().find_map(|item| match item.payload {
            InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } => {
                let rects = self
                    .text_clusters
                    .get(&text_node_id)?
                    .rects
                    .get(cluster_idx)?;
                let at = *rects.last()?;
                Some((
                    Anchor::Cluster(text_node_id, cluster_idx, rects.len() - 1),
                    at,
                ))
            }
            InlinePayload::Atomic { elem_id } => {
                Some((Anchor::Box(elem_id), *self.box_rects.get(&elem_id)?))
            }
            _ => None,
        })?;
        Some(LineAnchor {
            anchor,
            dx: rect.x - at.x,
            dy: rect.y - at.y,
            width: rect.width,
            height: rect.height,
        })
    }

    fn resolve_anchor(&self, line: &LineAnchor) -> Option<Rect> {
        let at = match line.anchor {
            Anchor::Cluster(node, c, i) => *self.text_clusters.get(&node)?.rects.get(c)?.get(i)?,
            Anchor::Box(elem) => *self.box_rects.get(&elem)?,
        };
        Some(Rect {
            x: at.x + line.dx,
            y: at.y + line.dy,
            width: line.width,
            height: line.height,
        })
    }

    /// 被流内块中断的多层行内盒，按后代到祖先的顺序恢复片段。
    pub(super) fn resolve_interrupted_inline(&mut self, id: NodeId, x: f64, width: f64) {
        let mut parts = Vec::new();
        let mut block = false;
        let mut slots = BTreeSet::new();
        for &child in &self.dom.node(id).children {
            if !self.participates_in_flow(child) {
                continue;
            }
            if let Some(text) = self.text_item_rects(child) {
                parts.extend(text);
                block = false;
            } else if let Some(&rect) = self.box_rects.get(&child) {
                if self.is_block_box(child) {
                    let rect = Rect { x, width, ..rect };
                    if parts.is_empty() {
                        parts.push(Rect {
                            x,
                            y: rect.y,
                            ..Rect::default()
                        });
                    }
                    if let Some(last) = parts.last_mut().filter(|_| block) {
                        *last = union_rect(*last, rect);
                    } else {
                        slots.insert(parts.len());
                        parts.push(rect);
                    }
                    block = true;
                } else {
                    if let Some(child_parts) = self.tracks.fragments.get(&child) {
                        if let Some(nested) = self.tracks.block_slots.get(&child) {
                            slots.extend(nested.iter().map(|i| parts.len() + i));
                        }
                        parts.extend(child_parts);
                    } else {
                        parts.push(rect);
                    }
                    block = false;
                }
            }
        }
        if block {
            if let Some(last) = parts.last() {
                parts.push(Rect {
                    x,
                    y: last.y + last.height,
                    ..Rect::default()
                });
            }
        }
        self.tracks.block_slots.insert(id, slots);
        self.box_rects.insert(id, client_bounds(&parts));
        if parts.len() > 1 {
            self.tracks.fragments.insert(id, parts);
        } else {
            self.tracks.fragments.remove(&id);
        }
    }

    /// 块包在行内的行内盒 `id`：按流顺序列出各匿名块里的行片段，以及块所在的那一行。
    /// 相邻的块落在同一个匿名块里，只算一段，行内尺寸取该行内盒所在行的整个可用宽度。
    pub(super) fn block_in_inline_parts(
        &self,
        id: NodeId,
        own: Rect,
    ) -> (Vec<Rect>, BTreeSet<usize>) {
        let mut slots = BTreeSet::new();
        let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
        let mut parts: Vec<Rect> = Vec::new();
        let mut previous_block = false;
        for entry in self.flow_entries(&children) {
            match entry {
                FlowEntry::Anonymous(nodes) => {
                    let Some(lines) = nodes.first().and_then(|n| self.split_lines.get(n)) else {
                        continue;
                    };
                    for line in lines {
                        if let Some(rect) = self.resolve_anchor(line) {
                            parts.push(rect);
                            previous_block = false;
                        }
                    }
                }
                FlowEntry::Block(child) => {
                    let style = self.style(child);
                    if style.float != crate::style::FloatSide::None
                        || !self.participates_in_flow(child)
                    {
                        continue;
                    }
                    let Some(&block) = self.box_rects.get(&child) else {
                        continue;
                    };
                    let rect = Rect {
                        x: own.x,
                        width: own.width,
                        ..block
                    };
                    // 行内盒以块开头：起始标签仍落在块之前的一个空行里（Blink 在块前后总有
                    // 一行），空行没有行高，盒片段是块起点处的零尺寸矩形。
                    if parts.is_empty() {
                        parts.push(Rect {
                            width: 0.,
                            height: 0.,
                            ..rect
                        });
                    }
                    match parts.last_mut() {
                        Some(last) if previous_block => *last = union_rect(*last, rect),
                        _ => {
                            slots.insert(parts.len());
                            parts.push(rect);
                        }
                    }
                    previous_block = true;
                }
            }
        }
        // 以块结尾：结束标签落在块之后的空行里，同样是零尺寸片段。
        if previous_block {
            if let Some(&last) = parts.last() {
                parts.push(Rect {
                    x: own.x,
                    y: last.y + last.height,
                    width: 0.,
                    height: 0.,
                });
            }
        }
        (parts, slots)
    }

    /// CSSOM View 的总框取映射后的片段并集。旋转前先合并会把行间空白也投影到总框。
    /// 这里保留浮点精度，不能用布局阶段会吸附到 1/64 px 的 union_rect。
    pub(super) fn map_client_box(&mut self, id: NodeId, map: impl Fn(Rect) -> Option<Rect>) {
        let Some(parts) = self.tracks.fragments.get_mut(&id).filter(|v| !v.is_empty()) else {
            if let Some(rect) = self.box_rects.get_mut(&id) {
                *rect = map(*rect).unwrap_or_default();
            }
            return;
        };
        for part in parts.iter_mut() {
            *part = map(*part).unwrap_or_default();
        }
        if let Some(rect) = self.box_rects.get_mut(&id) {
            *rect = client_bounds(parts);
        }
    }

    /// 旋转（或含旋转的变换序列）作用于不能独立绘制的盒：子树几何逐段映射，
    /// 每个矩形取变换后的包围盒，与 `getClientRects()` / `getBoundingClientRect()` 一致。
    pub(super) fn map_subtree_geometry(
        &mut self,
        root: NodeId,
        map: &dyn Fn(Rect) -> Option<Rect>,
    ) {
        let display = self.style(root).display;
        if display == Display::None {
            return;
        }
        if display != Display::Contents {
            self.map_client_box(root, map);
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.map_subtree_geometry(c, map),
                NodeKind::Text(_) => {
                    if let Some(tc) = self.text_clusters.get_mut(&c) {
                        for r in tc.rects.iter_mut().flatten() {
                            if let Some(mapped) = map(*r) {
                                *r = mapped;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// 把行内项展开成文本片段项的扫描序列：ruby 柱展开为「基文项、隔断、主注音项、隔断、副注音项、隔断」，
/// 纵中横单元与其他非文本项记为隔断（`None`）。
fn flat_text_items<'a>(items: &'a [InlineItem], out: &mut Vec<Option<&'a InlineItem>>) {
    for item in items {
        match &item.payload {
            InlinePayload::Text { .. } => out.push(Some(item)),
            InlinePayload::RubyColumn {
                base_items,
                rt_items,
                rtc_items,
                ..
            } => {
                out.push(None);
                flat_text_items(base_items, out);
                out.push(None);
                flat_text_items(rt_items, out);
                out.push(None);
                flat_text_items(rtc_items, out);
                out.push(None);
            }
            _ => out.push(None),
        }
    }
}
