//! 验证生成的列表标记只参与排版和绘制，不改变 fl-tree/2 的 DOM 路径和文本。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    layout::LayoutOutput,
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn page(content: &str) -> (LayoutOutput, Frame) {
    let html = format!(
        r#"<!doctype html><html lang="en"><head><style>
        @font-face{{font-family:A;src:url("tests/corpus/assets/ahem.woff")}}
        body{{margin:0;font-family:A;font-size:10px;line-height:1}}
        ol,ul{{margin:0}}
        </style></head><body>{content}</body></html>"#
    );
    let opts = RenderOptions {
        case_id: "markers.html".into(),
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
    let (out, _, frame) = render_frame(
        DomTree::parse(&html),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    (out, frame)
}

#[test]
fn implicit_summary_has_same_marker_and_label_as_visible_summary() {
    for open in ["", " open"] {
        let (a, actual) = page(&format!("<details{open}><div>Hidden</div></details>"));
        let (_, reference) = page(&format!(
            "<details{open}><summary>Details</summary><div>Hidden</div></details>"
        ));
        assert_eq!(actual, reference);
        let details = &a.layout_dump.root.children[1].children[0];
        assert_eq!(details.children.len(), 1);
        assert_eq!(details.children[0].tag, "div");
    }
}

#[test]
fn generated_markers_respect_order_and_inside_position() {
    let (out,_)=page("<ol start=9 style='list-style-position:inside'><li>X</li><li>X</li><li value=3>X</li></ol><ol reversed start=10 style='list-style-position:inside'><li>X</li><li>X</li></ol>");
    let lists = &out.layout_dump.root.children[1].children;
    let positions = |i: usize| {
        lists[i]
            .children
            .iter()
            .map(|item| item.texts[0].clusters[0].rects[0].x)
            .collect::<Vec<_>>()
    };
    assert_eq!(positions(0), [70., 80., 70.]);
    assert_eq!(positions(1), [80., 70.]);
}

#[test]
fn marker_content_color_and_suppression() {
    let (out, frame) = page(
        r#"<style>li::marker {color:red;content:"M "}li:last-child::marker{content:none}</style><ul><li>X</li><li>Y</li></ul>"#,
    );
    let list = &out.layout_dump.root.children[1].children[1];
    assert_eq!(list.children.len(), 2);
    assert_eq!(list.children[0].texts[0].clusters[0].rects[0].x, 40.);
    let red: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::GlyphRun {
                color: [255, 0, 0, 255],
                glyphs,
                ..
            } => Some(glyphs[0].x),
            _ => None,
        })
        .collect();
    assert_eq!(red, [20.]);
    let (_, f) = page("<details><summary style='list-style:none'>A</summary></details>");
    assert!(f
        .commands
        .iter()
        .all(|c| matches!(c, Command::GlyphRun { .. } | Command::Box { .. })));
}

#[test]
fn inside_bullets_use_marker_metrics_and_gap() {
    let (out,frame)=page("<ul style='list-style-position:inside'><li>X</li><li style='list-style-type:square'>Y</li><li style='list-style-type:circle'>Z</li></ul>");
    let list = &out.layout_dump.root.children[1].children[0];
    assert!(list
        .children
        .iter()
        .all(|n| n.texts[0].clusters[0].rects[0].x == 54.));
    assert!(frame.commands.len() >= 6);
}

#[test]
fn disclosure_markers_reuse_vector_resources_and_obey_direction() {
    let (_,frame)=page("<details><summary>X</summary></details><details><summary>Y</summary></details><details open><summary>X</summary></details><details dir='rtl'><summary>X</summary></details>");
    assert_eq!(frame.images.len(), 3);
    assert!(frame
        .images
        .iter()
        .all(|s| s.starts_with("data:image/svg+xml;base64,")
            && fl_engine::images::Image::from_data_url(s)
                .unwrap()
                .rasterize(12, 12)
                .is_ok()));
    assert_eq!(
        frame
            .commands
            .iter()
            .filter(|c| matches!(c, Command::Image { .. }))
            .count(),
        4
    );
}

#[test]
fn marker_counter_tracks_start_and_value_without_exposing_synthetic_nodes() {
    let (out, _) = page(
        r#"<style>li::marker{content:counter(list-item) ". "}</style><ol start=9 style="list-style-position:inside"><li>A</li><li>B</li><li value=2>C</li></ol>"#,
    );
    let list = &out.layout_dump.root.children[1].children[1];
    assert_eq!(
        list.children
            .iter()
            .map(|item| item.texts[0].clusters[0].rects[0].x)
            .collect::<Vec<_>>(),
        [70., 80., 70.]
    );
}

#[test]
fn centered_disclosure_follows_its_line_box() {
    let (out, frame) = page("<details><summary style='text-align:center'>X</summary></details>");
    let summary = &out.layout_dump.root.children[1].children[0].children[0];
    let text = summary.texts[0].clusters[0].rects[0];
    let triangle = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::Image { rect, .. } => Some(rect),
            _ => None,
        })
        .unwrap();
    assert!((text.x - triangle.x - triangle.width * 0.75 - 4.).abs() <= 1. / 64.);
}

#[test]
fn marker_size_grows_first_line_before_and_after_baseline_by_position() {
    let (out, _) = page(
        r#"<style>li::marker{font-size:20px}</style><ol><li>X</li><li style="list-style-position:inside">Y</li></ol>"#,
    );
    let items = &out.layout_dump.root.children[1].children[1].children;
    assert_eq!(items[0].rect.height, 18.);
    assert_eq!(items[1].rect.height, 20.);
}

#[test]
fn fractional_marker_baselines_follow_the_first_text_line() {
    // DPR=2 时也要先把半像素基线对齐到 CSS 像素。
    let (_, frame) = page("<ol style='padding-top:0.5px'><li>X</li><li>X</li></ol>");
    let runs: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|op| match op {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[0].y),
            _ => None,
        })
        .collect();
    assert_eq!(runs.len(), 4);
    assert_eq!(runs[0], runs[1]);
    assert_eq!(runs[2], runs[3]);
    assert_eq!(runs[0].fract(), 0.);
}

#[test]
fn summary_disclosure_uses_same_baseline_snap_as_generated_label() {
    let (_, frame) = page("<div style='height:4.5px'></div><details></details>");
    let triangle = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::Image { rect, .. } => Some(rect),
            _ => None,
        })
        .unwrap();
    let label = frame
        .commands
        .iter()
        .find_map(|c| match c {
            Command::GlyphRun { glyphs, .. } => Some(glyphs[0].y),
            _ => None,
        })
        .unwrap();
    assert_eq!(triangle.y + triangle.height * 0.75, label);
    assert_eq!(label, 13.);
}

const ICON:&str = "url(\"data:image/svg+xml,%3Csvg xmlns=%27http://www.w3.org/2000/svg%27 width=%2712%27 height=%2715%27%3E%3Crect width=%2712%27 height=%2715%27/%3E%3C/svg%3E\")";

fn icon_list(mode: &str, position: &str, dir: &str, content: &str) -> (LayoutOutput, Frame) {
    page(&format!(
        r#"<style>li{{margin:45px;writing-mode:{mode};width:120px;height:120px;
        direction:{dir};list-style:{position} {ICON}}}li::marker{{content:{content};color:red}}</style><li>X</li>"#
    ))
}

#[test]
fn image_markers_obey_logical_axes_and_separate_content_from_the_default_gap() {
    for mode in [
        "horizontal-tb",
        "vertical-rl",
        "vertical-lr",
        "sideways-rl",
        "sideways-lr",
    ] {
        let vertical = mode != "horizontal-tb";
        let advance = if vertical { 15. } else { 12. };
        for dir in ["ltr", "rtl"] {
            let reversed = (dir == "rtl") != (mode == "sideways-lr");
            for position in ["inside", "outside"] {
                for (content, gap) in [("normal", 7.), (ICON, 0.)] {
                    let label = format!("{mode} {dir} {position} {content}");
                    let (out, frame) = icon_list(mode, position, dir, content);
                    let item = out.layout_dump.root.children[1].children.last().unwrap();
                    let text = item.texts[0].clusters[0].rects[0];
                    let images: Vec<_> = frame
                        .commands
                        .iter()
                        .filter_map(|c| match c {
                            Command::Image { rect, .. } => Some(rect),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(images.len(), 1, "{label}");
                    let img = images[0];
                    assert_eq!((img.width, img.height), (12., 15.), "{label}");
                    let from_start = |start: f64, size: f64| {
                        let origin = if vertical { item.rect.y } else { item.rect.x };
                        if reversed {
                            origin + 120. - start - size
                        } else {
                            start - origin
                        }
                    };
                    let mark = if vertical {
                        from_start(img.y, img.height)
                    } else {
                        from_start(img.x, img.width)
                    };
                    let body = if vertical {
                        from_start(text.y, text.height)
                    } else {
                        from_start(text.x, text.width)
                    };
                    let (expected_mark, expected_body) = if position == "inside" {
                        (0., advance + gap)
                    } else {
                        (-advance - gap, 0.)
                    };
                    assert_eq!((mark, body), (expected_mark, expected_body), "{label}");
                }
            }
        }
    }
}

#[test]
fn mixed_marker_paints_all_fragments_without_synthetic_text_nodes() {
    let content = format!(r#""A" {ICON} "B" {ICON} "C""#);
    for mode in [
        "horizontal-tb",
        "vertical-rl",
        "vertical-lr",
        "sideways-rl",
        "sideways-lr",
    ] {
        let (out, frame) = icon_list(mode, "inside", "ltr", &content);
        let item = out.layout_dump.root.children[1].children.last().unwrap();
        assert_eq!(item.texts.len(), 1);
        assert_eq!(item.texts[0].clusters.len(), 1);
        let text = item.texts[0].clusters[0].rects[0];
        let mut images = Vec::new();
        let mut markers = Vec::new();
        let horizontal = mode == "horizontal-tb";
        let reverse = mode == "sideways-lr";
        for cmd in &frame.commands {
            match cmd {
                Command::Image { rect, .. } => images.push(if horizontal {
                    rect.x - item.rect.x
                } else if reverse {
                    item.rect.y + 120. - rect.y - rect.height
                } else {
                    rect.y - item.rect.y
                }),
                Command::GlyphRun {
                    color: [255, 0, 0, 255],
                    linear,
                    glyphs,
                    ..
                } => {
                    let expected = if horizontal {
                        [1., 0., 0., 1.]
                    } else if reverse {
                        [0., -1., 1., 0.]
                    } else {
                        [0., 1., -1., 0.]
                    };
                    assert_eq!(linear, &expected, "{mode}");
                    for g in glyphs {
                        markers.push(if horizontal {
                            g.x - item.rect.x
                        } else if reverse {
                            item.rect.y + 120. - g.y
                        } else {
                            g.y - item.rect.y
                        });
                    }
                }
                _ => {}
            }
        }
        let step = if horizontal { 22. } else { 25. };
        assert_eq!(markers, [0., step, step * 2.], "{mode}");
        assert_eq!(images, [10., 10. + step], "{mode}");
        let body = if horizontal {
            text.x - item.rect.x
        } else if reverse {
            item.rect.y + 120. - text.y - text.height
        } else {
            text.y - item.rect.y
        };
        assert_eq!(body, 10. + step * 2., "{mode}");
    }
}

#[test]
fn vertical_marker_uses_first_column_even_for_multiple_anonymous_blocks() {
    for mode in ["vertical-lr", "vertical-rl", "sideways-lr", "sideways-rl"] {
        for body in ["A<div>B</div>C", "<div>B</div>C", "<div>B</div>"] {
            let (out, frame) = page(&format!(
                r#"<style>li{{margin:0;writing-mode:{mode};height:140px;
            line-height:24px;text-indent:8px;list-style:inside}}li::marker{{content:{ICON}}}</style><li>{body}</li>"#
            ));
            let item = out.layout_dump.root.children[1].children.last().unwrap();
            let images: Vec<_> = frame
                .commands
                .iter()
                .filter_map(|c| match c {
                    Command::Image { rect, .. } => Some(rect),
                    _ => None,
                })
                .collect();
            assert_eq!(images.len(), 1, "{mode} {body}");
            let image = images[0];
            let first_center = if mode.ends_with("-lr") {
                item.rect.x + 12.
            } else {
                item.rect.x + item.rect.width - 12.
            };
            assert_eq!(image.x + image.width / 2., first_center, "{mode} {body}");
            let start = if mode == "sideways-lr" {
                item.rect.y + 140. - image.y - image.height
            } else {
                image.y - item.rect.y
            };
            assert_eq!(start, 8., "{mode} {body}");
            let columns = if body.ends_with('C') { 3. } else { 2. };
            assert_eq!(item.rect.width, columns * 24., "{mode} {body}");
        }
    }
}

#[test]
fn vertical_marker_follows_alignment_and_upright_orientation() {
    for mode in ["vertical-lr", "vertical-rl"] {
        for align in ["start", "center", "end"] {
            let (out, frame) = page(&format!(
                r#"<style>li{{writing-mode:{mode};text-orientation:upright;
            height:140px;list-style:inside;text-align:{align}}}li::marker{{color:red;content:"XX"}}</style><li>X</li>"#
            ));
            let item = out.layout_dump.root.children[1].children.last().unwrap();
            let mut letters = Vec::new();
            for cmd in frame.commands {
                if let Command::GlyphRun { linear, glyphs, .. } = cmd {
                    assert_eq!(linear, [1., 0., 0., 1.], "{mode} {align}");
                    letters.extend(glyphs.into_iter().map(|g| (g.x, g.y)));
                }
            }
            letters.sort_by(|a, b| a.1.total_cmp(&b.1));
            assert_eq!(letters.len(), 3, "{mode} {align}");
            assert!(
                letters
                    .windows(2)
                    .all(|pair| pair[0].0 == pair[1].0 && pair[1].1 - pair[0].1 == 10.),
                "{mode} {align} {letters:?}"
            );
            let expected = match align {
                "start" => 30.,
                "center" => 85.,
                _ => 140.,
            };
            assert_eq!(
                item.texts[0].clusters[0].rects[0].y + 10. - item.rect.y,
                expected,
                "{mode} {align}"
            );
        }
    }
}

#[test]
fn mixed_rtl_marker_reorders_objects_and_numeric_runs_as_one_paragraph() {
    let content = format!(r#""12" {ICON} "34""#);
    let (out, frame) = icon_list("horizontal-tb", "inside", "rtl", &content);
    let item = out.layout_dump.root.children[1].children.last().unwrap();
    let mut digits = Vec::new();
    let mut icons = Vec::new();
    for cmd in frame.commands {
        match cmd {
            Command::GlyphRun {
                color: [255, 0, 0, 255],
                glyphs,
                ..
            } => digits.extend(glyphs.into_iter().map(|g| (g.x - item.rect.x, g.glyph_id))),
            Command::Image { rect, .. } => icons.push(rect.x - item.rect.x),
            _ => {}
        }
    }
    assert_eq!(icons, [88.]);
    assert_eq!(
        digits.iter().map(|g| g.0).collect::<Vec<_>>(),
        [68., 78., 100., 110.]
    );
    let (_, reference) = page("3412");
    let glyphs = reference
        .commands
        .into_iter()
        .filter_map(|cmd| match cmd {
            Command::GlyphRun { glyphs, .. } => Some(glyphs),
            _ => None,
        })
        .flatten()
        .map(|g| g.glyph_id)
        .collect::<Vec<_>>();
    assert_eq!(digits.into_iter().map(|g| g.1).collect::<Vec<_>>(), glyphs);
}

#[test]
fn vertical_marker_snaps_only_the_first_column_to_whole_or_half_grid_cells() {
    let wide = ICON.replace("%2712%27", "%2736%27");
    for mode in ["vertical-lr", "vertical-rl", "sideways-lr", "sideways-rl"] {
        // 基线按整格，contain 按半格。36px 分别需要 3 × 16 和 5 × 8。
        for (snap, first_width) in [("baseline", 48.), ("contain", 40.)] {
            let (out, frame) = page(&format!(
                r#"<style>
            li{{margin:0;writing-mode:{mode};line-grid:create;line-snap:{snap};
                height:140px;line-height:16px;list-style:inside}}
            li::marker{{content:{wide}}}</style><li>A<br>B</li>"#
            ));
            let item = out.layout_dump.root.children[1].children.last().unwrap();
            let image = frame
                .commands
                .iter()
                .find_map(|c| match c {
                    Command::Image { rect, .. } => Some(rect),
                    _ => None,
                })
                .unwrap();
            assert_eq!(image.width, 36.);
            assert_eq!(item.rect.width, first_width + 16., "{mode} {snap}");
            let delta = if mode.ends_with("-lr") {
                image.x + image.width / 2. - item.rect.x
            } else {
                item.rect.x + item.rect.width - image.x - image.width / 2.
            };
            assert_eq!(delta, first_width / 2., "{mode} {snap}");
        }
    }
}

#[test]
fn vertical_first_line_marker_is_inserted_once_with_contents_and_out_of_flow_children() {
    for mode in ["vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        for leading in [
            r#"<span style="display:contents">A</span>"#,
            r#"<b style="position:absolute">X</b><span style="display:contents">A</span>"#,
            r#"<i style="display:none">X</i><span style="display:contents">A</span>"#,
        ] {
            let (out, frame) = page(&format!(
                r#"<style>
            li{{margin:0;writing-mode:{mode};line-height:24px;height:140px;list-style:inside}}
            li::first-line{{color:blue}}
            li::marker{{content:{ICON}}}</style><li>{leading}<div>B</div>C</li>"#
            ));
            let item = out.layout_dump.root.children[1].children.last().unwrap();
            let images: Vec<_> = frame
                .commands
                .iter()
                .filter_map(|c| match c {
                    Command::Image { rect, .. } => Some(rect),
                    _ => None,
                })
                .collect();
            assert_eq!(images.len(), 1, "{mode} {leading}");
            let image = images[0];
            let delta = if mode.ends_with("-lr") {
                image.x - item.rect.x
            } else {
                item.rect.x + item.rect.width - image.x - image.width
            };
            assert_eq!(delta, 6., "{mode} {leading}");
            let span = item.children.iter().find(|n| n.tag == "span").unwrap();
            let first = span.texts[0].clusters[0].rects[0];
            let offset = if mode == "sideways-lr" {
                item.rect.y + item.rect.height - first.y - first.height
            } else {
                first.y - item.rect.y
            };
            assert_eq!(offset, 15., "{mode} {leading}");
        }
    }
}
