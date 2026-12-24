//! 行内元素跨行时各段的背景、圆角及边框不能覆盖联合盒中的空白。
use fl_engine::{
    display_list::DisplayItem,
    dom::DomTree,
    fragments::Rect,
    frame::{Command, Frame},
    layout::LayoutOutput,
    pipeline::{render_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn render(css: &str, content: &str) -> (LayoutOutput, Frame) {
    let html = format!(
        r#"<!doctype html><style>
    @font-face{{font-family:Test;src:url(assets/ahem.woff)}}
    body{{margin:0;font-size:10px;font-family:Test;line-height:10px}}
    section{{width:60px}}span{{background-color:#112233}}
    {css}</style><section>{content}</section>"#
    );
    let opts = RenderOptions {
        case_id: "inline-fragments".into(),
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
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus"),
        &opts,
        &Axes::default(),
    )
    .unwrap();
    (out, frame)
}

fn backgrounds(out: &LayoutOutput) -> Vec<[f64; 4]> {
    out.display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::FillRect {
                rect,
                color: [17, 34, 51, 255],
            } => Some([rect.x, rect.y, rect.width, rect.height]),
            _ => None,
        })
        .collect()
}

#[test]
fn paint_slices_one_rounded_box_but_exports_one_union() {
    let (out, frame) = render(
        "section{margin-top:20px}span{padding:0 3px;border-radius:3px}",
        "XX<span>XX XX</span>XX",
    );
    let bounds = out.layout_dump.root.children[1].children[0].children[0].rect;
    assert_eq!(
        [bounds.x, bounds.y, bounds.width, bounds.height],
        [0., 20., 43., 20.]
    );
    let fills = backgrounds(&out);
    assert_eq!(fills, [[20., 20., 23., 10.], [0., 30., 23., 10.]]);
    let mut clips = Vec::new();
    for cmds in frame.commands.windows(3) {
        if let [Command::Push {
            clip: Some(clip), ..
        }, Command::Box {
            rect: Rect { x, width, .. },
            radii,
            color: [17, 34, 51, 255],
            ..
        }, Command::Pop] = cmds
        {
            let r = clip.rect;
            assert_eq!(*width, 46.);
            assert_eq!(*x, if clips.is_empty() { 20. } else { -23. });
            assert_eq!(*radii, [[3.; 2]; 4]);
            clips.push([r.x, r.y, r.width, r.height]);
        }
    }
    assert_eq!(fills, clips);
}

#[test]
fn no_duplicate_border_at_a_soft_wrap() {
    let (_, frame) = render(
        "span{border:1px solid red;border-radius:3px}",
        "XX<span>XX XX</span>XX",
    );
    let edges: Vec<_> = frame
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::Box {
                widths: Some(widths),
                radii,
                ..
            } => Some((*widths, *radii)),
            _ => None,
        })
        .collect();
    assert_eq!(
        edges,
        [
            ([1., 0., 1., 1.], [[3.; 2], [0.; 2], [0.; 2], [3.; 2]]),
            ([1., 1., 1., 0.], [[0.; 2], [3.; 2], [3.; 2], [0.; 2]]),
        ]
    );
}

#[test]
fn inline_backgrounds_follow_their_own_column() {
    let (out,_)=render("section{columns:2;column-gap:10px;column-fill:auto;width:90px;height:20px;word-break:break-all}","<span>XXXXXXXXXXXXXXXX</span>");
    assert_eq!(
        backgrounds(&out),
        [
            [0., 0., 40., 10.],
            [0., 10., 40., 10.],
            [50., 0., 40., 10.],
            [50., 10., 40., 10.]
        ]
    );
}

#[test]
fn dump_exports_per_line_fragments_matching_painted_slices() {
    // fl-tree/2（Issue #43）：导出的逐段矩形与按段绘制的背景是同一份数据，并集即 rect。
    let (out, _) = render(
        "section{margin-top:20px}span{padding:0 3px;border-radius:3px}",
        "XX<span>XX XX</span>XX",
    );
    let span = &out.layout_dump.root.children[1].children[0].children[0];
    let parts: Vec<[f64; 4]> = span
        .fragments
        .iter()
        .map(|r| [r.x, r.y, r.width, r.height])
        .collect();
    assert_eq!(parts, backgrounds(&out));
    assert_eq!(parts, [[20., 20., 23., 10.], [0., 30., 23., 10.]]);
    // 单行的行内盒不输出 fragments。
    let (out, _) = render("", "<span>XX</span>");
    let span = &out.layout_dump.root.children[1].children[0].children[0];
    assert!(span.fragments.is_empty());
    assert_eq!(span.fragment_rects().len(), 1);
}

#[test]
fn contents_has_no_inline_fragments_and_keeps_text_styling_on_both_axes() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let css = format!("section{{writing-mode:{mode};width:140px;height:140px}} span{{display:contents;font-size:20px;line-height:20px;vertical-align:30px;padding:12px;border:2px solid red}} b{{font-weight:normal}}");
        for content in [
            "<span>AB</span>",
            "<span><b>AB</b></span>",
            "<i><span>AB</span></i>",
        ] {
            let (out, _) = render(&css, content);
            let (expected, _) = render(
                &format!("{css} section{{font-size:20px;line-height:20px}}"),
                &content.replace("<span>", "").replace("</span>", ""),
            );
            let section = &out.layout_dump.root.children[1].children[0];
            let mut target = &section.children[0];
            if target.tag == "i" {
                target = &target.children[0];
            }
            assert_eq!(target.tag, "span");
            assert!(
                target.fragments.is_empty(),
                "{mode} {content} {:?}",
                target.fragments
            );
            assert_eq!(
                (
                    target.rect.x,
                    target.rect.y,
                    target.rect.width,
                    target.rect.height
                ),
                (0., 0., 0., 0.),
                "{mode} {content}"
            );
            assert!(backgrounds(&out).is_empty(), "{mode} {content}");
            let glyphs = |output: &LayoutOutput| {
                let mut node = &output.layout_dump.root.children[1].children[0];
                while node.texts.is_empty() {
                    node = &node.children[0];
                }
                node.texts[0]
                    .clusters
                    .iter()
                    .flat_map(|c| c.rects.iter())
                    .map(|r| (r.width, r.height))
                    .collect::<Vec<_>>()
            };
            assert_eq!(glyphs(&out), glyphs(&expected), "{mode} {content}");
        }
    }
}

#[test]
fn transparent_ancestor_does_not_enlarge_the_row_or_column() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        for snap in ["none", "baseline", "contain"] {
            let css = format!("section{{writing-mode:{mode};width:160px;height:160px;line-height:20px;line-grid:create;line-snap:{snap}}} span{{display:contents;font-size:64px;line-height:90px;vertical-align:35px}} b{{font-size:10px;line-height:20px;font-weight:normal}}");
            let (with, _) = render(&css, "<span><b>A</b></span><br><b>B</b>");
            let (without, _) = render(&css, "<b>A</b><br><b>B</b>");
            let actual = &with.layout_dump.root.children[1].children[0];
            let reference = &without.layout_dump.root.children[1].children[0];
            assert_eq!(
                actual.children[0].children[0].rect, reference.children[0].rect,
                "{mode} {snap} 首行"
            );
            assert_eq!(
                actual.children[2].rect, reference.children[2].rect,
                "{mode} {snap} 第二行"
            );
        }
    }
}

#[test]
fn contents_paints_inherited_text_once_but_creates_no_filter_clip_or_stack() {
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr"] {
        let base =
            format!("section{{writing-mode:{mode};width:150px;height:150px;line-height:18px}}");
        let inheritable = "color:#336699;text-transform:uppercase;font-size:15px";
        let with = format!("{base} span{{{inheritable};display:contents;opacity:0;overflow:hidden;vertical-align:60px;transform:translate(40px);filter:blur(3px);border:4px solid red}}");
        let without = format!("{base} section{{{inheritable}}}");
        for run in ["ab", "<i>ab</i>", "a<b>b</b>"] {
            let (actual, frame) = render(&with, &format!("<span>{run}</span>"));
            let (expected, reference) = render(&without, run);
            assert!(
                expected.display_list.items.iter().any(|item| matches!(
                    item,
                    DisplayItem::GlyphRun {
                        color: [51, 102, 153, 255],
                        ..
                    }
                )),
                "{mode} {run}"
            );
            assert_eq!(
                actual.display_list.items, expected.display_list.items,
                "{mode} {run}"
            );
            assert_eq!(frame.commands, reference.commands, "{mode} {run}");
        }
    }
}

#[test]
fn contents_preserves_flow_order_and_positioned_siblings_across_box_boundaries() {
    let child = "<b>A</b><em>B</em><i>C</i>";
    for display in ["block", "flex", "grid"] {
        for mode in ["horizontal-tb", "vertical-lr", "vertical-rl"] {
            let css = format!("section{{position:relative;display:{display};writing-mode:{mode};width:120px;height:120px;grid-template-columns:40px 40px}} em{{position:absolute;z-index:2;color:green}} b{{font-weight:normal;color:blue}} i{{font-style:normal}} span{{display:contents;transform:translate(11px);opacity:0;position:relative;z-index:3;overflow:hidden}}");
            let (reference, expected) = render(&css, child);
            for run in [
                "<span><b>A</b></span><em>B</em><span><i>C</i></span>",
                "<b>A</b><span><span><em>B</em></span><i>C</i></span>",
                "<span><b>A</b><span><em>B</em></span></span><i>C</i>",
                "<span><b>A</b><em>B</em><i>C</i></span>",
            ] {
                let (actual, frame) = render(&css, run);
                assert_eq!(
                    actual.display_list.items, reference.display_list.items,
                    "{mode} {display} {run}"
                );
                assert_eq!(frame.commands, expected.commands, "{mode} {display} {run}");
            }
        }
    }
}

#[test]
fn contents_computes_to_block_on_root_and_none_on_replaced_and_special_elements() {
    let (plain, painted) = render("section{color:black}", "ab");
    let css = "html,section>*{display:contents}";
    for content in [
        "a<br>b",
        "a<canvas>abc</canvas>b",
        "a<iframe>inner</iframe>b",
        "a<svg width='50' height='10'><rect width='50' height='10'/></svg>b",
        "a<img width='50' height='10' alt='missing'>b",
        "a<input value='abc'><textarea>abc</textarea>b",
        "a<select><option>abc</option></select>b",
        "a<object>abc</object><audio>fallback</audio><video>text</video>b",
        "a<progress>50%</progress><meter>xx</meter>b",
    ] {
        let (out, frame) = render(css, content);
        // 使用相同的文本节点边界，字形游程与显示命令也应逐项相等。
        let (plain, painted) = render("section>*{display:none}", content);
        assert_eq!(
            out.layout_dump.root.rect, plain.layout_dump.root.rect,
            "{content}"
        );
        assert_eq!(
            out.display_list.items, plain.display_list.items,
            "{content}"
        );
        assert_eq!(frame.commands, painted.commands, "{content}");
    }
    for tag in ["button", "details", "fieldset", "legend"] {
        let (with, frame) = render(
            "html,section>*{display:contents;font:10px/10px Test;color:black}",
            &format!("<{tag}>ab</{tag}>"),
        );
        assert_eq!(with.display_list.items, plain.display_list.items, "{tag}");
        assert_eq!(frame.commands, painted.commands, "{tag}");
    }
}
