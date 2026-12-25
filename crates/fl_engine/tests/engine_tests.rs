use std::path::{Path, PathBuf};

use fl_conformance::diff;
use fl_engine::css_math::{eval_length_px, LengthContext};
use fl_engine::data_url::{
    is_data_url, is_remote_or_unsupported_scheme, parse_data_url, percent_decode_str,
};
use fl_engine::display_list::DisplayItem;
use fl_engine::dom::{DomTree, NodeKind};
use fl_engine::fonts::FontMetrics;
use fl_engine::hyphenation::HyphenationRegistry;
use fl_engine::pipeline;
use fl_engine::ruby::{
    compute_ruby_overhang, distribute_ruby_space_around, horizontal_rt_vertical_span,
    vertical_rl_rt_horizontal_span,
};
use fl_engine::style::{LineBreak, MatrixInjection, TextTransform, WhiteSpace, WordBreak};
use fl_engine::text::{
    apply_overflow_cluster_floor, apply_text_transform, is_vertical_upright, is_word_separator,
    line_break_opportunities, line_break_opportunities_for_lang,
    line_break_opportunities_with_white_space, segment_graphemes,
};
use fl_engine::vertical_orientation::{vertical_orientation, VerticalOrientation};
use fl_engine::{render_html, RenderOptions};
use fl_tree::{BoxNode, LayoutDump};

#[test]
fn html5_parser_preserves_paths_entities_and_implicit_structure() {
    let dom = DomTree::parse("<!DOCTYPE html><html lang='de'><p>Donau&shy;dampf</p></html>");
    let root = dom.document_element().expect("应自动存在 html 根");
    assert_eq!(dom.tag_name(root), Some("html"));
    assert_eq!(dom.effective_lang(root).as_deref(), Some("de"));

    let opts = RenderOptions {
        case_id: "unit/basic.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let out = render_html(
        "<!DOCTYPE html><html><head><title>T</title></head><body><p>Hello</p></body></html>",
        Path::new("."),
        &opts,
    )
    .unwrap();
    let roundtrip = LayoutDump::from_json(&out.layout_dump.to_json()).unwrap();
    assert_eq!(roundtrip, out.layout_dump);
    assert_eq!(out.layout_dump.root.tag, "html");
    assert_eq!(out.layout_dump.root.children[0].tag, "head");
    assert_eq!(out.layout_dump.root.children[1].tag, "body");
    assert!(out.layout_dump.root.children[0].texts.is_empty());
}

#[test]
fn empty_lang_blocks_inherited_text_transform_locale() {
    let dom = DomTree::parse(
        r#"<!DOCTYPE html><html lang="tr">
        <p id="inherited">I</p>
        <p id="empty" lang="">I<span id="nested">I</span><span id="override" lang="TR">I</span></p>
        </html>"#,
    );

    for (id, expected) in [
        ("inherited", "ı"),
        ("empty", "i"),
        ("nested", "i"),
        ("override", "ı"),
    ] {
        let element = dom
            .nodes
            .iter()
            .find(|node| dom.attr(node.id, "id") == Some(id))
            .expect("应存在要检查的元素");
        let lang = dom.effective_lang(element.id);
        assert_eq!(
            apply_text_transform("I", TextTransform::Lowercase, lang.as_deref()),
            expected,
            "元素 #{id} 的小写结果"
        );
    }
}

#[test]
fn text_graphemes_utf16_turkish_transform_and_thai_dictionary_break() {
    // Emoji 占 2 个 UTF-16 code units，后面字符偏移应为 2。
    let clusters = segment_graphemes("😀a");
    assert_eq!(clusters.len(), 2);
    assert_eq!(clusters[0].utf16_offset, 0);
    assert_eq!(clusters[1].utf16_offset, 2);

    // 土耳其语大小写规则：i -> İ
    assert_eq!(
        apply_text_transform("istanbul ılık", TextTransform::Uppercase, Some("tr")),
        "İSTANBUL ILIK"
    );

    // 泰文无空格词典断行：应产出多处词间断点。
    let thai = "ภาษาไทยเขียนติดกันโดยไม่มีช่องว่างระหว่างคำ";
    let breaks = line_break_opportunities(thai, LineBreak::Normal, WordBreak::Normal);
    assert!(
        breaks.len() >= 6,
        "ICU4X 泰文词典断行应产生多处词边界，实际仅 {} 处",
        breaks.len()
    );

    // UAX #50 竖排直立判定：汉字/假名/谚文/全宽拉丁直立，ASCII 侧转。
    assert!(is_vertical_upright('漢'));
    assert!(is_vertical_upright('あ'));
    assert!(is_vertical_upright('한'));
    assert!(is_vertical_upright('Ａ'));
    assert!(!is_vertical_upright('a'));
    assert!(!is_vertical_upright(' '));
}

#[test]
fn ruby_space_around_overhang_and_rt_cross_axis_metrics() {
    // 「かんじ」(3 个 8px 假名) 在 32px 上均分：内部间隔 8/3 px，首尾 inset 按 Blink LayoutUnit
    // 向零截断为 85/64 = 1.328125 px（与 Chromium 实测 じ 宽 9.328125 px 一致）。
    let (advs, inset) = distribute_ruby_space_around(&["か", "ん", "じ"], &[8.0, 8.0, 8.0], 32.0);
    let expected_inset = 85.0 / 64.0;
    assert!((inset - expected_inset).abs() < 1e-6);
    assert!((advs[0] - (8.0 + 8.0 / 3.0 + expected_inset)).abs() < 1e-6);
    assert!((advs[1] - (8.0 + 8.0 / 3.0)).abs() < 1e-6);
    assert!((advs[2] - (8.0 + expected_inset)).abs() < 1e-6);

    // 拉丁整词无内部机会：首尾各分得一半额外宽度。
    let (latin_advs, latin_inset) = distribute_ruby_space_around(&["z", "ì"], &[3.8, 2.2], 16.0);
    assert!((latin_inset - 5.0).abs() < 1e-6);
    assert!((latin_advs[0] - 8.8).abs() < 1e-6);
    assert!((latin_advs[1] - 7.2).abs() < 1e-6);

    // 「東京」配「とうきょう」(40px > 32px)：base_inset = 2.0，首尾上限各 2.0（是否探出由相邻文本决定）。
    let (start_oh, end_oh) =
        compute_ruby_overhang(fl_engine::style::RubyAlign::SpaceAround, 8.0, 2.0, 8.0);
    assert!((start_oh - 2.0).abs() < 1e-6);
    assert!((end_oh - 2.0).abs() < 1e-6);

    // 水平与竖排 <rt> 交叉轴定位（含空 <rt></rt> 基线高度为 0）。
    let base_m = FontMetrics {
        ascent: 19.0,
        descent: 5.0,
        line_gap: 0.0,
        line_height_normal: 24.0,
        typo_ascent: 14.0,
        typo_descent: 1.0,
    };
    let rt_m = FontMetrics {
        ascent: 9.0,
        descent: 2.0,
        line_gap: 0.0,
        line_height_normal: 11.0,
        typo_ascent: 7.0,
        typo_descent: 0.0,
    };
    assert_eq!(
        horizontal_rt_vertical_span(104.0, base_m, rt_m, false, false),
        (98.0, 11.0)
    );
    assert_eq!(
        horizontal_rt_vertical_span(104.0, base_m, rt_m, true, false),
        (107.0, 0.0)
    );
    assert_eq!(
        vertical_rl_rt_horizontal_span(256.0, 24.0, 16.0, 8.0, rt_m, false, false),
        (274.5, 11.0)
    );
    assert_eq!(
        vertical_rl_rt_horizontal_span(256.0, 24.0, 16.0, 8.0, rt_m, false, true),
        (250.5, 11.0)
    );
}

#[test]
fn vertical_rl_logical_margins_and_root_right_alignment() {
    let opts = RenderOptions {
        case_id: "unit/vertical.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let html = r#"<!DOCTYPE html><html><head><style>
        body { margin: 8px; writing-mode: vertical-rl; height: 20em; }
        p { width: 48px; }
    </style></head><body><p></p><p></p></body></html>"#;
    let out = render_html(html, Path::new("."), &opts).unwrap();
    // 两个 48px 宽段落，中间逻辑 margin-block: 1em = 16px 折叠，首尾与 body 8px 折叠为 16px：
    // body 宽 = 48 + 16 + 48 = 112，html 宽 = 16 + 112 + 16 = 144，靠右对齐 x = 360 - 144 = 216。
    assert_eq!(out.layout_dump.root.rect.x, 216.0);
    assert_eq!(out.layout_dump.root.rect.width, 144.0);
    assert_eq!(out.layout_dump.root.rect.height, 640.0);
    let body = &out.layout_dump.root.children[1];
    assert_eq!(body.rect.x, 232.0);
    assert_eq!(body.rect.width, 112.0);
    assert_eq!(body.rect.height, 320.0);
}

/// 单元测试用渲染参数（基准 16px / normal，等同参考端默认）。
fn unit_opts(case_id: &str) -> RenderOptions {
    RenderOptions {
        case_id: case_id.to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "normal".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

fn render(html: &str) -> LayoutDump {
    render_html(html, Path::new("."), &unit_opts("unit/case.html"))
        .unwrap()
        .layout_dump
}

/// 按 `path` 取节点（与 fl-tree 的 path 一致，如 "1/0/2"）。
fn node<'a>(dump: &'a LayoutDump, path: &str) -> &'a BoxNode {
    fn find<'a>(n: &'a BoxNode, path: &str) -> Option<&'a BoxNode> {
        if n.path == path {
            return Some(n);
        }
        n.children.iter().find_map(|c| find(c, path))
    }
    find(&dump.root, path).unwrap_or_else(|| panic!("找不到节点 {path}"))
}

#[test]
fn flex_and_inline_block_respect_max_inline_size() {
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; width: 300px; font-size: 16px; line-height: 20px }
        .row { display: flex; width: 200px }
        .row > div { flex: 1 1 0px }
        .col { display: flex; flex-direction: column; width: 200px }
        .ib { display: inline-block }
        </style><body>
        <div class="row"><div style="max-inline-size: 60px">a</div><div>b</div></div>
        <div class="row"><div style="max-inline-size: 25%">a</div><div>b</div></div>
        <div class="col"><div style="max-inline-size: 80px">a</div><div style="max-inline-size: 40%">b</div></div>
        <div style="width: 200px"><span class="ib" style="width: 150px; max-inline-size: 70px">a</span><span class="ib" style="max-inline-size: 40%"><div style="width: 150px"></div></span></div>
        <div style="width: 200px"><span class="ib"><div style="width: 150px; max-inline-size: 55px">x</div></span></div>
        </body>"#,
    );
    // flex row：受 max-inline-size 钳制后，剩余主轴空间重新分配给未冻结的兄弟项。
    assert_eq!(node(&dump, "1/0/0").rect.width, 60.0);
    assert_eq!(node(&dump, "1/0/1").rect.width, 140.0);
    assert_eq!(node(&dump, "1/1/0").rect.width, 50.0);
    assert_eq!(node(&dump, "1/1/1").rect.width, 150.0);
    // flex column：交叉轴宽度受 px / 百分比 max-inline-size 钳制。
    assert_eq!(node(&dump, "1/2/0").rect.width, 80.0);
    assert_eq!(node(&dump, "1/2/1").rect.width, 80.0);
    // inline-block：显式宽度、auto 收缩适应及子块内在宽度贡献均受钳制。
    assert_eq!(node(&dump, "1/3/0").rect.width, 70.0);
    assert_eq!(node(&dump, "1/3/1").rect.width, 80.0);
    assert_eq!(node(&dump, "1/4/0").rect.width, 55.0);
}

#[test]
fn max_inline_size_intrinsic_keywords_use_own_content_sizes() {
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; width: 200px }
        .w70 { width: 70px; height: 10px }
        .w300 { width: 300px; height: 10px }
        .ib { display: inline-block }
        .row { display: flex; width: 200px }
        .v { writing-mode: vertical-rl; height: 150px }
        .h40 { width: 10px; height: 40px }
        </style><body>
        <div style="max-inline-size: min-content"><div class="w70"></div></div>
        <div style="max-inline-size: max-content"><div class="w70"></div></div>
        <div style="max-inline-size: fit-content"><div class="w300"></div></div>
        <div style="width: 30px; max-inline-size: max-content"><div class="w70"></div></div>
        <div style="max-inline-size: bogus"><div class="w70"></div></div>
        <div class="row"><div style="flex: 1 1 0px; max-inline-size: max-content"><div class="w70"></div></div><div style="flex: 1 1 0px"></div></div>
        <div><span class="ib" style="width: 150px; max-inline-size: min-content"><div class="w70"></div></span></div>
        <div class="v"><div style="max-inline-size: max-content"><div class="h40"></div></div></div>
        <div class="v" style="writing-mode: vertical-lr"><div style="max-inline-size: max-content"><div class="h40"></div></div></div>
        </body>"#,
    );
    // 关键字按元素自身内容区的 min-content / max-content 解析。
    assert_eq!(node(&dump, "1/0").rect.width, 70.0);
    assert_eq!(node(&dump, "1/1").rect.width, 70.0);
    // fit-content：内容比可用空间宽时取可用空间（min(max-content, max(min-content, 200))）。
    assert_eq!(node(&dump, "1/2").rect.width, 200.0);
    // 上限只收紧不放宽；不认识的值被忽略。
    assert_eq!(node(&dump, "1/3").rect.width, 30.0);
    assert_eq!(node(&dump, "1/4").rect.width, 200.0);
    // flex 项受钳制后，剩余主轴空间分给兄弟项。
    assert_eq!(node(&dump, "1/5/0").rect.width, 70.0);
    assert_eq!(node(&dump, "1/5/1").rect.width, 130.0);
    // inline-block 显式宽度受钳制。
    assert_eq!(node(&dump, "1/6/0").rect.width, 70.0);
    // vertical-rl：行内尺寸为物理高度。
    assert_eq!(node(&dump, "1/7/0").rect.height, 40.0);
    assert_eq!(node(&dump, "1/8/0").rect.height, 40.0);
}

#[test]
fn orthogonal_flow_max_inline_size_uses_inline_axis_containing_size() {
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; width: 300px; font-size: 16px; line-height: 20px }
        .vdef { writing-mode: vertical-rl; width: 200px; height: 120px }
        .vauto { writing-mode: vertical-rl; height: 120px }
        .hchild { writing-mode: horizontal-tb; width: 250px }
        .hdef { writing-mode: horizontal-tb; width: 200px; height: 160px }
        .hauto { writing-mode: horizontal-tb; width: 200px }
        .vchild { writing-mode: vertical-rl; height: 200px; width: 40px }
        </style><body>
        <div class="vdef"><div class="hchild" style="max-inline-size: 50%">x</div><div class="hchild" style="max-inline-size: 70px">y</div></div>
        <div class="vauto"><div class="hchild" style="max-inline-size: 50%">x</div><div class="hchild" style="max-inline-size: 70px">y</div></div>
        <div class="hdef"><div class="vchild" style="max-inline-size: 50%">x</div><div class="vchild" style="max-inline-size: 60px">y</div></div>
        <div class="hauto"><div class="vchild" style="max-inline-size: 50%">x</div><div class="vchild" style="max-inline-size: 60px">y</div></div>
        </body>"#,
    );
    // 竖排父盒内横排子块：有确定宽度按父盒宽度（200px）算百分比，auto 回退视口宽度（360px）。
    assert_eq!(node(&dump, "1/0/0").rect.width, 100.0);
    assert_eq!(node(&dump, "1/0/1").rect.width, 70.0);
    assert_eq!(node(&dump, "1/1/0").rect.width, 180.0);
    assert_eq!(node(&dump, "1/1/1").rect.width, 70.0);
    assert_eq!(node(&dump, "1/1").rect.width, 250.0);
    // 横排父盒内竖排子块：有确定高度按父盒高度（160px）算百分比；高度 auto 时百分比忽略、px 仍生效。
    assert_eq!(node(&dump, "1/2/0").rect.height, 80.0);
    assert_eq!(node(&dump, "1/2/1").rect.height, 60.0);
    assert_eq!(node(&dump, "1/3/0").rect.height, 200.0);
    assert_eq!(node(&dump, "1/3/1").rect.height, 60.0);
}

/// 百分比块尺寸以包含块的内容盒为基准（Blink `ComputeDefiniteBlockSize` /
/// `ResolvePercentageHeight`）：`box-sizing: border-box` 的父盒要扣掉内边距与边框。块子盒、
/// 弹性容器子盒与正交流子盒走同一个 `containing_block_definite_height`。
/// CfT 158 实测：父盒 200px（内边距 20、边框 5）里 `height: 50%` 为 75；父盒 100px 里正交流
/// `height: 50%` 为 25。
#[test]
fn percentage_block_size_resolves_against_border_box_parent_content_box() {
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; font-size: 16px; line-height: 20px }
        .p { box-sizing: border-box; width: 200px; padding: 20px; border: 5px solid }
        </style><body>
        <div class="p" style="height: 200px"><div style="height: 50%"></div></div>
        <div class="p" style="height: 200px"><div style="display: flex; height: 50%"></div></div>
        <div class="p" style="height: 100px"><div style="writing-mode: vertical-rl; height: 50%"></div></div>
        </body>"#,
    );
    assert_eq!(node(&dump, "1/0/0").rect.height, 75.0);
    assert_eq!(node(&dump, "1/1/0").rect.height, 75.0);
    assert_eq!(node(&dump, "1/2/0").rect.height, 25.0);
}

/// 百分比宽度同样以包含块的内容盒为基准（`containing_block_definite_width`）：
/// `box-sizing: border-box` 的父盒扣掉内边距与边框。CfT 158 实测：父盒 200px（内边距 20、
/// 边框 5）里，横排父盒中正交流子盒的 `width: 50%`、竖排父盒中子盒的 width / min-width /
/// max-width 50% 都是 75。
#[test]
fn percentage_width_resolves_against_border_box_parent_content_box() {
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; font-size: 16px; line-height: 20px }
        .p { box-sizing: border-box; width: 200px; padding: 20px; border: 5px solid }
        </style><body>
        <div class="p"><div style="writing-mode: vertical-rl; width: 50%; height: 10px"></div></div>
        <div class="p" style="writing-mode: vertical-rl; height: 300px"><div style="width: 50%"></div><div style="min-width: 50%; width: 10px"></div><div style="max-width: 50%; width: 190px"></div></div>
        </body>"#,
    );
    assert_eq!(node(&dump, "1/0/0").rect.width, 75.0);
    assert_eq!(node(&dump, "1/1/0").rect.width, 75.0);
    assert_eq!(node(&dump, "1/1/1").rect.width, 75.0);
    assert_eq!(node(&dump, "1/1/2").rect.width, 75.0);
}

/// 审查项 4：块容器里文本与块兄弟并列时包进匿名块盒（CSS 2 §9.2.1.1），文本不丢、占行高。
#[test]
fn anonymous_block_boxes_keep_text_around_block_siblings() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; line-height: 20px; } p { margin: 0; height: 30px; }
        </style></head><body><div>Hello <p></p> world</div></body></html>"#,
    );
    let div = node(&dump, "1/0");
    // 匿名块（20）+ p（30）+ 匿名块（20）。
    assert_eq!(div.rect.height, 70.0);
    assert_eq!(node(&dump, "1/0/0").rect.y, 20.0);
    assert_eq!(
        div.texts.len(),
        2,
        "Hello 与 world 两个文本节点都应出现在转储里"
    );
}

/// 审查项 5：与块兄弟并列的行内元素进匿名块按行内排，宽度不是容器宽。
#[test]
fn inline_element_beside_block_sibling_stays_inline() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; line-height: 20px; } div { width: 320px; } p { margin: 0; height: 10px; }
        </style></head><body><div><span></span><p></p></div></body></html>"#,
    );
    let span = node(&dump, "1/0/0");
    assert_eq!(span.rect.width, 0.0, "空 span 宽应为 0 而非 320");
    assert_eq!(
        node(&dump, "1/0").rect.height,
        10.0,
        "只含空行内元素的匿名块不产生行盒"
    );
}

/// 审查项 6：`<br>` 强制断行；inline-block 的 width / padding / border 计入原子盒。
#[test]
fn br_forces_line_break_and_inline_block_uses_its_width() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; line-height: 20px; }
        .ib { display: inline-block; width: 80px; height: 30px; padding: 3px; border: 2px solid; }
        </style></head><body><p style="margin:0">a<br>b<br><br>c</p><p style="margin:0"><span class="ib"></span></p></body></html>"#,
    );
    assert_eq!(
        node(&dump, "1/0").rect.height,
        80.0,
        "a / b / 空行 / c 共 4 行"
    );
    // 第二个 <br> 在第 2 行：矩形顶 = 行顶 20 + 半行距 (20 - 16) / 2 = 22（无字体时回退度量 13 + 3）。
    assert_eq!(node(&dump, "1/0/1").rect.y, 22.0);
    let ib = node(&dump, "1/1/0");
    assert_eq!(ib.rect.width, 90.0);
    assert_eq!(ib.rect.height, 40.0);
}

/// 审查项 7：空块的上下外边距穿透折叠（CSS 2 §8.3.1），并与前后兄弟一起折叠。
#[test]
fn empty_block_margins_collapse_through() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; } .wrap { border-top: 1px solid; }
        .a { margin: 10px 0; height: 10px; } .e { margin: 30px 0 20px; } .n { margin-top: -12px; }
        </style></head><body><div class="wrap"><div class="a"></div><div class="e"></div><div class="a"></div><div class="e"><div class="n"></div></div><div class="a"></div></div></body></html>"#,
    );
    // 第一个 .a：1 + 10 = 11；与空块折叠 max(10, 30, 20, 10) = 30 → 第二个 .a 在 11 + 10 + 30 = 51。
    assert_eq!(node(&dump, "1/0/0").rect.y, 11.0);
    assert_eq!(node(&dump, "1/0/2").rect.y, 51.0);
    // 第二个空块含负外边距子块：正最大 30 + 负最小 -12 = 18 → 第三个 .a 在 51 + 10 + 18 = 79。
    assert_eq!(node(&dump, "1/0/4").rect.y, 79.0);
}

/// 审查项 8：行盒高度由支柱与各行内盒（自身字号、半行距）按基线对齐取并集，大字号内容撑高行盒。
#[test]
fn line_box_grows_with_larger_inline_content() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>body { margin: 0; } p { margin: 0; width: 300px; }</style></head>
        <body><p>a</p><p>a<span style="font-size:2em">B</span></p><p style="line-height:20px">a<span style="font-size:2em">B</span></p></body></html>"#,
    );
    let plain = node(&dump, "1/0").rect.height;
    let big = node(&dump, "1/1").rect.height;
    assert!(big > plain, "2em 内容应撑高 normal 行盒：{big} <= {plain}");
    // 固定 line-height 下，行内盒高度 = 20px 但基线对齐后 32px 字号的半行距为负，行盒仍 ≥ 20。
    assert!(node(&dump, "1/2").rect.height >= 20.0);
}

/// 审查项 9：word-spacing 作用于全部 CSS 词分隔符（含 NBSP）。
#[test]
fn word_separators_include_nbsp() {
    for ch in [
        '\u{0020}',
        '\u{00A0}',
        '\u{1361}',
        '\u{10100}',
        '\u{10101}',
        '\u{1039F}',
        '\u{1091F}',
    ] {
        assert!(is_word_separator(ch), "U+{:04X} 应为词分隔符", ch as u32);
    }
    for ch in ['\u{3000}', '\t', 'a', '\u{2009}'] {
        assert!(!is_word_separator(ch), "U+{:04X} 不是词分隔符", ch as u32);
    }
}

/// 审查项 10：UAX #50 表由 Unicode 17.0.0 VerticalOrientation.txt 生成。
#[test]
fn vertical_orientation_table_matches_unicode_data() {
    assert_eq!(vertical_orientation('a'), VerticalOrientation::Rotated);
    assert_eq!(vertical_orientation('漢'), VerticalOrientation::Upright);
    assert_eq!(vertical_orientation('§'), VerticalOrientation::Upright);
    assert_eq!(vertical_orientation('©'), VerticalOrientation::Upright);
    assert_eq!(vertical_orientation('←'), VerticalOrientation::Rotated);
    assert_eq!(
        vertical_orientation('、'),
        VerticalOrientation::TransformedUpright
    );
    assert_eq!(
        vertical_orientation('ー'),
        VerticalOrientation::TransformedRotated
    );
    assert_eq!(
        vertical_orientation('（'),
        VerticalOrientation::TransformedRotated
    );
    assert_eq!(vertical_orientation('😀'), VerticalOrientation::Upright);
    // 未分配的 CJK 扩展平面默认 U。
    assert_eq!(
        vertical_orientation('\u{3FFFD}'),
        VerticalOrientation::Upright
    );
    // Blink IsUprightInMixedVertical：VO ≠ R 即直立（Tr 用 vert 替换字形直立排）。
    assert!(is_vertical_upright('、'));
    assert!(is_vertical_upright('ー'));
    assert!(!is_vertical_upright('←'));
}

/// 审查项 1：`@layer` 与 `:where()` 按 CSS Cascade 5 处理；两种矩阵注入方式按各自的层叠位置生效。
#[test]
fn cascade_layers_where_and_both_matrix_injections() {
    // 未分层作者样式胜过分层样式，与特异性无关。
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        @layer base { body div#x { width: 100px; } }
        div { width: 50px; }
        :where(div) { height: 7px; }
        div { height: 9px; }
        </style></head><body><div id="x"></div></body></html>"#,
    );
    assert_eq!(node(&dump, "1/0").rect.width, 50.0);
    assert_eq!(node(&dump, "1/0").rect.height, 9.0);

    // `:where(html)` 特异性为 0：普通 <style> 注入（html，特异性 1）胜出；@layer 注入输给未分层作者样式。
    let html = r#"<!DOCTYPE html><html><head><style>:where(html) { font-size: 10px; } div { width: 10em; }</style></head><body><div></div></body></html>"#;
    let mut opts = unit_opts("unit/inject.html");
    opts.font_size_px = 20.0;
    opts.matrix_injection = MatrixInjection::Layer;
    let layer = render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;
    assert_eq!(node(&layer, "1/0").rect.width, 100.0);
    opts.matrix_injection = MatrixInjection::StyleElement;
    let style_el = render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;
    assert_eq!(node(&style_el, "1/0").rect.width, 200.0);
    // 普通 <style> 注入真的出现在 <head> 首位（参考端 DOM 也会有这个元素）。
    assert_eq!(style_el.root.children[0].children[0].tag, "style");
    opts.matrix_injection = MatrixInjection::None;
    let none = render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;
    assert_eq!(node(&none, "1/0").rect.width, 100.0);
}

/// 审查项 13：基础 flex（伸缩、gap、对齐、换行、列方向）。
#[test]
fn flex_container_distributes_main_axis_and_aligns_cross_axis() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; }
        .row { display: flex; width: 320px; gap: 8px; }
        .g1 { flex: 1; height: 10px; } .g2 { flex: 2; height: 20px; } .fx { width: 60px; flex-shrink: 0; height: 30px; }
        .c { display: flex; width: 300px; height: 50px; justify-content: center; align-items: center; }
        .c > div { width: 40px; height: 10px; }
        .w { display: flex; flex-wrap: wrap; width: 300px; } .w > div { width: 120px; height: 10px; }
        .col { display: flex; flex-direction: column; height: 100px; } .col > div { height: 10px; } .col .g1 { flex: 1; }
        </style></head><body>
        <div class="row"><div class="g1"></div><div class="g2"></div><div class="fx"></div></div>
        <div class="c"><div></div><div></div></div>
        <div class="w"><div></div><div></div><div></div></div>
        <div class="col"><div></div><div class="g1"></div><div></div></div>
        </body></html>"#,
    );
    // 320 - 60 - 2×8 = 244 按 1:2 分：81.33 / 162.67。
    let g1 = node(&dump, "1/0/0").rect;
    let g2 = node(&dump, "1/0/1").rect;
    let fx = node(&dump, "1/0/2").rect;
    assert!((g1.width - 244.0 / 3.0).abs() < 1.0 / 32.0);
    assert!((g2.width - 488.0 / 3.0).abs() < 1.0 / 32.0);
    assert_eq!(fx.x, 260.0);
    // 默认 align-items: stretch：自动高度项目拉伸到行高 30，显式高度不变。
    assert_eq!(node(&dump, "1/0").rect.height, 30.0);
    assert_eq!(g1.height, 10.0);
    // 居中：主轴 (300 - 80) / 2 = 110，交叉轴 (50 - 10) / 2 = 20。
    let c0 = node(&dump, "1/1/0").rect;
    assert_eq!((c0.x, c0.y - node(&dump, "1/1").rect.y), (110.0, 20.0));
    // 换行：两项一行，第三项换到第二行。
    assert_eq!(node(&dump, "1/2").rect.height, 20.0);
    assert_eq!(node(&dump, "1/2/2").rect.x, 0.0);
    // 列方向：100 - 20 = 80 给 flex:1 的中间项。
    assert_eq!(node(&dump, "1/3/1").rect.height, 80.0);
    assert_eq!(
        node(&dump, "1/3/2").rect.y - node(&dump, "1/3").rect.y,
        90.0
    );
}

/// 机制 1（CSS Fonts 4 §4.3 / §4.5 / §5.2）：`@font-face` 字体文件缺失、远程 URL、不支持格式或损坏
/// `data:` URL 时不报错，视为该 face 不可用并按 `font-family` 列表回退到下一个族；多 `src` 跳过失效源，
/// 失败不会覆盖同族已有面。
#[test]
fn font_face_missing_remote_and_invalid_src_fallback_without_error() {
    let opts = unit_opts("unit/font-fallback.html");

    // 1. 不依赖磁盘字体文件：首选族指向缺失文件、远程 URL、不支持的 data:font/woff、损坏的 data:font/ttf，
    //    排在 font-family 首位时不报错，且与直接无失效 @font-face 时产出完全一致的 L1 布局树。
    let html_broken_only = r#"<!DOCTYPE html><html><head><style>
        @font-face { font-family: "MissingLocal"; src: url("no-such-font-file.ttf"); }
        @font-face { font-family: "RemoteFace"; src: url("https://example.invalid/font.ttf"); }
        @font-face { font-family: "UnsupportedWoff"; src: url("data:font/woff;base64,d09GRgABAAAAAA=="); }
        @font-face { font-family: "CorruptTtf"; src: url("data:font/ttf;base64,AAAA"); }
        body { margin: 0; font-family: "MissingLocal", "RemoteFace", "UnsupportedWoff", "CorruptTtf", serif; }
        p { margin: 0; }
    </style></head><body><p>Fallback metrics must match exactly.</p></body></html>"#;

    let html_plain = r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; font-family: serif; }
        p { margin: 0; }
    </style></head><body><p>Fallback metrics must match exactly.</p></body></html>"#;

    let out_broken = render_html(html_broken_only, Path::new("."), &opts).unwrap();
    let out_plain = render_html(html_plain, Path::new("."), &opts).unwrap();
    let mismatches = diff::compare(
        &out_plain.layout_dump,
        &out_broken.layout_dump,
        diff::DEFAULT_TOLERANCE,
    );
    assert!(
        mismatches.is_empty(),
        "失效 @font-face 回退后的 L1 树应与直接使用后备族完全一致：{mismatches:?}"
    );

    // 2. 若本机已下载锁定字体，额外验证：多 src 跳过失效源命中真实 TTF，且后续同名失败声明不覆盖有效面。
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fonts_dir = repo_root.join("conformance/fonts/files");
    if fonts_dir.join("NotoSerif.ttf").is_file() {
        let html_direct_fallback = r#"<!DOCTYPE html><html><head><style>
            @font-face { font-family: "LockedFallback"; src: url("NotoSerif.ttf"); }
            body { margin: 0; font-family: "LockedFallback"; }
            p { margin: 0; }
        </style></head><body><p>Fallback metrics must match exactly.</p></body></html>"#;
        let html_with_broken_and_locked = r#"<!DOCTYPE html><html><head><style>
            @font-face { font-family: "MissingLocal"; src: url("no-such-font-file.ttf"); }
            @font-face { font-family: "RemoteFace"; src: url("https://example.invalid/font.ttf"); }
            @font-face { font-family: "CorruptTtf"; src: url("data:font/ttf;base64,AAAA"); }
            @font-face { font-family: "LockedFallback"; src: url("NotoSerif.ttf"); }
            body { margin: 0; font-family: "MissingLocal", "RemoteFace", "CorruptTtf", "LockedFallback"; }
            p { margin: 0; }
        </style></head><body><p>Fallback metrics must match exactly.</p></body></html>"#;
        let html_multi_src = r#"<!DOCTYPE html><html><head><style>
            @font-face {
                font-family: "MultiSrc";
                src: url("https://example.invalid/a.woff2") format("woff2"),
                     url("does-not-exist.ttf") format("truetype"),
                     url("NotoSerif.ttf") format("truetype");
            }
            @font-face {
                font-family: "MultiSrc";
                src: url("still-missing.ttf");
            }
            body { margin: 0; font-family: "MultiSrc"; }
            p { margin: 0; }
        </style></head><body><p>Fallback metrics must match exactly.</p></body></html>"#;
        let out_direct = render_html(html_direct_fallback, &fonts_dir, &opts).unwrap();
        let out_fb = render_html(html_with_broken_and_locked, &fonts_dir, &opts).unwrap();
        let out_multi = render_html(html_multi_src, &fonts_dir, &opts).unwrap();
        assert!(diff::compare(
            &out_direct.layout_dump,
            &out_fb.layout_dump,
            diff::DEFAULT_TOLERANCE,
        )
        .is_empty());
        assert!(diff::compare(
            &out_direct.layout_dump,
            &out_multi.layout_dump,
            diff::DEFAULT_TOLERANCE,
        )
        .is_empty());
    }
}

/// 机制 2（RFC 2397 + WHATWG Fetch §6）：`data:` URL 解码器与 `<link rel="stylesheet" href="data:text/css,...">`。
#[test]
fn data_url_parser_and_stylesheet_link_decoding() {
    // 协议识别：大小写不敏感、避开 Windows 盘符、非 ASCII 前缀不 panic。
    assert!(is_data_url("data:text/css,body{}"));
    assert!(is_data_url("  DATA:text/css;base64,Cg== "));
    assert!(!is_data_url("日本語テスト"));
    assert!(!is_remote_or_unsupported_scheme("C:\\fonts\\a.ttf"));
    assert!(!is_remote_or_unsupported_scheme("D:/fonts/a.ttf"));
    assert!(!is_remote_or_unsupported_scheme("file:///D:/a.css"));
    assert!(!is_remote_or_unsupported_scheme("data:text/css,"));
    assert!(is_remote_or_unsupported_scheme("https://example.com/a.css"));
    assert!(is_remote_or_unsupported_scheme("//cdn.example.com/a.css"));
    assert!(is_remote_or_unsupported_scheme("dictmedia://res/a.ttf"));

    // 百分号解码与非法 % 保留。
    assert_eq!(percent_decode_str("a%20b%ZZ%E4%B8%AD"), "a b%ZZ中");

    // 百分号编码 + fragment 截断。
    let parsed_pct =
        parse_data_url("data:text/css;charset=utf-8,body%20%7B%20margin%3A0%20%7D#frag").unwrap();
    assert_eq!(parsed_pct.media_type, "text/css");
    assert_eq!(parsed_pct.charset.as_deref(), Some("utf-8"));
    assert_eq!(parsed_pct.decode_text(), "body { margin:0 }");

    // forgiving-base64（含换行/空格与无 `=` 填充）与 UTF-8 BOM 剥除。
    // EF BB BF + "p{width:40px}" -> 77u/cHt3aWR0aDo0MHB4fQ==
    let parsed_b64 = parse_data_url("data:text/css;base64, 77u/cHt3aWR0aDo0MHB4fQ\n").unwrap();
    assert_eq!(parsed_b64.media_type, "text/css");
    assert_eq!(parsed_b64.decode_text(), "p{width:40px}");

    // 省略媒体类型默认为 text/plain；空样式表允许通过。
    let parsed_plain = parse_data_url("data:,div%7Bwidth%3A99px%7D").unwrap();
    assert_eq!(parsed_plain.media_type, "text/plain");
    let parsed_empty = parse_data_url("data:text/css,").unwrap();
    assert_eq!(parsed_empty.media_type, "text/css");
    assert_eq!(parsed_empty.decode_text(), "");

    // 端到端渲染：百分号编码 + Base64 + 空表生效；非 text/css 忽略；远程与缺失外链不报错。
    // Base64(".b{height:30px}") = LmJ7aGVpZ2h0OjMwcHh9
    let dump = render(
        r#"<!DOCTYPE html><html><head>
        <link rel="stylesheet" href="data:text/css,body%7Bmargin%3A0%7D.a%7Bwidth%3A120px%3Bheight%3A20px%7D#ignored">
        <link rel="stylesheet" href="data:text/css;base64,LmJ7aGVpZ2h0OjMwcHh9">
        <link rel="stylesheet" href="data:text/css,">
        <link rel="stylesheet" href="data:,.a%7Bwidth%3A10px%7D">
        <link rel="stylesheet" href="https://example.invalid/style.css">
        <link rel="stylesheet" href="missing-local.css">
        </head><body><div class="a"></div><div class="b"></div></body></html>"#,
    );
    assert_eq!(node(&dump, "1/0").rect.width, 120.0);
    assert_eq!(node(&dump, "1/0").rect.height, 20.0);
    assert_eq!(node(&dump, "1/1").rect.height, 30.0);
}

/// 机制 3（HTML Living Standard §15.3.4 + CSS Containment 2 §4.2）：`<details>` / `<summary>` 折叠、
/// 展开、首个直接子 `<summary>` 提升、无 `<summary>` 合成占位与闭态隐藏内容不入显示列表。
#[test]
fn details_summary_closed_open_anonymous_and_display_list() {
    let opts = unit_opts("unit/details.html");
    let html = r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; line-height: 20px; }
        summary { margin-bottom: 15px; }
        p { margin: 0; height: 40px; }
        .hid { background: red; }
        .vis { background: green; }
    </style></head><body>
        <details id="closed"><p class="hid">Hidden body</p><summary>Title</summary></details>
        <details id="opened" open><summary>Title</summary><p class="vis">Visible body</p></details>
        <details id="nosum"><p class="hid">No summary body</p></details>
        <div id="after" style="height:10px"></div>
    </body></html>"#;
    let out = render_html(html, Path::new("."), &opts).unwrap();
    let dump = &out.layout_dump;

    // 1. 闭态 <details>：后方的 <summary> 提升到首槽，::details-content 为高 0 且建立布局隔离的块槽，
    //    summary 的 margin-bottom（15px）被包裹在 details 内部（20 + 15 = 35）而不穿透到后续兄弟。
    let closed = node(dump, "1/0");
    let closed_p = node(dump, "1/0/0");
    let closed_sum = node(dump, "1/0/1");
    assert_eq!(closed.rect.height, 35.0);
    assert_eq!(closed_sum.rect.y, 0.0);
    assert_eq!(
        closed_p.rect.height, 40.0,
        "闭态隐藏后代仍应完成强制布局以匹配 getBoundingClientRect"
    );

    // 2. 展开态 <details open>：紧接在闭态下方（y = 35），包含 summary(20) + margin-bottom(15) + p(40) = 75。
    let opened = node(dump, "1/1");
    assert_eq!(opened.rect.y, 35.0);
    assert_eq!(opened.rect.height, 75.0);

    // 3. 无直接子 <summary> 的闭态 <details>：合成单行 UA summary 占位（高度 20）。
    let nosum = node(dump, "1/2");
    assert_eq!(nosum.rect.y, 110.0);
    assert_eq!(nosum.rect.height, 20.0);
    assert_eq!(node(dump, "1/3").rect.y, 130.0);

    // 4. 显示列表绝不包含闭态隐藏内容的背景绘制项（red），但包含展开态内容（green）。
    let fill_colors: Vec<[u8; 4]> = out
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::FillRect { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert!(
        !fill_colors.contains(&[255, 0, 0, 255]),
        "闭态隐藏后代不应写入显示列表：{fill_colors:?}"
    );
    assert!(
        fill_colors.contains(&[0, 128, 0, 255]),
        "展开态后代应写入显示列表：{fill_colors:?}"
    );
}

/// 机制 4（CSS Values 4 / Selectors 4 / Cascade 5 / Flexbox 1 / HTML §15.5.4）：数学函数、
/// `!important`（含非 ASCII 值不 panic）、结构/逻辑伪类、`box-sizing`、`<button>`、Flex 标题栏与
/// `data-fl-matrix-layer-order` 路径跳过契约。
#[test]
fn css_math_selectors_important_button_and_popup_flex_chrome() {
    // 1. CSS Values 4 数学函数与视口单位。
    let ctx = LengthContext {
        em: 16.0,
        root_fs: 16.0,
        viewport_w: 480.0,
        viewport_h: 480.0,
        percent_base: Some(200.0),
    };
    assert_eq!(eval_length_px("clamp(32px, 9vw, 40px)", ctx), Some(40.0));
    assert_eq!(
        eval_length_px("max(0px, calc((48px - 40px) / 2))", ctx),
        Some(4.0)
    );
    assert_eq!(eval_length_px("min(50%, 80px)", ctx), Some(80.0));
    assert_eq!(
        eval_length_px("calc(1rem + 2 * 10px - 4px)", ctx),
        Some(32.0)
    );

    // 2. 弹窗标题栏综合：!important（含非 ASCII 值不 panic）、:is()/:first-child、border-box、
    //    inline-flex、margin-left:auto、min-height + flex-wrap、order、display:contents、
    //    transform:translateY 与 data-fl-matrix-layer-order 路径跳过。
    let mut opts = unit_opts("unit/popup-chrome.html");
    opts.viewport_width = 480.0;
    opts.viewport_height = 480.0;
    opts.device_pixel_ratio = 1.0;
    let html = r#"<!DOCTYPE html><html><head>
        <style data-fl-matrix-layer-order="">@layer __fl_matrix_base;</style>
        <style>
        * { box-sizing: border-box; }
        body { margin: 0; font-family: "メイリオ", sans-serif; }
        :is(.entry, .other) { padding: 12px 0; }
        .entry:first-child { padding-top: 0 !important; }
        body > div.entry:first-child { padding-top: 24px; }
        .header { display: flex; flex-wrap: wrap; align-items: center; min-height: 48px; gap: 12px; }
        .main { flex: 1 1 auto; min-width: 0; height: 24px; }
        .wrap-contents { display: contents; }
        .btns { display: flex; gap: 4px; margin-left: auto; }
        button.act {
            display: inline-flex; align-items: center; justify-content: center;
            width: clamp(32px, 9vw, 40px); height: clamp(32px, 9vw, 40px);
            padding: 8px; border: 0;
        }
        button.shifted { transform: translateY(1px); }
        button.act > span { display: block; width: 20px; height: 20px; }
        .second { order: 2; }
        .first { order: 1; }
        </style>
    </head><body>
        <div class="entry">
            <div class="header">
                <div class="main"></div>
                <div class="wrap-contents">
                    <div class="btns">
                        <button class="act shifted second"><span></span></button>
                        <button class="act first"><span></span></button>
                    </div>
                </div>
            </div>
        </div>
    </body></html>"#;
    let dump = render_html(html, Path::new("."), &opts)
        .unwrap()
        .layout_dump;

    // head 中带 data-fl-matrix-layer-order 的 <style> 必须被跳过，仅剩 1 个作者 <style>。
    assert_eq!(dump.root.children[0].children.len(), 1);
    assert_eq!(dump.root.children[0].children[0].path, "0/0");

    // :first-child 消除 padding-top: 12px，标题行顶对齐 y = 0 且由 min-height 撑至 48px。
    let header = node(&dump, "1/0/0");
    assert_eq!(header.rect.y, 0.0);
    assert_eq!(header.rect.height, 48.0);

    // 标题区 flex:1 占满 480 - 12(gap) - 84(btns) = 384px，纵向居中 y = (48 - 24) / 2 = 12。
    let main = node(&dump, "1/0/0/0");
    assert_eq!(main.rect.width, 384.0);
    assert_eq!(main.rect.y, 12.0);

    // .btns 穿过 display:contents 参与 Flex，margin-left:auto 推至右端 480 - 84 = 396。
    let btns = node(&dump, "1/0/0/1/0");
    assert_eq!(btns.rect.x, 396.0);
    assert_eq!(btns.rect.width, 84.0);
    assert_eq!(btns.rect.y, 4.0);

    // 按钮尺寸为 40x40；order:1 的第二个按钮排在左（x=396），order:2 且 translateY(1px) 的在右（x=440, y=5）。
    let btn_shifted = node(&dump, "1/0/0/1/0/0");
    let btn_first = node(&dump, "1/0/0/1/0/1");
    assert_eq!(
        (
            btn_first.rect.x,
            btn_first.rect.y,
            btn_first.rect.width,
            btn_first.rect.height
        ),
        (396.0, 4.0, 40.0, 40.0)
    );
    assert_eq!(
        (
            btn_shifted.rect.x,
            btn_shifted.rect.y,
            btn_shifted.rect.width,
            btn_shifted.rect.height
        ),
        (440.0, 5.0, 40.0, 40.0)
    );
    // 按钮内 20x20 图标在 40x40 border-box 中居中（x + 10, y + 10）。
    let icon = node(&dump, "1/0/0/1/0/0/0");
    assert_eq!(
        (icon.rect.x, icon.rect.y, icon.rect.width, icon.rect.height),
        (450.0, 15.0, 20.0, 20.0)
    );
}

/// 审查项 3：hyphens:auto 用 Chromium 自带的 `hyph-*.hyb`（minikin 格式）断字，规则同 Blink。
/// 这里读参考端 Chromium 的整个目录（含俄语）；用 `FL_HYPHEN_DATA=<chrome>/hyphen-data cargo test -- --ignored` 运行。
/// 内置词典（不含俄语）的同类检查见 `src/hyphenation.rs` 的单测。
#[test]
#[ignore = "需要 Chromium 的 hyphen-data 目录：设置 FL_HYPHEN_DATA 后用 --ignored 运行"]
fn hyphenation_matches_blink_with_chromium_dictionaries() {
    let dir = std::env::var("FL_HYPHEN_DATA")
        .expect("未设置 FL_HYPHEN_DATA（Chromium hyphen-data 目录）");
    let reg = HyphenationRegistry::from_dir(Path::new(&dir)).expect("读取 hyphen-data 失败");
    let de = reg.for_lang(Some("de")).expect("缺 de 词典");
    let word = "Rechtsschutzversicherungsgesellschaften";
    let cuts: Vec<&str> = de
        .hyphen_locations(word)
        .iter()
        .map(|&i| &word[..i])
        .collect();
    assert!(
        cuts.contains(&"Rechtsschutzversicherungsgesell"),
        "{cuts:?}"
    );
    // Blink：英语不断首字母大写的词；词长 < 5 不断；前缀 ≥ 2、后缀 ≥ 2。
    let en = reg.for_lang(Some("en")).expect("缺 en 词典");
    assert!(en.hyphen_locations("Internationalization").is_empty());
    assert!(!en.hyphen_locations("internationalization").is_empty());
    assert!(en.hyphen_locations("abcd").is_empty());
    for loc in en.hyphen_locations("internationalization") {
        assert!(loc >= 2 && "internationalization".len() - loc >= 2);
    }
    // 词首引号 / 词尾标点不参与断字，但偏移仍按原串计。
    let quoted = "«Достопримечательности».";
    let ru = reg.for_lang(Some("ru")).expect("缺 ru 词典");
    assert!(ru
        .hyphen_locations(quoted)
        .iter()
        .any(|&i| &quoted[..i] == "«Достопри"));
}

/// 将文本按允许的断行字节边界用 `|` 连接，便于与 UAX #14 / CSS Text 3 规范样例对照。
fn join_breaks(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    lang: Option<&str>,
) -> String {
    let breaks = line_break_opportunities_for_lang(text, line_break, word_break, lang);
    join_at(text, breaks)
}

/// 同 [`join_breaks`]，但按每一行都溢出（`width: 0`）时 Blink 实际取用的断点拼接：
/// 字形簇内只剩最后一个标量前可断（见 `apply_overflow_cluster_floor`）。
fn join_zero_width_breaks(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    lang: Option<&str>,
) -> String {
    let mut breaks = line_break_opportunities_for_lang(text, line_break, word_break, lang);
    apply_overflow_cluster_floor(text, &mut breaks);
    join_at(text, breaks)
}

fn join_at(text: &str, breaks: std::collections::BTreeSet<usize>) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut prev: usize = 0;
    for pos in breaks {
        if pos > prev && pos <= text.len() {
            parts.push(&text[prev..pos]);
            prev = pos;
        }
    }
    if prev < text.len() {
        parts.push(&text[prev..]);
    }
    parts.join("|")
}

/// 归档端恢复原来使用的 ICU 配置，精确端仍按显式等级和书写系统处理。
#[test]
fn line_break_profiles_isolate_archived_icu_rules() {
    use fl_engine::glyph_metrics::{
        with_backend,
        GlyphMetricsBackend::{DirectWrite, Exact, FreeType},
    };
    use LineBreak::{Loose, Normal, Strict};
    for backend in [FreeType, DirectWrite, Exact] {
        with_backend(backend, || {
            for (lang, mode, word, pair, published, archived) in [
                ("ja", Normal, WordBreak::Normal, "あぁ", false, true),
                ("ko", Strict, WordBreak::BreakAll, "カー", false, true),
                ("ko", Normal, WordBreak::Normal, "女〜", false, true),
                ("ko", Loose, WordBreak::Normal, "字・", false, true),
                ("zh-Latn", Loose, WordBreak::Normal, "字！", false, true),
                ("zh", Loose, WordBreak::Normal, "1°", true, false),
                ("zh", Loose, WordBreak::BreakAll, "1°", true, false),
                ("ja", Loose, WordBreak::Normal, "±5", true, false),
                ("ja", Loose, WordBreak::Normal, "a％", true, false),
                ("en", Loose, WordBreak::Normal, "日‐", true, false),
                ("en", Loose, WordBreak::BreakAll, "日‐", true, true),
                ("zh", Loose, WordBreak::Normal, "￥1", true, true),
                ("ja", Loose, WordBreak::Normal, "0％", true, true),
            ] {
                assert_eq!(
                    join_breaks(pair, mode, word, Some(lang)).contains('|'),
                    if backend == Exact {
                        published
                    } else {
                        archived
                    },
                    "{backend:?} {lang} {mode:?} {word:?} {pair}"
                );
            }
        });
    }
}

/// 用仓库内的 Ahem 固定每个前进宽度为一字。一字栏中，不可断的字对一起溢出。
#[test]
fn line_break_profiles_reach_inline_layout() {
    use fl_engine::glyph_metrics::{
        with_backend,
        GlyphMetricsBackend::{DirectWrite, Exact, FreeType},
    };
    let html = r#"<!doctype html><html lang="ja"><style>
        @font-face { font-family: test; src: url("tests/corpus/assets/ahem.woff"); }
        p { font-family: test; font-size: 16px; line-height: 24px; margin: 0; width: 16px; line-break: normal; }
        </style><body><p>あぁ</p><p style="line-break: loose">あぁ</p><p style="line-break: loose">1°</p></body></html>"#;
    for backend in [Exact, FreeType, DirectWrite, Exact] {
        let dump = with_backend(backend, || render(html));
        let expected = if backend == Exact {
            [24.0, 48.0, 48.0]
        } else {
            [48.0, 48.0, 24.0]
        };
        for (idx, height) in expected.into_iter().enumerate() {
            assert_eq!(
                node(&dump, &format!("1/{idx}")).rect.height,
                height,
                "{backend:?} 第 {idx} 段"
            );
        }
    }
}

/// CSS Text 3 §5.2 不允许把 normal 映射到无条件放开 CJ 的 ICU normal。
#[test]
fn explicit_line_break_restricts_kana_across_languages() {
    use LineBreak::{Auto, Loose, Normal, Strict};
    for lang in [None, Some("ja"), Some("ko"), Some("zh-Hans"), Some("en")] {
        for word in [WordBreak::Normal, WordBreak::BreakAll] {
            for mode in [Normal, Strict] {
                assert_eq!(
                    join_breaks("木々あぁカー", mode, word, lang),
                    "木々|あぁ|カー",
                    "{lang:?} {mode:?} {word:?}"
                );
            }
            assert_eq!(
                join_breaks("木々あぁカー", Loose, word, lang),
                "木|々|あ|ぁ|カ|ー",
                "{lang:?} {word:?}"
            );
        }
        assert_eq!(join_breaks("あぁ", Auto, WordBreak::Normal, lang), "あ|ぁ");
        for dash in ['‐', '–'] {
            let pair = format!("中{dash}");
            assert_eq!(
                join_breaks(&pair, Loose, WordBreak::Normal, lang),
                format!("中|{dash}")
            );
            assert_eq!(join_breaks(&pair, Normal, WordBreak::Normal, lang), pair);
            assert_eq!(
                join_breaks(&format!("a{dash}"), Loose, WordBreak::Normal, lang),
                format!("a{dash}")
            );
        }
    }
}

/// CSS Text 3 附录 F。显式书写系统优先，扩展与私用子标签不是文字子标签。
#[test]
fn explicit_line_break_uses_the_declared_writing_system() {
    use LineBreak::{Loose, Normal, Strict};
    for (lang, cj) in [
        ("ja", true),
        ("ZH_hAnt_TW", true),
        ("yue", true),
        ("zh-yue-Hant", true),
        ("en-Hans", true),
        ("ko-Hani", true),
        ("und-Hanb", true),
        ("und-Bopo", true),
        ("und-Jpan", true),
        ("ko-Hrkt", true),
        ("ko-Hira", true),
        ("ko-Kana", true),
        ("ko", false),
        ("zh-Kore", false),
        ("ja-Hang", false),
        ("ja-Jamo", false),
        ("ja-Latn", false),
        ("en-x-Hans", false),
        ("en-u-ca-jpan", false),
        ("x-Hant", false),
    ] {
        let breaks = |s: &str, mode| join_breaks(s, mode, WordBreak::Normal, Some(lang));
        for ch in ['〜', '゠'] {
            let pair = format!("語{ch}");
            assert_eq!(breaks(&pair, Strict), pair, "{lang}");
            for mode in [Normal, Loose] {
                assert_eq!(
                    breaks(&pair, mode).contains('|'),
                    cj,
                    "{lang} {mode:?} {ch}"
                );
            }
        }
        for pair in ["字・", "字！", "字？", "字％", "￥字"] {
            assert_eq!(breaks(pair, Normal), pair, "{lang} {pair}");
            assert_eq!(breaks(pair, Loose).contains('|'), cj, "{lang} {pair}");
        }
    }
}

/// CSS Text 3 §5.2 的方向限定。放开前缀后和后缀前，不改变另一侧或 LB11、LB14。
#[test]
fn explicit_line_break_affixes_apply_to_latin1_and_wide_forms() {
    for lang in ["ja", "zh-Hans", "ko-Hani", "und-Jpan"] {
        let loose = |s: &str| join_breaks(s, LineBreak::Loose, WordBreak::Normal, Some(lang));
        for (src, expected) in [
            ("±3", "±|3"),
            ("100°", "100|°"),
            ("字±字", "字|±|字"),
            ("￥100", "￥|100"),
            ("100％", "100|％"),
            ("A％B", "A|％B"),
            ("（％", "（％"),
            ("±）", "±）"),
            ("￥\u{2060}百", "￥\u{2060}百"),
            ("（・", "（・"),
            ("1%", "1%"),
            ("$3", "$3"),
        ] {
            assert_eq!(loose(src), expected, "{lang} {src}");
        }
    }
    for lang in ["ko", "en", "zh-Latn"] {
        for pair in ["±3", "100°", "￥9", "1％"] {
            assert_eq!(
                join_breaks(pair, LineBreak::Loose, WordBreak::Normal, Some(lang)),
                pair
            );
        }
    }
}

/// UAX #14（Unicode 15.1+ LB19/LB19a）与 CSS Text 3 §5.2 / ICU4C CJ 规则单测：
/// 覆盖简中/港繁/日/韩/英文下 auto/normal/strict/loose/anywhere 及 word-break 组合。
#[test]
fn cjk_line_break_uax14_lb19a_and_css_text3_rules() {
    // 1. 波浪号（U+301C）与双连字符（U+30A0）：中文 auto/normal 允许前断，strict 禁断；
    //    日文显式 normal 允许前断、auto 走 line_normal 禁断、strict 禁断；英文均禁断。
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-HK")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("ja")
        ),
        "少|女|〜|少|年"
    );
    assert_eq!(
        join_breaks("少女〜少年", LineBreak::Auto, WordBreak::Normal, Some("ja")),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("ja")
        ),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("en")
        ),
        "少|女〜|少|年"
    );
    assert_eq!(
        join_breaks(
            "少女゠少年",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "少|女|゠|少|年"
    );

    // 2. 引号 QU：strict 走 UAX #14 LB19/LB19a（依赖两侧 EA ∈ {F, W, H}）；
    //    中文 auto/normal 走 ICU4C line_normal_cj（“ 按非东亚宽 OP 遵守 LB30，” 按 CL）。
    assert_eq!(
        join_breaks(
            "English“中文”English",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "English“中|文”|English"
    );
    assert_eq!(
        join_breaks(
            "English“中文”English",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "English“中|文”English"
    );
    assert_eq!(
        join_breaks(
            "中“English”文字",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|“English”|文|字"
    );
    assert_eq!(
        join_breaks(
            "中“English”文字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中“English”文|字"
    );
    assert_eq!(
        join_breaks(
            "汉字“A”汉字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "汉|字“A”汉|字"
    );
    assert_eq!(
        join_breaks(
            "中文“”中文",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|文“”中|文"
    );
    assert_eq!(
        join_breaks(
            "中文“”中文",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|文|“”|中|文"
    );
    assert_eq!(
        join_breaks(
            "‘单引号’测试",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "‘单|引|号’|测|试"
    );
    assert_eq!(
        join_breaks(
            "‘单引号’测试",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "‘单|引|号’|测|试"
    );
    assert_eq!(
        join_breaks(
            "中‘English’文字",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中‘English’文|字"
    );
    // QU_Other（ASCII 直引号）两侧均禁断；QU_Pi/QU_Pf（法语尖引号）在东亚宽字符间可断。
    assert_eq!(
        join_breaks(
            "中\"文\"字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中\"文\"字"
    );
    assert_eq!(
        join_breaks(
            "中«文»字",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|«文»|字"
    );
    // LB9 组合字符透明吸收：基字符的东亚宽度决定 LB19a。
    assert_eq!(
        join_breaks(
            "e\u{0301}“中”e\u{0301}",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "e\u{0301}“中”e\u{0301}"
    );
    assert_eq!(
        join_breaks(
            "中\u{0301}“文”中",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中\u{0301}|“文”|中"
    );

    // 3. 破折号（B2）与小假名（CJ）。
    assert_eq!(
        join_breaks(
            "测试——断行",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "测|试|——|断|行"
    );
    assert_eq!(
        join_breaks(
            "中——“文”——中",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|——“文”——|中"
    );
    assert_eq!(
        join_breaks(
            "中——“文”——中",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|——|“文”|——|中"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "ぁ|あ|ぃ|い|っ"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "ぁ|あぃ|いっ"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Strict,
            WordBreak::Normal,
            Some("ko")
        ),
        "ぁ|あぃ|いっ"
    );

    // 4. CSS Text 3 §5.2 loose：IN 仅在 IN 之间可断（略…|…，不断 略|…），迭代符、居中标点、
    //    ID 后连字符与东亚宽 PO/PR 按规范放开，且不得短路破坏 LB14（OP ×）。
    assert_eq!(
        join_breaks("略……", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "略…|…"
    );
    assert_eq!(
        join_breaks("略……测试", LineBreak::Loose, WordBreak::Normal, Some("ja")),
        "略…|…|测|试"
    );
    assert_eq!(
        join_breaks("略……测试", LineBreak::Normal, WordBreak::Normal, Some("ja")),
        "略……|测|试"
    );
    assert_eq!(
        join_breaks("人々", LineBreak::Loose, WordBreak::Normal, Some("en")),
        "人|々"
    );
    assert_eq!(
        join_breaks("中・文", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "中|・|文"
    );
    assert_eq!(
        join_breaks("中・文", LineBreak::Loose, WordBreak::Normal, Some("en")),
        "中・|文"
    );
    assert_eq!(
        join_breaks(
            "（〜中",
            LineBreak::Normal,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "（〜|中"
    );
    assert_eq!(
        join_breaks("（・中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "（・|中"
    );
    assert_eq!(
        join_breaks("（々中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "（々|中"
    );
    assert_eq!(
        join_breaks("中‐中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "中|‐|中"
    );
    assert_eq!(
        join_breaks("a‐中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "a‐|中"
    );
    assert_eq!(
        join_breaks(
            "100％中",
            LineBreak::Loose,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "100|％|中"
    );
    assert_eq!(
        join_breaks("a％b", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "a|％b"
    );
    assert_eq!(
        join_breaks("100°中", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "100|°|中"
    );
    assert_eq!(
        join_breaks("中°文", LineBreak::Loose, WordBreak::Normal, Some("zh-CN")),
        "中|°|文"
    );
    assert_eq!(
        join_breaks(
            "中￥100",
            LineBreak::Loose,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|￥|100"
    );

    // 5. line-break: anywhere 与 word-break: keep-all / break-all 交互。
    assert_eq!(
        join_breaks(
            "女〜少",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "女|〜|少"
    );
    // CSS Text 3 §5.2 anywhere：保留可折叠空格在行尾悬挂（不在空格前断，在空格后断），
    // 非断行空格（U+00A0）两侧可断，组合标记与 ZWJ 表情字素簇不拆开。
    assert_eq!(
        join_breaks(
            "He said hi",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("en")
        ),
        "H|e |s|a|i|d |h|i"
    );
    assert_eq!(
        join_breaks(
            "中文 英文",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("zh-CN")
        ),
        "中|文 |英|文"
    );
    assert_eq!(
        join_breaks(
            "a\u{00A0}b e\u{0301} 👨‍👩‍👧c",
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("en")
        ),
        "a|\u{00A0}|b |e\u{0301} |👨‍👩‍👧|c"
    );
    assert_eq!(
        join_breaks(
            "ぁあぃいっ",
            LineBreak::Strict,
            WordBreak::BreakAll,
            Some("zh-CN")
        ),
        "ぁ|あぃ|いっ"
    );
    assert_eq!(
        join_breaks(
            "English“中文”English",
            LineBreak::Normal,
            WordBreak::BreakAll,
            Some("zh-CN")
        ),
        "E|n|g|l|i|s|h“中|文”|E|n|g|l|i|s|h"
    );
    // CSS Text 3 §5.1 break-all：AL/HL/NU/SA 按 ID 处理，放开 a|(、)|c、,|b、0|$、°|C，
    // 但保留 LB=CM 组合标记与 ZWJ 不断，且在 loose 下允许 ID ÷ {‐, –}。
    assert_eq!(
        join_breaks(
            "word,break.a(b)c",
            LineBreak::Normal,
            WordBreak::BreakAll,
            Some("en")
        ),
        "w|o|r|d,|b|r|e|a|k.|a|(b)|c"
    );
    assert_eq!(
        join_breaks(
            "1,000.50$ 100°C",
            LineBreak::Loose,
            WordBreak::BreakAll,
            Some("zh-CN")
        ),
        "1,|0|0|0.|5|0|$ |1|0|0|°|C"
    );
    assert_eq!(
        join_breaks(
            "日‐本–語",
            LineBreak::Loose,
            WordBreak::BreakAll,
            Some("en")
        ),
        "日|‐|本|–|語"
    );
    assert_eq!(
        join_breaks(
            "e\u{0301}a\u{0300} 👨‍👩‍👧中文",
            LineBreak::Normal,
            WordBreak::BreakAll,
            Some("en")
        ),
        "e\u{0301}|a\u{0300} |👨‍👩‍👧|中|文"
    );
    assert_eq!(
        join_breaks(
            "少女〜少年",
            LineBreak::Normal,
            WordBreak::KeepAll,
            Some("zh-CN")
        ),
        "少女|〜|少年"
    );
    assert_eq!(
        join_breaks(
            "々々ゝゞヽヾ",
            LineBreak::Loose,
            WordBreak::KeepAll,
            Some("ja")
        ),
        "々々ゝゞヽヾ"
    );
    assert_eq!(
        join_breaks(
            "中“English”文字",
            LineBreak::Strict,
            WordBreak::KeepAll,
            Some("zh-CN")
        ),
        "中“English”文字"
    );
}

/// break-all 下的 `SA`、LB21a 与 `line-break: anywhere` 的悬挂空白（均经 Chromium 实测）。
#[test]
fn break_all_sa_lb21a_and_anywhere_hanging_spaces() {
    assert_eq!(
        join_breaks("नमस्ते", LineBreak::Auto, WordBreak::BreakAll, Some("hi")),
        "न|म|स्ते"
    );
    assert_eq!(
        join_breaks("👩🏽‍💻ab", LineBreak::Auto, WordBreak::KeepAll, None),
        "👩🏽‍💻|ab"
    );
    assert_eq!(
        join_breaks("co-operate", LineBreak::Auto, WordBreak::KeepAll, None),
        "co-|operate"
    );
    // 默认 Exact 模式遵循 W3C SEALREQ：保护泰、老挝、缅、高棉完整正字法音节簇（前置元音、声调、
    // Coeng 叠辅音与缅甸语闭音节韵尾），绝不把附标或杀音韵尾拆成孤立碎片。
    assert_eq!(
        join_zero_width_breaks("น้ำใจดีมาก", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
        "น้ำ|ใจ|ดี|ม|า|ก"
    );
    assert_eq!(
        join_zero_width_breaks("กิ้", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
        "กิ้"
    );
    assert_eq!(
        join_zero_width_breaks("မြန်မာ", LineBreak::Auto, WordBreak::BreakAll, Some("my")),
        "မြန်|မာ"
    );
    assert_eq!(
        join_zero_width_breaks("ນ້ຳໃຈ", LineBreak::Auto, WordBreak::BreakAll, Some("lo")),
        "ນ້ຳ|ໃຈ"
    );
    assert_eq!(
        join_zero_width_breaks("ក្កខ្មែរ", LineBreak::Auto, WordBreak::BreakAll, Some("km")),
        "ក្ក|ខ្មែ|រ"
    );
    assert_eq!(
        join_breaks("ขี", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
        "ขี"
    );

    // 归档 Blink UTF-16 SA÷SA 探测行为保留在 FreeType 诊断后端下。
    fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::FreeType,
        || {
            assert_eq!(
                join_zero_width_breaks(
                    "น้ำใจดีมาก",
                    LineBreak::Auto,
                    WordBreak::BreakAll,
                    Some("th")
                ),
                "น้|ำ|ใ|จ|ด|ี|ม|า|ก"
            );
            assert_eq!(
                join_zero_width_breaks("กิ้", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
                "กิ|้"
            );
            assert_eq!(
                join_zero_width_breaks("မြန်မာ", LineBreak::Auto, WordBreak::BreakAll, Some("my")),
                "မ|ြ|န|်|မ|ာ"
            );
            assert_eq!(
                join_zero_width_breaks("ນ້ຳໃຈ", LineBreak::Auto, WordBreak::BreakAll, Some("lo")),
                "ນ້|ຳ|ໃ|ຈ"
            );
            assert_eq!(
                join_zero_width_breaks("ក្កខ្មែរ", LineBreak::Auto, WordBreak::BreakAll, Some("km")),
                "ក្|ក|ខ្ម|ែ|រ"
            );
            assert_eq!(
                join_breaks("ขี", LineBreak::Auto, WordBreak::BreakAll, Some("th")),
                "ข|ี"
            );
        },
    );
    assert_eq!(
        join_breaks("ขี", LineBreak::Anywhere, WordBreak::BreakAll, Some("th")),
        "ขี"
    );
    // 整段有两个候选断点。连字符落到下一行行首时才与后面的希伯来字母相连。
    assert_eq!(
        join_breaks("אב-גד", LineBreak::Normal, WordBreak::BreakAll, Some("he")),
        "א|ב|-|ג|ד"
    );
    assert_eq!(
        join_breaks("中-文", LineBreak::Normal, WordBreak::BreakAll, Some("zh")),
        "中-|文"
    );
    assert_eq!(
        join_breaks(
            "a\u{301}b",
            LineBreak::Auto,
            WordBreak::BreakAll,
            Some("en")
        ),
        "a\u{301}|b"
    );
    // UAX #14 LB21a（Unicode 16.0）：HL (HY | BA) × [^HL]，HY 后接 HL 可断、接非 HL 不断。
    assert_eq!(
        join_breaks("שלום-עולם", LineBreak::Auto, WordBreak::Normal, Some("he")),
        "שלום-|עולם"
    );
    assert_eq!(
        join_breaks(
            "שלום\u{2010}abc",
            LineBreak::Auto,
            WordBreak::Normal,
            Some("he")
        ),
        "שלום\u{2010}abc"
    );
    let anywhere = |t: &str, ws: WhiteSpace| -> String {
        let breaks = line_break_opportunities_with_white_space(
            t,
            LineBreak::Anywhere,
            WordBreak::Normal,
            ws,
            None,
        );
        let mut out = String::new();
        let mut prev = 0;
        for b in breaks {
            if b > prev && b <= t.len() {
                if !out.is_empty() {
                    out.push('|');
                }
                out.push_str(&t[prev..b]);
                prev = b;
            }
        }
        out
    };
    // U+3000 在行尾悬挂，其前不断；其他 Zs（U+2002）不悬挂。
    assert_eq!(
        anywhere("中\u{3000}文", WhiteSpace::Normal),
        "中\u{3000}|文"
    );
    assert_eq!(anywhere("a\u{2002}b", WhiteSpace::Normal), "a|\u{2002}|b");
    // 可折叠空白之后的 U+3000 落到下一行行首；悬挂段以 U+3000 开头时整段不断。
    assert_eq!(
        anywhere("a \u{3000}\u{3000}b", WhiteSpace::Normal),
        "a |\u{3000}\u{3000}|b"
    );
    assert_eq!(
        anywhere("a\u{3000} \u{3000}b", WhiteSpace::Normal),
        "a\u{3000} \u{3000}|b"
    );
    // pre-wrap 保留的空白无条件悬挂；break-spaces 不悬挂，空白前也可断。
    assert_eq!(anywhere("a \u{3000}b", WhiteSpace::PreWrap), "a \u{3000}|b");
    assert_eq!(anywhere("a b", WhiteSpace::BreakSpaces), "a| |b");
}

/// CSS Logical Properties `inline-size`/`block-size` 与 CSS Writing Modes §7.3.1
/// 正交竖排容器 `height: auto` 的 `fit-content` 收缩包裹单测。
#[test]
fn logical_sizes_and_orthogonal_vertical_auto_height() {
    // 单元单测环境不依赖外部字体文件：使用 `text-combine-upright: all`（每项在竖排中占
    // 1em 行内高度，40 项 × 20px = 800px 超过 640px 视口，且 635px / 20px = 31 项 = 620px < 635px，
    // 精确区分 fit-content 上限与折列后最大实际列高）。
    let long_tcy = "<span class=\"tcy\">12</span> ".repeat(40);
    let short_tcy = "<span class=\"tcy\">12</span> ".repeat(6);
    let html = format!(
        r#"<!DOCTYPE html><html><head><style>
        body {{ margin: 0; font-size: 20px; line-height: 24px; }}
        .h {{ inline-size: 80px; block-size: 30px; }}
        .v {{ writing-mode: vertical-rl; }}
        .tcy {{ text-combine-upright: all; }}
        .v-explicit p {{ inline-size: 64px; margin: 0 16px; }}
        .v-pad {{ padding-top: 5px; }}
        .v-mar {{ margin: 20px 0; }}
        .v-block p {{ margin: 0; }}
        .v-block-mbp p {{ margin: 10px 0; padding: 4px 0; border-top: 2px solid #000; }}
        .v-definite {{ height: 200px; }}
        </style></head><body>
        <div class="h"></div>
        <section class="v v-explicit"><p></p><p></p></section>
        <div class="v v-pad">{long_tcy}</div>
        <div class="v v-mar">{long_tcy}</div>
        <div class="v v-block"><p>{short_tcy}</p></div>
        <div class="v v-block-mbp"><p>{short_tcy}</p></div>
        <div class="v-definite"><div class="v">{long_tcy}</div></div>
        </body></html>"#
    );
    let dump = render(&html);
    let h_div = node(&dump, "1/0").rect;
    assert_eq!((h_div.width, h_div.height), (80.0, 30.0));
    let v_sec = node(&dump, "1/1").rect;
    // 竖排正交容器 height: auto 应收缩到子 <p> 的 inline-size（64px），而非视口高 640px。
    assert_eq!(v_sec.height, 64.0);
    assert_eq!(node(&dump, "1/1/0").rect.height, 64.0);
    // 超视口长内容 + padding-top: 5px：fit-content 内容高 = 635，边框盒高 = 640（非 620 + 5 = 625）。
    assert_eq!(node(&dump, "1/2").rect.height, 640.0);
    // 超视口长内容 + margin: 20px 0：可用空间扣除上下外边距 40，边框盒高 = 600。
    assert_eq!(node(&dump, "1/3").rect.height, 600.0);
    // 未设 inline-size 的块子元素 <p>（6 × 20px = 120px）：按内在 max-content 收缩到 120px。
    assert_eq!(node(&dump, "1/4").rect.height, 120.0);
    assert_eq!(node(&dump, "1/4/0").rect.height, 120.0);
    // 块子元素带行内方向 margin(20) + padding(8) + border(2) = 30：父高 150，子边框高 130。
    assert_eq!(node(&dump, "1/5").rect.height, 150.0);
    assert_eq!(node(&dump, "1/5/0").rect.height, 130.0);
    // 父块具有确定高度 200px 时，正交竖排容器以 200px 为可用行内空间。
    assert_eq!(node(&dump, "1/6/0").rect.height, 200.0);
}

#[test]
#[ignore = "需要 conformance/fonts/files 中的锁定字体"]
fn wrapped_space_rects_follow_text_node_line_presence() {
    // 用确定宽度的 inline-block + U+2060 词连接符在空格处触发软换行。本引擎不回退系统字体，
    // 无锁定字体时文字不产生字素矩形，因此链接对照字体：
    // 1. 同一文本节点跨两行：在第一行尾与第二行首各产出 1 个矩形（共 2 个）；
    // 2. `</u>` 后文本节点开头的空格：本节点只在第二行有文本，仅在第二行起点产出 1 个矩形；
    // 3. `<span>` 前文本节点末尾的空格：本节点只在第一行有文本，仅在第一行尾产出 1 个矩形；
    // 4. 两个行内元素之间的孤立空格文本节点：两行都无本节点文本，产出 0 个矩形。
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let html = r#"<!doctype html><link rel="stylesheet" href="conformance/fonts/fonts.css"><style>
      body { margin: 0; font-family: var(--fl-font-latin); }
      p { width: 100px; margin: 0; }
      .b { display: inline-block; width: 70px; height: 10px; }
    </style>
    <p><span class="b"></span>x y&#x2060;<span class="b"></span></p>
    <p><u><span class="b"></span>x</u> y&#x2060;<span class="b"></span></p>
    <p><span class="b"></span>x <span>y&#x2060;<span class="b"></span></span></p>
    <p><span><span class="b"></span>x</span> <span>y&#x2060;<span class="b"></span></span></p>"#;
    let dump = render_html(html, &repo_root, &unit_opts("unit/wrapped-space.html"))
        .unwrap()
        .layout_dump;

    let find_space = |p_path: &str| {
        node(&dump, p_path)
            .texts
            .iter()
            .flat_map(|t| t.clusters.iter())
            .find(|c| c.text == " ")
            .expect("段落应包含空格字素簇")
            .rects
            .clone()
    };

    let same_node = find_space("1/0");
    let p0_y = node(&dump, "1/0").rect.y;
    assert_eq!(
        same_node.len(),
        2,
        "同节点跨行应产出 2 个矩形：{same_node:?}"
    );
    assert!(same_node[0].x >= 70.0 && same_node[0].y < p0_y + 10.0);
    assert!(same_node[1].x == 0.0 && same_node[1].y > same_node[0].y);

    let after_u = find_space("1/1");
    let p1_y = node(&dump, "1/1").rect.y;
    assert_eq!(after_u.len(), 1, "仅下一行有同节点文本时应只产出 1 个矩形");
    assert_eq!(after_u[0].x, 0.0);
    assert!(
        after_u[0].y > p1_y + 10.0,
        "矩形应位于第二行：p1_y={p1_y}, {after_u:?}"
    );

    let before_span = find_space("1/2");
    let p2_y = node(&dump, "1/2").rect.y;
    assert_eq!(
        before_span.len(),
        1,
        "仅当前行有同节点文本时应只产出 1 个矩形"
    );
    assert!(
        before_span[0].x >= 70.0,
        "矩形应位于第一行尾：{before_span:?}"
    );
    assert!(
        before_span[0].y < p2_y + 10.0,
        "矩形应位于第一行：p2_y={p2_y}, {before_span:?}"
    );

    let isolated = find_space("1/3");
    assert!(
        isolated.is_empty(),
        "两行都无同节点文本的孤立空格不应产出矩形：{isolated:?}"
    );
}

#[test]
fn text_emphasis_annotation_overflow_extends_line_box_and_column_gap() {
    // 无外部字体时，20px 字号度量 ascent=16 / descent=4 / line-height=20px，
    // norm=(16, 4)，over_diff=0 / under_diff=0，mark_h = round(20 * 0.5) = 10px：
    // 1. margin: 0 + over：无前置边距吸收，行盒高度增至 20 + 10 = 30px；
    // 2. margin-top: 16px + over：16px 前置边距吸收全部 10px 溢出，行盒保持 20px；
    // 3. under：无论边距均计入块尾高度 20 + 10 = 30px。
    let html = r#"<!doctype html><style>
      body { margin: 0; font-size: 20px; line-height: 20px; }
      p { margin: 0; }
      .over { text-emphasis: filled sesame; }
      .under { text-emphasis: filled circle; text-emphasis-position: under left; }
    </style>
    <p><span class="over">傍点</span></p>
    <p style="margin-top: 16px"><span class="over">傍点</span></p>
    <p style="margin-bottom: 16px"><span class="under">傍点</span></p>"#;
    let dump = render(html);
    assert_eq!(node(&dump, "1/0").rect.height, 30.0);
    assert_eq!(node(&dump, "1/1").rect.height, 20.0);
    assert_eq!(node(&dump, "1/2").rect.height, 30.0);
}

#[test]
#[ignore = "需要 conformance/fonts/files 中的锁定字体"]
fn rtl_center_quantization_and_bidi_wrapped_space_end_caret() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let html = r#"<!doctype html><html lang="ar" dir="rtl"><head><meta charset="utf-8">
      <link rel="stylesheet" href="conformance/fonts/fonts.css">
      <style>
        body { margin: 8px; font-family: var(--fl-font-arabic); }
        .j-center { width: 16em; text-align: justify; text-align-last: center; }
        .rtl { width: 17em; direction: rtl; }
        .ltr { width: 17em; direction: ltr; }
      </style></head><body>
      <p class="j-center">فقرة ثانية مضبوطة الطرفين يتوسّط سطرها الأخير بوضوح داخل العمود.</p>
      <p class="rtl">المرجع الأساسي (CSS Writing Modes) يحتوي على نص إنجليزي مثل <bdi>OpenType Layout</bdi> داخل فقرة عربية.</p>
      <p class="ltr">LTR sentence embedding <bdi dir="rtl">اللغة العربية الجميلة الرائعة</bdi> followed by Latin text.</p>
    </body></html>"#;
    let dump = render_html(html, &repo_root, &unit_opts("unit/bidi-caret.html"))
        .unwrap()
        .layout_dump;

    // 居中对齐按 1/64px 向零截断：(max_width - aligned_width) / 2 应落在 1/64px 网格上。
    let j_center = node(&dump, "1/0");
    let last_line_y = j_center.texts[0]
        .clusters
        .iter()
        .filter_map(|c| c.rects.first().map(|r| r.y))
        .fold(f64::NEG_INFINITY, f64::max);
    let last_line_min_x = j_center.texts[0]
        .clusters
        .iter()
        .filter_map(|c| c.rects.first())
        .filter(|r| (r.y - last_line_y).abs() < 0.5 && r.width > 0.0)
        .map(|r| r.x)
        .fold(f64::INFINITY, f64::min);
    let last_line_max_x = j_center.texts[0]
        .clusters
        .iter()
        .filter_map(|c| c.rects.first())
        .filter(|r| (r.y - last_line_y).abs() < 0.5 && r.width > 0.0)
        .map(|r| r.x + r.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let expected_offset =
        (((j_center.rect.width - (last_line_max_x - last_line_min_x)) * 0.5) * 64.0).trunc() / 64.0;
    assert!(
        (last_line_min_x - (j_center.rect.x + expected_offset)).abs() <= 1.0 / 32.0,
        "RTL 居中末行应按 1/64px 向零截断：min_x={last_line_min_x}, expected={}",
        j_center.rect.x + expected_offset
    );

    // RTL 段落内嵌入 LTR `<bdi>` 断行时，尾随空格行尾矩形应落在 LTR 词右缘（而非整行左缘）。
    let rtl_bdi = node(&dump, "1/1/0");
    let e_rect = rtl_bdi.texts[0].clusters[7].rects[0]; // 'e' in "OpenType"
    let sp_rects = &rtl_bdi.texts[0].clusters[8].rects;
    assert_eq!(sp_rects.len(), 2, "应产出当前行尾与下一行首两个零宽矩形");
    assert!(
        (sp_rects[0].x - (e_rect.x + e_rect.width)).abs() <= 1.0 / 32.0,
        "RTL 段落内 LTR 嵌入段断行空格应落在 'e' 右缘：sp={:?}, e={:?}",
        sp_rects[0],
        e_rect
    );

    // LTR 段落内嵌入 RTL `<bdi dir="rtl">` 断行时，尾随空格行尾矩形应落在 RTL 词左缘（而非整行右缘）。
    let ltr_bdi = node(&dump, "1/2/0");
    let sp2 = ltr_bdi.texts[0]
        .clusters
        .iter()
        .find(|c| c.text == " " && c.rects.len() == 2)
        .expect("LTR 段落内的 RTL bdi 应发生断行");
    let prev_word_min_x = ltr_bdi.texts[0]
        .clusters
        .iter()
        .take_while(|c| c.offset < sp2.offset)
        .filter_map(|c| c.rects.first().map(|r| r.x))
        .fold(f64::INFINITY, f64::min);
    assert!(
        (sp2.rects[0].x - prev_word_min_x).abs() <= 1.0 / 32.0,
        "LTR 段落内 RTL 嵌入段断行空格应落在词左缘：sp={:?}, min_x={prev_word_min_x}",
        sp2.rects[0]
    );
}

#[test]
#[ignore = "需要 conformance/fonts/files 中的锁定字体"]
fn cross_inline_shaping_preserves_kerning_and_splits_paint_items() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let html = r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
      <link rel="stylesheet" href="conformance/fonts/fonts.css">
      <style>
        body { margin: 0; font-family: var(--fl-font-latin); }
        .u { color: #1d4e89; text-decoration: underline; text-decoration-skip-ink: none; }
        .av { font-size: 40px; }
        .av b, .av i { font-weight: 400; font-style: normal; }
      </style></head><body>
      <p>y.</p>
      <p><span class="u">y</span>.</p>
      <p><span style="letter-spacing: 2px">y</span>.</p>
      <p>y</p>
      <p class="av">AV</p>
      <p class="av"><span>A</span>V</p>
      <p class="av"><b style="padding-right:5px"><span>A</span></b>V</p>
      <p class="av"><i style="margin-right:5px"><span>A</span></i>V</p>
      <p class="av">A<b style="padding-left:5px"><span>V</span></b></p>
      <p class="av">A<i style="margin-left:5px"><span>V</span></i></p>
      <p class="av">A</p>
    </body></html>"#;
    let out = render_html(html, &repo_root, &unit_opts("unit/cross-inline.html")).unwrap();
    let dump = &out.layout_dump;

    let plain_dot = &node(dump, "1/0").texts[0].clusters[1].rects[0];
    let span_dot = &node(dump, "1/1").texts[0].clusters[0].rects[0];
    let spaced_dot = &node(dump, "1/2").texts[0].clusters[0].rects[0];
    let lone_y = &node(dump, "1/3").texts[0].clusters[0].rects[0];

    // 仅改变颜色/装饰线的行内边界保留 y. 字距调整（相对孤立 y 明显收紧，且与纯文本差不超过 1/64px 边界量化）。
    assert!(
        (span_dot.x - plain_dot.x).abs() <= 1.0 / 64.0,
        "span_dot.x={} vs plain_dot.x={}",
        span_dot.x,
        plain_dot.x
    );
    assert!(
        span_dot.x < lone_y.width - 1.0,
        "跨 span 应触发 y. 字距调整：span_dot.x={} vs lone_y.width={}",
        span_dot.x,
        lone_y.width
    );
    // letter-spacing 不同时不得合并整形，句点位置明显右移。
    assert!(spaced_dot.x > span_dot.x + 1.0);

    // 嵌套祖先盒边（padding/margin，无论在起始侧还是结束侧）都应切断整形，不套用 AV 字距调整。
    let av_plain_v = &node(dump, "1/4").texts[0].clusters[1].rects[0];
    let av_span_v = &node(dump, "1/5").texts[0].clusters[0].rects[0];
    let av_pad_r_v = &node(dump, "1/6").texts[0].clusters[0].rects[0];
    let av_mar_r_v = &node(dump, "1/7").texts[0].clusters[0].rects[0];
    let av_pad_l_v = &node(dump, "1/8/0/0").texts[0].clusters[0].rects[0];
    let av_mar_l_v = &node(dump, "1/9/0/0").texts[0].clusters[0].rects[0];
    let lone_a = &node(dump, "1/10").texts[0].clusters[0].rects[0];
    assert!(
        (av_span_v.x - av_plain_v.x).abs() <= 1.0 / 64.0,
        "无间距跨 span 应保留 AV 字距：span={} vs plain={}",
        av_span_v.x,
        av_plain_v.x
    );
    for (label, v_rect) in [
        ("padding-right ancestor", av_pad_r_v),
        ("margin-right ancestor", av_mar_r_v),
        ("padding-left ancestor", av_pad_l_v),
        ("margin-left ancestor", av_mar_l_v),
    ] {
        assert!(
            v_rect.x >= lone_a.width - 0.1 && v_rect.x > av_plain_v.x + 1.0,
            "{label} 应切断整形而不套用 AV 字距：v.x={} vs lone_a.w={}, plain_v.x={}",
            v_rect.x,
            lone_a.width,
            av_plain_v.x
        );
    }

    // 合并整形后仍按 owner_elem 拆回显示项：蓝色文字和黑点分开，下划线只覆盖 span。
    // `.u` 关闭 skip-ink，避免下划线在 y 的下伸部处断成两段，便于按单段核对宽度。
    let blue = [0x1d, 0x4e, 0x89, 0xff];
    let has_blue_run = out.display_list.items.iter().any(|it| {
        matches!(
            it,
            fl_engine::display_list::DisplayItem::GlyphRun { color, .. } if *color == blue
        )
    });
    let underline_widths: Vec<f64> = out
        .display_list
        .items
        .iter()
        .filter_map(|it| match it {
            fl_engine::display_list::DisplayItem::TextDecoration { width, color, .. }
                if *color == blue =>
            {
                Some(*width)
            }
            _ => None,
        })
        .collect();
    assert!(has_blue_run, "span 应保持独立颜色的 GlyphRun");
    assert_eq!(underline_widths.len(), 1, "仅 span 产出下划线装饰");
    assert!(
        (underline_widths[0] - span_dot.x).abs() <= 0.1,
        "下划线宽度应与 span 对齐而非延伸到句点：{underline_widths:?} vs {}",
        span_dot.x
    );
}

#[test]
#[ignore = "需要 conformance/fonts/files 中的锁定字体"]
fn breakable_ruby_column_splits_across_lines_with_over_overflow() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let html = r#"<!doctype html><html lang="zh-HK"><head><meta charset="utf-8">
      <link rel="stylesheet" href="conformance/fonts/fonts.css">
      <style>
        body { margin: 8px; font-family: var(--fl-font-han-traditional); }
        p { width: 16em; }
      </style></head><body>
      <p>常見詞彙：<ruby>早晨<rt>zou2 san4</rt></ruby>、<ruby>唔該<rt>m4 goi1</rt></ruby>、<ruby>維多利亞港<rt>wai4 do1 lei6 aa3 gong2</rt></ruby>。</p>
    </body></html>"#;
    let dump = render_html(html, &repo_root, &unit_opts("unit/breakable-ruby.html"))
        .unwrap()
        .layout_dump;
    let ruby = node(&dump, "1/0/2");
    let rt = node(&dump, "1/0/2/0");
    let base_clusters = &ruby.texts[0].clusters;
    assert_eq!(base_clusters.len(), 5);
    // 前 4 字「維多利亞」在第 1 行，第 5 字「港」与句号一起折到第 2 行。
    assert_eq!(base_clusters[0].rects[0].y, base_clusters[3].rects[0].y);
    assert!(
        base_clusters[4].rects[0].y > base_clusters[0].rects[0].y,
        "多字 ruby 第 5 字应折到第 2 行：{:?}",
        base_clusters
    );
    // 第 2 行因上置 <rt> 注解溢出而比纯单行高度下移 2px（24 -> 26）。
    let line_gap = base_clusters[4].rects[0].y - base_clusters[0].rects[0].y;
    assert_eq!(
        line_gap,
        base_clusters[0].rects[0].height + 2.0,
        "第 2 行上置 <rt> 应计入 2px 注解溢出：line_gap={line_gap}"
    );
    // <rt> 跨行断行处的空格应产出 2 个零宽矩形（行 1 尾 + 行 2 首）。
    let wrapped_sp = rt.texts[0]
        .clusters
        .iter()
        .find(|c| c.text == " " && c.rects.len() == 2)
        .expect("跨行拆分的 <rt> 折叠空格应产出两个零宽矩形");
    assert_eq!(wrapped_sp.rects[0].width, 0.0);
    assert_eq!(wrapped_sp.rects[1].width, 0.0);
    assert!(wrapped_sp.rects[1].y > wrapped_sp.rects[0].y);
}

fn conformance_env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

/// 与 reference_pointers.mjs 一样，每个组合使用两次独立提取共同记录的输入能力。
fn reference_pointers(roots: [&Path; 2], variant: &str) -> fl_engine::style::Pointers {
    let [corpus, regression] = roots.map(|root| {
        let path = root.join("input").join(format!("{variant}.pointers"));
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("无法读取参考端指针记录 {}：{e}", path.display()))
            .trim()
            .to_owned()
    });
    assert_eq!(corpus, regression, "参考端指针记录不一致 {variant}");
    if corpus == "none" {
        return fl_engine::style::Pointers::NONE;
    }
    let mut devices = Vec::new();
    for name in corpus.split(',') {
        let device: fl_engine::style::Pointer = serde_json::from_value(name.into())
            .unwrap_or_else(|_| panic!("无效指针记录 {variant} {name}"));
        assert!(
            !devices.contains(&device) && devices.len() < 2,
            "无效指针组合 {variant} {corpus}"
        );
        devices.push(device);
    }
    fl_engine::style::Pointers::new(&devices)
}

/// 冒烟用例（`conformance/corpus/smoke`）与引擎回归语料（`crates/fl_engine/tests/corpus`）
/// × 三个 core 变体 L1 严格比对（不过滤任何差异）。`features/` 用例按格子计入 ratchet，见对照脚本。
///
/// 前置：锁定字体（`node conformance/fonts/fetch_fonts.mjs`）与参考答案
/// （`node crates/fl_engine/scripts/conformance.mjs` 生成；回归语料的答案在参考目录的
/// `fl_engine-regression/` 下，由 extract.mjs 以 `--case-root crates/fl_engine/tests/corpus` 提取）。环境变量：
/// `FL_REFERENCE_DIR`（默认 conformance/out/reference）、`FL_MATRIX_INJECTION`（默认 layer，
/// 必须与生成参考答案的提取器一致）、`FL_HYPHEN_DATA`（Chromium hyphen-data 目录）、
/// `FL_GLYPH_METRICS`（字形度量后端 `directwrite` / `freetype`，等价于命令行 `--glyph-metrics`；
/// 命令行显式参数优先于环境变量，都不给时取默认 freetype，与编译平台无关。后端表示「对齐哪个平台的
/// Chromium 生成的参考答案」：参考答案在 Windows 上生成就设 `directwrite`，Linux 上生成用默认的 `freetype`）。
/// 缺任何前置条件直接失败，不跳过。
#[test]
#[ignore = "需要锁定字体与参考端转储（Chromium），见 crates/fl_engine/README.md；用 cargo test -- --ignored 运行"]
fn conformance_all_cases_all_core_variants_strict() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fonts_dir = repo_root.join("conformance/fonts/files");
    assert!(
        fonts_dir.is_dir(),
        "缺锁定字体目录 {}：先跑 node conformance/fonts/fetch_fonts.mjs",
        fonts_dir.display()
    );
    let ref_root = repo_root.join(conformance_env(
        "FL_REFERENCE_DIR",
        "conformance/out/reference",
    ));
    assert!(ref_root.is_dir(), "缺参考答案目录 {}", ref_root.display());
    let injection = MatrixInjection::parse(&conformance_env("FL_MATRIX_INJECTION", "layer"))
        .expect("FL_MATRIX_INJECTION 只能是 layer / style-element / none");
    let hyphen_data_dir = std::env::var("FL_HYPHEN_DATA").ok().map(PathBuf::from);
    assert!(
        hyphen_data_dir.as_ref().is_some_and(|d| d.is_dir()),
        "未设置 FL_HYPHEN_DATA 或目录不存在：参考端 Chromium 会按 hyph-*.hyb 断字，引擎必须用同一份词典"
    );

    // (用例根目录, 参考答案根目录, 用例)：case_id 是用例相对其根目录的路径。
    let corpus = repo_root.join("conformance/corpus");
    let regression = repo_root.join("crates/fl_engine/tests/corpus");
    let regression_ref = ref_root.join("fl_engine-regression");
    let mut smoke: Vec<String> = Vec::new();
    collect_html(&corpus.join("smoke"), &corpus, &mut smoke);
    let mut reg: Vec<String> = Vec::new();
    collect_html(&regression, &regression, &mut reg);
    assert!(smoke.len() >= 9, "冒烟用例数异常：{}", smoke.len());
    assert!(
        !reg.is_empty(),
        "引擎回归语料为空：{}",
        regression.display()
    );
    let mut cases: Vec<(&Path, &Path, String)> = Vec::new();
    cases.extend(
        smoke
            .into_iter()
            .map(|c| (corpus.as_path(), ref_root.as_path(), c)),
    );
    cases.extend(
        reg.into_iter()
            .map(|c| (regression.as_path(), regression_ref.as_path(), c)),
    );
    cases.sort_by(|a, b| a.2.cmp(&b.2));

    use fl_conformance::matrix::{expand, MatrixConfig};
    let matrix = MatrixConfig::from_toml(include_str!("../../../conformance/matrix.toml")).unwrap();
    let mut failures: Vec<String> = Vec::new();
    for v in expand(&matrix, true).unwrap() {
        let pointers = reference_pointers([&ref_root, &regression_ref], &v.id);
        let axes = pipeline::Axes {
            writing_mode: &v.writing_mode,
            theme: &v.theme,
            scale: v.ui_scale,
        };
        let (w, h, dpr, fs, lh) = (
            f64::from(v.viewport_width),
            f64::from(v.viewport_height),
            v.device_pixel_ratio,
            f64::from(v.font_size_px),
            &v.line_height,
        );
        for (case_root, case_ref_root, case) in &cases {
            let opts = RenderOptions {
                case_id: case.clone(),
                viewport_width: w,
                viewport_height: h,
                device_pixel_ratio: dpr,
                font_size_px: fs,
                line_height: lh.to_owned(),
                matrix_injection: injection,
                hyphen_data_dir: hyphen_data_dir.clone(),
                resource_root: Some(std::path::PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../.."
                ))),
            };
            let base = case.trim_end_matches(".html");
            let ref_path = case_ref_root.join(base).join(format!("{}.json", v.id));
            let ref_text = std::fs::read_to_string(&ref_path)
                .unwrap_or_else(|e| panic!("缺参考答案 {}：{e}", ref_path.display()));
            let ref_dump = LayoutDump::from_json(&ref_text).unwrap();
            let path = case_root.join(case);
            let (out, _) = pointers
                .with_file_input(|| {
                    pipeline::render(
                        &std::fs::read_to_string(&path).unwrap(),
                        path.parent().unwrap(),
                        &opts,
                        &axes,
                    )
                })
                .unwrap();
            assert_eq!(out.layout_dump.meta.variant, v.id);
            let mismatches = diff::compare(&ref_dump, &out.layout_dump, diff::DEFAULT_TOLERANCE);
            if !mismatches.is_empty() {
                failures.push(format!(
                    "{case} {}：{} 处不一致，首处 {:?}",
                    v.id,
                    mismatches.len(),
                    mismatches[0]
                ));
            }
        }
    }
    if std::env::var("FL_BROWSER_DIAGNOSTIC").as_deref() == Ok("1") {
        eprintln!("归档文字对照差异 {} 组", failures.len());
        for failure in failures {
            eprintln!("{failure}");
        }
    } else {
        assert!(failures.is_empty(), "L1 不一致：\n{}", failures.join("\n"));
    }
}

fn collect_html(dir: &Path, corpus: &Path, out: &mut Vec<String>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("读不了 {}：{e}", dir.display()));
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_html(&path, corpus, out);
        } else if path.extension().is_some_and(|e| e == "html") {
            let rel = path.strip_prefix(corpus).unwrap();
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// WOFF 1.0 / 2.0 解码：回归语料用到的 `assets/ahem.woff(2)` 还原后与锁定的 Ahem.ttf 逐字形一致
/// （轮廓、advance、lsb 与未变换表逐字节相同；glyf / loca / hmtx 经 WOFF2 §5 逆变换重建）。
#[test]
#[ignore = "需要锁定字体（node conformance/fonts/fetch_fonts.mjs）；用 cargo test -- --ignored 运行"]
fn woff_containers_decode_to_locked_ahem() {
    use rustybuzz::ttf_parser::{Face, GlyphId, OutlineBuilder, Tag};

    #[derive(Default)]
    struct Path2d(Vec<String>);
    impl OutlineBuilder for Path2d {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push(format!("M{x},{y}"));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push(format!("L{x},{y}"));
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.push(format!("Q{x1},{y1},{x},{y}"));
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.push(format!("C{x1},{y1},{x2},{y2},{x},{y}"));
        }
        fn close(&mut self) {
            self.0.push("Z".to_owned());
        }
    }

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ttf_path = manifest.join("../../conformance/fonts/files/Ahem.ttf");
    let ttf = std::fs::read(&ttf_path)
        .unwrap_or_else(|e| panic!("缺锁定字体 {}：{e}", ttf_path.display()));
    let expected = Face::parse(&ttf, 0).expect("Ahem.ttf 应可解析");
    for name in ["ahem.woff", "ahem.woff2"] {
        let raw = std::fs::read(manifest.join("tests/corpus/assets").join(name)).unwrap();
        let sfnt = fl_engine::woff::decode_font_container(raw).unwrap();
        let actual = Face::parse(&sfnt, 0).unwrap_or_else(|e| panic!("{name} 还原后不可解析：{e}"));
        assert_eq!(
            expected.number_of_glyphs(),
            actual.number_of_glyphs(),
            "{name}"
        );
        for g in 0..expected.number_of_glyphs() {
            let g = GlyphId(g);
            assert_eq!(
                expected.glyph_hor_advance(g),
                actual.glyph_hor_advance(g),
                "{name} {g:?}"
            );
            assert_eq!(
                expected.glyph_hor_side_bearing(g),
                actual.glyph_hor_side_bearing(g),
                "{name} {g:?}"
            );
            let (mut pe, mut pa) = (Path2d::default(), Path2d::default());
            assert_eq!(
                expected.outline_glyph(g, &mut pe),
                actual.outline_glyph(g, &mut pa),
                "{name} {g:?}"
            );
            assert_eq!(pe.0, pa.0, "{name} {g:?}");
        }
        for rec in expected.raw_face().table_records {
            let rebuilt = [b"glyf", b"loca", b"hmtx", b"head"]
                .iter()
                .any(|t| rec.tag == Tag::from_bytes(t));
            if !rebuilt {
                assert_eq!(
                    expected.raw_face().table(rec.tag),
                    actual.raw_face().table(rec.tag),
                    "{name} {:?}",
                    rec.tag
                );
            }
        }
    }
}

/// 注入层是否先于作者层登记只由 `AdoptedSheet::predeclared_layer`（即 `MatrixInjection::Layer`）决定，
/// 不看 CSS 文本里有没有层名：同一段 CSS 不预先登记时，注入层排在作者 `@layer base` 之后、反而胜出。
#[test]
fn matrix_layer_predeclaration_is_driven_by_injection() {
    use fl_engine::fonts::FontRegistry;
    use fl_engine::style::{load_document_styles, AdoptedSheet};

    let html = r#"<!DOCTYPE html><html><head><style>
        @layer base { html { font-size: 12px; } }
    </style></head><body></body></html>"#;
    let dom = DomTree::parse(html);
    let root = dom.document_element().expect("有根元素");
    let root_font_size = |adopted: Option<&AdoptedSheet>| -> f64 {
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), adopted, &mut fonts).unwrap();
        engine.compute_tree_with_viewport(&dom, 360.0, 640.0)[&root].font_size
    };

    let layered = MatrixInjection::Layer
        .adopted_sheet(20.0, "normal")
        .unwrap();
    assert_eq!(layered.predeclared_layer, Some(MatrixInjection::LAYER_NAME));
    assert_eq!(root_font_size(Some(&layered)), 12.0);

    let not_predeclared = AdoptedSheet {
        predeclared_layer: None,
        ..layered
    };
    assert_eq!(root_font_size(Some(&not_predeclared)), 20.0);
    assert_eq!(root_font_size(None), 12.0);

    assert!(MatrixInjection::StyleElement
        .adopted_sheet(20.0, "normal")
        .is_none());
    assert!(MatrixInjection::StyleElement
        .head_style_element(20.0, "normal")
        .is_some());
    assert!(MatrixInjection::None
        .adopted_sheet(20.0, "normal")
        .is_none());
}

#[test]
fn turkic_case_mapping_respects_dot_context() {
    for lang in ["tr", "tr-TR", "az", "az-Latn"] {
        let lower = |text| apply_text_transform(text, TextTransform::Lowercase, Some(lang));
        assert_eq!(lower("I\u{307}"), "i");
        assert_eq!(lower("İI"), "iı");
        // 下加点（CCC 220）可跨过，上加锐音（230）和新基字符（0）会阻断。
        assert_eq!(lower("I\u{323}\u{307}"), "i\u{323}");
        assert_eq!(lower("I\u{301}\u{307}"), "ı\u{301}\u{307}");
        assert_eq!(lower("IA\u{307}"), "ıa\u{307}");
        assert_eq!(lower("I\u{307}\u{307}"), "i\u{307}");
        assert_eq!(
            apply_text_transform("iı", TextTransform::Uppercase, Some(lang)),
            "İI"
        );
    }
    for lang in [None, Some("en"), Some("aze")] {
        assert_eq!(
            apply_text_transform("I\u{307}", TextTransform::Lowercase, lang),
            "i\u{307}"
        );
    }
}

#[test]
fn turkic_dotted_i_corpus_uses_inherited_lang() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/turkic-dotted-i.html");
    let dom = DomTree::parse(&std::fs::read_to_string(path).expect("读取 turkic-dotted-i.html"));
    let divs: Vec<_> = dom
        .nodes
        .iter()
        .filter(|n| dom.tag_name(n.id) == Some("div"))
        .collect();
    let expected = [
        (Some("tr"), TextTransform::Lowercase, "i i ı"),
        (Some("az-latn"), TextTransform::Lowercase, "i i ı"),
        (Some("az"), TextTransform::Uppercase, "İ I"),
    ];
    assert_eq!(divs.len(), expected.len());
    for (div, (lang, transform, out)) in divs.iter().zip(expected) {
        let text: String = div
            .children
            .iter()
            .filter_map(|&c| match &dom.node(c).kind {
                NodeKind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let effective = dom.effective_lang(div.id);
        assert_eq!(effective.as_deref(), lang);
        assert_eq!(
            apply_text_transform(&text, transform, effective.as_deref()),
            out,
            "lang={lang:?} 文本 {text:?}"
        );
    }
}

#[test]
fn under_ruby_extends_only_the_missing_descent() {
    // 无外部字体时引擎的 20px 基文度量为 16 + 4，10px 注音为 8 + 2。
    // 24px 行高各分 2px 行距。基线在 18px，基文下沿在 22px，下置注音再占 10px。
    // 同行两列只占一层，已有的下行距可容纳时不再增高。
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; font-size: 20px; line-height: 24px; ruby-position: under }
        </style><body>
        <div><ruby>山<rt>やま</rt></ruby><ruby>川<rt>かわ</rt></ruby></div>
        <div style="line-height: 48px"><ruby>日<rt>ひ</rt></ruby></div>
        <div><ruby>木<rt></rt></ruby></div>
        </body>"#,
    );
    assert_eq!(node(&dump, "1/0").rect.height, 32.0);
    assert_eq!(node(&dump, "1/0/0").rect.y, 2.0);
    assert_eq!(node(&dump, "1/0/0/0").rect.y, 22.0);
    assert_eq!(node(&dump, "1/0/1/0").rect.y, 22.0);
    assert_eq!(node(&dump, "1/1").rect.y, 32.0);
    assert_eq!(node(&dump, "1/1").rect.height, 48.0);
    assert_eq!(node(&dump, "1/2").rect.height, 24.0);
}

#[test]
fn max_inline_size_limits_the_content_box_before_layout() {
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; width: 200px; font-size: 10px }
        div { max-inline-size: 12em }
        </style><body><div style="padding: 2px"><section style="width: 100%"></section></div>
        <div style="width: 180px; max-inline-size: 40%"></div>
        <div style="width: 60px"></div>
        <div style="max-inline-size: -10px; max-inline-size: auto"></div>
        <div style="max-inline-size: none"></div>
        <div style="max-inline-size: 0"></div></body>"#,
    );
    assert_eq!(node(&dump, "1/0").rect.width, 124.0);
    assert_eq!(node(&dump, "1/0/0").rect.width, 120.0);
    assert_eq!(node(&dump, "1/1").rect.width, 80.0);
    assert_eq!(node(&dump, "1/2").rect.width, 60.0);
    assert_eq!(node(&dump, "1/3").rect.width, 120.0);
    assert_eq!(node(&dump, "1/4").rect.width, 200.0);
    assert_eq!(node(&dump, "1/5").rect.width, 0.0);
}

#[test]
fn vertical_rl_max_inline_size_limits_height() {
    let dump = render(
        r#"<!doctype html><style>
        html { writing-mode: vertical-rl }
        body { margin: 0; height: 200px }
        div { width: 70px; height: 160px; max-inline-size: 25% }
        </style><body><div></div></body>"#,
    );
    let rect = &node(&dump, "1/0").rect;
    assert_eq!(rect.width, 70.0);
    assert_eq!(rect.height, 50.0);
}

#[test]
fn nested_var_fallback_preserves_width() {
    let dump = render(include_str!("corpus/nested-var-fallback.html"));
    assert_eq!(node(&dump, "1/0").rect.width, 80.0);
    assert_eq!(node(&dump, "1/1").rect.width, 80.0);
    assert_eq!(node(&dump, "1/2").rect.width, 42.0);
}

#[test]
fn unitless_line_height_uses_the_childs_rounded_font_size() {
    let dump = render(
        r#"<!doctype html><style>body { margin: 0; line-height: 2 }</style><body>
        <div style="font-size: 15.4px">a<br>b<br>c</div>
        <div style="font-size: 16.1px">a<br>b<br>c</div>
        <div style="font-size: 18.4px; line-height: 1.75">a<br>b<br>c</div>
        <div style="font-size: 15.4px; line-height: 28px">a<br>b</div></body>"#,
    );
    // 三个小数字号分别覆盖进位、舍去和倍率乘积仍有不足一个布局单位的尾数。
    assert_eq!(node(&dump, "1/0").rect.height, 3.0 * 30.8125);
    assert_eq!(node(&dump, "1/1").rect.height, 3.0 * 32.1875);
    assert_eq!(node(&dump, "1/2").rect.height, 3.0 * 32.203125);
    assert_eq!(node(&dump, "1/3").rect.height, 56.0);
}

#[test]
fn vertical_lr_block_flow_margins_max_inline_size_and_orthogonal_children() {
    // 1. 根文档 vertical-lr：从左向右堆叠，x=0 左对齐，水平外边距折叠，max-inline-size 限制物理高度。
    let html = r#"<!DOCTYPE html><html lang="ja"><head><style>
        body { margin: 8px; writing-mode: vertical-lr; height: 240px; }
        p { margin: 0 10px 0 6px; width: 30px; }
        .px { max-inline-size: 100px; }
        .pct { max-inline-size: 50%; }
        .horiz { writing-mode: horizontal-tb; max-inline-size: 120px; width: 200px; height: 40px; }
    </style></head><body>
        <p class="px">A</p>
        <p class="pct">B</p>
        <div class="horiz">C</div>
    </body></html>"#;
    let out = render(html);
    let root = &out.root;
    assert_eq!(root.rect.x, 0.0, "vertical-lr 根盒应左对齐至 x=0");
    let body = &root.children[1];
    let p0 = &body.children[0];
    let p1 = &body.children[1];
    let horiz = &body.children[2];
    assert_eq!(body.rect.x, 8.0);
    assert_eq!(p0.rect.x, 8.0, "首块左外边距 6 与 body 8 折叠为 8");
    assert_eq!(p0.rect.height, 100.0, "max-inline-size: 100px 钳制竖排高度");
    assert_eq!(
        p1.rect.x,
        8.0 + 30.0 + 10.0,
        "次块按 max(10, 6)=10 向右推进"
    );
    assert_eq!(
        p1.rect.height, 120.0,
        "max-inline-size: 50% 按 240px 钳制为 120px"
    );
    assert_eq!(horiz.rect.x, p1.rect.x + 30.0 + 10.0);
    assert_eq!(
        horiz.rect.width, 120.0,
        "vertical-lr 内正交横排子块受 max-inline-size 限制"
    );

    // 2. 横排父盒内的正交 vertical-lr 块、inline-block 与 flex-direction: column 项。
    let ortho_html = r#"<!DOCTYPE html><html lang="ja"><head><style>
        body { margin: 8px; }
        .wrap { height: 200px; }
        .vlr { writing-mode: vertical-lr; max-inline-size: 50%; width: 40px; height: 180px; }
        .flex { display: flex; flex-direction: column; width: 300px; height: 200px; }
        .flex-vlr { writing-mode: vertical-lr; max-inline-size: 90px; height: 150px; }
    </style></head><body>
        <div class="wrap"><div class="vlr">A</div></div>
        <div class="flex"><div class="flex-vlr">B</div></div>
    </body></html>"#;
    let ortho = render(ortho_html);
    let ortho_body = &ortho.root.children[1];
    let vlr = &ortho_body.children[0].children[0];
    let flex_vlr = &ortho_body.children[1].children[0];
    assert_eq!(
        vlr.rect.height, 100.0,
        "正交 vertical-lr 的 50% 按父高度 200px 算"
    );
    assert_eq!(
        flex_vlr.rect.height, 90.0,
        "flex 列容器内 vertical-lr 受 max-inline-size 钳制"
    );
    assert_eq!(flex_vlr.rect.width, 300.0, "flex 列容器交叉轴拉伸至 300px");
}

/// #60 补验证：`!important` 的 8 种层叠组合（CSS Cascade 5 §6.1 / §6.4）在 `cargo test` 下直接锁住，
/// 不依赖参考端产物。回归语料 `cascade-important.html` 里每个方块的正确宽度都写在注释里
/// （101、103 … 115px，content box），把 `!important` 当普通声明时会变成右侧的「错误值」。
#[test]
fn important_cascade_corpus_follows_cascade5_order() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = std::fs::read_to_string(corpus.join("cascade-important.html"))
        .expect("读取 cascade-important.html");
    let dump = render_html(
        &html,
        &corpus,
        &unit_opts("fl_engine-regression/cascade-important.html"),
    )
    .unwrap()
    .layout_dump;
    for (i, label) in [
        "k1 具名层 important：先声明的层胜出",
        "k2 分层 important 胜过未分层 important",
        "k3 较晚的层 important 也胜过未分层 important",
        "k4 低特异度 important 胜过高特异度普通声明",
        "k5 作者 important 胜过 style 属性普通声明",
        "k6 同块内先写的 important 胜过后写的普通声明",
        "k7 style 属性 important 胜过作者各层 important",
        "k8 自定义属性的 important 胜过后写的普通声明",
    ]
    .iter()
    .enumerate()
    {
        let content = 101.0 + 2.0 * i as f64;
        // `.k` 有 1px 边框，rect 是 border box。
        assert_eq!(
            node(&dump, &format!("1/{i}")).rect.width,
            content + 2.0,
            "{label}"
        );
    }
    // k8 的字体族 important（值含非 ASCII 族名）胜过 style 属性与高特异度普通声明：
    // 用锁定的 Ahem（1em 方块），10px 下 "A" 前进量正好 10px；回退到普通拉丁字体则不是。
    let k8 = node(&dump, "1/7");
    let first = &k8.texts[0].clusters[0];
    assert_eq!(first.text, "A");
    assert_eq!(first.rects[0].width, 10.0, "k8 字体族 important 未生效");
}

/// #60 补验证：`<button>` 的 UA 样式把 letter-spacing / word-spacing / text-transform 重置为初始值
/// （HTML §15.5.4 的 button 呈现规则），作者写 `inherit` 或具体值时胜过 UA 重置；普通块照常继承。
#[test]
fn button_ua_resets_inherited_text_spacing_and_transform() {
    let dom = DomTree::parse(
        r#"<!DOCTYPE html><html><head><style>
        .host { letter-spacing: 3px; word-spacing: 10px; text-transform: uppercase; }
        .inh { letter-spacing: inherit; word-spacing: inherit; text-transform: inherit; }
        .custom { letter-spacing: 2px; word-spacing: 6px; text-transform: capitalize; }
        </style></head><body><div class="host">
        <p id="p">x</p>
        <button id="reset">x</button>
        <button id="inh" class="inh">x</button>
        <button id="custom" class="custom">x</button>
        </div></body></html>"#,
    );
    let mut fonts = fl_engine::fonts::FontRegistry::new();
    let engine =
        fl_engine::style::load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
    let styles = engine.compute_tree_with_viewport(&dom, 360.0, 640.0);
    for (id, expected) in [
        ("p", (3.0, 10.0, TextTransform::Uppercase)),
        ("reset", (0.0, 0.0, TextTransform::None)),
        ("inh", (3.0, 10.0, TextTransform::Uppercase)),
        ("custom", (2.0, 6.0, TextTransform::Capitalize)),
    ] {
        let el = dom
            .nodes
            .iter()
            .find(|n| dom.attr(n.id, "id") == Some(id))
            .unwrap_or_else(|| panic!("缺元素 #{id}"));
        let s = &styles[&el.id];
        assert_eq!(
            (s.letter_spacing, s.word_spacing, s.text_transform),
            expected,
            "#{id}"
        );
    }
}

/// #60 补验证：CSS Transforms 1 的百分比 translate 相对 border box（§6 transform-box 默认
/// border-box），`scale()` 默认围绕 50% 50% 的 transform-origin，链式变换从右往左作用于点，
/// 嵌套变换逐层复合。rect 与参考端 getBoundingClientRect 一致，是变换后 border box 的包围盒。
/// 全部用空块，结果与字体无关，期望值按规范手算。
#[test]
fn percent_translate_scale_and_transform_origin() {
    let dump = render(
        r#"<!DOCTYPE html><html><head><style>
        body { margin: 0; }
        .pct { width: 80px; height: 20px; padding: 5px 10px; border: 5px solid; transform: translate(50%, -25%); }
        .calc { width: 100px; height: 30px; border: 2px solid; transform: translateX(calc(25% + 4px)) translateY(-50%); }
        .center { width: 100px; height: 40px; padding: 4px; border: 2px solid; transform: scale(1.5); }
        .aniso { width: 80px; height: 20px; transform-origin: 0 0; transform: scale(0.5, 2); }
        .ts { width: 60px; height: 20px; transform-origin: left top; transform: translate(20px, 0) scale(2); }
        .st { width: 60px; height: 20px; transform-origin: left top; transform: scale(2) translate(20px, 0); }
        .outer { width: 120px; height: 30px; transform-origin: top left; transform: scale(1.5); }
        .inner { width: 40px; height: 20px; transform: translate(50%, 0); }
        </style></head><body>
        <div class="pct"></div>
        <div class="calc"></div>
        <div class="center"></div>
        <div class="aniso"></div>
        <div class="ts"></div>
        <div class="st"></div>
        <div class="outer"><div class="inner"></div></div>
        </body></html>"#,
    );
    let rect = |path: &str| {
        let r = &node(&dump, path).rect;
        (r.x, r.y, r.width, r.height)
    };
    // 变换不影响流内位置：各块的布局 y 依次为 0、40、74、126、146、166、186。
    // border box 110×40，translate(50%, -25%) = (+55, -10)。
    assert_eq!(rect("1/0"), (55.0, -10.0, 110.0, 40.0));
    // border box 104×34：translateX(26 + 4)、translateY(-17)。
    assert_eq!(rect("1/1"), (30.0, 23.0, 104.0, 34.0));
    // border box 112×52 绕中心 (56, 100) 放大 1.5 倍 → 168×78。
    assert_eq!(rect("1/2"), (-28.0, 61.0, 168.0, 78.0));
    // 原点 0 0 的非等比缩放。
    assert_eq!(rect("1/3"), (0.0, 126.0, 40.0, 40.0));
    // 先 translate 后 scale：x' = 2x + 20；先 scale 后 translate：x' = 2(x + 20)。
    assert_eq!(rect("1/4"), (20.0, 146.0, 120.0, 40.0));
    assert_eq!(rect("1/5"), (40.0, 166.0, 120.0, 40.0));
    // 外层左上原点放大 1.5；内层先 translate(50%) = +20，再被外层放大到 +30、60×30。
    assert_eq!(rect("1/6"), (0.0, 186.0, 180.0, 45.0));
    assert_eq!(rect("1/6/0"), (30.0, 186.0, 60.0, 30.0));
}

/// 跨过禁用自动间距的文本和无机会的中间项，空隙随右侧数字进入新盒。
#[test]
fn autospace_tracks_the_owning_text_item_across_disabled_runs() {
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese);text-autospace:normal}p{margin:0}.off{text-autospace:no-autospace}</style><body><p>山<span class="off">abc</span>林<b>123</b>海</p><p>林<b>123</b>海</p>"#;
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    for backend in [
        GlyphMetricsBackend::FreeType,
        GlyphMetricsBackend::DirectWrite,
    ] {
        let d = with_backend(backend, || {
            render_html(html, &fonts, &unit_opts("unit/spacing.html"))
        })
        .unwrap()
        .layout_dump;
        let after_disabled = node(&d, "1/0");
        let direct = node(&d, "1/1");
        let left = after_disabled.texts[1].clusters[0].rects[0].width;
        let first = direct.texts[0].clusters[0].rects[0].width;
        // 两种平台的标称前进量经 LayoutUnit 吸附后不同，间距归属转移恰好 1/8 em。
        assert_eq!(first - left, 2.);
        assert_eq!(
            after_disabled.children[1].rect.width - direct.children[0].rect.width,
            2.
        );
    }
}

#[test]
fn vertical_justification_expands_the_wrapper_not_the_digits() {
    let corpus =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/corpus/features/japanese");
    let html = std::fs::read_to_string(corpus.join("text-justify.html")).unwrap();
    let mut opts = unit_opts("features/japanese/text-justify.html");
    opts.font_size_px = 20.;
    opts.viewport_width = 390.;
    opts.viewport_height = 844.;
    opts.line_height = "1.5".into();
    let d = render_html(&html, &corpus, &opts).unwrap().layout_dump;
    assert_eq!(node(&d, "1/16/0").children.len(), 2);
    for child in &node(&d, "1/16/0").children {
        let digit = &child.texts[0].clusters[0].rects[0];
        assert_eq!(digit.height, 20.);
        assert_eq!(child.rect.height, 20.171875);
        assert_eq!(child.rect.y, digit.y);
    }
}

#[test]
fn column_flex_reflows_vertical_children_to_the_final_main_size() {
    let corpus =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/corpus/features/japanese");
    let html = std::fs::read_to_string(corpus.join("orthogonal-max-inline-size.html")).unwrap();
    let d = render_html(
        &html,
        &corpus,
        &unit_opts("features/japanese/orthogonal-max-inline-size.html"),
    )
    .unwrap()
    .layout_dump;
    let root = node(&d, "1/4");
    let children = &root.children;
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].rect.height, 74.);
    assert_eq!(children[1].rect.height, 106.);
    for child in children {
        for c in &child.texts[0].clusters {
            assert_eq!(c.rects.len(), 1);
            let r = &c.rects[0];
            assert!(r.y >= child.rect.y && r.y + r.height <= child.rect.y + child.rect.height);
        }
    }
}

/// Chrome 158，360 × 640，16px。检查断点本身，避免只比较行数而漏掉移词。
#[test]
fn balance_respects_nowrap_trailing_space_and_float_line_slots() {
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    let corpus =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/corpus/features/latin");
    let html = std::fs::read_to_string(corpus.join("text-wrap-balance.html")).unwrap();
    let d = with_backend(GlyphMetricsBackend::DirectWrite, || {
        render_html(
            &html,
            &corpus,
            &unit_opts("features/latin/text-wrap-balance.html"),
        )
    })
    .unwrap()
    .layout_dump;
    let starts = |path: &str, index: u32| -> Vec<u32> {
        let mut prev = None;
        node(&d, path)
            .texts
            .iter()
            .find(|t| t.node_index == index)
            .unwrap()
            .clusters
            .iter()
            .filter_map(|c| {
                let y = c.rects.first()?.y;
                (prev.replace(y) != Some(y)).then_some(c.offset)
            })
            .collect()
    };
    assert_eq!(starts("1/9", 2), [0, 7, 32]);
    assert_eq!(starts("1/11/1", 0), [0, 21, 40, 63]);
}

/// 段内字偶距会改变候选位置；真正断开后，行尾应独立重整形。
#[test]
fn balance_preserves_kerning_for_unbroken_offsets() {
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    let corpus =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/corpus/features/japanese");
    let html = std::fs::read_to_string(corpus.join("text-wrap-balance.html")).unwrap();
    let d = with_backend(GlyphMetricsBackend::DirectWrite, || {
        render_html(
            &html,
            &corpus,
            &unit_opts("features/japanese/text-wrap-balance.html"),
        )
    })
    .unwrap()
    .layout_dump;
    let clusters = &node(&d, "1/3").texts[0].clusters;
    let mut y = None;
    let starts: Vec<_> = clusters
        .iter()
        .filter_map(|c| {
            let next = c.rects.first()?.y;
            (y.replace(next) != Some(next)).then_some(c.offset)
        })
        .collect();
    assert_eq!(starts, [0, 11, 21]);
}

/// 不安全断点处按 Blink `LineBreaker::AppendCandidates` 回退到最近安全点并叠加未取整的
/// `ShapeResult::Width()`（`f32`），跨元素边界按 `SnappedPosition()` 对齐到 LayoutUnit。
#[test]
fn balance_unsafe_tail_keeps_unsnapped_width_and_snaps_span_boundaries() {
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    let line_starts = |d: &fl_tree::LayoutDump, path: &str, index: u32| -> Vec<u32> {
        let mut y = None;
        node(d, path)
            .texts
            .iter()
            .find(|t| t.node_index == index)
            .unwrap()
            .clusters
            .iter()
            .filter_map(|c| {
                let next = c.rects.first()?.y;
                (y.replace(next) != Some(next)).then_some(c.offset)
            })
            .collect()
    };
    let mut w1920 = unit_opts("features/japanese/text-wrap-balance.html");
    w1920.viewport_width = 1920.0;
    w1920.viewport_height = 1080.0;
    w1920.device_pixel_ratio = 1.0;
    w1920.font_size_px = 17.5;
    w1920.line_height = "2.0".into();

    let jp_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/corpus/features/japanese");
    let jp_html = std::fs::read_to_string(jp_dir.join("text-wrap-balance.html")).unwrap();
    let ft_1920 = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(&jp_html, &jp_dir, &w1920)
    })
    .unwrap()
    .layout_dump;
    assert_eq!(line_starts(&ft_1920, "1/3", 0), [0, 9, 21]);

    let dw_1920 = with_backend(GlyphMetricsBackend::DirectWrite, || {
        render_html(&jp_html, &jp_dir, &w1920)
    })
    .unwrap()
    .layout_dump;
    assert_eq!(line_starts(&dw_1920, "1/3", 0), [0, 11, 21]);

    let mut w390 = unit_opts("features/japanese/text-wrap-balance.html");
    w390.viewport_width = 390.0;
    w390.viewport_height = 844.0;
    w390.device_pixel_ratio = 3.0;
    w390.font_size_px = 20.0;
    w390.line_height = "1.5".into();
    let ft_390 = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(&jp_html, &jp_dir, &w390)
    })
    .unwrap()
    .layout_dump;
    assert_eq!(line_starts(&ft_390, "1/3", 0), [0, 11, 21]);

    // 跨多个 <span> 时，元素边界须按 SnappedPosition() 对齐，避免过早折行。
    let lat_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/corpus/features/latin");
    let lat_html = std::fs::read_to_string(lat_dir.join("text-wrap-balance.html")).unwrap();
    let mut lat_1920 = w1920;
    lat_1920.case_id = "features/latin/text-wrap-balance.html".into();
    let lat_ft = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(&lat_html, &lat_dir, &lat_1920)
    })
    .unwrap()
    .layout_dump;
    assert_eq!(line_starts(&lat_ft, "1/13", 5), [0, 14]);
}

#[test]
fn calc_containing_block_grid_and_fixed_table_resolve_and_clamp() {
    // 1. 包含块尺寸为 calc(% + px) 时，后代百分比高度/宽度须以其解析后的确定内容盒为基准，
    //    负值 calc() 钳制为 0；
    // 2. 网格项目高度为 calc(50% + 10px) 时，须在行轨道定下后以网格区域高度重算；
    // 3. `table-layout: fixed` 表格宽度为 `calc(50% + 20px)` 时，内在最大宽与纯百分比一致。
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; width: 200px; }
        #outer { width: 200px; height: 200px; }
        #cb { width: calc(100% - 40px); height: calc(100% - 40px); }
        #child { width: 50%; height: 50%; }
        #neg-cb { width: calc(10% - 100px); height: calc(10% - 100px); }
        #neg-child { width: 50%; height: 50%; }
        #grid { display: grid; grid-template-columns: 120px; grid-template-rows: 100px; }
        #gitem { height: calc(50% + 10px); }
        #wrap-pct, #wrap-calc { display: inline-block; }
        .fixed-tbl { table-layout: fixed; border-collapse: collapse; }
        #t-pct { width: 50%; }
        #t-calc { width: calc(50% + 20px); }
        </style><body>
        <div id="outer"><div id="cb"><div id="child"></div></div><div id="neg-cb"><div id="neg-child"></div></div></div>
        <div id="grid"><div id="gitem"></div></div>
        <div id="wrap-pct"><table id="t-pct" class="fixed-tbl"><tr><td>a</td></tr></table></div>
        <div id="wrap-calc"><table id="t-calc" class="fixed-tbl"><tr><td>a</td></tr></table></div>
        </body>"#,
    );
    let cb = node(&dump, "1/0/0").rect;
    let child = node(&dump, "1/0/0/0").rect;
    assert_eq!(cb.width, 160.0);
    assert_eq!(cb.height, 160.0);
    assert_eq!(child.width, 80.0);
    assert_eq!(child.height, 80.0);

    let neg_cb = node(&dump, "1/0/1").rect;
    let neg_child = node(&dump, "1/0/1/0").rect;
    assert_eq!(neg_cb.width, 0.0);
    assert_eq!(neg_cb.height, 0.0);
    assert_eq!(neg_child.width, 0.0);
    assert_eq!(neg_child.height, 0.0);

    let gitem = node(&dump, "1/1/0").rect;
    assert_eq!(gitem.height, 60.0);

    let wrap_pct = node(&dump, "1/2").rect;
    let wrap_calc = node(&dump, "1/3").rect;
    assert_eq!(wrap_pct.width, 200.0);
    assert_eq!(wrap_calc.width, 200.0);
}

#[test]
fn atomic_and_float_width_keywords_and_float_box_percentages() {
    // 使用固定宽度的子块确保 `min-content` 与 `max-content` 精确可测（不依赖外部字体）：
    // 两个 30px 行内块之间以空格分隔 -> min-content = 30px，max-content > 60px。
    let dump = render(
        r#"<!doctype html><style>
        body { margin: 0; width: 200px; font-size: 10px; line-height: 10px; }
        .tok { display: inline-block; width: 30px; height: 10px; }
        .row { width: 200px; clear: both; }
        .narrow { width: 50px; clear: both; }
        #ib-min { display: inline-block; width: min-content; }
        #ib-max { display: inline-block; width: max-content; }
        #if-min { display: inline-flex; flex-wrap: wrap; width: min-content; }
        #if-max { display: inline-flex; flex-wrap: wrap; width: max-content; }
        #fl-min { float: left; width: min-content; }
        #fl-max { float: left; width: max-content; }
        #fl-pct { float: left; width: 40px; height: 20px; margin-left: 10%; padding-left: 5%; padding-right: 5%; }
        #beside { width: 20px; height: 10px; display: inline-block; }
        </style><body>
        <div class="row"><div id="ib-min"><span class="tok"></span> <span class="tok"></span></div></div>
        <div class="narrow"><div id="ib-max"><span class="tok"></span> <span class="tok"></span></div></div>
        <div class="row"><div id="if-min"><div class="tok"></div><div class="tok"></div></div></div>
        <div class="narrow"><div id="if-max"><div class="tok"></div><div class="tok"></div></div></div>
        <div class="row"><div id="fl-min"><span class="tok"></span> <span class="tok"></span></div></div>
        <div class="narrow"><div id="fl-max"><span class="tok"></span> <span class="tok"></span></div></div>
        <div class="row"><div id="fl-pct"></div><span id="beside"></span></div>
        </body>"#,
    );
    let ib_min = node(&dump, "1/0/0").rect.width;
    let ib_max = node(&dump, "1/1/0").rect.width;
    assert_eq!(
        ib_min, 30.0,
        "inline-block width: min-content 应收缩至最小内容宽"
    );
    assert!(
        ib_max >= 60.0,
        "inline-block width: max-content 在 50px 窄容器中仍应展开至最大内容宽（>= 60px），实得 {ib_max}"
    );

    let if_min = node(&dump, "1/2/0").rect.width;
    let if_max = node(&dump, "1/3/0").rect.width;
    assert_eq!(
        if_min, 30.0,
        "可换行 inline-flex width: min-content 应收缩至单子项最小宽"
    );
    assert_eq!(
        if_max, 60.0,
        "inline-flex width: max-content 在窄容器中不得压窄到 50px"
    );

    let fl_min = node(&dump, "1/4/0").rect.width;
    let fl_max = node(&dump, "1/5/0").rect.width;
    assert_eq!(fl_min, 30.0, "float width: min-content 应收缩至最小内容宽");
    assert!(
        fl_max >= 60.0,
        "float width: max-content 在 50px 窄容器中仍应展开至最大内容宽（>= 60px），实得 {fl_max}"
    );

    // 200px 包含块内：margin-left: 10% = 20px，padding-left/right 各 5% = 10px，内容宽 40px ->
    // 浮动边框盒位于 x=20, width=60；外边距盒右缘在 80px，右侧流内元素应从 x=80 开始。
    let fl_pct = node(&dump, "1/6/0").rect;
    let beside = node(&dump, "1/6/1").rect;
    assert_eq!(fl_pct.x, 20.0);
    assert_eq!(fl_pct.width, 60.0);
    assert_eq!(beside.x, 80.0);
}
