//! 多栏容器中第一栏的几何，和跨栏片段导出相互独立。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::BoxNode;
use std::path::Path;

fn layout(container: &str, children: &str) -> BoxNode {
    let html = format!(
        r#"<!DOCTYPE html><style>
        body {{ margin:0 }} section {{ width:320px; height:140px; column-fill:auto; {container} }}
        </style><section>{children}</section>"#
    );
    let opts = RenderOptions {
        case_id: "unit/multicol.html".into(),
        viewport_width: 480.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let root = render_html(&html, Path::new("."), &opts)
        .unwrap()
        .layout_dump
        .root;
    root.children[1].children[0].clone()
}

#[test]
fn column_boxes_are_independent_formatting_contexts() {
    for css in ["column-width: 480px", "column-count:1", "columns: 2"] {
        let section = layout(css, "<div style='height:20px;margin:24px 0'></div>");
        assert_eq!(section.rect.y, 0., "{css}");
        assert_eq!(section.children[0].rect.y, 24., "{css}");
    }
    let section = layout(
        "columns:1; height:auto",
        "<div style='height:20px;margin:10px 0'></div>",
    );
    assert_eq!(section.rect.height, 40.);
}

#[test]
fn used_track_width_uses_count_width_and_resolved_gap() {
    for (css, expected) in [
        ("columns: 2", 152.),
        ("column-count:2;gap:5px 0", 160.),
        ("columns:2 80px;column-gap:10%", 144.),
        ("columns:90px 6;column-gap:10px", 100.),
        ("column-width:calc(50px + 40px);gap:10px", 100.),
        ("column-count:2;columns:auto", 320.),
        ("columns:2;columns:3 4;column-count:0", 152.),
        ("columns:2;column-gap:0;column-gap:normal", 152.),
    ] {
        let section = layout(css, "<div style='height:6px'></div>");
        assert_eq!(section.rect.width, 320., "{css}");
        assert_eq!(section.children[0].rect.width, expected, "{css}");
    }
}

#[test]
fn rtl_and_positioned_children_use_their_respective_containing_blocks() {
    let section = layout(
        "direction:rtl; position:relative; columns:2; column-gap:20px; padding:0 10px",
        "<div style='width:50%;height:16px'></div><aside style='position:absolute;top:0;left:0;width:50%;height:12px'></aside>",
    );
    assert_eq!(section.children[0].rect.width, 75.);
    assert_eq!(section.children[0].rect.x, 255.);
    assert_eq!(section.children[1].rect.x, 0.);
    assert_eq!(section.children[1].rect.width, 170.);
}

#[test]
fn avoid_moves_a_box_with_its_content_and_consumes_its_margin() {
    let section = layout(
        "columns:2;column-gap:20px;height:60px",
        "<div style='height:35px'></div><div style='break-inside:avoid;margin-top:5px'><div style='height:30px'></div></div><div style='height:12px'></div>",
    );
    assert_eq!(section.children[1].rect.x, 170.);
    assert_eq!(section.children[1].rect.y, 0.);
    assert_eq!(
        section.children[1].children[0].rect,
        section.children[1].rect
    );
    assert_eq!(section.children[2].rect.y, 30.);
}

#[test]
fn tall_avoid_paragraph_splits_at_real_lines_with_paint_and_following_box() {
    use fl_engine::display_list::DisplayItem;
    let opts = RenderOptions {
        case_id: "unit/columns-lines.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:Test;src:url(assets/ahem.woff)}
      body{margin:0}
      section{columns:2;column-gap:10px;column-fill:auto;width:90px;height:30px}
      p{font-family:Test;font-size:10px;line-height:10px;word-break:break-all;
        margin:0;break-inside:avoid;background-color:#112233}
    </style><section><p>XXXXXXXXXXXXXXXX</p><div style="height:5px"></div></section>"#;
    let out = render_html(html, &base, &opts).unwrap();
    let section = &out.layout_dump.root.children[1].children[0];
    let p = &section.children[0];
    // 四行分配为两行加两行，避免在第二列只剩一行。
    assert_eq!((p.rect.width, p.rect.height), (90., 30.));
    assert_eq!(
        (section.children[1].rect.x, section.children[1].rect.y),
        (50., 20.)
    );
    let clusters = &p.texts[0].clusters;
    assert_eq!(clusters.len(), 16);
    assert_eq!(clusters[0].rects[0].x, 0.);
    assert_eq!(clusters[8].rects[0].x, 50.);
    assert_eq!(clusters[8].rects[0].y, clusters[0].rects[0].y);
    let mut glyphs = Vec::new();
    let mut backgrounds = Vec::new();
    for item in &out.display_list.items {
        match item {
            DisplayItem::GlyphRun { glyphs: g, .. } => glyphs.extend(g),
            DisplayItem::FillRect {
                rect,
                color: [17, 34, 51, 255],
            } => backgrounds.push(rect.width),
            _ => {}
        }
    }
    assert_eq!(backgrounds, vec![40., 40.]);
    // fl-tree/2（Issue #43）：跨两栏的段落按栏序导出两段，与按段绘制的背景一致。
    let parts: Vec<(f64, f64)> = p.fragments.iter().map(|r| (r.x, r.width)).collect();
    assert_eq!(parts, [(0., 40.), (50., 40.)]);
    let bottom = p
        .fragments
        .iter()
        .map(|r| r.y + r.height)
        .fold(f64::MIN, f64::max);
    assert_eq!(bottom, p.rect.y + p.rect.height);
    assert!(section.fragments.is_empty());
    assert_eq!(glyphs.len(), 16);
    assert_eq!(glyphs[8].x, 50.);
    assert_eq!(glyphs[8].y, glyphs[0].y);
}

/// 取前两个子盒的 (x, y)。容器宽 320px、高 140px，两栏、栏距 20px，故第二栏起点 x = 170。
fn positions(container: &str, children: &str) -> Vec<(f64, f64)> {
    layout(container, children)
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect()
}

#[test]
fn forced_column_breaks_use_every_spelling_and_ignore_page_values() {
    let two = "columns:2;column-gap:20px";
    for (first, second, expected) in [
        ("", "break-before:column", (170., 0.)),
        ("break-after:column", "", (170., 0.)),
        ("-webkit-column-break-after:always", "", (170., 0.)),
        ("", "-webkit-column-break-before:always", (170., 0.)),
        // 分栏上下文里页级取值不构成强制断点（Blink IsForcedBreakValue）。
        ("", "break-before:page", (0., 20.)),
        ("page-break-after:always", "", (0., 20.)),
        ("", "break-before:left", (0., 20.)),
        // 更高优先级的避免值不会抹掉另一侧的强制断点。
        ("break-after:avoid", "break-before:column", (170., 0.)),
    ] {
        let html = format!(
            "<div style='height:20px;{first}'></div><div style='height:20px;{second}'></div>"
        );
        assert_eq!(positions(two, &html)[1], expected, "{first} | {second}");
    }
}

#[test]
fn forced_break_propagates_from_first_and_last_children() {
    let two = "columns:2;column-gap:20px";
    let section = layout(
        two,
        "<div style='height:20px'></div><div><div style='height:10px;break-before:column'></div></div>",
    );
    assert_eq!(
        (section.children[1].rect.x, section.children[1].rect.y),
        (170., 0.)
    );
    assert_eq!(section.children[1].children[0].rect.x, 170.);
    let section = layout(
        two,
        "<div><div style='height:10px;break-after:column'></div></div><div style='height:20px'></div>",
    );
    assert_eq!(
        (section.children[1].rect.x, section.children[1].rect.y),
        (170., 0.)
    );
    // 传播到多栏容器本身的 break-before 不在碎片化根上生效。
    assert_eq!(
        positions(two, "<div style='height:10px;break-before:column'></div>")[0],
        (0., 0.)
    );
}

#[test]
fn forced_break_inside_a_fitting_container_still_fragments_it() {
    let section = layout(
        "columns:2;column-gap:20px",
        "<div><div style='height:10px'></div><div style='height:10px;break-before:column'></div></div>",
    );
    let outer = &section.children[0];
    assert_eq!(
        (outer.children[1].rect.x, outer.children[1].rect.y),
        (170., 0.)
    );
    // 外层盒跨两栏，并集从第一栏顶到第二栏片段底。
    assert_eq!((outer.rect.x, outer.rect.width), (0., 320.));
}

#[test]
fn margin_after_a_forced_break_is_kept() {
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:20px'></div><div style='height:20px;margin-top:15px;break-before:column'></div>",
    );
    assert_eq!(p[1], (170., 15.));
}

#[test]
fn avoid_after_heading_moves_it_with_the_following_box() {
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:100px'></div><div style='height:20px;break-after:avoid'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[1], (170., 0.));
    assert_eq!(p[2], (170., 20.));
    // 两个连续的 avoid 一起回退到最近的可断点。
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:90px'></div><div style='height:10px;break-after:avoid'></div><div style='height:20px;break-after:avoid'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[1], (170., 0.));
    assert_eq!(p[2], (170., 10.));
    assert_eq!(p[3], (170., 30.));
    // 回退到栏顶也找不到可断点时放宽 avoid，原地断开。
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:120px;break-after:avoid'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[0], (0., 0.));
    assert_eq!(p[1], (170., 0.));
    // avoid-page 在分栏上下文里不要求避免断开。
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:100px'></div><div style='height:20px;break-after:avoid-page'></div><div style='height:30px;break-inside:avoid'></div>",
    );
    assert_eq!(p[1], (0., 100.));
    assert_eq!(p[2], (170., 0.));
}

/// Ahem 10px、行高 10px、栏宽 40px（4 个字符一行）的段落排版，返回多栏容器。
fn ahem_columns(section: &str, body: &str) -> BoxNode {
    let opts = RenderOptions {
        case_id: "unit/columns-ahem.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = format!(
        r#"<!doctype html><style>
      @font-face{{font-family:Test;src:url(assets/ahem.woff)}}
      body{{margin:0}}
      section{{columns:2;column-gap:10px;width:90px;{section}}}
      p{{font-family:Test;font-size:10px;line-height:10px;word-break:break-all;margin:0}}
    </style><section>{body}</section>"#
    );
    let out = render_html(&html, &base, &opts).unwrap();
    out.layout_dump.root.children[1].children[0].clone()
}

#[test]
fn auto_height_columns_balance_blocks_and_take_the_balanced_height() {
    let balanced = "columns:2;column-gap:20px;height:auto;column-fill:balance";
    let section = layout(balanced, &"<div style='height:30px'></div>".repeat(4));
    assert_eq!(section.rect.height, 60.);
    let p: Vec<_> = section
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect();
    assert_eq!(p, vec![(0., 0.), (0., 30.), (170., 0.), (170., 30.)]);
    // column-fill: auto（初始值）在块向尺寸不确定、外层也不分片时不平衡：内容依次排进第一栏，
    // 多栏容器取内容高度（Blink ColumnLayoutAlgorithm：balance_columns 只在 column-fill:
    // balance 或外层分片且分片容器块向尺寸未知时为真；CfT 158 实测同构用例一栏、高 90）。
    let section = layout(
        "columns:2;column-gap:20px;height:auto",
        &"<div style='height:30px'></div>".repeat(4),
    );
    assert_eq!(section.rect.height, 120.);
    let p: Vec<_> = section
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect();
    assert_eq!(p, vec![(0., 0.), (0., 30.), (0., 60.), (0., 90.)]);
}

#[test]
fn balancing_stretches_by_the_minimum_space_shortage() {
    // 初始栏高取最高的不可分盒 50px；第三个盒落到第三栏，按最小缺口 10px 加高到 60px。
    let section = layout(
        "columns:2;column-gap:20px;height:auto;column-fill:balance",
        "<div style='height:10px'></div><svg style='display:block' width='10' height='50'></svg><div style='height:10px'></div>",
    );
    assert_eq!(section.rect.height, 60.);
    assert_eq!(
        (section.children[1].rect.x, section.children[1].rect.y),
        (0., 10.)
    );
    assert_eq!(
        (section.children[2].rect.x, section.children[2].rect.y),
        (170., 0.)
    );
}

#[test]
fn forced_breaks_split_content_runs_before_balancing() {
    let section = layout(
        "columns:2;column-gap:20px;height:auto;column-fill:balance",
        "<div style='height:40px'></div><div style='height:20px;break-before:column'></div><div style='height:20px'></div><div style='height:20px'></div>",
    );
    // 两个内容段 40px 与 60px，没有剩余的隐式断点，栏高取较高的段。
    assert_eq!(section.rect.height, 60.);
    let p: Vec<_> = section
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect();
    assert_eq!(p, vec![(0., 0.), (170., 0.), (170., 20.), (170., 40.)]);
}

#[test]
fn explicit_height_balances_without_changing_the_container() {
    // column-fill: balance 且 height 确定：栏高取平衡值，容器高度不变。
    let section = layout(
        "columns:2;column-gap:20px;column-fill:balance",
        &"<div style='height:30px'></div>".repeat(4),
    );
    assert_eq!(section.rect.height, 140.);
    assert_eq!(
        (section.children[2].rect.x, section.children[2].rect.y),
        (170., 0.)
    );
}

#[test]
fn balanced_lines_respect_widows_through_an_early_break() {
    // 9 行：初始栏高 45px 放不下，加高到 50px；第一栏 5 行会让第二栏只剩 4 行（widows:5），
    // 回退到第 4 行之前断开。
    let section = ahem_columns("", &format!("<p style='widows:5'>{}</p>", "X".repeat(36)));
    assert_eq!(section.rect.height, 50.);
    let clusters = &section.children[0].texts[0].clusters;
    assert_eq!(clusters[12].rects[0].x, 0.);
    assert_eq!(clusters[16].rects[0].x, 50.);
    assert_eq!(clusters[16].rects[0].y, clusters[0].rects[0].y);
}

#[test]
fn avoid_after_a_split_paragraph_moves_its_last_lines() {
    // 第二栏：p1 的末两行、标题（前后都 avoid）、p2 首行放不下第二行。最佳断点在 p1 的
    // 末两行之间（orphans / widows 为 1），p1 末行与标题、p2 一起移到第三栏。
    let section = ahem_columns(
        "column-fill:auto;height:40px",
        &format!(
            "<p style='orphans:1;widows:1'>{}</p><div style='height:10px;break-before:avoid;break-after:avoid'></div><p>{}</p>",
            "X".repeat(24),
            "X".repeat(8)
        ),
    );
    let p1 = &section.children[0];
    let clusters = &p1.texts[0].clusters;
    assert_eq!(
        (clusters[16].rects[0].x, clusters[16].rects[0].y),
        (50., 0.)
    );
    assert_eq!(
        (clusters[20].rects[0].x, clusters[20].rects[0].y),
        (100., 0.)
    );
    let heading = &section.children[1];
    assert_eq!((heading.rect.x, heading.rect.y), (100., 10.));
    let p2 = &section.children[2];
    assert_eq!((p2.rect.x, p2.rect.y), (100., 20.));
}

#[test]
fn cloned_decorations_take_space_in_every_column() {
    let body = format!(
        "<div style='box-decoration-break:clone;border-top:5px solid;padding-bottom:10px'><p>{}</p></div>",
        "X".repeat(24)
    );
    // clone：每栏顶部重复 5px 边框、底部保留 10px 内边距，每栏只放两行。
    let section = ahem_columns("column-fill:auto;height:40px", &body);
    let clusters = &section.children[0].children[0].texts[0].clusters;
    assert_eq!((clusters[8].rects[0].x, clusters[8].rects[0].y), (50., 5.));
    assert_eq!(
        (clusters[16].rects[0].x, clusters[16].rects[0].y),
        (100., 5.)
    );
    // slice：只有首段有上边框，中间断开处不留内边距，第一栏放三行。
    let section = ahem_columns(
        "column-fill:auto;height:40px",
        &body.replace("clone", "slice"),
    );
    let clusters = &section.children[0].children[0].texts[0].clusters;
    assert_eq!((clusters[8].rects[0].x, clusters[8].rects[0].y), (0., 25.));
    assert_eq!(
        (clusters[12].rects[0].x, clusters[12].rects[0].y),
        (50., 0.)
    );
}

#[test]
fn vertical_columns_break_along_the_block_axis() {
    // vertical-rl：块轴向左，各栏沿行内方向（向下）排开。栏高（块向尺寸）30px，栏宽 40px。
    let section = layout(
        "writing-mode:vertical-rl;width:30px;height:90px;columns:2;column-gap:10px",
        &"<div style='width:10px'></div>".repeat(4),
    );
    let p: Vec<_> = section
        .children
        .iter()
        .map(|c| (c.rect.x, c.rect.y))
        .collect();
    assert_eq!(p, vec![(20., 0.), (10., 0.), (0., 0.), (20., 50.)]);
    // vertical-lr 的块轴向右。
    let section = layout(
        "writing-mode:vertical-lr;width:30px;height:90px;columns:2;column-gap:10px",
        &"<div style='width:10px'></div>".repeat(4),
    );
    assert_eq!(
        (section.children[3].rect.x, section.children[3].rect.y),
        (0., 50.)
    );
}

#[test]
fn empty_blocks_with_height_split_across_columns() {
    // 只有高度的空块按块向尺寸拆开（Blink consumed block size），不整块挪到下一栏。
    let section = layout(
        "columns:2;column-gap:20px",
        "<div style='height:100px'></div><div style='height:100px'></div><div style='height:10px'></div>",
    );
    let second = &section.children[1];
    // 第 0 栏 y 100..140，第 1 栏 y 0..60：并集覆盖两栏。
    assert_eq!(
        (
            second.rect.x,
            second.rect.y,
            second.rect.width,
            second.rect.height
        ),
        (0., 0., 320., 140.)
    );
    assert_eq!(
        (section.children[2].rect.x, section.children[2].rect.y),
        (170., 60.)
    );
    // break-inside: avoid 的空块放不下时仍整体移到下一栏。
    let p = positions(
        "columns:2;column-gap:20px",
        "<div style='height:100px'></div><div style='height:60px;break-inside:avoid'></div>",
    );
    assert_eq!(p[1], (170., 0.));
}

#[test]
fn floats_do_not_stop_their_container_from_fragmenting() {
    // 含浮动的块容器照常按块级子盒断开；浮动按块起点所在的栏放置。
    let section = layout(
        "columns:2;column-gap:20px",
        "<div style='height:100px'></div><div><div style='float:left;width:10px;height:10px'></div><div style='height:100px'></div></div><div style='height:10px'></div>",
    );
    let outer = &section.children[1];
    assert_eq!(
        (outer.children[0].rect.x, outer.children[0].rect.y),
        (0., 100.)
    );
    assert_eq!((outer.rect.x, outer.rect.width), (0., 320.));
    assert_eq!(
        (section.children[2].rect.x, section.children[2].rect.y),
        (170., 60.)
    );
}

#[test]
fn vertical_inline_boxes_follow_their_own_lines_across_columns() {
    // 竖排多栏：块向尺寸 40px 每栏四行（Ahem 10px），行内方向 4 字一行。span 占第 4、5 行，
    // 分属两栏；各行片段跟随自己那一行，并集覆盖两栏。
    let opts = RenderOptions {
        case_id: "unit/columns-vertical-inline.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:Test;src:url(assets/ahem.woff)}
      body{margin:0}
      section{writing-mode:vertical-rl;columns:2;column-gap:10px;column-fill:auto;width:40px;height:90px}
      p{font-family:Test;font-size:10px;line-height:10px;word-break:break-all;margin:0}
      span{background:#123}
    </style><section><p>XXXXXXXXXXXX<span>XXXXXXXX</span>XXXX</p></section>"#;
    let out = render_html(html, &base, &opts).unwrap();
    let section = &out.layout_dump.root.children[1].children[0];
    let span = &section.children[0].children[0];
    assert_eq!(
        (span.rect.x, span.rect.y, span.rect.width, span.rect.height),
        (0., 0., 40., 90.)
    );
}

#[test]
fn three_line_paragraph_moves_intact_when_a_class_a_break_exists() {
    // CSS Fragmentation 3 §4.4 规则 3。前一块后有合法断点，剩余 29.5px 虽能放下
    // 两行，却不能给下一栏留下两行。只有显式降为 widows:1 才允许 2+1。
    for (widows, expected) in [
        (2, [(50., 0.), (50., 10.), (50., 20.)]),
        (1, [(0., 10.5), (0., 20.5), (50., 0.)]),
    ] {
        let section = ahem_columns(
            &format!("column-fill:auto;height:40px;orphans:2;widows:{widows}"),
            "<div style='height:10.5px'></div><p>XXXXXXXXXXXX</p>",
        );
        let paragraph = &section.children[1];
        let clusters = &paragraph.texts[0].clusters;
        for (line, (x, y)) in expected.into_iter().enumerate() {
            let rect = clusters[line * 4].rects[0];
            assert_eq!(
                (rect.x, rect.y),
                (x, y),
                "widows={widows}，第 {} 行",
                line + 1
            );
        }
        if widows == 2 {
            assert!(paragraph.fragments.is_empty());
            assert_eq!(
                (paragraph.rect.x, paragraph.rect.y, paragraph.rect.height),
                (50., 0., 30.)
            );
        } else {
            assert_eq!(paragraph.fragments.len(), 2);
        }
    }
}
