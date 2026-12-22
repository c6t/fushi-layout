//! 用仓库内原创样本测量 Rust 各阶段。输出微秒，不代替设备端首字时间。
use fl_engine::{
    dom::DomTree,
    paged::PageOptions,
    pipeline::{render_parsed_frame, Axes},
    render_html_paged,
    style::MatrixInjection,
    RenderOptions,
};
use fl_script::{ScriptConfig, ScriptSession};
use std::{fs, hint::black_box, path::Path, time::Instant};

fn sample<T>(name: &str, mut work: impl FnMut() -> Result<T, String>) -> Result<u128, String> {
    let mut samples = Vec::with_capacity(30);
    for i in 0..=30 {
        let start = Instant::now();
        let output = black_box(work()?);
        let elapsed = start.elapsed().as_micros();
        drop(output);
        if i != 0 {
            samples.push(elapsed)
        }
    }
    samples.sort_unstable();
    println!("{name},{},{}", samples[14], samples[28]);
    Ok(samples[14])
}

fn main() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !root.join("fonts/files/NotoSansJP.ttf").is_file() {
        return Err("请先准备锁定字体".to_owned());
    }
    let dir = root.join("corpus/dict/yomitan");
    let popup =
        fs::read_to_string(dir.join("structured-content-popup.html")).map_err(|e| e.to_string())?;
    let article=format!(r#"<!doctype html><link rel="stylesheet" href="fonts/fonts.css"><style>body{{font-family:var(--fl-font-japanese)}}</style>{}"#,
        "<p>風がやみ、通りの向こうで小さな灯がともった。<ruby>夜空<rt>よぞら</rt></ruby>を見上げた。</p>".repeat(48));
    let opts = RenderOptions {
        case_id: "bench".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 3.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(root.clone()),
    };
    let axes = Axes::default();
    let parsed = DomTree::parse_document(&article);
    let large = RenderOptions {
        font_size_px: 20.,
        ..opts.clone()
    };
    let pages = render_html_paged(&article, &root, &opts, &PageOptions::default())?;
    if pages.pages.len() < 2 {
        return Err("章节未分页".into());
    }
    eprintln!("章节页数 {}", pages.pages.len());
    println!("stage,p50_us,p95_us");
    sample("popup_frame", || {
        render_parsed_frame(DomTree::parse_document(&popup), &dir, &opts, &axes)
    })?;
    sample("chapter_frame", || {
        render_parsed_frame(DomTree::parse_document(&article), &root, &opts, &axes)
    })?;
    sample("resize_parsed", || {
        render_parsed_frame(parsed.clone(), &root, &large, &axes)
    })?;
    sample("paginate_chapter", || {
        render_html_paged(&article, &root, &opts, &PageOptions::default())
    })?;
    for (lang, font, sentence) in [
        (
            "zh-Hans",
            "han-simplified",
            "暮色降临，车站外的路灯一盏一盏亮了起来。",
        ),
        (
            "ja",
            "japanese",
            "風がやみ、通りの向こうで小さな灯がともった。",
        ),
        (
            "ko",
            "hangul",
            "바람이 멎고 길 건너편에서 작은 불빛이 보였다. ",
        ),
        (
            "en",
            "latin",
            "At dusk the lamps lit up along the quiet road. ",
        ),
    ] {
        let mut auto = 0;
        for mode in ["auto", "stable"] {
            let html = format!(
                r#"<!doctype html><html lang="{lang}"><link rel="stylesheet" href="fonts/fonts.css"><style>p{{font-family:var(--fl-font-{font});text-align:justify;text-wrap-style:{mode}}}</style><p>{}</p>"#,
                sentence.repeat(64)
            );
            let tree = DomTree::parse_document(&html);
            let median = sample(&format!("justify_{lang}_{mode}"), || {
                render_parsed_frame(tree.clone(), &root, &opts, &axes)
            })?;
            // 同进程配对，避免把设备速度当作回退。捕获逐边重复整形导致的数量级变化。
            if mode == "auto" {
                auto = median;
            } else {
                let limit = if lang == "en" { 20 } else { 8 };
                if auto > limit * median {
                    return Err(format!(
                        "{lang} 全段求解耗时 {auto} µs 超过 stable {median} µs 的 {limit} 倍"
                    ));
                }
            }
        }
    }
    sample("script_session", || {
        ScriptSession::new("<!doctype html><p>test</p>", ScriptConfig::default())
    })?;
    Ok(())
}
