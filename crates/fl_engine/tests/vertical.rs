//! 竖排逻辑尺寸、纵中横与标点挤压的机制回归。

use fl_engine::display_list::DisplayItem;
use fl_engine::layout::LayoutOutput;
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use fl_tree::BoxNode;
use std::path::Path;

fn render(html: &str) -> LayoutOutput {
    render_at_dpr(html, 2.0)
}

fn options(dpr: f64) -> RenderOptions {
    RenderOptions {
        case_id: "unit/vertical.html".to_owned(),
        viewport_width: 360.0,
        viewport_height: 640.0,
        device_pixel_ratio: dpr,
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

fn render_at_dpr(html: &str, dpr: f64) -> LayoutOutput {
    let opts = options(dpr);
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    render_html(html, &base, &opts).unwrap()
}

fn first_glyph_x(output: &LayoutOutput) -> f64 {
    output
        .display_list
        .items
        .iter()
        .find_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => glyphs.first().map(|g| g.x),
            _ => None,
        })
        .expect("测试文本应产生字形")
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn vertical_scroll_snaps_the_initial_offset_only_when_painting() {
    let page = |width: f64, dpr: f64| {
        render_at_dpr(
            &format!(
                r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>html {{writing-mode:vertical-rl}} body {{margin:0;width:{width}px;font-family:var(--fl-font-japanese);font-size:32px}}</style>
            <body>春花秋月</body>"#
            ),
            dpr,
        )
    };
    for (width, dpr, delta) in [
        (360., 1.5, 0.),
        (361., 1.5, -0.5),
        (362., 1.5, 0.),
        (363.25, 1.25, -0.25),
        (365., 1.25, 0.25),
    ] {
        let base = page(width, 1.);
        let actual = page(width, dpr);
        assert_eq!(actual.layout_dump.root, base.layout_dump.root);
        assert!(((first_glyph_x(&actual) - first_glyph_x(&base)) * dpr - delta).abs() < 1e-6);
    }
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn upright_origin_keeps_the_shaped_horizontal_offset() {
    let output = render(
        r#"<!doctype html><html lang="ko"><link rel="stylesheet" href="fonts.css">
        <style>body {margin:0;writing-mode:vertical-rl;font-family:var(--fl-font-hangul);font-size:14px}</style>
        <body>겨울</body>"#,
    );
    let rect = output.layout_dump.root.children[1].texts[0].clusters[0].rects[0];
    // 锁定字体谚文字宽为 0.92em。半字宽 6.44 不能提前舍入成 6.4375。
    let offset = rect.x + rect.width / 2. - first_glyph_x(&output);
    assert!((offset - 6.44).abs() <= 1. / 65536.);
}

fn body(html: &str) -> BoxNode {
    render(html).layout_dump.root.children.remove(1)
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn text_combine_uses_the_centered_alphabetic_baseline() {
    let output = render(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {margin:0;writing-mode:vertical-rl;font-family:var(--fl-font-japanese);font-size:20px}
        span {text-combine-upright:all}</style><body><span>345</span></body>"#,
    );
    let digits = output
        .display_list
        .items
        .iter()
        .find_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs),
            _ => None,
        })
        .unwrap();
    // 20px 的锁定字体升部 23、降部 6，组合盒中基线为 (20 + 23 - 6) / 2。
    assert_eq!(digits.len(), 3);
    assert!(digits.iter().all(|g| g.y == 18.5));
    assert!(digits.windows(2).all(|pair| pair[0].x < pair[1].x));
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn ruby_and_body_share_vertical_glyph_origin() {
    let output = render(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {margin:0;writing-mode:vertical-rl;font-family:var(--fl-font-japanese);font-size:16px}</style>
        <body>田<ruby>田<rt>日</rt></ruby></body>"#,
    );
    let positions: Vec<_> = output
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun {
                font_size: 16.,
                glyphs,
                ..
            } => Some(glyphs),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(positions.len(), 2);
    assert_eq!(positions[0].x, positions[1].x);
    assert!((positions[1].y - positions[0].y - 16.).abs() < 1e-6);
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn emphasis_preserves_exact_half_em_font_size_in_both_directions() {
    for mode in ["vertical-rl", "horizontal-tb"] {
        let output = render(&format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body {{writing-mode:{mode};font-family:var(--fl-font-japanese);font-size:15px}}
            span {{text-emphasis:filled sesame}}</style><body><span>春</span></body>"#
        ));
        assert!(output
            .display_list
            .items
            .iter()
            .any(|cmd| { matches!(cmd, DisplayItem::GlyphRun { font_size: 7.5, .. }) }));
    }
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn orthogonal_ruby_does_not_snap_again_with_its_column() {
    let page = |padding: f64| {
        render(&format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {{margin:0;font-family:var(--fl-font-japanese);font-size:14px}}
        div {{writing-mode:vertical-rl;line-height:2;height:180px;padding-top:{padding}px}}</style>
        <body><div>森<ruby>山水<rt>さんすい</rt></ruby>川</div></body>"#
        ))
    };
    let base = page(0.);
    let y_positions = |output: &LayoutOutput| -> Vec<f64> {
        output
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs),
                _ => None,
            })
            .flatten()
            .map(|glyph| glyph.y)
            .collect()
    };
    let before = y_positions(&base);
    assert_eq!(before.len(), 8);
    for padding in [0.375_f64, 0.625] {
        let shifted = page(padding);
        let after = y_positions(&shifted);
        assert_eq!(after.len(), before.len());
        for (a, b) in after.iter().zip(&before) {
            assert!((a - b - padding.round()).abs() < 1e-6);
        }
        let ruby_y = |output: &LayoutOutput| {
            output.layout_dump.root.children[1].children[0].children[0]
                .rect
                .y
        };
        assert_eq!(ruby_y(&shifted) - ruby_y(&base), padding);
    }
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn vertical_ruby_snaps_the_shared_base_origin_not_the_selection() {
    let output = render(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {margin:0;writing-mode:vertical-rl;line-height:3;font-family:var(--fl-font-japanese);font-size:17.5px}</style>
        <body>田<ruby>田田<rt>たた</rt></ruby></body>"#,
    );
    let y: Vec<_> = output
        .display_list
        .items
        .iter()
        .filter_map(|cmd| match cmd {
            DisplayItem::GlyphRun {
                font_size: 17.5,
                glyphs,
                ..
            } => Some(glyphs),
            _ => None,
        })
        .flatten()
        .map(|glyph| glyph.y)
        .collect();
    assert_eq!(y.len(), 3);
    assert!((y[1] - y[0] - 18.).abs() < 1e-6);
    assert!((y[2] - y[1] - 17.5).abs() < 1e-6);
    assert_eq!(output.layout_dump.root.children[1].children[0].rect.y, 17.5);
}

#[cfg(all(windows, feature = "windows-skia"))]
#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn native_emphasis_measures_ink_without_changing_portable_frames() {
    use fl_engine::dom::DomTree;
    use fl_engine::frame::{Command, Frame};
    use fl_engine::pipeline::{render_frame, render_parsed_frame_windows, Axes};
    let source = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {margin:0;writing-mode:vertical-rl;font-family:var(--fl-font-japanese);font-size:20px}
        span {text-emphasis:filled sesame}</style><body><span>秋</span></body>"#;
    let opts = options(2.);
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let axes = Axes::default();
    let portable = || render_frame(DomTree::parse(source), &base, &opts, &axes).unwrap();
    let (first, _, before) = portable();
    let (second, _, native) =
        render_parsed_frame_windows(DomTree::parse(source).into(), &base, &opts, &axes).unwrap();
    let (_, _, after) = portable();
    assert_eq!(before, after);
    assert_eq!(first.layout_dump.root, second.layout_dump.root);
    assert_eq!(first.display_list, second.display_list);
    let y = |frame: &Frame, size: f64| {
        frame
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                Command::GlyphRun {
                    font_size, glyphs, ..
                } if *font_size == size => Some(glyphs[0].y),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(y(&native, 20.), y(&before, 20.));
    // 10px 芝麻点的设计轮廓覆盖 8 行，Windows 实际着墨 7 行。
    assert_eq!(y(&native, 10.), y(&before, 10.) - 0.5);
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn vertical_emphasis_tracks_ink_center_without_advancing_text() {
    let output = render(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {margin:0;writing-mode:vertical-rl;font-family:var(--fl-font-japanese);font-size:16px}
        span {text-emphasis:filled sesame}</style><body><span>春秋</span></body>"#,
    );
    let marks: Vec<_> = output
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun {
                font_size: 8.,
                glyphs,
                ..
            } => glyphs.first(),
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 2);
    let clusters = &output.layout_dump.root.children[1].children[0].texts[0].clusters;
    // 8px 的芝麻点墨迹范围 x=[1,7]，y=[-6,0]。点中心与对应字素的行进轴中心重合。
    for (mark, cluster) in marks.iter().zip(clusters) {
        let rect = cluster.rects[0];
        assert_eq!(rect.height, 16.);
        assert_eq!(mark.y - 3., rect.y + rect.height / 2.);
        assert!(mark.x + 4. > rect.x + rect.width);
    }
}

#[test]
fn vertical_size_constraints_resolve_before_child_percentages() {
    let node = body(
        r#"<!doctype html><style>
        body {writing-mode:vertical-rl;margin:0;height:400px;width:300px;padding:10px;box-sizing:border-box}
        section {padding:4px;border:2px solid;box-sizing:border-box}
        .max {inline-size:260px;max-inline-size:50%;block-size:40%;min-block-size:125px}
        .min {inline-size:10px;min-inline-size:60px;max-inline-size:25px;max-block-size:75px}
        .auto {max-inline-size:25%;min-block-size:65px}
        div {inline-size:50%;block-size:50%}
        .min div {inline-size:30px;block-size:80px}
        .auto div {block-size:10px}
        </style><body><section class="max"><div></div></section><section class="min"><div></div></section><section class="auto"><div></div></section></body>"#,
    );
    let max = &node.children[0];
    // 父内容高度 380，子边框盒高度上限 190，孙元素行内尺寸 (190 - 12) / 2。
    assert_eq!((max.rect.width, max.rect.height), (125.0, 190.0));
    let child = max.children[0].rect;
    assert_eq!((child.width, child.height), (56.5, 89.0));

    // 最小值优先。无论内容溢出或小于最小尺寸，块轴起点始终靠右。
    for (section, width, height) in [
        (&node.children[1], 75.0, 60.0),
        (&node.children[2], 65.0, 95.0),
    ] {
        assert_eq!((section.rect.width, section.rect.height), (width, height));
        let inner = section.children[0].rect;
        assert_eq!(inner.x + inner.width, section.rect.x + width - 6.0);
    }
}

#[test]
fn vertical_alignment_positions_breaks_and_inherited_combinations() {
    let node = body(
        r#"<!doctype html><style>
        body {margin:0;writing-mode:vertical-rl;height:300px;text-align:center}
        span {text-combine-upright:all}
        </style><body><span><b>89</b></span><br><span>42</span></body>"#,
    );
    let outer = &node.children[0];
    assert_eq!(outer.children[0].rect, outer.rect);
    assert_eq!(outer.rect.y, 142.);
    assert_eq!(node.children[2].rect.y, 142.);
    let br = node.children[1].rect;
    assert_eq!((br.y, br.height), (158., 0.));
    assert_eq!(br.x, outer.rect.x);
}

#[test]
fn orthogonal_available_height_uses_parent_content_box() {
    let node = body(
        r#"<!doctype html><style>
        section {max-height:80px;overflow:hidden;padding:10px 0;box-sizing:border-box}
        div {writing-mode:vertical-rl}
        span {text-combine-upright:all}
        </style><body><section><div><span>12</span><span>34</span><span>56</span><span>78</span></div></section></body>"#,
    );
    assert_eq!(node.children[0].children[0].rect.height, 60.);
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn vertical_wrapping_keeps_both_carets_and_fractional_leading() {
    let node = body(
        r#"<!doctype html><html lang="zh-CN"><link rel="stylesheet" href="fonts.css">
        <style>body {margin:0;writing-mode:vertical-rl;font-family:var(--fl-font-han-simplified);font-size:22px;line-height:1.65;height:66px}</style>
        <body>春夏   秋冬</body>"#,
    );
    let clusters = &node.texts[0].clusters;
    let before = clusters[1].rects[0];
    let after = clusters[5].rects[0];
    assert_eq!(clusters[3].rects, clusters[2].rects[1..]);
    assert_eq!(clusters[4].rects, clusters[2].rects[1..]);
    assert_eq!(before.x, 326.);
    assert_eq!(before.x - after.x, 36.296875);
    let carets = &clusters[2].rects;
    assert_eq!(carets.len(), 2);
    assert_eq!(
        (carets[0].x, carets[0].y, carets[0].height),
        (before.x, 44., 0.)
    );
    assert_eq!(
        (carets[1].x, carets[1].y, carets[1].height),
        (after.x, 0., 0.)
    );
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn text_combine_preserves_narrow_text_and_fits_wide_runs() {
    let node = body(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {writing-mode:vertical-rl;font-family:var(--fl-font-japanese);font-size:20px}
        span {text-combine-upright:all}</style><body><span>!?</span><span>12</span><span>108</span></body>"#,
    );
    let widths = |i: usize| -> Vec<f64> {
        node.children[i].texts[0]
            .clusters
            .iter()
            .map(|c| c.rects[0].width)
            .collect()
    };
    let narrow = widths(0);
    assert!(narrow[0] < narrow[1] && narrow[1] < 10.);
    assert_eq!(widths(1), [10., 10.]);
    assert!((widths(2).iter().sum::<f64>() - 22.).abs() <= 1. / 64.);
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn epub_combine_counts_graphemes_across_inline_boundaries() {
    let sample = |mode: &str, text: &str, style: &str| {
        body(&format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{{writing-mode:{mode};font:20px var(--fl-font-japanese)}}
        span{{{style}}}</style><body>前<span>{text}</span>後</body>"#
        ))
    };
    let old = "-epub-text-combine:horizontal 2";
    for mode in ["vertical-rl", "vertical-lr"] {
        for (content, fits) in [
            ("12", true),
            ("108", false),
            ("A\u{301}B", true),
            ("A<b>B</b>", true),
            ("A<b>BC</b>", false),
            ("A<b style='display:none'>BC</b>D", true),
        ] {
            let normal = sample(mode, content, "text-combine-upright:none");
            let combined = sample(mode, content, "text-combine-upright:all");
            assert_ne!(normal, combined, "{mode} {content}");
            assert_eq!(
                sample(mode, content, old),
                if fits { combined } else { normal },
                "{mode} {content}"
            );
        }
    }
    assert_eq!(
        sample("horizontal-tb", "12", old),
        sample("horizontal-tb", "12", "")
    );
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn scaled_digit_positions_are_quantized_independently_of_width() {
    let node = body(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body {writing-mode:vertical-rl;font-family:var(--fl-font-japanese);font-size:24px}
        span {text-combine-upright:all}</style><body><span>345</span></body>"#,
    );
    let combined = &node.children[0];
    let last = combined.texts[0].clusters[2].rects[0];
    // Chrome 158 的等宽三位数，第三位的左边缘和宽度各自在 1/64px 网格中量化。
    assert!((last.x - combined.rect.x - 21.875).abs() <= 1. / 64.);
    assert!((last.width - 8.8125).abs() <= 1. / 64.);
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn vertical_spacing_respects_ink_of_rotated_punctuation() {
    let node = body(
        r#"<!doctype html><html lang="zh-CN"><link rel="stylesheet" href="fonts.css">
        <style>body {writing-mode:vertical-rl;font-family:var(--fl-font-han-simplified)}</style>
        <body>天：「天。「</body>"#,
    );
    let clusters = &node.texts[0].clusters;
    assert_eq!(clusters[2].rects[0].height, 16.);
    assert_eq!(clusters[5].rects[0].height, 8.);
}

#[test]
fn vertical_nested_inline_ancestors_receive_bounds() {
    // 竖排嵌套行内元素 `<span class="outer"><span class="inner">X</span></span>`：
    // 外层行内盒不直接持有文本字形，也必须随字形归属向上累加并获得非零行内盒矩形。
    let html = r#"<!doctype html><style>
        @font-face{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}
        body{margin:0;writing-mode:vertical-rl;font-family:Probe;font-size:16px;line-height:1}
    </style><body><p><span id="outer"><span id="inner">XX</span></span></p></body>"#;
    let out = render_html(html, Path::new(env!("CARGO_MANIFEST_DIR")), &options(1.0)).unwrap();
    let body = &out.layout_dump.root.children[1];
    let outer = &body.children[0].children[0];
    let inner = &outer.children[0];
    assert_eq!(outer.rect, inner.rect);
    assert!(outer.rect.height >= 32.0 - 1. / 64.);
    assert!(outer.rect.width >= 16.0 - 1. / 64.);
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn vertical_mixed_breaks_cross_element_kerning_and_fvs_fusion() {
    // Blink `InlineNode::SegmentFontOrientation`：竖排 `text-orientation: mixed`
    // 逐行内项独立分段，不跨元素合并整形（避免 `A<span>V</span>A` 跨元素字距与
    // 蒙古文 `ᠨ<span>᠋ᠠ</span>` 跨元素 FVS1 融合）。
    let node = body(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{writing-mode:vertical-rl;font-family:var(--fl-font-latin);font-size:20px}
        p{margin:0}</style>
        <body><p>AVA</p><p>A<span>V</span>A</p></body>"#,
    );
    let plain_h: f64 = node.children[0].texts[0]
        .clusters
        .iter()
        .map(|c| c.rects[0].height)
        .sum();
    let split_h: f64 = node.children[1].texts[0]
        .clusters
        .iter()
        .chain(node.children[1].children[0].texts[0].clusters.iter())
        .chain(node.children[1].texts[1].clusters.iter())
        .map(|c| c.rects[0].height)
        .sum();
    assert!(
        split_h > plain_h + 0.5,
        "vertical-rl mixed 下 A<span>V</span>A 不应跨元素字距压缩：plain={plain_h}, split={split_h}"
    );
}
