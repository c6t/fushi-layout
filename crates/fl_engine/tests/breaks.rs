use fl_engine::style::{LineBreak, WordBreak};
use fl_engine::text::{apply_overflow_cluster_floor, line_break_opportunities_for_lang};

/// 返回包括行尾在内的可断片段，保留原文用于检查 UTF-8 偏移。
fn fragments(text: &str, word: WordBreak) -> Vec<&str> {
    let mut start = 0;
    line_break_opportunities_for_lang(text, LineBreak::Auto, word, None)
        .into_iter()
        .map(|end| {
            let part = &text[start..end];
            start = end;
            part
        })
        .collect()
}

/// 同 [`fragments`]，但按每一行都溢出（`width: 0`）时 Blink 实际取用的断点切分。
fn zero_width_fragments(text: &str, word: WordBreak) -> Vec<&str> {
    let mut breaks = line_break_opportunities_for_lang(text, LineBreak::Auto, word, None);
    apply_overflow_cluster_floor(text, &mut breaks);
    let mut start = 0;
    breaks
        .into_iter()
        .map(|end| {
            let part = &text[start..end];
            start = end;
            part
        })
        .collect()
}

#[test]
fn dictionary_uses_lookahead_and_preserves_surrounding_text() {
    for mode in [WordBreak::Normal, WordBreak::KeepAll] {
        assert_eq!(fragments("น้ำใจดีมาก", mode), ["น้ำใจ", "ดี", "มาก"]);
        assert_eq!(
            fragments("น้ำใจดีมาก กำลังเรียนหนังสือ", mode),
            ["น้ำใจ", "ดี", "มาก ", "กำลัง", "เรียน", "หนังสือ"]
        );
    }
}

#[test]
fn break_all_protects_conjuncts_and_handles_sa_clusters() {
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};

    // 默认 Exact 模式遵循 SEALREQ / ILREQ 音节簇完整性：绝不在泰语前置元音（ใ）或附标（้ำ / ี）中间拆碎。
    assert_eq!(fragments("น้ำใจดี", WordBreak::BreakAll), ["น้ำ", "ใจ", "ดี"]);
    assert_eq!(fragments("नमस्ते", WordBreak::BreakAll), ["न", "म", "स्ते"]);
    assert_eq!(fragments("👨‍👩‍👧中文", WordBreak::BreakAll), ["👨‍👩‍👧", "中", "文"]);

    // 归档 Blink UTF-16 SA÷SA 探测行为保留在 FreeType 诊断后端下。
    with_backend(GlyphMetricsBackend::FreeType, || {
        assert_eq!(
            fragments("น้ำใจดี", WordBreak::BreakAll),
            ["น", "้", "ำ", "ใ", "จ", "ด", "ี"]
        );
        assert_eq!(
            zero_width_fragments("น้ำใจดี", WordBreak::BreakAll),
            ["น้", "ำ", "ใ", "จ", "ด", "ี"]
        );
    });
}

#[test]
fn ascii_punctuation_is_contextual() {
    for mode in [WordBreak::Normal, WordBreak::KeepAll] {
        assert_eq!(fragments("item-23", mode), ["item-", "23"]);
        assert_eq!(fragments("path/to/file!ok", mode), ["path/to/file!ok"]);
    }
    assert_eq!(fragments("a-b", WordBreak::BreakAll), ["a", "-", "b"]);
    assert_eq!(fragments("👍🏽a", WordBreak::KeepAll), ["👍🏽", "a"]);
    assert_eq!(fragments("ﾀﾞｲｽ", WordBreak::KeepAll), ["ﾀﾞｲｽ"]);
}

#[test]
#[ignore = "需要锁定字体，见 crates/fl_engine/README.md"]
fn fragments_of_a_thai_cluster_share_one_dom_offset() {
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;
    let opts = RenderOptions {
        case_id: "thai-wrap.html".into(),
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
    let html = r#"<!doctype html><html lang="th"><link rel="stylesheet" href="fonts.css">
        <style>div{font-family:var(--fl-font-thai);word-break:break-all}</style>
        <div style="width:0">น้ำ</div><div>น้ำ</div>"#;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    // 默认 Exact 模式遵循 SEALREQ，单音节 น้ำ 绝不在簇内断成两行。
    let exact_out = render_html(html, &dir, &opts).unwrap();
    for node in &exact_out.layout_dump.root.children[1].children {
        assert_eq!(node.texts[0].clusters[0].rects.len(), 1);
    }
    let output = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(html, &dir, &opts)
    })
    .unwrap();
    let body = &output.layout_dump.root.children[1];
    for (node, expected) in body.children.iter().zip([2, 1]) {
        let clusters = &node.texts[0].clusters;
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].rects.len(), expected);
        assert_eq!(clusters[0].text, "น้ำ");
    }
    assert_eq!(body.children.len(), 2);
}

/// 以连续三行检验舍入在行内完成，不把小数残差积到下一行。
#[test]
#[ignore = "需要锁定字体，见 crates/fl_engine/README.md"]
fn unitless_line_height_rounds_font_before_multiplication() {
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;
    let opts = RenderOptions {
        case_id: "unitless-line-height.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 2.,
        font_size_px: 25.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let html = r#"<!doctype html><html><link rel="stylesheet" href="fonts.css">
        <style>div{font-family:var(--fl-font-latin);line-height:1.75}</style>
        <div style="font-size:16.1px">a<br>b<br>c</div>
        <div style="font-size:18.4px">a<br>b<br>c</div>
        <div style="font-size:1.15em;width:17em">a<br>b<br>c</div>"#;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let output = render_html(html, &dir, &opts).unwrap();
    let boxes = &output.layout_dump.root.children[1].children;
    assert_eq!(boxes[0].rect.height, 3. * 28.15625);
    assert_eq!(boxes[1].rect.height, 3. * 32.203125);
    assert_eq!(boxes[2].rect.height, 3. * 50.3125);
    assert_eq!(boxes[2].rect.width, 488.75);
}

/// 叠写辅音按 GB9c 合并，纵使有 Emoji 前缀也要使用 DOM 的 UTF-16 起点。
#[test]
fn complex_conjunct_offsets_and_anywhere_agree() {
    use fl_engine::text::segment_graphemes;
    let text = "😀ក្កខ្មែរ";
    let slices = segment_graphemes(text);
    let offsets: Vec<_> = slices
        .iter()
        .map(|s| (s.utf16_offset, s.text.as_str()))
        .collect();
    assert_eq!(offsets, [(0, "😀"), (2, "ក្ក"), (5, "ខ្មែ"), (9, "រ")]);
    let anywhere: Vec<_> =
        line_break_opportunities_for_lang(text, LineBreak::Anywhere, WordBreak::Normal, None)
            .into_iter()
            .collect();
    assert_eq!(
        anywhere,
        slices
            .iter()
            .map(|s| s.byte_start + s.text.len())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        segment_graphemes("အင်္ဂလိပ်")
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["အ", "င်္ဂ", "လိ", "ပ်"]
    );
}

/// 两种拼写在 Chromium 的精简词典中覆盖不同。不能靠字素数推断词边界。
#[test]
fn khmer_dictionary_resynchronizes_at_independent_letters() {
    for mode in [WordBreak::Normal, WordBreak::KeepAll] {
        assert_eq!(fragments("សួស្តីខ្មែរ", mode), ["សួ", "ស្តី", "ខ្មែរ"]);
        assert_eq!(fragments("សួស្ដី", mode), ["សួស្ដី"]);
        assert_eq!(fragments("ក្កខ្មែរ", mode), ["ក្ក", "ខ្មែរ"]);
        assert_eq!(fragments("ការងារ", mode), ["ការងារ"]);
    }
}

#[test]
fn consecutive_complex_marks_across_graphemes_allow_only_a_final_split() {
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    let wb = WordBreak::BreakAll;
    // 默认 Exact 模式按 SEALREQ 保护完整缅甸语开/闭音节簇，不把从属元音与杀音符拆出。
    assert_eq!(fragments("တော်", wb), ["တော်"]);
    assert_eq!(fragments("ကျွန်တော်", wb), ["ကျွန်", "တော်"]);
    with_backend(GlyphMetricsBackend::FreeType, || {
        assert_eq!(zero_width_fragments("တေ", wb), ["တ", "ေ"]);
        assert_eq!(zero_width_fragments("တော", wb), ["တေ", "ာ"]);
        assert_eq!(zero_width_fragments("တော်", wb), ["တော", "်"]);
        assert_eq!(
            zero_width_fragments("ကျွန်တော်", wb),
            ["ကျ", "ွ", "န", "်", "တော", "်"]
        );
        // 整段断行机会里每个 SA 标量前都可断，取舍交给字形簇。
        assert_eq!(fragments("တော", wb), ["တ", "ေ", "ာ"]);
    });
}

#[test]
fn cli_zero_width_applies_line_start_rule_without_rewriting_candidates() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let run = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fl-engine"))
            .arg("line-breaks")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let data="he\tstrict\tbreak-all\tאב-גד\nen\tloose\tbreak-all\tre‐enter\nen\tloose\tbreak-all\tre-enter\nhe\tanywhere\tbreak-all\tאב-גד\n";
        child
            .stdin
            .take()
            .unwrap()
            .write_all(data.as_bytes())
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap()
    };
    assert_eq!(run(&[]), "1,2,3,4\n1,2,3,4,5,6,7\n1,2,3,4,5,6,7\n1,2,3,4\n");
    assert_eq!(
        run(&["--zero-width"]),
        "1,2,4\n1,2,4,5,6,7\n1,2,3,4,5,6,7\n1,2,3,4\n"
    );
}

#[test]
#[ignore = "需要锁定字体，见 crates/fl_engine/README.md"]
fn hyphen_can_end_a_fitting_line_but_cannot_stand_alone_at_its_start() {
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;
    let opts = RenderOptions {
        case_id: "hyphen-context.html".into(),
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
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let positions = |width: f64| {
        let html = format!(
            r#"<!doctype html><html lang="en"><link rel="stylesheet" href="fonts.css">
            <style>div{{width:{width}px;font-family:var(--fl-font-latin);line-break:loose;word-break:break-all}}</style>
            <div>re‐enter</div>"#
        );
        let out = render_html(&html, &dir, &opts).unwrap();
        out.layout_dump.root.children[1].children[0].texts[0]
            .clusters
            .iter()
            .map(|c| c.rects[0])
            .collect::<Vec<_>>()
    };
    let inline = positions(300.);
    let prefix = inline[2].x + inline[2].width - inline[0].x;
    let fit = positions(prefix + 0.5);
    assert_eq!(fit[0].y, fit[2].y);
    assert!(fit[3].y > fit[2].y);
    let zero = positions(0.);
    assert!(zero[2].y > zero[1].y);
    assert_eq!(zero[2].y, zero[3].y);
    assert!(zero[4].y > zero[3].y);
}

/// 每个词典引擎只处理本文字的 SA 字符，两种 SA 文字相接处是词典段边缘，按规则
/// （LB1 把 SA 归为 AL）不可断；Chromium `Intl.v8BreakIterator` 与 `width: 0` 排版一致。
#[test]
fn adjacent_sa_scripts_do_not_break_at_the_script_change() {
    assert_eq!(
        fragments("ภาษาไทยພາສາລາວ", WordBreak::Normal),
        ["ภาษา", "ไทยພາສາ", "ລາວ"]
    );
}

/// Chromium 160 `width: 0` 实测：段首、空格后、NBSP 后的连字符（含 Unicode 16.0 起属 HH 的
/// U+2010、U+2013）不与后面的字母分开（UAX #14 LB20a），两侧都是 ASCII 时走 Blink 的快速表。
#[test]
fn hyphen_after_a_break_joins_the_following_letter() {
    for mode in [WordBreak::Normal, WordBreak::KeepAll] {
        assert_eq!(fragments("-ภาษาไทย", mode), ["-ภาษา", "ไทย"]);
        assert_eq!(fragments("–éabc", mode), ["–éabc"]);
        assert_eq!(fragments("ab ‐абв", mode), ["ab ", "‐абв"]);
        assert_eq!(fragments("-abc", mode), ["-", "abc"]);
    }
    // break-all 下 ICU 在空格、NBSP 后的连字符前给出边界时同样不分开。
    assert_eq!(
        fragments("ab\u{a0}-éa", WordBreak::BreakAll),
        ["a", "b\u{a0}-é", "a"]
    );
}

/// ICU 78 `line_normal.txt` 的 LB20a 另两条：`OP SP+` 之后（空格后一律视为连字符前有断点，
/// 自然覆盖）与 `CB $CM* ZWJ` 之后（LB8a 不在 ZWJ 后断，ICU 单列）的连字符同样不与字母分开。
#[test]
fn word_initial_hyphen_after_open_space_or_cb_zwj() {
    assert_eq!(fragments("x( ‐абв", WordBreak::Normal), ["x( ", "‐абв"]);
    let cb_zwj = "\u{FFFC}\u{200D}‐абв";
    assert!(
        !fragments(cb_zwj, WordBreak::Normal).contains(&"абв"),
        "{:?}",
        fragments(cb_zwj, WordBreak::Normal)
    );
}

/// Blink `kAfterSpaceRun`：可断空格串之后无条件可断，不受 LB14 / LB15 约束。
#[test]
fn space_run_always_ends_with_a_break() {
    assert_eq!(fragments("x( abc", WordBreak::Normal), ["x( ", "abc"]);
    assert_eq!(fragments("x“ (y", WordBreak::Normal), ["x“ ", "(y"]);
}

/// Blink break-all 类对表：`.`、`:`、`%` 行没有 SA 列，回落到普通规则（LB29 / LB24 不断）；
/// `+` 按 AL 处理；字母、SA 及部分标点后可在 HY 前断。均为 Chromium 160 `width: 0` 实测。
#[test]
fn break_all_follows_blink_class_pair_table() {
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    // 默认 Exact 模式保护泰语前置元音 ไ 与后随辅音 ท 的音节粘连。
    assert_eq!(
        fragments("ไทย.ไทย%ไทย", WordBreak::BreakAll),
        ["ไท", "ย.ไท", "ย%ไท", "ย"]
    );
    with_backend(GlyphMetricsBackend::FreeType, || {
        assert_eq!(
            fragments("ไทย.ไทย%ไทย", WordBreak::BreakAll),
            ["ไ", "ท", "ย.ไ", "ท", "ย%ไ", "ท", "ย"]
        );
    });
    assert_eq!(fragments("x+é", WordBreak::BreakAll), ["x", "+", "é"]);
    assert_eq!(fragments("b+中", WordBreak::BreakAll), ["b", "+中"]);
    assert_eq!(fragments("b.-1", WordBreak::BreakAll), ["b.", "-", "1"]);
    assert_eq!(fragments("b–-1", WordBreak::BreakAll), ["b–-", "1"]);
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn myanmar_break_all_follows_blink_first_safe_short_circuit() {
    // Blink `ShapingLineBreaker::ShapeLine`：折行后若行首不在安全断行点，先重整形
    // `start..first_safe` 并按前后宽度差调整可用宽度；若 `first_safe >= break_opportunity`，
    // 直接在该断点折行而不重检行尾宽度。1.4em 宽下整段应精确折为 24 行。
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;
    let opts = RenderOptions {
        case_id: "features/myanmar/shaping-break-all.html".into(),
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
    let case_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/corpus/features/myanmar/shaping-break-all.html");
    let html = std::fs::read_to_string(&case_path).expect("读取 shaping-break-all.html");
    let out = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(&html, case_path.parent().unwrap(), &opts)
    })
    .unwrap();
    let p_narrow = &out.layout_dump.root.children[1].children[1];
    let mut ys: Vec<i64> = p_narrow.texts[0]
        .clusters
        .iter()
        .flat_map(|c| c.rects.iter().map(|r| (r.y * 64.0).round() as i64))
        .collect();
    ys.sort_unstable();
    ys.dedup();
    assert_eq!(ys.len(), 24, "1.4em 宽缅甸文 break-all 应折为 24 行");
}

#[test]
#[ignore = "需先运行 node conformance/fonts/fetch_fonts.mjs"]
fn japanese_unsafe_end_reshape_and_autospace_preserve_blink_line_breaks() {
    // 1. `text-autospace` 的行尾自动间距在折行时移除，不将后一项标为 `safe_to_break_before = false`：
    //    8em 宽下 `かめる長めの文章`（恰好 8 字）应留在同一行，`xyz` 独自换行。
    // 2. `チ|ャ` 等字距对在行尾不安全断点处按 `safe_width(LayoutUnit) + reshaped_tail(f32)` 判定。
    use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
    use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;
    let opts = RenderOptions {
        case_id: "unit/ja-breaking.html".into(),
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
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{margin:8px;font-family:var(--fl-font-japanese)}
        .as{text-autospace:normal;width:8em}</style>
        <body><p class="as">折り返し位置のABCDE間隔を確かめる長めの文章xyz</p></body>"#;
    let out = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(html, &dir, &opts)
    })
    .unwrap();
    let clusters = &out.layout_dump.root.children[1].children[0].texts[0].clusters;
    // `章`（offset 23）应与 `か`（offset 16）在同一行，而 `x`（offset 24）在下一行。
    assert_eq!(clusters[16].rects[0].y, clusters[23].rects[0].y);
    assert!(clusters[24].rects[0].y > clusters[23].rects[0].y);
}

#[test]
fn japanese_numeric_runs_stay_together_without_a_forced_character_break_policy() {
    for text in ["１２３４", "１2３4", "1234", "１，２３４．５６", "1,234.56"] {
        for style in [LineBreak::Auto, LineBreak::Normal, LineBreak::Strict] {
            let breaks =
                line_break_opportunities_for_lang(text, style, WordBreak::Normal, Some("ja-JP"));
            assert_eq!(
                breaks.into_iter().collect::<Vec<_>>(),
                [text.len()],
                "{style:?} {text}"
            );
        }
        let any = line_break_opportunities_for_lang(
            text,
            LineBreak::Anywhere,
            WordBreak::Normal,
            Some("ja"),
        );
        assert_eq!(any.len(), text.chars().count());
    }
}
