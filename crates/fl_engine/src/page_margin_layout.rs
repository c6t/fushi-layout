//! 页边距盒的排版与绘制（css-page-3 §5，Blink `PageContainerLayoutAlgorithm::LayoutAllMarginBoxes`）。
//!
//! 页边距盒不属于文档树：每个生成的盒（`content` 不为 `none` / `normal`）在一棵独立的排版树里是根下
//! 的一个块盒，文字是它的唯一子节点（`counter(page)` / `counter(pages)` 已按页求值）。
//! 尺寸与位置按 `page_margins.rs`：角上的盒填满角区；边上的三个盒按 max-content / min-content 分配
//! 主轴空间，交叉轴拉伸；只有与页边相邻的轴解析 `auto` 外边距。`vertical-align` 让内容在盒内沿
//! 块轴对齐。所有页边距盒画在页面内容之后，顺序从左上角起顺时针（Blink 的排版顺序）。
use super::{ComputedStyle, LayoutContext, NodeId, NodeKind, Rect, RunEnv};
use crate::dom::{DomNode, DomTree};
use crate::frame::Scene;
use crate::page_margins::{
    corner_rect, edge_rect, main_axis_offset, resolve_axis_margins, resolve_edge_sizes, Edge,
    MarginSlot, Preferred,
};
use crate::paged::{MarginBoxSpec, Page, PageKey, PageModel, PageSide};
use crate::style::{BoxSizing, LengthOrAuto};
use std::collections::BTreeMap;

/// 一个待排版的页边距盒：所在页、规格与排版树里的节点。
struct Placed<'s> {
    page: usize,
    spec: &'s MarginBoxSpec,
    node: NodeId,
}

/// 页的页面上下文键（与碎片化确定页面时相同）。
fn page_key(page: &Page) -> PageKey {
    PageKey {
        name: page.name.clone(),
        first: page.index == 0,
        left: page.side == PageSide::Left,
    }
}

pub(super) fn paint_margin_boxes(
    env: &RunEnv<'_>,
    model: &PageModel,
    pages: &[Page],
    scene: &mut Scene,
) {
    // 页边距盒不影响正文的查询容器。试排尚未分配图片额度，不生成任何页眉页脚。
    let Some(remaining) = model.image_bytes_left else {
        return;
    };
    let root_style = &env.styles[&env.root];
    if !model.has_margin_boxes() || pages.is_empty() {
        return;
    }
    let total = pages.len() as i32;
    // 1. 排版树：文档节点 → 根块 → 每个页边距盒一个块，内含求值后的文字。
    let mut dom = DomTree {
        nodes: vec![DomNode {
            id: 0,
            parent: None,
            children: vec![1],
            kind: NodeKind::Document,
        }],
        document: 0,
        default_lang: env.dom.effective_lang(env.root),
        host_matrix_css: None,
    };
    dom.nodes.push(DomNode {
        id: 1,
        parent: Some(0),
        children: Vec::new(),
        kind: NodeKind::Element {
            tag: "html".into(),
            attrs: BTreeMap::new(),
        },
    });
    let mut styles: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
    styles.insert(1, ComputedStyle::anonymous_block(root_style));
    let mut placed: Vec<Placed<'_>> = Vec::new();
    let mut images = BTreeMap::new();
    let mut loader = env
        .resources
        .map(|r| crate::style::CssImageLoader::new(r.root, r.dir, env.dpr, remaining));
    for page in pages {
        let number = page.index as i32 + 1;
        for spec in model.margins(&page_key(page)) {
            // counter(page) 是页序号（从 1 起）；counter(pages) 是总页数。
            let Some(mut text) = spec.content.evaluate(|name| match name {
                "page" => number,
                "pages" => total,
                _ => 0,
            }) else {
                continue;
            };
            let node = dom.nodes.len();
            dom.nodes[1].children.push(node);
            dom.nodes.push(DomNode {
                id: node,
                parent: Some(1),
                children: Vec::new(),
                kind: NodeKind::Element {
                    tag: "div".into(),
                    attrs: BTreeMap::new(),
                },
            });
            let mut style = spec.style.clone();
            if let Some(loader) = &mut loader {
                loader.margin(&mut style, &mut text);
            }
            text.append(node, &mut dom, &mut styles, &mut images, &style, env.dpr);
            styles.insert(node, style);
            placed.push(Placed {
                page: page.index,
                spec,
                node,
            });
        }
    }
    if placed.is_empty() {
        return;
    }
    let first = &pages[0].page_box;
    // 页边距盒在独立的小文档里排版（根为 1 号匿名块），其余输入与文档排版相同。
    let margin_env = RunEnv {
        boxes: &super::context::BoxRelations::new(&dom, &styles),
        dom: &dom,
        styles: &styles,
        root: 1,
        source_len: dom.nodes.len(),
        // 页边距盒的小文档没有 ::first-letter 拆分。
        letter_splits: &[],
        generated_images: Some(&images),
        ..*env
    };
    let mut ctx = LayoutContext::new(&margin_env, [first.width, first.height], false);
    ctx.init_text_clusters(1, false);
    // 2. 逐页排版：四个角各自填满角区，四条边各自分配三个盒的主轴尺寸。
    for page in pages {
        let setup = model.setup(&page_key(page));
        let size = setup.size;
        let margins = setup.margin;
        let on_page: Vec<&Placed<'_>> = placed.iter().filter(|p| p.page == page.index).collect();
        let find = |slot: MarginSlot| on_page.iter().find(|p| p.spec.slot == slot).copied();
        let origin = (page.page_box.x, page.page_box.y);
        for slot in MarginSlot::ALL {
            match slot.edge() {
                None => {
                    if let Some(p) = find(slot) {
                        let rect = corner_rect(slot, size, margins);
                        ctx.place_margin_box(p, rect, None, origin);
                    }
                }
                // 每条边在它的起始盒处理一次。
                Some((edge, crate::page_margins::Place::Start)) => {
                    let rect = edge_rect(edge, size, margins);
                    let boxes = edge.slots().map(&find);
                    let preferred =
                        boxes.map(|b| b.map(|p| ctx.preferred_size(p.node, edge, rect)));
                    let main = if edge.horizontal() {
                        rect.width
                    } else {
                        rect.height
                    };
                    let sizes = resolve_edge_sizes(main, preferred);
                    for (i, b) in boxes.into_iter().enumerate() {
                        if let Some(p) = b {
                            ctx.place_margin_box(p, rect, Some((edge, i, sizes[i])), origin);
                        }
                    }
                }
                Some(_) => {}
            }
        }
    }
    // 3. 绘制到页面内容之后。
    ctx.display_items.snap_line_origins();
    let mut runs = std::mem::take(&mut ctx.display_items);
    ctx.box_rects.insert(
        1,
        Rect {
            x: 0.,
            y: 0.,
            width: 0.,
            height: 0.,
        },
    );
    ctx.paint_node(1, 1, &mut runs, scene, None, false, false);
    runs.restore_visual_order(scene);
}

/// 盒在一个轴上的（起始外边距，结束外边距），下标按 `[上, 右, 下, 左]`；`auto` 为 `None`。
fn axis_margins(style: &ComputedStyle, start: usize, end: usize) -> (Option<f64>, Option<f64>) {
    let pick = |i: usize| (!style.margin_auto[i]).then_some(style.margin[i]);
    (pick(start), pick(end))
}

impl LayoutContext<'_> {
    /// 水平方向的边框与内边距之和。
    fn horizontal_bp(style: &ComputedStyle) -> f64 {
        style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3]
    }

    fn vertical_bp(style: &ComputedStyle) -> f64 {
        style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2]
    }

    /// 显式尺寸换成 border-box 尺寸。
    fn border_box_size(len: LengthOrAuto, base: f64, bp: f64, sizing: BoxSizing) -> Option<f64> {
        let v = match len {
            LengthOrAuto::Px(v) => v,
            LengthOrAuto::Percent(p) => base * p / 100.,
            LengthOrAuto::Calc { percent, px } => libm::fmax(base * percent / 100. + px, 0.),
            _ => return None,
        };
        Some(if sizing == BoxSizing::BorderBox {
            libm::fmax(v, bp)
        } else {
            libm::fmax(v, 0.) + bp
        })
    }

    /// 按给定 border-box 宽度排一个页边距盒的内容，返回 border-box 高度。排版结果留在原处
    /// （根块坐标原点），由调用方平移。
    fn layout_margin_content(&mut self, id: NodeId, width: f64, containing: f64) -> f64 {
        let style = self.style(id).clone();
        let content = libm::fmax(width - Self::horizontal_bp(&style), 0.);
        self.width_override.insert(id, content);
        self.init_text_clusters(id, false);
        self.layout_block(id, 0., 0., containing, true)
            .border_height
    }

    /// Blink `EdgeMarginNodePreferredSize`：主轴为行内轴时取 min / max-content（显式宽度时取它），
    /// 主轴为块轴时按可用宽度排版后取高度。只量尺寸，撤销排版留下的绘制项。
    fn preferred_size(&mut self, id: NodeId, edge: Edge, rect: Rect) -> Preferred {
        let style = self.style(id).clone();
        let mark = self.display_items.len();
        let preferred = if edge.horizontal() {
            let bp = Self::horizontal_bp(&style);
            let (ms, me) = axis_margins(&style, 3, 1);
            let margin_sum = ms.unwrap_or(0.) + me.unwrap_or(0.);
            match Self::border_box_size(style.width, rect.width, bp, style.box_sizing) {
                Some(w) => Preferred {
                    min: w,
                    max: w,
                    margin_sum,
                    auto: false,
                },
                None => {
                    let (min, max) = self.intrinsic_widths(id);
                    Preferred {
                        min: min + bp,
                        max: max + bp,
                        margin_sum,
                        auto: true,
                    }
                }
            }
        } else {
            let (ms, me) = axis_margins(&style, 0, 2);
            let (ls, le) = axis_margins(&style, 3, 1);
            let width = libm::fmax(rect.width - ls.unwrap_or(0.) - le.unwrap_or(0.), 0.);
            let height = self.layout_margin_content(id, width, rect.width);
            Preferred {
                min: height,
                max: height,
                margin_sum: ms.unwrap_or(0.) + me.unwrap_or(0.),
                auto: matches!(style.height, LengthOrAuto::Auto),
            }
        };
        self.display_items.truncate(mark);
        preferred
    }

    /// 排版并定位一个页边距盒。`edge` 为 `None` 时是角上的盒（填满 `rect`）；否则是
    /// （页边，在三个盒中的序号，主轴 border-box 尺寸）。`origin` 是页盒左上角在胶片带上的位置。
    fn place_margin_box(
        &mut self,
        placed: &Placed<'_>,
        rect: Rect,
        edge: Option<(Edge, usize, f64)>,
        origin: (f64, f64),
    ) {
        let id = placed.node;
        let style = self.style(id).clone();
        let adjacency = placed.spec.slot.adjacency();
        let (ht, hb) = axis_margins(&style, 0, 2);
        let (wl, wr) = axis_margins(&style, 3, 1);
        // 交叉轴（及角上盒的两个轴）`auto` 尺寸拉伸到可用空间减去外边距（kStretchImplicit）。
        let stretch_w = libm::fmax(rect.width - wl.unwrap_or(0.) - wr.unwrap_or(0.), 0.);
        let stretch_h = libm::fmax(rect.height - ht.unwrap_or(0.) - hb.unwrap_or(0.), 0.);
        let horizontal_main = edge.is_some_and(|(e, _, _)| e.horizontal());
        let width = match edge {
            Some((_, _, main)) if horizontal_main => main,
            _ => Self::border_box_size(
                style.width,
                rect.width,
                Self::horizontal_bp(&style),
                style.box_sizing,
            )
            .unwrap_or(stretch_w),
        };
        let natural = self.layout_margin_content(id, width, rect.width);
        let height = match edge {
            Some((_, _, main)) if !horizontal_main => main,
            _ => Self::border_box_size(
                style.height,
                rect.height,
                Self::vertical_bp(&style),
                style.box_sizing,
            )
            .unwrap_or(stretch_h),
        };
        // 只有与页边相邻的轴解析 auto 外边距；其余 auto 按 0（Blink `ResolveMargins`）。
        let (top, bottom) = if adjacency[0] || adjacency[2] {
            resolve_axis_margins(ht, hb, height, rect.height, adjacency[0])
        } else {
            (ht.unwrap_or(0.), hb.unwrap_or(0.))
        };
        let (left, right) = if adjacency[1] || adjacency[3] {
            resolve_axis_margins(wl, wr, width, rect.width, adjacency[3])
        } else {
            (wl.unwrap_or(0.), wr.unwrap_or(0.))
        };
        let mut x = rect.x + left;
        let mut y = rect.y + top;
        if let Some((e, index, _)) = edge {
            let place = [
                crate::page_margins::Place::Start,
                crate::page_margins::Place::Center,
                crate::page_margins::Place::End,
            ][index];
            if e.horizontal() {
                x += main_axis_offset(place, rect.width, width + left + right);
            } else {
                y += main_axis_offset(place, rect.height, height + top + bottom);
            }
        }
        x += origin.0;
        y += origin.1;
        // vertical-align：内容沿块轴对齐（盒比内容高时）。
        let shift = libm::fmax(height - natural, 0.) * placed.spec.align;
        let laid = self.box_rects.get(&id).copied().unwrap_or_default();
        self.shift_subtree_x(id, x - laid.x);
        self.shift_subtree_y(id, y + shift - laid.y);
        self.box_rects.insert(
            id,
            Rect {
                x,
                y,
                width,
                height,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_box_size_clamps_negative_calc_to_zero_content() {
        let neg_calc = LengthOrAuto::Calc {
            percent: 10.0,
            px: -50.0,
        };
        assert_eq!(
            LayoutContext::border_box_size(neg_calc, 100.0, 12.0, BoxSizing::ContentBox),
            Some(12.0)
        );
        assert_eq!(
            LayoutContext::border_box_size(neg_calc, 100.0, 12.0, BoxSizing::BorderBox),
            Some(12.0)
        );
        let pos_calc = LengthOrAuto::Calc {
            percent: 50.0,
            px: 10.0,
        };
        assert_eq!(
            LayoutContext::border_box_size(pos_calc, 100.0, 12.0, BoxSizing::ContentBox),
            Some(72.0)
        );
        assert_eq!(
            LayoutContext::border_box_size(pos_calc, 100.0, 12.0, BoxSizing::BorderBox),
            Some(60.0)
        );
    }
}
