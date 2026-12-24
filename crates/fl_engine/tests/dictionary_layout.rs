//! 词典 UA 样式与生成内容的几何回归，不依赖系统字体。
use std::path::Path;

use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::BoxNode;

fn render(css: &str, body: &str) -> BoxNode {
    let html=format!("<!doctype html><html><head><style>@font-face{{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}}body{{margin:0;line-height:20px;font-family:Probe}}{css}</style></head><body>{body}</body></html>");
    let options = RenderOptions {
        case_id: "test/dict.html".into(),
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
    // 期望值按 DirectWrite 的整数前进宽度推导；FreeType 模型见 tests/glyph_metrics.rs。
    fl_engine::glyph_metrics::with_backend(
        fl_engine::glyph_metrics::GlyphMetricsBackend::DirectWrite,
        || render_html(&html, Path::new(env!("CARGO_MANIFEST_DIR")), &options),
    )
    .unwrap()
    .layout_dump
    .root
    .children
    .remove(1)
}

#[test]
fn generated_blocks_have_geometry_but_no_dom_indices() {
    let body = render(
        r#"
    .entry::before {content:""; display:block; height:9px!important}
    .entry:before {height:4px}
    .entry::after {content:attr(data-tip);display:block; height:13px}
    .entry > div:first-child {height:7px}
    "#,
        r#"<section class="entry" data-tip="tip"><div></div></section>"#,
    );
    let entry = &body.children[0];
    assert_eq!(entry.children.len(), 1);
    assert_eq!(entry.children[0].path, "1/0/0");
    assert_eq!(entry.children[0].rect.y, 9.);
    assert_eq!(entry.rect.height, 29.);
    assert!(entry.texts.is_empty());
}

#[test]
fn generated_attribute_content_resolves_at_the_element_and_keeps_the_cascade() {
    let sample = |content: &str, attrs: &str| {
        let css = format!(
            r#"div{{display:inline-block;white-space:nowrap}}div::before{{content:"X";content:{content}}}"#
        );
        let node = render(&css, &format!(r#"<div {attrs}><span>z</span></div>"#));
        let target = &node.children[0];
        assert_eq!(target.children.len(), 1);
        assert!(target.texts.is_empty());
        (target.rect.width, target.children[0].rect.x)
    };
    for (content, attrs, expected) in [
        (
            r#"attr(DATA-N raw-string, "bad") / "description""#,
            r#"data-n="ab""#,
            "ab",
        ),
        (r#"a\74 tr(data\2d n) 'x'"#, r#"data-n="ab""#, "abx"),
        (r#"attr(data-n, "fallback")"#, "", "fallback"),
        (r#"attr(data-n, "fallback")"#, r#"data-n="""#, ""),
        ("attr(data-n unknown)", "", "X"),
        (r#"'lost' / url(bad.svg)"#, "", "X"),
        (r#"'lost' / 'one' / 'two'"#, "", "X"),
    ] {
        assert_eq!(
            sample(content, attrs),
            sample(&format!("'{expected}'"), ""),
            "{content} {attrs}"
        );
    }
    assert!(sample("'AB'", "").0 > sample("'A'", "").0);
}

#[test]
fn generated_gradients_follow_the_available_inline_size_without_an_intrinsic_ratio() {
    for (size, expected) in [
        ("width:80px;height:50px", 50.),
        ("width:80px", 640.),
        ("height:37px", 37.),
        ("", 640.),
    ] {
        let css=format!("section{{width:170px;line-height:0}}section::before{{display:block;content:linear-gradient(red,blue);{size}}}");
        let node = render(&css, "<section><div></div></section>");
        assert_eq!(node.children[0].children[0].rect.y, expected, "{size}");
    }
}

#[test]
fn generated_content_can_be_cancelled_by_cascade() {
    let body = render(
        "div::before{display:block;content:'x';height:50px}div::before{content:none}",
        "<div></div>",
    );
    assert_eq!(body.rect.height, 0.);
}

#[test]
fn preserved_line_feeds_keep_zero_width_clusters_and_blank_lines() {
    let body = render("div {white-space: pre-wrap}", "<div>a\n\n  b</div>");
    let node = &body.children[0];
    let clusters = &node.texts[0].clusters;
    assert_eq!(node.rect.height, 60.);
    assert_eq!(clusters[1].rects[0].width, 0.);
    assert_eq!(clusters[2].rects[0].y - clusters[1].rects[0].y, 20.);
    for i in 3..=5 {
        assert_eq!(clusters[i].rects[0].y - clusters[0].rects[0].y, 40.);
    }
}

#[test]
fn baseline_shift_accumulates_inside_inline_ancestors() {
    let body = render(
        "span{vertical-align:4px} b{vertical-align:-1px}",
        "<div>a<span>b<b>c</b></span></div>",
    );
    let parent = &body.children[0];
    let span = &parent.children[0];
    let y = parent.texts[0].clusters[0].rects[0].y;
    assert_eq!(span.rect.y, y - 4.);
    assert_eq!(span.children[0].rect.y, y - 3.);
    assert_eq!(parent.rect.height, 24.);
}

#[test]
fn legacy_size_hint_is_overridden_by_author_css() {
    let body = render(
        "body{font-size:30px}font:last-child{font-size:19px}",
        r#"<div><font size="2">a</font><font size="-1">b</font><font size="2">c</font></div>"#,
    );
    let fonts = &body.children[0].children;
    assert_eq!(fonts[0].rect.width, 13.);
    assert_eq!(fonts[1].rect.width, 13.);
    assert_eq!(fonts[2].rect.width, 19.);
}

#[test]
fn nested_blocks_in_inline_wrappers_participate_in_list_flow() {
    let body = render(
        "ul,ol {margin:0} li{list-style-type:none}",
        "<ul><li><span> </span><span><span><div>one</div><div>two</div></span></span></li></ul>",
    );
    let item = &body.children[0].children[0];
    assert_eq!(item.rect.x, 40.);
    assert_eq!(item.rect.height, 40.);
    assert_eq!(item.children[0].rect.x, 40.);
    assert_eq!(item.children[0].rect.height, 0.);
    assert_eq!(item.children[1].rect.height, 40.);
    assert_eq!(item.children[1].children[0].children[1].rect.y, 20.);
}

#[test]
fn ratio_padding_uses_containing_width_with_top_aligned_inline_box() {
    let body = render(
        "div{width:70px}span{display:inline-block;vertical-align:top;width:0;padding-top:50%}",
        "<div><span></span></div>",
    );
    let container = &body.children[0];
    let sizer = &container.children[0];
    assert_eq!(sizer.rect.height, 35.);
    assert_eq!(sizer.rect.y, container.rect.y);
    assert_eq!(container.rect.height, 35.);
}

#[test]
fn pre_wrap_hangs_preserved_spaces_at_soft_breaks() {
    // Ahem 16px：a b 占 48px，行尾空格另占 16px，允许悬挂后才可和前面的词同处一行。
    let body = render("div{white-space:pre-wrap;width:34px}", "<div>a b c</div>");
    let clusters = &body.children[0].texts[0].clusters;
    assert_eq!(clusters[0].rects[0].y, clusters[1].rects[0].y);
    assert_eq!(clusters[2].rects[0].y, clusters[0].rects[0].y + 20.);
    let body = render("div{white-space:pre-wrap;width:50px}", "<div>a b c</div>");
    let clusters = &body.children[0].texts[0].clusters;
    assert_eq!(clusters[0].rects[0].y, clusters[3].rects[0].y);
    assert_eq!(clusters[4].rects[0].y, clusters[0].rects[0].y + 20.);
}

#[test]
fn collapsed_space_ends_a_segment_before_punctuation() {
    use fl_engine::{
        style::{LineBreak, WordBreak},
        text::line_break_opportunities_for_lang,
    };
    for (word, punctuation) in [
        ("мосте́", "/"),
        ("bridge", "!"),
        ("道", "。"),
        ("文字", "）"),
        ("one", ","),
    ] {
        let text = format!("{word} {punctuation}");
        let breaks =
            line_break_opportunities_for_lang(&text, LineBreak::Normal, WordBreak::Normal, None);
        assert!(breaks.contains(&(word.len() + 1)), "{text}");
        assert!(!breaks.contains(&word.len()), "{text}");
    }
    let path =
        line_break_opportunities_for_lang("path/to", LineBreak::Normal, WordBreak::Normal, None);
    assert!(!path.contains(&4));
}

#[test]
fn folded_spaces_at_wrap_follow_the_next_fragment_in_the_same_node() {
    let body = render(
        "div{width:36px}",
        "<div>AA    <span>BB</span></div><div>AA    BB</div><div>AA    <br>BB</div>",
    );
    let [split, same, forced] = body.children.as_slice() else {
        panic!()
    };
    let spaces = &split.texts[0].clusters[2..6];
    assert_eq!(spaces[0].rects.len(), 1);
    assert_eq!(spaces[0].rects[0].width, 0.);
    assert!(spaces[1..].iter().all(|c| c.rects.is_empty()));
    let spaces = &same.texts[0].clusters[2..6];
    assert_eq!(spaces[0].rects.len(), 2);
    assert!(spaces[1..].iter().all(|c| c.rects == spaces[0].rects[1..]));
    for c in &forced.texts[0].clusters[2..6] {
        assert_eq!(c.rects.len(), 1);
        assert_eq!((c.rects[0].x, c.rects[0].width), (32., 0.));
    }
}

/// 按行收集节点子树内的字素簇文本（以簇矩形的 y 区分行，行序按 y 升序）。
fn line_texts(node: &BoxNode) -> Vec<String> {
    fn walk(node: &BoxNode, out: &mut Vec<(f64, f64, String)>) {
        for run in &node.texts {
            for cluster in &run.clusters {
                if let Some(rect) = cluster.rects.first() {
                    out.push((rect.y, rect.x, cluster.text.clone()));
                }
            }
        }
        for child in &node.children {
            walk(child, out);
        }
    }
    let mut clusters = Vec::new();
    walk(node, &mut clusters);
    clusters.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut lines: Vec<(f64, String)> = Vec::new();
    for (y, _, text) in clusters {
        match lines.last_mut() {
            Some((last, line)) if *last == y => line.push_str(&text),
            _ => lines.push((y, text)),
        }
    }
    lines.into_iter().map(|(_, line)| line).collect()
}

/// 行首重切老挝文词典段之后，`white-space: nowrap` 的行内段仍不可断。
#[test]
fn lao_line_start_resegmentation_keeps_nowrap_spans_whole() {
    let tail = "ຄັ້ງດາລາຮຸ້ນກດູຊັງຮຕູ";
    let body = render(
        "div{width:0}",
        &format!(r#"<div>ດັ່ງນັ້ນການ<span style="white-space:nowrap">{tail}</span></div>"#),
    );
    let lines = line_texts(&body.children[0]);
    assert_eq!(lines.last().map(String::as_str), Some(tail), "{lines:?}");
}

/// 行内元素的 word-break 与容器不同时，行首重切后各元素仍按自己的取值断行：
/// 结果与把同一取值直接设在容器上一致（两个方向都要成立）。
#[test]
fn lao_line_start_resegmentation_follows_inline_word_break() {
    let text = "ດັ່ງນັ້ນການຕັດແຖວຄັ້ງດາລາຮຸ້ນກດູຊັງຮຕູ";
    for (outer, inner) in [("normal", "break-all"), ("break-all", "normal")] {
        let nested = render(
            "div{width:0}",
            &format!(
                r#"<div style="word-break:{outer}"><span style="word-break:{inner}">{text}</span></div>"#
            ),
        );
        let direct = render(
            "div{width:0}",
            &format!(r#"<div style="word-break:{inner}">{text}</div>"#),
        );
        let (nested, direct) = (
            line_texts(&nested.children[0]),
            line_texts(&direct.children[0]),
        );
        assert!(nested.len() > 2, "{nested:?}");
        assert_eq!(nested, direct, "容器 {outer}、span {inner}");
    }
}
