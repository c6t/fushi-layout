//! 多语种出版级排版美学量化指标（V2 Quality Metrics）基准套件。
//!
//! 在同一批模拟真实语料场景（日文含 `<ruby>` 小说章节、英文学术窄栏长词卡片、中日英混排词典释义、
//! 阿拉伯语全音标/文学两端对齐段落、东南亚/婆罗米系/藏文/传统蒙古文窄栏压力卡片）上，定量对比：
//! - **归档 WebView / 贪心基线模式**：`GlyphMetricsBackend::FreeType` + `text-spacing: none` +
//!   `text-wrap-style: stable` + `line-snap: none` + `ruby-overhang: none` + 无连字符阶梯限制；
//! - **`fushi-layout` 出版级模式**：`GlyphMetricsBackend::Exact` + 默认 `text-spacing: normal` +
//!   含 `<ruby>` 的 Knuth-Plass 全局最优断行 + `line-grid: create; line-snap: baseline` +
//!   `hanging-punctuation: first allow-end` + `hyphenate-limit-lines: 1` + `text-justify: kashida` +
//!   正字法音节簇（Akshara）零拆裂守卫。

use fl_engine::{
    akshara::{
        akshara_boundaries, mongolian_forbids_break_or_spacing, tibetan_allows_line_break_at,
    },
    display_list::DisplayItem,
    glyph_metrics::{self, GlyphMetricsBackend},
    render_html,
    style::MatrixInjection,
    RenderOptions,
};
use fl_tree::{BoxNode, Cluster};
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
        resource_root: Some(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))),
    }
}

fn conformance_fonts_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    dir.join("files").exists().then_some(dir)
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

/// 计算多行基线坐标序列的相邻行步长与总体方差（Line Rhythm Variance）。
fn baseline_step_variance(baselines: &[f64]) -> (Vec<f64>, f64) {
    assert!(baselines.len() >= 3, "至少需要 3 行基线才能计算行距方差");
    let steps: Vec<f64> = baselines.windows(2).map(|w| w[1] - w[0]).collect();
    let n = steps.len() as f64;
    let mean = steps.iter().sum::<f64>() / n;
    let variance = steps
        .iter()
        .map(|&step| {
            let d = step - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    (steps, variance)
}

/// 统计段落各行的有效行宽（仅计正文与 `<ruby>` 基文，不计 `<rt>` / `<rtc>` 注音盒）。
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
        if child.tag == "ruby" {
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

/// 计算非末行行宽的 `(方差, 变异系数 CV, 行尾余白平方和, 最大行尾余白)`。
fn non_last_line_metrics(widths: &[f64], avail: f64) -> (f64, f64, f64, f64) {
    assert!(widths.len() >= 2, "至少需要两行才能计算非末行统计指标");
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
    let cv = if mean > 0.0 {
        variance.sqrt() / mean
    } else {
        0.0
    };
    let mut slack_sq = 0.0_f64;
    let mut max_slack = 0.0_f64;
    for &w in body {
        let slack = (avail - w).max(0.0);
        slack_sq += slack * slack;
        if slack > max_slack {
            max_slack = slack;
        }
    }
    (variance, cv, slack_sq, max_slack)
}

/// 统计段落的 `(连字符断行总数, 最大连续连字符行数)`。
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

/// 统计 RTL 阿拉伯语段落中同行相邻词之间的视觉空白宽度与词体总跨度。
fn arabic_inter_word_gaps(clusters: &[Cluster]) -> (Vec<f64>, f64) {
    let words = split_clusters_by_space(clusters);
    let mut spans: Vec<(f64, f64, f64)> = Vec::with_capacity(words.len());
    let mut total_word_span = 0.0_f64;
    for word in words {
        let mut min_x = f64::INFINITY;
        let mut max_r = f64::NEG_INFINITY;
        let mut line_y = None;
        for c in word {
            for r in &c.rects {
                min_x = min_x.min(r.x);
                max_r = max_r.max(r.x + r.width);
                if line_y.is_none() {
                    line_y = Some(r.y);
                }
            }
        }
        if let Some(y) = line_y {
            total_word_span += max_r - min_x;
            spans.push((min_x, max_r, y));
        }
    }
    let mut gaps = Vec::new();
    for pair in spans.windows(2) {
        let (prev_left, _, prev_y) = pair[0];
        let (_, next_right, next_y) = pair[1];
        if (prev_y - next_y).abs() < 2.0 {
            gaps.push((prev_left - next_right).max(0.0));
        }
    }
    (gaps, total_word_span)
}

/// 统计窄栏折行卡片的 `(实际行数/列数, 受检正字法音节簇/粘连单元总数, 拆裂单元数)`。
fn akshara_split_counts(node: &BoxNode, vertical: bool) -> (usize, usize, usize) {
    struct PlacedCluster<'a> {
        bs: usize,
        be: usize,
        text: &'a str,
        coords: Vec<f64>,
    }

    let mut full_text = String::new();
    let mut placed: Vec<PlacedCluster<'_>> = Vec::new();
    let mut all_coords = Vec::new();

    for run in &node.texts {
        for cluster in &run.clusters {
            let bs = full_text.len();
            full_text.push_str(&cluster.text);
            let be = full_text.len();
            let coords: Vec<f64> = cluster
                .rects
                .iter()
                .map(|r| if vertical { r.x } else { r.y })
                .collect();
            if !cluster.text.trim().is_empty() {
                all_coords.extend(coords.iter().copied());
            }
            placed.push(PlacedCluster {
                bs,
                be,
                text: cluster.text.as_str(),
                coords,
            });
        }
    }

    let line_count = dedup_sorted_coords(all_coords, 1.0).len();
    let mut total_units = 0usize;
    let mut split_units = 0usize;

    if !vertical {
        let bounds = akshara_boundaries(&full_text);
        for span in bounds.windows(2) {
            let (s, e) = (span[0], span[1]);
            if full_text[s..e].trim().is_empty() {
                continue;
            }
            total_units += 1;
            let mut unit_coords = Vec::new();
            for c in &placed {
                if c.bs < e && c.be > s {
                    unit_coords.extend(c.coords.iter().copied());
                }
            }
            if let Some(&first) = unit_coords.first() {
                if unit_coords
                    .iter()
                    .any(|&coord| (coord - first).abs() >= 1.0)
                {
                    split_units += 1;
                }
            }
        }

        // 藏文附加检验：行首禁则（`shad`）与 `NB-tsek`（U+0F0C）两侧严禁断开。
        if full_text
            .chars()
            .any(|ch| ('\u{0F00}'..='\u{0FFF}').contains(&ch))
        {
            for pair in placed.windows(2) {
                let (prev, next) = (&pair[0], &pair[1]);
                if prev.be != next.bs || prev.coords.is_empty() || next.coords.is_empty() {
                    continue;
                }
                if tibetan_allows_line_break_at(&full_text, next.bs) == Some(false) {
                    total_units += 1;
                    if (prev.coords[0] - next.coords[0]).abs() >= 1.0 {
                        split_units += 1;
                    }
                }
            }
        }
    } else {
        // 传统蒙古文：受 `NNBS` / `MVS` / `FVS` 连接的格后缀原子对必须保持在同一竖列。
        for pair in placed.windows(2) {
            let (prev, next) = (&pair[0], &pair[1]);
            if prev.be != next.bs || prev.coords.is_empty() || next.coords.is_empty() {
                continue;
            }
            let (Some(prev_ch), Some(next_ch)) =
                (prev.text.chars().next_back(), next.text.chars().next())
            else {
                continue;
            };
            if mongolian_forbids_break_or_spacing(prev_ch, next_ch) {
                total_units += 1;
                if (prev.coords[0] - next.coords[0]).abs() >= 1.0 {
                    split_units += 1;
                }
            }
        }
    }

    (line_count, total_units, split_units)
}

#[test]
fn v2_japanese_novel_eliminates_line_spacing_mura_and_reduces_paragraph_slack_variance() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // 同一份日文小说章节（含 `<ruby>` 行网格节奏、折行行首括弧与 `allow-end` 句点悬挂正文、
    // 含多处 `<ruby>` 词的分节段落），分别以归档基线与出版级模式排版并量化对比。
    let ruby_kp_text = "春の朝風にや 静かな庭の <ruby>古今和歌<rt>こきんわか</rt></ruby> 桜の花びらが静かに舞 \
        夏の夕暮れに 涼しい縁側 <ruby>万葉歌集<rt>まんようしゅう</rt></ruby> 風鈴の音が遠くに響く \
        秋の夜長には 月明かり差 <ruby>源氏物語<rt>げんじものがたり</rt></ruby> 虫の声が庭先で澄み渡 \
        冬の朝霧がや 静かに晴れ";

    let build_html = |mode_css: &str| {
        format!(
            r#"<!doctype html><html lang="ja"><link rel="stylesheet" href="fonts.css">
            <style>
                body {{ margin: 0; font-family: var(--fl-font-japanese); font-size: 20px; }}
                article {{ margin: 0; line-height: 36px; }}
                p {{ margin: 0; }}
                rt {{ font-size: 50%; }}
                #rhythm {{ line-height: 28px; color: #111111; }}
                #prose {{ width: 160px; font-size: 20px; line-height: 28px; color: #222222; }}
                #ruby-kp {{ width: 250px; font-size: 16px; line-height: 26px; word-break: keep-all; color: #333333; }}
                {mode_css}
            </style>
            <body>
                <article>
                    <p id="rhythm">春の朝、窓辺に柔らかな光が差し込む。<br>古びた<ruby>文庫本<rt>ぶんこぼん</rt></ruby>の頁をそっと開いた。<br>紙の匂いが静かな部屋に広がる。<br>記憶の<ruby>片隅<rt>かたすみ</rt></ruby>から懐かしい声が甦る。<br>言葉は時を超えて今も息づいている。</p>
                    <p id="prose">あいうえおかきく。『さしすせそたち』なにぬねのはひふ。まみむめも</p>
                    <p id="ruby-kp">{ruby_kp_text}</p>
                </article>
            </body></html>"#
        )
    };

    let baseline_css = r#"
        article {
            line-grid: match-parent;
            line-snap: none;
            text-spacing: none;
            text-wrap-style: stable;
            hanging-punctuation: none;
        }
        article ruby { ruby-overhang: none; }
        #ruby-kp { text-wrap-style: stable; }
    "#;
    let publication_css = r#"
        article {
            line-grid: create;
            line-snap: baseline;
            text-spacing: normal;
            hanging-punctuation: first allow-end;
        }
        #ruby-kp { text-wrap-style: pretty; }
    "#;

    let mut opts = base_options("v2/japanese-novel-benchmark.html");
    opts.font_size_px = 20.0;

    let baseline_out = glyph_metrics::with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(&build_html(baseline_css), &fonts_dir, &opts).unwrap()
    });
    let pub_out = render_html(&build_html(publication_css), &fonts_dir, &opts).unwrap();

    // 1. 含 `<ruby>` 日文小说章节行基线间距方差（Line Rhythm Variance）
    let rhythm_color = [0x11, 0x11, 0x11, 0xff];
    let extract_rhythm_baselines = |out: &fl_engine::layout::LayoutOutput| -> Vec<f64> {
        let raw: Vec<f64> = out
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::GlyphRun {
                    color,
                    font_size,
                    baseline_y,
                    ..
                } if *color == rhythm_color && (*font_size - 20.0).abs() < 1e-6 => {
                    Some(*baseline_y)
                }
                _ => None,
            })
            .collect();
        dedup_sorted_coords(raw, 1e-3)
    };
    let base_baselines = extract_rhythm_baselines(&baseline_out);
    let pub_baselines = extract_rhythm_baselines(&pub_out);
    assert_eq!(
        base_baselines.len(),
        5,
        "基线小说章节应为 5 行，实得 {base_baselines:?}"
    );
    assert_eq!(
        pub_baselines.len(),
        5,
        "出版级小说章节应为 5 行，实得 {pub_baselines:?}"
    );

    let (base_steps, base_rhythm_var) = baseline_step_variance(&base_baselines);
    let (pub_steps, pub_rhythm_var) = baseline_step_variance(&pub_baselines);
    assert!(
        base_rhythm_var > 1.0,
        "归档无行格基线在含 <ruby> 行处应产生显著行距抖动（方差 > 1.0）：steps={base_steps:?}, var={base_rhythm_var}"
    );
    assert!(
        pub_rhythm_var < 1e-9,
        "出版级行网格模式应彻底消除行間ムラ（方差 < 1e-9）：steps={pub_steps:?}, var={pub_rhythm_var}"
    );
    for &step in &pub_steps {
        assert!(
            (step - 36.0).abs() < 1e-6,
            "出版级每行基线步长应精确锁定至 36.0px，实得 {step}"
        );
    }

    // 2. 折行行首括弧挤压 + `allow-end` 句点悬挂：非末行余白平方和严格下降且消除段末孤字行
    let base_article = &baseline_out.layout_dump.root.children[1].children[0];
    let pub_article = &pub_out.layout_dump.root.children[1].children[0];
    assert_eq!(base_article.tag, "article");
    assert_eq!(pub_article.tag, "article");

    let base_prose_widths = paragraph_line_widths(&base_article.children[1]);
    let pub_prose_widths = paragraph_line_widths(&pub_article.children[1]);
    let (_, _, base_prose_slack_sq, base_prose_max_slack) =
        non_last_line_metrics(&base_prose_widths, 160.0);
    let (_, _, pub_prose_slack_sq, pub_prose_max_slack) =
        non_last_line_metrics(&pub_prose_widths, 160.0);
    assert!(
        base_prose_slack_sq > 300.0 && base_prose_max_slack > 15.0,
        "归档基线禁用行首括弧挤压与句点悬挂时应出现明显行尾余白：widths={base_prose_widths:?}, slack_sq={base_prose_slack_sq}"
    );
    assert!(
        pub_prose_slack_sq < 1.0 && pub_prose_slack_sq < base_prose_slack_sq,
        "出版级折行括弧挤压 + allow-end 句点悬挂应显著降低非末行余白平方和：pub=({pub_prose_slack_sq}, {pub_prose_widths:?}) vs base=({base_prose_slack_sq}, {base_prose_widths:?})"
    );
    assert!(
        pub_prose_max_slack < base_prose_max_slack && pub_prose_widths.len() < base_prose_widths.len(),
        "出版级模式应压低最大行尾余白并消除段末孤字行：pub_max={pub_prose_max_slack}, base_max={base_prose_max_slack}, pub_lines={}, base_lines={}",
        pub_prose_widths.len(),
        base_prose_widths.len()
    );

    // 3. 含 `<ruby>` 段落 Knuth-Plass 全局最优断行：方差、余白平方和与峰值余白全面优于贪心基线
    let base_kp_widths = paragraph_line_widths(&base_article.children[2]);
    let pub_kp_widths = paragraph_line_widths(&pub_article.children[2]);
    assert_eq!(
        base_kp_widths.len(),
        7,
        "基线 ruby 段落应为 7 行：{base_kp_widths:?}"
    );
    assert_eq!(
        pub_kp_widths.len(),
        7,
        "出版级 ruby 段落应为 7 行：{pub_kp_widths:?}"
    );
    let (base_kp_var, _, base_kp_slack_sq, base_kp_max_slack) =
        non_last_line_metrics(&base_kp_widths, 250.0);
    let (pub_kp_var, _, pub_kp_slack_sq, pub_kp_max_slack) =
        non_last_line_metrics(&pub_kp_widths, 250.0);
    assert!(
        pub_kp_var < base_kp_var
            && pub_kp_slack_sq < base_kp_slack_sq
            && pub_kp_max_slack < base_kp_max_slack,
        "含 <ruby> 段落的 Knuth-Plass 最优断行应全面优于归档贪心基线：pub=(var={pub_kp_var}, slack_sq={pub_kp_slack_sq}, max_slack={pub_kp_max_slack}, {pub_kp_widths:?}) vs base=(var={base_kp_var}, slack_sq={base_kp_slack_sq}, max_slack={base_kp_max_slack}, {base_kp_widths:?})"
    );
}

#[test]
fn v2_western_and_mixed_dictionary_eliminates_hyphen_ladders_and_improves_density() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    let long_words = "internationalization characterization representation \
        communication classification documentation generalization";
    let academic_prose = "Research Grid Text Methodology Research Grid Text Bibliography \
        Research Grid Text Orthography Research Grid Text Architecture Research Grid";

    let build_html = |mode_css: &str| {
        format!(
            r#"<!doctype html><html lang="en"><link rel="stylesheet" href="fonts.css">
            <style>
                body {{ margin: 0; font-size: 16px; line-height: 20px; }}
                .western-ladder {{ width: 115px; font-family: var(--fl-font-latin); hyphens: auto; }}
                .western-prose {{ width: 162px; font-family: var(--fl-font-latin); hyphens: auto; }}
                .dict-entry {{ font-family: var(--fl-font-japanese); }}
                .dict-entry span {{ display: inline-block; }}
                {mode_css}
            </style>
            <body>
                <div class="western-ladder" lang="en">{long_words}</div>
                <div class="western-prose" lang="en">{academic_prose}</div>
                <div class="dict-entry" lang="ja">
                    <span id="dict-mixed">日本語CSS4組版HTML5解説</span>
                    <span id="dict-punct">「釈義。」（補足。）</span>
                </div>
            </body></html>"#
        )
    };

    let baseline_css = r#"
        .western-ladder, .western-prose {
            hyphenate-limit-lines: no-limit;
            text-wrap-style: stable;
        }
        .dict-entry { text-spacing: none; }
    "#;
    let publication_css = r#"
        .western-ladder, .western-prose {
            hyphenate-limit-lines: 1;
            text-wrap-style: pretty;
        }
        .dict-entry { text-spacing: normal; }
    "#;

    let opts = base_options("v2/western-and-dictionary-benchmark.html");
    let baseline_dump = glyph_metrics::with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(&build_html(baseline_css), &fonts_dir, &opts)
            .unwrap()
            .layout_dump
    });
    let pub_dump = render_html(&build_html(publication_css), &fonts_dir, &opts)
        .unwrap()
        .layout_dump;

    let base_body = &baseline_dump.root.children[1];
    let pub_body = &pub_dump.root.children[1];

    // 1. 窄栏英文多音节词卡片：最大连续连字符行数（Hyphen Ladder）
    let (base_total_hyphs, base_max_ladder) = hyphen_line_stats(&base_body.children[0]);
    let (_pub_total_hyphs, pub_max_ladder) = hyphen_line_stats(&pub_body.children[0]);
    assert!(
        base_total_hyphs >= 2 && base_max_ladder >= 2,
        "归档无限制贪心基线应出现 >= 2 连续连字符阶梯：total={base_total_hyphs}, max_run={base_max_ladder}"
    );
    assert!(
        pub_max_ladder <= 1,
        "出版级模式（hyphenate-limit-lines: 1 + Knuth-Plass）连续断字数必须严格 <= 1：max_run={pub_max_ladder}"
    );

    // 2. 窄栏英文学术正文：非末行行宽变异系数（CV）与方差均严格优于贪心基线
    let base_prose_widths = paragraph_line_widths(&base_body.children[1]);
    let pub_prose_widths = paragraph_line_widths(&pub_body.children[1]);
    let (base_var, base_cv, base_slack_sq, _) = non_last_line_metrics(&base_prose_widths, 162.0);
    let (pub_var, pub_cv, pub_slack_sq, _) = non_last_line_metrics(&pub_prose_widths, 162.0);
    assert!(
        pub_cv < base_cv && pub_var < base_var && pub_slack_sq < base_slack_sq,
        "出版级 Knuth-Plass 断行的非末行行宽变异系数与方差应严格优于贪心基线：pub=(cv={pub_cv:.4}, var={pub_var:.2}, {pub_prose_widths:?}) vs base=(cv={base_cv:.4}, var={base_var:.2}, {base_prose_widths:?})"
    );

    // 3. 中日英混排词典释义：默认和欧自动空隙（清晰词界）与连续约物挤压（紧凑标点节奏）
    let base_mixed = &base_body.children[2].children[0];
    let pub_mixed = &pub_body.children[2].children[0];
    let base_punct = &base_body.children[2].children[1];
    let pub_punct = &pub_body.children[2].children[1];

    let autospace_gain = pub_mixed.rect.width - base_mixed.rect.width;
    assert!(
        autospace_gain > 6.0,
        "中日英混排词典条目在默认 text-spacing: normal 下应为 4 处和欧边界插入清晰弹性空隙（约 +8px）：pub={}, base={}, gain={autospace_gain}",
        pub_mixed.rect.width,
        base_mixed.rect.width
    );
    // 检查具体和欧边界（`語→C` 与 `4→組`）字素步进增量，确保每个词界均留出清晰呼吸空隙。
    let pitch_at = |node: &BoxNode, left_text: &str, right_text: &str| -> f64 {
        let clusters = &node.texts[0].clusters;
        let idx = clusters
            .windows(2)
            .position(|w| w[0].text == left_text && w[1].text == right_text)
            .expect("应找到目标相邻字素边界");
        clusters[idx + 1].rects[0].x - clusters[idx].rects[0].x
    };
    for (left_ch, right_ch) in [("語", "C"), ("4", "組")] {
        let base_pitch = pitch_at(base_mixed, left_ch, right_ch);
        let pub_pitch = pitch_at(pub_mixed, left_ch, right_ch);
        assert!(
            pub_pitch - base_pitch >= 1.5,
            "边界 `{left_ch}|{right_ch}` 应具备清晰和欧间距增量：pub_pitch={pub_pitch}, base_pitch={base_pitch}"
        );
    }

    let punct_saved = base_punct.rect.width - pub_punct.rect.width;
    assert!(
        punct_saved > 12.0,
        "连续约物「釈義。」（補足。）在出版级模式下应执行紧凑挤压（节省 > 12px）：pub={}, base={}, saved={punct_saved}",
        pub_punct.rect.width,
        base_punct.rect.width
    );
}

#[test]
fn v2_multilingual_arabic_kashida_and_akshara_zero_split_scorecard() {
    let Some(fonts_dir) = conformance_fonts_dir() else {
        return;
    };

    // 1. 阿拉伯语全音标《古兰经》/ 文学两端对齐段落：量化词间空白膨胀比
    let build_arabic_html = |align_css: &str| {
        format!(
            r#"<!doctype html><html lang="ar" dir="rtl"><link rel="stylesheet" href="fonts.css">
            <style>
                body {{ margin: 0; font-family: var(--fl-font-arabic); font-size: 20px; }}
                p {{ margin: 0; }}
                #ar-literary {{ width: 280px; {align_css} }}
                #ar-harakat {{ width: 360px; line-height: normal; {align_css} }}
            </style>
            <body>
                <p id="ar-literary">اللغة العربية الجميلة</p>
                <p id="ar-harakat">بِسْمِ اللَّهِ الرَّحْمَٰنِ الرَّحِيمِ</p>
            </body></html>"#
        )
    };

    let mut ar_opts = base_options("v2/arabic-kashida-scorecard.html");
    ar_opts.font_size_px = 20.0;

    let ar_natural = render_html(
        &build_arabic_html("text-align: start;"),
        &fonts_dir,
        &ar_opts,
    )
    .unwrap()
    .layout_dump;
    let ar_baseline = glyph_metrics::with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(
            &build_arabic_html(
                "text-align: justify; text-align-last: justify; text-justify: inter-word;",
            ),
            &fonts_dir,
            &ar_opts,
        )
        .unwrap()
        .layout_dump
    });
    let ar_publication = render_html(
        &build_arabic_html("text-align: justify; text-align-last: justify; text-justify: kashida;"),
        &fonts_dir,
        &ar_opts,
    )
    .unwrap()
    .layout_dump;

    for (idx, label) in [(0usize, "文学阿拉伯语"), (1usize, "全音标阿拉伯语")] {
        let nat_c = &ar_natural.root.children[1].children[idx].texts[0].clusters;
        let base_c = &ar_baseline.root.children[1].children[idx].texts[0].clusters;
        let pub_c = &ar_publication.root.children[1].children[idx].texts[0].clusters;

        let (nat_gaps, nat_word_span) = arabic_inter_word_gaps(nat_c);
        let (base_gaps, base_word_span) = arabic_inter_word_gaps(base_c);
        let (pub_gaps, pub_word_span) = arabic_inter_word_gaps(pub_c);

        assert!(
            !nat_gaps.is_empty()
                && base_gaps.len() == nat_gaps.len()
                && pub_gaps.len() == nat_gaps.len(),
            "{label} 应保持同一行词间空白可比：nat={nat_gaps:?}, base={base_gaps:?}, pub={pub_gaps:?}"
        );

        let peak_ratio = |gaps: &[f64]| -> f64 {
            gaps.iter()
                .zip(&nat_gaps)
                .map(|(&g, &n)| g / n.max(0.5))
                .fold(0.0_f64, f64::max)
        };
        let base_peak_ratio = peak_ratio(&base_gaps);
        let pub_peak_ratio = peak_ratio(&pub_gaps);

        assert!(
            base_peak_ratio > 3.0,
            "{label} 归档纯拉空格基线应出现显著词间空白膨胀：base_peak_ratio={base_peak_ratio:.2}, base_gaps={base_gaps:?}, nat_gaps={nat_gaps:?}"
        );
        assert!(
            pub_peak_ratio < base_peak_ratio * 0.45,
            "{label} 启用 text-justify: kashida 后词间空格膨胀峰值应大幅低于基线：pub={pub_peak_ratio:.2} vs base={base_peak_ratio:.2}"
        );
        assert!(
            pub_word_span > nat_word_span + 30.0,
            "{label} Kashida 应由词内书法基线分担拉伸：pub_word_span={pub_word_span:.2}, nat_word_span={nat_word_span:.2}"
        );
        assert!(
            (base_word_span - nat_word_span).abs() < 2.0,
            "{label} 归档基线不应进行词内书法拉伸：base_word_span={base_word_span:.2}, nat_word_span={nat_word_span:.2}"
        );
    }

    // 2. 泰语、缅甸语、高棉语、天城文、藏文、传统蒙古文混合窄栏压力卡片：
    //    统计正字法音节簇拆裂率（Akshara Split Rate），出版级模式必须精确为 0.0%。
    let stress_html = r#"<!doctype html><html><link rel="stylesheet" href="fonts.css">
        <style>
            body { margin: 0; font-size: 16px; line-height: 1.5; }
            .card { margin: 0; word-break: break-all; }
            #th { font-family: var(--fl-font-thai); width: 44px; }
            #my { font-family: var(--fl-font-myanmar); width: 40px; }
            #km { font-family: var(--fl-font-khmer); width: 44px; }
            #hi { font-family: var(--fl-font-devanagari); width: 44px; }
            #bo { font-family: var(--fl-font-tibetan); width: 52px; }
            #mn { font-family: var(--fl-font-mongolian); font-size: 18px; writing-mode: vertical-lr; height: 96px; }
        </style>
        <body>
            <div id="th" class="card" lang="th">เมืองเด็กๆประเทศไทย</div>
            <div id="my" class="card" lang="my">အင်္ဂလိပ်မြန်မာကျောင်းသား</div>
            <div id="km" class="card" lang="km">ស្ត្រីខ្មែរក្រុមធម៌កាត់</div>
            <div id="hi" class="card" lang="hi">क्षत्रियसोऽहम्दुःखसंस्कृत</div>
            <div id="bo" class="card" lang="bo">བོད་སྐད་།བོད&#x0F0C;སྐད་སྒྲ་རིག་པ་༎</div>
            <div id="mn" class="card" lang="mn">ᠮᠣᠩᠭᠣᠯ&#x202F;ᠤᠨ ᠪᠢᠴᠢᠭ&#x202F;ᠦᠨ ᠦᠰᠦᠭ&#x202F;ᠢ</div>
        </body></html>"#;

    let stress_opts = base_options("v2/multilingual-akshara-stress.html");
    let pub_stress = render_html(stress_html, &fonts_dir, &stress_opts)
        .unwrap()
        .layout_dump;
    let base_stress = glyph_metrics::with_backend(GlyphMetricsBackend::FreeType, || {
        render_html(stress_html, &fonts_dir, &stress_opts)
            .unwrap()
            .layout_dump
    });

    let scripts = [
        (0usize, "泰语", false),
        (1usize, "缅甸语", false),
        (2usize, "高棉语", false),
        (3usize, "天城文", false),
        (4usize, "藏文", false),
        (5usize, "传统蒙古文", true),
    ];

    let mut pub_total_units = 0usize;
    let mut pub_total_splits = 0usize;
    let mut base_total_units = 0usize;
    let mut base_total_splits = 0usize;

    for (idx, name, vertical) in scripts {
        let pub_node = &pub_stress.root.children[1].children[idx];
        let base_node = &base_stress.root.children[1].children[idx];

        let (pub_lines, pub_units, pub_splits) = akshara_split_counts(pub_node, vertical);
        let (_base_lines, base_units, base_splits) = akshara_split_counts(base_node, vertical);

        assert!(
            pub_lines >= 2,
            "{name} 窄栏压力卡片应触发实际多行/多列折行：lines={pub_lines}"
        );
        assert!(
            pub_units >= 3,
            "{name} 应覆盖不少于 3 个受检正字法音节簇/粘连单元：units={pub_units}"
        );
        assert_eq!(
            pub_splits, 0,
            "{name} 在出版级 break-all 窄栏折行下严禁拆裂任何音节簇/粘连单元：splits={pub_splits}/{pub_units}"
        );

        pub_total_units += pub_units;
        pub_total_splits += pub_splits;
        base_total_units += base_units;
        base_total_splits += base_splits;
    }

    let pub_split_rate = pub_total_splits as f64 / pub_total_units as f64;
    let base_split_rate = base_total_splits as f64 / base_total_units.max(1) as f64;
    assert_eq!(
        pub_total_splits, 0,
        "多语种窄栏压力卡片总正字法音节簇拆裂数必须精确为 0：splits={pub_total_splits}/{pub_total_units}"
    );
    assert!(
        pub_split_rate.abs() < 1e-12,
        "多语种窄栏压力卡片总正字法音节簇拆裂率必须精确为 0.0%：rate={pub_split_rate:.6}"
    );
    assert!(
        pub_split_rate <= base_split_rate,
        "出版级音节拆裂率（{pub_split_rate:.4}）不得劣于归档基线（{base_split_rate:.4}）"
    );
}
