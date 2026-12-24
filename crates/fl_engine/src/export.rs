//! 兼容输出与 fl-tree/2 适配层。只有导出时才计算元素路径、文本下标和转储元数据。
//!
//! 这是 fl_engine 里唯一依赖 `fl_tree` 的模块（Issue #58）：布局只产出引擎自己的
//! [`FragmentTree`]，对照格式的类型与版本号都只在这里出现。

use crate::display_list::DisplayList;
use crate::dom::{NodeId, NodeKind};
use crate::fragments::{FragmentTree, Rect};
use crate::layout::LayoutConfig;
use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Size, TextRun, SCHEMA};

/// 排版引擎完整输出：显示列表 + L1 布局树转储 + 脚本几何补充。
#[derive(Debug, Clone)]
pub struct LayoutOutput {
    pub display_list: DisplayList,
    pub layout_dump: LayoutDump,
    /// 按绘制顺序排列的命中区域。带旋转、斜切或透视的元素按变换后的实际形状命中，
    /// 而不是 `layout_dump` 里的轴对齐包围盒（CSS Transforms 1 §6）。
    pub hit_map: crate::transform3d::HitMap,
    /// 不进 `fl-tree` 公共契约（`crates/fl_tree`）的补充几何，供脚本的 CSSOM View 查询（`script_layout.rs`）。
    pub script_geometry: ScriptGeometry,
}

/// 已绘制子文档的宿主快照。保留一份已有的导出结果，不在坐标变换模块生成对照树。
#[derive(Clone, Debug)]
pub struct EmbeddedDocument {
    pub ordinal: usize,
    pub dom: crate::dom::DomTree,
    /// 变换、裁剪和滚动范围均来自同一帧。旧绘制条目已移入父文档，避免重复持有。
    pub layout: LayoutOutput,
    pub styles: std::collections::BTreeMap<crate::dom::NodeId, crate::style::ComputedStyle>,
}

/// 脚本几何补充，键为源 DOM 节点（排版前的文档节点，生成内容不在其中）。
#[derive(Debug, Clone, Default)]
pub struct ScriptGeometry {
    /// 跨多个片段的盒的各片段 border box：行内元素折行时每个行盒片段一个（含首尾片段的
    /// 行内边距 / 边框，即 Blink `LayoutInline::AbsoluteQuads` 的逐片段矩形），块盒跨列时
    /// 每列一个。只有一个片段的盒不列出（`getClientRects` 用 border box）。
    pub fragments: std::collections::BTreeMap<NodeId, Vec<Rect>>,
    /// 滚动容器实际采用的滚动偏移（夹取后），见 `scroll_offset.rs`。
    pub scroll_offsets: std::collections::BTreeMap<NodeId, [f64; 2]>,
    /// 各滚动容器的滚动位置取值区间 `[[x_min, x_max], [y_min, y_max]]`（滚动原点在右 / 下侧的
    /// 轴取非正值，见 `scroll_offset::scroll_origin`）。
    pub scroll_ranges: std::collections::BTreeMap<NodeId, [[f64; 2]; 2]>,
    /// 各滚动容器的可滚动溢出尺寸（`scrollWidth` / `scrollHeight`，Blink
    /// `PaintLayerScrollableArea::ScrollWidth`）。
    pub scroll_sizes: std::collections::BTreeMap<NodeId, [f64; 2]>,
    /// 各滚动容器的滚动条与稳定槽（物理上、右、下、左；只列非零的），见 `scroll_offset.rs`。
    pub scrollbars: std::collections::BTreeMap<NodeId, [f64; 4]>,
    /// 视觉变换（`transform` 及独立变换属性）作用之前的 border box（已含滚动平移）。CSS Transforms 1
    /// §1：变换不影响布局，`offset*` / `client*` 与 `width` / `height` 的已解析值取布局盒（Blink
    /// `LayoutBox` 的几何），只有 `getBoundingClientRect` / `getClientRects` 取变换后的包围盒。
    pub layout_rects: std::collections::BTreeMap<NodeId, Rect>,
    /// 视口实际采用的滚动位置（`window.scrollX` / `scrollY`）。
    pub viewport_scroll: [f64; 2],
    /// 视口的滚动位置取值区间。
    pub viewport_scroll_range: [[f64; 2]; 2],
    /// 根元素传播后的实际主书写模式（CSS Writing Modes 3 §8），供宿主连续滚动与章节度量使用。
    pub principal_writing_mode: crate::style::WritingMode,
}

impl From<Rect> for fl_tree::Rect {
    fn from(r: Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

impl From<fl_tree::Rect> for Rect {
    fn from(r: fl_tree::Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

pub(crate) fn dump(cfg: &LayoutConfig, mut tree: FragmentTree<'_>) -> LayoutDump {
    let root = tree.root;
    LayoutDump {
        schema: SCHEMA.to_owned(),
        meta: DumpMeta {
            engine: format!("fushi-layout/{}", env!("CARGO_PKG_VERSION")),
            case_id: cfg.case_id.clone(),
            variant: cfg.variant.clone(),
            viewport: Size {
                width: cfg.viewport_width,
                height: cfg.viewport_height,
            },
            device_pixel_ratio: cfg.device_pixel_ratio,
        },
        root: build_box_node(&mut tree, root, String::new()),
    }
}

fn build_box_node(tree: &mut FragmentTree<'_>, id: NodeId, path: String) -> BoxNode {
    let dom = tree.dom;
    let mut texts = Vec::new();
    let mut children = Vec::new();
    for (node_index, &child) in dom.node(id).children.iter().enumerate() {
        match &dom.node(child).kind {
            NodeKind::Text(_) => {
                // 初始化阶段已排除不可导出的文本。转移原有字符串，避免每个字素再分配一次。
                let Some(text) = tree.text_clusters.remove(&child) else {
                    continue;
                };
                debug_assert_eq!(text.slices.len(), text.rects.len());
                let clusters = text
                    .slices
                    .into_iter()
                    .zip(text.rects)
                    .map(|(slice, rects)| Cluster {
                        offset: slice.utf16_offset,
                        text: slice.text,
                        rects: rects.into_iter().map(Into::into).collect(),
                    })
                    .collect();
                texts.push(TextRun {
                    node_index: node_index as u32,
                    clusters,
                });
            }
            NodeKind::Element { .. } => {
                // 标记层序的元素不计入路径，文本下标仍按全部 DOM 子节点计算。
                if dom
                    .attr(child, crate::script_layout::MATRIX_LAYER_MARKER)
                    .is_some()
                {
                    continue;
                }
                let index = children.len();
                let child_path = if path.is_empty() {
                    index.to_string()
                } else {
                    format!("{path}/{index}")
                };
                children.push(build_box_node(tree, child, child_path));
            }
            _ => {}
        }
    }
    // 逐段矩形（Issue #43）：两段及以上才输出，与参考端 `getClientRects().length > 1` 的规则一致。
    let fragments = match tree.box_fragments.remove(&id) {
        Some(parts) if parts.len() >= 2 => parts.into_iter().map(Into::into).collect(),
        _ => Vec::new(),
    };
    BoxNode {
        path,
        tag: dom.tag_name(id).unwrap_or_default().to_owned(),
        rect: tree.box_rects.get(&id).copied().unwrap_or_default().into(),
        fragments,
        texts,
        children,
    }
}

/// 静态页的视口平移方案。仅保留可整体移动的图元，其他页面继续走完整排版。
#[derive(Debug, Clone)]
pub struct ScrollPlan {
    smooth: bool,
    canvas: usize,
    pub(crate) base_scroll: [f64; 2],
    pub(crate) viewport: [u32; 2],
    // 未生成盒的节点（例如 head）必须保留原来的零矩形。
    stationary: std::collections::HashSet<String>,
    fixed_ids: std::collections::HashSet<NodeId>,
}

impl ScrollPlan {
    /// 根元素控制视口 scroll-behavior。脚本滚动和 CSSOM 共享同一轮级联结果。
    pub fn smooth(&self) -> bool {
        self.smooth
    }

    pub(crate) fn build(
        dom: &crate::dom::DomTree,
        styles: &std::collections::BTreeMap<NodeId, crate::style::ComputedStyle>,
        layout: &LayoutOutput,
        frame: &crate::frame::Frame,
        canvas: usize,
    ) -> Option<Self> {
        use crate::frame::Command;
        if layout.script_geometry.viewport_scroll_range == [[0.; 2]; 2]
            || !frame.images.is_empty()
            || !styles.values().all(|s| s.follows_viewport_scroll())
            || !frame.commands.iter().all(|c| match c {
                // 非整数平移使 transformed 为真。滚动仍需通过像素相位校验。
                // 背景内缩与裁切只依赖盒的相对尺寸和后续命令数。
                Command::Box { .. }
                | Command::GlyphRun { .. }
                | Command::GlyphStroke { .. }
                | Command::Pop => true,
                // 局部原点已由矩阵移动过。其平移与视口平移可交换，移动图元即可。
                Command::PushTransform {
                    matrix: m,
                    layer: false,
                } => {
                    *m == [1., 0., m[2], 0., 1., m[5], 0., 0., 1.]
                        && m[2].is_finite()
                        && m[5].is_finite()
                }
                _ => false,
            })
        {
            return None;
        }
        let mut fixed_ids = std::collections::HashSet::new();
        let stationary = crate::script_layout::element_paths(dom)
            .into_iter()
            .filter_map(|(path, id)| {
                let present = layout.script_geometry.layout_rects.contains_key(&id)
                    && styles.get(&id).is_some_and(|s| {
                        !matches!(
                            s.display,
                            crate::style::Display::Contents | crate::style::Display::None
                        )
                    });
                if !present {
                    fixed_ids.insert(id);
                }
                (!present).then_some(path)
            })
            .collect();
        Some(Self {
            smooth: dom
                .document_element()
                .and_then(|id| styles.get(&id))
                .is_some_and(|style| style.overflow_ext.scroll_smooth),
            canvas,
            base_scroll: layout.script_geometry.viewport_scroll,
            viewport: frame.viewport.map(|x| (x * frame.dpr).round() as u32),
            stationary,
            fixed_ids,
        })
    }

    fn translate_frame(&self, frame: &mut crate::frame::Frame, dx: f64, dy: f64) -> Option<()> {
        use crate::frame::Command;
        for command in frame.commands.iter_mut().skip(self.canvas) {
            match command {
                Command::PushTransform { .. } | Command::Pop => {}
                Command::Box { rect, .. } => {
                    rect.x += dx;
                    rect.y += dy;
                }
                Command::GlyphRun { glyphs, .. } | Command::GlyphStroke { glyphs, .. } => {
                    for g in glyphs {
                        g.x += dx;
                        g.y += dy;
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }

    /// 生成与原画布同像素相位的可见矩形。仅裁切可整体平移的静态帧。
    pub fn strip(
        &self,
        frame: &crate::frame::Frame,
        [x, y, w, h]: [f64; 4],
    ) -> Option<crate::frame::Frame> {
        if x < 0.
            || y < 0.
            || w <= 0.
            || h <= 0.
            || x + w > frame.viewport[0]
            || y + h > frame.viewport[1]
            || [x, y, w, h]
                .iter()
                .any(|v| !v.is_finite() || v.fract() != 0. || (*v * frame.dpr).fract() != 0.)
        {
            return None;
        }
        let mut clipped = frame.clone();
        self.translate_frame(&mut clipped, -x, -y)?;
        clipped.viewport = [w, h];
        Some(clipped)
    }

    /// 只在像素相位不变时复用。调用方传入同一快照的几何与帧，不修改原有快照。
    pub fn project(
        &self,
        source: &LayoutOutput,
        frame: &crate::frame::Frame,
        to: [f64; 2],
    ) -> Option<(LayoutOutput, crate::frame::Frame)> {
        let mut out = source.clone();
        let moved = self.project_into(source, frame, to, &mut out)?;
        Some((out, moved))
    }

    /// 静态滚动预取与正式滚动复用同一相位和边界校验，均从原始帧计算。
    pub fn project_frame(
        &self,
        source: &LayoutOutput,
        frame: &crate::frame::Frame,
        to: [f64; 2],
    ) -> Option<crate::frame::Frame> {
        let geometry = &source.script_geometry;
        let [x, y] = geometry.viewport_scroll;
        let (dx, dy) = (x - to[0], y - to[1]);
        if [dx, dy]
            .iter()
            .any(|v| !v.is_finite() || v.fract() != 0. || (*v * frame.dpr).fract() != 0.)
            || to
                .iter()
                .zip(geometry.viewport_scroll_range)
                .any(|(&v, [lo, hi])| v < lo || v > hi)
        {
            return None;
        }
        let mut moved = frame.clone();
        self.translate_frame(&mut moved, dx, dy)?;
        Some(moved)
    }

    /// 在同一份原始布局的副本或上次投影上重写坐标。任何相位或命令校验失败都保留原状态。
    /// 坐标始终取自 source，避免小数字形在来回滚动时累积舍入误差。
    pub fn project_into(
        &self,
        source: &LayoutOutput,
        frame: &crate::frame::Frame,
        to: [f64; 2],
        out: &mut LayoutOutput,
    ) -> Option<crate::frame::Frame> {
        let moved = self.project_frame(source, frame, to)?;
        let geometry = &source.script_geometry;
        let [x, y] = geometry.viewport_scroll;
        let (dx, dy) = (x - to[0], y - to[1]);
        let dst = &out.display_list.items;
        let src = &source.display_list.items;
        if dst.len() != src.len()
            || dst
                .iter()
                .zip(src)
                .any(|(a, b)| std::mem::discriminant(a) != std::mem::discriminant(b))
        {
            return None;
        }
        self.position_display(source, out, dx, dy);
        self.position_tree(&source.layout_dump.root, &mut out.layout_dump.root, dx, dy);
        out.hit_map.clone_from(&source.hit_map);
        out.hit_map.translate_viewport(dx, dy);
        let g = &mut out.script_geometry;
        g.viewport_scroll = to;
        for ((id, r), original) in g
            .layout_rects
            .iter_mut()
            .zip(geometry.layout_rects.values())
        {
            if !self.fixed_ids.contains(id) {
                r.x = original.x + dx;
                r.y = original.y + dy;
            }
        }
        for ((id, rects), original) in g.fragments.iter_mut().zip(geometry.fragments.values()) {
            if !self.fixed_ids.contains(id) {
                for (r, base) in rects.iter_mut().zip(original) {
                    r.x = base.x + dx;
                    r.y = base.y + dy;
                }
            }
        }
        Some(moved)
    }

    fn position_display(&self, source: &LayoutOutput, out: &mut LayoutOutput, dx: f64, dy: f64) {
        use crate::display_list::DisplayItem::*;
        for (item, base) in out
            .display_list
            .items
            .iter_mut()
            .zip(&source.display_list.items)
            .skip(self.canvas)
        {
            match (item, base) {
                (FillRect { rect: r, .. }, FillRect { rect: b, .. })
                | (BorderRect { rect: r, .. }, BorderRect { rect: b, .. }) => {
                    r.x = b.x + dx;
                    r.y = b.y + dy;
                }
                (
                    GlyphRun {
                        baseline_y, glyphs, ..
                    },
                    GlyphRun {
                        baseline_y: y,
                        glyphs: gs,
                        ..
                    },
                ) => {
                    *baseline_y = y + dy;
                    for (g, original) in glyphs.iter_mut().zip(gs) {
                        g.x = original.x + dx;
                        g.y = original.y + dy;
                    }
                }
                (TextDecoration { x, y, .. }, TextDecoration { x: u, y: v, .. }) => {
                    *x = u + dx;
                    *y = v + dy;
                }
                _ => unreachable!("投影副本必须属于同一份排版"),
            }
        }
    }

    fn position_tree(&self, source: &BoxNode, out: &mut BoxNode, dx: f64, dy: f64) {
        let shift = |r: &mut fl_tree::Rect, b: &fl_tree::Rect| {
            r.x = b.x + dx;
            r.y = b.y + dy;
        };
        let mut stack = vec![(out, source)];
        while let Some((node, base)) = stack.pop() {
            if !self.stationary.contains(&node.path) {
                shift(&mut node.rect, &base.rect);
                for (r, b) in node.fragments.iter_mut().zip(&base.fragments) {
                    shift(r, b);
                }
            }
            for (run, original) in node.texts.iter_mut().zip(&base.texts) {
                for (c, origin) in run.clusters.iter_mut().zip(&original.clusters) {
                    for (r, b) in c.rects.iter_mut().zip(&origin.rects) {
                        shift(r, b);
                    }
                }
            }
            stack.extend(node.children.iter_mut().zip(&base.children));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::DomTree;
    use crate::fragments::TextNodeClusters;
    use crate::text::segment_graphemes;
    use std::collections::BTreeMap;

    #[test]
    fn preserves_tree_paths_text_indices_offsets_and_all_rects() {
        let dom = DomTree::parse(
            "<html><head><style data-fl-matrix-layer-order></style><title>标题</title></head>\
             <body><p><!--注--><i></i>𠮷e\u{301}</p><div></div></body></html>",
        );
        let root = dom.document_element().unwrap();
        let body = dom.node(root).children[1];
        let p = dom.node(body).children[0];
        let text = dom.node(p).children[2];
        let first = Rect {
            x: 1.25,
            y: 2.0,
            width: 3.5,
            height: 4.0,
        };
        let second = Rect {
            x: 0.,
            y: 6.,
            ..first
        };
        let tree = FragmentTree {
            dom: &dom,
            root,
            box_rects: BTreeMap::from([(p, first)]),
            box_fragments: BTreeMap::new(),
            text_clusters: BTreeMap::from([(
                text,
                TextNodeClusters {
                    slices: segment_graphemes("𠮷e\u{301}"),
                    rects: vec![vec![], vec![first, second]],
                },
            )]),
        };
        let cfg = LayoutConfig {
            case_id: "export.html".to_owned(),
            variant: "w360-h640-dpr2-f16-lhnormal-hor-light-s1-step3".to_owned(),
            viewport_width: 360.0,
            viewport_height: 640.0,
            device_pixel_ratio: 2.0,
            scrollbar_theme: Default::default(),
            mode: crate::document_mode::DocumentMode::NoQuirks,
        };
        let exported = dump(&cfg, tree);
        let parsed = LayoutDump::from_json(&exported.to_json()).unwrap();
        assert_eq!(parsed, exported);
        assert_eq!(parsed.meta.variant, cfg.variant);
        assert_eq!(parsed.meta.case_id, cfg.case_id);
        let head = &parsed.root.children[0];
        assert_eq!(head.children.len(), 1);
        assert_eq!(head.children[0].tag, "title");
        assert_eq!(head.children[0].path, "0/0");
        assert!(head.children[0].texts.is_empty());
        let body = &parsed.root.children[1];
        assert_eq!(body.children[1].path, "1/1");
        assert_eq!(Rect::from(body.children[1].rect), Rect::default());
        let p = &body.children[0];
        assert_eq!(p.children[0].path, "1/0/0");
        assert_eq!(Rect::from(p.rect), first);
        assert_eq!(p.texts[0].node_index, 2);
        let clusters = &p.texts[0].clusters;
        assert_eq!(clusters.len(), 2);
        assert!(clusters[0].rects.is_empty());
        assert_eq!(clusters[1].offset, 2);
        assert_eq!(clusters[1].text, "e\u{301}");
        assert_eq!(clusters[1].rects, [first.into(), second.into()]);
    }

    #[test]
    fn exports_box_fragments_only_when_split() {
        let dom = DomTree::parse("<html><body><span>a</span><b>b</b></body></html>");
        let root = dom.document_element().unwrap();
        let body = dom.node(root).children[1];
        let span = dom.node(body).children[0];
        let bold = dom.node(body).children[1];
        let line1 = Rect {
            x: 100.0,
            y: 0.0,
            width: 20.0,
            height: 18.0,
        };
        let line2 = Rect {
            x: 0.0,
            y: 18.0,
            width: 40.0,
            height: 18.0,
        };
        let union = Rect {
            x: 0.0,
            y: 0.0,
            width: 120.0,
            height: 36.0,
        };
        let tree = FragmentTree {
            dom: &dom,
            root,
            box_rects: BTreeMap::from([(span, union), (bold, line1)]),
            box_fragments: BTreeMap::from([(span, vec![line1, line2]), (bold, vec![line1])]),
            text_clusters: BTreeMap::new(),
        };
        let cfg = LayoutConfig {
            case_id: "fragments.html".to_owned(),
            variant: "w360-h640-dpr2-f16-lhnormal-hor-light-s1".to_owned(),
            viewport_width: 360.0,
            viewport_height: 640.0,
            device_pixel_ratio: 2.0,
            scrollbar_theme: Default::default(),
            mode: crate::document_mode::DocumentMode::NoQuirks,
        };
        let exported = dump(&cfg, tree);
        let json = exported.to_json();
        let parsed = LayoutDump::from_json(&json).unwrap();
        let body = &parsed.root.children[1];
        // 行序保留：第一段在第一行行尾，第二段在下一行行首。
        assert_eq!(
            body.children[0].fragments,
            [fl_tree::Rect::from(line1), fl_tree::Rect::from(line2)]
        );
        assert_eq!(Rect::from(body.children[0].rect), union);
        // 只有一段时省略，读回后仍视为 rect 这一段。
        assert!(body.children[1].fragments.is_empty());
        assert_eq!(
            body.children[1].fragment_rects(),
            [fl_tree::Rect::from(line1)]
        );
    }
}
