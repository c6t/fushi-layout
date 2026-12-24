//! 分层绘制、背景、裁剪与绘制记录。
use super::*;

impl<'a> LayoutContext<'a> {
    // 检查滚动溢出时按 CSS 像素比较末端。横排的行框可以比字身低，
    // 行内文本可能超出父元素的逻辑高度，即使外层盒本身仍在可用范围内。
    // 绘制（windows-skia 的滚动合成）与排版（经典主题 auto 滚动条，见 `overflow_layout`）共用。
    pub(super) fn scrolls_past(&self, id: NodeId, end: [f64; 2]) -> bool {
        let overflows =
            |r: &Rect| (r.x + r.width).round() > end[0] || (r.y + r.height).round() > end[1];
        self.dom.node(id).children.iter().any(|&c| {
            if let Some(tc) = self.text_clusters.get(&c) {
                tc.rects.iter().flatten().any(overflows)
            } else if let Some(cs) = self.styles.get(&c) {
                cs.display != Display::None
                    && (self.box_rects.get(&c).is_some_and(overflows)
                        || (!cs.overflow_x.clips()
                            && !cs.overflow_y.clips()
                            && self.scrolls_past(c, end)))
            } else {
                false
            }
        })
    }

    /// 布局中只暂存文字。等试排、折叠、定位和变换全部结束，再按树序画背景、边框与内容。
    pub(super) fn finish_paint(
        &mut self,
        root: NodeId,
        width: f64,
        height: f64,
        dpr: f64,
        mode: crate::frame::RasterMode,
    ) -> Scene {
        let mut runs = std::mem::take(&mut self.display_items);
        let mut scene = Scene::new(dpr, mode);
        // CSS Backgrounds 3 §2.11.2：根元素的背景（底色与图片层）是画布背景；根的底色透明且
        // 没有背景图片时，改用 body 的背景。
        let root_style = self.style(root);
        let canvas = if root_style.background_color[3] == 0
            && !crate::style::gradient::has_image(root_style)
        {
            self.dom
                .node(root)
                .children
                .iter()
                .copied()
                .find(|&c| {
                    self.dom.tag_name(c) == Some("body") && self.style(c).display != Display::None
                })
                .unwrap_or(root)
        } else {
            root
        };
        let viewport = Rect {
            x: 0.,
            y: 0.,
            width,
            height,
        };
        let color = self.style(canvas).background_color;
        // CSS Color Adjust §2.1：根元素使用深色配色时，画布底色改为 Canvas 深色
        // （Blink `StyleEngine::UpdateColorSchemeBackground`，#121212），根背景再叠在其上。
        // 根背景不透明时底色被完全覆盖，不另画。
        if self.style(root).dark_color_scheme() && color[3] != 255 {
            scene.box_item(viewport, [[0.; 2]; 4], None, [18, 18, 18, 255]);
        }
        if color[3] != 0 {
            scene.box_item(
                Rect {
                    x: 0.,
                    y: 0.,
                    width,
                    height,
                },
                [[0.; 2]; 4],
                None,
                color,
            );
        }
        scene.canvas_prefix = scene.command_count();
        // 画布背景的图片层铺满整个画布，按根元素的盒定位（各层的 background-clip 不起作用）。
        let root_box = self
            .paint_boxes
            .get(&root)
            .or_else(|| self.box_rects.get(&root))
            .copied();
        if let Some(root_box) = root_box {
            crate::style::gradient::enqueue_canvas(
                &mut scene,
                self.style(canvas),
                root_style,
                root_box,
                viewport,
            );
        }
        self.register_text_strokes(&mut runs);
        self.paint_node(root, canvas, &mut runs, &mut scene, None, false, false);
        runs.restore_visual_order(&mut scene);
        self.join_column_parts();
        scene
    }

    /// CSS 2.2 附录 E：普通流块盒的背景和边框早于同行的非定位内容绘制。
    /// 透明及变换子树、弹性项目和网格项目须整体绘制，不能将其背景移出原有层。
    pub(super) fn prepaint_background(&self, parent: &ComputedStyle, child: NodeId) -> bool {
        if matches!(parent.display, Display::Flex | Display::InlineFlex) || parent.grid.active {
            return false;
        }
        self.styles.get(&child).is_some_and(|s| {
            matches!(
                s.display,
                Display::Block | Display::Flex | Display::ListItem
            ) && s.position == crate::style::Position::Static
                && s.float == FloatSide::None
                && !self.has_transform_group(child, s)
                && s.color_filters.is_empty()
                && !s.has_effect_layer()
                && s.opacity == 1.
                && !s.has_clip_path()
                && s.table.role == crate::style::TableRole::Other
                && s.button.is_none()
        }) && !self.is_stacking_context(child)
    }

    /// 竖排行内盒逐列片段的 slice 绘制：与横排相同，只是行内轴沿 y。各片段在 y 上接回一条连续的
    /// 装饰盒再按本列裁剪；首片段保留行内起始侧（`direction: rtl` 时为下侧）的边框与圆角，
    /// 末片段保留结束侧。
    pub(super) fn paint_vertical_inline_surface(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        viewport: [f64; 2],
    ) {
        let height: f64 = parts.iter().map(|part| part.height).sum();
        let from_bottom = style.direction == Direction::Rtl;
        let mut advance = 0.;
        for (i, &part) in parts.iter().enumerate() {
            let offset = if from_bottom {
                height - advance - part.height
            } else {
                advance
            };
            advance += part.height;
            let ribbon = Rect {
                y: part.y - offset,
                height,
                ..part
            };
            let mut radii = scale.radii(style, ribbon);
            crate::style::shadow::enqueue(scene, style, part, false);
            let color = style.background_color;
            let snap = |r| {
                if scale.active {
                    r
                } else {
                    crate::frame::snapped(r, 1.)
                }
            };
            if crate::style::gradient::has_image(style) || (color[3] != 0 && radii != [[0.; 2]; 4])
            {
                let clip = snap(part);
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: clip,
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
                if color[3] != 0 {
                    scene.commands.push(Command::Box {
                        rect: snap(ribbon),
                        radii,
                        widths: None,
                        color,
                        bleed: None,
                        transformed: false,
                        // 走 Skia 光栅流水线的背景色附带浮点源色（paint_color）。
                        source: style.background_paint_color().source,
                    });
                    // 旧协议没有裁剪指令，只导出本片段的填充矩形。
                    scene
                        .legacy
                        .push(DisplayItem::FillRect { rect: clip, color });
                }
                crate::style::gradient::enqueue(
                    scene,
                    style,
                    ribbon,
                    radii,
                    scale.active,
                    viewport,
                );
                scene.commands.push(Command::Pop);
            } else if color[3] != 0 {
                let source = style.background_paint_color().source;
                scene.background_item_source(part, radii, color, source, scale.active);
            }
            crate::style::shadow::enqueue(scene, style, part, true);
            let first = i == 0;
            let last = i + 1 == parts.len();
            let (top, bottom) = if from_bottom {
                (last, first)
            } else {
                (first, last)
            };
            let mut widths = scale.widths(style.border_width);
            if !top {
                radii[0] = [0.; 2];
                radii[1] = [0.; 2];
                widths[0] = 0.;
            }
            if !bottom {
                radii[2] = [0.; 2];
                radii[3] = [0.; 2];
                widths[2] = 0.;
            }
            if widths.iter().any(|&v| v > 0.) {
                let start = scene.commands.len();
                scene.border_item(
                    part,
                    radii,
                    widths,
                    scale.edges(style.border_edges()),
                    scale.active,
                );
                scene.fill_paint_sources(start, &style.border_source_table());
            }
        }
    }

    /// CSS Fragmentation 的默认 slice 语义。行内起止边的 padding 已在
    /// record_inline_ancestors 计入；断行的切口不再额外绘制边框和圆角。
    /// `clone` 时每个片段各是完整的盒（`paint_cloned_parts`）。
    pub(super) fn paint_inline_surface(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        viewport: [f64; 2],
    ) {
        if style.columns.decoration == crate::style::BoxDecorationBreak::Clone {
            Self::paint_cloned_parts(style, scene, scale, parts, viewport);
            return;
        }
        // 单段时两种书写模式的绘制相同，只有跨列的竖排片段需要沿 y 接回。
        if style.writing_mode.is_vertical() && parts.len() > 1 {
            Self::paint_vertical_inline_surface(style, scene, scale, parts, viewport);
            return;
        }
        let width = parts.iter().map(|part| part.width).sum();
        let rtl = style.direction == Direction::Rtl;
        let from_right = scale.edges([false, rtl, false, !rtl])[1];
        let mut advance = 0.;
        for (i, &part) in parts.iter().enumerate() {
            let offset = if from_right {
                width - advance - part.width
            } else {
                advance
            };
            advance += part.width;
            // 把各片段在行内轴上接回一条连续的装饰盒，再按本行的可见区域裁剪。
            // 逐片画单侧圆角会改变抗锯齿覆盖，渐变也会在每行开头重新开始。
            let ribbon = Rect {
                x: part.x - offset,
                width,
                ..part
            };
            let mut radii = scale.radii(style, ribbon);
            crate::style::shadow::enqueue(scene, style, part, false);
            let color = style.background_color;
            if crate::style::gradient::has_image(style) || (color[3] != 0 && radii != [[0.; 2]; 4])
            {
                let snap = |r| {
                    if scale.active {
                        r
                    } else {
                        crate::frame::snapped(r, 1.)
                    }
                };
                let clip = snap(part);
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: clip,
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
                if color[3] != 0 {
                    scene.commands.push(Command::Box {
                        rect: snap(ribbon),
                        radii,
                        widths: None,
                        color,
                        bleed: None,
                        transformed: false,
                        // 走 Skia 光栅流水线的背景色附带浮点源色（paint_color）。
                        source: style.background_paint_color().source,
                    });
                    // 旧协议没有裁剪指令，只导出本片段的填充矩形。
                    scene
                        .legacy
                        .push(DisplayItem::FillRect { rect: clip, color });
                }
                crate::style::gradient::enqueue(
                    scene,
                    style,
                    ribbon,
                    radii,
                    scale.active,
                    viewport,
                );
                scene.commands.push(Command::Pop);
            } else if color[3] != 0 {
                let source = style.background_paint_color().source;
                scene.background_item_source(part, radii, color, source, scale.active);
            }
            crate::style::shadow::enqueue(scene, style, part, true);
            let first = i == 0;
            let last = i + 1 == parts.len();
            let (left, right) = if from_right {
                (last, first)
            } else {
                (first, last)
            };
            let mut widths = scale.widths(style.border_width);
            if !left {
                radii[0] = [0.; 2];
                radii[3] = [0.; 2];
                widths[3] = 0.;
            }
            if !right {
                radii[1] = [0.; 2];
                radii[2] = [0.; 2];
                widths[1] = 0.;
            }
            if widths.iter().any(|&v| v > 0.) {
                let start = scene.commands.len();
                scene.border_item(
                    part,
                    radii,
                    widths,
                    scale.edges(style.border_edges()),
                    scale.active,
                );
                scene.fill_paint_sources(start, &style.border_source_table());
            }
        }
    }

    /// CSS Fragmentation 3 §5.4：跨碎片容器的块盒逐段绘制。`slice` 先把各段在块轴上接回
    /// 未断开的整盒（背景、渐变与圆角按整盒求值），再按本段裁剪，断开处没有边框与圆角；
    /// `clone` 的每段各是一个完整的盒。`fill` 为 false 时不画背景色（根元素的背景已画到画布）。
    pub(super) fn paint_block_fragments(
        style: &ComputedStyle,
        scene: &mut Scene,
        scale: BoxScale,
        parts: &[Rect],
        fill: bool,
        viewport: [f64; 2],
    ) {
        let flow = column_layout::Flow::of(style.writing_mode);
        let clone = style.columns.decoration == crate::style::BoxDecorationBreak::Clone;
        let total: f64 = parts.iter().map(|&part| flow.size(part)).sum();
        let (start_side, end_side) = (flow.start_side(), flow.end_side());
        let color = style.background_color;
        let mut consumed = 0.;
        for (i, &part) in parts.iter().enumerate() {
            let whole = if clone {
                part
            } else {
                let start = flow.start(part) - consumed;
                flow.with_range(part, start, start + total)
            };
            consumed += flow.size(part);
            let mut radii = scale.radii(style, whole);
            // slice：断开处的一侧不画阴影，阴影在那里按盒边裁齐并延伸过断口（Blink
            // `PaintNormalBoxShadow` 的 sides_to_include、`ClipToSides`、`AdjustRectForSideClipping`）。
            // clone：每段各是完整的盒。
            let mut include = [true; 4];
            if !clone {
                include[start_side] = i == 0;
                include[end_side] = i + 1 == parts.len();
            }
            crate::style::shadow::enqueue_sides(scene, style, part, false, include);
            let painted = fill && color[3] != 0;
            if !clone
                && (crate::style::gradient::has_image(style) || (painted && radii != [[0.; 2]; 4]))
            {
                let snap = |r| {
                    if scale.active {
                        r
                    } else {
                        crate::frame::snapped(r, 1.)
                    }
                };
                let clip = snap(part);
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: clip,
                        radii: [[0.; 2]; 4],
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
                if painted {
                    scene.commands.push(Command::Box {
                        rect: snap(whole),
                        radii,
                        widths: None,
                        color,
                        bleed: None,
                        transformed: false,
                        source: style.background_paint_color().source,
                    });
                    // 旧协议没有裁剪指令，只导出本段的填充矩形。
                    scene
                        .legacy
                        .push(DisplayItem::FillRect { rect: clip, color });
                }
                crate::style::gradient::enqueue(scene, style, whole, radii, scale.active, viewport);
                scene.commands.push(Command::Pop);
            } else {
                if painted {
                    let source = style.background_paint_color().source;
                    scene.background_item_source(part, radii, color, source, scale.active);
                }
                crate::style::gradient::enqueue(scene, style, part, radii, scale.active, viewport);
            }
            crate::style::shadow::enqueue_sides(scene, style, part, true, include);
            let mut widths = scale.widths(style.border_width);
            if !clone {
                for (side, kept) in [(start_side, i == 0), (end_side, i + 1 == parts.len())] {
                    if !kept {
                        widths[side] = 0.;
                        radii[side] = [0.; 2];
                        radii[(side + 1) % 4] = [0.; 2];
                    }
                }
            }
            if widths.iter().any(|&v| v > 0.) {
                let start = scene.commands.len();
                scene.border_item(
                    part,
                    radii,
                    widths,
                    scale.edges(style.border_edges()),
                    scale.active,
                );
                scene.fill_paint_sources(start, &style.border_source_table());
            }
        }
    }

    pub(super) fn paint_box_surface(
        &self,
        id: NodeId,
        canvas: NodeId,
        scene: &mut Scene,
        scale: BoxScale,
        rect: Rect,
    ) {
        self.paint_box_decoration(id, canvas, scene, scale, rect);
        if !self.tracks.rules.is_empty() && self.surface_paints(id) {
            self.paint_column_rules(id, scene, scale, rect);
        }
    }

    fn paint_box_decoration(
        &self,
        id: NodeId,
        canvas: NodeId,
        scene: &mut Scene,
        scale: BoxScale,
        rect: Rect,
    ) {
        let style = self.style(id);
        // CSS 2.2 §17.6.1.1：`empty-cells: hide` 的空单元格不绘制背景与边框。
        // `visibility` 不是 visible 的盒、因排版隐藏的盒也不绘制自身（visibility_paint.rs）。
        if self.hides_empty_cell(id) || !self.surface_paints(id) {
            return;
        }
        if style.display == Display::Inline {
            if let Some(parts) = self.tracks.fragments.get(&id) {
                let viewport = [self.viewport_width, self.viewport_height];
                let visible;
                let parts = if let Some(slots) = self.tracks.block_slots.get(&id) {
                    visible = parts
                        .iter()
                        .enumerate()
                        .filter_map(|(i, r)| (!slots.contains(&i)).then_some(*r))
                        .collect::<Vec<_>>();
                    &visible
                } else {
                    parts
                };
                Self::paint_inline_surface(style, scene, scale, parts, viewport);
                return;
            }
        } else if style.button.is_none() && style.table.role == crate::style::TableRole::Other {
            if let Some(parts) = self.tracks.fragments.get(&id) {
                let viewport = [self.viewport_width, self.viewport_height];
                Self::paint_block_fragments(style, scene, scale, parts, id != canvas, viewport);
                return;
            }
        }
        // 有渲染 legend 的 fieldset：背景、阴影与边框画在块起始侧内收后的盒上，边框在 legend 处
        // 断开（Blink `FieldsetPainter::PaintBoxDecorationBackground`）。
        let fieldset = self.fieldset_paint(id, rect, scale);
        let rect = fieldset.as_ref().map_or(rect, |f| f.decoration);
        let transformed = scale.active;
        let start = scene.command_count();
        let scaled_widths = scale.widths(style.border_width);
        crate::style::shadow::enqueue(scene, style, rect, false);
        let radii = scale.radii(style, rect);
        // 原生主题接手背景与边框的按钮和表单控件不再绘制 CSS 背景与边框。
        let native_button =
            style.button.is_some_and(|b| b.native()) || style.control.is_some_and(|c| c.themed());
        // 单个背景盒的下标：渗色规避写在这条命令上（表格行组与分片的内联盒不做）。
        let mut background = None;
        if !native_button && id != canvas && style.background_color[3] > 0 {
            if matches!(
                style.table.role,
                crate::style::TableRole::Header
                    | crate::style::TableRole::Group
                    | crate::style::TableRole::Footer
                    | crate::style::TableRole::Row
            ) {
                self.paint_table_background(id, scene, transformed);
            } else if let Some(parts) = self.tracks.fragments.get(&id) {
                // 跨栏的块按栏分段画底色（与 fl-tree/2 的逐段矩形一致）。
                let source = style.background_paint_color().source;
                for &part in parts {
                    let (area, inner) =
                        crate::style::gradient::color_area(style, part, radii, transformed)
                            .unwrap_or((part, radii));
                    scene.background_item_source(
                        area,
                        inner,
                        style.background_color,
                        source,
                        transformed,
                    );
                }
            } else {
                let index = scene.command_count();
                // 走 Skia 光栅流水线的背景色附带浮点源色（paint_color）。
                let source = style.background_paint_color().source;
                // background-clip 为 padding-box / content-box 时底色只铺到对应的盒；
                // 渗色规避只针对铺到边框盒的背景。
                let clipped = crate::style::gradient::color_area(style, rect, radii, transformed);
                let (area, inner) = clipped.unwrap_or((rect, radii));
                scene.background_item_source(
                    area,
                    inner,
                    style.background_color,
                    source,
                    transformed,
                );
                if clipped.is_none() && scene.command_count() > index {
                    background = Some(index);
                }
            }
        }
        // 背景图片层（渐变与 url）画在底色之上、边框之下；传播到画布的背景由画布绘制。
        let viewport = [self.viewport_width, self.viewport_height];
        let parts = self.tracks.fragments.get(&id).map(Vec::as_slice);
        if id != canvas {
            for &part in parts.unwrap_or(std::slice::from_ref(&rect)) {
                crate::style::gradient::enqueue(scene, style, part, radii, transformed, viewport);
            }
        }
        // 列组与列的背景位于表格背景之上、行组背景之下（CSS 2.2 §17.5.1）。
        if style.table.role == crate::style::TableRole::Table {
            self.paint_table_columns(id, scene, transformed);
        }
        crate::style::shadow::enqueue(scene, style, rect, true);
        let [t, r, b, l] = scaled_widths;
        // FieldsetPainter：`ClipOut(ToPixelSnappedRect(legend_cutout_rect))` 之后才画边框
        // （含 border-image），legend 处的边框被挖掉。变换后的盒不在局部像素网格上，不吸附。
        let cutout = fieldset.filter(|_| {
            !native_button
                && (style.border_width.iter().any(|&w| w > 0.)
                    || style.image.border_image.source.is_some())
        });
        if let Some(f) = &cutout {
            let clip = if transformed {
                f.cutout
            } else {
                let c = f.cutout;
                let [x, y, w, h] =
                    crate::pixel_snap::to_pixel_snapped_rect([c.x, c.y, c.width, c.height]);
                Rect {
                    x: f64::from(x),
                    y: f64::from(y),
                    width: f64::from(w),
                    height: f64::from(h),
                }
            };
            scene.commands.push(Command::PushOutside {
                clip: crate::frame::Clip {
                    rect: clip,
                    radii: [[0.; 2]; 4],
                    transform: None,
                },
            });
        }
        // border-image 加载成功时取代普通边框（CSS Backgrounds 3 §6）。
        let border_image = !native_button
            && style.image.border_image.source.is_some()
            && replaced_paint::paint_border_image(scene, style, rect, transformed);
        let paints_border = !native_button
            && !border_image
            && style.border_width.iter().any(|&w| w > 0.)
            && (transformed || !self.cell_uses_table_grid(id));
        let mut border_outer = rect;
        if paints_border {
            // 折叠边框以单元格盒的边沿为中线，绘制端的环形边框从外沿向内填充。
            let outer = if style.table.collapse && style.table.role == crate::style::TableRole::Cell
            {
                Rect {
                    x: rect.x - l / 2.,
                    y: rect.y - t / 2.,
                    width: rect.width + (l + r) / 2.,
                    height: rect.height + (t + b) / 2.,
                }
            } else {
                rect
            };
            let edges = style
                .button
                .map_or_else(|| style.border_edges(), |button| button.edges(style));
            let start = scene.commands.len();
            scene.border_item(outer, radii, scaled_widths, scale.edges(edges), transformed);
            if style.button.is_none() {
                scene.fill_paint_sources(start, &style.border_source_table());
            }
            border_outer = outer;
        }
        if cutout.is_some() {
            scene.commands.push(Command::Pop);
        }
        if let Some(index) = background {
            // BoxDecorationData::ComputeBleedAvoidance：边的线型、零宽边的颜色、是否文档根元素
            // 都在这里取得；合并边框（单元格边框不由盒自己画）不算 should_paint_border。
            let edges = scale.edges(style.border_edges());
            let styles = scale.edges(style.bleed_edge_styles());
            let input = crate::paint_hints::BleedInput {
                paint_background: true,
                document_element: self.dom.document_element() == Some(id),
                paint_border: paints_border && !style.table.collapse,
                radii,
                edges: std::array::from_fn(|i| crate::paint_hints::BleedEdge {
                    width: scaled_widths[i],
                    color: edges[i].color,
                    style: styles[i],
                }),
            };
            let avoidance = crate::paint_hints::bleed_avoidance(&input);
            scene.set_background_bleed(index, avoidance, border_outer, scaled_widths, transformed);
        }
        if let Some(button) = style.button {
            button.paint(scene, rect);
        }
        if let Some(control) = style.control {
            control.paint(scene, rect, style);
        }
        if transformed {
            scene.mark_transformed(start);
        }
    }

    pub(super) fn collect_paint_layers(&self, root: NodeId, out: &mut Vec<(i32, NodeId)>) {
        if self.reflow_absent(root) {
            return;
        }
        if self.vector_images.contains_key(&root) || self.skips_contents(root) {
            return;
        }
        let closed =
            self.dom.tag_name(root) == Some("details") && self.dom.attr(root, "open").is_none();
        for &child in &self.dom.node(root).children {
            if self.dom.tag_name(child).is_none() {
                continue;
            }
            if closed && self.dom.tag_name(child) != Some("summary") {
                continue;
            }
            if self.style(child).display != Display::None {
                if let Some(level) = self.paint_level(child) {
                    out.push((level, child));
                }
                // auto 定位盒的后代仍然参与所在层叠上下文的排序。
                if !self.forms_paint_group(child) {
                    self.collect_paint_layers(child, out);
                }
            }
            if closed {
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_node(
        &self,
        id: NodeId,
        canvas: NodeId,
        runs: &mut PaintRuns,
        scene: &mut Scene,
        parent_scale: Option<BoxScale>,
        in_flow: bool,
        background_done: bool,
    ) {
        // 分页续排时本段没有排版的子树（按摘要跳过或在窗口之外）没有任何几何。
        if self.reflow_absent(id) {
            return;
        }
        if matches!(self.dom.node(id).kind, NodeKind::Text(_)) {
            if self.text_paints(id) {
                // text-shadow 是继承属性，文字节点用所在元素的计算值。
                let shadows = self
                    .dom
                    .node(id)
                    .parent
                    .and_then(|p| self.styles.get(&p))
                    .map(ComputedStyle::used_text_shadows)
                    .unwrap_or_default();
                scene.text_shadowed(runs, id, &shadows);
            }
            return;
        }
        if self.dom.tag_name(id).is_none() {
            return;
        }
        let style = self.style(id);
        if style.display == Display::None
            || self.hidden_by_layout.contains(&id)
            || self.overflow.truncated.contains(&id)
        {
            return;
        }
        let paints_self = style.visibility.paints();
        if in_flow && self.paint_level(id).is_some() {
            return;
        }
        // 非定位浮动已在所属块的浮动阶段原子绘制。
        if in_flow && self.painted_as_float(id) {
            return;
        }
        let filter_start = scene.commands.len();
        let transformable = self.transformable(id);
        if let Some(surface) = self.rotated.get(&id) {
            // iframe 作为整体表面：子文档随同一仿射嵌入（见 rotated_surface）。
            // 命中区域由 map_general_geometry 取表面自身的旋转矩形。
            scene.paint_order.push(id);
            let frame = self.subframes.get(&id).map(|frame| (frame, self.fonts));
            surface.paint(scene, style, frame);
            crate::style::svg_color::finish(scene, filter_start, &style.color_filters);
            return;
        }
        let ops = if transformable {
            style.transforms.as_slice()
        } else {
            &[]
        };
        let scale = BoxScale::descend(parent_scale, ops);
        // CSS Transforms §3：不可逆矩阵不产生可见内容，但仍保留几何记录。
        if !scale.invertible() {
            return;
        }
        let transformed = scale.active;
        // 一般变换：整棵子树在局部坐标绘制，外面包一层 push_transform。
        let group = match self.begin_general_group(id, scene) {
            transform_layout::GroupState::Skip => return,
            state => state,
        };
        // Filter Effects 1 §1 / Compositing 1 §3：滤镜 → clip-path → 透明度 → 混合模式。
        // 透明度、混合模式与背景滤镜合在外层 push_effect，滤镜在 clip-path 之内单独一层。
        let effect_box = self
            .paint_boxes
            .get(&id)
            .or_else(|| self.box_rects.get(&id))
            .copied();
        let outer = style.has_outer_effect();
        let translucent = style.opacity < 1. && !outer;
        if outer {
            let backdrop = effect_box
                .map(|rect| {
                    crate::style::fx_style::frame_ops(
                        &style.fx.backdrop,
                        style.color,
                        self.dom,
                        rect,
                        scene,
                    )
                })
                .unwrap_or_default();
            scene.commands.push(Command::PushEffect {
                opacity: style.opacity,
                blend: style.fx.blend,
                filter: Vec::new(),
                backdrop,
                clip: effect_box.map(|rect| Clip {
                    rect,
                    radii: scale.radii(style, rect),
                    transform: None,
                }),
            });
        } else if translucent {
            scene.commands.push(Command::Push {
                opacity: style.opacity,
                clip: None,
                fold: false,
                transformed: false,
            });
        }
        // clip-path 在透明组之内、背景与盒阴影之前生效，裁剪整个层叠上下文（含层级子项）。
        let shaped = style.has_clip_path() && self.push_clip_path(id, style, scale, scene);
        let filter_layer = (!style.fx.filter.is_empty()).then(|| {
            let filter = effect_box
                .map(|rect| {
                    crate::style::fx_style::frame_ops(
                        &style.fx.filter,
                        style.color,
                        self.dom,
                        rect,
                        scene,
                    )
                })
                .unwrap_or_default();
            scene.commands.push(Command::PushEffect {
                opacity: 1.,
                blend: crate::frame::BlendMode::Normal,
                filter,
                backdrop: Vec::new(),
                clip: None,
            });
            scene.commands.len() - 1
        });
        // 附录 E：负层级在根背景之后、块背景之前；0 层与正层级在全部流内内容之后。
        let mut layers = Vec::new();
        if self.forms_paint_group(id) {
            self.collect_paint_layers(id, &mut layers);
            layers.sort_by_key(|&(level, _)| level);
        }
        let first_normal = layers.partition_point(|&(level, _)| level < 0);
        let mut negatives_done = false;
        let mut phases_done = background_done;
        let mut clipped = false;
        if let Some(&rect) = self
            .paint_boxes
            .get(&id)
            .or_else(|| self.box_rects.get(&id))
        {
            if !background_done {
                scene.paint_order.push(id);
                self.paint_box_surface(id, canvas, scene, scale, rect);
            }
            self.paint_layers(&layers[..first_normal], id, canvas, runs, scene, scale);
            negatives_done = true;
            #[cfg(all(windows, feature = "windows-skia"))]
            if !style.position.out_of_flow() && !transformed && !scene.isolate_scroll {
                use crate::style::Overflow::{Auto, Scroll};
                let scroll_x = matches!(style.overflow_x, Auto | Scroll);
                let scroll_y = matches!(style.overflow_y, Auto | Scroll);
                if scroll_x || scroll_y {
                    let [t, r, b, l] = scale.widths(style.border_width);
                    let inner = Rect {
                        x: rect.x + l,
                        y: rect.y + t,
                        width: (rect.width - l - r).max(0.),
                        height: (rect.height - t - b).max(0.),
                    };
                    let right = if scroll_x {
                        (inner.x + inner.width).round()
                    } else {
                        f64::INFINITY
                    };
                    let bottom = if scroll_y {
                        (inner.y + inner.height).round()
                    } else {
                        f64::INFINITY
                    };
                    scene.isolate_scroll = scene
                        .can_composite_scroll(style.background_color[3] == 255)
                        && self.scrolls_past(id, [right, bottom]);
                }
            }
            if let Some(clip) = self.overflow_clip(id, scale) {
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(clip),
                    fold: false,
                    transformed: false,
                });
                clipped = true;
            }
            // 附录 E 第 4、5 步：流内块级后代背景，再到非定位浮动，均早于行内内容。
            if !phases_done {
                self.paint_block_backgrounds(id, canvas, scene, scale);
                self.paint_floats(id, canvas, runs, scene, scale);
                phases_done = true;
            }
            if paints_self {
                self.paint_marker(id, rect, scene);
            }
            // Blink `EmbeddedContentPainter`：visibility 不是 visible 的 iframe 不绘制子文档。
            if let Some(frame) = self.subframes.get(&id).filter(|_| paints_self) {
                // 内容盒：边框与内边距都按当前缩放换算；未变换时与排版时一样对齐到 CSS 像素网格。
                let [t, r, b, l] = scale.widths(style.border_width);
                let radii = scale.radii(style, rect);
                let inner = Rect {
                    x: rect.x + l,
                    y: rect.y + t,
                    width: (rect.width - l - r).max(0.),
                    height: (rect.height - t - b).max(0.),
                };
                let [pt, pr, pb, pl] = scale.widths(style.padding);
                let mut content = Rect {
                    x: inner.x + pl,
                    y: inner.y + pt,
                    width: (inner.width - pl - pr).max(0.),
                    height: (inner.height - pt - pb).max(0.),
                };
                if !transformed {
                    content = crate::frame::snapped(content, 1.);
                }
                let radii = crate::style::inset_radii(radii, [t + pt, r + pr, b + pb, l + pl]);
                // 负缩放（镜像）的祖先变换同样作用在子文档上：子帧绕内容盒中心翻转。内容盒与内圆角
                // 已是视口里的物理方位，圆角翻回局部方位后交给仿射，裁剪映射时再翻到物理方位。
                let [fx, fy] = scale.signs();
                let outer = [
                    fx,
                    0.,
                    0.,
                    fy,
                    if fx < 0. {
                        2. * content.x + content.width
                    } else {
                        0.
                    },
                    if fy < 0. {
                        2. * content.y + content.height
                    } else {
                        0.
                    },
                ];
                let radii = crate::frame::mirror_corners(radii, [fx < 0., fy < 0.]);
                scene.embed(frame, content, radii, self.fonts, outer);
            }
            let tag = self.dom.tag_name(id).filter(|_| paints_self);
            if matches!(tag, Some("img" | "video")) {
                // 替换元素的图片内容：object-fit / object-position 与 Blink 的源矩形收缩。
                if let Some(sel) = self.image_sources.get(&id) {
                    let content = crate::inline_svg::content_box(rect, style);
                    let natural = crate::images::Intrinsic::of_selected(self.dom, id, Some(sel));
                    replaced_paint::paint_replaced_image(
                        scene,
                        &sel.url,
                        content,
                        &natural,
                        &style.image,
                        transformed,
                    );
                }
            }
            let image = match tag {
                Some("svg") => self.vector_images.get(&id).map(String::as_str),
                _ => None,
            };
            if let Some(src) = image {
                let mut dst = crate::inline_svg::content_box(rect, style);
                if !transformed {
                    // 内联矢量容器仅对齐原点，保留 viewBox 的浮点比例。
                    dst.x = (dst.x + 0.5).floor();
                    dst.y = (dst.y + 0.5).floor();
                }
                scene.image(src, dst);
            }
        }
        if !negatives_done {
            self.paint_layers(&layers[..first_normal], id, canvas, runs, scene, scale);
        }
        if !phases_done {
            self.paint_block_backgrounds(id, canvas, scene, scale);
            self.paint_floats(id, canvas, runs, scene, scale);
        }
        if paints_self {
            scene.text_shadowed(runs, id, &style.used_text_shadows());
        }
        let children = &self.dom.node(id).children;
        if self.dom.tag_name(id) == Some("details") && self.dom.attr(id, "open").is_none() {
            if let Some(&summary) = children
                .iter()
                .find(|&&c| self.dom.tag_name(c) == Some("summary"))
            {
                self.paint_node(
                    summary,
                    canvas,
                    runs,
                    scene,
                    transformed.then_some(scale),
                    true,
                    false,
                );
            }
        } else if !self.vector_images.contains_key(&id) && !self.skips_contents(id) {
            // 内联 SVG 的图形由同一张图片绘制，不能重复作为 HTML 盒绘制。
            // 块级后代背景与浮动已在上面的阶段绘制，这里只剩前景。
            for &child in self.box_children(id) {
                self.paint_node(
                    child,
                    canvas,
                    runs,
                    scene,
                    transformed.then_some(scale),
                    true,
                    self.prepaint_background(style, child),
                );
            }
        }
        if !transformed
            && style.table.role == crate::style::TableRole::Table
            && style.table.collapse
        {
            self.paint_table_grid(id, scene);
        }
        // 图层不在本元素的裁剪图层内绘制，各自按包含块链重放裁剪。
        if clipped {
            stacking::pop_clip(scene);
        }
        self.paint_layers(&layers[first_normal..], id, canvas, runs, scene, scale);
        if filter_layer.is_some() {
            scene.commands.push(Command::Pop);
        }
        if shaped {
            scene.commands.push(Command::Pop);
        }
        if translucent || outer {
            scene.commands.push(Command::Pop);
        }
        if matches!(group, transform_layout::GroupState::Pushed) {
            scene.commands.push(Command::Pop);
        }
        // 颜色矩阵已烘焙进单幅 SVG 图片时，滤镜层不再重复运行它们。
        if crate::style::svg_color::finish(scene, filter_start, &style.color_filters) {
            if let Some(Command::PushEffect { filter, .. }) =
                filter_layer.and_then(|i| scene.commands.get_mut(i))
            {
                filter.retain(|op| !matches!(op, crate::frame::FilterOp::Matrix { .. }));
            }
        }
    }

    /// CSS Masking 1 §5：clip-path 裁剪元素自身与全部后代（含背景、盒阴影）。
    /// 局部几何先按变换前的边框盒求值，再按两轴比例映射到视口。
    /// 没有布局盒的元素暂不裁剪。返回是否压入了裁剪图层。
    pub(super) fn push_clip_path(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        scale: BoxScale,
        scene: &mut Scene,
    ) -> bool {
        use crate::{frame::PathVerb, style::clip_path::Resolved};
        let Some(&rect) = self
            .paint_boxes
            .get(&id)
            .or_else(|| self.box_rects.get(&id))
        else {
            return false;
        };
        let [sx, sy] = scale.factors();
        let Some(shape) = style.resolved_clip_path(rect.width / sx.abs(), rect.height / sy.abs())
        else {
            return false;
        };
        // 比例为负时，局部原点落在映射后矩形的另一端。
        let ox = if sx < 0. { rect.x + rect.width } else { rect.x };
        let oy = if sy < 0. {
            rect.y + rect.height
        } else {
            rect.y
        };
        let map = |[x, y]: [f64; 2]| [ox + x * sx, oy + y * sy];
        match shape {
            Resolved::RoundRect {
                rect: [x, y, w, h],
                radii,
            } => {
                let [x0, y0] = map([x, y]);
                let [x1, y1] = map([x + w, y + h]);
                let mut corners = radii.map(|[rx, ry]| [rx * sx.abs(), ry * sy.abs()]);
                if sx < 0. {
                    corners.swap(0, 1);
                    corners.swap(2, 3);
                }
                if sy < 0. {
                    corners.swap(0, 3);
                    corners.swap(1, 2);
                }
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: Rect {
                            x: x0.min(x1),
                            y: y0.min(y1),
                            width: (x1 - x0).abs(),
                            height: (y1 - y0).abs(),
                        },
                        radii: corners,
                        transform: None,
                    }),
                    fold: false,
                    transformed: false,
                });
            }
            Resolved::Path { rule, verbs } => {
                let path = verbs
                    .into_iter()
                    .map(|verb| match verb {
                        PathVerb::Move { to } => PathVerb::Move { to: map(to) },
                        PathVerb::Line { to } => PathVerb::Line { to: map(to) },
                        PathVerb::Quad { ctrl, to } => PathVerb::Quad {
                            ctrl: map(ctrl),
                            to: map(to),
                        },
                        PathVerb::Cubic { ctrl, to } => PathVerb::Cubic {
                            ctrl: ctrl.map(map),
                            to: map(to),
                        },
                        PathVerb::Close => PathVerb::Close,
                    })
                    .collect();
                scene.commands.push(Command::PushPath {
                    fill_rule: rule,
                    path,
                    antialias: true,
                });
            }
        }
        true
    }

    /// 水平平移可见子树（跳过 `display: none` 节点），用于竖排右对齐与水平外边距折叠对齐。
    pub(super) fn shift_subtree_x(&mut self, root: NodeId, dx: f64) {
        if self.reflow_absent(root) {
            return;
        }
        self.display_items.transform(root, 1., 1., dx, 0.);
        self.exclusions.shift_node(root, dx, 0.);
        if self.style(root).display == Display::None {
            return;
        }
        // display:contents 只移动子内容，元素自身没有可平移的盒。
        if self.style(root).display != Display::Contents {
            if let Some(parts) = self.tracks.fragments.get_mut(&root) {
                for part in parts {
                    part.x = snap_layout_unit(part.x + dx);
                }
            }
            if let Some(rect) = self.box_rects.get_mut(&root) {
                rect.x = snap_layout_unit(rect.x + dx);
            }
            if let Some(p) = self.oof_static.get_mut(&root) {
                if matches!(p.anchor, OofAnchor::Abs) {
                    p.dx += dx;
                }
            }
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.shift_subtree_x(c, dx),
                NodeKind::Text(_) => {
                    self.display_items.transform(c, 1., 1., dx, 0.);
                    if let Some(tc) = self.text_clusters.get_mut(&c) {
                        for rect_list in &mut tc.rects {
                            for r in rect_list {
                                r.x = snap_layout_unit(r.x + dx);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 垂直平移整个可见子树（跳过 `display: none` 节点），用于外边距折叠对齐。
    pub(super) fn shift_subtree_y(&mut self, root: NodeId, dy: f64) {
        if self.reflow_absent(root) {
            return;
        }
        self.display_items.transform(root, 1., 1., 0., dy);
        self.exclusions.shift_node(root, 0., dy);
        if self.style(root).display == Display::None {
            return;
        }
        // display:contents 只移动子内容，元素自身没有可平移的盒。
        if self.style(root).display != Display::Contents {
            if let Some(parts) = self.tracks.fragments.get_mut(&root) {
                for part in parts {
                    part.y = snap_layout_unit(part.y + dy);
                }
            }
            if let Some(rect) = self.box_rects.get_mut(&root) {
                rect.y = snap_layout_unit(rect.y + dy);
            }
            if let Some(p) = self.oof_static.get_mut(&root) {
                if matches!(p.anchor, OofAnchor::Abs) {
                    p.dy += dy;
                }
            }
        }
        let children = self.dom.node(root).children.clone();
        for c in children {
            match self.dom.node(c).kind {
                NodeKind::Element { .. } => self.shift_subtree_y(c, dy),
                NodeKind::Text(_) => {
                    self.display_items.transform(c, 1., 1., 0., dy);
                    if let Some(tc) = self.text_clusters.get_mut(&c) {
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
}
