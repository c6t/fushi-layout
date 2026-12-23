//! 层叠上下文与绘制阶段。对照 CSS 2.2 附录 E 与 Blink 的 PaintLayer 体系：
//!
//! - 层叠上下文的判定对应 `ComputedStyle::IsStackingContextWithoutContainment()`
//!   加上包含（containment）带来的隐式上下文；`z-index: auto` 的定位盒在 Blink 中仍是
//!   自绘图层（self-painting layer），按 0 层排序，但不收拢后代图层。
//! - 一个上下文内部按附录 E 的阶段绘制：根背景 → 负层级 → 流内块级后代背景
//!   （`PaintPhase::kBlockBackground`）→ 非定位浮动（`kFloat`，逐个原子绘制）→
//!   行内内容与行内块（`kForeground`）→ 0 层与 `auto` 定位盒 → 正层级。
//! - 层级子项在所属上下文之外绘制，不再位于中间祖先的裁剪图层内。Blink 依靠属性树
//!   为每个绘制块记录裁剪状态；这里按包含块链重放祖先的溢出裁剪：只有处在后代
//!   包含块链上的祖先才裁剪它（CSS Overflow 3 §3：overflow 裁剪包含块为该盒或其后代的内容）。
use super::{BoxScale, LayoutContext, NodeId, PaintRuns, Scene};
use crate::dom::NodeKind;
use crate::fragments::Rect;
use crate::frame::{Clip, Command};
use crate::style::{Display, FloatSide, Position};

/// 结束最近一次溢出裁剪的 `push`。按包含块链重放裁剪时，某些阶段（块背景、浮动、流内内容）
/// 在裁剪内什么也不画；空的裁剪图层合成结果为零，Blink 也不会为没有显示项的裁剪状态产生
/// 绘制块，所以紧跟 `push` 的 `pop` 连同该 `push` 一起去掉，不输出空图层。
pub(super) fn pop_clip(scene: &mut Scene) {
    if matches!(scene.commands.last(), Some(Command::Push { .. })) {
        scene.commands.pop();
    } else {
        scene.commands.push(Command::Pop);
    }
}

impl LayoutContext<'_> {
    /// 父元素是否为弹性或网格容器。其子项即使不定位，z-index 也生效。
    fn in_flex_or_grid(&self, id: NodeId) -> bool {
        self.dom
            .node(id)
            .parent
            .and_then(|n| self.styles.get(&n))
            .is_some_and(|parent| {
                matches!(parent.display, Display::Flex | Display::InlineFlex) || parent.grid.active
            })
    }

    /// CSS 2.2 §9.9.1、CSS Flexbox 1 §4.3、CSS Grid 1 §9：z-index 只对定位盒以及
    /// 弹性、网格项目生效。
    fn z_index_applies(&self, id: NodeId) -> bool {
        self.style(id).position != Position::Static || self.in_flex_or_grid(id)
    }

    /// 元素是否建立层叠上下文。
    pub(super) fn is_stacking_context(&self, id: NodeId) -> bool {
        let s = self.style(id);
        if matches!(s.display, Display::None | Display::Contents) {
            return false;
        }
        if self.dom.document_element() == Some(id) {
            return true;
        }
        // 非原子行内盒不可变换，也不受布局、绘制包含影响；行内替换元素是原子行内盒。
        let boxed = self.transformable(id);
        matches!(s.position, Position::Fixed | Position::Sticky)
            || (self.z_index_applies(id)
                && (s.z_index.is_some() || s.stacking.will_change_z_index()))
            || s.opacity < 1.
            || !s.color_filters.is_empty()
            || s.has_clip_path()
            || s.stacking.any_inline()
            || (boxed
                && (self.has_transform_group(id, s)
                    || s.stacking.any_box()
                    // CSS Conditional 5：size / inline-size 容器隐含布局包含。
                    || s.container_inline_size))
            // CSS Contain 2 §3.2/§3.3：布局、绘制包含（含 content-visibility 隐含的包含）
            // 建立层叠上下文；生效条件（Blink `IsEligibleForPaintOrLayoutContainment`）
            // 已排除非原子行内盒与表格内部盒。
            || s.contains_layout()
            || s.contains_paint()
    }

    /// 元素作为图层时的层级。`None` 表示它随所在阶段在流内绘制。
    /// 层叠上下文与 `z-index: auto` 的定位盒为 0 层，同一层级保持树序。
    pub(super) fn paint_level(&self, id: NodeId) -> Option<i32> {
        let style = self.style(id);
        if matches!(style.display, Display::None | Display::Contents) {
            return None;
        }
        if let Some(level) = style.z_index {
            if self.z_index_applies(id) {
                return Some(level);
            }
        }
        (style.position != Position::Static || self.is_stacking_context(id)).then_some(0)
    }

    /// 只有层叠上下文收拢后代图层。`auto` 定位盒与溢出裁剪盒的定位后代
    /// 仍参与外层上下文的排序。
    pub(super) fn forms_paint_group(&self, id: NodeId) -> bool {
        self.is_stacking_context(id)
    }

    /// 绘制时逐个访问的元素子节点。关闭的 `details` 只绘制 `summary`。
    fn painted_children(&self, id: NodeId) -> Vec<NodeId> {
        // `content-visibility` 跳过的内容仍排版，但不绘制（见 `overflow_layout`）。
        if self.skips_contents(id) {
            return Vec::new();
        }
        let closed =
            self.dom.tag_name(id) == Some("details") && self.dom.attr(id, "open").is_none();
        let mut out = Vec::new();
        for &child in &self.dom.node(id).children {
            // 因排版而隐藏的盒（`visibility: collapse` 的行等，见 table_collapse.rs）整棵子树不绘制。
            if !matches!(self.dom.node(child).kind, NodeKind::Element { .. })
                || self.hidden_by_layout.contains(&child)
            {
                continue;
            }
            if closed {
                if self.dom.tag_name(child) == Some("summary") {
                    out.push(child);
                    break;
                }
                continue;
            }
            out.push(child);
        }
        out
    }

    /// 非定位、不建立上下文的浮动在浮动阶段原子绘制（附录 E 第 5 步）。
    /// 弹性与网格项目的 float 不生效。
    pub(super) fn painted_as_float(&self, id: NodeId) -> bool {
        let s = self.style(id);
        s.float != FloatSide::None
            && !matches!(s.display, Display::None | Display::Contents)
            && !s.position.out_of_flow()
            && !self.in_flex_or_grid(id)
            && self.paint_level(id).is_none()
    }

    /// 溢出裁剪的绘制范围：内边距盒，只裁剪的那一轴，另一轴放开到视口或原生分页的全部页盒。
    pub(super) fn overflow_clip(&self, id: NodeId, scale: BoxScale) -> Option<Clip> {
        let style = self.style(id);
        // paint 包含两轴都裁剪（见 `overflow_layout::clip_axes`）。
        let (cx, cy) = self.clip_axes(style);
        if !cx && !cy {
            return None;
        }
        let &rect = self
            .paint_boxes
            .get(&id)
            .or_else(|| self.box_rects.get(&id))?;
        let scaled_widths = scale.widths(style.border_width);
        let [t, r, b, l] = scaled_widths;
        let mut bounds = Rect {
            x: rect.x + l,
            y: rect.y + t,
            width: (rect.width - l - r).max(0.),
            height: (rect.height - t - b).max(0.),
        };
        // 单轴溢出裁剪时，未裁剪轴不能被首屏视口截断，否则长文档滚动或经 CSS 变换移入视口的
        // 内容会在局部坐标里被误裁。扩到覆盖全部页盒与足够大的局部安全范围，再由光栅端裁到画布。
        const UNBOUNDED_CLIP_HALF: f64 = 1_000_000.0;
        if !cx {
            let x0 = self.paint_extent.x.min(-UNBOUNDED_CLIP_HALF);
            let x1 = (self.paint_extent.x + self.paint_extent.width).max(UNBOUNDED_CLIP_HALF);
            bounds.x = x0;
            bounds.width = x1 - x0;
        }
        if !cy {
            let y0 = self.paint_extent.y.min(-UNBOUNDED_CLIP_HALF);
            let y1 = (self.paint_extent.y + self.paint_extent.height).max(UNBOUNDED_CLIP_HALF);
            bounds.y = y0;
            bounds.height = y1 - y0;
        }
        let mut radii = if cx && cy {
            crate::style::inset_radii(scale.radii(style, rect), scaled_widths)
        } else {
            [[0.; 2]; 4]
        };
        // CSS Overflow 4 `overflow-clip-margin`：两轴都为 clip（或 paint 包含）时外扩裁剪框。
        if let Some((margin_bounds, margin_radii)) = self.overflow_clip_margin(
            style,
            rect,
            scaled_widths,
            scale.widths(style.padding),
            scale.radii(style, rect),
        ) {
            bounds = margin_bounds;
            radii = margin_radii;
        }
        // 无变换、无圆角的矩形溢出裁剪与背景在同一 CSS 像素边界对齐。
        // 分数裁剪会令 Skia 切换到掩码合成，连远离裁边的图标也会受影响。
        if !scale.active && radii == [[0.; 2]; 4] {
            bounds = crate::frame::snapped(bounds, 1.);
        }
        Some(Clip {
            rect: bounds,
            radii,
            transform: None,
        })
    }

    /// 从 `child` 的父元素向上直到上下文根 `root`（含），收集处在包含块链上的溢出裁剪，
    /// 由外向内压入。返回压入的层数，调用方负责弹出。
    ///
    /// 包含块的判定与 `position_layout` 一致：绝对定位找定位祖先或变换祖先，
    /// 固定定位只找变换祖先，其余取父盒。`display: contents` 不生成盒，跳过。
    fn push_clip_chain(
        &self,
        child: NodeId,
        root: NodeId,
        scale: BoxScale,
        scene: &mut Scene,
    ) -> usize {
        let mut escaping = self.style(child).position;
        let mut clippers = Vec::new();
        let mut cur = self.dom.node(child).parent;
        while let Some(ancestor) = cur {
            if self.dom.tag_name(ancestor).is_none() {
                break;
            }
            let s = self.style(ancestor);
            // 包含块判定与 `position_layout` 相同：Blink `ComputeIsAbsoluteContainer` /
            // `ComputeIsFixedContainer`（变换、滤镜、布局 / 绘制包含等）。
            let contains = s.display != Display::Contents
                && match escaping {
                    Position::Absolute => s.contains_absolute(),
                    Position::Fixed => {
                        s.contains_fixed_at(self.dom.document_element() == Some(ancestor))
                    }
                    _ => true,
                };
            if contains {
                let (cx, cy) = self.clip_axes(s);
                if cx || cy {
                    clippers.push(ancestor);
                }
                escaping = s.position;
            }
            if ancestor == root {
                break;
            }
            cur = self.dom.node(ancestor).parent;
        }
        let mut pushed = 0;
        for &ancestor in clippers.iter().rev() {
            if let Some(clip) = self.overflow_clip(ancestor, scale) {
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(clip),
                    fold: false,
                    transformed: false,
                });
                pushed += 1;
            }
        }
        pushed
    }

    /// 依次绘制上下文 `root` 收集到的图层，每个图层重放自己包含块链上的裁剪。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_layers(
        &self,
        layers: &[(i32, NodeId)],
        root: NodeId,
        canvas: NodeId,
        runs: &mut PaintRuns,
        scene: &mut Scene,
        scale: BoxScale,
    ) {
        for &(_, child) in layers {
            let pushed = self.push_clip_chain(child, root, scale, scene);
            self.paint_node(
                child,
                canvas,
                runs,
                scene,
                scale.active.then_some(scale),
                false,
                false,
            );
            for _ in 0..pushed {
                pop_clip(scene);
            }
        }
    }

    /// 附录 E 第 4 步：按树序绘制全部流内、非定位块级后代的背景与边框。
    /// 只沿 `prepaint_background` 成立的父子链下降；这些后代绘制时会收到
    /// `background_done`，不再重复绘制自身背景，也不再自行展开本阶段。
    /// 经过溢出裁剪的块时压入它的裁剪，后代背景仍受其约束。
    pub(super) fn paint_block_backgrounds(
        &self,
        id: NodeId,
        canvas: NodeId,
        scene: &mut Scene,
        scale: BoxScale,
    ) {
        if self.vector_images.contains_key(&id) {
            return;
        }
        let style = self.style(id);
        for child in self.painted_children(id) {
            if !self.prepaint_background(style, child) {
                continue;
            }
            if let Some(&rect) = self
                .paint_boxes
                .get(&child)
                .or_else(|| self.box_rects.get(&child))
            {
                // 命中区域代表整个块盒，跟随背景登记。等前景阶段才登记会盖住宿主块里的浮动。
                scene.paint_order.push(child);
                self.paint_box_surface(child, canvas, scene, scale, rect);
            }
            let clip = self.overflow_clip(child, scale);
            let clipped = clip.is_some();
            if let Some(clip) = clip {
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(clip),
                    fold: false,
                    transformed: false,
                });
            }
            self.paint_block_backgrounds(child, canvas, scene, scale);
            if clipped {
                pop_clip(scene);
            }
        }
    }

    /// 附录 E 第 5 步：在块背景之后、行内内容之前原子绘制非定位浮动。
    /// 与块背景阶段沿同一条父子链下降，前景递归遇到这些浮动时跳过。
    pub(super) fn paint_floats(
        &self,
        id: NodeId,
        canvas: NodeId,
        runs: &mut PaintRuns,
        scene: &mut Scene,
        scale: BoxScale,
    ) {
        if self.vector_images.contains_key(&id) {
            return;
        }
        let style = self.style(id);
        for child in self.painted_children(id) {
            if self.painted_as_float(child) {
                self.paint_node(
                    child,
                    canvas,
                    runs,
                    scene,
                    scale.active.then_some(scale),
                    false,
                    false,
                );
                continue;
            }
            if !self.prepaint_background(style, child) {
                continue;
            }
            let clip = self.overflow_clip(child, scale);
            let clipped = clip.is_some();
            if let Some(clip) = clip {
                scene.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(clip),
                    fold: false,
                    transformed: false,
                });
            }
            self.paint_floats(child, canvas, runs, scene, scale);
            if clipped {
                pop_clip(scene);
            }
        }
    }
}
