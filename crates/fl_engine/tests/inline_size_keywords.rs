//! CSS Sizing 3 §3.2、§4.2、§5.2，CSS Writing Modes 3 §7.3。
//! Ahem 每个字形前进 16px，"aa b c" 的最小内容尺寸为 32px，最大为 96px。
//! 分别检查物理与逻辑声明，并让书写模式出现在它们之后，映射只取最终书写模式。
use fl_engine::{
    glyph_metrics::{with_backend, GlyphMetricsBackend},
    render_html,
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

const MODES: [&str; 5] = [
    "horizontal-tb",
    "vertical-rl",
    "vertical-lr",
    "sideways-rl",
    "sideways-lr",
];

fn sizes(mode: &str, parent: &str, child: &str, rules: &[String]) -> Vec<(f64, f64)> {
    measure(mode, parent, child, rules, "aa b c")
}

fn measure(
    mode: &str,
    parent: &str,
    child: &str,
    rules: &[String],
    content: &str,
) -> Vec<(f64, f64)> {
    let mut html = String::from(
        r#"<!doctype html><style>
        @font-face {font-family:Ahem;src:url(tests/corpus/assets/ahem.woff)}
        body {margin:0} section {font:16px/24px Ahem}
        </style><body>"#,
    );
    for rule in rules {
        html += &format!(
            "<section style='{parent}'><div style='{child}{rule};writing-mode:{mode}'>{content}</div></section>"
        );
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let options = RenderOptions {
        case_id: "unit/inline-size.html".into(),
        viewport_width: 360.,
        viewport_height: 8192.,
        device_pixel_ratio: 2.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(root.to_owned()),
    };
    let dump = with_backend(GlyphMetricsBackend::Exact, || {
        render_html(&html, root, &options).unwrap().layout_dump
    });
    let sections = &dump.root.children[1].children;
    assert_eq!(sections.len(), rules.len());
    sections
        .iter()
        .map(|s| {
            let r = s.children[0].rect;
            if mode == "horizontal-tb" {
                (r.width, r.height)
            } else {
                (r.height, r.width)
            }
        })
        .collect()
}

fn scenario(mode: &str, orthogonal: bool, extra: &str) -> String {
    let horizontal = mode == "horizontal-tb";
    let container = if !orthogonal {
        mode
    } else if horizontal {
        "vertical-lr"
    } else {
        "horizontal-tb"
    };
    let extent = if horizontal {
        "width:64px;height:240px"
    } else {
        "width:240px;height:64px"
    };
    format!("writing-mode:{container};{extent};{extra}")
}

fn check_keywords(mode: &str, parent: &str, child: &str, expected: [[f64; 3]; 3]) {
    let physical = if mode == "horizontal-tb" {
        "width"
    } else {
        "height"
    };
    let mut cases = Vec::new();
    for property in [physical, "inline-size"] {
        for k in ["min-content", "max-content", "fit-content"] {
            cases.push(format!("{property}:{k}"));
            cases.push(format!("{property}:12px;min-{property}:{k}"));
            cases.push(format!("{property}:140px;max-{property}:{k}"));
        }
    }
    for (i, (inline, _)) in sizes(mode, parent, child, &cases).into_iter().enumerate() {
        assert_eq!(
            inline,
            expected[(i / 3) % 3][i % 3],
            "{mode} {parent} {child}{}",
            cases[i]
        );
    }
}

#[test]
fn preferred_and_limits_use_the_items_inline_axis_before_distributing_space() {
    let grid = "display:grid;grid-template-columns:100%;grid-template-rows:100%";
    for mode in MODES {
        for (orthogonal, parent, child) in [
            (false, "", ""),
            (false, "", "display:inline-block;"),
            (false, "", "float:left;"),
            (false, "", "display:table;"),
            (false, "position:relative", "position:absolute;inset:0;"),
            (false, "display:flex", "flex:none;"),
            (false, "display:flex;flex-direction:column", ""),
            (false, grid, ""),
            (false, grid, "justify-self:start;"),
            (true, "", ""),
            (true, "", "display:inline-block;"),
            (true, "display:flex", "flex:none;"),
            (true, grid, ""),
            (true, "position:relative", "position:absolute;inset:0;"),
        ] {
            check_keywords(
                mode,
                &scenario(mode, orthogonal, parent),
                child,
                [[32.; 3], [96.; 3], [64.; 3]],
            );
        }
    }
}

#[test]
fn fit_content_uses_the_margin_box_and_positioning_insets() {
    for mode in MODES {
        let edges = if mode == "horizontal-tb" { 12. } else { 8. };
        let child = "box-sizing:border-box;margin:4px;padding:3px 5px;border:1px solid;";
        check_keywords(
            mode,
            &scenario(mode, false, ""),
            child,
            [[32. + edges; 3], [96. + edges; 3], [56.; 3]],
        );
        let positioned = format!("{child}position:absolute;inset:3px 5px;");
        let fit = if mode == "horizontal-tb" { 46. } else { 50. };
        check_keywords(
            mode,
            &scenario(mode, false, "position:relative"),
            &positioned,
            [[32. + edges; 3], [96. + edges; 3], [fit; 3]],
        );
    }
}

#[test]
fn ratio_transfers_definite_block_size_before_resolving_keywords() {
    for mode in MODES {
        // 比例 2:1、块尺寸 40。竖排的首选高度还受自动最小内容高度 32 约束。
        let expected = if mode == "horizontal-tb" {
            [80.; 3]
        } else {
            [32., 20., 20.]
        };
        check_keywords(
            mode,
            &scenario(mode, false, ""),
            "block-size:40px;aspect-ratio:2;",
            [expected; 3],
        );
    }
}

#[test]
fn orthogonal_grid_percentages_and_wrap_use_the_final_area() {
    let cases = [
        "inline-size:50%",
        "inline-size:192px;max-inline-size:50%",
        "inline-size:4px;min-inline-size:50%",
        "inline-size:max-content;max-inline-size:50%",
        "inline-size:fit-content",
        "inline-size:4px;min-inline-size:fit-content",
        "inline-size:192px;max-inline-size:fit-content",
    ]
    .map(str::to_owned);
    for mode in MODES {
        // 区域 32×120，50% 的行内尺寸为 16。三个单词都要独占一行，块尺寸为 3×24。
        let parent = scenario(
            mode,
            true,
            "display:grid;grid-template-columns:50% 50%;grid-template-rows:50% 50%",
        );
        let boxes = sizes(
            mode,
            &parent,
            "justify-self:start;align-self:start;",
            &cases,
        );
        for (i, r) in boxes.into_iter().enumerate() {
            assert_eq!(
                r,
                (if i < 4 { 16. } else { 32. }, 72.),
                "{mode} {}",
                cases[i]
            );
        }
    }
}

#[test]
fn the_last_valid_declaration_wins_on_each_physical_axis() {
    for mode in MODES {
        let (inline, block) = if mode == "horizontal-tb" {
            ("width", "height")
        } else {
            ("height", "width")
        };
        let cases = [
            format!("{inline}:max-content;inline-size:41px"),
            format!("inline-size:41px;{inline}:min-content"),
            format!("{inline}:min-content;inline-size:auto"),
            format!("inline-size:max-content;{inline}:invalid"),
            format!("{block}:135px;block-size:max-content;inline-size:max-content"),
            format!("block-size:135px;{block}:min-content;inline-size:max-content"),
            format!("inline-size:4px;max-{inline}:min-content;min-inline-size:max-content"),
        ];
        let boxes = sizes(mode, &scenario(mode, false, ""), "", &cases);
        assert_eq!(
            boxes,
            [
                (41., 72.),
                (32., 72.),
                (64., 48.),
                (96., 24.),
                (96., 24.),
                (96., 24.),
                (96., 24.)
            ],
            "{mode}"
        );
    }
}

#[test]
fn nested_contributions_obey_the_childs_own_preferred_size_and_limits() {
    let rules = ["inline-size:max-content".to_owned()];
    for mode in MODES {
        let parent = scenario(mode, false, "");
        for key in ["min-content", "max-content", "fit-content"] {
            // 父盒求最大内容贡献时，fit-content 按最大内容端点计算。
            let expected = if key == "min-content" { 32. } else { 96. };
            for inner in [
                format!("inline-size:{key}"),
                format!("inline-size:12px;min-inline-size:{key}"),
                format!("inline-size:140px;max-inline-size:{key}"),
            ] {
                let content = format!("<div style='{inner}'>aa b c</div>");
                assert_eq!(
                    measure(mode, &parent, "", &rules, &content)[0].0,
                    expected,
                    "{mode} {inner}"
                );
            }
        }
    }
}

#[test]
fn logical_inheritance_reads_the_same_property_in_the_parent_writing_mode() {
    // CSS Logical 1 §4：父子正交时，显式继承 inline-size 仍取父盒的行内尺寸。
    for mode in MODES {
        let (physical, pm) = if mode == "horizontal-tb" {
            ("width", "vertical-lr")
        } else {
            ("height", "horizontal-tb")
        };
        let parent=format!("writing-mode:{pm};inline-size:80px;block-size:64px;min-inline-size:72px;min-block-size:56px;max-inline-size:88px;max-block-size:68px");
        let cases = [
            "inline-size:inherit".to_owned(),
            format!("{physical}:inherit"),
            "inline-size:4px;min-inline-size:inherit".to_owned(),
            format!("inline-size:4px;min-{physical}:inherit"),
            "inline-size:104px;max-inline-size:inherit".to_owned(),
            format!("inline-size:104px;max-{physical}:inherit"),
        ];
        let got = sizes(mode, &parent, "", &cases);
        let inline = got.iter().map(|r| r.0).collect::<Vec<_>>();
        assert_eq!(inline, [80., 64., 72., 56., 88., 68.], "{mode}");
        let parent = format!("writing-mode:{pm};inline-size:min-content;block-size:64px");
        let keyword = ["inline-size:inherit".to_owned()];
        assert_eq!(sizes(mode, &parent, "", &keyword), [(32., 72.)], "{mode}");
    }
}

#[test]
fn initial_and_unset_reset_the_mapped_size_including_its_keyword() {
    for mode in MODES {
        let parent = scenario(mode, false, "");
        let axis = if mode == "horizontal-tb" {
            "width"
        } else {
            "height"
        };
        for reset in ["initial", "unset"] {
            let cases = [
                format!("inline-size:max-content;{axis}:{reset}"),
                format!("inline-size:41px;min-{axis}:max-content;min-inline-size:{reset}"),
                format!("inline-size:101px;max-inline-size:min-content;max-{axis}:{reset}"),
            ];
            assert_eq!(
                sizes(mode, &parent, "", &cases),
                [(64., 48.), (41., 72.), (101., 24.)],
                "{mode} {reset}"
            );
        }
    }
}

#[test]
fn percentage_constraints_round_the_result_only_after_comparing_intrinsic_limits() {
    // 精确度量按布局单位舍入 128 × 30%（38.4），不随参考浏览器的物理像素密度截断。
    for mode in MODES {
        let parent = format!("writing-mode:{mode};inline-size:128px;block-size:240px");
        let cases = [
            "inline-size:100px;max-inline-size:30%;min-inline-size:min-content".to_owned(),
            "inline-size:100px;max-inline-size:20%;min-inline-size:min-content".to_owned(),
        ];
        let got = sizes(mode, &parent, "", &cases);
        assert_eq!((got[0].0, got[1].0), (38.40625, 32.), "{mode}");
    }
}
