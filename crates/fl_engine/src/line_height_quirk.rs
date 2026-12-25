//! 行高计算 quirk（Quirks Mode Standard §3.3 “The line height calculation quirk”）。
//!
//! Blink 对照：`LogicalLineBuilder` 的 `quirks_mode_` 分支与
//! `InlineLayoutStateStack::OnBeginPlaceItems` 的 `LineHeightMode::kQuirk`。只在
//! `Document::InLineHeightQuirksMode()`（quirks 与 limited-quirks）下生效：
//!
//! - 根行盒不预先放支柱（strut）。行里放了根盒直属的文字（`EnsureTextMetrics`）、
//!   控制项（`<br>`，且所在盒尚无度量时）、列表标记，或行样式是 `display: list-item`
//!   时才计入根盒的字体度量；
//! - 行内盒的开 / 闭标签是 `IsEmptyItem`（行内方向没有边框与内边距；quirks 下外边距
//!   不算，见 `IsInlineBoxStartEmpty`）时不计入自身支柱，只有放入文字时才计入；
//!   非空的开 / 闭标签落在本行时补上；
//! - 整行都没有度量（`metrics.IsEmpty()`）时按 `FontHeight()`（上下均为 0）处理。
//!
//! 结果：只含 `<img>` 等原子盒的行，行高就是原子盒自身高度，图片下方没有基线以下的空隙。
//!
//! 标准模式下 [`LineStruts`] 退化为原来的「每个祖先行内盒与根盒都放支柱」。

use std::collections::BTreeSet;

use super::{InlineItem, InlinePayload, LayoutContext, VExtent};
use crate::dom::NodeId;
use crate::style::{ComputedStyle, Display};

/// Blink `FontHeight::Empty()`：尚无任何度量。与任何度量合并都取对方。
pub(super) const EMPTY_EXTENT: VExtent = VExtent {
    ascent: f64::NEG_INFINITY,
    descent: f64::NEG_INFINITY,
};

/// 行内某项向行盒提供度量的方式（对应 Blink 放置该项时调用的度量入口）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StrutSource {
    /// 文字（含 Ruby 基文、纵中横、连字符）：`EnsureTextMetrics` 计入所在最内层盒的支柱。
    Text,
    /// 控制项（`<br>`、保留的换行）：所在盒还没有度量时才计入其支柱（`PlaceControlItem`）。
    Control,
    /// 原子行内盒：自身度量另算，不为所在盒放支柱。
    Atomic,
}

/// 一行内支柱的计入状态。
pub(super) struct LineStruts<'l> {
    /// 是否处于行高 quirk（`InLineHeightQuirksMode()`）。
    quirk: bool,
    /// 本行的行内项（用于判断行内盒的非空开 / 闭标签是否落在本行）。
    items: &'l [InlineItem],
    /// 已计入支柱的盒（含根盒 `container`）。
    seen: BTreeSet<NodeId>,
    /// 已有度量的盒（Blink `InlineBoxState::HasMetrics`）。子盒的度量在闭标签处并入父盒，
    /// 所以放入内容时把它到根盒的整条祖先链都记为有度量。
    has_metrics: BTreeSet<NodeId>,
    /// 在本行有非空（行内方向有边框或内边距）盒边的盒；首次用到时扫一遍本行求出，
    /// 之后每次判定只查集合（原先每个项、每层祖先都重扫整行）。
    quirky_edges: Option<BTreeSet<NodeId>>,
}

impl<'l> LineStruts<'l> {
    pub(super) fn new(quirk: bool, items: &'l [InlineItem]) -> Self {
        Self {
            quirk,
            items,
            seen: BTreeSet::new(),
            has_metrics: BTreeSet::new(),
            quirky_edges: None,
        }
    }
}

impl LayoutContext<'_> {
    /// 行盒度量的初值：标准模式放根盒支柱（CSS 2.1 §10.8.1），quirk 下为空度量。
    pub(super) fn initial_line_extent(
        &self,
        struts: &mut LineStruts<'_>,
        container_id: NodeId,
        container_style: &ComputedStyle,
    ) -> VExtent {
        if !struts.quirk {
            struts.seen.insert(container_id);
            return self.box_extent(container_style);
        }
        // Blink `CreateLine`：quirks 下列表项的每一行都放根盒支柱。
        if container_style.display == Display::ListItem {
            struts.seen.insert(container_id);
            return self.box_extent(container_style);
        }
        EMPTY_EXTENT
    }

    /// 把行内项 `owner`（所在最内层盒）到根盒之间应计入的支柱并入行盒。
    pub(super) fn unite_item_struts(
        &self,
        struts: &mut LineStruts<'_>,
        owner: NodeId,
        container_id: NodeId,
        container_style: &ComputedStyle,
        source: StrutSource,
        ext: &mut VExtent,
    ) {
        if !struts.quirk {
            self.unite_inline_ancestors(owner, container_id, &mut struts.seen, ext);
            return;
        }
        // 非空的开 / 闭标签落在本行：`HandleOpenTag` 计入、`HandleCloseTag` 补上。
        let mut cur = Some(owner);
        while let Some(e) = cur {
            if e == container_id {
                break;
            }
            if !struts.seen.contains(&e) && self.quirky_edge_on_line(e, struts) {
                struts.seen.insert(e);
                ext.unite(self.shifted_strut(e, container_id));
            }
            cur = self.box_parent(e);
        }
        let ensure = match source {
            StrutSource::Text => true,
            StrutSource::Control => !struts.has_metrics.contains(&owner),
            StrutSource::Atomic => false,
        };
        if ensure && struts.seen.insert(owner) {
            ext.unite(if owner == container_id {
                self.box_extent(container_style)
            } else {
                self.shifted_strut(owner, container_id)
            });
        }
        self.mark_has_metrics(struts, owner, container_id);
    }

    /// 行内一项向行盒提供的支柱（`line_extent` 逐项调用）。返回 false 表示该项是 quirk 下的
    /// 空行内盒占位项（`IsEmptyItem`），不参与行高。
    pub(super) fn unite_line_item_struts(
        &self,
        struts: &mut LineStruts<'_>,
        it: &InlineItem,
        container_id: NodeId,
        container_style: &ComputedStyle,
        ext: &mut VExtent,
    ) -> bool {
        let source = match &it.payload {
            // Ruby 列的文字在 `<ruby>` 盒内，由下面的基文循环计入。
            InlinePayload::Atomic { .. } | InlinePayload::RubyColumn { .. } => StrutSource::Atomic,
            InlinePayload::ForcedBreak { .. } | InlinePayload::WordBreakOpportunity { .. } => {
                StrutSource::Control
            }
            _ => StrutSource::Text,
        };
        if let InlinePayload::Atomic { elem_id } = &it.payload {
            // quirk 下空行内盒（只有外边距）的占位项是 `IsEmptyItem`，不参与行高。
            if self.is_quirky_empty_inline(struts, *elem_id) {
                return false;
            }
        }
        if let InlinePayload::ListMarker { .. } = &it.payload {
            self.unite_root_strut(struts, container_id, container_style, ext);
        }
        self.unite_item_struts(
            struts,
            it.owner_elem,
            container_id,
            container_style,
            source,
            ext,
        );
        if let InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            ..
        } = &it.payload
        {
            // 基文中的大字号行内盒也参与本行高度。rt 使用独立的注音基线。
            for base in base_items {
                self.unite_item_struts(
                    struts,
                    base.owner_elem,
                    *ruby_elem,
                    self.style(*ruby_elem),
                    StrutSource::Text,
                    ext,
                );
            }
        }
        true
    }

    /// 行里第 `index` 项（`<br>` 等控制项）放置时，所在盒是否没有文字度量。
    ///
    /// Blink `LogicalLineBuilder::PlaceControlItem` 以所在盒的 `text_top` / `text_height` 作为
    /// 控制项片段的块偏移与高度；quirk 下只有该盒尚无度量时才 `EnsureTextMetrics`，盒已有度量
    /// （例如同一行先放了图片）而文字度量仍为空时两者都是 0（`ResetTextMetrics`），片段是
    /// 位于盒基线上的空矩形。按 `line_extent` 的顺序重放到这一项为止。
    pub(super) fn control_without_text_metrics(
        &self,
        line_items: &[InlineItem],
        index: usize,
        container_id: NodeId,
        container_style: &ComputedStyle,
    ) -> bool {
        if !self.mode.in_line_height_quirks() {
            return false;
        }
        let mut struts = LineStruts::new(true, line_items);
        let mut ext = self.initial_line_extent(&mut struts, container_id, container_style);
        for it in &line_items[..=index] {
            self.unite_line_item_struts(&mut struts, it, container_id, container_style, &mut ext);
        }
        !struts.seen.contains(&line_items[index].owner_elem)
    }

    /// 列表标记：Blink `PlaceListMarker` 对根行盒 `EnsureTextMetrics`。
    pub(super) fn unite_root_strut(
        &self,
        struts: &mut LineStruts<'_>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        ext: &mut VExtent,
    ) {
        if struts.seen.insert(container_id) {
            ext.unite(self.box_extent(container_style));
        }
        struts.has_metrics.insert(container_id);
    }

    /// 空行内盒的占位原子项（只有行内方向盒边、没有内容的 `display: inline` 元素）在 quirk 下
    /// 是否为 `IsEmptyItem`：行内方向既无边框也无内边距（外边距不算）。
    pub(super) fn is_quirky_empty_inline(&self, struts: &LineStruts<'_>, elem: NodeId) -> bool {
        if !struts.quirk {
            return false;
        }
        let style = self.style(elem);
        style.display == Display::Inline
            && !crate::images::is_replaced(self.dom.tag_name(elem))
            && [1, 3]
                .iter()
                .all(|&side| style.padding[side] == 0. && style.border_width[side] == 0.)
    }

    /// 整行没有任何度量时按 `FontHeight()` 处理（Blink「In quirks mode, metrics is empty if no content」）。
    pub(super) fn finish_line_extent(ext: VExtent) -> VExtent {
        if ext.ascent == f64::NEG_INFINITY || ext.descent == f64::NEG_INFINITY {
            VExtent {
                ascent: 0.,
                descent: 0.,
            }
        } else {
            ext
        }
    }

    /// 竖排列的支柱宽度：标准模式恒为 `line_height`；quirk 下只有列里放了非原子项
    /// （文字、控制项、标记等）或容器是列表项时才计入根盒支柱，否则为 0。
    pub(super) fn vertical_column_strut(
        &self,
        items: &[InlineItem],
        container_style: &ComputedStyle,
        line_height: f64,
    ) -> f64 {
        if !self.mode.in_line_height_quirks()
            || container_style.display == Display::ListItem
            || items
                .iter()
                .any(|it| !matches!(it.payload, super::InlinePayload::Atomic { .. }))
        {
            line_height
        } else {
            0.
        }
    }

    /// 行内盒 `elem` 的支柱，按其在行内的基线偏移平移。
    fn shifted_strut(&self, elem: NodeId, container_id: NodeId) -> VExtent {
        let mut metrics = self.box_extent(self.style(elem));
        let shift = self.inline_shift(elem, container_id, None);
        metrics.ascent += shift;
        metrics.descent -= shift;
        metrics
    }

    /// `elem` 的某个非空（行内方向有边框或内边距）盒边是否落在本行。
    fn quirky_edge_on_line(&self, elem: NodeId, struts: &mut LineStruts<'_>) -> bool {
        let items = struts.items;
        struts
            .quirky_edges
            .get_or_insert_with(|| {
                items
                    .iter()
                    .flat_map(|it| it.edges.iter())
                    .filter(|edge| {
                        let style = self.style(edge.elem);
                        style.padding[edge.side] != 0. || style.border_width[edge.side] != 0.
                    })
                    .map(|edge| edge.elem)
                    .collect()
            })
            .contains(&elem)
    }

    fn mark_has_metrics(&self, struts: &mut LineStruts<'_>, owner: NodeId, container_id: NodeId) {
        let mut cur = Some(owner);
        while let Some(e) = cur {
            struts.has_metrics.insert(e);
            if e == container_id {
                break;
            }
            cur = self.box_parent(e);
        }
    }
}
