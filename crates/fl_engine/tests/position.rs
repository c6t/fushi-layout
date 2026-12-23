//! 脱流子盒、偏移、包含块与写入模式的组合；仅检查几何，不依赖本机字体。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::{BoxNode, Rect};
use std::path::Path;

fn body(content: &str) -> BoxNode {
    let options = RenderOptions {
        case_id: "position".into(),
        viewport_width: 400.,
        viewport_height: 300.,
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
    let html = format!("<!doctype html><body style='margin:0'>{content}</body>");
    render_html(&html, Path::new("."), &options)
        .unwrap()
        .layout_dump
        .root
        .children
        .into_iter()
        .find(|n| n.tag == "body")
        .unwrap()
}
fn check(box_node: &BoxNode, [x, y, width, height]: [f64; 4]) {
    assert_eq!(
        box_node.rect,
        Rect {
            x,
            y,
            width,
            height
        },
        "{}",
        box_node.path
    );
}

#[test]
fn absolute_uses_padding_box_and_does_not_grow_flow() {
    let b=body("<div style='position:relative;border:3px solid;padding:10px;width:180px'><div style='height:80px'><span style='position:absolute;inset:10% calc(5% + 5px) 20% 25%;margin:2px'></span></div></div><div style='height:5px'></div>");
    let parent = &b.children[0];
    check(parent, [0., 0., 206., 106.]);
    check(&parent.children[0].children[0], [55., 15., 131., 66.]);
    check(&b.children[1], [0., 106., 400., 5.]);
}

#[test]
fn positioned_ancestors_and_fixed_have_distinct_containing_blocks() {
    let b=body("<div style='position:relative;left:8px;top:5px;width:180px;height:80px'><div style='position:absolute;right:10px;bottom:10px;width:100px;height:40px'><div style='position:absolute;right:10%;bottom:25%;width:5px;height:5px'></div><div style='position:fixed;right:1px;bottom:2px;width:8px;height:14px'></div></div></div><div style='height:7px'></div>");
    let absolute = &b.children[0].children[0];
    check(absolute, [78., 35., 100., 40.]);
    check(&absolute.children[0], [163., 60., 5., 5.]);
    check(&absolute.children[1], [391., 284., 8., 14.]);
    check(&b.children[1], [0., 80., 400., 7.]);
}

#[test]
fn logical_offsets_are_not_inherited_and_invalid_shorthand_is_atomic() {
    let b=body("<div style='position:relative;width:200px;height:100px'><div style='position:absolute;direction:rtl;inset-inline:12px auto;inset-block:7px auto;inset:10px bad;width:40px;height:20px'><div style='height:3px'></div></div><div style='position:absolute;writing-mode:vertical-rl;direction:rtl;inset-inline-start:10px;inset-block-start:15px;width:24px;height:12px'></div></div>");
    let children = &b.children[0].children;
    check(&children[0], [148., 7., 40., 20.]);
    check(&children[0].children[0], [148., 7., 40., 3.]);
    check(&children[1], [161., 78., 24., 12.]);
}

#[test]
fn absolute_shrink_constraints_and_centering_apply_before_transform() {
    let b=body("<div style='transform:translate(20px,10px);width:200px;height:100px'><div style='position:fixed;inset:0;max-width:60px;max-height:30px;margin:auto'></div><div style='display:none'><div style='position:absolute;inset:0'></div></div></div>");
    let children = &b.children[0].children;
    check(&children[0], [90., 45., 60., 30.]);
    check(&children[1].children[0], [0., 0., 0., 0.]);
}

/// 正交子盒从父级的行内起始边对齐，绝对定位后代的静态位置则由直接父级决定。
#[test]
fn static_origin_follows_the_immediate_parent_across_writing_modes() {
    let b=body("<div style='position:relative;direction:rtl;width:45px;height:40px;border:1px solid;border-width:1px 2px 3px 4px'><div style='writing-mode:vertical-lr;inline-size:35px;block-size:30px'><div style='position:absolute;inline-size:20px;block-size:15px'></div></div></div>");
    let parent = &b.children[0].children[0];
    check(parent, [19., 1., 30., 35.]);
    check(&parent.children[0], [19., 16., 15., 20.]);
}

/// 非 normal 行高下，竖排行内块的背景属于独立盒，不能收缩为内部文字的字体矩形。
#[test]
fn vertical_atomics_contribute_physical_height_and_full_column_width() {
    let b=body("<div style='writing-mode:vertical-rl;height:80px;line-height:30px'><span style='display:inline-block;height:20px;width:30px'></span><span style='display:inline-block;height:40px;width:10px'></span></div>");
    let col = &b.children[0];
    check(col, [0., 0., 30., 80.]);
    check(&col.children[0], [0., 0., 30., 20.]);
    check(&col.children[1], [10., 20., 10., 40.]);
}

#[test]
fn assigned_boxes_keep_their_percentage_basis_for_all_four_sides() {
    for (container, child, x) in [
        ("width:200px;display:flex", "", 0.),
        ("width:200px;display:flex;flex-direction:column", "", 0.),
        (
            "width:300px;display:grid;grid-template-columns:100px 200px",
            "grid-column:2",
            100.,
        ),
        (
            "width:180px;padding:0 10px;position:relative",
            "position:absolute;left:0;top:0",
            0.,
        ),
    ] {
        let page = body(&format!(
            "<div style='{container}'><div style='{child};margin:5% 2%;padding:10% 5%;border:2px solid;box-sizing:border-box;width:140px;height:60px'><div style='height:5px'></div></div></div>"
        ));
        // 包含块行内尺寸均为 200px。边框盒宽 140px，不能把它当百分比的基准。
        let item = &page.children[0].children[0];
        check(item, [x + 4., 10., 140., 60.]);
        check(&item.children[0], [x + 16., 32., 116., 5.]);
    }
}
