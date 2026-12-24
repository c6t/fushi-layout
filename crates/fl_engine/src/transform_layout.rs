//! 一般变换（旋转、斜切、矩阵、3D、透视、独立属性）的布局端：
//!
//! 1. 后序遍历时（`apply_visual_transforms`）记录元素自身的 4×4 矩阵，含容器 `perspective`；
//!    子树的几何与文字保持变换前的局部坐标，绘制时整组包进 `push_transform`。
//!    外层的轴对齐变换（原有路径）遇到一般变换元素不再改写其子树，而是把自身仿射并进它的矩阵。
//! 2. 绘制前自顶向下累积矩阵，按 Blink 的展平规则求每个分组相对上一层分组的射影矩阵、
//!    背面可见性与可逆性（`prepare_general_paint`）。
//! 3. 绘制后自顶向下把 L1 几何（getBoundingClientRect）与字素簇映射为变换后四边形的包围盒，
//!    同时生成按绘制顺序排列的命中区域（`map_general_geometry`）。
//!
//! 展平规则（Blink `TransformState` / cc `TransformTree`）：从父元素进入子元素时，
//! 父元素的 `transform-style` 用值不是 `preserve-3d`，则把累积矩阵展平到 z = 0 平面再继续。
//! 同一 3D 渲染上下文内的平面按树序绘制，不做 cc 的 BSP 深度排序与平面切分。
use super::{BoxScale, LayoutContext};
use crate::{
    dom::{NodeId, NodeKind},
    fragments::Rect,
    frame::{Command, Scene},
    style::{ComputedStyle, Display},
    transform3d::{projective_inverse, projective_mul, HitMap, Matrix4, Projective},
};
use std::collections::BTreeMap;

/// 一个一般变换元素。矩阵把它的局部（变换前页面）坐标映射到父分组的坐标。
#[derive(Clone, Debug)]
pub(super) struct General {
    /// L1 几何用：精确的布局坐标。
    geometry: Matrix4,
    /// 绘制用：与 Blink 一样把带变换元素的绘制偏移取整到 CSS 像素。
    paint: Matrix4,
    /// 由 `prepare_general_paint` 求得：相对上一层变换分组的射影矩阵；`None` 表示不绘制
    /// （不可逆或背面隐藏）。
    group: Option<Projective>,
    /// 由 `prepare_general_paint` 求得：Blink 为这个元素建立独立合成层（见 `composited`）。
    layer: bool,
}

fn affine(sx: f64, sy: f64, tx: f64, ty: f64) -> Matrix4 {
    Matrix4::affine(sx, 0., 0., sy, tx, ty)
}

/// `paint_node` 对一般变换元素的处理结果。
pub(super) enum GroupState {
    /// 没有一般变换。
    None,
    /// 已压入 `push_transform`，结束时要弹出。
    Pushed,
    /// 不绘制整棵子树（不可逆或背面隐藏）。
    Skip,
}

/// Blink `CompositingReasonFinder::DirectReasonsForPaintProperties` 中与变换有关的直接合成原因。
/// 有合成层的元素由 cc 单独栅格化再交给合成器采样；没有的在所属图层里按变换矢量绘制。
///
/// - `k3DTransform` / `k3DTranslate` / `k3DRotate` / `k3DScale`：自身带 3D 变换函数或独立属性。
/// - `kTransform3DSceneLeaf`：父元素 `preserve-3d`（用值）而自身不是。
/// - `kPerspectiveWith3DDescendants` / `kPreserve3DWith3DDescendants`：`perspective`
///   （属性或 `perspective()` 函数）或 `preserve-3d` 容器的后代里有 3D 变换。
///
/// 只有 2D 旋转、斜切与 `opacity` 都不是直接原因：它们在所属图层里按变换绘制，
/// `opacity` 用设备空间的 `saveLayerAlpha`。`will-change` 与动画引擎尚不支持，不在此列。
fn composited(
    style: &ComputedStyle,
    parent_preserves: bool,
    preserves: bool,
    descendants_3d: bool,
) -> bool {
    let Some(t) = style.transform3d() else {
        return false;
    };
    t.has_3d_operation()
        || (parent_preserves && !preserves)
        || (descendants_3d && (t.has_perspective() || preserves))
}

/// 在投影前保留实际片段。跨页、分栏与折行的并集框会覆盖片段之间的其它正文。
enum HitShape {
    Single(Rect),
    Fragments(Vec<Rect>),
}

#[derive(Default)]
struct ClipStack {
    scale: Option<BoxScale>,
    mask: Option<usize>,
    boxes: Vec<(Projective, Rect)>,
}

type GeometryRegions = BTreeMap<NodeId, (HitShape, Projective, Vec<(Projective, Rect)>)>;

// 标记没有独立 DOM 盒，按列表项的平面定位朗读区域。只遍历有朗读内容的元素，
// 在消费命中区域之前完成映射，避免 pointer-events 过滤影响朗读位置。
fn map_spoken_markers(
    speech: &mut crate::style::generated::speech::Map,
    regions: &GeometryRegions,
) {
    for (id, label) in speech {
        if let Some((_, matrix, _)) = regions.get(id) {
            label.transform_marker(matrix);
        }
    }
}

impl LayoutContext<'_> {
    /// 最近的非 `display: contents` 祖先元素。容器 `perspective` 由它提供。
    fn transform_container(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = self.dom.node(id).parent;
        while let Some(p) = cur {
            match self.styles.get(&p) {
                Some(s) if s.display != Display::Contents => return Some(p),
                _ => cur = self.dom.node(p).parent,
            }
        }
        None
    }

    /// 后序遍历中记录一般变换。返回 `true` 表示已接管，原有轴对齐路径不再处理本元素。
    pub(super) fn record_general_transform(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        border: Rect,
    ) -> bool {
        let Some(spec) = style
            .transform3d()
            .filter(|t| t.is_general() || t.has_transform() && t.translation_only())
        else {
            return false;
        };
        let content = crate::inline_svg::content_box(border, style);
        let mut geometry = spec.matrix(&style.transform_origin, border, content);
        // 非布局单位的平移在视口改变时不能摊入每一个局部坐标。
        // 保留原始矩阵，避免分页或滚动后对片段边界和字形位置重复舍入。
        if !spec.is_general()
            && geometry
                .planar_translation()
                .is_some_and(|v| v.iter().all(|&x| super::snap_layout_unit(x) == x))
        {
            return false;
        }
        // 容器尚未被外层变换改写（后序遍历），它的边框盒仍是同一局部坐标。
        if let Some(container) = self.transform_container(id) {
            let perspective = self.styles[&container].transform3d().and_then(|t| {
                self.box_rects
                    .get(&container)
                    .and_then(|r| t.child_perspective(*r))
            });
            if let Some(p) = perspective {
                geometry.post_concat(&p);
            }
        }
        // Blink PaintPropertyTreeBuilder：带非平移变换的元素丢弃绘制偏移的小数部分，
        // 内容在取整后的位置绘制，变换原点随之移动。
        let dx = (border.x + 0.5).floor() - border.x;
        let dy = (border.y + 0.5).floor() - border.y;
        let paint = Matrix4::about(&geometry, [dx, dy, 0.]);
        self.general.insert(
            id,
            General {
                geometry,
                paint,
                group: None,
                layer: false,
            },
        );
        true
    }

    /// 外层轴对齐变换遇到一般变换元素时，把仿射并进它的矩阵，子树保持局部坐标。
    pub(super) fn fold_into_general(
        &mut self,
        id: NodeId,
        (sx, sy, tx, ty): (f64, f64, f64, f64),
        paint_delta: [f64; 2],
    ) -> bool {
        let Some(g) = self.general.get_mut(&id) else {
            return false;
        };
        g.geometry.post_concat(&affine(sx, sy, tx, ty));
        g.paint.post_concat(&affine(
            sx,
            sy,
            tx + (1. - sx) * paint_delta[0],
            ty + paint_delta[1],
        ));
        true
    }

    pub(super) fn has_transform_group(&self, id: NodeId, style: &ComputedStyle) -> bool {
        !style.transforms.is_empty()
            || self.rotated.contains_key(&id)
            || self.general.contains_key(&id)
            || style.transform_creates_group()
    }

    /// 绘制前自顶向下求各分组相对上一层分组的射影矩阵。
    pub(super) fn prepare_general_paint(&mut self, root: NodeId) {
        if self.general.is_empty() {
            return;
        }
        let mut out = BTreeMap::new();
        let _ = self.walk_paint(
            root,
            Matrix4::IDENTITY,
            false,
            crate::transform3d::PROJECTIVE_IDENTITY,
            &mut out,
        );
        for (id, (group, layer)) in out {
            if let Some(g) = self.general.get_mut(&id) {
                g.group = group;
                g.layer = layer;
            }
        }
    }

    /// 返回子树（含自身）里是否有带 3D 变换的元素，对应 Blink `PaintLayer::Has3DTransformedDescendant`。
    fn walk_paint(
        &self,
        id: NodeId,
        parent: Matrix4,
        parent_preserves: bool,
        group_screen: Projective,
        out: &mut BTreeMap<NodeId, (Option<Projective>, bool)>,
    ) -> bool {
        let Some(style) = self.styles.get(&id) else {
            return false;
        };
        if style.display == Display::None {
            return false;
        }
        let inherited = if parent_preserves {
            parent
        } else {
            parent.flatten()
        };
        let mut acc = inherited;
        let mut screen = group_screen;
        let mut visible = None;
        if let Some(g) = self.general.get(&id) {
            acc = inherited.mul(&g.paint);
            screen = acc.projective();
            let relative =
                projective_inverse(&group_screen).map(|inv| projective_mul(&inv, &screen));
            // CSS Transforms 2 §7：背面朝向观察者且 backface-visibility: hidden 时不绘制。
            let hidden = style.backface_hidden() && acc.is_back_face_visible();
            visible = relative.filter(|r| !hidden && projective_inverse(r).is_some());
        }
        let preserves = style.used_preserve_3d()
            && !matches!(style.display, Display::Inline | Display::Contents);
        // display: contents 不生成盒，3D 上下文穿过它延续到子元素。
        let preserves = preserves || (style.display == Display::Contents && parent_preserves);
        let mut descendants_3d = false;
        for &c in &self.dom.node(id).children {
            if matches!(self.dom.node(c).kind, NodeKind::Element { .. }) {
                descendants_3d |= self.walk_paint(c, acc, preserves, screen, out);
            }
        }
        if self.general.contains_key(&id) {
            let layer = composited(style, parent_preserves, preserves, descendants_3d);
            out.insert(id, (visible, layer));
        }
        // Blink `PaintLayer::Has3DTransform` 只看元素自己的变换（不含容器的 perspective），
        // 后代的 3D 标记只穿过 preserve-3d 的子元素向上传递。
        let own_3d = self.general.contains_key(&id)
            && style
                .transform3d()
                .is_some_and(|t| t.has_3d_operation() || t.has_perspective_function());
        own_3d || (preserves && descendants_3d)
    }

    /// `paint_node` 在绘制元素之前调用。
    pub(super) fn begin_general_group(&self, id: NodeId, scene: &mut Scene) -> GroupState {
        let Some(g) = self.general.get(&id) else {
            return GroupState::None;
        };
        let Some(matrix) = g.group else {
            return GroupState::Skip;
        };
        scene.commands.push(Command::PushTransform {
            matrix,
            layer: g.layer,
        });
        GroupState::Pushed
    }

    /// 绘制结束后把 L1 几何映射为变换后的包围盒，并生成命中区域。
    pub(super) fn map_general_geometry(
        &mut self,
        root: NodeId,
        paint_order: &[NodeId],
        source_len: usize,
        speech: &mut crate::style::generated::speech::Map,
    ) -> HitMap {
        let mut regions: GeometryRegions = BTreeMap::new();
        let mut clips = ClipStack::default();
        let mut map = HitMap::default();
        map.directions = self.caret_runs.take().directions;
        map.mirrors = std::mem::take(&mut self.caret_mirrors);
        self.walk_geometry(
            root,
            Matrix4::IDENTITY,
            false,
            &mut clips,
            &mut regions,
            &mut map,
        );
        map_spoken_markers(speech, &regions);
        for id in paint_order {
            // 按各个盒的计算值决定能否命中。不能跳过整个子树，后代可以恢复 visible 或 auto。
            let style = self.style(*id);
            if !style.pointer_events || !style.visibility.paints() {
                continue;
            }
            if let Some((shape, m, clips)) = regions.remove(id) {
                // 表单影子、伪元素和匿名盒只在排版树中。保留局部几何、变换和裁剪，
                // 将命中目标交给最近的源元素，避免把内部节点编号暴露给宿主。
                let mut target = Some(*id);
                while let Some(node) = target {
                    if node < source_len {
                        match shape {
                            HitShape::Single(rect) => map.push(node, rect, &m, &clips),
                            HitShape::Fragments(parts) => {
                                for rect in parts {
                                    map.push(node, rect, &m, &clips)
                                }
                            }
                        }
                        if let Some(frame) = self.subframes.get_mut(id) {
                            map.attach_frame(node, frame);
                        }
                        break;
                    }
                    target = self.dom.node(node).parent;
                }
            }
        }
        map.pointers = std::mem::take(&mut self.pointer_styles);
        map
    }

    /// 纯平移不改变片段的宽高。与整帧滚动一样，先在文档坐标里求包围盒，
    /// 再减去视口偏移，避免两个大坐标相减导致同一盒在滚动时伸缩。
    fn map_translated_box(&mut self, id: NodeId, delta: [f64; 2]) {
        let [sx, sy] = self.transform_scroll;
        self.map_client_box(id, |mut r| {
            r.x = (r.x + sx) + delta[0];
            r.y = (r.y + sy) + delta[1];
            Some(r)
        });
        if [sx, sy] != [0.; 2] {
            for r in self
                .box_rects
                .get_mut(&id)
                .into_iter()
                .chain(self.tracks.fragments.get_mut(&id).into_iter().flatten())
            {
                r.x -= sx;
                r.y -= sy;
            }
        }
    }

    fn walk_geometry(
        &mut self,
        id: NodeId,
        parent: Matrix4,
        parent_preserves: bool,
        clips: &mut ClipStack,
        regions: &mut GeometryRegions,
        map: &mut HitMap,
    ) {
        // 样式表与 DOM 是外部借用，取出引用后可以同时改写本上下文的几何表。
        let (styles, dom) = (self.styles, self.dom);
        let Some(style) = styles.get(&id) else {
            return;
        };
        if style.display == Display::None {
            return;
        }
        let inherited = if parent_preserves {
            parent
        } else {
            parent.flatten()
        };
        let acc = match self.general.get(&id) {
            Some(g) => inherited.mul(&g.geometry),
            None => inherited,
        };
        let screen = acc.projective();
        // 旋转表面和普通布局只求一次局部平面。命中目标的祖先即使不接受指针也会限制手势。
        let rotated = self.rotated.get(&id).map(|surface| surface.hit_shape());
        let plane = rotated
            .as_ref()
            .map_or(screen, |(_, m)| projective_mul(&screen, m));
        let identity = acc.is_identity();
        let (parent_scale, parent_mask, depth) = (clips.scale, clips.mask, clips.boxes.len());
        let ops = if self.transformable(id) {
            style.transforms.as_slice()
        } else {
            &[]
        };
        let scale = BoxScale::descend(parent_scale, ops);
        clips.scale = Some(scale);
        self.pointer_styles
            .record(dom, id, style, &plane, scale.factors());
        if scale.invertible() && style.has_clip_path() {
            if let Some(command) = self.clip_command(id, style, scale) {
                clips.mask = Some(map.add_mask(clips.mask, screen, command));
            }
        }
        // clip-path 裁自己和后代，overflow 仅裁自己的内容和后代。
        map.assign_mask(id, clips.mask);
        if let Some(local) = self.box_rects.get(&id).copied() {
            // 旋转矢量表面的 L1 已是包围盒，命中改用表面自己的局部矩形与仿射。
            let region = match rotated {
                Some((rect, _)) => (HitShape::Single(rect), plane),
                None => {
                    let shape = match self.tracks.fragments.get(&id) {
                        Some(parts) if parts.len() > 1 => HitShape::Fragments(parts.clone()),
                        _ => HitShape::Single(local),
                    };
                    (shape, screen)
                }
            };
            regions.insert(id, (region.0, region.1, clips.boxes.clone()));
            if let Some(clip) = self.overflow_clip(id, scale) {
                clips.boxes.push((screen, clip.rect));
                clips.mask = Some(map.add_overflow(clips.mask, screen, clip));
            }
            if !identity {
                if let Some(delta) = acc.planar_translation() {
                    self.map_translated_box(id, delta);
                } else {
                    self.map_client_box(id, |rect| acc.map_rect_bounds(rect));
                }
            }
        }
        let preserves = style.used_preserve_3d()
            && !matches!(style.display, Display::Inline | Display::Contents);
        let preserves = preserves || (style.display == Display::Contents && parent_preserves);
        for &c in &dom.node(id).children {
            match dom.node(c).kind {
                NodeKind::Element { .. } => {
                    self.walk_geometry(c, acc, preserves, clips, regions, map);
                }
                NodeKind::Text(_) => {
                    map.assign_mask(c, clips.mask);
                    if identity {
                        continue;
                    }
                    if let Some(tc) = self.text_clusters.get_mut(&c) {
                        map.retain_plane(c, &screen, tc);
                        for list in &mut tc.rects {
                            for r in list {
                                if let Some(mapped) = acc.map_client_rect(*r, self.transform_scroll)
                                {
                                    *r = mapped;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        clips.mask = parent_mask;
        clips.scale = parent_scale;
        clips.boxes.truncate(depth);
    }
}
