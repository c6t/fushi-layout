//! 流内子盒、匿名块与子树平移。
use super::*;

impl<'a> LayoutContext<'a> {
    /// 把子节点切分成流内条目：块级子元素各占一条，其余相邻内容合成匿名块盒。
    /// 生成盒的浮动（`float` 非 none 且不是 display: none / contents）。
    pub(super) fn is_float_box(&self, id: NodeId) -> bool {
        matches!(self.dom.node(id).kind, NodeKind::Element { .. })
            && !self.is_out_of_flow(id)
            && self.style(id).float != FloatSide::None
            && !matches!(self.style(id).display, Display::None | Display::Contents)
    }

    /// 各子节点是否为并入行内内容的浮动（Blink `LayoutBlockFlow::GetInlineRun`）：
    /// 被流内块级盒隔开的每一段「行内内容 + 浮动」里，只要有真正参与排版的行内内容，
    /// 整段（连同其中的浮动）就是一个匿名块，浮动成为行内格式化上下文里的浮动；
    /// 只有浮动的段不包进匿名块，浮动仍按块级处理。
    pub(super) fn floats_joining_inline(&self, children: &[NodeId]) -> Vec<bool> {
        let mut out = vec![false; children.len()];
        let mut run_start = 0;
        for i in 0..=children.len() {
            let boundary = children
                .get(i)
                .is_none_or(|&c| self.is_block_level(c) && !self.is_float_box(c));
            if !boundary {
                continue;
            }
            let run = &children[run_start..i];
            let has_inline = run.iter().any(|&c| {
                !self.is_float_box(c) && !self.is_block_level(c) && self.participates_in_flow(c)
            });
            if has_inline {
                for (j, &c) in run.iter().enumerate() {
                    out[run_start + j] = self.is_float_box(c);
                }
            }
            run_start = i + 1;
        }
        out
    }

    pub(super) fn flow_entries(&self, children: &[NodeId]) -> Vec<FlowEntry> {
        let mut entries: Vec<FlowEntry> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        let joins = self.floats_joining_inline(children);
        for (i, &c) in children.iter().enumerate() {
            if self.is_block_level(c) && !joins[i] {
                if !run.is_empty() {
                    entries.push(FlowEntry::Anonymous(std::mem::take(&mut run)));
                }
                entries.push(FlowEntry::Block(c));
            } else {
                run.push(c);
            }
        }
        if !run.is_empty() {
            entries.push(FlowEntry::Anonymous(run));
        }
        entries
    }

    /// 块格式化上下文：依次排版流内条目并按 CSS 2.1 §8.3.1 折叠外边距
    /// （相邻兄弟、父与首/末子、空块穿透），并按 CSS 2.1 §9.5 放置浮动、处理 `clear`
    /// 与新格式化上下文的浮动避让（排除区见 floats.rs）。
    ///
    /// 坐标一致性：外边距折叠的结果要等内容排完才知道，所以内容先排在临时原点、事后平移。
    /// BFC 里没有浮动时平移不影响结果；有浮动时，行盒与浮动必须在同一坐标下求交，于是
    /// - 本盒按预估的外边距把内容排在最终位置附近；首个内容落定后本盒的折叠外边距与预估不同、
    ///   且本盒之前已有的浮动会与平移后的内容相交时，按实际值重排本盒（Blink 在 BFC 块向偏移
    ///   解析后重新排版的对应做法）；
    /// - 每个条目按预期的折叠结果排版，事后平移量非零且会与此前的浮动错位时，在最终位置重排。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout_block_children(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        avail_y: f64,
        content_x: f64,
        content_width: f64,
        self_mt: f64,
        self_mb: f64,
        top_inset: f64,
        has_top_barrier: bool,
        has_bottom_barrier: bool,
        is_bfc_root: bool,
    ) -> FlowResult {
        let (flow_guess, restarts) = self.flow_guess.take().unwrap_or((0., 0));
        let outer_floats = self.exclusions.len();
        let entry_checkpoint = self.flow_checkpoint();
        let self_top = MarginStrut::from_margin(self_mt);
        let self_bottom = MarginStrut::from_margin(self_mb);
        // 本盒外边距的预估。BFC 根不带外边距；之前没有浮动时沿用 0（事后平移不影响结果）。
        let guess = if is_bfc_root || outer_floats == 0 {
            0.
        } else if restarts > 0 {
            flow_guess
        } else {
            self_mt
        };
        // 先在临时原点排版，最后再整体平移到本盒最终的内容区顶边。
        let temp_origin_y = avail_y + guess + top_inset;
        // 分栏容器交来的栏高：以临时原点为长条顶边（事后平移不改变相对位置）。
        let column_height = self.pending_column_height.take();
        let saved_fragmentainer = column_height.map(|height| {
            let align_lines = self.contains_float(container_id);
            if align_lines {
                self.tracks.aligned.insert(container_id);
            }
            self.fragmentainer.replace(floats::Fragmentainer {
                top: temp_origin_y,
                height,
                align_lines,
            })
        });
        let mut strut = MarginStrut::default();
        let mut top_strut = MarginStrut::default();
        let mut leading = true;
        let container = self.style(container_id);
        let balance = container.columns.active() && !container.columns.sequential();
        let inherited_space = if !has_top_barrier && matches!(container.height, LengthOrAuto::Auto)
        {
            self.horizontal_annotation_space.inherited()
        } else {
            AnnotationSpace::default()
        };
        let mut cursor: f64 = 0.0;
        let mut first_baseline_rel: Option<f64> = None;
        let mut last_baseline_rel: Option<f64> = None;
        let mut placed_nodes: Vec<NodeId> = Vec::new();
        // 最后放下的是带清除间隙的穿透空块：它的外边距不再与本盒的下外边距折叠（CSS 2.1 §8.3.1）。
        let mut cleared_through_last = false;

        let mut entries = self.flow_entries(children);
        let mut pending_marker = self.inside_marker_width(container_id);
        if pending_marker.is_some() && !matches!(entries.first(), Some(FlowEntry::Anonymous(_))) {
            entries.insert(0, FlowEntry::Anonymous(Vec::new()));
        }

        for entry in entries {
            // 分页接续排版的窗口末端：其后的兄弟属于后面的页，本段不排（page_reflow.rs）。
            if self.reflow_cuts(container_id, &entry) {
                break;
            }
            let (mut child_x, mut child_width) = (content_x, content_width);
            // 清除间隙或浮动避让把边框盒顶固定在的位置（相对临时原点）。此时上方的外边距
            // 不再与该子盒折叠。
            let mut forced_rel: Option<f64> = None;
            let child_mt = match &entry {
                FlowEntry::Block(child) => self.style(*child).resolved_margin(0, content_width),
                FlowEntry::Anonymous(_) => 0.0,
            };
            let collapses_with_self = leading && !has_top_barrier;
            if let FlowEntry::Block(child) = entry {
                let (float, clear) = {
                    let style = self.style(child);
                    (style.float, style.clear)
                };
                if float != FloatSide::None {
                    // 浮动脱离普通流；保留在平移列表中，跟随容器最终的外边距折叠结果。
                    let y = if collapses_with_self {
                        0.
                    } else {
                        cursor + strut.value()
                    };
                    let top = temp_origin_y + y;
                    // ::first-letter 的首字下沉盒按 Blink initial letter 算法放置，登记在本 BFC 的
                    // 排除区里（initial_letter.rs）；不适用时按普通浮动放置。
                    if !(self.style(child).initial_letter().is_some()
                        && self.place_initial_letter(
                            child,
                            container_id,
                            content_x,
                            content_width,
                            top,
                        ))
                    {
                        self.place_float(child, content_x, content_width, top);
                    }
                    placed_nodes.push(child);
                    continue;
                }
                let child_strut = MarginStrut::from_margin(child_mt);
                // 子盒边框盒顶的假设位置（不考虑清除）。与本盒外边距折叠时，本盒内容顶还会随
                // 该子盒的外边距移动：本盒内已放的浮动随本盒一起移动，之前已有的浮动不动。
                let (hyp_outer, hyp_inner, hyp_rel, shift) = if collapses_with_self {
                    let settled = self_top.joined(strut).value();
                    let with_child = self_top.joined(strut).joined(child_strut).value();
                    (
                        temp_origin_y - guess + with_child,
                        temp_origin_y,
                        with_child - settled,
                        settled - guess,
                    )
                } else {
                    let y = cursor + strut.joined(child_strut).value();
                    (temp_origin_y + y, temp_origin_y + y, y, 0.)
                };
                // CSS 2.1 §9.5.2：假设位置高于被清除浮动的底边时产生清除间隙，边框盒顶
                // 放在那些浮动外边距盒的最低底边。
                let n = self.exclusions.len();
                let clear_outer = self
                    .exclusions
                    .clearance_in(clear, 0..outer_floats)
                    .filter(|&c| c > hyp_outer + FLOW_EPS);
                let clear_inner = self
                    .exclusions
                    .clearance_in(clear, outer_floats..n)
                    .filter(|&c| c > hyp_inner + FLOW_EPS);
                if clear_outer.is_some() || clear_inner.is_some() {
                    let mut rel = hyp_rel;
                    if let Some(c) = clear_outer {
                        rel = rel.max(c - temp_origin_y - shift);
                    }
                    if let Some(c) = clear_inner {
                        rel = rel.max(c - temp_origin_y);
                    }
                    forced_rel = Some(rel);
                }
                // CSS 2.1 §9.5：建立独立格式化上下文的普通流块，其边框盒不能与浮动的外边距盒重叠。
                if self.establishes_independent_fc(child) && !self.exclusions.is_empty() {
                    let frame = if outer_floats > 0 { shift } else { 0. };
                    let top = match forced_rel {
                        Some(r) => temp_origin_y + r + frame,
                        None if outer_floats > 0 => hyp_outer,
                        None => hyp_inner,
                    };
                    let (x, width, pushed) =
                        self.place_beside_floats(child, content_x, content_width, top);
                    child_x = x;
                    child_width = width;
                    if let Some(t) = pushed {
                        forced_rel = Some(t - temp_origin_y - frame);
                    }
                }
            }
            // 前一兄弟留下的块轴结束侧空白加上二者之间的折叠外边距，供本条目自身的首行
            // 吸收上侧注解溢出。首个流内子块仅在起始边可折叠时继承外层空白。
            // 独立格式化上下文不借用外部空白。
            let independent_fc = match &entry {
                FlowEntry::Block(child) => self.establishes_independent_fc(*child),
                FlowEntry::Anonymous(_) => false,
            };
            self.horizontal_annotation_space = if independent_fc || balance {
                AnnotationSpace::default()
            } else if leading {
                inherited_space
            } else {
                AnnotationSpace {
                    trailing: self.horizontal_annotation_end,
                    margin: strut
                        .joined(MarginStrut::from_margin(child_mt))
                        .value()
                        .max(0.),
                }
            };
            let prev_annot_end = std::mem::take(&mut self.horizontal_annotation_end);
            let anonymous = matches!(entry, FlowEntry::Anonymous(_));
            self.anonymous_after_sibling = anonymous && !leading;
            // 首字下沉的块向下移只交给紧随其后的行内内容（initial_letter.rs）；先取到这里，
            // 本条目重排时再次交给它，其余条目不受影响。
            let letter = std::mem::take(&mut self.lines.initial_letter);
            // 排版起点：有浮动时按预期的最终位置排（行盒要在那里与浮动求交）；
            // 没有浮动时沿用临时位置，事后平移。
            let start_guess = match forced_rel {
                Some(r) => temp_origin_y + r - child_mt,
                None if self.exclusions.is_empty() => temp_origin_y + cursor,
                None if collapses_with_self => temp_origin_y - child_mt,
                None => {
                    temp_origin_y
                        + cursor
                        + strut.joined(MarginStrut::from_margin(child_mt)).value()
                        - child_mt
                }
            };
            let marker = if anonymous {
                pending_marker.take()
            } else {
                None
            };
            // 分页接续排版：完全在断点记号之前、与位置无关的兄弟块按同一视口下记下的排版摘要
            // 推进块流，不再排版（page_reflow.rs）。摘要的适用条件见 `reflow_slot`。
            let slot = if forced_rel.is_none() && marker.is_none() {
                let floats_above = self.exclusions.is_empty()
                    || (!collapses_with_self
                        && !independent_fc
                        && self.exclusions.max_bottom().is_none_or(|bottom| {
                            bottom
                                <= temp_origin_y
                                    + cursor
                                    + strut
                                        .joined(MarginStrut::from_margin(child_mt))
                                        .value()
                                        .min(0.)
                        }));
                self.reflow_slot(container_id, &entry, child_width, floats_above)
            } else {
                None
            };
            let replayed = slot.as_ref().and_then(|s| self.reflow_replay(s));
            let (res, rel_y, actual_top, nodes) = if let Some(summary) = replayed {
                // 按摘要推进：没有要平移或登记的几何，其余与排版后的处理相同。
                self.horizontal_annotation_end = summary.annotation_end;
                self.anonymous_after_sibling = summary.after_sibling;
                let res = summary.result;
                let rel_y = entry_rel_y(
                    forced_rel,
                    collapses_with_self,
                    cursor,
                    strut.joined(res.margin_top),
                );
                (res, rel_y, temp_origin_y + rel_y, Vec::new())
            } else {
                self.reflow_prepare(&entry);
                let checkpoint = self.flow_checkpoint();
                let floats_before = self.exclusions.len();
                // 跨栏后的最后一条多栏行只占容器剩余的确定块尺寸。按流内游标扣除
                // 前面的栏组、跨栏盒及已折叠的外边距，避免后半段重新从整栏高度计。
                if let FlowEntry::Block(child) = &entry {
                    if self.style(*child).columns.last_line() {
                        if let Some(height) = self.containing_block_definite_height(*child) {
                            self.height_override
                                .insert(*child, (height - cursor - strut.value()).max(0.));
                        }
                    }
                }
                let (mut res, mut actual_top) = self.layout_flow_entry(
                    container_id,
                    &entry,
                    child_x,
                    start_guess,
                    child_width,
                    (marker, letter),
                );
                let mut rel_y = entry_rel_y(
                    forced_rel,
                    collapses_with_self,
                    cursor,
                    strut.joined(res.margin_top),
                );
                let dy = temp_origin_y + rel_y - actual_top;
                let mut relaid = false;
                if dy.abs() > FLOW_EPS
                    && self
                        .exclusions
                        .reaches_below(floats_before, actual_top.min(actual_top + dy))
                {
                    // 事后平移会让已排的行盒与此前的浮动错位：在最终位置重排一次。
                    self.restore_flow(checkpoint);
                    (res, actual_top) = self.layout_flow_entry(
                        container_id,
                        &entry,
                        child_x,
                        start_guess + dy,
                        child_width,
                        (marker, letter),
                    );
                    rel_y = entry_rel_y(
                        forced_rel,
                        collapses_with_self,
                        cursor,
                        strut.joined(res.margin_top),
                    );
                    relaid = true;
                }
                if let Some(slot) =
                    slot.filter(|_| !relaid && self.exclusions.len() == floats_before)
                {
                    self.reflow_record(slot, &res);
                }
                let nodes = match entry {
                    FlowEntry::Block(child) => vec![child],
                    FlowEntry::Anonymous(nodes) => nodes,
                };
                (res, rel_y, actual_top, nodes)
            };

            // 独立格式化上下文内部的行不向外留下注解空白。空块同样隔断；只含可折叠空白、
            // 不产生行盒的匿名块并不存在，前一兄弟的空白越过它继续传递。
            if independent_fc {
                self.horizontal_annotation_end = 0.0;
            } else if anonymous && res.collapsed_through {
                self.horizontal_annotation_end = prev_annot_end;
            }
            let pending = strut.joined(res.margin_top);
            let was_leading = leading;
            if forced_rel.is_some() {
                // 清除 / 避让：此前与本盒折叠的外边距仍归本盒，子盒边框盒顶固定在 rel_y。
                if collapses_with_self {
                    top_strut = strut;
                }
                if res.collapsed_through {
                    cursor = rel_y;
                    cleared_through_last = true;
                } else {
                    cursor = rel_y + res.border_height;
                    cleared_through_last = false;
                    first_baseline_rel =
                        first_baseline_rel.or_else(|| res.first_baseline.map(|b| rel_y + b));
                    if let Some(b) = res.last_baseline {
                        last_baseline_rel = Some(rel_y + b);
                    }
                }
                strut = res.margin_bottom;
                leading = false;
            } else if res.collapsed_through {
                // 穿透块的位置：假设它有下边框时上边框边应在的位置。
                strut = pending.joined(res.margin_bottom);
            } else {
                if collapses_with_self {
                    // 首个非空子盒的上外边距与本盒上外边距相邻，并入本盒向上传递。
                    top_strut = pending;
                }
                cursor = rel_y + res.border_height;
                strut = res.margin_bottom;
                leading = false;
                cleared_through_last = false;
                first_baseline_rel =
                    first_baseline_rel.or_else(|| res.first_baseline.map(|b| rel_y + b));
                if let Some(b) = res.last_baseline {
                    last_baseline_rel = Some(rel_y + b);
                }
            }
            let dy = temp_origin_y + rel_y - actual_top;
            if dy.abs() > 1e-9 {
                self.shift_nodes_y(&nodes, dy);
            }
            placed_nodes.extend(nodes);

            // 本盒的折叠上外边距在首个内容处落定。与预估不同、且之前已有的浮动会与平移后的
            // 内容相交时，按实际值重排本盒。
            if was_leading && !leading && !is_bfc_root && !has_top_barrier && restarts < 2 {
                let settled = self_top.joined(top_strut).value();
                let shift = settled - guess;
                if outer_floats > 0
                    && shift.abs() > FLOW_EPS
                    && self
                        .exclusions
                        .reaches_below(outer_floats, temp_origin_y.min(temp_origin_y + shift))
                {
                    self.restore_flow(entry_checkpoint);
                    self.flow_guess = Some((settled, restarts + 1));
                    if let Some(saved) = saved_fragmentainer {
                        self.fragmentainer = saved;
                        self.pending_column_height = column_height;
                    }
                    return self.layout_block_children(
                        container_id,
                        children,
                        avail_y,
                        content_x,
                        content_width,
                        self_mt,
                        self_mb,
                        top_inset,
                        has_top_barrier,
                        has_bottom_barrier,
                        is_bfc_root,
                    );
                }
            }
        }

        // 末子的下外边距被本盒结束侧内边距挡在盒内时，同样是后继可借用的空白。
        if has_bottom_barrier && !leading {
            self.horizontal_annotation_end += strut.value().max(0.0);
        }
        // 传入值只属于本层条目，不能残留给外层后续的行内内容。
        self.horizontal_annotation_space = Default::default();

        let (eff_mt, eff_mb, content_height) = if leading {
            if !has_top_barrier {
                (self_top.joined(strut), self_bottom, 0.0)
            } else if !has_bottom_barrier {
                (self_top, self_bottom.joined(strut), 0.0)
            } else {
                (self_top, self_bottom, strut.value().max(0.0))
            }
        } else {
            let mt = if has_top_barrier {
                self_top
            } else {
                self_top.joined(top_strut)
            };
            if has_bottom_barrier || cleared_through_last {
                (mt, self_bottom, (cursor + strut.value()).max(0.0))
            } else {
                (mt, self_bottom.joined(strut), cursor)
            }
        };

        // 建立 BFC 的盒子在自动高度中包含本格式化上下文内全部浮动的外边距盒。
        let content_height = if is_bfc_root || self.establishes_independent_fc(container_id) {
            content_height.max(
                self.exclusions
                    .max_bottom()
                    .map_or(0., |bottom| bottom - temp_origin_y),
            )
        } else {
            content_height
        };
        let box_y = if is_bfc_root {
            avail_y
        } else {
            avail_y + eff_mt.value()
        };
        let shift_y = (box_y + top_inset) - temp_origin_y;
        if shift_y.abs() > 1e-9 {
            self.shift_nodes_y(&placed_nodes, shift_y);
        }
        if let Some(saved) = saved_fragmentainer {
            self.fragmentainer = saved;
        }

        FlowResult {
            box_y,
            content_height,
            margin_top: eff_mt,
            margin_bottom: eff_mb,
            end_strut: if leading {
                MarginStrut::default()
            } else {
                strut
            },
            content_collapsible: leading && content_height == 0.,
            first_baseline: first_baseline_rel.map(|b| box_y + top_inset + b),
            last_baseline: last_baseline_rel.map(|b| box_y + top_inset + b),
        }
    }

    /// 排版一个流内条目，返回结果与其边框盒（匿名块为行盒）实际的顶边。
    /// `lead`：交给匿名块首行的（列表标记宽度，首字下沉的块向下移）。
    pub(super) fn layout_flow_entry(
        &mut self,
        container_id: NodeId,
        entry: &FlowEntry,
        x: f64,
        y: f64,
        width: f64,
        (marker, letter): (Option<f64>, Option<f64>),
    ) -> (BlockResult, f64) {
        match entry {
            FlowEntry::Block(child) => {
                let r = self.layout_block(*child, x, y, width, false);
                let top = self.box_rects[child].y;
                (r, top)
            }
            FlowEntry::Anonymous(nodes) => {
                self.lines.initial_letter = letter;
                let r = self.layout_anonymous_block_with_marker(
                    container_id,
                    nodes,
                    x,
                    y,
                    width,
                    marker,
                );
                // 行内内容为空时规划没有取走：作废，不留给后面的条目。
                self.lines.initial_letter = None;
                (r, y)
            }
        }
    }

    /// 匿名块盒：只做行内格式化，没有外边距 / 边框 / 内边距，也不进转储。
    pub(super) fn layout_anonymous_block(
        &mut self,
        container_id: NodeId,
        nodes: &[NodeId],
        content_x: f64,
        top_y: f64,
        content_width: f64,
    ) -> BlockResult {
        self.layout_anonymous_block_with_marker(
            container_id,
            nodes,
            content_x,
            top_y,
            content_width,
            None,
        )
    }

    pub(super) fn layout_anonymous_block_with_marker(
        &mut self,
        container_id: NodeId,
        nodes: &[NodeId],
        content_x: f64,
        top_y: f64,
        content_width: f64,
        marker_width: Option<f64>,
    ) -> BlockResult {
        let r = self.layout_inline_children_with_marker(
            container_id,
            nodes,
            content_x,
            top_y,
            content_width,
            marker_width,
        );
        BlockResult {
            border_height: snap_layout_unit(r.height),
            margin_top: MarginStrut::default(),
            margin_bottom: MarginStrut::default(),
            collapsed_through: r.line_count == 0,
            first_baseline: r.first_baseline.map(|b| b - top_y),
            last_baseline: r.last_baseline.map(|b| b - top_y),
        }
    }

    /// 垂直平移一组兄弟节点（元素整棵子树，或文本节点自身的字素簇矩形）。
    pub(super) fn shift_nodes_y(&mut self, nodes: &[NodeId], dy: f64) {
        for &n in nodes {
            match self.dom.node(n).kind {
                NodeKind::Element { .. } => self.shift_subtree_y(n, dy),
                NodeKind::Text(_) => {
                    self.display_items.transform(n, 1., 1., 0., dy);
                    if let Some(tc) = self.text_clusters.get_mut(&n) {
                        for rect_list in &mut tc.rects {
                            for r in rect_list {
                                r.y = snap_layout_unit(r.y + dy);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 水平 / 竖直平移一组兄弟节点（元素整棵子树或文本节点的字素簇矩形）。
    pub(super) fn shift_nodes(&mut self, nodes: &[NodeId], dx: f64, dy: f64) {
        for &n in nodes {
            match self.dom.node(n).kind {
                NodeKind::Element { .. } => {
                    if dx.abs() > 1e-9 {
                        self.shift_subtree_x(n, dx);
                    }
                    if dy.abs() > 1e-9 {
                        self.shift_subtree_y(n, dy);
                    }
                }
                NodeKind::Text(_) => {
                    self.display_items.transform(n, 1., 1., dx, dy);
                    if let Some(tc) = self.text_clusters.get_mut(&n) {
                        for rect_list in &mut tc.rects {
                            for r in rect_list {
                                r.x = snap_layout_unit(r.x + dx);
                                r.y = snap_layout_unit(r.y + dy);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
