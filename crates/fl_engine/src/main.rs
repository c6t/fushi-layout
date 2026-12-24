//! `fl-engine` 命令行：渲染 HTML 用例并导出 L1 布局树（`fl-tree/2`）与可选 fl-display 帧 / PNG，
//! 或运行 `line-breaks` 子命令批量导出断行点供探针与 Chromium 比对。
//!
//! ```text
//! fl-engine <用例.html> [--case-id <id>] [--out <l1.json>] [--png-out <帧.png> [--painter tiny-skia|windows-skia]] [--frame-out <帧.json>] [--unsupported-out <统计.json>] [--scripts [--step N | --step-count]]
//!           [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//!           [--writing-mode horizontal-tb|vertical-rl|vertical-lr] [--theme light|dark|sepia] [--ui-scale 1] [--lang <bcp47>] [--kihon-hanmen] [--hanging-punctuation] [--harmonize-fonts] [--punctuation-style normal|kaiming|fullwidth] [--matrix-injection layer|style-element|none] [--restore-nested-anchors <数量>] [--host-row-groups <逗号分隔路径>] [--hyphen-data <目录>] [--glyph-metrics exact|directwrite|freetype] [--pointers none|fine_hover,coarse] [--resource-root <目录> [--local-images]]
//! fl-engine line-breaks [--input <cases.tsv>] [--with-white-space] [--zero-width]
//! ```
//!
//! `--local-images` 对静态页面启用宿主的本地图片读取和解码，仅从显式 `--resource-root` 下读取。
//! `--lang <bcp47>` 为未写 `<html lang="...">` 的词典词条、卡片片段设置文档级默认语种回退（如 `ja`、`zh-Hans`），
//! 激活对应语种的 OpenType `locl`、约物挤压、断行与连字符词典；文档节点显式声明的 `lang` 属性仍优先。
//! `--kihon-hanmen`、`--hanging-punctuation`、`--harmonize-fonts` 与 `--punctuation-style normal|kaiming|fullwidth`
//! 通过最低优先级零特指度宿主矩阵级联层注入东亚基本版面网格、句读悬挂、跨字体视觉字号协调与标点宽度制度；
//! 页面作者显式编写的 CSS 始终按标准层叠优先覆盖。
//! `--matrix-injection` 必须与生成参考答案的提取器一致：main 的 `extract.mjs`（#22 合入后）用 `layer`（默认），
//! #22 之前 main 版 `extract.mjs` 的写法是 `style-element`。`--hyphen-data` 指向 Chromium 的 `hyphen-data`
//! 目录（`hyph-<locale>.hyb`），同名覆盖内置词典；不给则只用内置词典（见 data/hyphenation）。`--glyph-metrics` 选择字形前进宽度
//! 度量后端（见 `glyph_metrics`）：默认固定为 `exact`（双精度精确线性度量）；归档对照后端 `freetype`（Linux / Android Chrome）
//! 与 `directwrite`（Windows Chrome）仅供历史容器对照诊断。默认先读环境变量 `FL_GLYPH_METRICS`，未设置时固定为 `exact`。

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::ExitCode;

use fl_engine::glyph_metrics::GlyphMetricsBackend;
use fl_engine::pipeline;
use fl_engine::style::{LineBreak, MatrixInjection, WhiteSpace, WordBreak};
use fl_engine::text::{
    apply_overflow_cluster_floor, line_break_opportunities_with_white_space,
    resegment_dictionary_at_line_start,
};
use fl_engine::RenderOptions;

#[path = "text/line_start.rs"]
mod line_start;
mod scripted;
use fl_engine::select_painter;

const USAGE: &str = "用法：
  fl-engine <用例.html> [--case-id <id>] [--out <l1.json>] [--png-out <帧.png> [--painter tiny-skia|windows-skia]] [--frame-out <帧.json>] [--unsupported-out <统计.json>] [--scripts [--step N | --step-count]]
            [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
            [--writing-mode horizontal-tb|vertical-rl|vertical-lr] [--theme light|dark|sepia] [--ui-scale 1] [--lang <bcp47>] [--kihon-hanmen] [--hanging-punctuation] [--harmonize-fonts] [--punctuation-style normal|kaiming|fullwidth] [--matrix-injection layer|style-element|none] [--restore-nested-anchors <数量>] [--host-row-groups <逗号分隔路径>] [--hyphen-data <目录>] [--glyph-metrics exact|directwrite|freetype] [--pointers none|fine_hover,coarse] [--resource-root <目录> [--local-images]]
  fl-engine --batch-jsonl  (标准输入逐行传入渲染 argv 数组，须带 --out 或 --step-count)
  已废弃：--display-list-out <dl.json> 输出旧版简化显示列表，请改用 --frame-out。
  fl-engine line-breaks [--input <cases.tsv>] [--with-white-space] [--zero-width]
  默认导出整段候选断点；--zero-width 依次取最早可断位置，并像实际排版一样重判行首连字符。
  此选项只模拟行首上下文，不度量字形；完整行结构由 layout_probe.mjs 验证。
  --local-images 仅读取显式 --resource-root 下的本地图片，使用静态宿主与可移植绘制端。
  --resource-root 限定本地资源（子框架、样式表、@import、字体）必须位于的目录；命令行是开发者
  工具，缺省取用例文件所在卷的根（只做 UNC / 设备路径 / 普通文件 / 字节上限检查）。产品宿主经库 API
  调用，缺省资源根是文档基准目录（见 RenderOptions::resource_root）。";

/// `path`（规范化后）所在卷的根目录（Windows 为 `\\?\D:\`，Unix 为 `/`）。
fn volume_root(path: &Path) -> Option<std::path::PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
    canonical.ancestors().last().map(Path::to_path_buf)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&argv) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
    }
}

fn run(argv: &[&str]) -> Result<(), String> {
    if argv.is_empty() || matches!(argv, ["-h" | "--help"]) {
        return Err(USAGE.to_owned());
    }
    if argv[0] == "line-breaks" {
        return run_line_breaks(&argv[1..]);
    }

    if argv == ["--batch-jsonl"] {
        return batch_render(io::stdin().lock(), io::stdout().lock());
    }
    if let Some(count) = render_args(argv, false)? {
        println!("{count}");
    }
    Ok(())
}

/// 一次启动处理多个互不共享 DOM、脚本运行时和样式状态的页面。每个输入恰好对应一条小响应。
fn batch_render(reader: impl BufRead, mut out: impl Write) -> Result<(), String> {
    let mut failed = false;
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        let args: Vec<String> = serde_json::from_str(&line)
            .map_err(|e| format!("第 {} 条渲染命令无效：{e}", index + 1))?;
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let row = match render_args(&argv, true) {
            Ok(count) => serde_json::json!({"index":index,"status":0,"count":count}),
            Err(error) => {
                failed = true;
                serde_json::json!({"index":index,"status":2,"error":error})
            }
        };
        writeln!(out, "{row}").map_err(|e| e.to_string())?;
    }
    if failed {
        return Err("批量渲染有失败项".into());
    }
    Ok(())
}

fn render_args(argv: &[&str], batch: bool) -> Result<Option<usize>, String> {
    let mut html_path: Option<&str> = None;
    let mut case_id: Option<String> = None;
    let mut out_path: Option<&str> = None;
    let mut scripts = false;
    let mut step: Option<usize> = None;
    let mut count_steps = false;
    let mut unsupported_path: Option<&str> = None;
    let mut frame_path: Option<&str> = None;
    let mut painter_name = None;
    let mut png_path: Option<&str> = None;
    let mut dl_out_path: Option<&str> = None;
    let mut axes = pipeline::Axes::default();
    let mut restore_anchors = None;
    let mut row_groups = None;
    let mut vw: f64 = 360.0;
    let mut vh: f64 = 640.0;
    let mut dpr: f64 = 2.0;
    let mut font_size: f64 = 16.0;
    let mut line_height = "normal".to_owned();
    let mut matrix_injection = MatrixInjection::Layer;
    let mut hyphen_data_dir: Option<std::path::PathBuf> = None;
    let mut local_images = false;
    let mut resource_root: Option<std::path::PathBuf> = None;
    let mut default_lang: Option<&str> = None;
    let mut kihon_hanmen = false;
    let mut hanging_punctuation = false;
    let mut harmonize_fonts = false;
    let mut punctuation_style: Option<&'static str> = None;
    // 环境变量非法时报错退出，而不是在首次排版初始化线程后端时 panic。
    let mut glyph_metrics = fl_engine::glyph_metrics::try_initial_backend()?;
    let mut pointers = None;

    let mut i: usize = 0;
    while i < argv.len() {
        let a = argv[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= argv.len() {
                return Err(format!("{a} 缺少参数"));
            }
            *idx += 1;
            Ok(argv[*idx])
        };
        match a {
            "--case-id" => case_id = Some(next(&mut i)?.to_owned()),
            "--out" => out_path = Some(next(&mut i)?),
            "--scripts" => scripts = true,
            "--step" => step = Some(next(&mut i)?.parse().map_err(|_| "脚本步号非法")?),
            "--step-count" => count_steps = true,
            "--unsupported-out" => unsupported_path = Some(next(&mut i)?),
            "--frame-out" => frame_path = Some(next(&mut i)?),
            "--painter" => painter_name = Some(next(&mut i)?),
            "--png-out" => png_path = Some(next(&mut i)?),
            "--display-list-out" => {
                warn_display_list_deprecated();
                dl_out_path = Some(next(&mut i)?);
            }
            "--host-row-groups" => row_groups = Some(next(&mut i)?),
            "--restore-nested-anchors" => {
                restore_anchors = Some(
                    next(&mut i)?
                        .parse::<std::num::NonZeroUsize>()
                        .map_err(|_| "嵌套链接数量必须是正整数")?
                        .get(),
                );
            }
            "--pointers" => {
                if pointers.is_some() {
                    return Err("--pointers 不可重复".into());
                }
                let raw = next(&mut i)?;
                let mut devices = Vec::new();
                if raw != "none" {
                    for name in raw.split(',') {
                        let device = serde_json::from_value::<fl_engine::style::Pointer>(serde_json::Value::String(name.to_owned()))
                            .map_err(|_| "--pointers 只接受 none 或以逗号分隔的 fine、fine_hover、coarse、coarse_hover")?;
                        if devices.contains(&device) {
                            return Err("--pointers 不可重复同一能力".into());
                        }
                        devices.push(device);
                    }
                }
                pointers = Some(fl_engine::style::Pointers::new(&devices));
            }
            "--writing-mode" => axes.writing_mode = next(&mut i)?,
            "--theme" => axes.theme = next(&mut i)?,
            "--ui-scale" => axes.scale = next(&mut i)?.parse().map_err(|_| "缩放非法")?,
            "--lang" => default_lang = Some(next(&mut i)?),
            "--kihon-hanmen" => kihon_hanmen = true,
            "--hanging-punctuation" => hanging_punctuation = true,
            "--harmonize-fonts" => harmonize_fonts = true,
            "--punctuation-style" => {
                let raw = next(&mut i)?;
                punctuation_style = Some(match raw {
                    "normal" => "normal",
                    "kaiming" => "kaiming",
                    "fullwidth" => "fullwidth",
                    _ => {
                        return Err(format!(
                            "--punctuation-style 只接受 normal / kaiming / fullwidth：{raw}"
                        ));
                    }
                });
            }
            "--viewport" => {
                let raw = next(&mut i)?;
                let (w, h) = raw
                    .split_once('x')
                    .ok_or_else(|| format!("--viewport 格式应为 WxH：{raw}"))?;
                vw = w.parse().map_err(|_| format!("视口宽非法：{raw}"))?;
                vh = h.parse().map_err(|_| format!("视口高非法：{raw}"))?;
            }
            "--dpr" => {
                let raw = next(&mut i)?;
                dpr = raw.parse().map_err(|_| format!("--dpr 非法：{raw}"))?;
            }
            "--font-size" => {
                let raw = next(&mut i)?;
                font_size = raw
                    .parse()
                    .map_err(|_| format!("--font-size 非法：{raw}"))?;
            }
            "--line-height" => line_height = next(&mut i)?.to_owned(),
            "--matrix-injection" => {
                let raw = next(&mut i)?;
                matrix_injection = MatrixInjection::parse(raw).ok_or_else(|| {
                    format!("--matrix-injection 只接受 layer / style-element / none：{raw}")
                })?;
            }
            "--hyphen-data" => hyphen_data_dir = Some(next(&mut i)?.into()),
            "--local-images" => local_images = true,
            "--resource-root" => resource_root = Some(next(&mut i)?.into()),
            "--glyph-metrics" => {
                let raw = next(&mut i)?;
                glyph_metrics = GlyphMetricsBackend::parse(raw).ok_or_else(|| {
                    format!("--glyph-metrics 只接受 exact / directwrite / freetype：{raw}")
                })?;
            }
            other if other.starts_with("--") => return Err(format!("未知参数：{other}\n{USAGE}")),
            other => {
                if html_path.is_some() {
                    return Err(USAGE.to_owned());
                }
                html_path = Some(other);
            }
        }
        i += 1;
    }

    if count_steps && unsupported_path.is_some() {
        return Err("--step-count 不进行渲染，无法收集样式诊断".into());
    }
    if painter_name.is_some() && (png_path.is_none() || count_steps) {
        return Err("--painter 只用于 --png-out".into());
    }
    let (build_frame, draw) = select_painter(painter_name.unwrap_or("tiny-skia"))?;
    // 批量模式逐行重设，未给参数的行回到初始后端（环境变量或固定默认值）。
    fl_engine::glyph_metrics::set_backend(glyph_metrics);
    let path = Path::new(html_path.ok_or_else(|| USAGE.to_owned())?);
    let image_root = if local_images {
        if scripts || painter_name.is_some_and(|name| name != "tiny-skia") {
            return Err("--local-images 仅用于可移植绘制端的静态页面".into());
        }
        let dir = resource_root
            .as_deref()
            .ok_or("--local-images 需要显式 --resource-root")?;
        let (_, root) =
            fl_engine::local_resource::ResourceRoot::directory(dir).ok_or("本地图片资源根无效")?;
        root.check(path, u64::MAX)
            .ok_or("文档必须在本地图片资源根内")?;
        Some(root)
    } else {
        None
    };
    let resolved_case_id = case_id.unwrap_or_else(|| path.to_string_lossy().replace('\\', "/"));
    let opts = RenderOptions {
        case_id: resolved_case_id,
        viewport_width: vw,
        viewport_height: vh,
        device_pixel_ratio: dpr,
        font_size_px: font_size,
        line_height,
        matrix_injection,
        hyphen_data_dir,
        // 命令行缺省取用例文件所在卷的根：语料按 `../../../fonts/fonts.css` 引用仓库里的锁定字体。
        resource_root: resource_root.or_else(|| volume_root(path)),
    };

    if ((step.is_some() || count_steps) && !scripts)
        || (step.is_some() && count_steps)
        || (scripts && (restore_anchors.is_some() || row_groups.is_some()))
    {
        return Err(USAGE.into());
    }
    if scripts {
        scripted::validate_path(path)?;
    }
    if batch && !count_steps && out_path.is_none() {
        return Err("批量渲染必须指定 --out".into());
    }
    let html = fs::read_to_string(path)
        .map_err(|e| format!("读不到 HTML 文件 {}：{e}", path.display()))?;
    let pointers = pointers.unwrap_or_default();
    if count_steps {
        return pointers
            .with_file_input(|| scripted::step_count(&html, path, &opts, &axes))
            .map(Some);
    }
    let host_matrix_css = build_host_matrix_css(
        kihon_hanmen,
        hanging_punctuation,
        harmonize_fonts,
        punctuation_style,
    );
    let render = || -> Result<fl_engine::layout::LayoutOutput, String> {
        // 带脚本时子框架文档来自脚本协调器（脚本执行后的快照）；否则由流水线按 iframe 属性读取。
        let (html, frames) = if let Some(n) = step {
            let snap = scripted::snapshot_step(&html, path, n, &opts, &axes)?;
            (snap.html, Some(snap.frames))
        } else if scripts {
            let snap = scripted::snapshot(&html, path, &opts, &axes)?;
            (snap.html, Some(snap.frames))
        } else {
            (html, None)
        };
        let frames = frames.as_deref();
        let base = path.parent().unwrap_or(Path::new("."));
        let mut dom = if let Some(count) = restore_anchors {
            parse_host_snapshot(&html, count)?
        } else {
            fl_engine::dom::DomTree::parse_document(&html)
        };
        dom.dom.set_default_lang(default_lang);
        dom.dom.set_host_matrix_css(host_matrix_css.as_deref());
        if let Some(paths) = row_groups {
            host_rows::restore(&mut dom.dom, paths)?;
        }
        Ok(
            if image_root.is_some() || png_path.is_some() || frame_path.is_some() {
                let (output, fonts, frame) = if let Some(root) = image_root {
                    // 阅读器在每本书的资源根内渲染已经定格的静态快照。与宿主共用选图、限额和解码。
                    let host = pipeline::render_host_tree_with_pointers(
                        dom, base, &opts, &axes, root, None, pointers,
                    )?;
                    (host.layout, host.fonts, host.frame)
                } else {
                    // 主文档按文件路径渲染：子框架自引用判定把主文档计入祖先链。
                    build_frame(dom, path, &opts, &axes, frames)?
                };
                if let Some(path) = frame_path {
                    if let Some(dir) = Path::new(path)
                        .parent()
                        .filter(|d| !d.as_os_str().is_empty())
                    {
                        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                    }
                    fs::write(path, serde_json::to_vec(&frame).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                }
                if let Some(p) = png_path {
                    let image = draw(&frame, &fonts)?;
                    if let Some(parent) =
                        Path::new(p).parent().filter(|d| !d.as_os_str().is_empty())
                    {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    image.save_png(p).map_err(|e| format!("写不了 {p}：{e}"))?;
                }
                output
            } else {
                match frames {
                    Some(frames) => {
                        pipeline::render_parsed_dom_with_frames(dom, base, &opts, &axes, frames)?.0
                    }
                    None => pipeline::render_parsed_file(dom, path, &opts, &axes)?.0,
                }
            },
        )
    };
    let render = || pointers.with_file_input(render);
    let mut output = if let Some(file) = unsupported_path {
        let (result, mut report) = fl_engine::style::unsupported::collect(render);
        report.render_succeeded = Some(result.is_ok());
        if let Some(dir) = Path::new(file)
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
        {
            fs::create_dir_all(dir).map_err(|e| format!("创建统计目录失败：{e}"))?;
        }
        fs::write(
            file,
            serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("写不了 {file}：{e}"))?;
        result?
    } else {
        render()?
    };
    if let Some(n) = step.filter(|&n| n > 0) {
        output
            .layout_dump
            .meta
            .variant
            .push_str(&format!("-step{n}"));
    }
    let dump_json = format!("{}\n", output.layout_dump.to_json());

    if let Some(p) = out_path {
        if let Some(parent) = Path::new(p).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(p, &dump_json).map_err(|e| format!("写不了 {p}：{e}"))?;
    } else {
        print!("{dump_json}");
    }

    if let Some(p) = dl_out_path {
        if let Some(parent) = Path::new(p).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        let dl_json =
            serde_json::to_string_pretty(&output.display_list).expect("DisplayList 序列化不会失败");
        fs::write(p, format!("{dl_json}\n")).map_err(|e| format!("写不了 {p}：{e}"))?;
    }

    Ok(None)
}

/// 根据命令行排版增强开关拼出零特指度 `:where(...)` 宿主矩阵 CSS 规则。
fn build_host_matrix_css(
    kihon_hanmen: bool,
    hanging_punctuation: bool,
    harmonize_fonts: bool,
    punctuation_style: Option<&str>,
) -> Option<String> {
    let mut rules = Vec::new();
    if kihon_hanmen {
        rules.push(
            "  :where(body) { line-grid: create kihon-hanmen; line-snap: baseline; }".to_owned(),
        );
    }
    if hanging_punctuation {
        rules.push(
            "  :where(p, li, blockquote, dd) { hanging-punctuation: first allow-end; }".to_owned(),
        );
    }
    if harmonize_fonts {
        rules.push("  :where(:root) { -fl-font-harmonize: auto; }".to_owned());
    }
    if let Some(mode) = punctuation_style {
        rules.push(format!(
            "  :where(:root) {{ -fl-punctuation-style: {mode}; }}"
        ));
    }
    (!rules.is_empty()).then(|| rules.join("\n"))
}

/// `--display-list-out` 已废弃（docs/display.md「旧版显示列表的废弃」）：每个进程只提示一次，
/// 输出内容保持不变，直到按废弃流程移除。
fn warn_display_list_deprecated() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!(
            "警告：--display-list-out 已废弃，只输出简化命令，不描述图层与资源；请改用 --frame-out（fl-display 帧）。"
        );
    }
}

/// 零宽探针假设每个不可断片段都会溢出。保留最早的合法边界，再从新行起点
/// 重判 LB20a。连字符已经和后面的字母一起排入本行时，不能再粘住整个单词。
fn apply_zero_width_line_starts(text: &str, breaks: &mut std::collections::BTreeSet<usize>) {
    let mut start = 0;
    breaks.retain(|&end| {
        let prefix = &text[start..end];
        if line_start::joins_initial_hyphen(prefix, &text[end..])
            && fl_engine::text::segment_graphemes(prefix).len() == 1
        {
            return false;
        }
        start = end;
        true
    });
}

/// 零宽探针的每个断点都是新行行首。Blink 在行首重设 ICU 断行器，行首所在的词典段
/// 从这里重新切分，所以逐个行首修正其后的断点。
fn apply_zero_width_dictionary_line_starts(
    text: &str,
    lb: LineBreak,
    wb: WordBreak,
    lang: Option<&str>,
    breaks: &mut std::collections::BTreeSet<usize>,
) {
    let mut start = 0;
    while let Some(&next) = breaks.range(start + 1..).next() {
        if next >= text.len() {
            break;
        }
        resegment_dictionary_at_line_start(text, next, lb, wb, lang, breaks);
        start = next;
    }
}

/// 解析 `line-breaks` 子命令并按 TSV（`lang\tline-break\tword-break\ttext` 或可选
/// `lang\tline-break\tword-break\twhite-space\ttext`）逐行输出断行标量下标。
fn run_line_breaks(argv: &[&str]) -> Result<(), String> {
    let mut input_path: Option<&str> = None;
    let mut has_white_space_col = false;
    let mut zero_width = false;
    let mut i = 0;
    while i < argv.len() {
        match argv[i] {
            "--input" => {
                if i + 1 >= argv.len() {
                    return Err("--input 缺少参数".to_owned());
                }
                i += 1;
                input_path = Some(argv[i]);
            }
            "--with-white-space" => has_white_space_col = true,
            "--zero-width" => zero_width = true,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("line-breaks 未知参数：{other}\n{USAGE}")),
        }
        i += 1;
    }

    let reader: Box<dyn BufRead> = match input_path {
        Some(p) => {
            let file = fs::File::open(p).map_err(|e| format!("读不到 {p}：{e}"))?;
            Box::new(BufReader::new(file))
        }
        None => Box::new(BufReader::new(io::stdin())),
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("读取第 {} 行失败：{e}", line_no + 1))?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let col_count = if has_white_space_col { 5 } else { 4 };
        let mut fields = line.splitn(col_count, '\t');
        let lang_raw = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 lang 列", line_no + 1))?;
        let lb_raw = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 line-break 列", line_no + 1))?;
        let wb_raw = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 word-break 列", line_no + 1))?;
        let ws = if has_white_space_col {
            let ws_raw = fields
                .next()
                .ok_or_else(|| format!("第 {} 行缺少 white-space 列", line_no + 1))?;
            match ws_raw {
                "normal" => WhiteSpace::Normal,
                "nowrap" => WhiteSpace::Nowrap,
                "pre" => WhiteSpace::Pre,
                "pre-wrap" => WhiteSpace::PreWrap,
                "pre-line" => WhiteSpace::PreLine,
                "break-spaces" => WhiteSpace::BreakSpaces,
                other => return Err(format!("第 {} 行未知 white-space：{other}", line_no + 1)),
            }
        } else {
            WhiteSpace::Normal
        };
        let text = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 text 列", line_no + 1))?;

        let lang = if lang_raw.is_empty() {
            None
        } else {
            Some(lang_raw)
        };
        let lb = match lb_raw {
            "auto" => LineBreak::Auto,
            "normal" => LineBreak::Normal,
            "strict" => LineBreak::Strict,
            "loose" => LineBreak::Loose,
            "anywhere" => LineBreak::Anywhere,
            other => return Err(format!("第 {} 行未知 line-break：{other}", line_no + 1)),
        };
        let wb = match wb_raw {
            "normal" => WordBreak::Normal,
            "break-all" => WordBreak::BreakAll,
            "keep-all" => WordBreak::KeepAll,
            other => return Err(format!("第 {} 行未知 word-break：{other}", line_no + 1)),
        };

        let byte_to_char: BTreeMap<usize, usize> = text
            .char_indices()
            .enumerate()
            .map(|(char_idx, (byte_idx, _))| (byte_idx, char_idx))
            .collect();
        let mut breaks = line_break_opportunities_with_white_space(text, lb, wb, ws, lang);
        if zero_width && wb == WordBreak::BreakAll && lb != LineBreak::Anywhere {
            apply_zero_width_line_starts(text, &mut breaks);
        }
        if zero_width && !matches!(ws, WhiteSpace::Nowrap | WhiteSpace::Pre) {
            apply_zero_width_dictionary_line_starts(text, lb, wb, lang, &mut breaks);
            // 每一行都溢出：Blink 只在行首所在字形簇的最后一个字符之后找断点。探针不整形，
            // 字形簇按不依赖字体的近似（见 fallback_glyph_cluster_ends）。
            apply_overflow_cluster_floor(text, &mut breaks);
        }
        let indices: Vec<String> = breaks
            .into_iter()
            .filter(|&b| b > 0 && b < text.len())
            .filter_map(|b| byte_to_char.get(&b).map(usize::to_string))
            .collect();
        writeln!(out, "{}", indices.join(","))
            .map_err(|e| format!("写出第 {} 行失败：{e}", line_no + 1))?;
    }
    out.flush().map_err(|e| format!("刷新输出失败：{e}"))?;
    Ok(())
}

mod host_rows;

/// Fushi 宿主专用快照编解码。普通 HTML 的同名自定义标签不受影响。
fn parse_host_snapshot(
    html: &str,
    expected: usize,
) -> Result<fl_engine::dom::ParsedDocument, String> {
    use fl_engine::dom::{DomTree, NodeKind};
    let mut dom = DomTree::parse_document(html);
    let mut restored = 0;
    for node in &mut dom.dom.nodes {
        if let NodeKind::Element { tag, .. } = &mut node.kind {
            if tag == "fl-frozen-anchor" {
                *tag = "a".to_owned();
                restored += 1;
            }
        }
    }
    if restored != expected {
        return Err(format!(
            "嵌套链接恢复数量不符，期望 {expected}，实际 {restored}"
        ));
    }
    Ok(dom)
}

#[cfg(test)]
mod batch_tests {
    use super::{batch_render, select_painter};
    #[test]
    fn painter_selection_never_falls_back() {
        assert!(select_painter("tiny-skia").is_ok());
        assert!(select_painter("unknown").is_err());
        assert_eq!(
            select_painter("windows-skia").is_ok(),
            cfg!(all(windows, feature = "windows-skia"))
        );
    }

    #[test]
    fn local_images_require_a_contained_document_and_are_scoped_to_one_batch_row() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("fl-book-images-{}", std::process::id()));
        let book = dir.join("book");
        let pages = book.join("pages");
        fs::create_dir_all(&pages).unwrap();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32"><rect width="48" height="32" fill="blue"/></svg>"#;
        fs::write(book.join("blue glass.svg"), svg).unwrap();
        fs::write(dir.join("outside.svg"), svg).unwrap();
        let input = pages.join("page.html");
        fs::write(&input, r#"<!doctype html><body><img src="../blue%20glass.svg"><img src="../../outside.svg"></body>"#).unwrap();
        let input = input.to_str().unwrap();
        let book = book.to_str().unwrap();
        assert!(super::render_args(&[input, "--local-images"], false).is_err());
        assert!(super::render_args(
            &[
                input,
                "--local-images",
                "--resource-root",
                pages.join("missing").to_str().unwrap()
            ],
            false
        )
        .is_err());
        fs::create_dir_all(dir.join("other")).unwrap();
        assert!(super::render_args(
            &[
                input,
                "--local-images",
                "--resource-root",
                dir.join("other").to_str().unwrap()
            ],
            false
        )
        .is_err());
        let mut batch = String::new();
        for i in 0..2 {
            let output = dir.join(format!("{i}.json"));
            let mut args = vec![
                input,
                "--resource-root",
                book,
                "--out",
                output.to_str().unwrap(),
            ];
            if i == 0 {
                args.push("--local-images");
            }
            batch.push_str(&serde_json::to_string(&args).unwrap());
            batch.push('\n');
        }
        batch_render(batch.as_bytes(), Vec::new()).unwrap();
        for (i, expected) in [[48., 32.], [0., 0.]].into_iter().enumerate() {
            let tree: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.join(format!("{i}.json"))).unwrap()).unwrap();
            let images = tree["root"]["children"][1]["children"].as_array().unwrap();
            assert_eq!(images.len(), 2);
            for (image, [width, height]) in images.iter().zip([expected, [0., 0.]]) {
                assert_eq!(image["rect"]["width"].as_f64(), Some(width));
                assert_eq!(image["rect"]["height"].as_f64(), Some(height));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pointer_profiles_are_scoped_to_one_batch_row() {
        use std::fs;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let input = root.join("tests/corpus/media-pointer-hover.html");
        let dir = std::env::temp_dir().join(format!("fl-pointers-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut batch = String::new();
        for (i, profile) in [
            Some("fine_hover"),
            Some("coarse,fine_hover"),
            None,
            Some("none"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut args = vec![
                input.to_str().unwrap().to_owned(),
                "--out".to_owned(),
                dir.join(format!("{i}.json")).to_str().unwrap().to_owned(),
            ];
            if let Some(p) = profile {
                args.extend(["--pointers".to_owned(), p.to_owned()]);
            }
            batch.push_str(&serde_json::to_string(&args).unwrap());
            batch.push('\n');
        }
        batch_render(batch.as_bytes(), Vec::new()).unwrap();
        for (i, expected) in [
            [10, 1, 30, 1, 1, 60],
            [1, 20, 1, 1, 50, 60],
            [1, 20, 1, 40, 1, 1],
            [1, 20, 1, 40, 1, 1],
        ]
        .into_iter()
        .enumerate()
        {
            let file = dir.join(format!("{i}.json"));
            let tree: serde_json::Value =
                serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            let boxes = tree["root"]["children"][1]["children"].as_array().unwrap();
            let widths: Vec<_> = boxes
                .iter()
                .map(|b| b["rect"]["width"].as_f64().unwrap())
                .collect();
            assert_eq!(widths, expected.map(f64::from));
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(dir).unwrap();
        for bad in ["none,fine", "fine,fine", "mouse", ""] {
            assert!(super::render_args(&["--pointers", bad], false)
                .unwrap_err()
                .contains("--pointers"));
        }
    }

    #[test]
    fn no_dump_on_stdout_and_errors_keep_order() {
        let mut out = Vec::new();
        assert!(batch_render(&b"[\"file.html\"]\n[]\n"[..], &mut out).is_err());
        let rows = String::from_utf8(out).unwrap();
        assert_eq!(rows.lines().count(), 2);
        for (i, row) in rows.lines().enumerate() {
            let value: serde_json::Value = serde_json::from_str(row).unwrap();
            assert_eq!(value["index"], i);
            assert_eq!(value["status"], 2);
        }
    }

    #[test]
    fn host_typography_cli_flags_build_rules_and_reject_invalid_punctuation_style() {
        assert_eq!(
            super::build_host_matrix_css(false, false, false, None),
            None
        );
        assert_eq!(
            super::build_host_matrix_css(true, true, true, Some("kaiming")).as_deref(),
            Some(concat!(
                "  :where(body) { line-grid: create kihon-hanmen; line-snap: baseline; }\n",
                "  :where(p, li, blockquote, dd) { hanging-punctuation: first allow-end; }\n",
                "  :where(:root) { -fl-font-harmonize: auto; }\n",
                "  :where(:root) { -fl-punctuation-style: kaiming; }"
            ))
        );
        for bad in ["", "invalid", "KAIMING", "kaiming; body{color:red}"] {
            assert!(
                super::render_args(&["--punctuation-style", bad], false)
                    .unwrap_err()
                    .contains("--punctuation-style"),
                "应拒绝非法 --punctuation-style：{bad:?}"
            );
        }
    }
}
