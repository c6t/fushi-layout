//! 上下文初始化、盒树分类、尺寸约束与视觉变换。
use super::*;

/// CSS Display 3 §2.5。只有含无盒元素的父节点才需要展开，普通段落沿用 DOM。
/// 布局、分页试排和各绘制阶段共享同一份顺序，不改动继承、脚本及源位置使用的树。
#[derive(Default)]
pub(super) struct BoxRelations {
    parents: BTreeMap<NodeId, NodeId>,
    children: BTreeMap<NodeId, Vec<NodeId>>,
    adjacent: BTreeMap<NodeId, PositionedSiblings>,
}

#[derive(Default)]
struct PositionedSiblings {
    before: Vec<NodeId>,
    after: Vec<NodeId>,
}

impl BoxRelations {
    pub(super) fn new(dom: &DomTree, styles: &BTreeMap<NodeId, ComputedStyle>) -> Self {
        let transparent = |n| {
            styles
                .get(&n)
                .is_some_and(|s| s.display == Display::Contents)
        };
        let mut out = Self::default();
        let mut positioned = BTreeSet::new();
        for (&id, style) in styles {
            if style.display != Display::Contents {
                if style.position.out_of_flow() {
                    positioned.insert(id);
                }
                continue;
            }
            let Some(parent) = dom.node(id).parent else {
                continue;
            };
            // 嵌套的 contents 必须由最近的实体父盒统一展开。
            if transparent(parent) || out.children.contains_key(&parent) {
                continue;
            }
            let direct = &dom.node(parent).children;
            let mut flattened = Vec::with_capacity(direct.len());
            let mut stack: Vec<_> = direct.iter().rev().copied().collect();
            while let Some(child) = stack.pop() {
                if dom.node(child).parent != Some(parent) {
                    out.parents.insert(child, parent);
                }
                if transparent(child) {
                    stack.extend(dom.node(child).children.iter().rev().copied());
                } else {
                    flattened.push(child);
                }
            }
            out.children.insert(parent, flattened);
        }
        out.index_positioned(dom, &positioned);
        out
    }

    /// 同一父盒最多扫描一次。以相邻的流内节点为键，无定位后代时不分配索引。
    fn index_positioned(&mut self, dom: &DomTree, positioned: &BTreeSet<NodeId>) {
        let mut indexed = BTreeSet::new();
        for &id in positioned {
            let Some(parent) = self
                .parents
                .get(&id)
                .copied()
                .or_else(|| dom.node(id).parent)
            else {
                continue;
            };
            if !indexed.insert(parent) {
                continue;
            }
            let siblings = self
                .children
                .get(&parent)
                .unwrap_or(&dom.node(parent).children);
            let mut previous = None;
            let mut first = 0;
            for (i, &child) in siblings.iter().enumerate() {
                if positioned.contains(&child) {
                    continue;
                }
                if first < i {
                    self.adjacent.entry(child).or_default().before = siblings[first..i].to_vec();
                    if let Some(prev) = previous {
                        self.adjacent.entry(prev).or_default().after = siblings[first..i].to_vec();
                    }
                }
                previous = Some(child);
                first = i + 1;
            }
            if let Some(prev) = previous.filter(|_| first < siblings.len()) {
                self.adjacent.entry(prev).or_default().after = siblings[first..].to_vec();
            }
        }
    }
}

impl<'a> LayoutContext<'a> {
    /// 新的排版上下文。`tracks` 为是否记录行盒供碎片化使用。
    pub(super) fn new(env: &RunEnv<'a>, viewport: [f64; 2], tracks: bool) -> Self {
        let (dom, cfg) = (env.dom, env.cfg);
        LayoutContext {
            ink: decoration_paint::InkSource::new(env.mode),
            dom,
            styles: env.styles,
            boxes: env.boxes,
            fonts: env.fonts,
            face_pool: crate::text::FacePool::default(),
            hyphenation: env.hyphenation,
            paint_extent: Rect {
                x: 0.,
                y: 0.,
                width: viewport[0],
                height: viewport[1],
            },
            viewport_width: viewport[0],
            viewport_height: viewport[1],
            dpr: env.dpr,
            inline_block_baseline: false,
            container_inline_width: viewport[0],
            active_hang_clearance: None,
            last_line_hung_inline: 0.0,
            box_rects: BTreeMap::new(),
            resolved_insets: BTreeMap::new(),
            item_styles: BTreeMap::new(),
            paint_boxes: BTreeMap::new(),
            marker_edges: BTreeMap::new(),
            vector_images: BTreeMap::new(),
            subframes: BTreeMap::new(),
            image_sources: crate::images::srcset::select_all(
                dom,
                crate::images::srcset::Env {
                    dpr: cfg.device_pixel_ratio,
                    pointers: env.resources.map(|r| r.pointers).unwrap_or_default(),
                    viewport,
                },
                env.resources.map(|r| (r.root, r.dir)),
                env.generated_images,
            ),
            rotated: BTreeMap::new(),
            pointer_styles: Default::default(),
            general: BTreeMap::new(),
            transform_scroll: [0.; 2],
            split_inlines: BTreeSet::new(),
            atomic_boxes: BTreeMap::new(),
            width_override: BTreeMap::new(),
            size_intrinsic: BTreeMap::new(),
            height_override: BTreeMap::new(),
            intrinsic_content_heights: BTreeMap::new(),
            grid_subgrid: BTreeMap::new(),
            grid_area_heights: BTreeMap::new(),
            grid_oof_areas: BTreeMap::new(),
            collapse_log: None,
            oof_static: BTreeMap::new(),
            ruby_base_depth: 0,
            caret_mirrors: Default::default(),
            ruby_fragments: Default::default(),
            caret_runs: Default::default(),
            placing_horizontal_line: false,
            cluster_caret_end: BTreeMap::new(),
            vertical_caret_start: BTreeMap::new(),
            horizontal_annotation_space: Default::default(),
            horizontal_annotation_end: 0.0,
            vertical_annotation_space: Default::default(),
            vertical_annotation_end: 0.0,
            vertical_alphabetic_baseline: None,
            vertical_baselines: BTreeMap::new(),
            anonymous_after_sibling: false,
            text_clusters: BTreeMap::new(),
            text_items: BTreeMap::new(),
            split_lines: BTreeMap::new(),
            display_items: PaintRuns::default(),
            tracks: column_layout::Tracks {
                enabled: tracks,
                ..Default::default()
            },
            overflow: overflow_layout::OverflowState::new(
                cfg.scrollbar_theme,
                env.inputs.cv_unlocked.clone(),
            ),
            mode: cfg.mode,
            hidden_by_layout: BTreeSet::new(),
            sticky_applied: Vec::new(),
            exclusions: floats::ExclusionSpace::default(),
            line_slots: None,
            flow_guess: None,
            inline_float_anchors: None,
            fragmentainer: None,
            pending_column_height: None,
            vertical_exclusions: floats::ExclusionSpace::default(),
            vertical_flow_base: 0.,
            reflow: None,
            lines: Default::default(),
            paragraphs: None,
        }
    }

    pub(super) fn style(&self, id: NodeId) -> &ComputedStyle {
        // 排版首行时，首行上的节点换用首行样式（inline_lines.rs）。
        self.lines
            .overlay
            .get(&id)
            .or_else(|| self.item_styles.get(&id).map(Box::as_ref))
            .unwrap_or_else(|| &self.styles[&id])
    }

    /// CSS Box 3 §4、§5：四边的百分比都以包含块行内尺寸为基准。在项目求解前一次性
    /// 解析，避免块流把分配的外尺寸再次当成基准。试排后重排总从原始百分比开始。
    pub(super) fn resolve_item_box(&mut self, id: NodeId, inline: f64) {
        let style = &self.styles[&id];
        if style
            .padding_pct
            .iter()
            .chain(&style.margin_pct)
            .all(Option::is_none)
        {
            return;
        }
        let mut used = Box::new(style.clone());
        used.resolve_box_percentages(inline);
        used.padding_pct = Default::default();
        used.margin_pct = Default::default();
        self.record_resolved_insets(id, &used);
        self.item_styles.insert(id, used);
    }

    /// 记录盒在流式排版中已按包含块行内尺寸解析出的物理内边距与外边距（供分页与滚动阶段读取）。
    pub(super) fn record_resolved_insets(&mut self, id: NodeId, style: &ComputedStyle) {
        self.resolved_insets
            .insert(id, (style.padding, style.margin));
    }

    /// 盒的已解析物理内边距 `[上, 右, 下, 左]`（未经历独立解析时回落至计算样式）。
    pub(super) fn resolved_padding(&self, id: NodeId) -> [f64; 4] {
        self.resolved_insets
            .get(&id)
            .map(|&(padding, _)| padding)
            .unwrap_or_else(|| self.style(id).padding)
    }

    /// 盒的已解析物理外边距 `[上, 右, 下, 左]`（未经历独立解析时回落至计算样式）。
    pub(super) fn resolved_margin(&self, id: NodeId) -> [f64; 4] {
        self.resolved_insets
            .get(&id)
            .map(|&(_, margin)| margin)
            .unwrap_or_else(|| self.style(id).margin)
    }

    /// 计算当前行内容器在行内轴逻辑起止两端可安全悬挂标点的可见留白 `(start_clear, end_clear)`。
    /// 若本容器或任意非根祖先在行内轴裁剪（`overflow: hidden|clip|scroll|auto`），则标点不得挂出
    /// 该裁剪内边距盒之外；同时也不得挂出视口 `[0, viewport_inline]` 边界之外导致文字被裁切。
    pub(super) fn compute_hang_clearance(
        &self,
        container_id: NodeId,
        origin_inline: f64,
        max_inline: f64,
        vertical: bool,
    ) -> (f64, f64) {
        let style = self.style(container_id);
        let (start_side, end_side) = if vertical { (0, 2) } else { (3, 1) };
        let mut lo = 0.0_f64;
        let mut hi = if max_inline.is_finite() {
            if vertical {
                self.viewport_height
            } else {
                self.viewport_width
            }
        } else {
            f64::INFINITY
        };
        let pad = self.resolved_padding(container_id);
        let mut room_start = pad[start_side].max(0.0);
        let mut room_end = pad[end_side].max(0.0);
        let clips_axis = |st: &ComputedStyle| -> bool {
            if vertical {
                st.overflow_y.clips()
            } else {
                st.overflow_x.clips()
            }
        };
        let mut clipped_axis = false;
        if clips_axis(style) {
            clipped_axis = true;
            lo = lo.max(origin_inline - room_start);
            if max_inline.is_finite() {
                hi = hi.min(origin_inline + max_inline + room_end);
            }
        }
        let m = self.resolved_margin(container_id);
        room_start += style.border_width[start_side] + m[start_side].max(0.0);
        room_end += style.border_width[end_side] + m[end_side].max(0.0);
        let root_id = self.dom.document_element();
        let mut cur = self.dom.node(container_id).parent;
        while let Some(anc) = cur {
            let is_vp_root = Some(anc) == root_id || self.dom.tag_name(anc) == Some("body");
            if let Some(st) = self.styles.get(&anc) {
                let ap = self.resolved_padding(anc);
                room_start += ap[start_side].max(0.0);
                room_end += ap[end_side].max(0.0);
                if !is_vp_root && clips_axis(st) {
                    clipped_axis = true;
                    lo = lo.max(origin_inline - room_start);
                    if max_inline.is_finite() {
                        hi = hi.min(origin_inline + max_inline + room_end);
                    }
                }
                let am = self.resolved_margin(anc);
                room_start += st.border_width[start_side] + am[start_side].max(0.0);
                room_end += st.border_width[end_side] + am[end_side].max(0.0);
            }
            cur = self.dom.node(anc).parent;
        }
        let phys_start_clear = (origin_inline - lo).max(0.0);
        let phys_end_clear = if max_inline.is_finite() {
            (hi - (origin_inline + max_inline)).max(0.0)
        } else {
            f64::INFINITY
        };
        // 显式 `overflow: hidden/clip` 裁剪盒内必须严格不超过可见余量；无裁剪盒时，只要相对视口
        // 边缘存在正余白（如 kihon-hanmen 留白，CJK 全角标点墨迹位于半宽内）即按 CSS Text 4 正常悬挂，
        // 仅当紧贴 0px 视口硬边（整枚标点将完全落出画布）时禁止悬挂。
        let allow = |clear: f64| -> f64 {
            if clipped_axis {
                clear
            } else if clear > 0.5 {
                f64::INFINITY
            } else {
                0.0
            }
        };
        let (start_allowed, end_allowed) = (allow(phys_start_clear), allow(phys_end_clear));
        if style.direction == Direction::Rtl {
            (end_allowed, start_allowed)
        } else {
            (start_allowed, end_allowed)
        }
    }

    /// 按树序逐个处理 `<iframe>`：Blink `LayoutEmbeddedContent::UpdateGeometry` 把子框架的
    /// 视口设为内容盒对齐像素后的尺寸（`ToPixelSnappedRect`）。参考端以 CSS 像素排版、再按
    /// 设备像素比整体放大，像素对齐发生在 CSS 像素网格上（与其它替换元素的内容区相同）。没有盒或内容盒为空的 iframe
    /// 不绘制子文档，但仍占用树序下标，使下标与脚本侧按 DOM 树序登记的子文档一一对应。
    pub(super) fn layout_subframes(
        &self,
        embed: &mut dyn FnMut(
            crate::subframe::FrameRequest<'_>,
        ) -> Result<Option<crate::subframe::Subframe>, String>,
        sizes: Option<&super::FrameSizes<'_>>,
    ) -> Result<BTreeMap<NodeId, crate::subframe::Subframe>, String> {
        let mut out = BTreeMap::new();
        let mut ordinal = 0;
        let mut stack = vec![self.dom.document];
        while let Some(id) = stack.pop() {
            stack.extend(self.dom.node(id).children.iter().rev().copied());
            if self.dom.tag_name(id) != Some("iframe") {
                continue;
            }
            let index = ordinal;
            ordinal += 1;
            let viewport =
                self.styles
                    .get(&id)
                    .zip(self.box_rects.get(&id))
                    .and_then(|(style, &rect)| {
                        crate::subframe::viewport(rect, style, self.resolved_padding(id))
                    });
            // 多遍排版每次都更新，包括从有盒变为无盒的情形。
            if let Some(size) = sizes.and_then(|sizes| sizes.get(&id)) {
                size.set(viewport.unwrap_or_default());
                continue;
            }
            let Some(viewport) = viewport else {
                continue;
            };
            let request = crate::subframe::FrameRequest {
                ordinal: index,
                srcdoc: self.dom.attr(id, "srcdoc"),
                src: self.dom.attr(id, "src"),
                sandbox: self.dom.attr(id, "sandbox"),
                loading: self.dom.attr(id, "loading"),
                viewport,
            };
            if let Some(frame) = embed(request)? {
                out.insert(id, frame);
            }
        }
        Ok(out)
    }

    pub(super) fn init_text_clusters(&mut self, id: NodeId, skip_text: bool) {
        let tag = self.dom.tag_name(id).unwrap_or("");
        // 启用脚本的文档里 noscript 的内容是原始文本、不生成盒（层叠后计算值为 display: none）；
        // 禁用脚本的文档（沙箱子框架）里它是普通元素，内容照常排版。
        let hidden_noscript = tag == "noscript"
            && self
                .styles
                .get(&id)
                .is_none_or(|style| style.display == Display::None);
        let skip = skip_text || is_skip_text_tag(tag) || hidden_noscript;
        let children = self.dom.node(id).children.clone();
        for c in children {
            match &self.dom.node(c).kind {
                NodeKind::Text(data) if !skip && !data.is_empty() => {
                    let slices = segment_graphemes(data);
                    let rects = vec![Vec::new(); slices.len()];
                    self.text_clusters
                        .insert(c, TextNodeClusters { slices, rects });
                }
                // 分页接续排版里本段可能不排的块，等真正排版时再切分（page_reflow.rs）。
                NodeKind::Element { .. } if self.reflow_defers(id, c) => {}
                NodeKind::Element { .. } => self.init_text_clusters(c, skip),
                _ => {}
            }
        }
    }

    /// 块级子盒是否自成独立格式化上下文（弹性 / 网格 / 表格 / 多列 / 滚动容器 /
    /// `flow-root` / 替换元素 / 正交书写模式）。其内部行盒的注解空白不外泄给兄弟。
    pub(super) fn establishes_independent_fc(&self, id: NodeId) -> bool {
        let style = self.style(id);
        let parent_wm = self
            .dom
            .node(id)
            .parent
            .and_then(|p| self.styles.get(&p))
            .map_or(style.writing_mode, |p| p.writing_mode);
        matches!(style.display, Display::Flex | Display::InlineFlex)
            || style.grid.active
            || style.table.role == crate::style::TableRole::Table
            || style.columns.active()
            || style.flow_root
            || style.overflow_scroll_or_clip
            || style.writing_mode != parent_wm
            // LayoutFieldset 与其匿名内容盒都建立独立格式化上下文。
            || self.is_fieldset_container(id)
            || crate::images::is_replaced(self.dom.tag_name(id))
            || self.dom.tag_name(id) == Some("button")
            // 表单控件按部件排版（Blink `IsLaidOutAsWidget`），始终自成格式化上下文。
            || style.control.is_some()
    }

    /// 元素是否为块级盒（参与块格式化，而不是并入匿名块盒做行内格式化）。
    /// 自身是流内块盒（`display: block` / `list-item` / `flex`，不浮动）。
    pub(super) fn is_block_box(&self, id: NodeId) -> bool {
        let style = self.style(id);
        matches!(
            style.display,
            Display::Block | Display::ListItem | Display::Flex
        ) && style.float == FloatSide::None
    }

    pub(super) fn is_block_level(&self, id: NodeId) -> bool {
        if !matches!(self.dom.node(id).kind, NodeKind::Element { .. }) {
            return false;
        }
        let style = self.style(id);
        if matches!(
            style.display,
            Display::Block | Display::ListItem | Display::Flex
        ) || (style.float != FloatSide::None
            && !matches!(style.display, Display::None | Display::Contents))
        {
            return true;
        }
        // CSS 2 §9.2.1.1：行内后代中的流内块中断上下文。只包裹块的情形，
        // 或整段都在同一行内容器里时，可直接复用匿名块分组，不拆散文字与它的样式。
        if style.display != Display::Inline || crate::images::is_replaced(self.dom.tag_name(id)) {
            return false;
        }
        let mut has_block = false;
        let mut has_inline = false;
        for &c in &self.dom.node(id).children {
            if !self.participates_in_flow(c) {
                continue;
            }
            // 行内元素里的浮动不拆开行内元素（Blink `LayoutInline::AddChild` 照常加入浮动），
            // 它作为行内浮动留在行内格式化上下文里。
            if self.is_float_box(c) {
                continue;
            }
            if self.is_block_level(c) {
                has_block = true;
            } else if !self.is_empty_inline(c) {
                has_inline = true;
            }
        }
        if !has_block || !has_inline {
            return has_block;
        }
        self.dom.node(id).parent.is_some_and(|parent| {
            self.dom
                .node(parent)
                .children
                .iter()
                .all(|&sibling| sibling == id || !self.participates_in_flow(sibling))
        })
    }

    /// 行内元素跨越块边界时，文字行上下多余行距不计入 getBoundingClientRect。
    /// 先处理后代，父级取可见行内片段与流内块的并集，不对已布置的内容再次平移。
    pub(super) fn resolve_split_inlines(&mut self) {
        let split: Vec<NodeId> = self.split_inlines.iter().rev().copied().collect();
        for id in split {
            // 块包在行内的行内盒生成盒片段（Blink `AppendBlockInInline` 取消剔除）：
            // 各匿名块的行与块所在的行依流顺序各是一段。此时盒矩形仍是按块排版的整宽矩形。
            if let Some(&own) = self.box_rects.get(&id) {
                let (parts, slots) = self.block_in_inline_parts(id, own);
                self.tracks.block_slots.insert(id, slots);
                if parts.len() > 1 {
                    self.box_rects
                        .insert(id, client_rects::client_bounds(&parts));
                    self.tracks.fragments.insert(id, parts);
                    continue;
                } else {
                    self.tracks.fragments.remove(&id);
                }
            }
            let children = self.flatten_display_contents_readonly(&self.dom.node(id).children);
            let mut bounds: Option<Rect> = None;
            let mut add = |r| bounds = Some(bounds.map_or(r, |b| union_rect(b, r)));
            for child in children {
                if !self.participates_in_flow(child) {
                    continue;
                }
                if let Some(text) = self.text_clusters.get(&child) {
                    text.rects.iter().flatten().copied().for_each(&mut add);
                } else if let Some(&rect) = self.box_rects.get(&child) {
                    add(rect);
                }
            }
            if let Some(rect) = bounds {
                self.box_rects.insert(id, rect);
            }
        }
    }

    /// Blink `InlineItem::IsEmptyItem`：行内盒的起止标签在没有行内方向起止边（外边距、边框、
    /// 内边距）时是空项（`InlineItemsBuilder::AppendOpenTag` / `AppendCloseTag`），盒内也只有
    /// 空项（可折叠空白、不生成盒的子节点、同样为空的行内盒）时整个盒不产生行内内容，
    /// 所在行仍是空行（`LineInfo::IsEmptyLine`，没有行高）。块包在行内时，块前后只放着
    /// 这类盒（如 `<picture>` 里的 `<source>`）的行与只放起止标签的行一样是零尺寸的空行。
    pub(super) fn is_empty_inline(&self, id: NodeId) -> bool {
        if !matches!(self.dom.node(id).kind, NodeKind::Element { .. }) {
            return false;
        }
        let tag = self.dom.tag_name(id);
        let style = self.style(id);
        if style.display != Display::Inline
            || crate::images::is_replaced(tag)
            || matches!(tag, Some("br" | "wbr"))
        {
            return false;
        }
        let inline_sides = if style.writing_mode == WritingMode::HorizontalTb {
            [1, 3]
        } else {
            [0, 2]
        };
        if inline_sides.iter().any(|&s| {
            style.margin[s] != 0.
                || style.margin_auto[s]
                || style.padding[s] != 0.
                || style.border_width[s] > 0.
        }) {
            return false;
        }
        self.dom
            .node(id)
            .children
            .iter()
            .all(|&c| !self.participates_in_flow(c) || self.is_empty_inline(c))
    }

    pub(super) fn participates_in_flow(&self, id: NodeId) -> bool {
        match &self.dom.node(id).kind {
            NodeKind::Element { .. } => {
                self.style(id).display != Display::None && !self.is_out_of_flow(id)
            }
            NodeKind::Text(t) => t
                .chars()
                .any(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')),
            _ => false,
        }
    }

    pub(super) fn box_parent(&self, id: NodeId) -> Option<NodeId> {
        self.boxes
            .parents
            .get(&id)
            .copied()
            .or_else(|| self.dom.node(id).parent)
    }

    /// 保留脱离常规流的后代，供绘制次序、浮动及绝对定位使用。
    pub(super) fn box_children(&self, id: NodeId) -> &[NodeId] {
        self.boxes
            .children
            .get(&id)
            .unwrap_or(&self.dom.node(id).children)
    }

    /// 展平 `display: contents` 子元素（CSS Display 3 §2.1：自身不生成盒，子节点直接参与父级流）。
    pub(super) fn flatten_display_contents(&mut self, children: &[NodeId]) -> Vec<NodeId> {
        let mut out: Vec<NodeId> = Vec::with_capacity(children.len());
        for &c in children {
            if self.is_out_of_flow(c) {
                continue;
            }
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && self.style(c).display == Display::Contents
            {
                self.box_rects.insert(c, zero_rect());
                let grand = self.dom.node(c).children.clone();
                out.extend(self.flatten_display_contents(&grand));
            } else {
                out.push(c);
            }
        }
        out
    }

    /// 把与行内内容相邻的脱流兄弟放回到行内序列中（Blink `GetInlineRun`：紧挨行内内容的
    /// 浮动与定位对象归入同一匿名块），供行内收集记下它们的静态位置。
    pub(super) fn with_adjacent_oof<'c>(
        &self,
        children: &'c [NodeId],
    ) -> std::borrow::Cow<'c, [NodeId]> {
        let adjacent = &self.boxes.adjacent;
        if adjacent.is_empty() {
            return std::borrow::Cow::Borrowed(children);
        }
        let mut out = Vec::with_capacity(children.len());
        for &child in children {
            if let Some(siblings) = adjacent.get(&child) {
                out.extend_from_slice(&siblings.before);
            }
            out.push(child);
        }
        if let Some(siblings) = children.last().and_then(|c| adjacent.get(c)) {
            out.extend_from_slice(&siblings.after);
        }
        std::borrow::Cow::Owned(out)
    }

    /// 只读版 `display: contents` 展平（用于不修改 `box_rects` 的场景）。
    pub(super) fn flatten_display_contents_readonly(&self, children: &[NodeId]) -> Vec<NodeId> {
        let mut out: Vec<NodeId> = Vec::with_capacity(children.len());
        for &c in children {
            if self.is_out_of_flow(c) {
                continue;
            }
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. })
                && self.style(c).display == Display::Contents
            {
                let grand = &self.dom.node(c).children;
                out.extend(self.flatten_display_contents_readonly(grand));
            } else {
                out.push(c);
            }
        }
        out
    }

    /// 按 `box-sizing` 将指定轴尺寸转换为内容区尺寸（CSS Box Sizing 3 §4.1）。
    pub(super) fn to_content_size(val: f64, padding_border: f64, box_sizing: BoxSizing) -> f64 {
        match box_sizing {
            BoxSizing::ContentBox => val.max(0.0),
            BoxSizing::BorderBox => (val - padding_border).max(0.0),
        }
    }

    /// 解析 `LengthOrAuto` 为像素值（尚未扣除 border-box 的 padding+border）。
    pub(super) fn resolve_length_raw(
        &self,
        len: LengthOrAuto,
        percent_base: Option<f64>,
    ) -> Option<f64> {
        match len {
            LengthOrAuto::Auto => None,
            LengthOrAuto::Px(v) => Some(v),
            LengthOrAuto::Percent(p) => percent_base.map(|b| b * p / 100.0),
            LengthOrAuto::Cqw(q) => Some(self.container_inline_width * q / 100.0),
            LengthOrAuto::Calc { percent, px } => {
                percent_base.map(|b| (b * percent / 100.0 + px).max(0.0))
            }
        }
    }

    /// 解析 `min-width` / `min-height` 对应内容区下限（不含 intrinsic 关键字时）。
    pub(super) fn resolve_min_size_content(
        &self,
        min_s: MinSize,
        percent_base: Option<f64>,
        pb: f64,
        box_sizing: BoxSizing,
        intrinsic: Option<(f64, f64)>,
    ) -> Option<f64> {
        let raw = match min_s {
            MinSize::Auto => return None,
            MinSize::Px(v) => Some(v),
            MinSize::Percent(p) => percent_base.map(|b| b * p / 100.0),
            MinSize::Cqw(q) => Some(self.container_inline_width * q / 100.0),
            MinSize::MinContent => return intrinsic.map(|(mn, _)| mn),
            MinSize::MaxContent => return intrinsic.map(|(_, mx)| mx),
        };
        raw.map(|v| Self::to_content_size(v, pb, box_sizing))
    }

    /// 解析 `max-width` / `max-height` 对应内容区上限。
    pub(super) fn resolve_max_size_content(
        &self,
        max_s: MaxSize,
        percent_base: Option<f64>,
        pb: f64,
        box_sizing: BoxSizing,
        intrinsic: Option<(f64, f64)>,
    ) -> Option<f64> {
        let raw = match max_s {
            MaxSize::None => return None,
            MaxSize::Px(v) => Some(v),
            MaxSize::Percent(p) => percent_base.map(|b| b * p / 100.0),
            MaxSize::Cqw(q) => Some(self.container_inline_width * q / 100.0),
            MaxSize::MinContent => return intrinsic.map(|(mn, _)| mn),
            MaxSize::MaxContent => return intrinsic.map(|(_, mx)| mx),
            // 可用空间取包含块扣除边框与内边距后的内容区；未知时按 max-content。
            MaxSize::FitContent => {
                return intrinsic
                    .map(|(mn, mx)| percent_base.map_or(mx, |b| mx.min(mn.max((b - pb).max(0.0)))))
            }
        };
        raw.map(|v| Self::to_content_size(v, pb, box_sizing))
    }

    /// CSS Sizing 3 §3.2：行内轴 min / max 尺寸的固有尺寸关键字按元素自身内容区的
    /// min-content / max-content 解析。排版前先求一次并缓存，避免约束阶段再次排版。
    pub(super) fn prepare_size_keywords(&mut self, id: NodeId) {
        if self.size_intrinsic.contains_key(&id) {
            return;
        }
        let style = self.style(id);
        let keyword_max = |m: MaxSize| {
            matches!(
                m,
                MaxSize::MinContent | MaxSize::MaxContent | MaxSize::FitContent
            )
        };
        let keyword_min = |m: MinSize| matches!(m, MinSize::MinContent | MinSize::MaxContent);
        let vertical = style.writing_mode.is_vertical();
        let (max_s, min_s) = if vertical {
            (style.max_height, style.min_height)
        } else {
            (style.max_width, style.min_width)
        };
        // 块容器里 `width: auto` 的表单控件按 fit-content 取宽，同样需要内容的固有宽度。
        if !keyword_max(max_s) && !keyword_min(min_s) && !self.control_fits_content(id) {
            return;
        }
        let sizes = if vertical {
            self.vertical_intrinsic_heights(id)
        } else {
            self.intrinsic_widths(id)
        };
        self.size_intrinsic.insert(id, sizes);
    }

    /// 将内容区宽度应用 `max-width` 与 `min-width` 约束（CSS 2.1 §10.4：min 优先于 max）。
    pub(super) fn clamp_content_width(
        &self,
        w: f64,
        style: &ComputedStyle,
        containing: f64,
        hp: f64,
    ) -> f64 {
        self.clamp_content_width_with(w, style, containing, hp, None)
    }

    /// 同 [`Self::clamp_content_width`]；`intrinsic` 为元素内容区的 `(min-content, max-content)`
    /// 宽度，供 `min-content` / `max-content` / `fit-content` 关键字解析。
    pub(super) fn clamp_content_width_with(
        &self,
        mut w: f64,
        style: &ComputedStyle,
        containing: f64,
        hp: f64,
        intrinsic: Option<(f64, f64)>,
    ) -> f64 {
        if let Some(max_w) = self.resolve_max_size_content(
            style.max_width,
            Some(containing),
            hp,
            style.box_sizing,
            intrinsic,
        ) {
            w = w.min(max_w);
        }
        if let Some(min_w) = self.resolve_min_size_content(
            style.min_width,
            Some(containing),
            hp,
            style.box_sizing,
            intrinsic,
        ) {
            w = w.max(min_w);
        }
        w.max(0.0)
    }

    /// 将内容区高度应用 `max-height` 与 `min-height` 约束（CSS 2.1 §10.7：min 优先于 max）。
    pub(super) fn clamp_content_height(
        &self,
        h: f64,
        style: &ComputedStyle,
        containing_h: Option<f64>,
        vp: f64,
    ) -> f64 {
        self.clamp_content_height_with(h, style, containing_h, vp, None)
    }

    /// 同 [`Self::clamp_content_height`]；`intrinsic` 为竖排元素内容区的固有高度。
    pub(super) fn clamp_content_height_with(
        &self,
        mut h: f64,
        style: &ComputedStyle,
        containing_h: Option<f64>,
        vp: f64,
        intrinsic: Option<(f64, f64)>,
    ) -> f64 {
        if let Some(max_h) = self.resolve_max_size_content(
            style.max_height,
            containing_h,
            vp,
            style.box_sizing,
            intrinsic,
        ) {
            h = h.min(max_h);
        }
        if let Some(min_h) = self.resolve_min_size_content(
            style.min_height,
            containing_h,
            vp,
            style.box_sizing,
            intrinsic,
        ) {
            h = h.max(min_h);
        }
        h.max(0.0)
    }

    /// CSS 2.2 §10.3.3–4：按最终边框盒分配行内轴外边距，不能把替换元素的 auto 当作拉伸。
    /// 两侧均为定值或剩余空间不足时，按包含块方向贴行内起始边。
    pub(super) fn flow_inline_offset(
        style: &ComputedStyle,
        [first, last]: [usize; 2],
        containing: f64,
        border: f64,
        rtl: bool,
    ) -> f64 {
        let before = style.resolved_margin(first, containing);
        let after = style.resolved_margin(last, containing);
        let free = containing - border - before - after;
        if free > 0. {
            match (style.margin_auto[first], style.margin_auto[last]) {
                (true, true) => return free / 2.,
                (true, false) => return free,
                (false, true) => return before,
                _ => {}
            }
        }
        if rtl {
            containing - border - after
        } else {
            before
        }
    }

    pub(super) fn horizontal_flow_offset(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        containing: f64,
        border: f64,
    ) -> f64 {
        let parent = self
            .dom
            .node(id)
            .parent
            .and_then(|p| self.styles.get(&p))
            .unwrap_or(style);
        Self::flow_inline_offset(
            style,
            [3, 1],
            containing,
            border,
            parent.direction == Direction::Rtl,
        )
    }

    /// 按 CSS 2.1 §10.3.3 与 §10.4 求块盒内容区宽度，并按包含块方向定位。
    pub(super) fn block_width_and_offset(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        containing: f64,
        is_bfc_root: bool,
    ) -> (f64, f64) {
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        if let Some(&w) = self.width_override.get(&id) {
            return (w, style.margin[3]);
        }
        let ml = style.resolved_margin(3, containing);
        let mr = style.resolved_margin(1, containing);
        let intrinsic = self.size_intrinsic.get(&id).copied();
        let raw_w = match self.resolve_length_raw(style.width, Some(containing)) {
            Some(v) => Self::to_content_size(v, hp, style.box_sizing),
            None => {
                let stretch = (containing - ml - mr - hp).max(0.0);
                // Blink `ShouldBlockContainerChildStretchAutoInlineSize`：表单控件不拉伸，
                // 取 fit-content = min(max-content, max(min-content, 可用宽度))。
                match intrinsic.filter(|_| self.control_fits_content(id)) {
                    Some((min, max)) => max.min(min.max(stretch)),
                    None => stretch,
                }
            }
        };
        let content_w = self.clamp_content_width_with(raw_w, style, containing, hp, intrinsic);
        let border_w = content_w + hp;

        let offset = if is_bfc_root {
            Self::flow_inline_offset(style, [3, 1], containing, border_w, false)
        } else {
            self.horizontal_flow_offset(id, style, containing, border_w)
        };
        (content_w, offset)
    }

    /// CSS Transforms 1 §2：可变换元素是块级盒与原子行内级盒。非原子行内盒（非替换元素的
    /// `display: inline`）与 `display: contents` 不受 transform 影响；行内的替换元素
    /// （img / svg / canvas / iframe）是原子行内盒，照常变换。
    pub(super) fn transformable(&self, id: NodeId) -> bool {
        match self.style(id).display {
            Display::Contents => false,
            Display::Inline => crate::images::is_replaced(self.dom.tag_name(id)),
            _ => true,
        }
    }

    /// CSS Transforms 1（§4 transform、§5 transform-origin、§6 参照盒、§9.1 2D 变换函数）：布局结束后，
    /// 按后序遍历对可变换元素的可见子树应用 2D 仿射变换
    /// （百分比 `translate` 相对自身 border box、`scale()` 与 `transform-origin`）。
    pub(super) fn apply_visual_transforms(&mut self, id: NodeId) {
        if self.reflow_absent(id) {
            return;
        }
        let display = self.style(id).display;
        if display == Display::None {
            return;
        }
        let children = self.dom.node(id).children.clone();
        for c in children {
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. }) {
                self.apply_visual_transforms(c);
            }
        }
        if !self.transformable(id) {
            return;
        }
        // 先看有没有变换再复制计算值：绝大多数元素没有变换，逐个复制整份样式很费。
        let style = self.style(id);
        if style.transforms.is_empty()
            && style.rotated_surface.is_none()
            && !style.has_general_transform()
        {
            return;
        }
        let mut style = style.clone();
        style.padding = self.resolved_padding(id);
        let Some(border_rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        // 一般变换（旋转、斜切、矩阵、独立属性、3D）按 Blink 的变换属性节点整组 `push_transform`
        // 就地绘制，L1 几何（含逐段矩形）在绘制后由 `map_general_geometry` 逐段映射。
        if self.record_general_transform(id, &style, border_rect) {
            return;
        }
        // 一般变换表示不了时，退回旧的旋转矢量表面（只描述 transform 列表与边框参照盒）。
        let surface_ok = !matches!(style.transform3d(), Some(t) if !t.surface_compatible());
        if let Some(sequence) = style.rotated_surface.as_deref().filter(|_| surface_ok) {
            if let Some((bounds, surface)) = sequence.resolve(self.dom, id, &style, border_rect) {
                self.box_rects.insert(id, bounds);
                self.rotated.insert(id, surface);
                return;
            }
            // 仍无法绘制时只映射几何：CSSOM View `getClientRects()` 把每段边框盒、
            // 每个字素簇矩形分别映射成 quad 再取包围盒，跨行行内盒与跨栏块的每一段各自映射。
            let map = |r: Rect| sequence.map_rect(&style, border_rect, r);
            self.map_subtree_geometry(id, &map);
            return;
        }
        let mut sx: f64 = 1.0;
        let mut sy: f64 = 1.0;
        let mut tx: f64 = 0.0;
        let mut ty: f64 = 0.0;
        for op in &style.transforms {
            match op {
                TransformOp::Translate(lx, ly) => {
                    let dx = lx.resolve(Some(border_rect.width));
                    let dy = ly.resolve(Some(border_rect.height));
                    tx += sx * dx;
                    ty += sy * dy;
                }
                TransformOp::Scale(fx, fy) => {
                    sx *= *fx;
                    sy *= *fy;
                }
            }
        }
        let is_identity = (sx - 1.0).abs() <= 1e-9
            && (sy - 1.0).abs() <= 1e-9
            && tx.abs() <= 1e-9
            && ty.abs() <= 1e-9;
        if is_identity {
            return;
        }
        let ox = border_rect.x + style.transform_origin[0].resolve(Some(border_rect.width));
        let oy = border_rect.y + style.transform_origin[1].resolve(Some(border_rect.height));
        let page_tx = ox * (1.0 - sx) + tx;
        let page_ty = oy * (1.0 - sy) + ty;
        // 变换层的绘制原点对齐至 CSS 像素。文字的 x 仍含行内定位余数，
        // 而 baseline_y 在进入本遍之前已对齐，故 y 只需补偿缩放中心的差。
        // 不把这份绘制偏移写入 getBoundingClientRect 与字素簇几何。
        // 纯平移时层内笔尖的分数部分可直接跨过变换边界，不引入额外取整。
        let dx = if sx == 1. && sy == 1. {
            0.
        } else {
            (border_rect.x + 0.5).floor() - border_rect.x
        };
        let dy = (border_rect.y + 0.5).floor() - border_rect.y;
        self.transform_subtree(id, sx, sy, page_tx, page_ty, [dx, (1. - sy) * dy]);
    }

    fn transform_text(&mut self, c: NodeId, [sx, sy, tx, ty]: [f64; 4], paint_delta: [f64; 2]) {
        self.display_items
            .transform(c, sx, sy, tx + paint_delta[0], ty + paint_delta[1]);
        if let Some(tc) = self.text_clusters.get_mut(&c) {
            // 只累计实际摊平到字素矩形的变换。一般变换已在逆投影中处理。
            if sx < 0. || sy < 0. {
                let flip = self.caret_mirrors.entry(c).or_default();
                flip[0] ^= sx < 0.;
                flip[1] ^= sy < 0.;
            }
            for rect_list in &mut tc.rects {
                for r in rect_list {
                    apply_affine_to_rect(r, sx, sy, tx, ty);
                }
            }
        }
    }

    /// 对整棵可见子树的 `box_rects` 与 `text_clusters` 应用轴对齐仿射变换 `(x' = sx*x + tx, y' = sy*y + ty)`。
    pub(super) fn transform_subtree(
        &mut self,
        root: NodeId,
        sx: f64,
        sy: f64,
        tx: f64,
        ty: f64,
        paint_delta: [f64; 2],
    ) {
        // 一般变换子树保持局部坐标，外层仿射并进它的矩阵。
        if self.fold_into_general(root, (sx, sy, tx, ty), paint_delta) {
            return;
        }
        self.display_items
            .transform(root, sx, sy, tx + paint_delta[0], ty + paint_delta[1]);
        let display = self.style(root).display;
        if display == Display::None {
            return;
        }
        if display != Display::Contents {
            if let Some(surface) = self.rotated.get_mut(&root) {
                surface.transform(sx, sy, tx + (1. - sx) * paint_delta[0], ty + paint_delta[1]);
            }
            if let Some(parts) = self.tracks.fragments.get_mut(&root) {
                for part in parts {
                    apply_affine_to_rect(part, sx, sy, tx, ty);
                }
            }
            if let Some(rect) = self.box_rects.get_mut(&root) {
                // 在局部坐标先对齐四边，再围绕同样对齐过的变换原点映射。
                // 嵌套变换沿用子级映射结果，不再把中间坐标强行舍入。
                let paint = self
                    .paint_boxes
                    .entry(root)
                    .or_insert_with(|| crate::frame::snapped(*rect, 1.));
                apply_affine_to_rect(
                    paint,
                    sx,
                    sy,
                    tx + (1. - sx) * paint_delta[0],
                    ty + paint_delta[1],
                );
                apply_affine_to_rect(rect, sx, sy, tx, ty);
            }
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.transform_subtree(c, sx, sy, tx, ty, paint_delta),
                NodeKind::Text(_) => self.transform_text(c, [sx, sy, tx, ty], paint_delta),
                _ => {}
            }
        }
    }
}
