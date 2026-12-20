//! `fl-conformance` 命令行。
//!
//! ```text
//! fl-conformance diff <参考.json> <被测.json> [--tolerance <px> | --quality]
//! fl-conformance coverage <conformance 目录>
//! fl-conformance matrix <matrix.toml> [--core-only] [--active-dims] [--json]
//! fl-conformance batch <corpus 目录> <参考目录> <被测目录> [选项]
//! fl-conformance fuzz generate <输出目录> [--script <文字|all>] [--count <N>] [--seed <S>] [--fonts-css <相对路径>]
//! fl-conformance fuzz reduce <失败用例.html> --cmd <校验命令> [--out <最小用例.html>] [--archive-corpus <corpus 目录>]
//! fl-conformance fuzz run <工作目录> --engine-cmd <模板> [--script <文字|all>] [--count <N>] [--seed <S>]
//!                [--conformance <目录>] [--ref-cmd <模板>] [--node <node>] [--chrome <路径>] [--tolerance <px>] [--no-archive]
//! fl-conformance local-dict <条目目录> --engine-cmd <模板> --name <词典名> --format <格式> [--sample <N>] [--seed <S>]
//!                [--tolerance <px>] [--markdown-out <报告.md>] [--sample-list <本机清单.local.json>]
//!                [--ref-cmd <模板>] [--conformance <目录>] [--node <node>] [--chrome|--viewport|--dpr|--font-size|--line-height <值>]
//!                [--work <目录>] [--debug]
//! fl-conformance pixel-diff <参考.png> <被测.png> --layout <参考.json> [--diff-out <差异.png>] [--mask-out <掩码.png>]
//! fl-conformance pixel-diff <参考.png> <被测.png> --exact [--diff-out <差异.png>]
//! fl-conformance divergences <divergences.toml>
//! fl-conformance critical validate <critical_regressions.toml> [--conformance <目录>] [--repo <仓库根>]
//! fl-conformance critical check <critical_regressions.toml> <engine-checks.json> [--json-out <报告.json>] [--markdown-out <摘要.md>]
//! fl-conformance ratchet check <基线 ratchet.json> <本次结果.json>
//! fl-conformance ratchet bump  <基线 ratchet.json> <本次结果.json>
//! ```
//! 退出码：0 通过，1 不通过，2 用法或输入错误。

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use fl_conformance::{
    coverage, critical, diff, fuzz, fuzz_run, local_dict, matrix, pair_run, pixel, ratchet, runner,
};
use fl_tree::LayoutDump;

const USAGE: &str = "用法：
  fl-conformance diff <参考.json> <被测.json> [--tolerance <px> | --quality]
  fl-conformance coverage <conformance 目录>
  fl-conformance --batch-jsonl (标准输入逐行传入对照 argv 数组)\n  fl-conformance matrix <matrix.toml> [--core-only] [--active-dims] [--json]
  fl-conformance batch <corpus 目录> <参考目录> <被测目录> [--matrix <matrix.toml>] [--core-only] [--active-dims] [--variant <id>] [--scope <语料子目录或用例>]... [--baseline <ratchet.json>] [--tolerance <px>] [--ratchet-out <结果.json>] [--report-out <报告.json>]
  fl-conformance fuzz generate <输出目录> [--script <文字|all>] [--count <N>] [--seed <S>] [--fonts-css <相对路径>]
  fl-conformance fuzz reduce <失败用例.html> --cmd <校验命令> [--out <最小用例.html>] [--archive-corpus <corpus 目录>]
      校验命令退出码：0 不复现，1 复现，125 无法判定；其他按工具错误中止
  fl-conformance fuzz run <工作目录> --engine-cmd <模板> [--script <文字|all>] [--count <N>] [--seed <S>] [--conformance <目录>] [--ref-cmd <模板>] [--node <node>] [--chrome <路径>] [--tolerance <px>] [--no-archive]
      被测端 / 参考端模板占位符 {html} {out} {case_id} {variant}；退出码 0 成功，1 该用例给不出结果，其他为工具错误
  fl-conformance local-dict <条目目录> --engine-cmd <模板> --name <词典名> --format <格式> [--sample <N>] [--seed <S>] [--tolerance <px>] [--markdown-out <报告.md>] [--sample-list <本机清单.local.json>] [--ref-cmd <模板>] [--conformance <目录>] [--node <node>] [--chrome|--viewport|--dpr|--font-size|--line-height <值>] [--work <目录>] [--debug]
      对抽中的条目自己调用参考端 extract.mjs（--case-root 指向条目目录）与被测端；模板占位符 {html} {out} {case_id} {variant}，退出码 0 成功 / 1 该条给不出结果 / 其他为工具错误
  fl-conformance pixel-diff <参考.png> <被测.png> --layout <参考.json> [--diff-out <差异.png>] [--mask-out <掩码.png>]
  fl-conformance pixel-diff <参考.png> <被测.png> --exact [--diff-out <差异.png>]
  fl-conformance divergences <divergences.toml>
  fl-conformance critical validate <critical_regressions.toml> [--conformance <目录>] [--repo <仓库根>]
  fl-conformance critical check <critical_regressions.toml> <engine-checks.json> [--json-out <报告.json>] [--markdown-out <摘要.md>]
  fl-conformance ratchet check <基线.json> <结果.json>
  fl-conformance ratchet bump  <基线.json> <结果.json>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&argv) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
    }
}

fn read(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("读不到 {path}：{e}"))
}

fn run(argv: &[&str]) -> Result<bool, String> {
    match argv {
        ["--batch-jsonl"] => batch_compare(std::io::stdin().lock(), std::io::stdout().lock()),
        ["-h" | "--help"] => {
            println!("{USAGE}");
            Ok(true)
        }
        ["diff", reference, actual, "--quality"] => {
            let r = LayoutDump::from_json(&read(reference)?)?;
            let a = LayoutDump::from_json(&read(actual)?)?;
            let mismatches = diff::compare(&r, &a, diff::DEFAULT_TOLERANCE);
            let quality = diff::quality(&r, &a, diff::DEFAULT_TOLERANCE, &mismatches);
            println!(
                "{}",
                serde_json::to_string(&quality).map_err(|e| e.to_string())?
            );
            Ok(quality.q2)
        }
        ["diff", reference, actual, rest @ ..] => {
            let tolerance: f64 = match rest {
                [] => diff::DEFAULT_TOLERANCE,
                ["--tolerance", v] => {
                    let parsed: f64 = v.parse().map_err(|_| format!("容差不是数字：{v}"))?;
                    if !parsed.is_finite() || parsed < 0.0 {
                        return Err(format!("容差必须是有限非负数：{v}"));
                    }
                    parsed
                }
                _ => return Err(USAGE.to_owned()),
            };
            let (passed, json, summary) = geometry(reference, actual, tolerance)?;
            println!("{json}");
            eprintln!("{summary}");
            Ok(passed)
        }
        ["pixel-diff", reference, actual, rest @ ..] => run_pixel_diff(reference, actual, rest),
        ["coverage", dir] => {
            let errors = coverage::check_dir(Path::new(dir))?;
            for e in &errors {
                eprintln!("✗ {e}");
            }
            if errors.is_empty() {
                eprintln!("✓ 覆盖守卫通过（文字 + 词典格式 + 关键回归清单）");
            }
            Ok(errors.is_empty())
        }
        ["matrix", path, rest @ ..] => run_matrix(path, rest),
        ["batch", corpus_dir, ref_dir, actual_dir, rest @ ..] => {
            run_batch(corpus_dir, ref_dir, actual_dir, rest)
        }
        ["fuzz", "generate", out_dir, rest @ ..] => run_fuzz_generate(out_dir, rest),
        ["fuzz", "reduce", input_html, rest @ ..] => run_fuzz_reduce(input_html, rest),
        ["fuzz", "run", work_dir, rest @ ..] => run_fuzz_run(work_dir, rest),
        ["local-dict", entries_dir, rest @ ..] => run_local_dict(entries_dir, rest),
        ["divergences", path] => {
            // 逐条输出裁定状态（JSON）；有不完整 / 模板占位的条目时退出码 1，TOML 无法解析时 2。
            let file: coverage::DivergencesFile =
                toml::from_str(&read(path)?).map_err(|e| format!("{path} 无法解析：{e}"))?;
            let statuses = coverage::divergence_statuses(&file);
            println!(
                "{}",
                serde_json::to_string_pretty(&statuses).expect("DivergenceStatus 序列化不会失败")
            );
            for e in statuses.iter().flat_map(|s| &s.errors) {
                eprintln!("✗ {e}");
            }
            Ok(statuses.iter().all(|s| s.errors.is_empty()))
        }
        ["critical", "validate", manifest_path, rest @ ..] => {
            run_critical_validate(manifest_path, rest)
        }
        ["critical", "check", manifest_path, checks_path, rest @ ..] => {
            run_critical_check(manifest_path, checks_path, rest)
        }
        ["ratchet", "check", baseline, results] => {
            let b = ratchet::Ratchet::from_json(&read(baseline)?)?;
            let r = ratchet::Ratchet::from_json(&read(results)?)?;
            let errors = ratchet::check(&b, &r);
            for e in &errors {
                eprintln!("✗ {e}");
            }
            if errors.is_empty() {
                eprintln!("✓ 通过率没有退步（{} 个格子）", b.cells.len());
            }
            Ok(errors.is_empty())
        }
        ["ratchet", "bump", baseline, results] => {
            let b = ratchet::Ratchet::from_json(&read(baseline)?)?;
            let r = ratchet::Ratchet::from_json(&read(results)?)?;
            let errors = ratchet::check(&b, &r);
            if !errors.is_empty() {
                for e in &errors {
                    eprintln!("✗ {e}");
                }
                eprintln!("有退步或非法结果，拒绝抬基线");
                return Ok(false);
            }
            fs::write(baseline, ratchet::bump(&b, &r).to_json())
                .map_err(|e| format!("写不了 {baseline}：{e}"))?;
            eprintln!("✓ 基线已更新");
            Ok(true)
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn run_matrix(path: &str, rest: &[&str]) -> Result<bool, String> {
    let mut core_only = false;
    let mut active_dims = false;
    let mut as_json = false;
    for &arg in rest {
        match arg {
            "--core-only" => core_only = true,
            "--active-dims" => active_dims = true,
            "--json" => as_json = true,
            _ => return Err(USAGE.to_owned()),
        }
    }
    let config = matrix::MatrixConfig::from_toml(&read(path)?)?;
    let mut variants = matrix::expand(&config, core_only)?;
    if active_dims {
        variants = matrix::dedup_active_extract(&variants);
    }
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&variants).expect("ExpandedVariant 序列化不会失败")
        );
    } else {
        for v in &variants {
            let id = if active_dims { &v.extract_id } else { &v.id };
            println!("{id}");
        }
    }
    eprintln!("共展开 {} 个矩阵组合", variants.len());
    Ok(true)
}

fn run_batch(
    corpus_dir: &str,
    ref_dir: &str,
    actual_dir: &str,
    rest: &[&str],
) -> Result<bool, String> {
    let mut matrix_path: Option<&str> = None;
    let mut core_only = false;
    let mut active_dims = false;
    let mut explicit_variants: Vec<String> = Vec::new();
    let mut scopes: Vec<std::path::PathBuf> = Vec::new();
    let mut baseline_path: Option<&str> = None;
    let mut tolerance: f64 = diff::DEFAULT_TOLERANCE;
    let mut ratchet_out: Option<&str> = None;
    let mut report_out: Option<&str> = None;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--matrix" => matrix_path = Some(next(&mut i)?),
            "--core-only" => core_only = true,
            "--active-dims" => active_dims = true,
            "--variant" => explicit_variants.push(next(&mut i)?.to_owned()),
            "--scope" => scopes.push(std::path::PathBuf::from(next(&mut i)?)),
            "--baseline" => baseline_path = Some(next(&mut i)?),
            "--tolerance" => {
                let raw = next(&mut i)?;
                let parsed: f64 = raw.parse().map_err(|_| format!("容差不是数字：{raw}"))?;
                if !parsed.is_finite() || parsed < 0.0 {
                    return Err(format!("容差必须是有限非负数：{raw}"));
                }
                tolerance = parsed;
            }
            "--ratchet-out" => ratchet_out = Some(next(&mut i)?),
            "--report-out" => report_out = Some(next(&mut i)?),
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    if let Some(mp) = matrix_path {
        let config = matrix::MatrixConfig::from_toml(&read(mp)?)?;
        let mut variants = matrix::expand(&config, core_only)?;
        if active_dims {
            variants = matrix::dedup_active_extract(&variants);
        }
        for v in variants {
            explicit_variants.push(if active_dims { v.extract_id } else { v.id });
        }
    }
    let mut seen_variants = std::collections::BTreeSet::<String>::new();
    explicit_variants.retain(|v| seen_variants.insert(v.clone()));

    let baseline = match baseline_path {
        Some(bp) => Some(ratchet::Ratchet::from_json(&read(bp)?)?),
        None => None,
    };
    let cases = runner::discover_cases_in(Path::new(corpus_dir), &scopes)?;
    if cases.is_empty() {
        return Err(format!("语料目录 {corpus_dir} 下没有找到任何 .html 用例"));
    }

    let report = runner::run_batch(
        &cases,
        &explicit_variants,
        Path::new(ref_dir),
        Path::new(actual_dir),
        tolerance,
        baseline.as_ref(),
    )?;

    if let Some(out_path) = ratchet_out {
        if let Some(parent) = Path::new(out_path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(out_path, report.ratchet.to_json())
            .map_err(|e| format!("写不了 {out_path}：{e}"))?;
    }

    let report_json = serde_json::to_string_pretty(&report).expect("BatchReport 序列化不会失败");
    if let Some(out_path) = report_out {
        if let Some(parent) = Path::new(out_path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(out_path, format!("{report_json}\n"))
            .map_err(|e| format!("写不了 {out_path}：{e}"))?;
    } else {
        println!("{report_json}");
    }

    for e in &report.case_errors {
        eprintln!("✗ {}：{}", e.case_id, e.error);
    }
    eprintln!(
        "{}/{} 个（用例 × 组合）通过，{} 处失败，{} 个用例级失败（汇总 {} 个格子）",
        report.passed_runs,
        report.total_runs,
        report.failed_runs,
        report.case_errors.len(),
        report.ratchet.cells.len()
    );
    Ok(report.is_success())
}

fn run_fuzz_generate(out_dir: &str, rest: &[&str]) -> Result<bool, String> {
    let mut script_arg = "all";
    let mut count: usize = 1;
    let mut seed: u64 = 1;
    let mut fonts_css = "../../../fonts/fonts.css";

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--script" => script_arg = next(&mut i)?,
            "--count" => {
                let raw = next(&mut i)?;
                count = raw
                    .parse()
                    .map_err(|_| format!("--count 必须是正整数：{raw}"))?;
                if count == 0 {
                    return Err("--count 必须大于 0".to_owned());
                }
            }
            "--seed" => {
                let raw = next(&mut i)?;
                seed = raw
                    .parse()
                    .map_err(|_| format!("--seed 必须是非负整数：{raw}"))?;
            }
            "--fonts-css" => fonts_css = next(&mut i)?,
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    let scripts: Vec<&str> = if script_arg == "all" {
        fuzz::T0_SCRIPTS.to_vec()
    } else {
        vec![script_arg]
    };

    let base = Path::new(out_dir);
    let mut generated: Vec<String> = Vec::new();
    for script in scripts {
        let dir = base.join(script);
        fs::create_dir_all(&dir).map_err(|e| format!("创建目录 {} 失败：{e}", dir.display()))?;
        for offset in 0..count {
            let cur_seed = seed.wrapping_add(offset as u64);
            let case = fuzz::generate_case(script, cur_seed, fonts_css)?;
            let path = dir.join(format!("fuzz-{cur_seed}.html"));
            fs::write(&path, &case.html).map_err(|e| format!("写不了 {}：{e}", path.display()))?;
            generated.push(path.to_string_lossy().into_owned());
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&generated).expect("路径列表序列化不会失败")
    );
    eprintln!("✓ 已生成 {} 个模糊用例", generated.len());
    Ok(true)
}

fn run_fuzz_reduce(input_html: &str, rest: &[&str]) -> Result<bool, String> {
    let mut cmd_template: Option<&str> = None;
    let mut out_path: Option<&str> = None;
    let mut archive_corpus: Option<&str> = None;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--cmd" => cmd_template = Some(next(&mut i)?),
            "--out" => out_path = Some(next(&mut i)?),
            "--archive-corpus" => archive_corpus = Some(next(&mut i)?),
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    let template =
        cmd_template.ok_or_else(|| "fuzz reduce 必须提供 --cmd <校验命令>".to_owned())?;
    let input = Path::new(input_html);
    // 候选写在原用例同目录，相对资源路径照样可解析；校验命令退出码见 fuzz_run 模块文档。
    let report = fuzz_run::reduce_file(input, |candidate| {
        fuzz_run::command_verdict(template, candidate)
    })?;

    if let Some(out) = out_path {
        let out_dir = match Path::new(out).parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => std::path::PathBuf::from("."),
        };
        fs::create_dir_all(&out_dir)
            .map_err(|e| format!("创建目录 {} 失败：{e}", out_dir.display()))?;
        let source_dir = input.parent().unwrap_or(Path::new("."));
        let rebased = fuzz::rebase_relative_urls(&report.minimized_html, source_dir, &out_dir)?;
        fs::write(out, rebased).map_err(|e| format!("写不了 {out}：{e}"))?;
    }
    if let Some(corpus) = archive_corpus {
        let source_dir = input.parent().unwrap_or(Path::new("."));
        let archived =
            fuzz::archive_reduced(&report.minimized_html, source_dir, Path::new(corpus))?;
        eprintln!("✓ 已归档最小复现至 {}", archived.display());
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("ReduceReport 序列化不会失败")
    );
    eprintln!(
        "✓ 缩减完成：{} → {} 字节（{} → {} 行，调用校验 {} 次，归类 {}/{}）",
        report.original_bytes,
        report.minimized_bytes,
        report.original_lines,
        report.minimized_lines,
        report.oracle_calls,
        report.inferred_script,
        report.inferred_features.join(",")
    );
    Ok(true)
}

fn run_fuzz_run(work_dir: &str, rest: &[&str]) -> Result<bool, String> {
    let mut script_arg = "all";
    let mut count: usize = 1;
    let mut seed: u64 = 1;
    let mut conformance = "conformance";
    let mut engine_cmd: Option<&str> = None;
    let mut ref_cmd: Option<&str> = None;
    let mut node = "node";
    let mut chrome: Option<&str> = None;
    let mut tolerance: f64 = diff::DEFAULT_TOLERANCE;
    let mut archive = true;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--script" => script_arg = next(&mut i)?,
            "--count" => {
                let raw = next(&mut i)?;
                count = raw
                    .parse()
                    .map_err(|_| format!("--count 必须是正整数：{raw}"))?;
                if count == 0 {
                    return Err("--count 必须大于 0".to_owned());
                }
            }
            "--seed" => {
                let raw = next(&mut i)?;
                seed = raw
                    .parse()
                    .map_err(|_| format!("--seed 必须是非负整数：{raw}"))?;
            }
            "--conformance" => conformance = next(&mut i)?,
            "--engine-cmd" => engine_cmd = Some(next(&mut i)?),
            "--ref-cmd" => ref_cmd = Some(next(&mut i)?),
            "--node" => node = next(&mut i)?,
            "--chrome" => chrome = Some(next(&mut i)?),
            "--tolerance" => {
                let raw = next(&mut i)?;
                tolerance = raw.parse().map_err(|_| format!("容差不是数字：{raw}"))?;
                if !tolerance.is_finite() || tolerance < 0.0 {
                    return Err(format!("容差必须是有限非负数：{raw}"));
                }
            }
            "--no-archive" => archive = false,
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }
    let engine_cmd =
        engine_cmd.ok_or_else(|| "fuzz run 必须提供 --engine-cmd <被测端命令模板>".to_owned())?;
    let scripts: Vec<String> = if script_arg == "all" {
        fuzz::T0_SCRIPTS.iter().map(|s| (*s).to_owned()).collect()
    } else {
        vec![script_arg.to_owned()]
    };
    let reference = match ref_cmd {
        Some(t) => pair_run::Reference::Command(t.to_owned()),
        None => pair_run::Reference::Extract {
            node: node.to_owned(),
            script: Path::new(conformance).join("reference").join("extract.mjs"),
            extra_args: chrome
                .map(|c| vec!["--chrome".to_owned(), c.to_owned()])
                .unwrap_or_default(),
        },
    };
    let cfg = fuzz_run::PipelineConfig {
        work_dir: work_dir.into(),
        conformance_dir: conformance.into(),
        scripts,
        count,
        seed,
        reference,
        engine_cmd: engine_cmd.to_owned(),
        tolerance,
        archive,
    };
    let report = fuzz_run::run_pipeline(&cfg)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("PipelineReport 序列化不会失败")
    );
    eprintln!(
        "fuzz：生成 {}，通过 {}，失败并缩减 {}，参考端不可用 {}",
        report.generated,
        report.passed,
        report.failures.len(),
        report.reference_unavailable.len()
    );
    Ok(report.all_passed())
}

fn run_local_dict(entries_dir: &str, rest: &[&str]) -> Result<bool, String> {
    let mut dict_name: Option<&str> = None;
    let mut format: Option<&str> = None;
    let mut engine_cmd: Option<&str> = None;
    let mut ref_cmd: Option<&str> = None;
    let mut conformance = "conformance";
    let mut node = "node";
    let mut extract_args: Vec<String> = Vec::new();
    let mut sample_size: usize = 100;
    let mut seed: u64 = 1;
    let mut tolerance: f64 = diff::DEFAULT_TOLERANCE;
    let mut markdown_out: Option<&str> = None;
    let mut sample_list: Option<&str> = None;
    let mut work: Option<&str> = None;
    let mut debug = false;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--name" => dict_name = Some(next(&mut i)?),
            "--format" => format = Some(next(&mut i)?),
            "--engine-cmd" => engine_cmd = Some(next(&mut i)?),
            "--ref-cmd" => ref_cmd = Some(next(&mut i)?),
            "--conformance" => conformance = next(&mut i)?,
            "--node" => node = next(&mut i)?,
            "--chrome" | "--viewport" | "--dpr" | "--font-size" | "--line-height" => {
                let v = next(&mut i)?;
                extract_args.push(flag.to_owned());
                extract_args.push(v.to_owned());
            }
            "--sample" => {
                let raw = next(&mut i)?;
                sample_size = raw
                    .parse()
                    .map_err(|_| format!("--sample 必须是正整数：{raw}"))?;
            }
            "--seed" => {
                let raw = next(&mut i)?;
                seed = raw
                    .parse()
                    .map_err(|_| format!("--seed 必须是非负整数：{raw}"))?;
            }
            "--tolerance" => {
                let raw = next(&mut i)?;
                let parsed: f64 = raw.parse().map_err(|_| format!("容差不是数字：{raw}"))?;
                if !parsed.is_finite() || parsed < 0.0 {
                    return Err(format!("容差必须是有限非负数：{raw}"));
                }
                tolerance = parsed;
            }
            "--markdown-out" => markdown_out = Some(next(&mut i)?),
            "--sample-list" => sample_list = Some(next(&mut i)?),
            "--work" => work = Some(next(&mut i)?),
            "--debug" => debug = true,
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    let name = dict_name.ok_or_else(|| "local-dict 必须提供 --name <词典名>".to_owned())?;
    let fmt = format.ok_or_else(|| "local-dict 必须提供 --format <格式>".to_owned())?;
    let engine_cmd =
        engine_cmd.ok_or_else(|| "local-dict 必须提供 --engine-cmd <被测端命令模板>".to_owned())?;
    let entries_path = Path::new(entries_dir);
    local_dict::check_entries_dir_outside_corpus(entries_path)?;

    let (total_discovered, entries) = local_dict::sample_entries(entries_path, sample_size, seed)?;

    // 抽中了哪些条目只写本机清单（*.local.json 已被 .gitignore 忽略），不进报告。
    let list_path = sample_list.map_or_else(
        || format!("local-dict-seed{seed}.sample.local.json"),
        str::to_owned,
    );
    fs::write(&list_path, local_dict::sample_manifest_json(&entries))
        .map_err(|e| format!("写不了本机抽样清单 {list_path}：{e}"))?;

    // 只在自己建的子目录里放中间转储，清理时也只删它。
    let work_dir = work
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
        .join(format!("fl-local-dict-{}", std::process::id()));
    let reference = match ref_cmd {
        Some(t) => pair_run::Reference::Command(t.to_owned()),
        None => pair_run::Reference::Extract {
            node: node.to_owned(),
            script: Path::new(conformance).join("reference").join("extract.mjs"),
            extra_args: extract_args,
        },
    };
    let runner = pair_run::PairRunner {
        reference,
        engine_cmd: engine_cmd.to_owned(),
        tolerance,
        work_dir: work_dir.clone(),
    };
    let info = local_dict::ReportInfo {
        dict_name: name.to_owned(),
        format: fmt.to_owned(),
        seed,
    };
    let result =
        local_dict::evaluate_sample(&info, total_discovered, &entries, entries_path, &runner);
    // 中间转储里有条目文本，跑完就删。
    let _ = fs::remove_dir_all(&work_dir);
    let report = result.map_err(|e| {
        if debug {
            e.full()
        } else {
            format!(
                "工具错误，已中止：{}（加 --debug 查看本机诊断细节，可能含条目路径，勿公开）",
                e.summary
            )
        }
    })?;

    if let Some(md_path) = markdown_out {
        if let Some(parent) = Path::new(md_path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(md_path, local_dict::render_markdown(&report))
            .map_err(|e| format!("写不了 {md_path}：{e}"))?;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("LocalDictReport 序列化不会失败")
    );
    eprintln!(
        "「{}」({fmt}) 抽样 {}/{} 条：通过 {}/{}（{:.2}%），参考端不可用 {}；报告已脱敏。\n本机抽样清单（含词头，勿公开）：{list_path}",
        report.dict_name,
        report.sampled,
        report.total_discovered,
        report.passed,
        report.judged,
        report.pass_rate_pct,
        report.reference_unavailable
    );
    Ok(report.failed == 0)
}

fn pixel_report(
    reference: &str,
    actual: &str,
    rest: &[&str],
) -> Result<pixel::PixelDiffReport, String> {
    let mut layout_path: Option<&str> = None;
    let mut exact = false;
    let mut diff_out: Option<&str> = None;
    let mut mask_out: Option<&str> = None;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--layout" => layout_path = Some(next(&mut i)?),
            "--exact" => exact = true,
            "--diff-out" => diff_out = Some(next(&mut i)?),
            "--mask-out" => mask_out = Some(next(&mut i)?),
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    if exact == layout_path.is_some() {
        return Err(
            "pixel-diff 必须在 --layout <参考.json>（L2）与 --exact（L3）之间二选一".to_owned(),
        );
    }
    if exact && mask_out.is_some() {
        return Err("--exact（L3）模式不支持 --mask-out".to_owned());
    }

    let ref_img = pixel::RgbaImage::read_png(Path::new(reference))?;
    let actual_img = pixel::RgbaImage::read_png(Path::new(actual))?;

    let (report, diff_img, mask_opt) = if let Some(lp) = layout_path {
        let dump = LayoutDump::from_json(&read(lp)?)?;
        // 两张截图都必须与转储是同一用例、同一矩阵组合，否则掩码会静默错位。
        pixel::ensure_png_path_matches_case(Path::new(reference), &dump.meta)?;
        pixel::ensure_png_path_matches_case(Path::new(actual), &dump.meta)?;
        // L2 容差固定在 pixel 模块常量里（单一来源），命令行不提供放宽入口。
        let (rep, diff_img, mask) = pixel::compare_l2(&ref_img, &actual_img, &dump)?;
        (rep, diff_img, Some(mask))
    } else {
        let (rep, diff_img) = pixel::compare_l3_exact(&ref_img, &actual_img)?;
        (rep, diff_img, None)
    };

    if let Some(out_path) = diff_out {
        diff_img.write_png(Path::new(out_path))?;
    }
    if let (Some(out_path), Some(mask)) = (mask_out, mask_opt) {
        mask.to_debug_image().write_png(Path::new(out_path))?;
    }

    Ok(report)
}

fn run_pixel_diff(reference: &str, actual: &str, rest: &[&str]) -> Result<bool, String> {
    let report = pixel_report(reference, actual, rest)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("PixelDiffReport 序列化不会失败")
    );
    eprintln!(
        "[{}] {}x{}：失败像素 {}（最大通道差 {}），边缘掩码放宽差异 {} / 掩码总像素 {}",
        report.mode,
        report.width,
        report.height,
        report.failed_pixels,
        report.max_failed_channel_delta,
        report.masked_diff_pixels,
        report.masked_pixels
    );
    Ok(report.passed)
}

fn geometry(
    reference: &str,
    actual: &str,
    tolerance: f64,
) -> Result<(bool, String, String), String> {
    let r = LayoutDump::from_json(&read(reference)?)?;
    let a = LayoutDump::from_json(&read(actual)?)?;
    let mismatches = diff::compare(&r, &a, tolerance);
    let json = serde_json::to_string_pretty(&mismatches).map_err(|e| e.to_string())?;
    let summary = if let Some(delta) = diff::max_rect_delta(&mismatches) {
        format!(
            "{} 处不一致（最大几何偏差 {delta:.4} px）",
            mismatches.len()
        )
    } else {
        format!("{} 处不一致", mismatches.len())
    };
    let quality = diff::quality(&r, &a, tolerance, &mismatches);
    let summary = format!(
        "{summary}；Q1 几何候选={}，Q2={}",
        quality.q1_geometry, quality.q2
    );
    Ok((mismatches.is_empty(), json, summary))
}

/// 每条比对都使用同一个严格判据。大差异直接落盘，管道只传索引、通过状态和像素计数。
fn batch_compare(
    reader: impl std::io::BufRead,
    mut out: impl std::io::Write,
) -> Result<bool, String> {
    let mut all = true;
    for (index, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        let args: Vec<String> = serde_json::from_str(&line)
            .map_err(|e| format!("第 {} 条比对命令无效：{e}", index + 1))?;
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let (passed, failed) = match argv.as_slice() {
            ["diff", reference, actual, "--report", path] => {
                let (ok, json, summary) = geometry(reference, actual, diff::DEFAULT_TOLERANCE)?;
                if !ok {
                    fs::write(path, format!("{json}\n{summary}\n"))
                        .map_err(|e| format!("写不了 {path}：{e}"))?;
                }
                (ok, None)
            }
            ["pixel-diff", reference, actual, "--layout", layout, "--report", path] => {
                let report = pixel_report(reference, actual, &["--layout", layout])?;
                if !report.passed {
                    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
                    fs::write(path, format!("{json}\n"))
                        .map_err(|e| format!("写不了 {path}：{e}"))?;
                }
                (report.passed, Some(report.failed_pixels))
            }
            ["pixel-diff", reference, actual, "--exact"] => {
                let report = pixel_report(reference, actual, &["--exact"])?;
                (report.passed, Some(report.failed_pixels))
            }
            _ => return Err(format!("第 {} 条比对命令不支持", index + 1)),
        };
        all &= passed;
        let response =
            serde_json::json!({"index":index,"status":if passed{0}else{1},"failedPixels":failed});
        writeln!(out, "{response}").map_err(|e| e.to_string())?;
    }
    Ok(all)
}

fn write_output_file(path: &str, content: &str) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
        }
    }
    fs::write(path, content).map_err(|e| format!("写不了 {path}：{e}"))
}

fn run_critical_validate(manifest_path: &str, rest: &[&str]) -> Result<bool, String> {
    let mut conformance_dir: Option<&str> = None;
    let mut repo_root: Option<&str> = None;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--conformance" => conformance_dir = Some(next(&mut i)?),
            "--repo" => repo_root = Some(next(&mut i)?),
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    let manifest = critical::CriticalManifest::from_toml(&read(manifest_path)?)?;
    let conf_path = match conformance_dir {
        Some(dir) => std::path::PathBuf::from(dir),
        None => Path::new(manifest_path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("conformance"))
            .to_path_buf(),
    };
    let inferred_repo = repo_root.map(std::path::PathBuf::from).or_else(|| {
        conf_path
            .parent()
            .filter(|p| p.join("crates/fl_engine/tests/corpus").is_dir())
            .map(Path::to_path_buf)
    });
    let errors = critical::validate_manifest(&manifest, &conf_path, inferred_repo.as_deref())?;
    for e in &errors {
        eprintln!("✗ {e}");
    }
    if errors.is_empty() {
        let pass_entries = manifest
            .entries
            .iter()
            .filter(|e| e.status == critical::CriticalStatus::Pass)
            .count();
        let unpassed_entries = manifest.entries.len() - pass_entries;
        eprintln!(
            "✓ 关键回归清单校验通过（{} 条已通过阻断项，{} 条未通过单列追踪项，覆盖 6 大类别）",
            pass_entries, unpassed_entries
        );
    }
    Ok(errors.is_empty())
}

fn run_critical_check(
    manifest_path: &str,
    checks_path: &str,
    rest: &[&str],
) -> Result<bool, String> {
    let mut json_out: Option<&str> = None;
    let mut markdown_out: Option<&str> = None;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--json-out" => json_out = Some(next(&mut i)?),
            "--markdown-out" => markdown_out = Some(next(&mut i)?),
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    let manifest = critical::CriticalManifest::from_toml(&read(manifest_path)?)?;
    let checks = critical::EngineChecksFile::from_json(&read(checks_path)?)?;
    let report = critical::check_results(&manifest, &checks);

    let report_json =
        serde_json::to_string_pretty(&report).expect("CriticalCheckReport 序列化不会失败");
    if let Some(out) = json_out {
        write_output_file(out, &format!("{report_json}\n"))?;
    } else {
        println!("{report_json}");
    }
    if let Some(md_out) = markdown_out {
        write_output_file(md_out, &critical::render_markdown(&report))?;
    }

    for err in &report.fatal_errors {
        eprintln!("✗ {err}");
    }
    for v in &report.regressions {
        eprintln!(
            "✗ [回退] {} ({} {} @ {}，责任人 {}): {} | 复现：{}",
            v.entry_id,
            v.level.as_str(),
            v.case_id,
            v.variant,
            v.owner,
            v.reason,
            v.repro
        );
    }
    for v in &report.missing {
        eprintln!(
            "✗ [漏跑] {} ({} {} @ {}，状态 {}，责任人 {}): {}",
            v.entry_id,
            v.level.as_str(),
            v.case_id,
            v.variant,
            v.status.as_str(),
            v.owner,
            v.reason
        );
    }
    for cand in &report.promotion_candidates {
        eprintln!(
            "::notice::关键清单未通过项 {cand} 的全部登记组合已转绿，请评审后升为 status = \"pass\""
        );
    }
    if report.ok {
        eprintln!(
            "✓ 关键 L2/L3 回归守卫通过：已通过阻断项 {}/{}，未通过单列项 {}/{} 仍未通过（待升级 {}）",
            report.blocking_passed,
            report.blocking_total,
            report.unpassed_still_failing,
            report.unpassed_total,
            report.promotion_candidates.len()
        );
    } else {
        eprintln!(
            "✗ 关键 L2/L3 回归守卫阻断：回退 {} 项，漏跑 {} 项，致命错误 {} 项",
            report.regressions.len(),
            report.missing.len(),
            report.fatal_errors.len()
        );
    }
    Ok(report.ok)
}
