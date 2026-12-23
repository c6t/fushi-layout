//! 绝对定位独立于正常流。按树序先完成祖先的尺寸与坐标，再以其内边距盒为包含块。
//! 所有偏移均在视觉变换前应用，避免试排或父级外边距折叠将脱流元素重复移动。
use super::aspect_ratio::{AutoSize, InlineSpace};
use super::{
    snap_layout_unit, Direction, Display, LayoutContext, NodeId, NodeKind, Rect, WritingMode,
};
use crate::style::{ComputedStyle, Overflow, Position};

fn inset_rect(r: Rect, [t, rgt, b, l]: [f64; 4]) -> Rect {
    Rect {
        x: r.x + l,
        y: r.y + t,
        width: (r.width - l - rgt).max(0.),
        height: (r.height - t - b).max(0.),
    }
}

fn axis_start(mode: WritingMode, dir: Direction) -> (bool, bool) {
    match mode {
        WritingMode::HorizontalTb => (dir == Direction::Rtl, false),
        WritingMode::VerticalRl => (true, dir == Direction::Rtl),
        WritingMode::VerticalLr => (false, dir == Direction::Rtl),
    }
}

fn offsets(style: &ComputedStyle, cb: Rect) -> [Option<f64>; 4] {
    std::array::from_fn(|i| {
        let axis = if i % 2 == 0 { cb.height } else { cb.width };
        style.inset[i]
            .as_ref()
            .map(|v| (v.resolve(Some(axis)) * 64.).trunc() / 64.)
    })
}

/// 按包含块起始边处理过约束，未指定两边时采用正常流中的静态位置。
struct Axis {
    origin: f64,
    available: f64,
    size: f64,
    offsets: [Option<f64>; 2],
    margins: [f64; 2],
    auto: [bool; 2],
    reversed: bool,
    /// 本轴是包含块的块轴：两侧 auto 外边距在剩余空间为负时仍均分（Blink `ComputeMargins`）。
    block_axis: bool,
    fallback: f64,
}

impl Axis {
    fn place(self) -> f64 {
        let [a, b] = self.offsets;
        let [m, n] = self.margins;
        let end = self.origin + self.available - self.size;
        match (a, b) {
            (None, None) => self.fallback,
            (Some(x), None) => self.origin + x + m,
            (None, Some(y)) => end - y - n,
            (Some(x), Some(y)) => {
                let extra = self.available - x - y - m - n - self.size;
                let shift = match self.auto {
                    [true, true] if extra >= 0. || self.block_axis => extra / 2.,
                    [true, false] => extra,
                    [false, true] => 0.,
                    _ if self.reversed => extra,
                    _ => 0.,
                };
                self.origin + x + m + shift
            }
        }
    }
}

impl LayoutContext<'_> {
    pub(super) fn is_out_of_flow(&self, id: NodeId) -> bool {
        self.styles
            .get(&id)
            .is_some_and(|s| s.position.out_of_flow() && s.display != Display::Contents)
    }

    /// 定位后代的包含块：内边距盒再扣除滚动条与 scrollbar-gutter（Blink 中二者位于边框内侧）。
    fn padding_box(&self, id: NodeId) -> Rect {
        let style = self.style(id);
        let [t, r, b, l] = style.border_width;
        let [st, sr, sb, sl] = self.scrollbar_strut(id, style);
        inset_rect(
            self.box_rects.get(&id).copied().unwrap_or_default(),
            [t + st, r + sr, b + sb, l + sl],
        )
    }

    /// Blink `ComputeIsFixedContainer`：根元素上的 filter / backdrop-filter 不建立包含块。
    fn is_fixed_container(&self, id: NodeId, style: &ComputedStyle) -> bool {
        if self.dom.document_element() == Some(id) {
            let mut s = style.clone();
            s.overflow_ext.filter = false;
            s.overflow_ext.backdrop_filter = false;
            s.color_filters.clear();
            return s.contains_fixed();
        }
        style.contains_fixed()
    }

    fn content_box(&self, id: NodeId) -> Rect {
        inset_rect(self.padding_box(id), self.style(id).padding)
    }

    pub(super) fn move_positioned(&mut self, id: NodeId, dx: f64, dy: f64) {
        if dx != 0. {
            self.shift_subtree_x(id, dx);
        }
        if dy != 0. {
            self.shift_subtree_y(id, dy);
        }
    }

    pub(super) fn position_descendants(&mut self, root: NodeId) {
        self.position_children(root, root, None, None);
    }

    fn position_children(
        &mut self,
        id: NodeId,
        parent: NodeId,
        absolute: Option<NodeId>,
        fixed: Option<NodeId>,
    ) {
        let style = self.style(id);
        if style.display == Display::None {
            return;
        }
        let has_box = style.display != Display::Contents;
        let parent = if has_box { id } else { parent };
        // 变换、滤镜、layout / paint 包含等为全部定位后代建立包含块；非 static 定位只对绝对定位。
        let fixed_container = has_box && self.is_fixed_container(id, style);
        let absolute = if (has_box && style.contains_absolute()) || fixed_container {
            Some(id)
        } else {
            absolute
        };
        let fixed = if fixed_container { Some(id) } else { fixed };
        let children = self.dom.node(id).children.clone();
        for c in children {
            if !matches!(&self.dom.node(c).kind, NodeKind::Element { .. })
                || self.style(c).display == Display::None
            {
                continue;
            }
            if self.is_out_of_flow(c) {
                let cb = if self.style(c).position == Position::Fixed {
                    fixed
                } else {
                    absolute
                };
                self.place_absolute(c, parent, cb);
            }
        }
        // 相对定位保留原布局槽，流内后继的静态位置先于相对偏移计算。
        for &c in &self.dom.node(id).children {
            if self.styles.get(&c).is_some_and(|s| {
                s.position == Position::Relative
                    && !matches!(s.display, Display::None | Display::Contents)
            }) {
                let [t, r, b, l] = offsets(self.style(c), self.content_box(parent));
                let ps = self.style(parent);
                let (rx, ry) = axis_start(ps.writing_mode, ps.direction);
                let shift = |start: Option<f64>, end: Option<f64>, rev: bool| {
                    if rev && end.is_some() {
                        -end.unwrap_or(0.)
                    } else {
                        start.unwrap_or_else(|| -end.unwrap_or(0.))
                    }
                };
                self.move_positioned(c, shift(l, r, rx), shift(t, b, ry));
            } else if self.styles.get(&c).is_some_and(|s| {
                s.position == Position::Sticky
                    && !matches!(s.display, Display::None | Display::Contents)
            }) {
                // 粘性定位先按滚动位置 0 求偏移，祖先的粘性偏移已随子树平移；脚本写入的滚动
                // 偏移由 scroll_offset.rs 在平移被滚动内容之前按实际滚动位置补算。
                let rect = self.box_rects.get(&c).copied();
                let (dx, dy) = rect.map_or((0., 0.), |r| self.sticky_offset(c, r, [0., 0.]));
                self.move_positioned(c, dx, dy);
                self.sticky_applied.push((c, [dx, dy]));
            }
        }
        // 先放置直属子盒及相对偏移，再布局后代；固定定位不继承相对定位祖先的位移。
        for &child in &self.dom.node(id).children {
            if self.dom.tag_name(child).is_some() {
                self.position_children(child, parent, absolute, fixed);
            }
        }
    }

    fn static_origin(&self, id: NodeId, parent: NodeId, rect: Rect) -> (f64, f64) {
        let style = self.style(id);
        let ps = self.style(parent);
        let content = self.content_box(parent);
        // CSS Flexbox 1 §4.1：弹性容器的脱流子盒按「唯一弹性项目」求静态位置。
        if matches!(ps.display, Display::Flex | Display::InlineFlex) && !ps.grid.active {
            return self.flex_static_origin(id, parent, rect, content);
        }
        let (right, bottom) = axis_start(ps.writing_mode, ps.direction);
        let [mt, mr, mb, ml] = style.margin;
        // 行内格式化上下文里原为行内级的脱流盒：静态位置在排版行时已记下。
        if let Some((x, y, rtl)) = self.oof_static_point(id) {
            let x = if rtl { x - rect.width - mr } else { x + ml };
            return (x, y + mt);
        }
        let mut x = if right {
            content.x + content.width - rect.width - mr
        } else {
            content.x + ml
        };
        let mut y = if bottom {
            content.y + content.height - rect.height - mb
        } else {
            content.y + mt
        };
        let inline = matches!(
            style.display,
            Display::Inline | Display::InlineFlex | Display::InlineBlock
        );
        // 行内盒的 y 为字体盒上沿；脱流子盒的假想行起点还需扣除半行距。
        if inline && ps.display == Display::Inline && ps.writing_mode == WritingMode::HorizontalTb {
            let m = self.resolve_font_metrics(ps);
            y -= ((self.resolve_line_height(ps) - m.ascent - m.descent) / 2.).floor();
        }
        // 前面的流内块占据块轴空间；前面的文字只移动行内锚点。
        let siblings = &self
            .dom
            .node(self.dom.node(id).parent.unwrap_or(parent))
            .children;
        for &sibling in siblings {
            if sibling == id {
                break;
            }
            if self.is_out_of_flow(sibling) {
                continue;
            }
            if let Some(r) = self.box_rects.get(&sibling) {
                if self.is_block_level(sibling) {
                    let margins = self.style(sibling).margin;
                    match ps.writing_mode {
                        WritingMode::HorizontalTb => y = r.y + r.height + margins[2] + mt,
                        WritingMode::VerticalRl => x = r.x - margins[3] - rect.width - mr,
                        WritingMode::VerticalLr => x = r.x + r.width + margins[1] + ml,
                    }
                } else if inline && r.width > 0. {
                    x = if right {
                        r.x - rect.width - mr
                    } else {
                        r.x + r.width + ml
                    };
                }
            } else if let Some(r) = self
                .text_clusters
                .get(&sibling)
                .and_then(|tc| tc.rects.iter().flatten().next_back())
            {
                if inline && ps.writing_mode == WritingMode::HorizontalTb {
                    x = if right {
                        r.x - rect.width - mr
                    } else {
                        r.x + r.width + ml
                    };
                }
            }
        }
        (x, y)
    }

    fn place_absolute(&mut self, id: NodeId, parent: NodeId, container: Option<NodeId>) {
        // 包含块就是网格容器时，以子元素的网格区域为包含块（CSS Grid 1 §9.2，见 grid_oof.rs）。
        let grid_area = container
            .and_then(|c| self.grid_oof_areas.get(&id).filter(|a| a.grid == c))
            .copied();
        let cb = match grid_area {
            Some(area) => area.containing_rect(self.padding_box(area.grid)),
            None => container.map(|c| self.padding_box(c)).unwrap_or(Rect {
                x: 0.,
                y: 0.,
                width: self.viewport_width,
                height: self.viewport_height,
            }),
        };
        let (rx, ry) = container
            .map(|c| axis_start(self.style(c).writing_mode, self.style(c).direction))
            .unwrap_or_default();
        // 包含块（无则为初始包含块，取根的书写模式）的块轴是否为物理竖轴。
        let cb_vertical_block = container
            .or(self.dom.document_element())
            .is_none_or(|c| self.style(c).writing_mode == WritingMode::HorizontalTb);
        self.resolve_item_box(
            id,
            if cb_vertical_block {
                cb.width
            } else {
                cb.height
            },
        );
        let s = self.style(id).clone();
        let [t, r, b, l] = offsets(&s, cb);
        let [mt, mr, mb, ml] = s.margin;
        let [at, ar, ab, al] = s.margin_auto;
        let hp = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
        let vp = s.padding[0] + s.padding[2] + s.border_width[0] + s.border_width[2];
        // 绝对定位表格的 auto 尺寸仍按表格内在尺寸求解，不因双侧偏移而拉伸。
        let table = s.table.role == crate::style::TableRole::Table;
        let replaced = crate::images::is_replaced(self.dom.tag_name(id));
        // 尺寸按元素自身书写模式的逻辑轴求解（Blink `ComputeOofInlineDimensions` /
        // `ComputeOofBlockDimensions` 在子盒书写模式下进行）：竖排的行内轴是物理竖直方向，
        // 行内偏移是 top / bottom，块偏移是 left / right。
        let vertical = s.writing_mode.is_vertical();
        let (i_cb, b_cb) = if vertical {
            (cb.height, cb.width)
        } else {
            (cb.width, cb.height)
        };
        let ((i0, i1), (b0, b1)) = if vertical {
            ((t, b), (l, r))
        } else {
            ((l, r), (t, b))
        };
        let (i_m, b_m) = if vertical {
            (mt + mb, ml + mr)
        } else {
            (ml + mr, mt + mb)
        };
        let (i_pb, b_pb) = if vertical { (vp, hp) } else { (hp, vp) };
        let (i_len, b_len) = if vertical {
            (s.height, s.width)
        } else {
            (s.width, s.height)
        };
        let both_inline = i0.is_some() && i1.is_some();
        let inline = self
            .resolve_length_raw(i_len, Some(i_cb))
            .map(|v| Self::to_content_size(v, i_pb, s.box_sizing))
            .or_else(|| {
                if replaced {
                    return None;
                }
                if !vertical {
                    if let Some(kw) = s.width_keyword {
                        let (mn, mx) = self.intrinsic_widths(id);
                        let avail =
                            (i_cb - i_m - i_pb - i0.unwrap_or(0.) - i1.unwrap_or(0.)).max(0.);
                        return Some(match kw {
                            crate::style::IntrinsicSize::MinContent => mn,
                            crate::style::IntrinsicSize::MaxContent => mx,
                            crate::style::IntrinsicSize::FitContent => mx.min(mn.max(avail)),
                        });
                    }
                }
                let avail = (i_cb - i_m - i_pb - i0.unwrap_or(0.) - i1.unwrap_or(0.)).max(0.);
                // aspect-ratio（Blink ComputeOofInlineDimensions）：块尺寸确定时按 fit-content 取比例
                // 换算值；块轴两侧偏移都给定时，单侧行内偏移的 fit-content 以拉伸后的块尺寸换算。
                let inset_block = match (b0, b1, b_len) {
                    (Some(b0), Some(b1), crate::style::LengthOrAuto::Auto) => {
                        let border = (b_cb - b0 - b1 - b_m).max(b_pb);
                        let content = if vertical {
                            self.clamp_content_width(border - b_pb, &s, cb.width, b_pb)
                        } else {
                            self.clamp_content_height(border - b_pb, &s, Some(cb.height), b_pb)
                        };
                        Some(content + b_pb)
                    }
                    _ => None,
                };
                // 双侧偏移的 auto 尺寸隐式拉伸（`normal`），单侧为 fit-content。
                let inset_auto = |both: bool| {
                    if both {
                        AutoSize::StretchImplicit
                    } else {
                        AutoSize::FitContent
                    }
                };
                let space = InlineSpace {
                    containing: Some(i_cb),
                    available: i_cb - i0.unwrap_or(0.) - i1.unwrap_or(0.),
                    inline: inset_auto(!table && both_inline),
                    block: inset_auto(inset_block.is_some()),
                    stretched_block: inset_block,
                    out_of_flow: true,
                };
                if let Some(v) = self.aspect_auto_inline_size(id, &s, space) {
                    return Some(v);
                }
                if !table && both_inline {
                    return Some(avail);
                }
                // 竖排的 fit-content 行内尺寸由竖排排版自行求取。
                if vertical {
                    return None;
                }
                let (mn, mx) = self.intrinsic_widths(id);
                Some(mx.min(mn.max(avail)))
            });
        let block = self
            .resolve_length_raw(b_len, Some(b_cb))
            .map(|v| Self::to_content_size(v, b_pb, s.box_sizing))
            .or_else(|| {
                if vertical && !replaced {
                    if let Some(kw) = s.width_keyword {
                        let (mn, mx) = self.intrinsic_widths(id);
                        let avail =
                            (b_cb - b_m - b_pb - b0.unwrap_or(0.) - b1.unwrap_or(0.)).max(0.);
                        return Some(match kw {
                            crate::style::IntrinsicSize::MinContent => mn,
                            crate::style::IntrinsicSize::MaxContent => mx,
                            crate::style::IntrinsicSize::FitContent => mx.min(mn.max(avail)),
                        });
                    }
                }
                // 有比例的盒在块尺寸 auto 时由行内尺寸换算，不随块轴两侧偏移拉伸。
                if replaced || table || self.aspect_applies(id, &s) {
                    None
                } else {
                    Some((b_cb - b_m - b_pb - b0? - b1?).max(0.))
                }
            });
        let (width, height) = if vertical {
            (block, inline)
        } else {
            (inline, block)
        };
        if let Some(w) = width {
            self.width_override
                .insert(id, self.clamp_content_width(w, &s, cb.width, hp));
        }
        if let Some(h) = height {
            self.height_override
                .insert(id, self.clamp_content_height(h, &s, Some(cb.height), vp));
        }
        self.layout_block(id, 0., 0., cb.width, true);
        self.width_override.remove(&id);
        self.height_override.remove(&id);
        let Some(rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        let (x, y) = match grid_area {
            Some(area) => area.static_position(cb, (rect.width, rect.height), s.margin),
            None => self.static_origin(id, parent, rect),
        };
        let left = Axis {
            origin: cb.x,
            available: cb.width,
            size: rect.width,
            offsets: [l, r],
            margins: [ml, mr],
            auto: [al, ar],
            reversed: rx,
            block_axis: !cb_vertical_block,
            fallback: x,
        }
        .place();
        let top = Axis {
            origin: cb.y,
            available: cb.height,
            size: rect.height,
            offsets: [t, b],
            margins: [mt, mb],
            auto: [at, ab],
            reversed: ry,
            block_axis: cb_vertical_block,
            fallback: y,
        }
        .place();
        self.move_positioned(
            id,
            snap_layout_unit(left) - rect.x,
            snap_layout_unit(top) - rect.y,
        );
    }
}

/// 粘性约束的单轴数据（Blink `StickyPositionScrollingConstraints::PerAxisData`），
/// 区间均为绝对坐标中的 `[起点, 终点)`。
struct StickyAxis {
    min_inset: Option<f64>,
    max_inset: Option<f64>,
    sticky: [f64; 2],
    containing: [f64; 2],
    constraining: [f64; 2],
}

impl StickyAxis {
    /// Blink `PerAxisData::ComputeOffset`，滚动位置为 0。先满足 end 侧（bottom / right），
    /// 再由 start 侧（top / left）覆盖；两者都不能把盒推出粘性容器。
    fn offset(&self) -> f64 {
        let [s0, s1] = self.sticky;
        let [c0, c1] = self.containing;
        let [v0, v1] = self.constraining;
        let mut moved = 0.;
        if let Some(max) = self.max_inset {
            let mut delta = (v1 - max - s1).min(0.);
            let available = (c0 - s0).min(0.);
            if delta < available {
                delta = available;
            }
            moved += delta;
        }
        if let Some(min) = self.min_inset {
            let mut delta = (v0 + min - s0).max(0.);
            let available = (c1 - s1).max(0.);
            if delta > available {
                delta = available;
            }
            moved += delta;
        }
        moved
    }
}

impl LayoutContext<'_> {
    /// Blink `ContainingBlock()`：跳过行内盒与 `display: contents`，取最近的块容器祖先。
    fn sticky_container(&self, id: NodeId) -> Option<NodeId> {
        let mut node = self.dom.node(id).parent?;
        loop {
            let style = self.styles.get(&node)?;
            if !matches!(style.display, Display::Inline | Display::Contents) {
                return Some(node);
            }
            node = self.dom.node(node).parent?;
        }
    }

    /// 最近的滚动容器祖先（overflow 为 hidden / scroll / auto；clip 不算）。
    pub(super) fn sticky_scroller(&self, id: NodeId) -> Option<NodeId> {
        let mut node = self.dom.node(id).parent?;
        loop {
            let style = self.styles.get(&node)?;
            let scrolls = Overflow::scrollable;
            if !self.is_viewport_defining(node)
                && !matches!(style.display, Display::Inline | Display::Contents)
                && (scrolls(style.overflow_x) || scrolls(style.overflow_y))
            {
                return Some(node);
            }
            node = self.dom.node(node).parent?;
        }
    }

    /// 滚动容器的可滚动溢出区域（近似 Blink `ScrollableOverflowRect`）：内边距盒并上
    /// 各子盒的边框盒及块轴结束侧内边距。
    fn scrollable_overflow(&self, id: NodeId) -> Rect {
        let padding = self.padding_box(id);
        let pad = self.style(id).padding;
        let (mut right, mut bottom) = (padding.x + padding.width, padding.y + padding.height);
        for &c in &self.dom.node(id).children {
            if let Some(r) = self.box_rects.get(&c) {
                right = right.max(r.x + r.width + pad[1]);
                bottom = bottom.max(r.y + r.height + pad[2]);
            }
        }
        Rect {
            width: right - padding.x,
            height: bottom - padding.y,
            ..padding
        }
    }

    /// Blink `ComputeStickyPositionConstraints` + `ComputeStickyOffset(scroll_position)`。
    /// `sticky` 是未加粘性偏移的边框盒；`scroll` 是粘性滚动容器（没有时为视口）的滚动位置。
    /// 约束矩形在滚动内容坐标里随滚动位置平移（Blink `constraining_rect` 加上滚动偏移）。
    pub(super) fn sticky_offset(&self, id: NodeId, sticky: Rect, scroll: [f64; 2]) -> (f64, f64) {
        let style = self.style(id);
        let Some(container) = self.sticky_container(id) else {
            return (0., 0.);
        };
        let scroller = self.sticky_scroller(id);
        // 约束矩形：滚动容器的内容盒（扣除滚动条）；没有时为视口。
        let constraining = match scroller {
            Some(s) => inset_rect(self.padding_box(s), self.style(s).padding),
            None => Rect {
                x: 0.,
                y: 0.,
                width: self.viewport_width,
                height: self.viewport_height,
            },
        };
        let constraining = Rect {
            x: constraining.x + scroll[0],
            y: constraining.y + scroll[1],
            ..constraining
        };
        // 粘性容器矩形：容器的内容盒（容器即滚动容器时取可滚动溢出区域去掉内边距），
        // 再按粘性元素自身外边距内缩（LayoutIgnoreMarginsForSticky 未启用）。
        let base = if scroller == Some(container) {
            self.scrollable_overflow(container)
        } else {
            self.padding_box(container)
        };
        let [mt, mr, mb, ml] = style.margin;
        let containing = inset_rect(
            inset_rect(base, self.style(container).padding),
            [mt, mr, mb, ml],
        );
        let cs = self.style(container);
        // WritingDirectionMode::IsFlippedX / IsFlippedY。
        let (flipped_x, flipped_y) = match cs.writing_mode {
            WritingMode::HorizontalTb => (cs.direction == Direction::Rtl, false),
            WritingMode::VerticalRl => (true, cs.direction == Direction::Rtl),
            WritingMode::VerticalLr => (false, cs.direction == Direction::Rtl),
        };
        let resolve = |i: usize, basis: f64| {
            style.inset[i]
                .as_ref()
                .map(|v| (v.resolve(Some(basis)) * 64.).trunc() / 64.)
        };
        let axis = |min: Option<f64>,
                    max: Option<f64>,
                    available: f64,
                    size: f64,
                    flipped: bool,
                    sticky: [f64; 2],
                    containing: [f64; 2],
                    constraining: [f64; 2]| {
            let (mut min, mut max) = (min, max);
            // 两侧都指定且放不下时，缩减 end 侧（翻转轴缩减 start 侧）。
            if let (Some(a), Some(b)) = (min, max) {
                let free = available - size - a - b;
                if free < 0. {
                    if flipped {
                        min = Some(a + free);
                    } else {
                        max = Some(b + free);
                    }
                }
            }
            StickyAxis {
                min_inset: min,
                max_inset: max,
                sticky,
                containing,
                constraining,
            }
            .offset()
        };
        // Blink SingleAxisScrollContainers 未启用时两轴一起参与；未指定的轴没有约束，偏移为 0。
        let dx = axis(
            resolve(3, constraining.width),
            resolve(1, constraining.width),
            constraining.width,
            sticky.width,
            flipped_x,
            [sticky.x, sticky.x + sticky.width],
            [containing.x, containing.x + containing.width],
            [constraining.x, constraining.x + constraining.width],
        );
        let dy = axis(
            resolve(0, constraining.height),
            resolve(2, constraining.height),
            constraining.height,
            sticky.height,
            flipped_y,
            [sticky.y, sticky.y + sticky.height],
            [containing.y, containing.y + containing.height],
            [constraining.y, constraining.y + constraining.height],
        );
        (snap_layout_unit(dx), snap_layout_unit(dy))
    }
}
