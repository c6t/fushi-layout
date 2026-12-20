//! `initial-letter` 的 48 组 CfT 158 探针（Ahem 10px；行高 13/15/17/20px；initial-letter 1.25–5，
//! 含 `3 1` 抬升与 `2 3` 下沉）。期望值全部是 CfT 158.0.8127.88（Linux，DPR 1）的实测值：
//! 48 个段落按「行高 × 配置」顺序排在同一个文档里，每段文字 `Fxx yy zz …`，量首字母与其后
//! 第一个字符的 `Range.getClientRects()`（相对段落边框盒顶）。
//!
//! 覆盖的 Blink 机制（initial_letter.rs）：
//! - `ComputeInitialLetterFont` 的 f32 大写高度比较（Fontations 度量：`sCapHeight × (字号 / upem)`），
//!   例如 13px 行高、size 5 的字号从 75px 减到 74px（盒宽 74）；
//! - `ComputeInitialLetterBoxBlockOffset` + `CalculateLeadingSpace`（上半行距向下取整）；
//! - `AdjustInitialLetterInTextPosition`：首字片段 y = 盒内墨迹基线 − 放大字号的 ascent，高为
//!   ::first-letter 计算字号的 ascent + descent；
//! - `InitialLetterClearanceOffset`：段落以首字下沉开头时首行越过前一段伸出来的下沉盒
//!   （各行高组的首段 size 2 紧跟前一组 size 5 的段落，17px 行高 2.25 紧跟 size 4）。
use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
use fl_engine::style::MatrixInjection;
use fl_engine::{render_html, RenderOptions};
use std::path::Path;

/// （行高 px，initial-letter，首字 dy，首字高，首字宽，次字 x，次字 dy）——CfT 158 实测。
const PROBES: [(u32, &str, f64, f64, f64, f64, f64); 48] = [
    (15, "2", 2.0, 10.0, 29.0, 29.0, 2.0),
    (15, "2.5", 2.5, 10.0, 39.0, 39.0, 9.5),
    (15, "3", 2.0, 10.0, 48.0, 48.0, 2.0),
    (15, "3 1", 2.0, 10.0, 48.0, 48.0, 32.0),
    (15, "2 3", 2.0, 10.0, 29.0, 29.0, 2.0),
    (15, "1.5", 2.5, 10.0, 20.0, 20.0, 9.5),
    (15, "3.5", 2.5, 10.0, 57.0, 57.0, 9.5),
    (15, "4", 2.0, 10.0, 67.0, 67.0, 2.0),
    (15, "2.25", 1.75, 10.0, 34.0, 34.0, 5.75),
    (15, "2.75", 2.25, 10.0, 43.0, 43.0, 13.25),
    (15, "1.25", 1.75, 10.0, 15.0, 15.0, 5.75),
    (15, "5", 2.0, 10.0, 85.0, 85.0, 2.0),
    (20, "2", 9.0, 10.0, 35.0, 35.0, 9.0),
    (20, "2.5", 5.0, 10.0, 48.0, 48.0, 15.0),
    (20, "3", 5.0, 10.0, 60.0, 60.0, 5.0),
    (20, "3 1", 5.0, 10.0, 60.0, 60.0, 45.0),
    (20, "2 3", 5.0, 10.0, 35.0, 35.0, 5.0),
    (20, "1.5", 5.0, 10.0, 23.0, 23.0, 15.0),
    (20, "3.5", 5.0, 10.0, 73.0, 73.0, 15.0),
    (20, "4", 5.0, 10.0, 85.0, 85.0, 5.0),
    (20, "2.25", 5.0, 10.0, 42.0, 42.0, 10.0),
    (20, "2.75", 5.0, 10.0, 54.0, 54.0, 20.0),
    (20, "1.25", 5.0, 10.0, 17.0, 17.0, 10.0),
    (20, "5", 5.0, 10.0, 110.0, 110.0, 5.0),
    (13, "2", 8.0, 10.0, 27.0, 27.0, 8.0),
    (13, "2.5", 1.5, 10.0, 35.0, 35.0, 7.5),
    (13, "3", 1.0, 10.0, 43.0, 43.0, 1.0),
    (13, "3 1", 1.0, 10.0, 43.0, 43.0, 27.0),
    (13, "2 3", 1.0, 10.0, 27.0, 27.0, 1.0),
    (13, "1.5", 1.5, 10.0, 19.0, 19.0, 7.5),
    (13, "3.5", 1.5, 10.0, 51.0, 51.0, 7.5),
    (13, "4", 1.0, 10.0, 59.0, 59.0, 1.0),
    (13, "2.25", 1.25, 10.0, 31.0, 31.0, 4.25),
    (13, "2.75", 0.75, 10.0, 39.0, 39.0, 10.75),
    (13, "1.25", 1.25, 10.0, 15.0, 15.0, 4.25),
    (13, "5", 2.0, 10.0, 74.0, 74.0, 1.0),
    (17, "2", 19.0, 10.0, 32.0, 32.0, 19.0),
    (17, "2.5", 3.5, 10.0, 42.0, 42.0, 11.5),
    (17, "3", 3.0, 10.0, 53.0, 53.0, 3.0),
    (17, "3 1", 3.0, 10.0, 53.0, 53.0, 37.0),
    (17, "2 3", 3.0, 10.0, 32.0, 32.0, 3.0),
    (17, "1.5", 3.5, 10.0, 21.0, 21.0, 11.5),
    (17, "3.5", 3.5, 10.0, 64.0, 64.0, 11.5),
    (17, "4", 3.0, 10.0, 74.0, 74.0, 3.0),
    (17, "2.25", 4.25, 10.0, 37.0, 37.0, 8.25),
    (17, "2.75", 2.75, 10.0, 48.0, 48.0, 15.75),
    (17, "1.25", 3.25, 10.0, 16.0, 16.0, 7.25),
    (17, "5", 3.0, 10.0, 95.0, 95.0, 3.0),
];

const CONFIGS: [&str; 12] = [
    "2", "2.5", "3", "3 1", "2 3", "1.5", "3.5", "4", "2.25", "2.75", "1.25", "5",
];
const LINE_HEIGHTS: [u32; 4] = [15, 20, 13, 17];

#[test]
fn initial_letter_matches_cft158_probes() {
    let mut css = String::new();
    let mut body = String::new();
    let mut k = 0;
    for lh in LINE_HEIGHTS {
        for cfg in CONFIGS {
            css.push_str(&format!(
                ".c{k}::first-letter{{initial-letter:{cfg}}}.c{k}{{line-height:{lh}px}}\n"
            ));
            body.push_str(&format!(
                "<p class=\"c{k}\">Fxx yy zz ww qq rr ss tt uu vv aa bb cc dd ee ff gg hh ii jj</p>"
            ));
            k += 1;
        }
    }
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><head><style>
        @font-face {{font-family:"Ahem"; src:url("tests/corpus/assets/ahem.woff") format("woff")}}
        body {{margin:0; font:10px/15px "Ahem"}}
        p {{margin:0 0 8px; width:220px}}
        {css}</style></head><body>{body}</body></html>"#
    );
    // 本表期望值取自 Linux CfT 158（FreeType hintslight 轮廓边界），显式在归档 FreeType 后端下核对。
    let out = with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(
            &html,
            Path::new(env!("CARGO_MANIFEST_DIR")),
            &RenderOptions {
                case_id: "initial-letter-probes".into(),
                viewport_width: 800.0,
                viewport_height: 600.0,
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
    })
    .unwrap();
    let paragraphs = &out.layout_dump.root.children[1].children;
    assert_eq!(paragraphs.len(), PROBES.len());
    let mut mismatches = Vec::new();
    for (i, (p, &(lh, cfg, dy, h, w, next_x, next_dy))) in
        paragraphs.iter().zip(PROBES.iter()).enumerate()
    {
        assert_eq!((lh, cfg), (LINE_HEIGHTS[i / 12], CONFIGS[i % 12]));
        let clusters = &p.texts[0].clusters;
        let letter = clusters[0].rects[0];
        let next = clusters[1].rects[0];
        let got = (
            letter.y - p.rect.y,
            letter.height,
            letter.width,
            next.x - p.rect.x,
            next.y - p.rect.y,
        );
        if got != (dy, h, w, next_x, next_dy) {
            mismatches.push(format!(
                "{lh}px / {cfg}: 实得 {got:?}，CfT 158 为 {:?}",
                (dy, h, w, next_x, next_dy)
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} 组与 CfT 158 不一致：\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

#[test]
fn initial_letter_uses_unhinted_exact_bounds_by_default() {
    let html = r#"<!DOCTYPE html><html lang="en"><head><style>
        @font-face {font-family:"Ahem"; src:url("tests/corpus/assets/ahem.woff") format("woff")}
        body {margin:0; font:10px/15px "Ahem"}
        p {margin:0; width:220px}
        p::first-letter {initial-letter: 4}
    </style></head><body><p>Fxx yy zz</p></body></html>"#;
    let out = render_html(
        html,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &RenderOptions {
            case_id: "initial-letter-exact".into(),
            viewport_width: 800.0,
            viewport_height: 600.0,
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
    .unwrap();
    let p = &out.layout_dump.root.children[1].children[0];
    let letter = p.texts[0].clusters[0].rects[0];
    assert!(letter.width > 60.0);
    assert_eq!(letter.height, 10.0);
}
