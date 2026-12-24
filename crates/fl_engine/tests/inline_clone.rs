//! 行内盒的 `box-decoration-break: clone`（CSS Fragmentation 3 §5.4）。
//! 断行按包含外边距的行进量计算，几何与绘制保留各片段的边框盒。
use fl_engine::display_list::DisplayItem;
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "unit/inline-clone.html".into(),
        viewport_width: 300.,
        viewport_height: 200.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

/// Ahem 10px、行高 20px：每个字与空格都是 10px。容器宽 120px，行内盒左右各 8px 内边距与 2px 边框。
fn render(decoration: &str) -> fl_engine::layout::LayoutOutput {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = format!(
        r#"<!doctype html><style>
      @font-face{{font-family:Test;src:url(assets/ahem.woff)}}
      body {{ margin: 0; font-family: Test; font-size: 10px; line-height: 20px }}
      div {{ width: 120px }}
      span {{ padding: 0 8px; border: 2px solid rgb(0, 0, 255); {decoration} }}
    </style><div><span>XXXX XXXX XXXX</span></div>"#
    );
    render_html(&html, &base, &options()).unwrap()
}

/// 各行（按基线）首个字形的 x。
fn line_starts(out: &fl_engine::layout::LayoutOutput) -> Vec<f64> {
    let mut lines: Vec<(f64, f64)> = Vec::new();
    for item in &out.display_list.items {
        if let DisplayItem::GlyphRun {
            glyphs, baseline_y, ..
        } = item
        {
            for g in glyphs {
                match lines.iter_mut().find(|(y, _)| y == baseline_y) {
                    Some((_, x)) => *x = x.min(g.x),
                    None => lines.push((*baseline_y, g.x)),
                }
            }
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines.into_iter().map(|(_, x)| x).collect()
}

fn span_width(out: &fl_engine::layout::LayoutOutput) -> f64 {
    let body = &out.layout_dump.root.children[1];
    body.children[0].children[0].rect.width
}

fn border_widths(out: &fl_engine::layout::LayoutOutput) -> Vec<[f64; 4]> {
    out.display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::BorderRect { widths, color, .. } if *color == [0, 0, 255, 255] => {
                Some(*widths)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn slice_leaves_the_broken_edges_open() {
    let out = render("");
    // 第一行：起始边 10 + "XXXX XXXX" 90 = 100；第二行从内容盒左缘开始，没有盒边。
    assert_eq!(line_starts(&out), vec![10., 0.]);
    // 片段 0..100 与 0..50 的并集。
    assert_eq!(span_width(&out), 100.);
    assert_eq!(
        border_widths(&out),
        vec![[2., 0., 2., 2.], [2., 2., 2., 0.]]
    );
}

#[test]
fn clone_repeats_both_edges_on_every_line() {
    for decoration in [
        "box-decoration-break: clone",
        "-webkit-box-decoration-break: clone",
    ] {
        let out = render(decoration);
        // 续行开头重复起始边（内边距 8 + 边框 2），第二行的字从 10 开始。
        assert_eq!(line_starts(&out), vec![10., 10.], "{decoration}");
        // 第一行在断开处另有结束边：0..110；第二行 0..60。
        assert_eq!(span_width(&out), 110., "{decoration}");
        // 每段各是完整的盒，四边都有边框。
        assert_eq!(border_widths(&out), vec![[2.; 4], [2.; 4]], "{decoration}");
    }
}

#[test]
fn clone_start_edge_takes_space_when_breaking_lines() {
    // 一个词连两边占 60。两个词连中间空格占 90，加上两侧的 20 后放不下。
    // 续行也要占用两侧，所有片段都只能容纳一个词。
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = r#"<!doctype html><style>
      @font-face{font-family:Test;src:url(assets/ahem.woff)}
      body { margin: 0; font-family: Test; font-size: 10px; line-height: 20px }
      div { width: 95px }
      span { padding: 0 8px; border: 2px solid; box-decoration-break: clone }
    </style><div><span>XXXX XXXX XXXX XXXX</span></div>"#;
    let out = render_html(html, &base, &options()).unwrap();
    assert_eq!(line_starts(&out), vec![10.; 4]);
}

fn wrapped(
    mode: &str,
    dir: &str,
    wrap: &str,
    limit: usize,
    extra: &str,
    body: &str,
) -> fl_engine::layout::LayoutOutput {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let html = format!(
        r#"<!doctype html><style>
    @font-face{{font-family:Test;src:url(assets/ahem.woff)}}
    body{{margin:0;font:10px/20px Test}}
    div{{writing-mode:{mode};direction:{dir};text-wrap-style:{wrap};inline-size:{limit}px}}
    span{{padding-inline:8px;border:2px solid blue;box-decoration-break:clone;{extra}}}
    </style><div><span>{body}</span></div>"#
    );
    render_html(&html, &base, &options()).unwrap()
}

#[test]
fn continuation_edges_participate_on_both_axes() {
    for mode in [
        "vertical-rl",
        "vertical-lr",
        "sideways-rl",
        "sideways-lr",
        "horizontal-tb",
    ] {
        for dir in ["ltr", "rtl"] {
            for wrap in ["stable", "auto", "pretty", "balance"] {
                for limit in [95, 105, 110] {
                    let out = wrapped(mode, dir, wrap, limit, "", "XXXX XXXX XXXX XXXX");
                    let sizes = lengths(&out, mode);
                    let expected = if limit == 110 {
                        vec![110.; 2]
                    } else {
                        vec![60.; 4]
                    };
                    assert_eq!(sizes, expected, "{mode} {dir} {wrap} {limit}");
                    assert_eq!(
                        border_widths(&out),
                        vec![[2.; 4]; expected.len()],
                        "{mode} {dir} {wrap} {limit}"
                    );
                }
            }
        }
    }
}

#[test]
fn explicit_breaks_repeat_asymmetric_borders_without_copying_the_margin_into_the_box() {
    for mode in ["vertical-rl", "vertical-lr", "sideways-lr", "horizontal-tb"] {
        for dir in ["ltr", "rtl"] {
            let out = wrapped(
                mode,
                dir,
                "auto",
                120,
                "margin-inline:4px 7px;padding-inline:3px 8px;",
                "XX<br>XX<br>XX",
            );
            let sizes = lengths(&out, mode);
            assert_eq!(sizes, vec![35.; 3], "{mode} {dir}");
        }
    }
}

fn lengths(out: &fl_engine::layout::LayoutOutput, mode: &str) -> Vec<f64> {
    let span = &out.layout_dump.root.children[1].children[0].children[0];
    span.fragments
        .iter()
        .map(|r| {
            if mode == "horizontal-tb" {
                r.width
            } else {
                r.height
            }
        })
        .collect()
}

#[test]
fn cloned_wrapper_around_ruby_splits_the_tracks_without_losing_outer_edges() {
    for mode in ["horizontal-tb", "vertical-rl", "sideways-lr"] {
        for wrap in ["auto", "pretty", "balance", "stable"] {
            let out = wrapped(
                mode,
                "ltr",
                wrap,
                50,
                "word-break:break-all;",
                "<ruby>XXXXXXXXX<rt>XXXXXXXXX</rt><rtc>XXXXXXXXX</rtc></ruby>",
            );
            assert_eq!(lengths(&out, mode), vec![50.; 3], "{mode} {wrap}");
        }
    }
}

#[test]
fn nested_ancestors_close_once_and_siblings_do_not_share_decoration() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr", "sideways-lr"] {
        for wrap in ["auto", "stable", "pretty", "balance"] {
            let out = wrapped(
                mode,
                "ltr",
                wrap,
                125,
                "",
                "<i style='display:contents'><span>XXXX XXXX XXXX</span></i> XXXX",
            );
            assert_eq!(
                lengths(&out, mode),
                vec![80., 80., 80., 60.],
                "{mode} {wrap}"
            );
            let adjacent = wrapped(
                mode,
                "ltr",
                wrap,
                99,
                "",
                "<span style='margin-inline:-2px'>XX XX</span> <span>XX XX</span>",
            );
            assert_eq!(lengths(&adjacent, mode), vec![86., 90.], "{mode} {wrap}");
        }
    }
}

#[test]
fn slice_keeps_only_natural_edges_across_writing_modes() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr", "sideways-lr"] {
        for dir in ["ltr", "rtl"] {
            let out = wrapped(
                mode,
                dir,
                "auto",
                60,
                "box-decoration-break:slice;padding-inline:3px 8px;",
                "XXXX XXXX XXXX",
            );
            assert_eq!(lengths(&out, mode), vec![45., 40., 50.], "{mode} {dir}");
        }
    }
}

#[test]
fn spaces_before_the_end_tag_do_not_discard_the_border() {
    for mode in ["horizontal-tb", "vertical-rl", "sideways-lr"] {
        for wrap in ["auto", "stable", "pretty", "balance"] {
            for body in ["XXXX XXXX ", "XXXX XXXX"] {
                let out = wrapped(mode, "ltr", wrap, 105, "", body);
                assert_eq!(lengths(&out, mode), vec![60.; 2], "{mode} {wrap} {body:?}");
            }
        }
    }
}

#[test]
fn ruby_neighbours_reserve_the_same_edges_as_the_column() {
    for mode in ["horizontal-tb", "vertical-rl", "sideways-lr"] {
        for wrap in ["auto", "pretty", "balance", "stable"] {
            let out = wrapped(
                mode,
                "ltr",
                wrap,
                60,
                "word-break:break-all;",
                "XX<ruby>XXXXXXXX<rt>XXXXXXXX</rt></ruby>XX",
            );
            assert_eq!(lengths(&out, mode), vec![60.; 3], "{mode} {wrap}");
        }
    }
}

#[test]
fn negative_margins_change_capacity_without_shrinking_the_border() {
    for mode in ["horizontal-tb", "vertical-lr", "sideways-rl"] {
        for dir in ["ltr", "rtl"] {
            for wrap in ["auto", "stable", "pretty", "balance"] {
                let out = wrapped(
                    mode,
                    dir,
                    wrap,
                    100,
                    "margin-inline:-4px -6px;",
                    "XXXX XXXX XXXX XXXX",
                );
                assert_eq!(lengths(&out, mode), vec![110.; 2], "{mode} {dir} {wrap}");
            }
        }
    }
}

#[test]
fn hit_regions_cover_the_border_but_not_the_gap_between_fragments() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let out = wrapped(mode, "ltr", "auto", 95, "", "XXXX XXXX XXXX");
        let span = &out.layout_dump.root.children[1].children[0].children[0];
        let map = &out.hit_map;
        assert_eq!(span.fragments.len(), 3);
        let horizontal = mode == "horizontal-tb";
        let mut node = None;
        for r in &span.fragments {
            let (mid_x, mid_y) = (r.x + r.width / 2., r.y + r.height / 2.);
            let points = if horizontal {
                [(r.x + 1., mid_y), (r.x + r.width - 1., mid_y)]
            } else {
                [(mid_x, r.y + 1.), (mid_x, r.y + r.height - 1.)]
            };
            for (x, y) in points {
                let id = map.hit_test(x, y).expect("片段边框有命中目标");
                assert_eq!(*node.get_or_insert(id), id, "{mode}");
            }
            let (x, y) = if horizontal {
                (mid_x, r.y + r.height + 2.)
            } else {
                (r.x + r.width + 2., mid_y)
            };
            assert_ne!(map.hit_test(x, y), node, "{mode} 片段空隙");
        }
    }
}
