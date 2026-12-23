//! 多语种排版规范不变量（V1 Spec Invariants）测试集。
//!
//! 覆盖：
//! - 阶段 0 基线：默认 `GlyphMetricsBackend::Exact` 双精度精确字形前进、着重号精确 `0.5em` 字号、
//!   Ruby 探出禁止探入相邻汉字与 `ruby-overhang: none`、默认中西文/和欧自动间距与折行行首开括弧挤压；
//! - Tier A（JLREQ / CLREQ / 出版级灰阶渲染）：纯灰阶无彩边抗锯齿、DOM 默认语种激活 OpenType `locl`、
//!   行网格 `line-grid`/`line-snap` 锁定含 Ruby 行的基线节奏、悬挂标点（`first` / `allow-end` / `last`）、
//!   优先级两端对齐保护 `cl-08` 不可分割破折号/省略号对、熟语注音兄弟探出与 `<rtc>` 双侧注音、
//!   同侧着重号与 Ruby 分层避让、含 `<ruby>` 段落的 Knuth-Plass 最优断行、台湾直排注音符号专列与声调定位、
//!   基本版面（Kihon-hanmen）横竖排整数倍字数对齐与对称留白、中文专名号/书名号相邻断开、
//!   开明制/全角制标点制度、跨脚本回退字体视觉字高协调（`-fl-font-harmonize` / `font-size-adjust`）；
//! - Tier B（西文微排版 / KLREQ / ALREQ）：`hyphenate-limit-lines` 防连字符阶梯、希腊语大写保留分音符、
//!   韩语 `keep-all` 语节断行与助词黏附、阿拉伯语 Kashida 书法基线拉伸与密集叠音符防裁切；
//! - Tier C（ILREQ / SEALREQ / TLREQ / MLREQ）：天城文 Akshara `::first-letter`、缅甸文闭音节 `letter-spacing`
//!   与窄列 `break-all` 完整性、藏文行首 `shad` 禁则与 `NB-tsek` 保护、传统蒙古文 `vertical-lr` 列序与 `NNBS` 粘连。

use fl_engine::{
    case_map::transform_text_node,
    display_list::{DisplayItem, DisplayList, PositionedGlyph},
    dom::DomTree,
    glyph_metrics::{self, GlyphMetricsBackend},
    pipeline::{render_parsed_dom, render_parsed_frame, Axes},
    rasterize, render_html,
    style::{MatrixInjection, TextTransform},
    text::segment_graphemes,
    RenderOptions,
};
use fl_tree::{BoxNode, Cluster};
use rustybuzz::ttf_parser::GlyphId;
use std::path::{Path, PathBuf};

fn base_options(case_id: &str) -> RenderOptions {
    RenderOptions {
        case_id: case_id.to_owned(),
        viewport_width: 480.0,
        viewport_height: 640.0,
        device_pixel_ratio: 2.0,
        font_size_px: 16.0,
        line_height: "1.6".to_owned(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

#[test]
fn default_backend_is_exact_and_preserves_fractional_font_sizes() {
    assert_eq!(glyph_metrics::backend(), GlyphMetricsBackend::Exact);

    // 14px * 120% = 16.8px、14.375px（Blink 1/100 px 缓存会分别截断为 16.79px 与 14.37px），
    // Exact 默认后端必须保持精确 16.8px 与 14.375px 前进。
    for (css_decl, expected) in [
        ("font-size: 120%", 16.8_f64),
        ("font-size: 14.375px", 14.375),
    ] {
        let html = format!(
            r#"<!doctype html><style>
                @font-face {{ font-family: Probe; src: url("tests/corpus/assets/ahem.woff"); }}
                body {{ margin: 0; font-family: Probe; font-size: 14px; }}
                p {{ margin: 0; {css_decl}; }}
            </style><body><p>XX</p></body>"#
        );
        let out = render_html(
            &html,
            Path::new(env!("CARGO_MANIFEST_DIR")),
            &base_options("spec/exact-metrics.html"),
        )
        .unwrap();
        let glyphs: Vec<_> = out
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun {
                    font_size, glyphs, ..
                } => Some((*font_size, glyphs)),
                _ => None,
            })
            .collect();
        assert_eq!(glyphs.len(), 1);
        let (size, run) = glyphs[0];
        assert!((size - expected).abs() < 1e-12, "size={size}");
        assert!((run[0].x_advance - expected).abs() < 1e-12);
        assert!((run[1].x - expected).abs() < 1e-12);
    }
}

#[test]
fn emphasis_mark_uses_exact_half_em_without_integer_rounding() {
    // 17.5px 与 15px 正文下，着重号必须精确取 8.75px 与 7.5px（旧版 Blink 复刻会舍入为 9px 与 8px）。
    for (base_size, expected_mark_size) in [(17.5_f64, 8.75_f64), (15.0, 7.5), (25.0, 12.5)] {
        let html = format!(
            r#"<!doctype html><style>
                @font-face {{ font-family: Probe; src: url("tests/corpus/assets/ahem.woff"); }}
                body {{ margin: 0; font-family: Probe; font-size: {base_size}px; }}
                span {{ text-emphasis: 'x' #e03030; }}
            </style><body><span>A</span></body>"#
        );
        let out = render_html(
            &html,
            Path::new(env!("CARGO_MANIFEST_DIR")),
            &base_options("spec/emphasis-exact-half.html"),
        )
        .unwrap();
        let mark_sizes: Vec<f64> = out
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun {
                    font_size, color, ..
                } if *color == [224, 48, 48, 255] => Some(*font_size),
                _ => None,
            })
            .collect();
        assert_eq!(mark_sizes, vec![expected_mark_size]);
    }
}

#[test]
fn jlreq_ruby_overhang_allows_kana_but_forbids_adjacent_han_and_respects_none() {
    let fonts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !fonts_dir.join("files").exists() {
        return;
    }
    // 同一长注音 `<ruby>承<rt>うけたまわ</rt></ruby>`（基文 1 字 20px，注音 5 字 50px）：
    // 1. 后接平假名「る」：JLREQ §3.3.7 允许注音向假名探出，故「る」起点左移（紧靠更窄的占位）；
    // 2. 后接汉字「漢」：JLREQ §3.3.7 严禁注音探入汉字，故「漢」起点必须严格落在整根 ruby 柱（50px）之后；
    // 3. 显式 `ruby-overhang: none`：即使后接平假名「る」，也不得探出。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; text-autospace: no-autospace; }
            p { margin: 0; }
            rt { font-size: 50%; }
            .no-overhang ruby { ruby-overhang: none; }
        </style>
        <body>
            <p id="kana"><ruby>承<rt>うけたまわ</rt></ruby>る</p>
            <p id="han"><ruby>承<rt>うけたまわ</rt></ruby>漢</p>
            <p id="none" class="no-overhang"><ruby>承<rt>うけたまわ</rt></ruby>る</p>
        </body></html>"#;
    let mut opts = base_options("spec/jlreq-ruby-overhang.html");
    opts.font_size_px = 20.0;
    let dump = render_html(html, &fonts_dir, &opts).unwrap().layout_dump;
    let body = &dump.root.children[1];

    let kana_x = body.children[0].texts[0].clusters[0].rects[0].x;
    let han_ruby_right =
        body.children[1].children[0].rect.x + body.children[1].children[0].rect.width;
    let han_x = body.children[1].texts[0].clusters[0].rects[0].x;
    let none_ruby_right =
        body.children[2].children[0].rect.x + body.children[2].children[0].rect.width;
    let none_x = body.children[2].texts[0].clusters[0].rects[0].x;

    // 汉字禁止探出：han_x 严格等于整根 ruby 柱右缘；none 模式同理；假名允许探出半个注音字号（5px）。
    assert!(
        (han_x - han_ruby_right).abs() < 1e-6,
        "相邻汉字绝不能被注音侵入（预期 {han_ruby_right}，实得 {han_x}）"
    );
    assert!(
        (none_x - none_ruby_right).abs() < 1e-6,
        "ruby-overhang: none 应完全禁止探出（预期 {none_ruby_right}，实得 {none_x}）"
    );
    assert!(
        (han_x - kana_x - 5.0).abs() < 1e-6,
        "平假名应精确允许半个注音字宽（5px）探出：kana_x={kana_x}, han_x={han_x}"
    );
}

#[test]
fn default_typography_enables_cjk_autospace_and_text_spacing_none_opts_out() {
    let fonts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !fonts_dir.join("files").exists() {
        return;
    }
    // 验证第三方词典 / 卡片未写任何 `text-spacing` 声明时默认启用和欧自动空隙，
    // 而作者显式写 `text-spacing: none` 时完整退回无空隙且不挤压相邻标点。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 16px; }
            span { display: inline-block; }
            .opt-out { text-spacing: none; }
            .supports-probe { display: none; }
            @supports (text-spacing: none) and (text-spacing: trim-start no-autospace) {
                .supports-probe { display: inline-block; width: 10px; height: 10px; }
            }
        </style>
        <body>
            <span id="default">日本語ABC日本語</span>
            <span id="none" class="opt-out">日本語ABC日本語</span>
            <span id="trim-default">。」</span>
            <span id="trim-none" class="opt-out">。」</span>
            <div class="supports-probe"></div>
        </body></html>"#;
    let dump = render_html(
        html,
        &fonts_dir,
        &base_options("spec/default-text-spacing.html"),
    )
    .unwrap()
    .layout_dump;
    let body = &dump.root.children[1];
    let default_w = body.children[0].rect.width;
    let opt_out_w = body.children[1].rect.width;
    let trim_default_w = body.children[2].rect.width;
    let trim_none_w = body.children[3].rect.width;
    let probe_w = body.children[4].rect.width;

    // 归档度量仍验证原有八分字宽。出版模式按 §2.1.4 对两处边界分别加四分字宽。
    let legacy = glyph_metrics::with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(
            html,
            &fonts_dir,
            &base_options("spec/legacy-text-spacing.html"),
        )
        .unwrap()
        .layout_dump
    });
    let spans = &legacy.root.children[1].children;
    assert!((spans[0].rect.width - spans[1].rect.width - 4.0).abs() < 1e-6);
    assert!(
        (default_w - opt_out_w - 8.0).abs() < 1e-6,
        "默认应开启和欧间距：default_w={default_w}, opt_out_w={opt_out_w}"
    );
    // 默认挤压连续句号与闭括弧（1.5em = 24px），`text-spacing: none` 保持全宽（2em = 32px）。
    assert!(
        trim_default_w < trim_none_w,
        "默认应挤压连续约物而 text-spacing: none 关闭挤压：trim_default={trim_default_w}, trim_none={trim_none_w}"
    );
    assert_eq!(probe_w, 10.0, "@supports 应识别 text-spacing 简写");
}

#[test]
fn jlreq_normal_trims_wrapped_line_start_opening_brackets_by_default() {
    let fonts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    if !fonts_dir.join("files").exists() {
        return;
    }
    // 4 字宽（64px）容器内：「あいうえ」占满第 1 行，折行后第 2 行的「『かきく』」在默认 `normal` 下
    // 按 JLREQ §3.1.5 挤压折行行首开括弧『为半宽（8px），整行 0.5 + 3 + 0.5（行末挤压）= 4em 恰好单行放下；
    // 若显式设 `text-spacing-trim: space-all`，折行行首不挤压，第 2 行放不下必折成第 3 行。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 16px; line-height: 20px; }
            div { width: 64px; }
            .space-all { text-spacing-trim: space-all; }
        </style>
        <body>
            <div id="normal">あいうえ『かきく』</div>
            <div id="space-all" class="space-all">あいうえ『かきく』</div>
        </body></html>"#;
    let dump = render_html(
        html,
        &fonts_dir,
        &base_options("spec/jlreq-wrapped-line-start.html"),
    )
    .unwrap()
    .layout_dump;
    let body = &dump.root.children[1];
    let normal_h = body.children[0].rect.height;
    let space_all_h = body.children[1].rect.height;
    assert_eq!(
        normal_h, 40.0,
        "默认 normal 应挤压折行行首开括弧，共 2 行（40px），实得 {normal_h}"
    );
    assert_eq!(
        space_all_h, 60.0,
        "space-all 不挤压折行行首开括弧，应折为 3 行（60px），实得 {space_all_h}"
    );
}

fn conformance_fonts_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    dir.join("files").exists().then_some(dir)
}

fn glyphs_with_color(list: &DisplayList, target: [u8; 4]) -> Vec<PositionedGlyph> {
    let mut out = Vec::new();
    for item in &list.items {
        let DisplayItem::GlyphRun { color, glyphs, .. } = item else {
            continue;
        };
        if *color == target {
            out.extend(glyphs.iter().cloned());
        }
    }
    out
}

fn glyph_ids_with_color(list: &DisplayList, target: [u8; 4]) -> Vec<u16> {
    glyphs_with_color(list, target)
        .into_iter()
        .map(|g| g.glyph_id)
        .collect()
}

fn dedup_sorted_coords(mut values: Vec<f64>, tol: f64) -> Vec<f64> {
    values.sort_by(f64::total_cmp);
    let mut out: Vec<f64> = Vec::new();
    for v in values {
        if out.last().is_none_or(|&prev| (v - prev).abs() > tol) {
            out.push(v);
        }
    }
    out
}

fn paragraph_line_widths(node: &BoxNode) -> Vec<f64> {
    let mut rects = Vec::new();
    for run in &node.texts {
        for cluster in &run.clusters {
            for &r in &cluster.rects {
                if r.width > 0.0 {
                    rects.push(r);
                }
            }
        }
    }
    for child in &node.children {
        if matches!(child.tag.as_str(), "ruby" | "span") {
            for run in &child.texts {
                for cluster in &run.clusters {
                    for &r in &cluster.rects {
                        if r.width > 0.0 {
                            rects.push(r);
                        }
                    }
                }
            }
        }
    }
    rects.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut lines: Vec<(f64, f64)> = Vec::new();
    for r in rects {
        let right = r.x + r.width - node.rect.x;
        match lines.last_mut() {
            Some((line_y, max_right)) if (r.y - *line_y).abs() <= 2.0 => {
                if right > *max_right {
                    *max_right = right;
                }
            }
            _ => lines.push((r.y, right)),
        }
    }
    lines.into_iter().map(|(_, w)| w).collect()
}

fn non_last_variance_and_slack_sq(widths: &[f64], avail: f64) -> (f64, f64) {
    assert!(widths.len() >= 2, "至少需要两行才能统计非末行宽度分布");
    let body = &widths[..widths.len() - 1];
    let n = body.len() as f64;
    let mean = body.iter().sum::<f64>() / n;
    let variance = body
        .iter()
        .map(|&w| {
            let d = w - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    let slack_sq = body
        .iter()
        .map(|&w| {
            let s = (avail - w).max(0.0);
            s * s
        })
        .sum::<f64>();
    (variance, slack_sq)
}

fn hyphen_line_stats(node: &BoxNode) -> (usize, usize) {
    let mut line_ys = Vec::new();
    let mut hyphen_ys = Vec::new();
    for run in &node.texts {
        for cluster in &run.clusters {
            if cluster.text.trim().is_empty() {
                continue;
            }
            if let Some(own) = cluster.rects.last() {
                line_ys.push(own.y);
            }
            // 断字处生成的连字符矩形与断点前末字素簇落在同一行且宽度为正。
            for pair in cluster.rects.windows(2) {
                if (pair[0].y - pair[1].y).abs() < 1.0 && pair[1].width > 0.0 {
                    hyphen_ys.push(pair[0].y);
                }
            }
        }
    }
    let lines = dedup_sorted_coords(line_ys, 1.0);
    let hyphen_lines = dedup_sorted_coords(hyphen_ys, 1.0);
    let mut total = 0usize;
    let mut cur_run = 0usize;
    let mut max_run = 0usize;
    for y in lines {
        if hyphen_lines.iter().any(|&hy| (hy - y).abs() < 1.0) {
            total += 1;
            cur_run += 1;
            max_run = max_run.max(cur_run);
        } else {
            cur_run = 0;
        }
    }
    (total, max_run)
}

fn split_clusters_by_space(clusters: &[Cluster]) -> Vec<&[Cluster]> {
    clusters
        .split(|c| c.text == " ")
        .filter(|word| !word.is_empty())
        .collect()
}

// ---------------------------------------------------------------------------
// Tier A：日语（JLREQ）、简繁中文（CLREQ）与出版级灰阶渲染
// ---------------------------------------------------------------------------

#[test]
fn publication_srgb_rasterizer_produces_pure_neutral_grayscale_without_color_fringing() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // 白底纯黑文字在出版级默认后端（Platform::Publication）下必须走纯 A8 线性光灰阶抗锯齿，
    // 禁用横向 RGB565 LCD 次像素蒙版，确保全图每个像素零彩边（r == g == b）。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body {
                margin: 0;
                padding: 8px;
                background: #ffffff;
                color: #000000;
                font-family: var(--fl-font-japanese);
                font-size: 24px;
                line-height: 1.2;
            }
            p { margin: 0; }
        </style>
        <body><p>Aa日本語Gg</p></body></html>"#;
    let mut opts = base_options("spec/publication-grayscale.html");
    opts.viewport_width = 180.0;
    opts.viewport_height = 64.0;
    opts.device_pixel_ratio = 1.0;
    opts.font_size_px = 24.0;

    let parsed = DomTree::parse_document(html);
    let (_out, fonts, frame) =
        render_parsed_frame(parsed, &fonts_dir, &opts, &Axes::default()).unwrap();
    let pixmap = rasterize(&frame, &fonts).unwrap();

    let mut gray_aa_pixels = 0usize;
    let mut dark_ink_pixels = 0usize;
    let mut white_bg_pixels = 0usize;
    for px in pixmap.data().chunks_exact(4) {
        let [r, g, b, a] = [px[0], px[1], px[2], px[3]];
        assert_eq!(a, 255, "白底不透明画布像素 alpha 应为 255");
        assert!(
            r == g && g == b,
            "出版级灰阶光栅器严禁出现彩边污染：RGB=({r}, {g}, {b})"
        );
        if r == 255 {
            white_bg_pixels += 1;
        } else if r > 0 {
            gray_aa_pixels += 1;
            if r < 64 {
                dark_ink_pixels += 1;
            }
        } else {
            dark_ink_pixels += 1;
        }
    }
    assert!(
        gray_aa_pixels > 0,
        "应存在半透明边缘抗锯齿灰阶像素（0 < r < 255）"
    );
    assert!(dark_ink_pixels > 0, "画布上应成功绘制深色字形墨迹");
    assert!(white_bg_pixels > 0, "画布上应存在纯白背景像素");
}

#[test]
fn default_lang_on_dom_activates_opentype_locl_cjk_glyph_variants() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // 验证无 `lang` 属性的文档经 `DomTree::set_default_lang` 可分别激活：
    // 1. 日语 `ja`：驱动 NotoSansJP `hani/JAN ` 的 `locl` 字形替换（与显式 `lang="ja"` 完全一致）；
    // 2. 简中 `zh-Hans`：驱动 NotoSansSC `hani/ZHS ` 的 `locl` 字形替换及中文条件标点 `text-autospace`；
    // 3. 显式 `<p lang="ja">` / `<span lang="ja">` 绝不被文档级 `default_lang` 覆盖。
    let html = r#"<!doctype html><html><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-size: 20px; text-spacing-trim: space-all; }
            p { margin: 0; }
            .jp-auto { font-family: "FL Noto Sans JP"; color: #101010; }
            .jp-explicit { font-family: "FL Noto Sans JP"; color: #202020; }
            .sc-auto { font-family: "FL Noto Sans SC"; color: #303030; }
            .as-probe { display: inline-block; font-family: "FL Noto Sans JP"; }
        </style>
        <body>
            <p class="jp-auto">漢“字”—</p>
            <p class="jp-explicit" lang="ja">漢“字”—</p>
            <p class="sc-auto">漢—字</p>
            <span class="as-probe">漢字!</span>
            <span class="as-probe" lang="ja">漢字!</span>
        </body></html>"#;
    let mut opts = base_options("spec/default-lang-locl.html");
    opts.font_size_px = 20.0;

    let run = |default_lang: Option<&str>| {
        let mut parsed = DomTree::parse_document(html);
        parsed.dom.set_default_lang(default_lang);
        let (out, _fonts) = render_parsed_dom(parsed, &fonts_dir, &opts, &Axes::default()).unwrap();
        let body = &out.layout_dump.root.children[1];
        (
            glyph_ids_with_color(&out.display_list, [0x10, 0x10, 0x10, 0xff]),
            glyph_ids_with_color(&out.display_list, [0x20, 0x20, 0x20, 0xff]),
            glyph_ids_with_color(&out.display_list, [0x30, 0x30, 0x30, 0xff]),
            body.children[3].rect.width,
            body.children[4].rect.width,
        )
    };

    let (jp_auto_none, jp_explicit_none, sc_auto_none, _as_auto_none, as_ja_none) = run(None);
    let (jp_auto_ja, jp_explicit_ja, _sc_auto_ja, as_auto_ja, as_ja_ja) = run(Some("ja"));
    let (_jp_auto_zh, jp_explicit_zh, sc_auto_zh, as_auto_zh, as_ja_zh) = run(Some("zh-Hans"));

    assert_eq!(jp_auto_none.len(), 5);
    assert_eq!(sc_auto_none.len(), 3);
    assert_ne!(
        jp_auto_none, jp_explicit_none,
        "无默认语种时未标 lang 元素应走 DFLT，而显式 lang=ja 激活 JAN locl"
    );
    assert_eq!(
        jp_auto_ja, jp_explicit_ja,
        "set_default_lang(Some(\"ja\")) 应激活与显式 lang=ja 完全一致的 JAN locl 字形"
    );
    assert_ne!(
        jp_auto_ja, jp_auto_none,
        "启用默认语种 ja 后应相对 DFLT 产生真实 locl 字形替换"
    );
    assert_ne!(
        sc_auto_zh, sc_auto_none,
        "set_default_lang(Some(\"zh-Hans\")) 应激活 NotoSansSC 的 ZHS locl 字形替换"
    );
    assert_eq!(
        jp_explicit_zh, jp_explicit_none,
        "显式 lang=ja 元素绝不能被文档级 default_lang=zh-Hans 覆盖"
    );
    assert!(
        (as_auto_ja - as_ja_ja).abs() < 1e-6,
        "default_lang=ja 下「漢字!」不插入中文条件标点自动空隙：auto={as_auto_ja}, ja={as_ja_ja}"
    );
    assert!(
        as_auto_zh - as_ja_zh > 2.0,
        "default_lang=zh-Hans 应启用中文条件标点自动空隙（约 2.5px）：zh={as_auto_zh}, ja={as_ja_zh}"
    );
    assert!(
        (as_ja_zh - as_ja_none).abs() < 1e-6,
        "显式 lang=ja 的自动空隙规则不得受 default_lang=zh-Hans 干扰"
    );
}

#[test]
fn jlreq_line_grid_and_line_snap_lock_baseline_rhythm_across_ruby_lines() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // JLREQ §3.3.3：行网格（line-grid: create; line-snap: baseline）在 20px 正文 + 36px 行步长下，
    // 标准 50% `<ruby>` 完全落入行间留白，四行正文的基线间距必须精确相等且等于 36.0px，消灭行間ムラ。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; }
            p { margin: 0; line-height: 36px; line-grid: create; line-snap: baseline; }
            rt { font-size: 50%; }
        </style>
        <body><p>一行目の本文<br>二行目<ruby>日本語<rt>にほんご</rt></ruby>本文<br>三行目の本文<br>四行目の本文</p></body></html>"#;
    let mut opts = base_options("spec/jlreq-line-grid.html");
    opts.font_size_px = 20.0;
    let out = render_html(html, &fonts_dir, &opts).unwrap();

    let mut body_baselines = Vec::new();
    let mut has_rt_run = false;
    for item in &out.display_list.items {
        if let DisplayItem::GlyphRun {
            font_size,
            baseline_y,
            ..
        } = item
        {
            if (*font_size - 20.0).abs() < 1e-6 {
                body_baselines.push(*baseline_y);
            } else if (*font_size - 10.0).abs() < 1e-6 {
                has_rt_run = true;
            }
        }
    }
    let baselines = dedup_sorted_coords(body_baselines, 1e-3);
    assert!(has_rt_run, "第 2 行应包含 10px 的 <rt> 注音字形");
    assert_eq!(
        baselines.len(),
        4,
        "4 行正文应产出 4 条基线，实得 {baselines:?}"
    );
    for (idx, pair) in baselines.windows(2).enumerate() {
        let step = pair[1] - pair[0];
        assert!(
            (step - 36.0).abs() < 1e-6,
            "第 {idx} 与第 {} 行基线间距必须精确锁定为 36.0px，实得 {step}（{baselines:?}）",
            idx + 1
        );
    }
}

#[test]
fn jlreq_hanging_punctuation_first_allow_end_and_last_align_optical_frame() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // JLREQ §3.8.2 & CSS Text 4 §9.2：
    // 1. `first`：段首开括弧悬挂于左侧留白，正文首字精确贴齐版心左缘（30px）；
    // 2. `allow-end`：4 字宽（80px）放「あいうえ。」，不悬挂时折 2 行，开启后单行放下且句点悬挂于 80px 右外侧；
    // 3. `last`：右对齐段末闭括弧悬挂于版心右外侧，正文末字精确贴齐 100px 右缘。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; line-height: 24px; }
            div { margin: 0; }
            #first { padding-left: 30px; hanging-punctuation: first; }
            #end-none { width: 80px; hanging-punctuation: none; }
            #end-allow { width: 80px; hanging-punctuation: allow-end; }
            #last { width: 100px; padding-right: 30px; text-align: right; hanging-punctuation: last; }
        </style>
        <body>
            <div id="first">「あいう</div>
            <div id="end-none">あいうえ。</div>
            <div id="end-allow">あいうえ。</div>
            <div id="last">あいう」</div>
        </body></html>"#;
    let mut opts = base_options("spec/jlreq-hanging-punctuation.html");
    opts.font_size_px = 20.0;
    let dump = render_html(html, &fonts_dir, &opts).unwrap().layout_dump;
    let body = &dump.root.children[1];

    // 1. 段首悬挂 `first`
    let first_clusters = &body.children[0].texts[0].clusters;
    let open_rect = first_clusters[0].rects[0];
    let body_start_rect = first_clusters[1].rects[0];
    assert!(
        open_rect.x < 30.0,
        "hanging-punctuation: first 下段首「应探入左侧留白：x={}",
        open_rect.x
    );
    assert!(
        (body_start_rect.x - 30.0).abs() < 1e-6,
        "段首正文「あ」应精确对齐版心左缘 30.0px，实得 {}",
        body_start_rect.x
    );

    // 2. 行末句点悬挂 `allow-end`
    let end_none = &body.children[1];
    let end_allow = &body.children[2];
    assert!(
        (end_none.rect.height - 48.0).abs() < 1e-6,
        "未开启悬挂时「あいうえ。」在 80px 容器内应折为 2 行（48px），实得 {}",
        end_none.rect.height
    );
    assert!(
        (end_allow.rect.height - 24.0).abs() < 1e-6,
        "开启 allow-end 后「あいうえ。」应单行放下（24px），实得 {}",
        end_allow.rect.height
    );
    let allow_clusters = &end_allow.texts[0].clusters;
    let stop_rect = allow_clusters[4].rects[0];
    assert!(
        (stop_rect.y - allow_clusters[0].rects[0].y).abs() < 1e-6,
        "悬挂句点应与正文保持在同一行"
    );
    assert!(
        stop_rect.x >= 80.0 - 1e-6 && stop_rect.x + stop_rect.width > 80.0,
        "行末句点应悬挂在 80px 版心右缘之外：{stop_rect:?}"
    );

    // 3. 段末闭括弧悬挂 `last`
    let last_clusters = &body.children[3].texts[0].clusters;
    let last_body_rect = last_clusters[2].rects[0];
    let close_rect = last_clusters[3].rects[0];
    assert!(
        ((last_body_rect.x + last_body_rect.width) - 100.0).abs() < 1e-6,
        "段末正文「う」右缘应精确对齐 100.0px，实得 {}",
        last_body_rect.x + last_body_rect.width
    );
    assert!(
        close_rect.x >= 100.0 - 1e-6 && close_rect.x + close_rect.width > 100.0,
        "段末闭括弧」应悬挂在 100px 版心右缘之外：{close_rect:?}"
    );
}

#[test]
fn jlreq_priority_justification_protects_inseparable_two_em_dash_and_ellipsis() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // JLREQ §3.8 & `cl-08`：两端对齐行中，假名/汉字与中点按优先级权重正向扩展撑满 280px，
    // 但破折号对 `——`（U+2014×2）与省略号对 `……`（U+2026×2）内部严守零撕裂。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; text-spacing-trim: space-all; }
            p { margin: 0; width: 280px; }
            #start { text-align: start; color: #101010; }
            #justify { text-align: justify; text-align-last: justify; color: #202020; }
        </style>
        <body>
            <p id="start">あ漢——い・字……う</p>
            <p id="justify">あ漢——い・字……う</p>
        </body></html>"#;
    let mut opts = base_options("spec/jlreq-justify-cl08.html");
    opts.font_size_px = 20.0;
    let out = render_html(html, &fonts_dir, &opts).unwrap();
    let body = &out.layout_dump.root.children[1];
    let start_c = &body.children[0].texts[0].clusters;
    let just_c = &body.children[1].texts[0].clusters;
    assert_eq!(start_c.len(), 10);
    assert_eq!(just_c.len(), 10);

    let start_g = glyphs_with_color(&out.display_list, [0x10, 0x10, 0x10, 0xff]);
    let just_g = glyphs_with_color(&out.display_list, [0x20, 0x20, 0x20, 0xff]);
    // NotoSansJP 可通过 GSUB 将连续两个 U+2014 合字为单枚二倍破折号字形（9 枚字形）或保留 10 枚字形，
    // 两种情况下两端对齐前后的字形数量必须完全一致。
    assert_eq!(start_g.len(), just_g.len());
    assert!(matches!(start_g.len(), 9 | 10), "len={}", start_g.len());

    let start_right = start_c[9].rects[0].x + start_c[9].rects[0].width;
    let just_right = just_c[9].rects[0].x + just_c[9].rects[0].width;
    assert!(
        (just_right - 280.0).abs() < 1.0 && just_right - start_right > 60.0,
        "两端对齐行应正向扩展至 280px：start_right={start_right}, just_right={just_right}"
    );

    // 假名/汉字间正向扩展，且中点外侧优先级权重（1.5）高于普通假名/汉字字间（1.0）。
    let kana_han_extra = (just_c[1].rects[0].x - just_c[0].rects[0].x)
        - (start_c[1].rects[0].x - start_c[0].rects[0].x);
    let middle_dot_extra = (just_c[6].rects[0].x - just_c[5].rects[0].x)
        - (start_c[6].rects[0].x - start_c[5].rects[0].x);
    assert!(
        kana_han_extra > 5.0,
        "假名与汉字字间应获得正向扩展：kana_han_extra={kana_han_extra}"
    );
    assert!(
        middle_dot_extra > kana_han_extra * 1.35,
        "中点边界扩展应高于普通假名/汉字字间：middle_dot={middle_dot_extra}, kana_han={kana_han_extra}"
    );

    // 破折号对 `——`（簇索引 2, 3）与省略号对 `……`（簇索引 7, 8）严守 cl-08 零撕裂。
    for (label, i) in [("破折号对 ——", 2usize), ("省略号对 ……", 7usize)] {
        let start_span =
            (start_c[i + 1].rects[0].x + start_c[i + 1].rects[0].width) - start_c[i].rects[0].x;
        let just_span =
            (just_c[i + 1].rects[0].x + just_c[i + 1].rects[0].width) - just_c[i].rects[0].x;
        assert!(
            (just_span - start_span).abs() <= 1.0 / 32.0,
            "{label} 总跨度不得被两端对齐撕裂：start={start_span}, justify={just_span}"
        );
        let c0 = just_c[i].rects[0];
        let c1 = just_c[i + 1].rects[0];
        assert!(
            (c1.x - (c0.x + c0.width)).abs() <= 1.0 / 32.0,
            "{label} 两簇必须严密紧贴：c0={c0:?}, c1={c1:?}"
        );
    }
    // 省略号对在字体中为两枚独立字形（末尾倒数第 3、第 2 枚字形），其字形步进在两端对齐前后严格恒等。
    let ell_idx = start_g.len() - 3;
    let start_ell_step = start_g[ell_idx + 1].x - start_g[ell_idx].x;
    let just_ell_step = just_g[ell_idx + 1].x - just_g[ell_idx].x;
    assert!(
        (just_ell_step - start_ell_step).abs() < 1e-6,
        "省略号对字形步进不得被两端对齐撕裂：start={start_ell_step}, justify={just_ell_step}"
    );
}

#[test]
fn jlreq_jukugo_ruby_shares_sibling_overhang_and_rtc_places_double_sided_annotations() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // 1. JLREQ §3.3.6 熟语注音：同一 `<ruby>` 内「経」（3 假名 30px）借用兄弟「華」（1 假名 10px）
    //    的 5px 富余基文空间，总宽 65px 显著紧凑于拆开写的三个独立 `<ruby>` 或 `ruby-overhang: none`（70px）；
    // 2. CSS Ruby `<rtc>` 双侧注音：主 `<rt>` 置于基文上方、`<rtc>` 置于基文下方，上下双轨互不重叠。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; }
            p { margin: 0; }
            .box { display: inline-block; }
            .no-overhang ruby { ruby-overhang: none; }
            .double ruby { color: #101010; }
            .double rt { color: #0050c0; }
            .double rtc { color: #008040; }
        </style>
        <body>
            <div class="box"><ruby>法<rt>ほう</rt>華<rt>け</rt>経<rt>きょう</rt></ruby></div>
            <div class="box"><ruby>法<rt>ほう</rt></ruby><ruby>華<rt>け</rt></ruby><ruby>経<rt>きょう</rt></ruby></div>
            <div class="box no-overhang"><ruby>法<rt>ほう</rt>華<rt>け</rt>経<rt>きょう</rt></ruby></div>
            <p class="double"><ruby>漢<rt>かん</rt>字<rt>じ</rt><rtc>Kanji</rtc></ruby></p>
        </body></html>"#;
    let mut opts = base_options("spec/jlreq-jukugo-and-rtc.html");
    opts.font_size_px = 20.0;
    let out = render_html(html, &fonts_dir, &opts).unwrap();
    let body = &out.layout_dump.root.children[1];

    let jukugo_w = body.children[0].rect.width;
    let split_w = body.children[1].rect.width;
    let none_w = body.children[2].rect.width;
    assert!(
        (split_w - jukugo_w - 5.0).abs() < 1e-6,
        "熟语注音应借用相邻兄弟「華」5px 富余空间：jukugo_w={jukugo_w}, split_w={split_w}"
    );
    assert!(
        (none_w - split_w).abs() < 1e-6,
        "ruby-overhang: none 应关闭熟语兄弟探出：none_w={none_w}, split_w={split_w}"
    );

    let double_ruby = &body.children[3].children[0];
    let base_rect = double_ruby.rect;
    let rt_nodes: Vec<&BoxNode> = double_ruby
        .children
        .iter()
        .filter(|c| c.tag == "rt")
        .collect();
    let rtc_node = double_ruby
        .children
        .iter()
        .find(|c| c.tag == "rtc")
        .expect("应存在 <rtc> 副注音盒");
    assert_eq!(rt_nodes.len(), 2, "应存在 2 个主 <rt> 注音盒");
    for rt in &rt_nodes {
        assert!(
            rt.rect.y < base_rect.y - 5.0,
            "<rt> 盒应位于基文上方：rt={:?}, base={base_rect:?}",
            rt.rect
        );
        assert!(
            rt.rect.y + rt.rect.height <= rtc_node.rect.y + 1e-6,
            "上轨 <rt> 与下轨 <rtc> 严禁重叠：rt={:?}, rtc={:?}",
            rt.rect,
            rtc_node.rect
        );
    }
    assert!(
        rtc_node.rect.y > base_rect.y + 5.0
            && rtc_node.rect.y + rtc_node.rect.height > base_rect.y + base_rect.height + 5.0,
        "<rtc> 盒应位于基文下方：rtc={:?}, base={base_rect:?}",
        rtc_node.rect
    );

    let baseline_of = |target: [u8; 4]| -> f64 {
        out.display_list
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItem::GlyphRun {
                    color, baseline_y, ..
                } if *color == target => Some(*baseline_y),
                _ => None,
            })
            .expect("应找到对应轨道的字形基线")
    };
    let base_bl = baseline_of([0x10, 0x10, 0x10, 0xff]);
    let rt_bl = baseline_of([0x00, 0x50, 0xc0, 0xff]);
    let rtc_bl = baseline_of([0x00, 0x80, 0x40, 0xff]);
    assert!(
        rt_bl <= base_bl - 18.0,
        "主 <rt> 基线应紧贴基文 em 盒上方外侧：rt_bl={rt_bl}, base_bl={base_bl}"
    );
    assert!(
        rtc_bl >= base_bl + 10.0,
        "副 <rtc> 基线应紧贴基文 em 盒下方外侧：rtc_bl={rtc_bl}, base_bl={base_bl}"
    );
}

#[test]
fn jlreq_emphasis_and_ruby_on_same_side_stack_without_ink_collision() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // JLREQ §3.3.8：同侧同时存在着重号与 `<ruby>` 注音时，着重号必须自动外推到 `<rt>` 外侧，禁止重叠。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; }
            p { margin: 0; }
            rt { font-size: 50%; }
        </style>
        <body><p><ruby style="text-emphasis: filled circle #d02020">強調<rt>きょうちょう</rt></ruby></p></body></html>"#;
    let mut opts = base_options("spec/jlreq-emphasis-ruby-stack.html");
    opts.font_size_px = 20.0;
    let out = render_html(html, &fonts_dir, &opts).unwrap();

    let red = [208, 32, 32, 255];
    let mut base_ys = Vec::new();
    let mut rt_ys = Vec::new();
    let mut emphasis_ys = Vec::new();
    for item in &out.display_list.items {
        if let DisplayItem::GlyphRun {
            font_size,
            color,
            baseline_y,
            ..
        } = item
        {
            if (*font_size - 20.0).abs() < 1e-6 {
                base_ys.push(*baseline_y);
            } else if (*font_size - 10.0).abs() < 1e-6 {
                if *color == red {
                    emphasis_ys.push(*baseline_y);
                } else {
                    rt_ys.push(*baseline_y);
                }
            }
        }
    }
    assert!(!base_ys.is_empty(), "应绘制 20px 正文基文字形");
    assert!(!rt_ys.is_empty(), "应绘制 10px <rt> 注音字形");
    assert_eq!(
        emphasis_ys.len(),
        2,
        "「強調」两字应各绘制 1 个红色 10px 着重号，实得 {emphasis_ys:?}"
    );
    let base_y = base_ys[0];
    let rt_y = rt_ys[0];
    assert!(
        rt_y <= base_y - 15.0,
        "<rt> 应位于基文上方：rt_y={rt_y}, base_y={base_y}"
    );
    for &em_y in &emphasis_ys {
        assert!(
            em_y <= rt_y - 8.0,
            "红色着重号必须严格外推到 <rt> 上方外侧防墨迹碰撞：emphasis_y={em_y}, rt_y={rt_y}"
        );
    }
}

#[test]
fn knuth_plass_optimal_paragraph_breaking_supports_ruby_and_beats_greedy_variance() {
    // 构造 7 行含 3 处 `<ruby>` 词与长短词交替的段落（Ahem 16px，容器宽 272px = 17em）：
    // 贪心 `stable` 在每轮强塞 6+1+6+1+3=17em 后把 12em 长词孤立到下一行（余白 80px），
    // 而 `Exact` 下含 `<ruby>` 段落走通 Knuth-Plass 最优打分（`pretty` 与默认 `justify`），
    // 将 `<ruby>` 词下移与长词成行（13em / 16em），显著降低非末行行宽方差与余白平方和。
    let text = "aaaaaa bbbbbb <ruby>ccc<rt>ccc</rt></ruby> dddddddddddd \
        eeeeee ffffff <ruby>ggg<rt>ggg</rt></ruby> hhhhhhhhhhhh \
        iiiiii jjjjjj <ruby>kkk<rt>kkk</rt></ruby> llllllllllll \
        mmmmmm nnnnnn";
    let html = format!(
        r#"<!doctype html><style>
            @font-face {{ font-family: Probe; src: url("tests/corpus/assets/ahem.woff"); }}
            body {{ margin: 0; font-family: Probe; font-size: 16px; line-height: 24px; }}
            p {{ margin: 0 0 16px 0; width: 272px; }}
            #start-pretty {{ text-align: start; text-wrap-style: pretty; }}
            #start-stable {{ text-align: start; text-wrap-style: stable; }}
            #justify-auto {{ text-align: justify; }}
            #justify-stable {{ text-align: justify; text-wrap-style: stable; }}
        </style>
        <body>
            <p id="start-pretty">{text}</p>
            <p id="start-stable">{text}</p>
            <p id="justify-auto">{text}</p>
            <p id="justify-stable">{text}</p>
        </body>"#
    );
    let dump = render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &base_options("spec/knuth-plass-ruby.html"),
    )
    .unwrap()
    .layout_dump;
    let body = &dump.root.children[1];

    let start_pretty = paragraph_line_widths(&body.children[0]);
    let start_stable = paragraph_line_widths(&body.children[1]);
    let justify_auto = paragraph_line_widths(&body.children[2]);
    let justify_stable = paragraph_line_widths(&body.children[3]);

    assert_eq!(start_pretty.len(), 7, "start-pretty={start_pretty:?}");
    assert_eq!(start_stable.len(), 7, "start-stable={start_stable:?}");
    assert_eq!(justify_auto.len(), 7, "justify-auto={justify_auto:?}");
    assert_eq!(justify_stable.len(), 7, "justify-stable={justify_stable:?}");

    let (pretty_var, pretty_slack_sq) = non_last_variance_and_slack_sq(&start_pretty, 272.0);
    let (stable_var, stable_slack_sq) = non_last_variance_and_slack_sq(&start_stable, 272.0);
    assert!(
        pretty_var < stable_var && pretty_slack_sq < stable_slack_sq,
        "含 <ruby> 段落的 pretty 最优断行应严格优于贪心 stable：pretty=({pretty_var}, {pretty_slack_sq}, {start_pretty:?}) vs stable=({stable_var}, {stable_slack_sq}, {start_stable:?})"
    );

    let (just_auto_var, just_auto_slack_sq) = non_last_variance_and_slack_sq(&justify_auto, 272.0);
    let (just_stable_var, just_stable_slack_sq) =
        non_last_variance_and_slack_sq(&justify_stable, 272.0);
    assert!(
        just_auto_var < just_stable_var && just_auto_slack_sq < just_stable_slack_sq,
        "默认 justify 对含 <ruby> 段落应自动启用最优断行并优于 stable：auto=({just_auto_var}, {just_auto_slack_sq}, {justify_auto:?}) vs stable=({just_stable_var}, {just_stable_slack_sq}, {justify_stable:?})"
    );
    let min_auto = justify_auto[..6]
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let min_stable = justify_stable[..6]
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    assert!(
        min_auto > min_stable + 40.0,
        "最优断行应消除贪心产生的孤立松散行：min_auto={min_auto}, min_stable={min_stable}"
    );
}

#[test]
fn clreq_taiwan_vertical_bopomofo_places_side_tone_column_and_top_neutral_dot() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // CLREQ §3.4：台湾直排国语注音符号专列：
    // 1. 三拼「ㄓㄨㄤ」紧凑排布在单字「莊」1em（24px）高度内，绝不撑开汉字字距；
    // 2. 上声「ˇ」位于注音主列「ㄗ」右侧声调副列；
    // 3. 轻声点「˙」位于首个注音字母「ㄉ」正上方，不落入右侧副列。
    let html = r#"<!doctype html><html lang="zh-TW"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-han-traditional); font-size: 24px; }
            div { writing-mode: vertical-rl; height: 240px; }
        </style>
        <body><div lang="zh-TW"><ruby>莊<rt>ㄓㄨㄤ</rt>子<rt>ㄗˇ</rt>的<rt>˙ㄉㄜ</rt></ruby></div></body></html>"#;
    let mut opts = base_options("spec/clreq-vertical-bopomofo.html");
    opts.font_size_px = 24.0;
    let dump = render_html(html, &fonts_dir, &opts).unwrap().layout_dump;
    let ruby = &dump.root.children[1].children[0].children[0];

    let zhuang_rect = ruby.texts[0].clusters[0].rects[0];
    let zi_rect = ruby.texts[1].clusters[0].rects[0];
    let pitch = zi_rect.y - zhuang_rect.y;
    assert!(
        pitch > 20.0 && pitch <= 25.0,
        "三拼注音 ㄓㄨㄤ 必须紧凑落在单字 24px 高度内，不得撑开「莊」与「子」间距：pitch={pitch}"
    );

    let rt_zhuang = &ruby.children[0].texts[0].clusters;
    assert_eq!(rt_zhuang.len(), 3);
    for c in rt_zhuang {
        let r = c.rects[0];
        assert!(
            r.y >= zhuang_rect.y - 1.0 && r.y + r.height <= zhuang_rect.y + 24.0 + 1.0,
            "三拼注音字母 {:?} 越出单字「莊」纵向范围：r={r:?}, base={zhuang_rect:?}",
            c.text
        );
    }

    let rt_zi = &ruby.children[1].texts[0].clusters;
    let phonetic_rect = rt_zi[0].rects[0];
    let tone_rect = rt_zi[1].rects[0];
    assert!(
        tone_rect.x > phonetic_rect.x,
        "上声「ˇ」应落在注音主列「ㄗ」右侧声调副列：tone={tone_rect:?}, phonetic={phonetic_rect:?}"
    );

    let rt_de = &ruby.children[2].texts[0].clusters;
    let dot_rect = rt_de[0].rects[0];
    let de_rect = rt_de[1].rects[0];
    assert!(
        dot_rect.y < de_rect.y,
        "轻声点「˙」应位于首注音字母「ㄉ」正上方：dot={dot_rect:?}, de={de_rect:?}"
    );
    assert!(
        (dot_rect.x - de_rect.x).abs() < 1e-6,
        "轻声点「˙」应与注音主列「ㄉ」同列居中，不得落入右侧副列：dot={dot_rect:?}, de={de_rect:?}"
    );
}

// ---------------------------------------------------------------------------
// Tier B：西文微排版（连字符梯级限制、希腊语大写）、韩语（KLREQ）、阿拉伯语（ALREQ）
// ---------------------------------------------------------------------------

#[test]
fn western_hyphenate_limit_lines_prevents_ladders_and_greek_uppercase_preserves_dialytika() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // 1. CSS Text 4 §6.3 `hyphenate-limit-lines`：窄列多音节英文段落中，
    //    `no-limit` 会出现连续多行连字符阶梯；`0` 完全禁用断字；`1` 将连续断字行数严控在 <= 1。
    let prose = "internationalization characterization representation \
        communication classification documentation generalization";
    let hyphen_html = format!(
        r#"<!doctype html><html lang="en"><link rel="stylesheet" href="fonts.css">
        <style>
            body {{ margin: 0; font-family: var(--fl-font-latin); font-size: 16px; line-height: 20px; }}
            div {{ width: 115px; hyphens: auto; text-wrap-style: stable; }}
            .no-limit {{ hyphenate-limit-lines: no-limit; }}
            .limit-zero {{ hyphenate-limit-lines: 0; }}
            .limit-one {{ hyphenate-limit-lines: 1; }}
            .limit-one-pretty {{ hyphenate-limit-lines: 1; text-wrap-style: pretty; }}
        </style>
        <body>
            <div class="no-limit">{prose}</div>
            <div class="limit-zero">{prose}</div>
            <div class="limit-one">{prose}</div>
            <div class="limit-one-pretty">{prose}</div>
        </body></html>"#
    );
    let dump = render_html(
        &hyphen_html,
        &fonts_dir,
        &base_options("spec/western-hyphen-limit-lines.html"),
    )
    .unwrap()
    .layout_dump;
    let body = &dump.root.children[1];

    let (total_no_limit, max_no_limit) = hyphen_line_stats(&body.children[0]);
    let (total_zero, max_zero) = hyphen_line_stats(&body.children[1]);
    let (total_one, max_one) = hyphen_line_stats(&body.children[2]);
    let (_total_one_pretty, max_one_pretty) = hyphen_line_stats(&body.children[3]);

    assert!(
        total_no_limit >= 2 && max_no_limit >= 2,
        "对照组 no-limit 应触发连续连字符阶梯：total={total_no_limit}, max_run={max_no_limit}"
    );
    assert_eq!(
        (total_zero, max_zero),
        (0, 0),
        "hyphenate-limit-lines: 0 必须使全段连字符断行数为 0"
    );
    assert!(
        total_one >= 1 && max_one <= 1,
        "hyphenate-limit-lines: 1 应保留非连续断字且绝不出现连续两行连字符：total={total_one}, max_run={max_one}"
    );
    assert!(
        max_one_pretty <= 1,
        "pretty 最优断行下 hyphenate-limit-lines: 1 同样严禁连字符阶梯：max_run={max_one_pretty}"
    );

    // 2. 希腊语 `lang="el"` + `text-transform: uppercase`：去除重音 tonos 并为二合元音补足分音符。
    let mapped = transform_text_node(
        &segment_graphemes("καλημέρα μαΐου άυλος"),
        TextTransform::Uppercase,
        Some("el"),
    )
    .concat();
    assert_eq!(mapped, "ΚΑΛΗΜΕΡΑ ΜΑΪΟΥ ΑΫΛΟΣ");

    let greek_html = r#"<!doctype html><html><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-greek); font-size: 20px; }
            p { margin: 0; }
            #el-upper { text-transform: uppercase; color: #102030; }
            #el-literal { color: #302010; }
            #en-upper { text-transform: uppercase; color: #203010; }
        </style>
        <body>
            <p><span id="el-upper" lang="el">καλημέρα μαΐου άυλος</span></p>
            <p><span id="el-literal" lang="el">ΚΑΛΗΜΕΡΑ ΜΑΪΟΥ ΑΫΛΟΣ</span></p>
            <p><span id="en-upper" lang="en">καλημέρα μαΐου άυλος</span></p>
        </body></html>"#;
    let greek_out = render_html(
        greek_html,
        &fonts_dir,
        &base_options("spec/greek-uppercase-dialytika.html"),
    )
    .unwrap();
    let el_upper = glyph_ids_with_color(&greek_out.display_list, [0x10, 0x20, 0x30, 0xff]);
    let el_literal = glyph_ids_with_color(&greek_out.display_list, [0x30, 0x20, 0x10, 0xff]);
    let en_upper = glyph_ids_with_color(&greek_out.display_list, [0x20, 0x30, 0x10, 0xff]);
    assert!(!el_upper.is_empty());
    assert_eq!(
        el_upper, el_literal,
        "lang=el 大写整形字形序列必须与「ΚΑΛΗΜΕΡΑ ΜΑΪΟΥ ΑΫΛΟΣ」逐字一致"
    );
    assert_ne!(
        el_upper, en_upper,
        "lang=el 与通用 lang=en 的希腊语大写字形结果必须区分（去除重音并保留/补足分音符）"
    );
}

#[test]
fn klreq_korean_keep_all_wraps_at_eojeol_boundaries_with_attached_particles() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // KLREQ：`word-break: keep-all` 按语节（어절）边界折行，助词与句尾句号 `.` 紧贴词干不撕裂。
    let html = r#"<!doctype html><html lang="ko"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-hangul); font-size: 16px; line-height: 22px; }
            div { width: 110px; word-break: keep-all; }
        </style>
        <body><div lang="ko">한국어은 조판규칙을 준수합니다.</div></body></html>"#;
    let dump = render_html(html, &fonts_dir, &base_options("spec/klreq-keep-all.html"))
        .unwrap()
        .layout_dump;
    let clusters = &dump.root.children[1].children[0].texts[0].clusters;
    let eojeols = split_clusters_by_space(clusters);
    assert_eq!(eojeols.len(), 3, "应切分为 3 个韩语语节");

    let texts: Vec<String> = eojeols
        .iter()
        .map(|word| word.iter().map(|c| c.text.as_str()).collect())
        .collect();
    assert_eq!(texts, ["한국어은", "조판규칙을", "준수합니다."]);

    let mut eojeol_ys = Vec::with_capacity(3);
    for (idx, word) in eojeols.iter().enumerate() {
        let base_y = word[0].rects[0].y;
        eojeol_ys.push(base_y);
        for c in *word {
            assert!(
                (c.rects[0].y - base_y).abs() < 1e-6,
                "第 {idx} 个语节 {:?} 内字素 {:?} 被撕裂到不同行：y={}, base_y={base_y}",
                texts[idx],
                c.text,
                c.rects[0].y
            );
        }
    }
    assert!(
        eojeol_ys[0] < eojeol_ys[1] && eojeol_ys[1] < eojeol_ys[2],
        "110px 容器内三个语节应在语节边界依次折为 3 行：ys={eojeol_ys:?}"
    );
    let last_word = eojeols[2];
    let stem_end = last_word[last_word.len() - 2].rects[0];
    let period = last_word[last_word.len() - 1].rects[0];
    assert!(
        (period.x - (stem_end.x + stem_end.width)).abs() <= 1.0 / 32.0,
        "句尾句号 `.` 应紧贴「다」右侧：stem_end={stem_end:?}, period={period:?}"
    );
}

#[test]
fn alreq_arabic_kashida_stretches_cursive_words_and_stacked_harakat_do_not_clip() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // ALREQ：
    // 1. `text-justify: kashida` 在阿拉伯连写词内部书法基线延展（而非仅拉大词间空格），且整行撑满 280px；
    // 2. 密集叠音符（Harakat / Tashkeel）在 `line-height: normal` 下按真实墨迹包围盒保护行高，无裁切无碰撞。
    let html = r#"<!doctype html><html lang="ar" dir="rtl"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-arabic); font-size: 20px; }
            p { margin: 0; width: 280px; }
            #start { text-align: start; }
            #kashida { text-align: justify; text-justify: kashida; text-align-last: justify; }
            #harakat { width: 420px; line-height: normal; color: #123456; }
        </style>
        <body>
            <p id="start">اللغة العربية الجميلة</p>
            <p id="kashida">اللغة العربية الجميلة</p>
            <p id="harakat">بِسْمِ اللَّهِ الرَّحْمَٰنِ الرَّحِيمِ<br>الْحَمْدُ لِلَّهِ رَبِّ الْعَالَمِينَ</p>
        </body></html>"#;
    let mut opts = base_options("spec/alreq-kashida-harakat.html");
    opts.font_size_px = 20.0;
    let (out, fonts) = render_parsed_dom(
        DomTree::parse_document(html),
        &fonts_dir,
        &opts,
        &Axes::default(),
    )
    .unwrap();
    let body = &out.layout_dump.root.children[1];

    // 1. Kashida 词内基线拉伸
    let word_spans = |clusters: &[Cluster]| -> Vec<f64> {
        split_clusters_by_space(clusters)
            .into_iter()
            .map(|word| {
                let min_x = word
                    .iter()
                    .map(|c| c.rects[0].x)
                    .fold(f64::INFINITY, f64::min);
                let max_r = word
                    .iter()
                    .map(|c| c.rects[0].x + c.rects[0].width)
                    .fold(f64::NEG_INFINITY, f64::max);
                max_r - min_x
            })
            .collect()
    };
    let start_clusters = &body.children[0].texts[0].clusters;
    let kashida_clusters = &body.children[1].texts[0].clusters;
    let start_spans = word_spans(start_clusters);
    let kashida_spans = word_spans(kashida_clusters);
    assert_eq!(start_spans.len(), 3);
    assert_eq!(kashida_spans.len(), 3);
    for (idx, (&s_w, &k_w)) in start_spans.iter().zip(&kashida_spans).enumerate() {
        assert!(
            k_w > s_w + 10.0,
            "第 {idx} 个阿拉伯词在 Kashida 两端对齐后词内跨度应显著大于自然宽：start={s_w}, kashida={k_w}"
        );
    }
    let kashida_box = body.children[1].rect;
    let line_left = kashida_clusters
        .iter()
        .map(|c| c.rects[0].x)
        .fold(f64::INFINITY, f64::min);
    let line_right = kashida_clusters
        .iter()
        .map(|c| c.rects[0].x + c.rects[0].width)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (line_left - kashida_box.x).abs() < 1.5
            && (line_right - (kashida_box.x + kashida_box.width)).abs() < 1.5,
        "Kashida 两端对齐行应精确撑满段落版心 [{}, {}]：left={line_left}, right={line_right}",
        kashida_box.x,
        kashida_box.x + kashida_box.width
    );

    // 2. 密集叠音符真实墨迹包围盒防裁切与防行间碰撞
    let harakat_p = &body.children[2];
    let target_color = [0x12, 0x34, 0x56, 0xff];
    let raw_baselines: Vec<f64> = out
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::GlyphRun {
                color, baseline_y, ..
            } if *color == target_color => Some(*baseline_y),
            _ => None,
        })
        .collect();
    let baselines = dedup_sorted_coords(raw_baselines, 1.0);
    assert_eq!(
        baselines.len(),
        2,
        "两行叠音符阿拉伯文应有 2 条基线：{baselines:?}"
    );
    let (b0, b1) = (baselines[0], baselines[1]);
    assert!(
        b1 - b0 >= 30.0,
        "叠音符两行基线间距应充足（>= 1.5em）：b0={b0}, b1={b1}"
    );

    let mut line_top = [f64::INFINITY; 2];
    let mut line_bottom = [f64::NEG_INFINITY; 2];
    for item in &out.display_list.items {
        let DisplayItem::GlyphRun {
            font_family,
            font_size,
            font_weight,
            color,
            baseline_y,
            glyphs,
            ..
        } = item
        else {
            continue;
        };
        if *color != target_color {
            continue;
        }
        let line_idx = usize::from((*baseline_y - b0).abs() >= 1.0);
        let loaded = fonts.get(font_family).expect("应能找到阿拉伯锁定字体");
        let face = loaded
            .rustybuzz_face(*font_weight)
            .expect("应能解析阿拉伯字面");
        let scale = *font_size / f64::from(face.units_per_em()).max(1.0);
        for g in glyphs {
            if let Some(bb) = face.glyph_bounding_box(GlyphId(g.glyph_id)) {
                let top = g.y - f64::from(bb.y_max) * scale;
                let bottom = g.y - f64::from(bb.y_min) * scale;
                line_top[line_idx] = line_top[line_idx].min(top);
                line_bottom[line_idx] = line_bottom[line_idx].max(bottom);
            }
        }
    }
    assert!(
        line_top[0] >= harakat_p.rect.y - 0.5,
        "第 1 行叠音符顶部不得裁切：ink_top={}, box_top={}",
        line_top[0],
        harakat_p.rect.y
    );
    assert!(
        line_bottom[1] <= harakat_p.rect.y + harakat_p.rect.height + 0.5,
        "第 2 行叠音符底部不得裁切：ink_bottom={}, box_bottom={}",
        line_bottom[1],
        harakat_p.rect.y + harakat_p.rect.height
    );
    assert!(
        line_bottom[0] <= line_top[1],
        "上下两行叠音符墨迹严禁碰撞：line1_bottom={}, line2_top={}",
        line_bottom[0],
        line_top[1]
    );
}

// ---------------------------------------------------------------------------
// Tier C：印度婆罗米音节（ILREQ）、东南亚（SEALREQ）、藏文（TLREQ）、传统蒙古文（MLREQ）
// ---------------------------------------------------------------------------

#[test]
fn tier_c_ilreq_sealreq_tlreq_mlreq_orthographic_invariants() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // 1. ILREQ `::first-letter`：天城文 `क्षत्रिय` 首音节簇 `क्ष` 整体以 40px 红色绘制，
    //    剩余 `त्रिय` 保持 20px 绘制。
    let hi_html = r#"<!doctype html><html lang="hi"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-devanagari); font-size: 20px; }
            p { margin: 0; }
            p.drop { color: #111111; }
            p.drop::first-letter { font-size: 40px; color: #e01010; }
            .ref-first { font-size: 40px; color: #006000; }
            .ref-rest { font-size: 20px; color: #000060; }
        </style>
        <body>
            <p class="drop">क्षत्रिय</p>
            <p><span class="ref-first">क्ष</span><span class="ref-rest">त्रिय</span></p>
        </body></html>"#;
    let hi_out = render_html(
        hi_html,
        &fonts_dir,
        &base_options("spec/tier-c-ilreq-first-letter.html"),
    )
    .unwrap();
    let drop_first_ids = glyph_ids_with_color(&hi_out.display_list, [224, 16, 16, 255]);
    let drop_rest_ids = glyph_ids_with_color(&hi_out.display_list, [17, 17, 17, 255]);
    let ref_first_ids = glyph_ids_with_color(&hi_out.display_list, [0, 96, 0, 255]);
    let ref_rest_ids = glyph_ids_with_color(&hi_out.display_list, [0, 0, 96, 255]);
    assert!(
        !drop_first_ids.is_empty() && drop_first_ids == ref_first_ids,
        "天城文 ::first-letter 应完整选中首 Akshara `क्ष`：got={drop_first_ids:?}, expected={ref_first_ids:?}"
    );
    assert!(
        !drop_rest_ids.is_empty() && drop_rest_ids == ref_rest_ids,
        "天城文 ::first-letter 后续文本应保持完整 `त्रिय`：got={drop_rest_ids:?}, expected={ref_rest_ids:?}"
    );
    for item in &hi_out.display_list.items {
        if let DisplayItem::GlyphRun {
            color, font_size, ..
        } = item
        {
            if *color == [224, 16, 16, 255] {
                assert!((*font_size - 40.0).abs() < 1e-6);
            } else if *color == [17, 17, 17, 255] {
                assert!((*font_size - 20.0).abs() < 1e-6);
            }
        }
    }

    // 2. ILREQ / SEALREQ `letter-spacing`：缅甸文闭音节 `လိပ်` 在 letter-spacing: 8px 下仅增 1 份 8px。
    let my_ls_html = r#"<!doctype html><html lang="my"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-myanmar); font-size: 20px; }
            span { display: inline-block; }
            .spaced { letter-spacing: 8px; }
        </style>
        <body><span>လိပ်</span><span class="spaced">လိပ်</span></body></html>"#;
    let my_ls_dump = render_html(
        my_ls_html,
        &fonts_dir,
        &base_options("spec/tier-c-myanmar-letter-spacing.html"),
    )
    .unwrap()
    .layout_dump;
    let my_ls_body = &my_ls_dump.root.children[1];
    let w_plain = my_ls_body.children[0].rect.width;
    let w_spaced = my_ls_body.children[1].rect.width;
    assert!(
        (w_spaced - w_plain - 8.0).abs() < 1e-6,
        "缅甸文闭音节 `လိပ်` 的 letter-spacing: 8px 应仅增加 1 份 8px（不得拆裂闭音节）：plain={w_plain}, spaced={w_spaced}"
    );

    // 3. SEALREQ 窄列 `break-all` 缅甸文音节完整性：`အင်္ဂလိပ်` 中闭音节 `လိ` 与 `ပ်` 始终同行。
    let my_wrap_html = r#"<!doctype html><html lang="my"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-myanmar); font-size: 16px; }
            div { width: 36px; word-break: break-all; }
        </style>
        <body><div lang="my">အင်္ဂလိပ်</div></body></html>"#;
    let my_wrap_dump = render_html(
        my_wrap_html,
        &fonts_dir,
        &base_options("spec/tier-c-myanmar-break-all.html"),
    )
    .unwrap()
    .layout_dump;
    let my_clusters = &my_wrap_dump.root.children[1].children[0].texts[0].clusters;
    let li = my_clusters
        .iter()
        .find(|c| c.text == "လိ")
        .expect("应存在字素簇 `လိ`");
    let p_coda = my_clusters
        .iter()
        .find(|c| c.text == "ပ်")
        .expect("应存在字素簇 `ပ်`");
    assert!(
        (li.rects[0].y - p_coda.rects[0].y).abs() < 1e-6,
        "窄列 break-all 下闭音节 `လိ` 与 `ပ်` 必须同行不断裂：li={:?}, p={:?}",
        li.rects[0],
        p_coda.rects[0]
    );
    assert!(
        p_coda.rects[0].y > my_clusters[0].rects[0].y,
        "36px 窄列应触发实际折行，使测试确实覆盖了音节保护路径"
    );

    // 4. TLREQ 藏文行首禁则（`།` / `༎` 绝不落行首）与 `NB-tsek`（U+0F0C）不断开。
    let bo_html = r#"<!doctype html><html lang="bo"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-tibetan); font-size: 16px; }
            .w72 { width: 72px; }
            .w48 { width: 48px; }
        </style>
        <body>
            <div class="w72" lang="bo">བོད་སྐད་།བོད&#x0F0C;སྐད་༎</div>
            <div class="w48" lang="bo">བོད་སྐད་།བོད&#x0F0C;སྐད་༎</div>
        </body></html>"#;
    let bo_dump = render_html(
        bo_html,
        &fonts_dir,
        &base_options("spec/tier-c-tlreq-tibetan.html"),
    )
    .unwrap()
    .layout_dump;
    for (box_idx, div) in bo_dump.root.children[1].children.iter().enumerate() {
        let clusters = &div.texts[0].clusters;
        assert!(
            clusters.last().unwrap().rects[0].y > clusters[0].rects[0].y,
            "藏文容器 {box_idx} 应实际折行"
        );
        for mark in ["།", "༎"] {
            let idx = clusters
                .iter()
                .position(|c| c.text == mark)
                .expect("应存在藏文句终符");
            assert!(idx > 0);
            let mark_r = clusters[idx].rects[0];
            let prev_r = clusters[idx - 1].rects[0];
            assert!(
                (mark_r.y - prev_r.y).abs() < 1e-6,
                "藏文容器 {box_idx} 中句终符 {mark:?} 严禁孤立落入新行行首：mark={mark_r:?}, prev={prev_r:?}"
            );
            assert!(
                mark_r.x > div.rect.x,
                "藏文句终符 {mark:?} 不得位于行首 x：mark={mark_r:?}, box_x={}",
                div.rect.x
            );
        }
        let nb_idx = clusters
            .iter()
            .position(|c| c.text == "\u{0F0C}")
            .expect("应存在不换行隔点 U+0F0C");
        let nb_y = clusters[nb_idx].rects[0].y;
        for c in &clusters[nb_idx - 2..=nb_idx + 2] {
            assert!(
                (c.rects[0].y - nb_y).abs() < 1e-6,
                "藏文容器 {box_idx} 中 `བོད\u{0F0C}སྐད` 在 NB-tsek 两侧严禁断开：cluster={:?}, y={}, nb_y={nb_y}",
                c.text,
                c.rects[0].y
            );
        }
    }

    // 5. MLREQ 传统蒙古文 `vertical-lr` 列序自左向右推进，且 `NNBS`（U+202F）前后格后缀粘连不拆列。
    let mn_html = r#"<!doctype html><html lang="mn"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-mongolian); font-size: 18px; }
            div { writing-mode: vertical-lr; height: 96px; }
        </style>
        <body><div lang="mn">ᠮᠣᠩᠭᠣᠯ&#x202F;ᠤᠨ ᠪᠢᠴᠢᠭ ᠦᠰᠦᠭ</div></body></html>"#;
    let mut mn_opts = base_options("spec/tier-c-mlreq-mongolian.html");
    mn_opts.font_size_px = 18.0;
    let mn_dump = render_html(mn_html, &fonts_dir, &mn_opts)
        .unwrap()
        .layout_dump;
    let mn_clusters = &mn_dump.root.children[1].children[0].texts[0].clusters;

    let mut col_xs: Vec<f64> = Vec::new();
    for c in mn_clusters {
        if c.text == " " || c.rects.is_empty() {
            continue;
        }
        let x = c.rects[0].x;
        if col_xs.iter().all(|&prev| (x - prev).abs() > 1.0) {
            col_xs.push(x);
        }
    }
    assert!(
        col_xs.len() >= 2,
        "蒙古文在 96px 列高下应折为多列：col_xs={col_xs:?}"
    );
    assert!(
        col_xs.windows(2).all(|w| w[1] > w[0] + 5.0),
        "vertical-lr 蒙古文多列必须严格从左向右推进：col_xs={col_xs:?}"
    );
    let first_space = mn_clusters
        .iter()
        .position(|c| c.text == " ")
        .expect("应存在词间空格");
    let first_word = &mn_clusters[..first_space];
    assert!(
        first_word.iter().any(|c| c.text == "\u{202F}"),
        "首词应包含 NNBS (U+202F)"
    );
    let first_col_x = first_word[0].rects[0].x;
    for c in first_word {
        assert!(
            (c.rects[0].x - first_col_x).abs() < 1e-6,
            "蒙古文词干、NNBS 与格后缀 `ᠤᠨ` 必须保持在同一列：cluster={:?}, x={}, col0_x={first_col_x}",
            c.text,
            c.rects[0].x
        );
    }
}

#[test]
fn jlreq_kihon_hanmen_horizontal_and_vertical_snaps_measure_and_centers_margins() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // JLREQ §2.2.3 基本版面（Kihon-hanmen）：
    // 1. 横排 214px 宽 × 20px 全角字号：行长收敛为 10 × 20 = 200px，左右对称留出 7px 余白，
    //    第 11 字折至第 2 行且左缘仍对齐 7px；
    // 2. 竖排（vertical-rl）214px 高 × 20px 全角字号：列高收敛为 10 × 20 = 200px，上下对称留出 7px 余白，
    //    第 11 字折至第 2 列（更小 x）且上缘仍对齐 7px。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; }
            #horiz { width: 214px; line-height: 32px; line-grid: create kihon-hanmen; }
            #vert { writing-mode: vertical-rl; height: 214px; line-height: 32px; line-grid: create kihon-hanmen; }
        </style>
        <body>
            <div id="horiz">あいうえおかきくけこさ</div>
            <div id="vert">あいうえおかきくけこさ</div>
        </body></html>"#;
    let mut opts = base_options("spec/jlreq-kihon-hanmen.html");
    opts.font_size_px = 20.0;
    let dump = render_html(html, &fonts_dir, &opts).unwrap().layout_dump;
    let body = &dump.root.children[1];

    // 横排基本版面校验
    let h_box = &body.children[0];
    let h_c = &h_box.texts[0].clusters;
    let h_first = h_c[0].rects[0];
    let h_tenth = h_c[9].rects[0];
    let h_eleventh = h_c[10].rects[0];
    let h_measure = (h_tenth.x + h_tenth.width) - h_first.x;
    let h_right_margin = (h_box.rect.x + h_box.rect.width) - (h_tenth.x + h_tenth.width);
    assert!(
        (h_first.x - h_box.rect.x - 7.0).abs() < 1e-3,
        "横排基本版面左余白应精确为 7.0px，实得 {}",
        h_first.x - h_box.rect.x
    );
    assert!(
        (h_measure - 200.0).abs() < 1e-3,
        "横排基本版面行长应精确为 10 * 20 = 200.0px，实得 {h_measure}"
    );
    assert!(
        (h_right_margin - 7.0).abs() < 1e-3,
        "横排基本版面右余白应精确为 7.0px，实得 {h_right_margin}"
    );
    assert!(
        h_eleventh.y > h_first.y + 10.0 && (h_eleventh.x - h_first.x).abs() < 1e-3,
        "横排第 11 字应折入第 2 行并对齐 7.0px 基本版面左缘：{h_eleventh:?}"
    );

    // 竖排基本版面校验
    let v_box = &body.children[1];
    let v_c = &v_box.texts[0].clusters;
    let v_first = v_c[0].rects[0];
    let v_tenth = v_c[9].rects[0];
    let v_eleventh = v_c[10].rects[0];
    let v_top_margin = v_first.y - v_box.rect.y;
    let v_measure = (v_tenth.y + v_tenth.height) - v_first.y;
    let v_bottom_margin = (v_box.rect.y + v_box.rect.height) - (v_tenth.y + v_tenth.height);
    assert!(
        (v_top_margin - 7.0).abs() < 1e-3,
        "竖排基本版面天头余白应精确为 7.0px，实得 {v_top_margin}"
    );
    assert!(
        (v_measure - 200.0).abs() < 1e-3,
        "竖排基本版面列长应精确为 10 * 20 = 200.0px，实得 {v_measure}"
    );
    assert!(
        (v_bottom_margin - 7.0).abs() < 1e-3,
        "竖排基本版面地脚余白应精确为 7.0px，实得 {v_bottom_margin}"
    );
    assert!(
        v_eleventh.x < v_first.x - 10.0 && (v_eleventh.y - v_first.y).abs() < 1e-3,
        "竖排第 11 字应折入左侧第 2 列并对齐 7.0px 天头基准：{v_eleventh:?} vs {v_first:?}"
    );
}

#[test]
fn clreq_proper_name_underline_gap_punctuation_styles_and_font_harmonization() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // 综合验证四项核心排版机制：
    // 1. CLREQ §2.2.3 中文专名号（相邻 `<u>孔子</u><u>孟子</u>`）与波浪书名号（相邻 `.book`）
    //    在相邻兄弟元素边界留出约 `0.12em`（20px 下 2.4px）断开间隙，而单个 `<u>司<span>馬</span>遷</u>`
    //    内部保持连续不断开；
    // 2. CLREQ 标点宽度制度：`kaiming`（开明制）将句终 `。！？` 压为半宽（10px）而 `，` 保持全宽（20px）；
    //    `fullwidth`（全角制）禁用连续约物挤压，使 `「甲。」` 保持 4 × 20 = 80px 全宽（`normal` 挤压为 60px）；
    // 3. `-fl-font-harmonize: auto`：主字体为中日文字体（x-height 比 ~0.543）时，自动将回退西文字体
    //    （Ahem，x-height 比 0.80）温和缩放至 0.85 × 20 = 17.0px，而主字体汉字保持 20.0px；
    // 4. CSS Fonts 5 `font-size-adjust: 0.4` 与 `font-size-adjust: from-font` 精确换算使用字号。
    let html = r#"<!doctype html><html lang="zh-Hant"><link rel="stylesheet" href="fonts.css">
        <style>
            @font-face {
                font-family: "FL CJK Primary";
                src: url("files/NotoSansJP.ttf");
                unicode-range: U+3000-9FFF;
            }
            @font-face {
                font-family: "FL Latin Tall";
                src: url("files/Ahem.ttf");
            }
            body { margin: 0; font-family: var(--fl-font-han-traditional); font-size: 20px; }
            p { margin: 0; }
            u.pn { text-decoration: underline solid #d01020; text-decoration-skip-ink: none; }
            u.single { text-decoration: underline solid #108030; text-decoration-skip-ink: none; }
            span.book { text-decoration: underline wavy #1050d0; text-decoration-skip-ink: none; }
            .ib { display: inline-block; }
            #p-normal { -fl-punctuation-style: normal; }
            #p-kaiming { -fl-punctuation-style: kaiming; }
            #p-fullwidth { -fl-punctuation-style: fullwidth; }
            #harm-off {
                font-family: "FL CJK Primary", "FL Noto Serif";
                text-autospace: no-autospace;
                -fl-font-harmonize: none;
                color: #414141;
            }
            #harm-on {
                font-family: "FL CJK Primary", "FL Noto Serif";
                text-autospace: no-autospace;
                -fl-font-harmonize: auto;
                color: #525252;
            }
            #fsa-num {
                font-family: "FL Latin Tall";
                font-size: 20px;
                font-size-adjust: 0.4;
                color: #636363;
            }
            #fsa-from-font {
                font-family: "FL Noto Sans JP", "FL Latin Tall";
                font-size: 20px;
                font-size-adjust: from-font;
                color: #747474;
            }
        </style>
        <body>
            <p id="pn-adj"><u class="pn">孔子</u><u class="pn">孟子</u></p>
            <p id="pn-single"><u class="single">司<span>馬</span>遷</u></p>
            <p id="book-adj"><span class="book">論語</span><span class="book">孟子</span></p>
            <div>
                <span id="p-normal" class="ib" lang="zh-Hans" style="font-family: var(--fl-font-han-simplified)">「甲。」</span>
                <span id="p-kaiming" class="ib" lang="zh-Hans" style="font-family: var(--fl-font-han-simplified)">甲，乙。</span>
                <span id="p-fullwidth" class="ib" lang="zh-Hans" style="font-family: var(--fl-font-han-simplified)">「甲。」</span>
            </div>
            <p id="harm-off">漢字ABC</p>
            <p id="harm-on">漢字ABC</p>
            <p id="fsa-num">Xx</p>
            <p id="fsa-from-font">Xx</p>
        </body></html>"#;

    let mut opts = base_options("spec/clreq-proper-name-kaiming-harmonize.html");
    opts.font_size_px = 20.0;
    let (out, fonts) = render_parsed_dom(
        DomTree::parse_document(html),
        &fonts_dir,
        &opts,
        &Axes::default(),
    )
    .unwrap();

    // 1. 专名号与书名号相邻断开 vs 单元素连续
    let decors_of = |target_color: [u8; 4]| -> Vec<(f64, f64)> {
        let mut segs: Vec<(f64, f64)> = out
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::TextDecoration {
                    x, width, color, ..
                } if *color == target_color && *width > 0.0 => Some((*x, *x + *width)),
                _ => None,
            })
            .collect();
        segs.sort_by(|a, b| a.0.total_cmp(&b.0));
        segs
    };

    let pn_segs = decors_of([0xd0, 0x10, 0x20, 0xff]);
    assert_eq!(
        pn_segs.len(),
        2,
        "相邻专名号 <u>孔子</u><u>孟子</u> 应产出两段独立下划线：{pn_segs:?}"
    );
    let pn_gap = pn_segs[1].0 - pn_segs[0].1;
    assert!(
        (pn_gap - 2.4).abs() < 0.25,
        "相邻专名号之间应留出约 0.12em（2.4px）物理断开间隙，实得 {pn_gap}（{pn_segs:?}）"
    );

    let single_segs = decors_of([0x10, 0x80, 0x30, 0xff]);
    assert!(
        !single_segs.is_empty(),
        "单元素 <u>司<span>馬</span>遷</u> 应产出下划线"
    );
    let single_total_start = single_segs.first().unwrap().0;
    let single_total_end = single_segs.last().unwrap().1;
    assert!(
        (single_total_end - single_total_start - 60.0).abs() < 0.5,
        "单元素专名号总跨度应覆盖完整 3 字（60px）不内缩：[{single_total_start}, {single_total_end}]"
    );
    for pair in single_segs.windows(2) {
        assert!(
            (pair[1].0 - pair[0].1).abs() < 1e-4,
            "单元素专名号跨越内部 <span> 时严禁断开：{single_segs:?}"
        );
    }

    let book_segs = decors_of([0x10, 0x50, 0xd0, 0xff]);
    assert!(
        book_segs.len() >= 2,
        "相邻波浪书名号应产出分段装饰：{book_segs:?}"
    );
    let max_book_gap = book_segs
        .windows(2)
        .map(|w| w[1].0 - w[0].1)
        .fold(0.0_f64, f64::max);
    assert!(
        max_book_gap > 1.8,
        "相邻波浪书名号在兄弟边界处应存在明显断开间隙（> 1.8px），实得 {max_book_gap}（{book_segs:?}）"
    );

    // 2. 开明制与全角制标点宽度校验
    let body = &out.layout_dump.root.children[1];
    let punct_row = &body.children[3];
    let normal_w = punct_row.children[0].rect.width;
    let kaiming_box = &punct_row.children[1];
    let fullwidth_w = punct_row.children[2].rect.width;

    let kaiming_c = &kaiming_box.texts[0].clusters;
    let comma_w = kaiming_c[1].rects[0].width;
    let stop_w = kaiming_c[3].rects[0].width;
    assert!(
        (comma_w - 20.0).abs() < 1.0 && (stop_w - 10.0).abs() < 1.0,
        "开明制下逗号应保持全宽 20px、句号压为半宽 10px：comma={comma_w}, stop={stop_w}"
    );
    assert!(
        (kaiming_box.rect.width - 70.0).abs() < 1.5,
        "开明制「甲，乙。」总宽应约为 3.5em（70px），实得 {}",
        kaiming_box.rect.width
    );
    assert!(
        (normal_w - 70.0).abs() < 1.0
            && (fullwidth_w - 80.0).abs() < 1.0
            && (fullwidth_w - normal_w - 10.0).abs() < 1.0,
        "全角制「「甲。」」应禁用连续约物挤压保持 80px 全宽（normal 挤压「。」为 70px）：normal={normal_w}, fullwidth={fullwidth_w}"
    );

    // 3. `-fl-font-harmonize: auto` 跨脚本回退字体视觉字高协调
    let runs_of = |target_color: [u8; 4]| -> Vec<(String, f64)> {
        out.display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun {
                    font_family,
                    font_size,
                    color,
                    ..
                } if *color == target_color => Some((font_family.clone(), *font_size)),
                _ => None,
            })
            .collect()
    };
    let harm_off_runs = runs_of([0x41, 0x41, 0x41, 0xff]);
    let harm_on_runs = runs_of([0x52, 0x52, 0x52, 0xff]);
    assert_eq!(
        harm_off_runs.len(),
        2,
        "harm-off 应包含中日文与回退西文两段 run"
    );
    assert_eq!(
        harm_on_runs.len(),
        2,
        "harm-on 应包含中日文与回退西文两段 run"
    );
    assert!(
        harm_off_runs
            .iter()
            .all(|(_, sz)| (*sz - 20.0).abs() < 1e-6),
        "-fl-font-harmonize: none 下主字体与回退字体均保持 20.0px：{harm_off_runs:?}"
    );
    let cjk_primary = fonts.get("FL CJK Primary").expect("应已注册中日文主字体");
    let latin_fallback = fonts.get("FL Noto Serif").expect("应已注册西文回退字体");
    let expected_scale = latin_fallback.harmonized_scale_to(cjk_primary);
    let expected_harmonized_size = 20.0 * expected_scale;
    assert!(
        (expected_scale - 1.0).abs() > 0.005,
        "NotoSansJP 与 NotoSerif 的 x-height 比不同，协调缩放比例应明显异于 1.0：scale={expected_scale}"
    );
    assert!(
        (harm_on_runs[0].1 - 20.0).abs() < 1e-6
            && (harm_on_runs[1].1 - expected_harmonized_size).abs() < 1e-9,
        "-fl-font-harmonize: auto 下主字体保持 20.0px、西文回退字体应精确缩放至 {expected_harmonized_size}px：{harm_on_runs:?}"
    );

    // 4. CSS Fonts 5 `font-size-adjust: 0.4`（Ahem x-height=0.8 → used_size=10px）与 `from-font`
    let fsa_num_runs = runs_of([0x63, 0x63, 0x63, 0xff]);
    let fsa_from_runs = runs_of([0x74, 0x74, 0x74, 0xff]);
    assert_eq!(fsa_num_runs.len(), 1);
    assert!(
        (fsa_num_runs[0].1 - 10.0).abs() < 1e-6,
        "Ahem (x-height=0.8) 在 font-size: 20px; font-size-adjust: 0.4 下使用字号应精确为 10.0px，实得 {:?}",
        fsa_num_runs[0]
    );
    assert_eq!(fsa_from_runs.len(), 1);
    assert!(
        (fsa_from_runs[0].1 - 20.0).abs() < 1e-6,
        "主字体自身命中 'x' 时 font-size-adjust: from-font 应保持 20.0px 不失真，实得 {:?}",
        fsa_from_runs[0]
    );
}

#[test]
fn vertical_date_combines_source_digits_before_full_width_and_first_line() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for axis in ["vertical-rl", "vertical-lr"] {
        // CSS Writing Modes 4 §9.1.3.1 的日期例。显式排出同一字形序列，
        // 同时验证单独输入的全角数字不会被归入 ASCII 数字串。
        let render = |declaration: &str, body: &str| {
            let html = format!(
                r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
              <style>body{{margin:0;font:20px/1.5 var(--fl-font-japanese);writing-mode:{axis}}}
              p{{margin:0;height:400px;color:#123456;text-autospace:no-autospace}}
              span{{text-combine-upright:all}} {declaration}</style><body><p>{body}</p></body>"#
            );
            render_html(&html, &fonts, &base_options("spec/vertical-date")).unwrap()
        };
        // 纵中横与普通文字可分批绘制。逐列按纸面坐标比较，
        // 避免把绘制批次顺序误当作文本顺序。
        let ordered = |out: &fl_engine::layout::LayoutOutput, color| {
            let mut glyphs = glyphs_with_color(&out.display_list, color);
            glyphs.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
            glyphs.into_iter().map(|g| g.glyph_id).collect::<Vec<_>>()
        };
        let ids = |out: &fl_engine::layout::LayoutOutput| ordered(out, [0x12, 0x34, 0x56, 255]);
        let reference = render("", "２０１０年<span>２</span>月<span>23</span>日４５");
        let expected = ids(&reference);
        assert_eq!(expected.len(), 12);
        assert_ne!(
            ids(&render(
                "",
                "２０１０年<span>2</span>月<span>23</span>日４５"
            )),
            expected
        );
        for selector in ["p", "p::first-line"] {
            let css = format!(
                "p{{text-combine-upright:digits 2}} {selector}{{text-transform:full-width}}"
            );
            let result = render(&css, "2010年2月23日４５");
            assert_eq!(ids(&result), expected, "{axis} {selector}");
            let c = &result.layout_dump.root.children[1].children[0].texts[0].clusters;
            assert_eq!(
                c.iter().map(|c| c.text.as_str()).collect::<String>(),
                "2010年2月23日４５"
            );
            let r = |i: usize| c[i].rects[0];
            assert_eq!(r(7).y, r(8).y);
            assert!(r(7).x < r(8).x);
            assert_eq!(r(9).y - r(7).y, 20.);
            assert_eq!(r(11).y - r(10).y, 20.);
            assert_eq!(r(4).y - r(0).y, 80.);
        }
        let first = render(
            "p{height:60px;text-combine-upright:digits 2} p::first-line{text-transform:full-width;color:#654321}",
            "A23月乙45日",
        );
        let ids_first = ordered(&first, [0x65, 0x43, 0x21, 255]);
        assert_eq!(ids_first, ids(&render("", "Ａ<span>23</span>月")), "{axis}");
        assert_eq!(
            ids(&first),
            ids(&render("", "乙<span>45</span>日")),
            "{axis}"
        );
        assert_eq!(
            ids(&render("", "<span>ＡＢ</span>")),
            ids(&render("", "<span>AB</span>"))
        );
        assert_ne!(
            ids(&render("", "<span>Ａ</span>")),
            ids(&render("", "<span>A</span>"))
        );
    }
}

#[test]
fn jlreq_text_combine_upright_digits_combines_within_limit_and_supports_query() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // CSS Writing Modes 4 §9.1 & JLREQ §3.2.2：
    // 1. `writing-mode: vertical-rl; text-combine-upright: digits 2` 下，`令和7年12月2026年` 中
    //    单位数字 `7` 与两位数 `12` 自动合并进 `1em`（20px）纵中横盒，而四位数 `2026` 超出上限保持竖向分列；
    // 2. `digits 4` 下 `2026` 同样自动合并为 `1em` 纵中横盒；
    // 3. 被 `<span>` 盒边打断的数字序列 `年<span>1</span>2月` 两侧均不自动合并；
    // 4. `@supports (text-combine-upright: digits 2)` 与 `digits` 为真，`digits 5` / `digits 1` 为假。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            body {
                margin: 0;
                font-family: var(--fl-font-japanese);
                font-size: 20px;
                line-height: 30px;
                text-autospace: no-autospace;
            }
            .v { writing-mode: vertical-rl; height: 400px; }
            #digits2 { text-combine-upright: digits 2; }
            #digits4 { text-combine-upright: digits 4; }
            #split { text-combine-upright: digits 2; }
            .ok-probe { display: none; }
            .bad-probe { display: none; }
            @supports (text-combine-upright: digits 2) and (text-combine-upright: digits) and (text-combine-upright: digits 4) {
                .ok-probe { display: inline-block; width: 12px; height: 12px; }
            }
            @supports (text-combine-upright: digits 5) or (text-combine-upright: digits 1) {
                .bad-probe { display: inline-block; width: 12px; height: 12px; }
            }
        </style>
        <body>
            <div id="digits2" class="v">令和7年12月2026年</div>
            <div id="digits4" class="v">令和7年12月2026年</div>
            <div id="split" class="v">年<span>1</span>2月</div>
            <div class="ok-probe"></div>
            <div class="bad-probe"></div>
        </body></html>"#;
    let mut opts = base_options("spec/jlreq-tcy-digits.html");
    opts.font_size_px = 20.0;
    let dump = render_html(html, &fonts_dir, &opts).unwrap().layout_dump;
    let body = &dump.root.children[1];

    // `@supports` 查询断言
    assert_eq!(
        body.children[3].rect.width, 12.0,
        "@supports (text-combine-upright: digits 2 / digits / digits 4) 应为真"
    );
    assert_eq!(
        body.children[4].rect.width, 0.0,
        "@supports (text-combine-upright: digits 5 / digits 1) 应为假"
    );

    // `digits 2`：`令和7年12月2026年`（下标 0令 1和 2:7 3年 4:1 5:2 6月 7:2 8:0 9:2 10:6 11年）
    let c2 = &body.children[0].texts[0].clusters;
    assert_eq!(c2.len(), 12);
    let r_7 = c2[2].rects[0];
    let r_nen1 = c2[3].rects[0];
    let r_1 = c2[4].rects[0];
    let r_2 = c2[5].rects[0];
    let r_getsu = c2[6].rects[0];
    let r_2026: Vec<_> = c2[7..11].iter().map(|c| c.rects[0]).collect();
    let r_nen2 = c2[11].rects[0];

    assert!(
        (r_7.height - 20.0).abs() < 1e-6 && (r_nen1.y - r_7.y - 20.0).abs() < 0.5,
        "digits 2 下单位数字 `7` 应合并进 1em（20px）纵中横盒：r_7={r_7:?}, r_nen1={r_nen1:?}"
    );
    assert!(
        (r_1.y - r_2.y).abs() < 1e-6
            && (r_1.height - 20.0).abs() < 1e-6
            && (r_2.height - 20.0).abs() < 1e-6
            && r_2.x > r_1.x
            && (r_getsu.y - r_1.y - 20.0).abs() < 0.5,
        "digits 2 下两位数 `12` 应并排合入同一 1em 纵中横盒：r_1={r_1:?}, r_2={r_2:?}, r_getsu={r_getsu:?}"
    );
    assert!(
        r_2026.windows(2).all(|w| w[1].y > w[0].y + 5.0) && (r_nen2.y - r_2026[0].y) > 30.0,
        "digits 2 下四位数 `2026` 不得合并，应保持竖向依次推进：r_2026={r_2026:?}, r_nen2={r_nen2:?}"
    );

    // `digits 4`：四位数 `2026` 合并为单个 1em 纵中横盒
    let c4 = &body.children[1].texts[0].clusters;
    let r4_2026: Vec<_> = c4[7..11].iter().map(|c| c.rects[0]).collect();
    let r4_nen2 = c4[11].rects[0];
    assert!(
        r4_2026.iter().all(|r| (r.y - r4_2026[0].y).abs() < 1e-6)
            && r4_2026.windows(2).all(|w| w[1].x > w[0].x)
            && (r4_nen2.y - r4_2026[0].y - 20.0).abs() < 0.5,
        "digits 4 下四位数 `2026` 应合并进 1em 纵中横盒：r4_2026={r4_2026:?}, r4_nen2={r4_nen2:?}"
    );

    // 跨行内盒边界 `年<span>1</span>2月` 两侧均不自动合并
    let split_div = &body.children[2];
    let split_1 = split_div.children[0].texts[0].clusters[0].rects[0];
    let split_2 = split_div.texts[1].clusters[0].rects[0];
    assert!(
        split_1.height < 16.0 && split_2.height < 16.0 && split_2.y > split_1.y + 5.0,
        "被 <span> 盒边打断的数字 `1` 与 `2` 两侧均不得自动纵中横：split_1={split_1:?}, split_2={split_2:?}"
    );
}

#[test]
fn western_language_case_mapping_and_optical_margin_hanging_punctuation() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // 1. 立陶宛语 `lang="lt"` 大小写映射（Unicode SpecialCasing.txt）
    assert_eq!(
        transform_text_node(
            &segment_graphemes("\u{00CC} \u{00CD} \u{0128} I\u{0301} J\u{0301} \u{012E}\u{0301}"),
            TextTransform::Lowercase,
            Some("lt"),
        )
        .concat(),
        "i\u{0307}\u{0300} i\u{0307}\u{0301} i\u{0307}\u{0303} i\u{0307}\u{0301} j\u{0307}\u{0301} \u{012F}\u{0307}\u{0301}"
    );
    assert_eq!(
        transform_text_node(
            &segment_graphemes("i\u{0307} j\u{0307} i\u{0307}\u{0301}"),
            TextTransform::Uppercase,
            Some("lt"),
        )
        .concat(),
        "I J I\u{0301}"
    );
    assert_eq!(
        fl_engine::text::capitalize_cluster("i\u{0307}\u{0301}", false, Some("lt")),
        "I\u{0301}"
    );

    // 2. 荷兰语 `lang="nl"` `text-transform: capitalize`（`ijsselmeer` -> `IJsselmeer`，对比 `lang="en"` -> `Ijsselmeer`），
    //    立陶宛语端到端大小写，以及西文直引号/连字符 `hanging-punctuation` 光学边缘对齐。
    let html = r#"<!doctype html><html><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-latin); font-size: 20px; line-height: 24px; }
            p, div { margin: 0; }
            #nl-cap { text-transform: capitalize; color: #112233; }
            #nl-lit { color: #223344; }
            #en-cap { text-transform: capitalize; color: #334455; }
            #en-lit { color: #445566; }
            #lt-up { text-transform: uppercase; color: #556677; }
            #lt-up-lit { color: #667788; }
            #lt-lo { text-transform: lowercase; color: #778899; }
            #lt-lo-lit { color: #8899aa; }
            #q-first { padding-left: 30px; hanging-punctuation: first; }
            #q-last { width: 140px; padding-right: 30px; text-align: right; hanging-punctuation: last; }
            .ahem { font-family: var(--fl-font-ahem); width: 100px; }
            #hy-none { hanging-punctuation: none; }
            #hy-allow { hanging-punctuation: allow-end; }
        </style>
        <body>
            <p><span id="nl-cap" lang="nl">ijsselmeer en ijs</span></p>
            <p><span id="nl-lit" lang="nl">IJsselmeer En IJs</span></p>
            <p><span id="en-cap" lang="en">ijsselmeer en ijs</span></p>
            <p><span id="en-lit" lang="en">Ijsselmeer En Ijs</span></p>
            <p><span id="lt-up" lang="lt">i&#x0307; j&#x0307;</span></p>
            <p><span id="lt-up-lit" lang="lt">I J</span></p>
            <p><span id="lt-lo" lang="lt">&#x00CC;</span></p>
            <p><span id="lt-lo-lit" lang="lt">i&#x0307;&#x0300;</span></p>
            <div id="q-first">"Hello"</div>
            <div id="q-last">Hello"</div>
            <div id="hy-none" class="ahem">AA AA-BBBB</div>
            <div id="hy-allow" class="ahem">AA AA-BBBB</div>
        </body></html>"#;
    let mut opts = base_options("spec/western-case-and-optical-hanging.html");
    opts.font_size_px = 20.0;
    let out = render_html(html, &fonts_dir, &opts).unwrap();

    let nl_cap = glyph_ids_with_color(&out.display_list, [0x11, 0x22, 0x33, 0xff]);
    let nl_lit = glyph_ids_with_color(&out.display_list, [0x22, 0x33, 0x44, 0xff]);
    let en_cap = glyph_ids_with_color(&out.display_list, [0x33, 0x44, 0x55, 0xff]);
    let en_lit = glyph_ids_with_color(&out.display_list, [0x44, 0x55, 0x66, 0xff]);
    assert!(!nl_cap.is_empty());
    assert_eq!(
        nl_cap, nl_lit,
        "lang=nl 下 `ijsselmeer en ijs` capitalize 字形必须与 `IJsselmeer En IJs` 逐字一致"
    );
    assert_eq!(
        en_cap, en_lit,
        "lang=en 下 `ijsselmeer en ijs` capitalize 字形必须与 `Ijsselmeer En Ijs` 逐字一致"
    );
    assert_ne!(
        nl_cap, en_cap,
        "荷兰语词首二合字母 `IJ` 应与英语 `Ij` 产出不同的字形序列"
    );

    let lt_up = glyph_ids_with_color(&out.display_list, [0x55, 0x66, 0x77, 0xff]);
    let lt_up_lit = glyph_ids_with_color(&out.display_list, [0x66, 0x77, 0x88, 0xff]);
    assert!(!lt_up.is_empty());
    assert_eq!(
        lt_up, lt_up_lit,
        "lang=lt 下 `i\\u{{0307}} j\\u{{0307}}` 大写应消去多余组合上点并与 `I J` 一致"
    );
    let lt_lo = glyph_ids_with_color(&out.display_list, [0x77, 0x88, 0x99, 0xff]);
    let lt_lo_lit = glyph_ids_with_color(&out.display_list, [0x88, 0x99, 0xaa, 0xff]);
    assert!(!lt_lo.is_empty());
    assert_eq!(
        lt_lo, lt_lo_lit,
        "lang=lt 下 `Ì` 小写应保留组合上点并与 `i\\u{{0307}}\\u{{0300}}` 一致"
    );

    // 光学边缘悬挂：段首直引号、段末直引号、行末显式连字符 `-`
    let body = &out.layout_dump.root.children[1];
    let q_first = &body.children[8].texts[0].clusters;
    assert!(
        q_first[0].rects[0].x < 30.0 - 1.0 && (q_first[1].rects[0].x - 30.0).abs() < 0.1,
        "段首直引号应探入左侧 30px 留白且正文首字 H 贴齐 30.0px：open={:?}, H={:?}",
        q_first[0].rects[0],
        q_first[1].rects[0]
    );

    let q_last = &body.children[9].texts[0].clusters;
    let last_letter = q_last[4].rects[0];
    let close_quote = q_last[5].rects[0];
    assert!(
        ((last_letter.x + last_letter.width) - 140.0).abs() < 0.25
            && close_quote.x >= 140.0 - 0.25
            && close_quote.x + close_quote.width > 140.0 + 1.0,
        "段末直引号应悬挂于 140px 版心右外侧且正文末字 o 右缘贴齐 140px：o={last_letter:?}, quote={close_quote:?}"
    );

    let hy_none = &body.children[10];
    let hy_allow = &body.children[11];
    assert!(
        (hy_none.rect.height - 72.0).abs() < 1e-6,
        "关闭悬挂时 100px 宽的 `AA AA-BBBB` 应折为 3 行（72px），实得 {}",
        hy_none.rect.height
    );
    assert!(
        (hy_allow.rect.height - 48.0).abs() < 1e-6,
        "开启 allow-end 时行末连字符 `-` 悬挂于 100px 右外侧，应缩为 2 行（48px），实得 {}",
        hy_allow.rect.height
    );
    let hy_clusters = &hy_allow.texts[0].clusters;
    let hy_rect = hy_clusters[5].rects[0];
    assert!(
        (hy_rect.y - hy_clusters[0].rects[0].y).abs() < 1e-6
            && hy_rect.x >= 100.0 - 1e-6
            && hy_rect.x + hy_rect.width > 100.0,
        "行末连字符 `-` 应留在第 1 行并悬挂于 100px 版心右外侧：{hy_rect:?}"
    );
}

#[test]
fn clreq_vertical_proper_name_underline_sits_on_left_and_separates_adjacent_names() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // CLREQ §2.2.3 直排专名号：
    // 1. `writing-mode: vertical-rl`、`lang="zh-Hant"` 下专名号位于字列**左侧**，
    //    而 `lang="ja"` 默认位于字列**右侧**；
    // 2. 相邻兄弟专名号 `<u class="zh-pn">孔子</u><u class="zh-pn">孟子</u>` 之间留出约 `0.12em`（2.4px）断开间隙。
    let html = r#"<!doctype html><html><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-size: 20px; line-height: 36px; }
            .v { writing-mode: vertical-rl; height: 220px; }
            #zh-col { font-family: var(--fl-font-han-traditional); }
            #ja-col { font-family: var(--fl-font-japanese); }
            u.zh-pn { text-decoration: underline solid #d01020; text-decoration-skip-ink: none; }
            u.ja-pn { text-decoration: underline solid #1050d0; text-decoration-skip-ink: none; }
        </style>
        <body>
            <div id="zh-col" class="v" lang="zh-Hant"><u class="zh-pn">孔子</u><u class="zh-pn">孟子</u></div>
            <div id="ja-col" class="v" lang="ja"><u class="ja-pn">孔子</u><u class="ja-pn">孟子</u></div>
        </body></html>"#;
    let mut opts = base_options("spec/clreq-vertical-proper-name.html");
    opts.font_size_px = 20.0;
    let out = render_html(html, &fonts_dir, &opts).unwrap();
    let body = &out.layout_dump.root.children[1];

    let zh_glyph_r = body.children[0].children[0].texts[0].clusters[0].rects[0];
    let ja_glyph_r = body.children[1].children[0].texts[0].clusters[0].rects[0];
    let zh_center_x = zh_glyph_r.x + zh_glyph_r.width * 0.5;
    let ja_center_x = ja_glyph_r.x + ja_glyph_r.width * 0.5;

    let vertical_decors = |target: [u8; 4]| -> Vec<(f64, f64, f64, f64)> {
        let mut segs: Vec<(f64, f64, f64, f64)> = out
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::TextDecoration {
                    x,
                    y,
                    width,
                    thickness,
                    color,
                    ..
                } if *color == target && *thickness > 0.0 => Some((*x, *y, *width, *thickness)),
                _ => None,
            })
            .collect();
        segs.sort_by(|a, b| a.1.total_cmp(&b.1));
        segs
    };

    let zh_segs = vertical_decors([0xd0, 0x10, 0x20, 0xff]);
    let ja_segs = vertical_decors([0x10, 0x50, 0xd0, 0xff]);
    assert_eq!(
        zh_segs.len(),
        2,
        "直排相邻中文专名号应产出两段独立装饰线：{zh_segs:?}"
    );
    assert_eq!(
        ja_segs.len(),
        2,
        "直排日文对照组应产出两段独立装饰线：{ja_segs:?}"
    );
    for &(x, _, w, _) in &zh_segs {
        assert!(
            x + w < zh_center_x,
            "zh-Hant 直排专名号必须位于字列左侧：x={x}, w={w}, center_x={zh_center_x}"
        );
    }
    for &(x, _, _, _) in &ja_segs {
        assert!(
            x > ja_center_x,
            "ja 直排下划线默认应位于字列右侧：x={x}, center_x={ja_center_x}"
        );
    }
    let zh_gap = zh_segs[1].1 - (zh_segs[0].1 + zh_segs[0].3);
    assert!(
        (zh_gap - 2.4).abs() < 0.25,
        "直排相邻专名号之间应留出约 0.12em（2.4px）断开间隙，实得 {zh_gap}（{zh_segs:?}）"
    );
}

#[test]
fn sealreq_thai_justify_protects_phrase_space_and_preserves_syllable_clusters() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // SEALREQ 泰语两端对齐短语空格保护：
    // 1. 含单个短语空格的泰文行（`เด็กไทย เมืองหลวงสวยงาม`）在 `Exact` 后端下，
    //    由行内合法正字法音节边界（`SeaSyllable`）温和分担余白，使单短语空格宽度显著小于归档 `FreeType`
    //    后端把 100% 余白全部灌进单空格所造成的裂口；
    // 2. 泰语前置元音音节簇（`เด็` = `เ`+`ด็`、`เมื` = `เ`+`มื`）在两端对齐前后严守零撕裂。
    let html = r#"<!doctype html><html lang="th"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-thai); font-size: 20px; }
            p { margin: 0; width: 360px; }
            #start { text-align: start; }
            #justify { text-align: justify; text-align-last: justify; }
        </style>
        <body>
            <p id="start">เด็กไทย เมืองหลวงสวยงาม</p>
            <p id="justify">เด็กไทย เมืองหลวงสวยงาม</p>
        </body></html>"#;
    let mut opts = base_options("spec/sealreq-thai-justify.html");
    opts.font_size_px = 20.0;

    let exact_dump = render_html(html, &fonts_dir, &opts).unwrap().layout_dump;
    let freetype_dump = glyph_metrics::with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(html, &fonts_dir, &opts).unwrap().layout_dump
    });

    let exact_body = &exact_dump.root.children[1];
    let exact_start = &exact_body.children[0].texts[0].clusters;
    let exact_just = &exact_body.children[1].texts[0].clusters;
    let ft_just = &freetype_dump.root.children[1].children[1].texts[0].clusters;

    let space_idx = exact_start
        .iter()
        .position(|c| c.text == " ")
        .expect("泰文测试句应包含单个短语空格");
    assert_eq!(exact_just.len(), exact_start.len());
    assert_eq!(ft_just.len(), exact_start.len());

    // 确认整行保持单行并成功两端撑满 360px。
    let last_idx = exact_just.len() - 1;
    assert!(
        (exact_just[last_idx].rects[0].y - exact_just[0].rects[0].y).abs() < 1e-6,
        "泰文两端对齐测试句应在 360px 内保持单行"
    );
    let exact_right = exact_just[last_idx].rects[0].x + exact_just[last_idx].rects[0].width;
    assert!(
        (exact_right - 360.0).abs() < 1.5,
        "Exact 后端泰文两端对齐行应精确撑满 360px：right={exact_right}"
    );

    let start_space_w = exact_start[space_idx].rects[0].width;
    let exact_space_w = exact_just[space_idx].rects[0].width;
    let ft_space_w = ft_just[space_idx].rects[0].width;
    assert!(
        exact_space_w > start_space_w + 5.0,
        "Exact 后端短语空格仍应适度扩展：start={start_space_w}, exact={exact_space_w}"
    );
    assert!(
        exact_space_w < ft_space_w * 0.55 && ft_space_w - exact_space_w > 30.0,
        "Exact 后端短语空格应由合法音节边界分担余白，显著小于 FreeType 裂口：exact={exact_space_w}, freetype={ft_space_w}"
    );

    // 验证前置元音音节簇 `เด็`（下标 0, 1）与 `เมื`（下标 space_idx+1, space_idx+2）内部零撕裂。
    assert_eq!(exact_start[0].text, "เ");
    assert_eq!(exact_start[1].text, "ด็");
    assert_eq!(exact_start[space_idx + 1].text, "เ");
    assert_eq!(exact_start[space_idx + 2].text, "มื");
    for (label, vowel_idx) in [("เด็", 0usize), ("เมื", space_idx + 1)] {
        let s0 = exact_start[vowel_idx].rects[0];
        let s1 = exact_start[vowel_idx + 1].rects[0];
        let j0 = exact_just[vowel_idx].rects[0];
        let j1 = exact_just[vowel_idx + 1].rects[0];
        let start_step = s1.x - s0.x;
        let just_step = j1.x - j0.x;
        assert!(
            (just_step - start_step).abs() <= 1.0 / 32.0,
            "泰语前置元音音节簇 {label} 内部严禁被两端对齐拉裂：start_step={start_step}, just_step={just_step}"
        );
        assert!(
            (j0.width - s0.width).abs() <= 1.0 / 32.0
                && (j1.x - (j0.x + j0.width)).abs() <= 1.0 / 32.0,
            "泰语前置元音 {label} 自身不得吸收扩展量且必须紧贴基辅音：j0={j0:?}, j1={j1:?}, s0={s0:?}"
        );
    }
}

#[test]
fn kihon_hanmen_on_normal_body_respects_paragraph_explicit_line_height_with_ruby() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // 复现《草枕》等日文竖排 EPUB 样式：`body` 未写 line-height（normal）但宿主开启 kihon-hanmen，
    // 正文段落 `p` 显式写 `line-height: 1.75` 且含 50% `<rt>` 注音。普通列与带注音列都应统一锁定在
    // `14pt * 1.75 ≈ 32.67px`，不得被 `body` 的 `normal` 行高挤压或引发 2 倍跳格。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>
            html { writing-mode: vertical-rl; font-family: "FL Noto Sans JP"; font-size: 14pt; }
            body { margin: 0; line-grid: create kihon-hanmen; line-snap: baseline; }
            p { margin: 0; height: 120px; line-height: 1.75; }
            rt { font-size: 50%; }
        </style>
        <body>
            <p>あいうえおかきくけこ<ruby>山路<rt>やまみち</rt></ruby>を登りながら考えた。智に働けば角が立つ。</p>
        </body></html>"#;
    let mut opts = base_options("spec/kihon-hanmen-kusamakura.html");
    opts.viewport_width = 500.0;
    opts.viewport_height = 200.0;
    opts.resource_root = Some(fonts_dir.clone());
    let out = render_html(html, &fonts_dir, &opts).expect("草枕竖排基本版面测试应成功渲染");
    let p_box = &out.layout_dump.root.children[1].children[0];
    let mut col_xs: Vec<f64> = Vec::new();
    for text in &p_box.texts {
        for cl in &text.clusters {
            let x = cl.rects[0].x;
            if !col_xs.iter().any(|&ex| (ex - x).abs() < 4.0) {
                col_xs.push(x);
            }
        }
    }
    col_xs.sort_by(|a, b| b.total_cmp(a));
    assert!(
        col_xs.len() >= 4,
        "竖排段落应折出至少 4 列，实得列中心 x={col_xs:?}"
    );
    let expected_pitch = (14.0 * 96.0 / 72.0) * 1.75;
    for pair in col_xs.windows(2) {
        let pitch = pair[0] - pair[1];
        assert!(
            (pitch - expected_pitch).abs() < 1.5,
            "相邻竖排列距应统一锁定在 {expected_pitch:.2}px，实得 {pitch:.2}px（全列 x={col_xs:?}）"
        );
    }
}

#[test]
fn precomposed_latin_prefers_direct_cmap_over_cjk_decomposed_fallback() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // 中日文字体在前、西文字体在后：NotoSansJP 的 cmap 不含预组 `š`（U+0161），若任由 HarfBuzz
    // 拆分出 `s + U+030C`（无拉丁 GPOS 锚点）会令抑扬符错位盖到后方 `a` 上；应跳过拆分命中，
    // 选用回退栈后方原生收录 `š` 的 NotoSerif。
    let html = r#"<!doctype html><html lang="en"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: "FL Noto Sans JP", "FL Noto Serif"; font-size: 24px; }
            p { margin: 0; }
        </style>
        <body><p>šahr</p></body></html>"#;
    let mut opts = base_options("spec/precomposed-latin-fallback.html");
    opts.resource_root = Some(fonts_dir.clone());
    let out = render_html(html, &fonts_dir, &opts).expect("预组拉丁回退测试文档应成功渲染");
    let runs: Vec<_> = out
        .display_list
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::GlyphRun {
                font_family,
                glyphs,
                ..
            } => Some((font_family.as_str(), glyphs.len())),
            _ => None,
        })
        .collect();
    assert!(!runs.is_empty(), "应为 šahr 输出字形段：{runs:?}");
    // 首字 `š` 须命中原生含预组字形的 Noto Serif（单字形），不得被 CJK 字体拆成 2 个组合字形。
    assert!(
        runs[0].0.contains("Serif") && runs[0].1 == 1,
        "š 应由原生含预组字形的 Noto Serif 单字形绘制，实得：{runs:?}"
    );
}

#[test]
fn intrinsic_width_keywords_linear_calc_and_font_variant_emoji() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="en"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; width: 400px; font-family: "FL Noto Serif"; font-size: 16px; }
            #fit { width: fit-content; }
            #min { width: min-content; }
            #calc { width: calc(50% + 1em + 4px); }
            #inline-fit { inline-size: fit-content; font-variant-emoji: text; }
            @supports (width: fit-content) and (width: calc(50% + 1em)) and (font-variant-emoji: text) {
                #sup { width: 77px; }
            }
        </style>
        <body>
            <div id="fit">Hello world</div>
            <div id="min">Hello world</div>
            <div id="calc">x</div>
            <div id="inline-fit">Short</div>
            <div id="sup">ok</div>
        </body></html>"#;
    let mut opts = base_options("spec/mdx-css-longtail.html");
    opts.viewport_width = 400.0;
    opts.viewport_height = 400.0;
    opts.resource_root = Some(fonts_dir.clone());
    let out = render_html(html, &fonts_dir, &opts).expect("MDX 长尾 CSS 测试文档应成功渲染");
    let body = &out.layout_dump.root.children[1];
    let fit_w = body.children[0].rect.width;
    let min_w = body.children[1].rect.width;
    let calc_w = body.children[2].rect.width;
    let inline_fit_w = body.children[3].rect.width;
    let sup_w = body.children[4].rect.width;
    assert!(
        min_w > 10.0 && fit_w > min_w + 10.0 && fit_w < 300.0,
        "width: fit-content/min-content 应按固有内容宽度收缩：min={min_w}, fit={fit_w}"
    );
    assert!(
        (calc_w - 220.0).abs() < 0.5,
        "width: calc(50% + 1em + 4px) 在 400px/16px 下应为 220px，实得 {calc_w}"
    );
    assert!(
        inline_fit_w > 10.0 && inline_fit_w < 150.0,
        "inline-size: fit-content 应收缩至短文本宽度，实得 {inline_fit_w}"
    );
    assert!(
        (sup_w - 77.0).abs() < 0.5,
        "@supports 对 fit-content / 混合 calc / font-variant-emoji 均应求值为真，实得 {sup_w}"
    );
}

#[test]
fn vertical_line_snap_accounts_for_rtc_double_sided_rt_position_and_bopomofo_tone() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    // 20px 正文 + 30px 行步长（单格留白 10px）：
    // 1. 单侧 50% `<rt>`（10px）：20 + 10 = 30 <= 30 -> 保持单格 30px；
    // 2. 仅 `<rtc>` 且字号 12px（`rt_elem == None`）：20 + 12 = 32 > 30 -> 跳升至 60px；
    // 3. 双侧 `<rt>`(10px) + `<rtc>`(10px)：20 + 10 + 10 = 40 > 30 -> 跳升至 60px；
    // 4. 同侧叠放 `<rt>`(8px) + `<rtc style="ruby-position: over">`(8px)：20 + 16 = 36 > 30 -> 跳升至 60px；
    // 5. `<rt style="ruby-position: under">`(12px) 与 `<rt>`(12px) 在 `line-snap: contain`（半格 15px，总宽 45px）下
    //    列中心偏移方向相反（under 靠右侧、over 靠左侧）；
    // 6. 台湾直排注音含阳平声调副列 `ㄊㄞˊ`（10px × 1.45 = 14.5px）：20 + 14.5 = 34.5 > 30 -> 跳升至 60px；
    //    无声调副列阴平 `ㄊㄞ`（10px）：20 + 10 = 30 <= 30 -> 保持单格 30px。
    let html = r#"<!doctype html><html lang="zh-Hant"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; }
            .box {
                writing-mode: vertical-rl;
                height: 120px;
                line-height: 30px;
                line-grid: create;
                line-snap: baseline;
                margin: 0;
            }
            .contain { line-snap: contain; }
            rt, rtc { font-size: 10px; }
            .big-rtc rtc { font-size: 12px; }
            .stack rt, .stack rtc { font-size: 8px; }
            .stack rtc { ruby-position: over; }
            .under-rt rt { font-size: 12px; ruby-position: under; }
            .over-rt rt { font-size: 12px; ruby-position: over; }
        </style>
        <body>
            <div id="single" class="box"><ruby>漢<rt>かん</rt></ruby></div>
            <div id="rtc-only" class="box big-rtc"><ruby>漢<rtc>かん</rtc></ruby></div>
            <div id="double" class="box"><ruby>漢<rt>かん</rt><rtc>カン</rtc></ruby></div>
            <div id="stacked" class="box stack"><ruby>漢<rt>かん</rt><rtc>カン</rtc></ruby></div>
            <div id="under" class="box contain under-rt"><ruby>漢<rt>かん</rt></ruby></div>
            <div id="over" class="box contain over-rt"><ruby>漢<rt>かん</rt></ruby></div>
            <div id="bopo-tone" class="box"><ruby>台<rt>ㄊㄞˊ</rt></ruby></div>
            <div id="bopo-plain" class="box"><ruby>胎<rt>ㄊㄞ</rt></ruby></div>
        </body></html>"#;
    let mut opts = base_options("spec/vertical-line-snap-ruby-variants.html");
    opts.viewport_width = 480.0;
    opts.viewport_height = 240.0;
    opts.resource_root = Some(fonts_dir.clone());
    let out = render_html(html, &fonts_dir, &opts).expect("竖排行网格注音变体回归测试应成功渲染");
    let body = &out.layout_dump.root.children[1];
    let width_of = |idx: usize| -> f64 { body.children[idx].rect.width };

    assert!(
        (width_of(0) - 30.0).abs() < 0.5,
        "单侧 50% <rt> 应锁定单格 30px，实得 {}",
        width_of(0)
    );
    assert!(
        (width_of(1) - 60.0).abs() < 0.5,
        "仅 <rtc>（rt_elem=None）超出单格时应跳升至 60px，实得 {}",
        width_of(1)
    );
    assert!(
        (width_of(2) - 60.0).abs() < 0.5,
        "双侧 <rt>+<rtc> 超出单格时应跳升至 60px，实得 {}",
        width_of(2)
    );
    assert!(
        (width_of(3) - 60.0).abs() < 0.5,
        "同侧叠放 <rt>+<rtc> 应累加厚度并跳升至 60px，实得 {}",
        width_of(3)
    );

    // `<rt style="ruby-position: under">` 与 `over` 均应识别 `<rt>` 自身 ruby-position 并按不同侧吸附。
    assert!(
        (width_of(4) - 45.0).abs() < 0.5 && (width_of(5) - 45.0).abs() < 0.5,
        "contain 模式下 32px 需求应按半格 15px 吸附至 45px：under={}, over={}",
        width_of(4),
        width_of(5)
    );
    let base_center_rel_x = |idx: usize| -> f64 {
        let div = &body.children[idx];
        let ruby = &div.children[0];
        let cl = &ruby.texts[0].clusters[0].rects[0];
        (cl.x + cl.width * 0.5) - div.rect.x
    };
    let under_cx = base_center_rel_x(4);
    let over_cx = base_center_rel_x(5);
    assert!(
        under_cx > over_cx + 8.0,
        "<rt style=\"ruby-position: under\"> 应将注音留白分配至左侧、基文偏右：under_cx={under_cx}, over_cx={over_cx}"
    );

    // 台湾直排注音含右侧声调副列 `ㄊㄞˊ`（×1.45）须跳升至 60px，无副列阴平 `ㄊㄞ` 保持 30px。
    assert!(
        (width_of(6) - 60.0).abs() < 0.5,
        "带声调副列的直排注音 ㄊㄞˊ 须计入 BOPOMOFO_SIDE_TONE_WIDTH_RATIO 并跳升至 60px，实得 {}",
        width_of(6)
    );
    assert!(
        (width_of(7) - 30.0).abs() < 0.5,
        "无声调副列的直排注音 ㄊㄞ 应保持单格 30px，实得 {}",
        width_of(7)
    );
}

#[test]
fn alreq_kashida_translucent_avoids_overlap_tiling_and_preserves_wide_gamut_source() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ar" dir="rtl"><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-family: var(--fl-font-arabic); font-size: 20px; }
            p { margin: 0; width: 280px; text-align: justify; text-justify: kashida; text-align-last: justify; }
            #alpha { color: rgba(18, 52, 86, 0.5); }
            #p3 { color: color(display-p3 1 0 0 / 0.5); }
        </style>
        <body>
            <p id="alpha">اللغة العربية الجميلة</p>
            <p id="p3">اللغة العربية الجميلة</p>
        </body></html>"#;
    let mut opts = base_options("spec/alreq-kashida-translucent-p3.html");
    opts.font_size_px = 20.0;
    opts.resource_root = Some(fonts_dir.clone());
    let (out, _fonts, frame) = render_parsed_frame(
        DomTree::parse_document(html),
        &fonts_dir,
        &opts,
        &Axes::default(),
    )
    .expect("半透明与广色域 Kashida 回归测试应成功渲染");

    // 1. 半透明文本（rgba alpha=0.5）下应走无重叠实心基线带 `FillRect`，不产生重叠平铺的 U+0640 GlyphRun。
    let alpha_color = [18_u8, 52, 86, 128];
    let alpha_fill_rects: Vec<_> = out
        .display_list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::FillRect { rect, color } if *color == alpha_color => Some(*rect),
            _ => None,
        })
        .collect();
    assert!(
        !alpha_fill_rects.is_empty(),
        "半透明 Kashida 必须输出无重叠实心基线带 FillRect"
    );
    // 同色文字的 GlyphRun 数量应只包含正文（不应再追加独立的平铺 U+0640 run）。
    let alpha_glyph_runs: usize = out
        .display_list
        .items
        .iter()
        .filter(|item| matches!(item, DisplayItem::GlyphRun { color, .. } if *color == alpha_color))
        .count();
    assert_eq!(
        alpha_glyph_runs, 1,
        "半透明 Kashida 不应使用重叠平铺 U+0640 GlyphRun，实得 run 数={alpha_glyph_runs}"
    );

    // 2. 广色域 `color(display-p3 1 0 0 / 0.5)` 下，帧命令中的基线带 `Command::Box` 必须保留广色域 `source`。
    let p3_glyph_source = frame.commands.iter().find_map(|cmd| match cmd {
        fl_engine::frame::Command::GlyphRun {
            source: Some(src), ..
        } => Some(*src),
        _ => None,
    });
    let expected_src = p3_glyph_source.expect("广色域文本 GlyphRun 应携带 source");
    let p3_kashida_boxes: usize = frame
        .commands
        .iter()
        .filter(|cmd| {
            matches!(
                cmd,
                fl_engine::frame::Command::Box {
                    source: Some(src),
                    widths: None,
                    ..
                } if *src == expected_src
            )
        })
        .count();
    assert!(
        p3_kashida_boxes >= 1,
        "广色域 Kashida 基线带 Command::Box 必须保留与文本一致的 source={expected_src:?}"
    );
}

fn optimal_probe(text: &str, css: &str) -> Vec<f64> {
    paragraph_line_widths(&optimal_paragraph(text, css))
}

fn optimal_paragraph(text: &str, css: &str) -> BoxNode {
    let html = format!(
        r#"<!doctype html><style>
        @font-face {{font-family: Probe; src:url("tests/corpus/assets/ahem.woff")}}
        body,p {{margin:0}} p {{font:16px/24px Probe;width:272px;{css}}}
        </style><body><p>{text}</p>"#
    );
    let dump = render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &base_options("spec/full-paragraph.html"),
    )
    .unwrap()
    .layout_dump;
    dump.root.children[1].children[0].clone()
}

#[test]
fn optimal_breaks_reach_first_line_beyond_64_lines_even_with_ruby() {
    // 每组共 30em，组间相邻的 12em 与 6em 不能同排。两行解只有
    // 17+12 与 13+16，非末行余白平方和分别为 25 与 17 平方 em。
    let text =
        "aaaaaa bbbbbb <ruby>ccc<rt>ccc</rt></ruby> dddddddddddd ".repeat(40) + "mmmmmm nnnnnn";
    for css in [
        "",
        "text-wrap-style:pretty",
        "text-wrap-style:balance",
        "white-space:pre-wrap",
        "white-space:break-spaces",
    ] {
        let widths = optimal_probe(&text, css);
        assert_eq!(widths.len(), 81, "{css}: {widths:?}");
        // 保留空白时行尾还有一个 16px 的空格矩形，pre-wrap 悬挂、break-spaces 占宽。
        let extra = if css.contains("white-space") { 16. } else { 0. };
        for pair in widths[..80].chunks_exact(2) {
            assert_eq!(pair, [208. + extra, 256. + extra], "{css}");
        }
    }
    assert_eq!(optimal_probe(&text, "text-wrap-style:stable")[0], 272.);
}

#[test]
fn block_hyphen_limits_apply_across_inline_style_changes() {
    for wrap in ["auto", "pretty", "balance", "stable"] {
        let css = format!("width:48px;text-wrap-style:{wrap}");
        for (deny, allow) in [
            ("hyphenate-limit-lines:0", "hyphenate-limit-lines:no-limit"),
            ("hyphenate-limit-last:always", "hyphenate-limit-last:none"),
        ] {
            let word = |rule| format!(r#"<span style="{rule}">aa&shy;bb</span>"#);
            assert_eq!(
                optimal_probe(&word(allow), &format!("{css};{deny}")),
                [64.],
                "{wrap} {deny}"
            );
            assert_eq!(
                optimal_probe(&word(deny), &format!("{css};{allow}")),
                [48., 32.],
                "{wrap} {allow}"
            );
        }
        let tail = "b".repeat(40);
        let word = format!(r#"aa&shy;<span style="font-size:1px">{tail}</span>"#);
        // 两种字号的簇顶不同，直接检查块高与下一段文字的起点。
        let p = optimal_paragraph(&word, &format!("{css};hyphenate-limit-last:always"));
        let unbroken = optimal_paragraph(&word, "white-space:nowrap");
        assert_eq!(p.rect.height, unbroken.rect.height, "{wrap}");
        assert_eq!(
            p.children[0].texts[0].clusters[0].rects[0].x - p.rect.x,
            32.,
            "{wrap}"
        );
    }
}

#[test]
fn wrapping_descendant_opts_back_into_whole_paragraph_optimization() {
    let words = "aaaaaa bbbbbb ccc dddddddddddd mmmmmm nnnnnn";
    let text = format!(r#"<span style="white-space:normal">{words}</span>"#);
    for parent in ["nowrap", "pre"] {
        let css = format!("white-space:{parent}");
        assert_eq!(optimal_probe(words, &css), [704.], "{parent}");
        assert_eq!(optimal_probe(&text, &css), [208., 256., 208.], "{parent}");
        let stable = format!("{css};text-wrap-style:stable");
        assert_eq!(optimal_probe(&text, &stable)[0], 272., "{parent}");
        let mixed = format!("aaaaaaaaaa&shy;bbbbbbbbbb<br>{text}");
        assert_eq!(
            optimal_probe(&mixed, &css),
            [320., 208., 256., 208.],
            "{parent}"
        );
        for outer in [&css, &stable] {
            let anywhere = format!("{outer};overflow-wrap:anywhere");
            for protected in [
                "aaaaaaaaaa&shy;bbbbbbbbbb",
                "aaaaaaaaaabbbbbbbbbb",
                "aaaaaaaaaa<i style='display:inline-block;width:16px'></i>bbbbbbbbb",
            ] {
                let mixed = format!("{protected}<br>{text}");
                assert_eq!(
                    optimal_probe(&mixed, &anywhere)[0],
                    320.,
                    "{outer}: {protected}"
                );
            }
        }
    }
}

#[test]
fn unavoidable_overflow_does_not_disable_the_rest_of_the_paragraph() {
    let text = "aaaaaaaaaaaaaaaaaaaa aaaaaa bbbbbb ccc dddddddddddd mmmmmm nnnnnn";
    assert_eq!(optimal_probe(text, ""), [320., 208., 256., 208.]);
}

#[test]
fn optimal_breaks_match_exhaustive_word_partitions() {
    // 独立枚举短段的全部分割，不依赖求解器、贪心行数或候选剪枝。
    for lengths in [
        [6, 6, 3, 12, 6, 6],
        [9, 4, 5, 3, 8, 5],
        [4, 2, 3, 7, 6, 8],
        [3, 4, 7, 3, 4, 7],
    ] {
        let text = lengths.map(|n| "a".repeat(n)).join(" ");
        let widths = optimal_probe(&text, "");
        let score = |lines: &[usize]| {
            // 以 1/3 em 为单位，平方后代价乘九，全程使用整数。
            let mut cost = 9 * 4 * 17 * lines.len();
            for &w in &lines[..lines.len() - 1] {
                cost += 9 * (17 - w) * (17 - w);
            }
            if lines.last() == lengths.last() {
                let shortfall = 17usize.saturating_sub(3 * lines.last().unwrap());
                cost += shortfall * shortfall;
            }
            cost
        };
        let mut best = usize::MAX;
        for mask in 0..32 {
            let mut lines = vec![lengths[0]];
            for (i, &n) in lengths[1..].iter().enumerate() {
                if mask & (1 << i) != 0 {
                    lines.push(n);
                } else {
                    *lines.last_mut().unwrap() += 1 + n;
                }
            }
            if lines.iter().all(|&n| n <= 17) {
                best = best.min(score(&lines));
            }
        }
        let actual: Vec<_> = widths.iter().map(|w| (w / 16.) as usize).collect();
        assert_eq!(score(&actual), best, "{text}: {actual:?}");
    }
}

#[test]
fn default_korean_prefers_whole_eojeols_and_keeps_a_short_suffix_attached() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ko-KR"><link rel="stylesheet" href="fonts.css">
        <style>body{margin:0;font:16px/22px var(--fl-font-hangul)} p{margin:0;width:90px}</style>
        <body><p>한국어는 한국어를 배웁니다</p><p>가나다라마바사</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ko-auto.html"))
        .unwrap()
        .layout_dump;
    let ps = &dump.root.children[1].children;
    for word in split_clusters_by_space(&ps[0].texts[0].clusters) {
        assert!(word.iter().all(|c| c.rects[0].y == word[0].rects[0].y));
    }
    let long = &ps[1].texts[0].clusters;
    assert!(long[0].rects[0].y < long[6].rects[0].y);
    assert_eq!(long[5].rects[0].y, long[6].rects[0].y);
}

#[test]
fn ruby_cannot_borrow_space_from_another_line_or_latin_text() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{margin:0;font-family:var(--fl-font-japanese);font-size:20px;text-autospace:no-autospace}
        p{margin:0}rt{font-size:10px}p:first-child{width:67px}</style>
        <body><p>漢<ruby>承<rt>うけたまわ</rt></ruby>る</p><p><ruby>承<rt>うけたまわ</rt></ruby>A</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/overhang-break.html"))
        .unwrap()
        .layout_dump;
    let ps = &dump.root.children[1].children;
    // 漢 20px + 注音 50px。借用下一行「る」的 5px 会误判 67px 足以容纳两者。
    let first = &ps[0];
    assert!(first.children[0].rect.y > first.texts[0].clusters[0].rects[0].y);
    let latin = &ps[1];
    let ruby = latin.children[0].rect;
    assert_eq!(latin.texts[0].clusters[0].rects[0].x, ruby.x + ruby.width);
}

#[test]
fn tabs_and_forced_breaks_do_not_suspend_optimization() {
    let phrase = "aaaaaa bbbbbb ccc dddddddddddd mmmmmm nnnnnn";
    let text = format!("a\tb<br>{phrase}<br>{phrase}");
    let widths = optimal_probe(&text, "white-space:pre-wrap;tab-size:4");
    assert_eq!(widths, [80., 224., 272., 208., 224., 272., 208.]);
}

#[test]
fn body_punctuation_defaults_follow_language_and_inherited_opt_out() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{margin:0;font-family:var(--fl-font-japanese);font-size:20px;line-height:24px}
        p{width:80px;margin:0}section{hanging-punctuation:none}</style>
        <body><p>あいうえ。</p><p lang="en">あいうえ。</p><section><p>あいうえ。</p>
        <p style="hanging-punctuation:allow-end">あいうえ。</p></section></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ja-default-hanging.html"))
        .unwrap()
        .layout_dump;
    let body = &dump.root.children[1].children;
    assert_eq!(body[0].rect.height, 24.);
    assert_eq!(body[1].rect.height, 48.);
    assert_eq!(body[2].children[0].rect.height, 48.);
    assert_eq!(body[2].children[1].rect.height, 24.);
}

#[test]
fn emergency_breaks_are_optimized_without_splitting_short_words() {
    // 20 字母的词必须断一次。前面已有 6 字母短词，后面有两个短词。
    // 可通过在长词中部断一次同时排满前两行，不应只考虑贪心预排给出的第 17 字断点。
    let text = "aaaaaa bbbbbbbbbbbbbbbbbbbb cccccc dddddddddddd";
    for css in ["overflow-wrap:anywhere", "overflow-wrap:break-word"] {
        assert_eq!(optimal_probe(text, css), [272., 272., 192.], "{css}");
    }
}

#[test]
fn whole_paragraph_path_is_used_for_vertical_floats_and_first_line() {
    let text = "aaaaaa bbbbbb ccc dddddddddddd mmmmmm nnnnnn";
    let html = format!(
        r#"<!doctype html><style>
        @font-face {{font-family: Probe;src:url("tests/corpus/assets/ahem.woff")}}
        body,p {{margin:0;font:16px/24px Probe}}
        #h {{width:272px}} #h::first-line {{color:red}}
        #v {{height:288px;writing-mode:vertical-lr;text-orientation:sideways}}
        i {{float:left;height:16px;width:100px}}
        </style><body><p id="h">{text}</p><p id="v"><i></i>{text}</p>"#
    );
    let dump = render_html(
        &html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &base_options("spec/optimal-entries.html"),
    )
    .unwrap()
    .layout_dump;
    let ps = &dump.root.children[1].children;
    assert_eq!(paragraph_line_widths(&ps[0]), [208., 256., 208.]);
    let clusters = &ps[1].texts[0].clusters;
    let a = clusters[0].rects[0];
    let c = clusters[14].rects[0];
    let d = clusters[18].rects[0];
    assert!(c.x > a.x, "浮动旁的首列应在第三个词之前折列");
    assert_eq!(c.x, d.x);
}

#[test]
fn vertical_auto_hyphenation_shapes_only_selected_marks_and_keeps_source_clusters() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for mode in ["vertical-rl", "vertical-lr"] {
        let html = format!(
            r#"<!doctype html><html lang="en"><link rel="stylesheet" href="fonts.css">
        <style>body{{margin:0;font:20px/26px var(--fl-font-latin)}}
        p{{writing-mode:{mode};height:94px;hyphenate-character:"X";hyphens:auto;color:#112233}}
        .off{{hyphenate-limit-lines:0;color:#442233}}span{{color:#119988}}</style>
        <body><p>internationalization</p><p class="off">internationalization</p><span>X</span>"#
        );
        let frame = render_html(&html, &fonts, &base_options("spec/vertical-auto.html")).unwrap();
        let xid = glyph_ids_with_color(&frame.display_list, [17, 153, 136, 255])[0];
        let active = glyph_ids_with_color(&frame.display_list, [17, 34, 51, 255]);
        let off = glyph_ids_with_color(&frame.display_list, [68, 34, 51, 255]);
        assert!(active.contains(&xid), "{mode}: {active:?}");
        assert!(!off.contains(&xid));
        let body = &frame.layout_dump.root.children[1];
        let cols = |p: &BoxNode| {
            dedup_sorted_coords(
                p.texts[0]
                    .clusters
                    .iter()
                    .flat_map(|c| c.rects.iter().map(|r| r.x))
                    .collect(),
                1.,
            )
        };
        assert!(cols(&body.children[0]).len() >= 2);
        assert_eq!(cols(&body.children[1]).len(), 1);
        assert_eq!(
            body.children[0].texts[0].clusters.len(),
            "internationalization".len()
        );
    }
}

#[test]
fn justified_japanese_compresses_punctuation_before_mixed_spacing() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>body{font:20px/30px var(--fl-font-japanese);margin:0}p{margin:0;text-align:justify;width:77px}p.off{text-spacing-trim:space-all}</style>
    <body><p>春。夏秋</p><p class="off">春。夏秋</p>"#;
    let frame = render_html(html, &fonts, &base_options("spec/compression.html")).unwrap();
    let p = &frame.layout_dump.root.children[1].children;
    let c = &p[0].texts[0].clusters;
    assert_eq!(c[0].rects[0].y, c[3].rects[0].y);
    assert!((c[1].rects[0].width - 17.).abs() < 0.02, "{c:?}");
    let c = &p[1].texts[0].clusters;
    assert_ne!(c[0].rects[0].y, c[3].rects[0].y);
}

#[test]
fn emphasis_crossing_an_inline_element_marks_one_akshara() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for mode in ["horizontal-tb", "vertical-rl"] {
        let html = format!(
            r#"<!doctype html><html lang="hi"><link rel="stylesheet" href="fonts.css">
        <style>p{{writing-mode:{mode};font:32px var(--fl-font-devanagari);text-emphasis:'x' #e03030}}</style>
        <body><p>क्<span>ष</span></p>"#
        );
        let frame =
            render_html(&html, &fonts, &base_options("spec/emphasis-akshara.html")).unwrap();
        assert_eq!(
            glyph_ids_with_color(&frame.display_list, [224, 48, 48, 255]).len(),
            1,
            "{mode}"
        );
    }
}

#[test]
fn horizontal_bopomofo_reserves_a_side_column_and_obeys_explicit_over() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="zh-TW"><link rel="stylesheet" href="fonts.css"><style>
    body{font:24px/36px var(--fl-font-han-traditional);margin:0}p{margin:0} .over{ruby-position:over}
    </style><body><p><ruby>子<rt>ㄗˇ</rt>的<rt>˙ㄉㄜ</rt></ruby>文</p><p><ruby class="over">子<rt>ㄗˇ</rt></ruby></p>"#;
    let frame = render_html(html, &fonts, &base_options("spec/horizontal-bopomofo.html")).unwrap();
    let rows = &frame.layout_dump.root.children[1].children;
    let ruby = &rows[0].children[0];
    let base = ruby.texts[0].clusters[0].rects[0];
    let tracks = &ruby.children;
    let letters = &tracks[0].texts[0].clusters;
    let letter = letters[0].rects[0];
    let tone = letters[1].rects[0];
    assert!(
        letter.x >= base.x + base.width - 0.02 && tone.x > letter.x,
        "{base:?} {letter:?} {tone:?}"
    );
    assert!(tone.x + tone.width <= ruby.texts[1].clusters[0].rects[0].x + 0.02);
    let neutral = &tracks[1].texts[0].clusters;
    assert!(neutral[0].rects[0].y < neutral[1].rects[0].y);
    assert!(
        neutral[2].rects[0].x + neutral[2].rects[0].width
            <= rows[0].texts[0].clusters[0].rects[0].x + 0.02
    );
    let over = &rows[1].children[0];
    assert!(
        over.children[0].texts[0].clusters[0].rects[0].y < over.texts[0].clusters[0].rects[0].y
    );
}

#[test]
fn first_line_cost_uses_regular_font_for_all_successor_lines() {
    // 首行按 20px 只能放 12 字，后续按 16px 可放 15 字。若把 20px 误用于全段，
    // 会选择 8、7、8 字的三行解。正确切分只需 11、13 字两行。
    let html = r#"<!doctype html><style>@font-face{font-family:T;src:url("tests/corpus/assets/ahem.woff")}
    body,p{margin:0}p{width:240px;font:16px/24px T}p::first-line{font-size:20px}</style>
    <body><p>aa bb cc dd eeee ffffffff</p>"#;
    let frame = render_html(
        html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &base_options("spec/first-line-cost.html"),
    )
    .unwrap();
    assert_eq!(
        paragraph_line_widths(&frame.layout_dump.root.children[1].children[0]),
        [220., 208.]
    );
}

#[test]
fn ruby_borrows_one_reading_em_only_with_room_on_both_sides_or_start_alignment() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{margin:0;font-family:var(--fl-font-japanese);font-size:20px}
        p{margin:0}rt{font-size:10px}.start ruby{ruby-align:start}.off ruby{ruby-overhang:none}</style>
        <body><p>あ<ruby>承<rt>うけたまわ</rt></ruby>る</p><p class="start"><ruby>承<rt>うけたまわ</rt></ruby>る</p>
        <p class="off">あ<ruby>承<rt>うけたまわ</rt></ruby>る</p><p class="off start"><ruby>承<rt>うけたまわ</rt></ruby>る</p></body>"#;
    let mut opts = base_options("spec/ruby-both.html");
    opts.font_size_px = 20.;
    let dump = render_html(html, &fonts, &opts).unwrap().layout_dump;
    let ps = &dump.root.children[1].children;
    // 以同一字体关闭探出后的实测位置为基准，保留假名的字偶调整。
    let after = |i: usize| ps[i].texts.last().unwrap().clusters[0].rects[0].x;
    assert_eq!(after(2) - after(0), 20.);
    assert_eq!(after(3) - after(1), 10.);
}

#[test]
fn justified_ruby_lines_share_space_between_columns_on_both_axes() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{margin:0;font:20px var(--fl-font-japanese)}
        p{margin:0;width:120px;height:120px;text-align:justify;text-align-last:justify}
        .v{writing-mode:vertical-rl}rt{font-size:10px}</style>
        <body><p>前<ruby>東<rt>とう</rt></ruby><ruby>京<rt>きょ</rt></ruby>後</p>
        <p class="v">前<ruby>東<rt>とう</rt></ruby><ruby>京<rt>きょ</rt></ruby>後</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ruby-justify.html"))
        .unwrap()
        .layout_dump;
    for (i, p) in dump.root.children[1].children.iter().enumerate() {
        let first = p.texts[0].clusters[0].rects[0];
        let last = p.texts[1].clusters[0].rects[0];
        let length = if i == 0 {
            last.x + last.width - first.x
        } else {
            last.y + last.height - first.y
        };
        assert!(
            (length - 120.).abs() <= 1. / 64.,
            "轴 {i} 的实际长度为 {length}"
        );
    }
}

#[test]
fn ruby_and_plain_lines_align_the_same_hanging_edges() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>body{margin:0;font:20px var(--fl-font-japanese)}
    p{width:160px;margin:0;padding:0 30px;hanging-punctuation:first last}rt{font-size:10px}
    .right{text-align:right}</style><body>
    <p>「東京」</p><p>「<ruby>東京<rt>とうきょう</rt></ruby>」</p>
    <p class="right">「東京」</p><p class="right">「<ruby>東京<rt>とうきょう</rt></ruby>」</p>
    </body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ruby-hang.html"))
        .unwrap()
        .layout_dump;
    let ps = &dump.root.children[1].children;
    assert_eq!(
        ps[0].texts[0].clusters[0].rects[0].x,
        ps[1].texts[0].clusters[0].rects[0].x
    );
    assert_eq!(
        ps[2].texts[0].clusters[3].rects[0].x,
        ps[3].texts[1].clusters[0].rects[0].x
    );
}

#[test]
fn balance_chooses_internal_ruby_breaks_with_the_rest_of_the_paragraph() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>body{margin:0;font:20px/2 var(--fl-font-japanese)}
    p{margin:0;width:80px;text-wrap-style:balance}rt{font-size:10px}
    .v{writing-mode:vertical-rl;height:80px;width:auto}</style><body>
    <p><ruby>東西南北山川<rt>あいうえおかきくけこさし</rt></ruby></p>
    <p class="v"><ruby>東西南北山川<rt>あいうえおかきくけこさし</rt></ruby></p>
    <p>前<ruby>東西南北山<rt>あいうえおかきくけこ</rt></ruby></p>
    </body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/joint-ruby.html"))
        .unwrap()
        .layout_dump;
    for (i, p) in dump.root.children[1].children.iter().enumerate() {
        let ruby = &p.children[0];
        let expected = if i == 2 { 2 } else { 3 };
        for (n, track) in [(expected, ruby), (2 * expected, &ruby.children[0])] {
            let coords: Vec<_> = track.texts[0]
                .clusters
                .iter()
                .map(|c| {
                    assert_eq!(c.rects.len(), 1);
                    if i == 1 {
                        c.rects[0].x
                    } else {
                        c.rects[0].y
                    }
                })
                .collect();
            assert_eq!(
                coords.iter().take_while(|&&x| x == coords[0]).count(),
                n,
                "段落 {i}，坐标 {coords:?}"
            );
            assert!(coords[n..].iter().all(|&x| x == coords[n]));
        }
    }
}

#[test]
fn first_line_resumes_inside_ruby_without_repeating_the_first_fragment() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>body{margin:0;font:20px/2 var(--fl-font-japanese)}
    p{margin:0;width:80px;text-wrap-style:balance}p::first-line{color:blue}rt{font-size:10px}</style>
    <body><p><ruby>東西南北山川<rt>あいうえおかきくけこさし</rt></ruby></p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/joint-first.html"))
        .unwrap()
        .layout_dump;
    let ruby = &dump.root.children[1].children[0].children[0];
    for track in [ruby, &ruby.children[0]] {
        for c in &track.texts[0].clusters {
            assert_eq!(c.rects.len(), 1, "{c:?}");
        }
    }
}

#[test]
fn long_three_track_ruby_keeps_all_clusters_through_more_than_64_lines() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = format!(
        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{{margin:0;font:20px/3 var(--fl-font-japanese)}}
        p{{margin:0;width:40px;text-wrap-style:balance}}rt,rtc{{font-size:10px}}</style>
        <body><p><ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby></p></body>"#,
        "東西".repeat(65),
        "あいうえ".repeat(65),
        "かきくけ".repeat(65)
    );
    let dump = render_html(&html, &fonts, &base_options("spec/long-three.html"))
        .unwrap()
        .layout_dump;
    let ruby = &dump.root.children[1].children[0].children[0];
    for (track, step) in [(ruby, 2), (&ruby.children[0], 4), (&ruby.children[1], 4)] {
        let clusters = &track.texts[0].clusters;
        assert_eq!(clusters.len(), 65 * step);
        let mut prev = None;
        for line in clusters.chunks_exact(step) {
            let y = line[0].rects[0].y;
            assert!(prev.is_none_or(|p| p < y));
            assert!(line.iter().all(|c| c.rects.len() == 1 && c.rects[0].y == y));
            prev = Some(y);
        }
    }
}

#[test]
fn unavoidable_ruby_overflow_is_minimized_across_all_tracks() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    // 两个基字最多分两行。12 个 10px 注音字在 40px 栏内不可避免地超宽。
    // 6 + 6 的超宽平方和为 800，优于只把放得下的 4 个字留在首行的 1600。
    for wrap in ["auto", "pretty", "balance"] {
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:20px/3 var(--fl-font-japanese)}}
            p{{margin:0;width:40px;text-wrap-style:{wrap}}}rt,rtc{{font-size:10px}}
            p:nth-child(2){{writing-mode:vertical-rl;width:160px;height:40px}}
            p:nth-child(3)::first-line{{color:blue}}</style>
            <body><p><ruby>東西<rt>あいうえおかきくけこさし</rt></ruby></p>
            <p><ruby>東西<rt>あいうえおかきくけこさし</rt></ruby></p>
            <p><ruby>東西<rt>あいうえおかきくけこさし</rt><rtc>南北</rtc></ruby></p></body>"#
        );
        let dump = render_html(&html, &fonts, &base_options("spec/overflow-ruby.html"))
            .unwrap()
            .layout_dump;
        let ps = &dump.root.children[1].children;
        assert_eq!(ps.len(), 3);
        for (p, node) in ps.iter().enumerate() {
            let ruby = &node.children[0];
            let cs = &ruby.children[0].texts[0].clusters;
            let line = |i: usize| {
                if p == 1 {
                    cs[i].rects[0].x
                } else {
                    cs[i].rects[0].y
                }
            };
            assert_eq!(cs.len(), 12);
            assert_ne!(line(0), line(6), "{wrap} 段 {p}");
            for (i, c) in cs.iter().enumerate() {
                assert_eq!(c.rects.len(), 1);
                assert_eq!(line(i), line(i / 6 * 6), "{wrap} 段 {p} 第 {i} 字");
            }
        }
    }
}

#[test]
fn unequal_ruby_tracks_match_exhaustive_two_line_cost() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    // 以半个基文字为单位，三轨总长分别为 10、13、7，行宽为 8。
    // 主注音至少需要两行，穷举全部 4×12×6 个内部断点组合。
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>body{margin:0;font:20px/3 var(--fl-font-japanese)}
    p{margin:0;width:80px;text-wrap-style:balance}rt,rtc{font-size:10px}</style>
    <body><p><ruby>東西南北山<rt>あいうえおかきくけこさしす</rt><rtc>たちつてとなに</rtc></ruby></p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/unequal-ruby.html"))
        .unwrap()
        .layout_dump;
    let ruby = &dump.root.children[1].children[0].children[0];
    let first = [ruby, &ruby.children[0], &ruby.children[1]].map(|track| {
        let cs = &track.texts[0].clusters;
        let y = cs[0].rects[0].y;
        let n = cs.iter().take_while(|c| c.rects[0].y == y).count();
        assert!(n > 0 && n < cs.len());
        assert!(cs[n..].iter().all(|c| c.rects[0].y == cs[n].rects[0].y));
        n
    });
    let score = |[b, a, c]: [usize; 3]| {
        let left = (2 * b).max(a).max(c);
        let right = (10 - 2 * b).max(13 - a).max(7 - c);
        if left > 8 || right > 8 {
            return usize::MAX;
        }
        (8 - left).pow(2) + (8 - right).pow(2) + 16 * (left + right - 13)
    };
    let mut best = usize::MAX;
    for b in 1..5 {
        for a in 1..13 {
            for c in 1..7 {
                best = best.min(score([b, a, c]));
            }
        }
    }
    assert_eq!(best, 5);
    assert_eq!(score(first), best, "三轨断点 {first:?}");
}

#[test]
fn unequal_three_track_ruby_balances_more_than_64_lines_without_dropping_a_tail() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    // 副注音仅多一个字，但全部断点直积超过八百万。总宽至少 66 行，
    // 每行三轨都必须推进，不能把第 261 个注音单独留在最后一行。
    for mode in ["auto", "balance"] {
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:20px/3 var(--fl-font-japanese)}}
            p{{margin:0;width:40px;text-wrap-style:{mode}}}rt,rtc{{font-size:10px}}</style>
            <body><p><ruby>{}<rt>{}</rt><rtc>{}こ</rtc></ruby></p></body>"#,
            "東西".repeat(65),
            "あいうえ".repeat(65),
            "かきくけ".repeat(65)
        );
        let dump = render_html(&html, &fonts, &base_options("spec/unequal-long-three.html"))
            .unwrap()
            .layout_dump;
        let ruby = &dump.root.children[1].children[0].children[0];
        for (track, count, cap) in [
            (ruby, 130, 2),
            (&ruby.children[0], 260, 4),
            (&ruby.children[1], 261, 4),
        ] {
            let clusters = &track.texts[0].clusters;
            assert_eq!(clusters.len(), count);
            assert!(clusters.iter().all(|c| c.rects.len() == 1));
            let rows = clusters
                .chunk_by(|a, b| a.rects[0].y == b.rects[0].y)
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 66, "{mode}");
            assert!(rows.iter().all(|row| row.len() <= cap));
        }
    }
}

#[test]
fn korean_stacked_particles_keep_a_stem_syllable_in_both_writing_modes() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ko-KR"><link rel="stylesheet" href="fonts.css">
      <style>body{margin:0;font:16px/22px var(--fl-font-hangul)}p{margin:0;width:92px}
      p:last-child{writing-mode:vertical-rl;height:100px;width:200px}</style>
      <body><p>서울대학교에서부터</p><p>서울대학교에서부터</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ko-stacked.html"))
        .unwrap()
        .layout_dump;
    for (axis, p) in dump.root.children[1].children.iter().enumerate() {
        let cs = &p.texts[0].clusters;
        let line = |i: usize| {
            if axis == 0 {
                cs[i].rects[0].y
            } else {
                cs[i].rects[0].x
            }
        };
        assert_eq!(cs.len(), 9);
        assert_ne!(line(0), line(8));
        assert!(
            (4..9).all(|i| line(i) == line(8)),
            "复合助词须和词干末字同排，方向 {axis}"
        );
    }
}

#[test]
fn korean_particle_chains_cross_inlines_and_preserve_author_breaks() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ko"><link rel="stylesheet" href="fonts.css">
      <style>body{margin:0;font:16px/22px var(--fl-font-hangul)}p{margin:0;width:92px}
      .any{line-break:anywhere}.all{word-break:break-all}</style>
      <body><p>서울대학교<span>에서</span>부터는</p><p>서울대학교에서부터는</p><p class="any">서울대학교에서부터는</p><p class="all">서울대학교에서부터는</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ko-stacked-inline.html"))
        .unwrap()
        .layout_dump;
    let ps = &dump.root.children[1].children;
    let y = |cs: &[Cluster], i: usize| cs[i].rects[0].y;
    let split = &ps[0];
    let last = y(&split.texts[0].clusters, 4);
    assert_ne!(y(&split.texts[0].clusters, 0), last);
    for t in [&split.children[0].texts[0], &split.texts[1]] {
        assert!(t.clusters.iter().all(|c| c.rects[0].y == last));
    }
    let decomposed = &ps[1].texts[0].clusters;
    assert_ne!(y(decomposed, 0), y(decomposed, 4));
    assert!(decomposed[4..]
        .iter()
        .all(|c| c.rects[0].y == y(decomposed, 4)));
    for p in &ps[2..] {
        let cs = &p.texts[0].clusters;
        assert_eq!(y(cs, 0), y(cs, 5));
        assert_ne!(y(cs, 5), y(cs, 6));
    }
}

#[test]
fn japanese_numeric_runs_are_protected_at_emergency_breaks_in_both_axes() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{margin:0;font:20px/30px var(--fl-font-japanese)}
      p{margin:0;width:40px;overflow-wrap:anywhere}p:nth-child(even){writing-mode:vertical-rl;height:40px;width:200px}</style>
      <body><p>漢１２３４字</p><p>漢１２３４字</p><p>漢123456字</p><p>漢123456字</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ja-digit-sequence.html"))
        .unwrap()
        .layout_dump;
    for (idx, p) in dump.root.children[1].children.iter().enumerate() {
        let cs = &p.texts[0].clusters;
        let line = |i: usize| {
            if idx % 2 == 0 {
                cs[i].rects[0].y
            } else {
                cs[i].rects[0].x
            }
        };
        assert_ne!(line(0), line(1));
        assert!(
            (1..cs.len() - 1).all(|i| line(i) == line(1)),
            "连数字在第 {idx} 段被拆开"
        );
        assert_ne!(line(1), line(cs.len() - 1));
    }
}

#[test]
fn japanese_justification_preserves_internal_numeric_advances() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
      <style>body{margin:0;font:20px/30px var(--fl-font-japanese)}
      p{margin:0;width:380px;text-autospace:no-autospace}
      p+p{text-align:justify;text-align-last:justify;text-justify:inter-character}</style>
      <body><p>漢１，２３４．５６字文</p><p>漢１，２３４．５６字文</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/ja-digit-justify.html"))
        .unwrap()
        .layout_dump;
    let ps = &dump.root.children[1].children;
    let x = |p: usize, i: usize| ps[p].texts[0].clusters[i].rects[0].x;
    assert!(x(1, 10) > x(0, 10) + 20.);
    for i in 2..=8 {
        assert!(
            ((x(0, i) - x(0, 1)) - (x(1, i) - x(1, 1))).abs() < 1. / 64.,
            "连数字内部第 {i} 处被扩张"
        );
    }
}

#[test]
fn justified_rivers_keep_distinct_incoming_lines_at_the_same_break() {
    // 枚举 512 种词间分割后，纯余白最小解是 2/5/8/10（339）。
    // 计入相邻行扩张词距的交集平方后，该解升至 351.5，3/5/8/10 为 347.75。
    // 在第 5 词处只保留当前最低分，会丢掉后者。
    let words = [6, 3, 3, 4, 5, 3, 7, 2, 7, 3]
        .map(|n| "a".repeat(n))
        .join(" ");
    let letters = |text: &str, css: &str| {
        let p = optimal_paragraph(text, css);
        let mut rows = std::collections::BTreeMap::new();
        for c in p.texts.iter().flat_map(|run| &run.clusters) {
            if c.text == "a" {
                let r = c.rects[0];
                let pos = if css.contains("vertical-rl") {
                    -r.x
                } else {
                    r.y
                };
                *rows.entry(pos.round() as i32).or_insert(0) += 1;
            }
        }
        rows.into_values().collect::<Vec<_>>()
    };
    assert_eq!(letters(&words, "text-align:left"), [9, 12, 12, 10]);
    assert_eq!(
        letters(&words, "text-align:justify;text-justify:none"),
        [9, 12, 12, 10]
    );
    assert_eq!(letters(&words, "text-align:justify"), [12, 9, 12, 10]);

    for css in [
        "text-align:justify;direction:rtl;unicode-bidi:bidi-override",
        "text-align:justify;text-wrap-style:pretty",
        "text-align:justify;text-wrap-style:balance",
        "text-align:justify;text-align-last:justify",
        "text-align:justify;writing-mode:vertical-rl;height:272px;width:auto;text-orientation:sideways",
    ] {
        assert_eq!(letters(&words, css), [12, 9, 12, 10], "{css}");
    }
    // 末尾增加足够多的满行词。第一个词无法并入上一行，前缀仍须保留两种到达路径。
    let long = words + &" aaaaaaaaaaaaaaaaa".repeat(70);
    let rows = letters(&long, "text-align:justify");
    assert_eq!(rows.len(), 74);
    assert_eq!(&rows[..4], [12, 9, 12, 10]);
}

#[test]
fn hyphen_ladder_compares_overflow_across_the_whole_word() {
    // 5em 行宽，连续断字上限为一行。第一个断点产生 3+8em，
    // 第二个断点产生 6+5em。后者溢出 1em，前者溢出 3em。
    let word = "aa&shy;bbb&shy;ccccc";
    for mode in ["auto", "pretty", "balance"] {
        let css = format!("width:80px;hyphenate-limit-lines:1;text-wrap-style:{mode}");
        assert_eq!(optimal_probe(word, &css), [96., 80.], "{mode}");
        let long = format!("{word}{}", " aaaaa".repeat(70));
        let rows = optimal_probe(&long, &css);
        assert_eq!(rows.len(), 72);
        assert_eq!(&rows[..2], [96., 80.], "{mode}");
    }
}

#[test]
fn hyphen_ladder_overflow_matches_all_legal_partitions() {
    // 独立枚举所有词内切分。单词内每个选中的断点都产生一行连续断字。
    for lengths in [
        [2, 3, 2, 3, 5],
        [3, 1, 4, 2, 4],
        [4, 5, 1, 1, 3],
        [1, 1, 1, 1, 8],
        [2, 2, 2, 2, 2],
    ] {
        let word = lengths.map(|n| "a".repeat(n)).join("&shy;");
        for limit in 0..=3 {
            for width in [3, 5, 7] {
                let mut best = usize::MAX;
                for mask in 0u32..16 {
                    if mask.count_ones() > limit {
                        continue;
                    }
                    let mut used = 0;
                    let mut cost = 0;
                    for (i, n) in lengths.iter().enumerate() {
                        used += n;
                        if mask & (1 << i) != 0 {
                            cost += (used + 1usize).saturating_sub(width).pow(2);
                            used = 0;
                        }
                    }
                    best = best.min(cost + used.saturating_sub(width).pow(2));
                }
                let css = format!("width:{}px;hyphenate-limit-lines:{limit}", width * 16);
                let rows = optimal_probe(&word, &css);
                assert!(rows.len() <= limit as usize + 1, "{word} {css} {rows:?}");
                let actual: usize = rows
                    .iter()
                    .map(|w| ((*w / 16.) as usize).saturating_sub(width).pow(2))
                    .sum();
                assert_eq!(actual, best, "{word} {css} {rows:?}");
            }
        }
    }
}

#[test]
fn embedded_ruby_keeps_every_track_with_indent_and_first_line() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for mode in ["auto", "pretty", "balance"] {
        for axis in ["width:160px", "height:160px;writing-mode:vertical-rl"] {
            let html = format!(
                r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:16px/3 var(--fl-font-japanese)}}
            p{{margin:0;{axis};text-indent:16px;text-wrap-style:{mode}}}
            p::first-line{{color:blue}}rt,rtc{{font-size:8px}}</style>
            <body><p>前文<ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby>後文</p></body>"#,
                "東".repeat(80),
                "あ".repeat(160),
                "か".repeat(161)
            );
            let dump = render_html(&html, &fonts, &base_options("spec/embedded-rtc.html"))
                .unwrap()
                .layout_dump;
            let p = &dump.root.children[1].children[0];
            let ruby = &p.children[0];
            for (track, count) in [
                (ruby, 80),
                (&ruby.children[0], 160),
                (&ruby.children[1], 161),
            ] {
                let cs = &track.texts[0].clusters;
                assert_eq!(cs.len(), count);
                assert!(cs.iter().all(|c| c.rects.len() == 1));
                let row = |c: &Cluster| {
                    if axis.starts_with("width") {
                        c.rects[0].y
                    } else {
                        c.rects[0].x
                    }
                };
                assert_ne!(row(&cs[0]), row(cs.last().unwrap()), "{mode} {axis}");
            }
            assert_eq!(p.texts.iter().map(|t| t.clusters.len()).sum::<usize>(), 4);
        }
    }
}

#[test]
fn float_after_split_ruby_stays_after_the_last_fragment() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for vertical in [false, true] {
        let axis = if vertical {
            "height:96px;writing-mode:vertical-lr"
        } else {
            "width:96px"
        };
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body,p{{margin:0;{axis};font:16px/48px var(--fl-font-japanese)}}
        i{{float:left;width:16px;height:16px}}rt{{font-size:8px}}</style>
        <body><p>前<ruby>{}<rt>{}</rt></ruby><i></i>後文</p>"#,
            "東".repeat(20),
            "あ".repeat(40)
        );
        let dump = render_html(&html, &fonts, &base_options("spec/ruby-anchor.html"))
            .unwrap()
            .layout_dump;
        let p = &dump.root.children[1].children[0];
        let cs = &p.children[0].texts[0].clusters;
        let last = cs.last().unwrap().rects[0];
        let float = p.children[1].rect;
        let (a, b) = if vertical {
            (float.x, last.x)
        } else {
            (float.y, last.y)
        };
        assert!(
            b >= 3. * 48. && a + 48. > b,
            "浮动位置 {float:?}，末字 {last:?}"
        );
    }
}

#[test]
fn embedded_unequal_ruby_tracks_fit_the_projected_lines() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for vertical in [false, true] {
        let axis = if vertical {
            "height:160px;writing-mode:vertical-rl"
        } else {
            "width:160px"
        };
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{{margin:0;font:16px/3 var(--fl-font-japanese)}}
        p{{margin:0;{axis};text-indent:16px;text-wrap-style:balance}}
        rt,rtc{{font-size:9px}}</style>
        <body><p>前文<ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby>後文</p>"#,
            "東".repeat(80),
            "あ".repeat(160),
            "か".repeat(161)
        );
        let dump = render_html(&html, &fonts, &base_options("spec/nonintegral-rtc.html"))
            .unwrap()
            .layout_dump;
        let ruby = &dump.root.children[1].children[0].children[0];
        let mut rows = Vec::new();
        for (track, count, step) in [
            (ruby, 80, 16),
            (&ruby.children[0], 160, 9),
            (&ruby.children[1], 161, 9),
        ] {
            let cs = &track.texts[0].clusters;
            assert_eq!(cs.len(), count);
            assert!(cs.iter().all(|c| c.rects.len() == 1));
            let line = |c: &Cluster| if vertical { c.rects[0].x } else { c.rects[0].y };
            rows.push(
                cs.chunk_by(|a, b| line(a) == line(b))
                    .map(|row| row.len() * step)
                    .collect::<Vec<_>>(),
            );
        }
        // 每行最多 17 个注音字。首尾邻字与缩进占用 48 和 32 px，
        // 十行可容纳 12 + 8*17 + 14 个字，九行必然不足。
        assert!(rows.iter().all(|row| row.len() == 10), "{rows:?}");
        for i in 0..10 {
            let capacity = match i {
                0 => 112,
                9 => 128,
                _ => 160,
            };
            assert!(
                rows[0][i] <= rows[2][i] && rows[1][i] <= rows[2][i] && rows[2][i] <= capacity,
                "{rows:?}"
            );
        }
    }
}

// 不依赖求解器内部的断点、宽度表、剪枝或试排。每条轨上的每个
// 字间隙可选或不选，枚举所有非空分片后仅配对行数相等的方案。
fn partitions(n: usize) -> Vec<Vec<usize>> {
    (0..1 << (n - 1))
        .map(|mask: usize| {
            let mut prev = 0;
            let mut pieces = Vec::new();
            for i in 1..=n {
                if i == n || mask & (1 << (i - 1)) != 0 {
                    pieces.push(i - prev);
                    prev = i;
                }
            }
            pieces
        })
        .collect()
}

fn ruby_counts(node: &BoxNode, vertical: bool) -> Vec<usize> {
    let cs = &node.texts[0].clusters;
    assert!(cs.iter().all(|c| c.rects.len() == 1));
    let line = |c: &Cluster| if vertical { c.rects[0].x } else { c.rects[0].y };
    cs.chunk_by(|a, b| line(a) == line(b))
        .map(|row| row.len())
        .collect()
}

#[test]
fn three_ruby_tracks_match_exhaustive_multiline_cost() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let [base, primary, secondary] = [5, 9, 8].map(partitions);
    // 以 1/64px 为单位，行尾空白、每行固定代价和三轨外包宽度均取整数。
    let em = 16 * 64;
    let steps = [em, 8 * 64 + 32, 9 * 64 + 16];
    for mode in ["auto", "pretty", "balance"] {
        for (px, extra) in [(18, 0), (31, 0), (38, 0), (47, 0), (18, 27), (31, 35)] {
            let width = px * 64;
            let balance = mode == "balance";
            let score = |lines: [&[usize]; 3]| {
                let mut overflow = 0usize;
                let mut cost = 0usize;
                let n = lines[0].len();
                for (row, _) in lines[0].iter().enumerate() {
                    let used = lines
                        .iter()
                        .zip(steps)
                        .map(|(v, w)| v[row] * w)
                        .max()
                        .unwrap();
                    let room = width + if row == 0 { extra * 64 } else { 0 };
                    overflow += used.saturating_sub(room).pow(2);
                    cost += width * (4 * em + 2 * used);
                    if balance || row + 1 < n {
                        cost += room.saturating_sub(used).pow(2);
                    }
                }
                (overflow, if balance { n } else { 0 }, cost)
            };
            let mut best = (usize::MAX, usize::MAX, usize::MAX);
            for b in &base {
                for a in primary.iter().filter(|v| v.len() == b.len()) {
                    for c in secondary.iter().filter(|v| v.len() == b.len()) {
                        best = best.min(score([b, a, c]));
                    }
                }
            }
            for vertical in [false, true] {
                let axis = if vertical {
                    format!("height:{px}px;writing-mode:vertical-rl")
                } else {
                    format!("width:{px}px")
                };
                let opening = if extra == 0 {
                    "p::first-line{color:blue}".to_owned()
                } else {
                    format!("p{{text-indent:-{extra}px}}")
                };
                let html = format!(
                    r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
                    <style>body{{margin:0;font:16px/3 var(--fl-font-japanese)}}
                    p{{margin:0;{axis};text-wrap-style:{mode}}}{opening}
                    rt{{font-size:8.5px}}rtc{{font-size:9.25px}}</style>
                    <body><p><ruby>東西南北山<rt>あいうえおかきくけ</rt><rtc>はひふへほなにぬ</rtc></ruby></p></body>"#
                );
                let dump = render_html(&html, &fonts, &base_options("spec/exhaustive-rtc.html"))
                    .unwrap()
                    .layout_dump;
                let r = &dump.root.children[1].children[0].children[0];
                let rows =
                    [r, &r.children[0], &r.children[1]].map(|node| ruby_counts(node, vertical));
                assert_eq!(rows.each_ref().map(|v| v.iter().sum::<usize>()), [5, 9, 8]);
                assert!(rows.iter().all(|v| v.len() == rows[0].len()));
                assert_eq!(
                    score(rows.each_ref().map(Vec::as_slice)),
                    best,
                    "{mode} {axis} {opening} {rows:?}"
                );
            }
        }
    }
}

#[test]
fn overflow_does_not_prune_a_neighbour_that_fits_the_ruby_overhang() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for (lang, axis, font, first, primary, secondary, vertical) in [
        (
            "ja",
            "width:55px;text-indent:6px;text-align:justify",
            "rt{font-size:8.5px}rtc{font-size:9.25px}",
            "後文",
            "あいう",
            "いうえおかきく",
            false,
        ),
        (
            "zh-TW",
            "height:55px;writing-mode:vertical-rl;text-wrap-style:pretty",
            "rt{font-size:12px}rtc{font-size:9.3px}",
            "（",
            "かき。くけこさ",
            "はひふへほな",
            true,
        ),
    ] {
        let html = format!(
            r#"<!doctype html><html lang="{lang}"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:16px/2 var(--fl-font-japanese)}}{font}
            p{{margin:0;{axis}}}ruby{{ruby-align:start;ruby-overhang:auto;padding:2px 4px}}</style>
            <body><p>{first}<ruby>東、<rt>{primary}</rt><rtc>{secondary}</rtc></ruby>（</p></body>"#
        );
        let dump = render_html(&html, &fonts, &base_options("spec/overflow-neighbour.html"))
            .unwrap()
            .layout_dump;
        let p = &dump.root.children[1].children[0];
        let axis_of = |c: &Cluster| if vertical { c.rects[0].x } else { c.rects[0].y };
        let row = axis_of(&p.children[0].texts[0].clusters[0]);
        assert_eq!(row, axis_of(&p.texts[1].clusters[0]), "{lang}");
        assert_eq!(vertical, row == axis_of(&p.texts[0].clusters[0]), "{lang}");
    }
}

#[test]
fn narrow_embedded_ruby_can_use_every_base_boundary_beyond_line_64() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for (vertical, axis) in [
        (false, "width:20px"),
        (true, "height:20px;writing-mode:vertical-rl"),
    ] {
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:16px/3 var(--fl-font-japanese)}}
            p{{margin:0;{axis}}}rt{{font-size:8.5px}}rtc{{font-size:9.25px}}</style>
            <body><p>前<ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby>後</p></body>"#,
            "東".repeat(80),
            "あ".repeat(160),
            "か".repeat(161)
        );
        let dump = render_html(&html, &fonts, &base_options("spec/narrow-rtc.html"))
            .unwrap()
            .layout_dump;
        let p = &dump.root.children[1].children[0];
        let r = &p.children[0];
        let [base, primary, secondary] =
            [r, &r.children[0], &r.children[1]].map(|node| ruby_counts(node, vertical));
        assert_eq!(base, [1; 80]);
        assert_eq!(primary, [2; 80]);
        assert_eq!(secondary.len(), 80);
        assert_eq!(secondary.iter().filter(|&&n| n == 2).count(), 79);
        assert_eq!(secondary.iter().sum::<usize>(), 161);
        assert_eq!(p.texts.iter().map(|t| t.clusters.len()).sum::<usize>(), 2);
    }
}

#[test]
fn styled_first_line_measures_and_places_the_same_text_around_floats() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for (vertical, axis) in [
        (false, "width:100px"),
        (true, "height:100px;writing-mode:vertical-rl"),
        (true, "height:100px;writing-mode:vertical-lr"),
    ] {
        for prefix in ["前<i></i>", "<i></i>", ""] {
            let html = format!(
                r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
                <style>body{{margin:0;font:16px/2 var(--fl-font-japanese)}}
                p{{margin:0;{axis}}}i{{float:left;width:20px;height:20px}}
                p::first-line{{font-size:20px;color:blue;background:#088}}</style>
                <body><p>{prefix}春夏秋冬東西南北天地人間</p></body>"#
            );
            let dump = render_html(&html, &fonts, &base_options("spec/float-first-line.html"))
                .unwrap()
                .layout_dump;
            let p = &dump.root.children[1].children[0];
            let cs = p
                .texts
                .iter()
                .flat_map(|t| &t.clusters)
                .map(|c| c.rects[0])
                .collect::<Vec<_>>();
            let count = if prefix.is_empty() { 5 } else { 4 };
            let row = |i: usize| if vertical { cs[i].x } else { cs[i].y };
            for (i, c) in cs.iter().enumerate() {
                let (pos, size) = if vertical {
                    (c.y, c.height)
                } else {
                    (c.x, c.width)
                };
                assert_eq!(row(i) == row(0), i < count, "{prefix} {axis} {i}");
                assert_eq!(
                    size,
                    if i < count { 20. } else { 16. },
                    "{prefix} {axis} {i}"
                );
                if i < count {
                    assert_eq!(pos, 100. - 20. * (count - i) as f64, "{prefix} {axis} {i}");
                }
            }
            assert_eq!(
                if vertical {
                    p.rect.width
                } else {
                    p.rect.height
                },
                104.
            );
        }
    }
}

#[test]
fn float_clearance_across_a_column_boundary_stays_with_the_following_line() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let html = r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
    <style>body{margin:0;font:16px/1.3 var(--fl-font-japanese)}
    p{margin:0;width:162px;columns:2;column-fill:auto;height:91px}
    p::first-line{font-size:14px}i{float:right;width:79px;height:66px}</style>
    <body><p>二三abcdef<i></i>五月</p></body>"#;
    let dump = render_html(html, &fonts, &base_options("spec/column-float-skip.html"))
        .unwrap()
        .layout_dump;
    let p = &dump.root.children[1].children[0];
    let lead = &p.texts[0].clusters;
    let trail = &p.texts[1].clusters;
    // 第一栏宽 73px。超出栏宽的浮动推迟到第二行之后，前两行仍在第一栏。
    let a = lead[2].rects[0];
    assert_eq!(a.x, 0.);
    assert!(a.y > lead[0].rects[0].y);
    assert_eq!(trail[0].rects[0].y, a.y);
    // “月”在下一栏，保留 66px 高浮动越过栏底后的剩余避让量。
    let last = trail[1].rects[0];
    assert_eq!(last.x, 89.);
    assert!((last.y - (a.y + 20.796875 + 66. - 91.)).abs() < 1. / 64.);
}

#[test]
fn transformed_first_line_preserves_source_clusters_and_switches_back_after_a_float() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for wrap in ["auto", "pretty", "balance", "stable"] {
        for (vertical, axis) in [
            (false, "width:100px"),
            (
                true,
                "height:100px;writing-mode:vertical-rl;text-orientation:upright",
            ),
        ] {
            let html = format!(
                r#"<!doctype html><html lang="de"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:16px/2 var(--fl-font-japanese)}}
            p{{margin:0;{axis};word-break:break-all;text-wrap-style:{wrap}}}
            i{{float:left;width:20px;height:20px}}
            p::first-line{{font-size:20px;text-transform:uppercase;color:#103050;background:#008888}}</style>
            <body><p><i></i>{}</p></body>"#,
                "ß".repeat(16)
            );
            let output =
                render_html(&html, &fonts, &base_options("spec/first-transform.html")).unwrap();
            let p = &output.layout_dump.root.children[1].children[0];
            let cs = &p.texts[0].clusters;
            assert_eq!(cs.len(), 16);
            assert!(cs.iter().all(|c| c.rects.len() == 1 && c.text == "ß"));
            let row = |c: &Cluster| if vertical { c.rects[0].x } else { c.rects[0].y };
            let size = |c: &Cluster| {
                if vertical {
                    c.rects[0].height
                } else {
                    c.rects[0].width
                }
            };
            let count = cs.iter().take_while(|c| row(c) == row(&cs[0])).count();
            assert!(count > 0 && count < cs.len());
            let color = [0x10, 0x30, 0x50, 255];
            let first_glyphs = glyph_ids_with_color(&output.display_list, color);
            assert_eq!(first_glyphs.len(), count * 2, "{axis} {wrap}");
            // 每个原文字素的字偶距可能不同。显式排出同一行，对照实际字形和两端边界。
            let rows = cs.chunk_by(|a, b| row(a) == row(b));
            for (i, run) in rows.enumerate() {
                let display = if i == 0 { "SS" } else { "ß" }.repeat(run.len());
                let font = if i == 0 { 20 } else { 16 };
                let prefix = if i == 0 { "<i></i>" } else { "" };
                let reference = format!(
                    r#"<!doctype html><html lang="de"><link rel="stylesheet" href="fonts.css">
                    <style>body{{margin:0;font:{font}px/2 var(--fl-font-japanese)}}
                    p{{margin:0;{axis};white-space:nowrap;color:#103050}}
                    i{{float:left;width:20px;height:20px}}</style><body><p>{prefix}{display}</p></body>"#
                );
                let literal =
                    render_html(&reference, &fonts, &base_options("spec/first-literal.html"))
                        .unwrap();
                let expected = &literal.layout_dump.root.children[1].children[0].texts[0].clusters;
                let pos = |c: &Cluster| if vertical { c.rects[0].y } else { c.rects[0].x };
                let edges = |line: &[Cluster]| {
                    let last = line.last().unwrap();
                    (pos(&line[0]), pos(last) + size(last))
                };
                assert_eq!(edges(run), edges(expected), "{axis} {wrap} {i}");
                if i == 0 {
                    assert_eq!(
                        first_glyphs,
                        glyph_ids_with_color(&literal.display_list, color)
                    );
                }
            }
            let backgrounds: Vec<_> = output
                .display_list
                .items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::FillRect { rect, color } if *color == [0, 0x88, 0x88, 255] => {
                        Some(*rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(backgrounds.len(), 1);
            let b = backgrounds[0];
            assert_eq!(
                if vertical {
                    (b.y, b.height)
                } else {
                    (b.x, b.width)
                },
                (20., 80.)
            );
        }
    }
}

#[test]
fn first_line_small_type_does_not_shorten_a_later_forced_paragraph() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for axis in ["width:80px", "height:80px;writing-mode:vertical-rl"] {
        let html = format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
        <style>body{{margin:0;font:16px/2 var(--fl-font-japanese)}}
        p{{margin:0;{axis}}}p::first-line{{font-size:12px}}</style>
        <body><p>天<br>春秋天地甲乙</p></body>"#
        );
        let out = render_html(&html, &fonts, &base_options("spec/first-forced.html")).unwrap();
        let p = &out.layout_dump.root.children[1].children[0];
        let cs = &p.texts[1].clusters;
        let row = |c: &Cluster| {
            if axis.starts_with("height") {
                c.rects[0].x
            } else {
                c.rects[0].y
            }
        };
        assert_eq!(cs.len(), 6);
        assert_ne!(row(&cs[0]), row(&cs[5]));
        assert!(cs.iter().all(|c| if axis.starts_with("height") {
            c.rects[0].height == 16.
        } else {
            c.rects[0].width == 16.
        }));
    }
}

#[test]
fn long_adjacent_three_track_groups_keep_fractional_readings_and_first_line() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    let ruby = format!(
        "<ruby>{}<rt>{}</rt><rtc>{}</rtc></ruby>",
        "東".repeat(80),
        "あ".repeat(160),
        "か".repeat(161)
    );
    for (vertical, axis) in [
        (false, "width:160px"),
        (true, "height:160px;writing-mode:vertical-rl"),
    ] {
        for wrap in ["auto", "balance", "pretty"] {
            let html = format!(
                r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:16px/3 var(--fl-font-japanese)}}
            p{{margin:0;{axis};text-indent:8px;text-wrap-style:{wrap}}}
            p::first-line{{font-size:18px}}rt{{font-size:8.5px}}rtc{{font-size:9.25px}}</style>
            <body><p>前{ruby}次{ruby}後</p></body>"#
            );
            let dump = render_html(&html, &fonts, &base_options("spec/adjacent-columns.html"))
                .unwrap()
                .layout_dump;
            let p = &dump.root.children[1].children[0];
            let first = p.texts[0].clusters[0].rects[0];
            assert_eq!(
                if vertical {
                    (first.y, first.height)
                } else {
                    (first.x, first.width)
                },
                (8., 18.)
            );
            assert_eq!(p.children.len(), 2);
            for r in &p.children {
                let rows =
                    [r, &r.children[0], &r.children[1]].map(|node| ruby_counts(node, vertical));
                assert_eq!(
                    rows.each_ref().map(|v| v.iter().sum::<usize>()),
                    [80, 160, 161]
                );
                assert!(rows.iter().all(|v| v.len() == rows[0].len()));
                assert!(rows[0].len() >= 10);
            }
        }
    }
}

#[test]
fn opening_and_continuation_keep_distinct_breaks_on_every_ruby_track() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for mode in ["auto", "balance", "pretty"] {
        for vertical in [false, true] {
            let axis = if vertical {
                "height:48px;writing-mode:vertical-rl"
            } else {
                "width:48px"
            };
            for (base, main, second) in [
                ("ABCDEF", "あいうえおか", "かきくけこさ"),
                ("東京大阪京都", "abcdef", "あいうえおか"),
                ("東京大阪京都", "あいうえおか", "abcdef"),
                ("ABCDEF", "abcdef", "abcdef"),
            ] {
                for reverse in [false, true] {
                    let (regular, opening) = if reverse {
                        ("full-width", "none")
                    } else {
                        ("none", "full-width")
                    };
                    let html = format!(
                        r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
                        <style>body{{margin:0;font:16px/3 var(--fl-font-japanese)}}
                        p{{margin:0;{axis};text-transform:{regular};text-wrap-style:{mode}}}
                        rt,rtc{{font-size:8px}}
                        p::first-line{{text-transform:{opening}}}</style>
                        <body><p><ruby>{base}<rt>{main}</rt><rtc>{second}</rtc></ruby></p></body>"#
                    );
                    let dump = render_html(&html, &fonts, &base_options("spec/first-ruby-cuts"))
                        .unwrap()
                        .layout_dump;
                    let ruby = &dump.root.children[1].children[0].children[0];
                    let size = if vertical {
                        ruby.rect.height
                    } else {
                        ruby.rect.width
                    };
                    let label = format!("{mode} {axis} {opening} {base}/{main}/{second}");
                    // 初始全角使三轨都有合法断点。反向样式使首行的拉丁字母
                    // 不可分，不能从下一行借用全角断点来消除溢出。
                    assert_eq!(size > 48., reverse, "{label} {size}");
                    for (node, original) in [
                        (ruby, base),
                        (&ruby.children[0], main),
                        (&ruby.children[1], second),
                    ] {
                        let c = &node.texts[0].clusters;
                        assert_eq!(
                            c.iter().map(|c| c.text.as_str()).collect::<String>(),
                            original
                        );
                        assert!(c.iter().all(|c| c.rects.len() == 1), "{label}");
                        let cross =
                            |a: &Cluster| if vertical { a.rects[0].x } else { a.rects[0].y };
                        let rows = c.chunk_by(|a, b| cross(a) == cross(b)).count();
                        assert_eq!(rows, if reverse { 1 } else { 2 }, "{label} {original}");
                    }
                }
            }
        }
    }
}

#[test]
fn hebrew_hyphen_uses_the_less_overflowing_legal_partition() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    // UAX #14 LB21a 允许 HL HY ÷ HL。若 HY 已成为行首，LB20a
    // 禁止再在它和后一个 HL 之间断开。这两种分法只涉及相邻三个字。
    for mode in ["auto", "pretty", "balance"] {
        let html = format!(
            r#"<!doctype html><html lang="he" dir="rtl"><link rel="stylesheet" href="fonts.css">
            <style>body{{margin:0;font:16px/1.5 var(--fl-font-hebrew),var(--fl-font-latin)}}
            div{{width:0;word-break:break-all;text-wrap-style:{mode}}}</style>
            <body><div>ספר-טוב</div><div>גן-ילדים</div></body>"#
        );
        let dump = render_html(&html, &fonts, &base_options("spec/hebrew-hyphen"))
            .unwrap()
            .layout_dump;
        let body = &dump.root.children[1];
        for (node, at) in body.children.iter().zip([3, 2]) {
            let c = &node.texts[0].clusters;
            let r = |i: usize| c[i].rects[0];
            let (a, h, b) = (r(at - 1), r(at), r(at + 1));
            assert_eq!(c[at].text, "-");
            assert_ne!(a.y, b.y);
            let square = |w: f64| w * w;
            let before = square(a.width) + square(h.width + b.width);
            let after = square(a.width + h.width) + square(b.width);
            assert_ne!(before, after);
            assert_eq!(h.y, if after < before { a.y } else { b.y }, "{mode} {at}");
        }
    }
}

#[test]
fn first_line_inherits_empty_inline_edges_without_losing_the_source_at_a_float() {
    let Some(fonts) = conformance_fonts_dir() else {
        return;
    };
    for wrap in ["auto", "pretty", "balance", "stable"] {
        for float in ["", "<i></i>"] {
            for (edge, first, rest) in [
                ("calc(1em - 16px)", 4., 0.),
                ("calc(20px - 1em)", 0., 4.),
                ("1em", 20., 16.),
            ] {
                let html = format!(
                    r#"<!doctype html><html lang="de"><link rel="stylesheet" href="fonts.css">
                    <style>body{{margin:0;font:16px/2 var(--fl-font-japanese)}}
                    p{{margin:0;width:123px;text-wrap-style:{wrap};word-break:break-all}}
                    p::first-line{{font-size:20px;text-transform:uppercase;color:#103050}}
                    i{{float:left;width:14px;height:14px}}span{{padding-left:{edge}}}</style>
                    <body><p>{float}<span></span>{}<br><span></span>ß</p></body>"#,
                    "ß".repeat(16)
                );
                let rendered =
                    render_html(&html, &fonts, &base_options("spec/first-edges.html")).unwrap();
                let p = &rendered.layout_dump.root.children[1].children[0];
                let cs = &p.texts[0].clusters;
                assert_eq!(cs.len(), 16);
                assert!(cs.iter().all(|c| c.text == "ß" && c.rects.len() == 1));
                let head = cs[0].rects[0];
                let n = cs.iter().take_while(|c| c.rects[0].y == head.y).count();
                assert!(n > 0 && n < 16);
                assert_eq!(
                    glyph_ids_with_color(&rendered.display_list, [0x10, 0x30, 0x50, 255]).len(),
                    2 * n,
                    "{wrap} {float} {edge}"
                );
                let spans: Vec<_> = p.children.iter().filter(|n| n.tag == "span").collect();
                assert_eq!(spans[0].rect.width, first, "{wrap} {float} {edge}");
                assert_eq!(head.x, first + if float.is_empty() { 0. } else { 14. });
                assert_eq!(spans[1].rect.width, rest);
                assert_eq!(p.texts[1].clusters[0].rects[0].x, rest);
            }
        }
    }
}
