//! 字形前进宽度的字体后端模型（DirectWrite / FreeType）在排版结果上的体现。
//! 使用随库提供的 Ahem WOFF（1000 upem，所有字形前进 1000 单位），不需要下载字体。
use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
use fl_engine::{render_html, style::MatrixInjection, RenderOptions};
use fl_tree::BoxNode;
use std::path::Path;

fn body(backend: GlyphMetricsBackend, css: &str, html: &str) -> BoxNode {
    let html = format!(
        r#"<!DOCTYPE html><style>@font-face{{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}}
        body{{margin:0;font-family:Probe;line-height:1}}{css}</style><body>{html}</body>"#
    );
    let opts = RenderOptions {
        case_id: "glyph-metrics.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    with_backend(backend, || {
        render_html(&html, Path::new(env!("CARGO_MANIFEST_DIR")), &opts)
    })
    .unwrap()
    .layout_dump
    .root
    .children
    .remove(1)
}

#[test]
fn freetype_inline_box_rounds_up_the_fixed_point_excess() {
    // 默认 Exact 后端保持精确 12px，无定点余量；归档 FreeType 后端因 16.16 定点上取整为 12.015625。
    let css = "body{font-size:12px}";
    let html = "<div><span>X</span></div>";
    let exact = body(GlyphMetricsBackend::Exact, css, html);
    assert_eq!(exact.children[0].children[0].rect.width, 12.);
    let ft = body(GlyphMetricsBackend::FreeType, css, html);
    assert_eq!(ft.children[0].children[0].rect.width, 12.015625);
    let dw = body(GlyphMetricsBackend::DirectWrite, css, html);
    assert_eq!(dw.children[0].children[0].rect.width, 12.);
}

#[test]
fn freetype_ch_is_truncated_below_the_em() {
    // 默认 Exact 后端 `1ch` 精确等于 20px；归档 FreeType 后端截断为 19.984375。
    let css = "body{font-size:20px}div{width:1ch;height:1px}";
    let exact = body(GlyphMetricsBackend::Exact, css, "<div></div>");
    assert_eq!(exact.children[0].rect.width, 20.);
    let ft = body(GlyphMetricsBackend::FreeType, css, "<div></div>");
    assert_eq!(ft.children[0].rect.width, 19.984375);
    let dw = body(GlyphMetricsBackend::DirectWrite, css, "<div></div>");
    assert_eq!(dw.children[0].rect.width, 20.);
}

#[test]
fn line_fit_rounds_each_inline_item_up() {
    // 15px 每字 983047 / 65536 ≈ 15.0000763。两个元素各自上取整：15.015625 + 30.015625
    // = 45.03125，超过 45px + 1 LayoutUnit，最后一字换行；DirectWrite 下恰好 45px 放得下。
    let css = "body{font-size:15px}div{width:45px;word-break:break-all}";
    let html = "<div><span>X</span><span>XX</span></div>";
    let ft = body(GlyphMetricsBackend::FreeType, css, html);
    assert_eq!(ft.children[0].rect.height, 30.);
    let dw = body(GlyphMetricsBackend::DirectWrite, css, html);
    assert_eq!(dw.children[0].rect.height, 15.);
}

/// 普通正文（font-family / font-size / line-height 分开写）在显示列表里的字形笔位。
fn pen_xs(backend: GlyphMetricsBackend) -> Vec<f64> {
    let html = r#"<!DOCTYPE html><style>@font-face{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}
        body{margin:0}p{margin:0;font-family:Probe;font-size:10px;line-height:10px}</style><p>XXXX</p>"#;
    let opts = RenderOptions {
        case_id: "glyph-metrics.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    };
    let out = with_backend(backend, || {
        render_html(html, Path::new(env!("CARGO_MANIFEST_DIR")), &opts)
    })
    .unwrap();
    out.display_list
        .items
        .iter()
        .filter_map(|item| match item {
            fl_engine::display_list::DisplayItem::GlyphRun { glyphs, .. } => Some(glyphs),
            _ => None,
        })
        .flatten()
        .map(|g| g.x)
        .collect()
}

#[test]
fn glyph_pen_accumulates_the_backend_fixed_point_advance() {
    // Blink（branch-heads/8127）：SkFontGetGlyphWidthForHarfBuzz 把 Skia 的单精度前进
    // ×65536 截断成 16.16（SkiaScalarToHarfBuzzPosition），ShapeResult 以 TextRunLayoutUnit
    // （1/65536 px）存每字前进、InlineLayoutUnit 累加笔位，中间不再舍入。
    // FreeType（Linux 参考端）：Ahem 10px 的 linearHoriAdvance = FT_MulDiv(1000, 41943, 64)
    // = 655359，即每字 10 − 2^-16，第 k 字的笔位恰为 k × 655359 / 65536。
    let ft = pen_xs(GlyphMetricsBackend::FreeType);
    let expected: Vec<f64> = (0..4).map(|k| f64::from(k * 655_359) / 65536.).collect();
    assert_eq!(ft, expected);
    // DirectWrite（Windows 参考端）：1000 × 10 / 1000 单精度缩放恰为 10，笔位是整数。
    assert_eq!(
        pen_xs(GlyphMetricsBackend::DirectWrite),
        vec![0., 10., 20., 30.]
    );
}

#[test]
fn freetype_color_bitmap_font_uses_fontations_unhinted_advance() {
    // Linux Skia 将带 CBDT/CBLC 表的网页字体路由到 SkFontationsScalerContext，
    // 在 kNone hinting 下使用 unhinted_advance_width_or_zero（hmtx * size / upem），
    // 不经过 FreeType 26.6 截断；16.4px 处 1000 upem 位图字形前进应精确为 16.4，空格为 4.1。
    let case_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/corpus/features/emoji/bitmap-glyphs.html");
    let html = std::fs::read_to_string(&case_path).expect("读取 bitmap-glyphs.html");
    let opts = RenderOptions {
        case_id: "features/emoji/bitmap-glyphs.html".into(),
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
    let out = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(&html, case_path.parent().unwrap(), &opts)
    })
    .unwrap();
    let body = &out.layout_dump.root.children[1];
    // 第 2 个 <p>：`font-size: 16.4px`，文本 "ABCD BA"。
    let clusters = &body.children[1].texts[0].clusters;
    let first_width = clusters[0].rects[0].width;
    let space_width = clusters[4].rects[0].width;
    assert!(
        (first_width - 16.40625).abs() <= 1. / 64.,
        "width={first_width}"
    );
    assert!(
        (space_width - 4.109375).abs() <= 1. / 64.,
        "space={space_width}"
    );
}
