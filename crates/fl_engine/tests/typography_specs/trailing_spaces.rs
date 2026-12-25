//! CSS Text 3 §4.1.3、§5、§8.2。Ahem 每个拉丁字母占 16px。
use super::{glyph_metrics, optimal_paragraph, BoxNode, GlyphMetricsBackend};

fn render(text: &str, css: &str) -> BoxNode {
    glyph_metrics::with_backend(GlyphMetricsBackend::Exact, || {
        optimal_paragraph(
            text,
            &format!("text-align:end;width:96px;height:auto;{css}"),
        )
    })
}

#[test]
fn all_other_space_separators_hang_without_losing_their_selection_rects() {
    // Unicode Zs 去掉 U+0020 和 U+00A0。前者可折叠，后者仍须计宽。
    let spaces = ['\u{1680}', '\u{202f}', '\u{205f}', '\u{3000}']
        .into_iter()
        .chain('\u{2000}'..='\u{200a}');
    for c in spaces {
        for mode in ["normal", "pre-line", "nowrap"] {
            let p = render(&format!("a{c}"), &format!("white-space:{mode}"));
            let cc = &p.texts[0].clusters;
            assert_eq!(cc[0].rects[0].x, 80., "{mode} {c:?}");
            assert_eq!(cc[1].text, c.to_string());
            assert_eq!(cc[1].rects.len(), 1);
            let space = cc[1].rects[0];
            assert_eq!(space.x, 96., "{mode} {c:?}");
            assert!(space.width > 0., "{mode} {c:?}");
        }
    }
    for (txt, x) in [("a ", 80.), ("a\u{a0}", 64.), ("a\u{2003}b", 48.)] {
        assert_eq!(
            render(txt, "").texts[0].clusters[0].rects[0].x,
            x,
            "{txt:?}"
        );
    }
}

#[test]
fn actual_fitting_width_eliminates_a_spurious_line_even_in_stable_mode() {
    for wrap in ["auto", "balance", "pretty", "stable"] {
        for space in [
            "\u{2002}",
            "\u{2003}",
            "\u{2009}",
            "\u{3000}",
            "\u{2003} \u{2009}",
        ] {
            // 第一行只计算 a、折叠空格、b。若在 b 前换行，第二行的 b、分隔符与 cc
            // 必然超过 48px，两行内只有一组合法解。
            let p = render(
                &format!("a b{space}cc"),
                &format!("width:48px;text-wrap-style:{wrap}"),
            );
            let cc = &p.texts[0].clusters;
            let top = cc[0].rects[0].y;
            assert_eq!(cc[2].rects[0].y, top, "{wrap} {space:?}");
            assert_eq!(cc[3].rects[0].y, top);
            assert_eq!(cc[3].rects[0].x, 48.);
            assert_eq!(cc.last().unwrap().rects[0].y, top + 24.);
        }
    }
}

#[test]
fn break_spaces_keeps_full_width_for_every_separator_in_both_axes() {
    for axis in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for space in [" ", "\u{2003}", "\u{3000}"] {
            let css = format!("width:32px;height:32px;line-break:anywhere;white-space:break-spaces;writing-mode:{axis}");
            let p = render(&format!("aa{space}"), &css);
            let c = &p.texts[0].clusters;
            let a = c[0].rects[0];
            let s = c[2].rects[0];
            if axis == "horizontal-tb" {
                assert_ne!(s.y, a.y, "{axis} {space:?}");
                assert_eq!(s.x, 16.);
            } else {
                assert_ne!(s.x, a.x, "{axis} {space:?}");
                assert_eq!(s.y, 16.);
            }
        }
    }
}

#[test]
fn vertical_and_rtl_alignment_moves_body_and_keeps_the_overflow() {
    for axis in ["vertical-rl", "vertical-lr"] {
        let p = render("aa\u{2003}", &format!("height:96px;writing-mode:{axis}"));
        let c = &p.texts[0].clusters;
        assert_eq!(c[0].rects[0].y, 64., "{axis}");
        assert_eq!(c[2].rects[0].y, 96., "{axis}");
    }
    let p = render("aa\u{2003}", "direction:rtl");
    let c = &p.texts[0].clusters;
    assert_eq!(c[0].rects[0].x, 0.);
    assert_eq!(c[2].rects[0].x, -16.);
}

#[test]
fn pre_wrap_uses_partial_overflow_at_forced_breaks_and_all_spaces_at_soft_breaks() {
    for space in [" ", "\u{2003}", "\u{3000}"] {
        for tail in ["", "<br>b", "\nb"] {
            for width in [32, 40, 48, 80] {
                let css = format!("white-space:pre-wrap;width:{width}px");
                let p = render(&format!("aa{space}{tail}"), &css);
                let cc = &p.texts[0].clusters;
                let x = f64::from((width - 48).max(0));
                assert_eq!(cc[0].rects[0].x, x, "{space:?} {tail:?} {width}");
                assert_eq!(cc[2].rects[0].x, x + 32.);
            }
        }
        let p = render(&format!("aa{space}bb"), "white-space:pre-wrap;width:56px");
        let cc = &p.texts[0].clusters;
        assert_eq!(cc[0].rects[0].x, 24., "{space:?}");
        assert_eq!(cc[2].rects[0].x, 56.);
        assert_ne!(cc[2].rects[0].y, cc[3].rects[0].y);
    }
}

#[test]
fn intrinsic_sizes_distinguish_conditional_and_unconditional_hanging() {
    for (mode, min, max) in [
        ("normal", 32., 32.),
        ("pre-line", 32., 32.),
        ("nowrap", 32., 32.),
        ("pre-wrap", 32., 48.),
        ("pre", 48., 48.),
        ("break-spaces", 48., 48.),
    ] {
        for (sizing, expected) in [("min-content", min), ("max-content", max)] {
            let p = render("aa\u{2003}", &format!("width:{sizing};white-space:{mode}"));
            assert_eq!(p.rect.width, expected, "{mode} {sizing}");
        }
    }
}

#[test]
fn trailing_borders_and_padding_prevent_hanging_only_on_the_end_side() {
    for css in ["padding-right:4px", "border-right:4px solid"] {
        let padded = render(&format!("<span style='{css}'>a\u{2003}</span>"), "");
        assert_eq!(
            padded.children[0].texts[0].clusters[0].rects[0].x, 60.,
            "{css}"
        );
    }
    let start = render("<span style='padding-left:4px'>a\u{2003}</span>", "");
    assert_eq!(start.children[0].texts[0].clusters[0].rects[0].x, 80.);
}

#[test]
fn archived_spacing_remains_unchanged() {
    for backend in [
        GlyphMetricsBackend::DirectWrite,
        GlyphMetricsBackend::FreeType,
    ] {
        let p = glyph_metrics::with_backend(backend, || {
            optimal_paragraph("aa\u{2003}", "text-align:end;width:96px")
        });
        let preserved = glyph_metrics::with_backend(backend, || {
            optimal_paragraph("aa\u{2003}", "text-align:end;width:96px;white-space:pre")
        });
        assert_eq!(
            p.texts[0].clusters[0].rects,
            preserved.texts[0].clusters[0].rects
        );
        assert_eq!(
            p.texts[0].clusters[2].rects,
            preserved.texts[0].clusters[2].rects
        );
    }
}

#[test]
fn balance_tie_does_not_create_a_third_line() {
    // 分别在 b 前及分隔符后换行的宽度为 16 + 48 与 48 + 16，代价相同。
    let p = render("a b\u{2003}c", "width:48px;text-wrap-style:balance");
    let cc = &p.texts[0].clusters;
    let rows = cc.iter().map(|c| c.rects[0].y).collect::<Vec<_>>();
    assert_eq!(rows[4], rows[0] + 24.);
    assert_eq!(rows[2], rows[3]);
    assert!(rows[2] == rows[0] || rows[2] == rows[4]);
}

/// CSS Text 3 §8.2。行尾仍有未悬挂的条件空白时，位于它之前的空格仍在行内。
#[test]
fn mixed_inherited_modes_stop_at_the_first_non_hanging_item() {
    let text = "aa\u{2003}<span style='white-space:pre-wrap'> </span>";
    for (width, x) in [(96, 32.), (56, 0.), (44, 12.)] {
        let p = render(text, &format!("width:{width}px"));
        assert_eq!(p.texts[0].clusters[0].rects[0].x, x, "栏宽 {width}");
        assert_eq!(p.texts[0].clusters[2].rects[0].x, x + 32.);
        assert_eq!(p.children[0].texts[0].clusters[0].rects[0].x, x + 48.);
    }
}

#[test]
fn tabs_and_ruby_columns_share_the_same_end_measurement() {
    let p = render("a\t", "white-space:pre-wrap;tab-size:4");
    assert_eq!(p.texts[0].clusters[0].rects[0].x, 32.);
    assert_eq!(p.texts[0].clusters[1].rects[0].width, 48.);
    let p = render("a\t", "white-space:pre-wrap;tab-size:4;width:28px");
    assert_eq!(p.texts[0].clusters[0].rects[0].x, 0.);
    assert_eq!(p.texts[0].clusters[1].rects[0].width, 48.);
    let p = render("<ruby>a<rt>a</rt></ruby>b\u{2003}", "");
    let cc = &p.texts[0].clusters;
    assert_eq!(cc[0].text, "b");
    assert_eq!(cc[0].rects[0].x, 80.);
    assert_eq!(cc[1].rects[0].x, 96.);
}

#[test]
fn fractional_separators_do_not_shift_the_body_by_one_layout_unit() {
    for axis in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for dir in ["ltr", "rtl"] {
            let css = format!("writing-mode:{axis};direction:{dir};text-align:center;height:96px");
            let plain = render("aa", &css);
            for tail in ["\u{205f}", "\u{2004}\u{2006}", "<span>\u{200a}</span>"] {
                let p = render(&format!("aa{tail}"), &css);
                for i in 0..2 {
                    assert_eq!(
                        p.texts[0].clusters[i].rects, plain.texts[0].clusters[i].rects,
                        "{axis} {dir} {tail:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_inline_edge_on_a_hanging_space_counts_once() {
    // a 空格 b 宽 48，恰好放得下一个 8px 的开边。多算一次就要换成三行。
    // 缩窄 1px 时也不能漏掉该开边。
    for wrap in ["auto", "pretty", "balance", "stable"] {
        for (axis, side) in [
            ("horizontal-tb", "left"),
            ("vertical-rl", "top"),
            ("vertical-lr", "top"),
        ] {
            for (limit, count) in [(56, 2), (55, 3)] {
                let size = if side == "left" {
                    format!("width:{limit}px")
                } else {
                    format!("width:auto;height:{limit}px")
                };
                let css =
                    format!("{size};writing-mode:{axis};text-align:start;text-wrap-style:{wrap}");
                let body = format!("a b<span style='padding-{side}:8px'>\u{2003}cc</span>");
                let p = render(&body, &css);
                let extent = if side == "left" {
                    p.rect.height
                } else {
                    p.rect.width
                };
                assert_eq!(extent, 24. * count as f64, "{css}");
            }
        }
    }
}

#[test]
fn cloned_end_padding_blocks_hanging_but_a_margin_does_not() {
    for wrap in ["auto", "pretty", "balance", "stable"] {
        for (axis, side) in [
            ("horizontal-tb", "right"),
            ("vertical-rl", "bottom"),
            ("vertical-lr", "bottom"),
        ] {
            let size = if side == "right" {
                "width:56px"
            } else {
                "width:auto;height:56px"
            };
            let css = format!("{size};writing-mode:{axis};text-align:start;text-wrap-style:{wrap}");
            for (mode, edge, expected) in [
                ("slice", "padding", 48.),
                ("clone", "padding", 72.),
                ("clone", "margin", 48.),
            ] {
                let style = format!("box-decoration-break:{mode};{edge}-{side}:8px");
                let p = render(&format!("<span style='{style}'>a b\u{2003}cc</span>"), &css);
                let extent = if side == "right" {
                    p.rect.height
                } else {
                    p.rect.width
                };
                assert_eq!(extent, expected, "{style} {css}");
            }
        }
    }
    // 负外边距抵消前进宽度时，非零内边距仍会阻挡悬挂。
    let p = render(
        "<span style='padding-right:8px;margin-right:-8px'>a\u{2003}</span>",
        "",
    );
    assert_eq!(p.children[0].texts[0].clusters[0].rects[0].x, 64.);
}

#[test]
fn intrinsic_limits_count_both_edges_of_a_cloned_fragment() {
    for (sizing, expected) in [("min-content", 44.), ("max-content", 108.)] {
        for axis in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
            let (size, pad) = if axis == "horizontal-tb" {
                (format!("width:256px;max-width:{sizing}"), "0 8px 0 4px")
            } else {
                (
                    format!("width:auto;height:256px;max-height:{sizing}"),
                    "4px 0 8px",
                )
            };
            let style = format!("box-decoration-break:clone;padding:{pad}");
            let p = render(
                &format!("<span style='{style}'>aa b c</span>"),
                &format!("writing-mode:{axis};{size}"),
            );
            let used = if axis == "horizontal-tb" {
                p.rect.width
            } else {
                p.rect.height
            };
            assert_eq!(used, expected, "{axis} {sizing}");
        }
    }
}
