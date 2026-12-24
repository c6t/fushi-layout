//! 层叠上下文与绘制阶段（CSS 2.2 附录 E）。只检查绘制命令的先后与裁剪嵌套，不依赖本机字体。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const LIME: [u8; 4] = [0, 255, 0, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

fn frame_for(contents: &str) -> Frame {
    let opts = RenderOptions {
        case_id: "stacking.html".into(),
        viewport_width: 200.,
        viewport_height: 200.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let html = format!("<!doctype html><body style='margin:0'>{contents}</body>");
    let (_, _, frame) = render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    frame
}

/// 按绘制顺序列出纯色填充，以及绘制时所处的裁剪图层深度。
fn fills(frame: &Frame) -> Vec<([u8; 4], usize)> {
    let mut depth = 0usize;
    let mut clips = Vec::new();
    let mut out = Vec::new();
    for cmd in &frame.commands {
        match cmd {
            Command::Push { clip, .. } => {
                clips.push(clip.is_some());
                depth += usize::from(clip.is_some());
            }
            Command::Pop => {
                depth -= usize::from(clips.pop() == Some(true));
            }
            Command::Box {
                widths: None,
                color,
                ..
            } if [RED, BLUE, LIME, BLACK].contains(color) => out.push((*color, depth)),
            _ => {}
        }
    }
    out
}

fn order(frame: &Frame) -> Vec<[u8; 4]> {
    fills(frame).into_iter().map(|(c, _)| c).collect()
}

const BOX: &str = "width:20px;height:20px";

#[test]
fn negative_z_index_paints_after_context_background_and_before_flow() {
    let frame = frame_for(&format!(
        "<div style='isolation:isolate;background:#f00;{BOX}'>\
         <div style='position:absolute;z-index:-1;background:#00f;{BOX}'></div>\
         <div style='background:#0f0;{BOX}'></div></div>"
    ));
    assert_eq!(order(&frame), [RED, BLUE, LIME]);
}

#[test]
fn positive_levels_sort_by_z_index_then_tree_order() {
    let frame = frame_for(&format!(
        "<div style='position:relative;z-index:2;background:#f00;{BOX}'></div>\
         <div style='position:relative;background:#000;{BOX}'></div>\
         <div style='position:relative;z-index:1;background:#00f;{BOX}'></div>\
         <div style='background:#0f0;{BOX}'></div>"
    ));
    // 流内块背景 → 0 层（auto 定位盒）→ z=1 → z=2。
    assert_eq!(order(&frame), [LIME, BLACK, BLUE, RED]);
}

/// 每种触发条件都把子项的 z-index 限制在自身的 0 层之内。
#[test]
fn each_trigger_confines_descendant_z_index() {
    let triggers = [
        "opacity:0.99",
        "isolation:isolate",
        "mix-blend-mode:multiply",
        "filter:blur(0px)",
        "backdrop-filter:blur(1px)",
        "clip-path:inset(0)",
        "mask-image:linear-gradient(#000,#000)",
        "will-change:opacity",
        "will-change:transform",
        "contain:paint",
        "contain:layout",
        "contain:strict",
        "content-visibility:auto",
        "container-type:inline-size",
        "perspective:100px",
        "transform-style:preserve-3d",
        "translate:1px",
        "position:fixed",
        "position:sticky",
        "position:relative;z-index:0",
        "position:absolute;z-index:0",
        "position:relative;will-change:z-index",
    ];
    for trigger in triggers {
        let frame = frame_for(&format!(
            "<div style='{trigger}'><div style='position:relative;z-index:5;background:#f00;{BOX}'></div></div>\
             <div style='position:relative;z-index:1;background:#00f;{BOX}'></div>"
        ));
        // 触发元素自身 z-index 为 auto / 0，作为 0 层（附录 E 第 8 步）整体绘制，z=5 的子项
        // 被限制在它之内；兄弟 z=1 属于正层级（第 9 步），画在整个上下文之后。
        assert_eq!(order(&frame), [RED, BLUE], "{trigger} 应当建立层叠上下文");
    }
}

#[test]
fn non_triggers_let_descendant_z_index_escape() {
    let neutral = [
        "",
        "position:relative",
        "will-change:left",
        "will-change:z-index",
        "contain:size",
        "isolation:auto",
        "mix-blend-mode:normal",
        "filter:none",
        "overflow:hidden",
        "float:left;width:40px",
        "display:inline-block",
        // 非原子行内盒不可变换，transform 不建立上下文。
        "display:inline;transform:scale(2)",
    ];
    for style in neutral {
        let frame = frame_for(&format!(
            "<div style='{style}'><div style='position:relative;z-index:5;background:#f00;{BOX}'></div></div>\
             <div style='position:relative;z-index:1;background:#00f;{BOX}'></div>"
        ));
        assert_eq!(
            order(&frame),
            [BLUE, RED],
            "{style:?} 下 z=5 仍应在 z=1 之上"
        );
        let first = frame_for(&format!(
            "<div style='position:relative;z-index:1;background:#00f;{BOX}'></div>\
             <div style='{style}'><div style='position:relative;z-index:5;background:#f00;{BOX}'></div></div>"
        ));
        assert_eq!(
            order(&first),
            [BLUE, RED],
            "{style:?} 下 z=5 仍应在 z=1 之上"
        );
    }
}

#[test]
fn flex_and_grid_items_honor_z_index_without_position() {
    for display in ["flex", "grid"] {
        let frame = frame_for(&format!(
            "<div style='display:{display}'>\
             <div style='z-index:2;background:#f00;{BOX}'></div>\
             <div style='z-index:1;background:#00f;{BOX}'></div></div>"
        ));
        assert_eq!(order(&frame), [BLUE, RED], "{display}");
    }
}

#[test]
fn block_backgrounds_then_floats_then_inline_content() {
    // 附录 E：全部流内块背景（树序，跨层级）先于浮动，浮动先于行内块。
    let frame = frame_for(&format!(
        "<div><div style='float:left;background:#f00;{BOX}'></div>\
         <div style='background:#00f;height:5px'><div style='background:#000;height:3px'></div></div>\
         <span style='display:inline-block;background:#0f0;{BOX}'></span></div>\
         <div style='background:#000;height:5px'></div>"
    ));
    assert_eq!(order(&frame), [BLUE, BLACK, BLACK, RED, LIME]);
}

#[test]
fn nested_block_backgrounds_keep_tree_order_across_depth() {
    let frame = frame_for(
        "<div><div style='background:#f00;height:5px'></div></div>\
         <div style='background:#00f;height:5px'></div>",
    );
    assert_eq!(order(&frame), [RED, BLUE]);
}

#[test]
fn float_contents_paint_atomically_but_positioned_descendants_escape() {
    let frame = frame_for(&format!(
        "<div style='float:left;background:#f00;{BOX}'>\
         <div style='position:relative;background:#00f;{BOX}'></div>\
         <div style='background:#0f0;height:4px'></div></div>\
         <div style='background:#000;height:5px'></div>"
    ));
    // 浮动内部按自身阶段原子绘制，其中的定位盒进入外层 0 层。
    assert_eq!(order(&frame), [BLACK, RED, LIME, BLUE]);
}

#[test]
fn overflow_clip_does_not_capture_descendant_layers() {
    // 溢出裁剪不是层叠上下文：z=2 的后代与外层 z=1 的兄弟比较层级，
    // 但仍在它的包含块链上，需要重放祖先的裁剪。
    let frame = frame_for(&format!(
        "<div style='overflow:hidden;height:10px'>\
         <div style='position:relative;z-index:2;background:#f00;height:20px'></div></div>\
         <div style='position:relative;z-index:1;background:#00f;margin-top:-5px;{BOX}'></div>"
    ));
    assert_eq!(fills(&frame), [(BLUE, 0), (RED, 1)]);
}

#[test]
fn absolute_descendant_outside_clip_containing_block_is_not_clipped() {
    let frame = frame_for(&format!(
        "<div style='overflow:hidden;height:10px'>\
         <div style='position:absolute;top:0;background:#f00;{BOX}'></div>\
         <div style='position:relative'><div style='position:absolute;background:#00f;{BOX}'></div></div></div>"
    ));
    // 前者的包含块是初始包含块，不受裁剪；后者的包含块在裁剪盒之内。
    assert_eq!(fills(&frame), [(RED, 0), (BLUE, 1)]);
}

#[test]
fn clip_inside_stacking_context_applies_to_its_layers() {
    let frame = frame_for(&format!(
        "<div style='position:relative;z-index:0;overflow:hidden;height:10px'>\
         <div style='position:relative;z-index:-1;background:#f00;{BOX}'></div>\
         <div style='background:#0f0;{BOX}'></div>\
         <div style='position:relative;z-index:1;background:#00f;{BOX}'></div></div>"
    ));
    assert_eq!(fills(&frame), [(RED, 1), (LIME, 1), (BLUE, 1)]);
}

#[test]
fn fixed_descendant_escapes_clip_unless_transformed_ancestor_contains_it() {
    let frame = frame_for(&format!(
        "<div style='overflow:hidden;height:10px;position:relative'>\
         <div style='position:fixed;background:#f00;{BOX}'></div></div>\
         <div style='overflow:hidden;height:10px;transform:translateX(1px)'>\
         <div style='position:fixed;background:#00f;{BOX}'></div></div>"
    ));
    assert_eq!(fills(&frame), [(RED, 0), (BLUE, 1)]);
}
