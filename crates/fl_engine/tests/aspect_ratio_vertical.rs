//! 竖排与正交书写模式下 `aspect-ratio` 的逻辑轴换算：弹性项目、网格项目、绝对定位盒与替换元素。
//! 期望值都是 Chrome for Testing 158.0.8127.88（360×640、DPR 2、16px）的实测几何；只检查不依赖
//! 字体的尺寸与偏移（页面里没有文字，替换元素只比尺寸）。
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::{BoxNode, LayoutDump};
use std::path::Path;

fn render(content: &str) -> LayoutDump {
    let options = RenderOptions {
        case_id: "unit/aspect-ratio-vertical.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let html = format!("<!doctype html><style>body{{margin:0}}</style>{content}");
    render_html(&html, Path::new("."), &options)
        .unwrap()
        .layout_dump
}

/// 按 path 取节点（与 fl-tree 的 path 一致，body 是 "1"）。
fn node<'a>(dump: &'a LayoutDump, path: &str) -> &'a BoxNode {
    fn find<'a>(n: &'a BoxNode, path: &str) -> Option<&'a BoxNode> {
        if n.path == path {
            return Some(n);
        }
        n.children.iter().find_map(|c| find(c, path))
    }
    find(&dump.root, path).unwrap_or_else(|| panic!("找不到节点 {path}"))
}

/// 断言边框盒尺寸 (宽, 高)。
fn size(dump: &LayoutDump, path: &str, expected: (f64, f64)) {
    let r = node(dump, path).rect;
    assert_eq!((r.width, r.height), expected, "{path}");
}

/// 断言边框盒 (x, y, 宽, 高)。
fn rect(dump: &LayoutDump, path: &str, expected: [f64; 4]) {
    let r = node(dump, path).rect;
    assert_eq!([r.x, r.y, r.width, r.height], expected, "{path}");
}

#[test]
fn vertical_flex_items_use_the_ratio_on_logical_axes() {
    let dump = render(
        r#"<style>.f{display:flex;writing-mode:vertical-rl;height:200px}</style>
<div class="f"><div style="width:40px;aspect-ratio:1/2"></div></div>
<div class="f" style="width:60px"><div style="aspect-ratio:1/2"></div></div>
<div class="f" style="height:60px;align-items:flex-start"><div style="width:20px;aspect-ratio:1/4"></div><div style="height:40px;flex-shrink:0"></div></div>
<div class="f" style="height:60px;align-items:flex-start"><div style="width:20px;aspect-ratio:1/4;min-height:0"></div><div style="height:40px;flex-shrink:0"></div></div>
<div class="f" style="writing-mode:vertical-lr;flex-direction:column;align-items:flex-start"><div style="height:50px;aspect-ratio:2"></div></div>
<div class="f" style="writing-mode:vertical-lr;flex-direction:column;width:60px"><div style="aspect-ratio:1/2"></div><div style="width:40px;flex-shrink:0"></div></div>"#,
    );
    // row 的主轴是行内轴（高度）：块尺寸（宽度）确定时弹性基准尺寸为 40 * 2。
    size(&dump, "1/0/0", (40., 80.));
    // 单行、容器宽度确定且 stretch：按拉伸后的宽度 60 换算。
    size(&dump, "1/1/0", (60., 120.));
    // 自动最小尺寸取比例高度 80，不随容器收缩；min-height: 0 时收缩到 60 - 40。
    size(&dump, "1/2/0", (20., 80.));
    size(&dump, "1/3/0", (20., 20.));
    // column：高度确定、不拉伸时宽度取比例值。
    size(&dump, "1/4/0", (100., 50.));
    // column、交叉轴拉伸到 200：主轴（宽度）基准尺寸 100，自动最小尺寸让它不收缩到容器宽度 60。
    rect(&dump, "1/5/0", [0., 720., 100., 200.]);
    rect(&dump, "1/5/1", [100., 720., 40., 200.]);
}

#[test]
fn vertical_grid_items_follow_alignment_auto_behaviors() {
    let dump = render(
        r#"<style>.g{display:grid;grid-template-columns:60px 80px;grid-template-rows:50px 30px}</style>
<div class="g" style="writing-mode:vertical-rl"><div style="aspect-ratio:2;align-self:stretch"></div><div style="aspect-ratio:1/2"></div><div style="aspect-ratio:2;justify-self:start"></div><div style="aspect-ratio:2;max-width:20px"></div></div>
<div class="g" style="writing-mode:vertical-lr;grid-template-columns:auto 1fr;height:200px"><div style="width:20px;aspect-ratio:1/3"></div><div></div></div>
<div class="g" style="grid-template-columns:50px 30px;grid-template-rows:60px 80px"><div style="aspect-ratio:1/2"></div><div style="aspect-ratio:2;justify-self:start"></div><div style="aspect-ratio:2;align-self:stretch"></div></div>"#,
    );
    // align-self: stretch 显式拉伸块尺寸（宽度）到行轨道 50，高度由比例换算为 25。
    rect(&dump, "1/0/0", [30., 0., 50., 25.]);
    // normal / normal：行内轴（高度）隐式拉伸到列 80，宽度由比例换算。
    rect(&dump, "1/0/1", [40., 60., 40., 80.]);
    // justify-self: start：行内轴 fit-content，块轴隐式拉伸到确定的行轨道 30，高度由比例换算。
    rect(&dump, "1/0/2", [0., 0., 30., 15.]);
    // 块轴 max-width 经比例转移为行内轴上限：拉伸的高度 80 被夹到 10。
    rect(&dump, "1/0/3", [10., 60., 20., 10.]);
    // auto 列取宽度确定的比例项目贡献的高度 20 * 3。
    size(&dump, "1/1/0", (20., 60.));
    size(&dump, "1/1/1", (50., 140.));
    // 横排网格同一机制：justify-self: start 时块尺寸隐式拉伸到行 60、宽度由比例换算；
    // align-self: stretch 时块尺寸显式拉伸到行 80。
    size(&dump, "1/2/0", (50., 100.));
    size(&dump, "1/2/1", (120., 60.));
    size(&dump, "1/2/2", (160., 80.));
}

#[test]
fn vertical_absolute_boxes_resolve_insets_on_logical_axes() {
    let dump = render(
        r#"<style>.p{position:relative;width:200px;height:150px;writing-mode:vertical-rl}.p>div{position:absolute}</style>
<div class="p"><div style="top:0;bottom:0;left:0;right:0;aspect-ratio:2"></div><div style="left:0;right:0;aspect-ratio:2"></div><div style="top:0;width:40px;aspect-ratio:2"></div><div style="top:0;bottom:0;aspect-ratio:1/2;max-width:30px"></div><div style="top:0;bottom:0;aspect-ratio:2"></div></div>
<div class="p" style="writing-mode:horizontal-tb"><div style="writing-mode:vertical-lr;top:0;bottom:0;aspect-ratio:2"></div><div style="writing-mode:vertical-lr;left:0;right:0;aspect-ratio:2;width:40px"></div></div>"#,
    );
    // 四边偏移：行内轴（上下）隐式拉伸优先，宽度由比例换算并向块起点（左侧）溢出。
    rect(&dump, "1/0/0", [-100., 0., 300., 150.]);
    // 只有块偏移（左右）：块尺寸拉伸到 200，行内尺寸由比例换算。
    rect(&dump, "1/0/1", [0., 0., 200., 100.]);
    // 单侧偏移、宽度确定：高度取比例值。
    rect(&dump, "1/0/2", [160., 0., 40., 20.]);
    // 行内轴拉伸被块轴 max-width 经比例转移的上限夹住。
    rect(&dump, "1/0/3", [170., 0., 30., 60.]);
    rect(&dump, "1/0/4", [-100., 0., 300., 150.]);
    // 横排包含块里的竖排盒同样按自身逻辑轴求解。
    rect(&dump, "1/1/0", [0., 150., 300., 150.]);
    rect(&dump, "1/1/1", [0., 150., 40., 20.]);
}

#[test]
fn vertical_replaced_elements_size_in_their_own_writing_mode() {
    let svg =
        "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='20'/%3E";
    let vb = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 40 20'/%3E";
    let dump = render(&format!(
        r#"<style>.v{{writing-mode:vertical-rl;height:180px}}</style>
<div class="v"><img alt="" src="{svg}"><img alt="" src="{svg}" style="width:60px"><img alt="" src="{svg}" style="height:60px;max-width:50px"><img alt="" src="{svg}" style="min-width:30px;max-height:10px"><img alt="" src="{vb}"><svg viewBox="0 0 40 20" style="max-height:40px"></svg><video style="height:100px"></video><video style="aspect-ratio:2;height:40px"></video></div>
<div class="v" style="writing-mode:vertical-lr;display:grid;grid-template-columns:60px 80px;grid-template-rows:50px 30px"><img alt="" src="{svg}"><img alt="" src="{svg}" style="justify-self:stretch;align-self:stretch"><img alt="" src="{vb}"><img alt="" src="{svg}" style="align-self:stretch"></div>"#
    ));
    size(&dump, "1/0/0", (40., 20.));
    // 只给一个尺寸：另一轴按自然比例换算。
    size(&dump, "1/0/1", (60., 30.));
    // 行内尺寸 60 换算的宽度 120 被 max-width 夹到 50，max 不再反推高度。
    size(&dump, "1/0/2", (50., 60.));
    // 块轴 min-width 30 与行内轴 max-height 10 冲突：先定块轴，再按比例与转移的范围定行内轴。
    size(&dump, "1/0/3", (30., 10.));
    // 只有比例、没有自然尺寸：拉伸到可用行内尺寸（容器高度 180）。
    size(&dump, "1/0/4", (360., 180.));
    size(&dump, "1/0/5", (80., 40.));
    // video 没有自然比例：给定高度时宽度仍取默认自然宽度 300；带 aspect-ratio 时按比例换算。
    size(&dump, "1/0/6", (300., 100.));
    size(&dump, "1/0/7", (80., 40.));
    // 竖排网格：normal 对替换元素是 fit-content；显式 stretch 拉伸到区域；只有比例时拉伸到
    // 区域的行内尺寸 60；只有块轴显式拉伸时宽度固定为 30、高度由比例换算。
    size(&dump, "1/1/0", (40., 20.));
    size(&dump, "1/1/1", (50., 80.));
    size(&dump, "1/1/2", (120., 60.));
    size(&dump, "1/1/3", (30., 15.));
}

#[test]
fn orthogonal_items_convert_the_ratio_between_logical_axes() {
    let dump = render(
        r#"<div style="display:flex;height:100px"><div style="writing-mode:vertical-rl;aspect-ratio:2"></div><div style="writing-mode:vertical-lr;height:30px;aspect-ratio:2"></div></div>
<div style="display:grid;grid-template-columns:60px 80px"><div style="writing-mode:vertical-rl;width:40px;aspect-ratio:1/2"></div><div style="writing-mode:vertical-lr;height:30px;aspect-ratio:2"></div></div>
<div style="writing-mode:vertical-rl;height:150px"><div style="writing-mode:horizontal-tb;height:30px;aspect-ratio:2"></div></div>"#,
    );
    // 横排弹性行里的竖排项目：交叉轴拉伸得到行内尺寸 100，主轴（块尺寸）由比例换算为 200。
    rect(&dump, "1/0/0", [0., 0., 200., 100.]);
    rect(&dump, "1/0/1", [200., 0., 60., 30.]);
    // 横排网格里的竖排项目：行内尺寸确定时块尺寸（宽度）由比例换算，不拉伸到列宽。
    size(&dump, "1/1/0", (40., 80.));
    size(&dump, "1/1/1", (60., 30.));
    // 竖排块流里的横排盒：高度确定时宽度由比例换算。
    size(&dump, "1/2/0", (60., 30.));
}

/// CSS 2.2 §10.3.4：先按替换尺寸及 min/max 确定边框盒，再分配行内轴的外边距。
/// 四种外边距按物理起止给定，方向只影响过约束的情形。数据与 Chrome 实测分别核对。
#[test]
fn block_replaced_auto_margins_use_the_final_inline_size() {
    let svg =
        "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='20'/%3E";
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let horizontal = mode == "horizontal-tb";
        let (before, after) = if horizontal {
            ("left", "right")
        } else {
            ("top", "bottom")
        };
        for dir in ["ltr", "rtl"] {
            for (size, w, h) in [
                ("", 46., 26.),
                ("max-width:20px", 26., 16.),
                ("width:444px", 450., 228.),
                ("width:50%", 106., 56.),
                ("height:40px", 86., 46.),
            ] {
                let inline = if horizontal { w } else { h };
                let free = 200. - inline;
                let positions = if free < 0. {
                    if dir == "ltr" {
                        [0., 0., 6., 6.]
                    } else {
                        [free, free - 12., free, free - 12.]
                    }
                } else {
                    [
                        free / 2.,
                        free - 12.,
                        6.,
                        if dir == "ltr" { 6. } else { free - 12. },
                    ]
                };
                for ((start, end), pos) in [
                    ("auto", "auto"),
                    ("auto", "12px"),
                    ("6px", "auto"),
                    ("6px", "12px"),
                ]
                .into_iter()
                .zip(positions)
                {
                    let html = format!(
                        r#"<div style="width:200px;height:200px;writing-mode:{mode};direction:{dir}"><img src="{svg}" style="display:block;padding:2px;border:1px solid;margin-{before}:{start};margin-{after}:{end};{size}"></div>"#
                    );
                    let dump = render(&html);
                    let parent = node(&dump, "1/0").rect;
                    let r = node(&dump, "1/0/0").rect;
                    let actual = if horizontal {
                        r.x - parent.x
                    } else {
                        r.y - parent.y
                    };
                    assert_eq!((actual, r.width, r.height), (pos, w, h), "{html}");
                }
            }
        }
    }
}

#[test]
fn auto_margins_follow_the_containing_blocks_inline_axis() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let horizontal = mode == "horizontal-tb";
        for child_mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            for dir in ["ltr", "rtl"] {
                let page = format!(
                    r#"<div style="width:200px;height:200px;writing-mode:{mode};direction:{dir}"><section style="writing-mode:{child_mode};width:40px;height:20px;margin:auto"><div style="width:10px;height:8px"></div></section></div>"#
                );
                let dump = render(&page);
                let outer = node(&dump, "1/0").rect;
                let r = node(&dump, "1/0/0").rect;
                let inset = if horizontal {
                    r.x - outer.x
                } else {
                    r.y - outer.y
                };
                assert_eq!(inset, if horizontal { 80. } else { 90. }, "{page}");
                let child = node(&dump, "1/0/0/0").rect;
                assert!(
                    child.x >= r.x
                        && child.y >= r.y
                        && child.x + child.width <= r.x + r.width
                        && child.y + child.height <= r.y + r.height,
                    "{page}"
                );
            }
        }
    }
}
