//! 横排行内的跨节点文字处理与绘制回归。Ahem 来自随库提供的 WOFF 样本。
use fl_engine::display_list::DisplayItem;
use fl_engine::layout::LayoutOutput;
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use std::path::Path;

fn render(css: &str, body: &str) -> LayoutOutput {
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><style>
        @font-face {{font-family:test; src:url("tests/corpus/assets/ahem.woff")}}
        body {{margin:0; font-family:test; font-size:16px; line-height:1}}
        {css}</style><body>{body}</body>"#
    );
    // 期望值按 DirectWrite 的整数前进宽度推导；FreeType 模型见 tests/glyph_metrics.rs。
    fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || {
            render_html(
                &html,
                Path::new(env!("CARGO_MANIFEST_DIR")),
                &RenderOptions {
                    case_id: "inline".into(),
                    viewport_width: 360.0,
                    viewport_height: 640.0,
                    device_pixel_ratio: 1.0,
                    font_size_px: 16.0,
                    line_height: "normal".into(),
                    matrix_injection: MatrixInjection::Layer,
                    hyphen_data_dir: None,
                    resource_root: Some(std::path::PathBuf::from(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../.."
                    ))),
                },
            )
            .unwrap()
        },
    )
}

fn glyph_ids(frame: LayoutOutput) -> Vec<u16> {
    let mut glyphs = Vec::new();
    for item in frame.display_list.items {
        if let DisplayItem::GlyphRun { glyphs: run, .. } = item {
            glyphs.extend(run.into_iter().map(|g| g.glyph_id));
        }
    }
    assert!(!glyphs.is_empty());
    glyphs
}

#[test]
fn capitalize_uses_unicode_word_boundaries() {
    let input = "can&apos;t a-b rock&apos;n&apos;roll";
    let expected = "Can&apos;t A-B Rock&apos;n&apos;roll";
    let css = "body{text-transform:capitalize}";
    assert_eq!(
        glyph_ids(render(css, input)),
        glyph_ids(render("", expected))
    );
    // Blink `LayoutText::PreviousCharacter` 只把前一文本节点的末字符带入分词：
    // 跨节点时 `'t` 中撇号后的字母成为新词首（与 corpus/capitalize-context.html 同一机制）。
    assert_eq!(
        glyph_ids(render(css, "can&apos;<span>t</span>")),
        glyph_ids(render("", "Can&apos;<span>T</span>"))
    );
}

#[test]
fn wrapped_space_only_intersects_fragments_of_its_own_node() {
    let css = "body{width:32px}";
    for (text, count, first_y) in [
        ("xx xx", 2, 0.0),
        ("<span>xx</span> xx", 1, 16.0),
        ("xx <span>xx</span>", 1, 0.0),
    ] {
        let frame = render(css, text);
        let body = &frame.layout_dump.root.children[1];
        let space = body.texts[0]
            .clusters
            .iter()
            .find(|c| c.text == " ")
            .unwrap();
        assert_eq!(space.rects.len(), count);
        assert_eq!(space.rects[0].width, 0.0);
        assert_eq!(space.rects[0].y, first_y);
    }
}

#[test]
fn hyphens_none_suppresses_discretionary_breaks_inside_span() {
    let frame = render(
        "body{width:48px} span{hyphens:none}",
        "<span>xx&shy;xx</span>",
    );
    let span = &frame.layout_dump.root.children[1].children[0];
    assert_eq!(span.rect.height, 16.0);
    assert_eq!(span.rect.width, 64.0);
}

#[test]
#[ignore = "需要锁定 Noto Serif 字体"]
fn kerning_survives_paint_boundaries_but_paint_keeps_its_owner() {
    let css = r#"@font-face {font-family:serif-test;src:url("../../conformance/fonts/files/NotoSerif.ttf")}
        body{font-family:serif-test}span{color:#ff0000;text-decoration:underline}"#;
    let plain = render(css, "AV");
    let split = render(css, "<span>A</span>V");
    let letters = &plain.layout_dump.root.children[1].texts[0].clusters;
    let first = &split.layout_dump.root.children[1].children[0].texts[0].clusters[0];
    assert_eq!(first.rects, letters[0].rects);
    let colors: Vec<_> = split
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(colors.len(), 2);
    assert!(colors.contains(&[255, 0, 0, 255]));
    assert_ne!(colors[0], colors[1]);
}

#[test]
fn last_line_justification_is_applied_to_painted_positions() {
    let frame = render("body{width:160px;text-align-last:justify}", "X X X");
    let mut xs = Vec::new();
    for item in frame.display_list.items {
        if let DisplayItem::GlyphRun { glyphs, .. } = item {
            xs.extend(glyphs.iter().map(|g| g.x));
        }
    }
    assert_eq!(xs, [0.0, 16.0, 72.0, 88.0, 144.0]);
}

#[test]
#[ignore = "需要锁定 Noto 系列字体"]
fn a_precomposed_character_can_stay_in_the_primary_face() {
    // 原生预组字形优先。回退字体不覆盖该字符时，主字体仍可通过组合绘制。
    for (range, expected) in [
        ("", vec!["secondary"]),
        ("unicode-range:U+026A;", vec!["jp", "secondary"]),
    ] {
        let frame = render(
        &r#"@font-face {font-family:jp;src:url("../../conformance/fonts/files/NotoSansJP.ttf")}
           @font-face {font-family:secondary;RANGEsrc:url("../../conformance/fonts/files/NotoSerif.ttf")}
           body{font-family:jp,secondary}"#.replace("RANGE", range),
        "źɪ",
    );
        let fonts: Vec<_> = frame
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun {
                    font_family,
                    glyphs,
                    ..
                } => {
                    assert!(glyphs.iter().all(|g| g.glyph_id != 0));
                    Some(font_family.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(fonts, expected);
    }
}

#[test]
fn fractional_font_size_preserves_box_metrics_and_quantizes_shaping() {
    let frame = render("body{font-size:20.125px;line-height:1}", "XXXX");
    let body = &frame.layout_dump.root.children[1];
    assert_eq!(body.rect.height, 20.125);
    // 4 个 Ahem 方块按 20.12px 整形，最后向上量化至 1/64px。
    let last = body.texts[0].clusters.last().unwrap().rects[0];
    assert_eq!(last.x + last.width, 80.484375);
}

#[test]
#[ignore = "需要锁定 Noto Sans JP 字体"]
fn variable_kerning_keeps_fractional_design_units() {
    // 等宽设计单位的整数舍入会让多个字偶相加后的原点偏差超过 LayoutUnit。
    let frame = render(
        r#"@font-face {font-family:jp;src:url("../../conformance/fonts/files/NotoSansJP.ttf")}
           body{font-family:jp;font-weight:400;font-size:16px}"#,
        "cccccccccccccccc",
    );
    let glyphs = frame
        .display_list
        .items
        .iter()
        .find_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs.as_slice()),
            _ => None,
        })
        .unwrap();
    assert_eq!(glyphs.len(), 16);
    let design_units = glyphs[0].x_advance * 1000.0 / 16.0;
    assert!((design_units - design_units.round()).abs() > 0.1);
}

#[test]
#[ignore = "需要锁定 Noto 系列字体"]
fn a_restricted_face_does_not_supply_the_strut_for_an_explicit_line_height() {
    // CSS Fonts 4：行盒的主字体按空格匹配，实际绘制字形仍按字符匹配。
    // 在显式行高下，给同一个 & 指定不同 unicode-range 会改变行盒基线。
    fn metrics(range: &str) -> (f64, String) {
        let css = format!(
            r#"@font-face {{font-family:primary;src:url("../../conformance/fonts/files/NotoSerif.ttf")}}
               @font-face {{font-family:alternate;src:url("../../conformance/fonts/files/NotoSansJP.ttf");{range}}}
               body{{font-family:primary;font-size:100px;line-height:1.5}}
               span{{font-family:alternate,primary}}"#
        );
        let frame = render(&css, "A<span>&amp;</span>");
        let family = frame
            .display_list
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItem::GlyphRun { font_family, .. } if font_family == "alternate" => {
                    Some(font_family.clone())
                }
                _ => None,
            })
            .expect("符号必须由 alternate 绘制");
        (frame.layout_dump.root.children[1].rect.height, family)
    }
    let restricted = metrics("unicode-range: U+26");
    let full = metrics("");
    assert_eq!(restricted.1, full.1);
    assert_eq!(restricted.0, 150.0);
    assert!(full.0 > restricted.0);
}

#[test]
#[ignore = "需要锁定 Noto Sans JP 字体"]
fn line_end_compression_distinguishes_closing_brackets_from_stops() {
    let css = r#"@font-face {font-family:jp;src:url("../../conformance/fonts/files/NotoSansJP.ttf")}
        body{font-family:jp;font-size:20px;width:2.5em}"#;
    for mark in ['、', '。', '）', '》'] {
        let frame = render(css, &format!("中文{mark}"));
        let clusters = &frame.layout_dump.root.children[1].texts[0].clusters;
        let first = clusters[0].rects[0];
        let last = clusters[2].rects[0];
        if matches!(mark, '）' | '》') {
            assert_eq!(last.y, first.y, "{mark}");
            assert_eq!(last.width, 10.0, "{mark}");
        } else {
            assert!(last.y > first.y, "{mark}");
            assert_eq!(last.width, 20.0, "{mark}");
        }
    }
}

#[test]
fn horizontal_paint_rounds_after_block_positioning_but_keeps_l1_fractional() {
    fn positions(padding: f64) -> (f64, f64, f64) {
        let frame = render(
            &format!("body{{padding-top:{padding}px}} span{{text-decoration:underline;text-underline-offset:3px;text-decoration-skip-ink:none}}"),
            "<span>XX</span>",
        );
        let top = frame.layout_dump.root.children[1].children[0].texts[0].clusters[0].rects[0].y;
        let mut line = None;
        let mut decoration = None;
        for item in frame.display_list.items {
            match item {
                DisplayItem::TextDecoration { y, .. } => decoration = Some(y),
                DisplayItem::GlyphRun {
                    baseline_y, glyphs, ..
                } => {
                    assert_eq!(baseline_y, glyphs[0].y);
                    line = Some(baseline_y);
                }
                _ => {}
            }
        }
        (top, line.unwrap(), decoration.unwrap())
    }
    let (start, base, under) = positions(0.);
    assert_eq!(under - base, 3.);
    for (shift, rounded) in [(0.25, 0.), (0.5, 1.), (0.75, 1.)] {
        assert_eq!(
            positions(shift),
            (start + shift, base + rounded, under + rounded)
        );
    }
}

#[test]
fn pre_wrap_and_italic_boundaries_start_at_the_measured_fragment_edge() {
    let css = "body{font-size:18.4px;white-space:pre-wrap}";
    for (sample, index) in [("  X", 2), ("<i>XX</i>X", 0)] {
        let frame = render(css, sample);
        let body = &frame.layout_dump.root.children[1];
        let start = body.texts[0].clusters[index].rects[0].x;
        let ink = frame
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs.as_slice()),
                _ => None,
            })
            .flatten()
            .next_back()
            .unwrap();
        assert_eq!(ink.x, start, "{sample}");
    }
}

#[test]
#[ignore = "需要锁定 Noto Serif 字体"]
fn variable_width_advances_retain_the_font_backends_float_precision() {
    let frame = render(
        r#"@font-face {font-family:serif-test;src:url("../../conformance/fonts/files/NotoSerif.ttf")}
        body{font-family:serif-test;font-size:33px}"#,
        "Noël",
    );
    let glyphs = frame
        .display_list
        .items
        .iter()
        .find_map(|item| match item {
            DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs.as_slice()),
            _ => None,
        })
        .unwrap();
    // 用原始字形的设计单位独立验证单精度→16.16 的转换顺序。前面几字的
    // 尾数在一个 Skia 子像素边界相加；直接用双精度截断会少两个定点单位。
    let units = [763.0, 577.0, 535.0];
    let pen: f64 = units
        .into_iter()
        .map(|adv| {
            let px = (adv * 33.0 / 1000.0) as f32;
            f64::from((px * 65536.0).trunc()) / 65536.0
        })
        .sum();
    assert_eq!(glyphs[3].x, pen);
}

#[test]
fn line_origin_rounds_without_losing_a_fractional_vertical_alignment() {
    for (align, delta) in [
        ("super", 6.328125),
        ("sub", -4.1875),
        ("6.625px", 6.625),
        ("-6.3125px", -6.3125),
    ] {
        let frame = render(
            &format!("body{{padding-top:0.625px}}span{{vertical-align:{align}}}"),
            "X<span>X</span>",
        );
        let bases: Vec<_> = frame
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun { baseline_y, .. } => Some(*baseline_y),
                _ => None,
            })
            .collect();
        assert_eq!(bases.len(), 2);
        assert_eq!(bases[0] - bases[1], delta, "{align}");
    }
}

#[test]
fn out_of_flow_child_does_not_reset_the_text_pen() {
    // 用固定字体和非整数的字间距让每个片段边界都产生非零余数。
    let origins = |body: &str| {
        let frame = render(
            "p{letter-spacing:0.113px;text-transform:capitalize}b{position:absolute}",
            body,
        );
        frame
            .display_list
            .items
            .iter()
            .flat_map(|item| match item {
                DisplayItem::GlyphRun { glyphs, .. } => glyphs.as_slice(),
                _ => &[],
            })
            .map(|g| (g.glyph_id, g.x, g.y))
            .collect::<Vec<_>>()
    };
    let expected = origins("<p>sunlight</p>");
    assert_eq!(expected.len(), 8);
    assert_eq!(origins("<p>s<b></b>un<!-- gap -->light</p>"), expected);
}

#[test]
#[ignore = "需要锁定可变 Noto Serif 字体"]
fn variation_mark_anchor_precision_is_retained_without_changing_advance() {
    let css = r#"@font-face{font-family:serif-var;src:url("../../conformance/fonts/files/NotoSerif.ttf")}
            body{font-family:serif-var;font-size:20px;font-weight:700}"#;
    for letter in ["а", "е"] {
        let accent = render(css, &format!("{letter}\u{301}"));
        let bare = render(css, letter);
        let advance = |out: &LayoutOutput| {
            out.layout_dump.root.children[1].texts[0].clusters[0].rects[0].width
        };
        assert_eq!(advance(&accent), advance(&bare));
        let glyphs = accent
            .display_list
            .items
            .iter()
            .find_map(|v| match v {
                DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs),
                _ => None,
            })
            .unwrap();
        assert_eq!(glyphs.len(), 2);
        let local_units = (glyphs[1].x - glyphs[0].x) * 1000. / 20.;
        assert!((local_units - local_units.round()).abs() > 0.2);
        assert_eq!(glyphs[1].x_advance, 0.);
    }
}

/// 各字形的绘制横坐标（制表符不绘制字形，只剩 `X`）。
fn glyph_xs(frame: LayoutOutput) -> Vec<f64> {
    let mut xs = Vec::new();
    for item in frame.display_list.items {
        if let DisplayItem::GlyphRun { glyphs, .. } = item {
            xs.extend(glyphs.into_iter().map(|g| g.x));
        }
    }
    xs
}

#[test]
fn many_tabs_in_a_line_advance_left_to_right_in_linear_time() {
    // Ahem 16px：空格宽 16，`tab-size: 8` 的制表位间距 128。旧实现为每个制表符重测其前
    // 整行（而前缀里的制表符又各自重测），40 个制表符时指数级展开、无法完成。
    let body = format!("<pre>{}</pre>", "X\t".repeat(40));
    let xs = glyph_xs(render("pre{margin:0; font:16px/1 test}", &body));
    assert_eq!(xs.len(), 40);
    for (k, x) in xs.iter().enumerate() {
        assert_eq!(*x, 128.0 * k as f64, "第 {k} 个 X");
    }
}

#[test]
fn tab_stops_count_from_text_indent_and_float_offset() {
    let css = "pre{margin:0; font:16px/1 test}";
    // Blink `position_` 从 text-indent 起算：40 + 16 = 56，下一制表位 128。
    let xs = glyph_xs(render(
        &format!("{css} pre{{text-indent:40px}}"),
        "<pre>X\tX</pre>",
    ));
    assert_eq!(xs, [40.0, 128.0]);
    // 负缩进：行首位置 -20 + 16 = -4，`fmodf` 为负时加一个间距得 124，距下一制表位 4，
    // 不足半个空格再跳一格（Blink `Font::TabWidth`）。
    let xs = glyph_xs(render(
        &format!("{css} pre{{text-indent:-20px}}"),
        "<pre>X\tX</pre>",
    ));
    assert_eq!(xs, [-20.0, 128.0]);
    // 浮动让出的 50px 计入制表位（`ComputeFloatOffset`）：50 + 16 = 66，下一制表位 128。
    let xs = glyph_xs(render(
        css,
        "<div style=\"float:left;width:50px;height:20px\"></div><pre>X\tX</pre>",
    ));
    assert_eq!(xs, [50.0, 128.0]);
}

#[test]
fn plaintext_paragraph_direction_holds_across_wrapped_lines() {
    // unicode-bidi: plaintext 每段按首个强字符定方向，段内折出的各行沿用同一方向
    // （按段缓存后仍须如此）。宽 40px 时每行只放得下一个 16px 的 X：
    // 第一段以 RLM 开头 → RTL，4 行都靠右（x = 24）；第二段 LTR 靠左；第三段又是 RTL。
    let body = "<div style=\"width:40px;unicode-bidi:plaintext\">\u{200F}X X X X<br>X X<br>\u{200F}X</div>";
    let xs = glyph_xs(render("", body));
    // RLM 是零宽字形，在 RTL 行里落在视觉右端（x = 40）。
    assert_eq!(xs, [24., 40., 24., 24., 24., 0., 0., 24., 40.]);
}

#[test]
fn ruby_overhang_into_a_following_tab_terminates() {
    // ruby-overhang: spaces 的末端探出要量紧随其后的制表符；制表符的位置又要量此前的
    // ruby。量制表符位置只看它之前的项，二者不能互相回调（曾无穷递归、栈溢出）。
    let css = "pre{margin:0; font:16px/1 test} ruby{ruby-overhang:spaces}";
    let xs = glyph_xs(render(css, "<pre>X<ruby>X<rt>XXXXXX</rt></ruby>\tX</pre>"));
    // 期望值取自本机 Chrome 对同一页面的提取（制表符后的 X 在 112）。
    assert_eq!(xs.last().copied(), Some(112.0), "{xs:?}");
}

#[test]
fn tab_position_excludes_ruby_end_overhang_into_the_tab() {
    // Blink 量到制表符时，前面 ruby 探入它的末端探出尚未提交：制表位按 ruby 列的全宽
    // 起算，探出只在视觉上让制表符左移。期望值取自本机 Chrome 对同一页面的提取。
    let css = "pre{margin:0; font:16px/1 test} ruby{ruby-overhang:spaces}";
    let body =
        "<pre><span style=\"font-size:12px\">XXXXXXX</span><ruby>X<rt>XXXXX</rt></ruby>\tX</pre>";
    let xs = glyph_xs(render(css, body));
    assert_eq!(xs.last().copied(), Some(244.0), "{xs:?}");
}
