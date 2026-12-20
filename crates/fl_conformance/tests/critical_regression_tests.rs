//! 关键 L2 / L3 回归守卫（G7）集成测试。
//!
//! 覆盖：
//! 1. 仓库真实 `conformance/critical_regressions.toml` 完整性、六大类别与 CODEOWNERS 评审保护；
//! 2. 故意缺项（漏跑 pass 或 unpassed）必阻断；
//! 3. 故意回退（pass 用例失败或 failedPixels != 0）必阻断；
//! 4. 未通过项单列追踪不阻断，全部转绿时提示升级候选。

use std::fs;
use std::path::Path;
use std::process::Command;

use fl_conformance::critical;

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("仓库根目录可读")
}

/// 构造与仓库真实 `critical_regressions.toml` 完全吻合的 `engine-checks.json`：
/// `status = "pass"` 全部通过，`status = "unpassed"` 全部未通过。
fn build_baseline_engine_checks(manifest: &critical::CriticalManifest) -> serde_json::Value {
    let mut results = Vec::new();
    for entry in &manifest.entries {
        let pass = entry.status == critical::CriticalStatus::Pass;
        let failed_pixels = if pass { 0 } else { 42 };
        for variant in &entry.variants {
            results.push(serde_json::json!({
                "level": entry.level.as_str(),
                "group": entry.group,
                "id": entry.case_id,
                "variant": variant,
                "pass": pass,
                "failedPixels": failed_pixels,
            }));
        }
    }
    serde_json::json!({
        "scope": { "painter": "tiny-skia", "matrix": "core" },
        "complete": true,
        "summary": {},
        "failures": [],
        "results": results,
    })
}

#[test]
fn repository_critical_manifest_is_valid_and_codeowners_protected() {
    let root = repo_root();
    let conf = root.join("conformance");
    let manifest_path = conf.join("critical_regressions.toml");
    let text = fs::read_to_string(&manifest_path).expect("critical_regressions.toml 可读");
    let manifest = critical::CriticalManifest::from_toml(&text).expect("TOML 合法");

    let errors =
        critical::validate_manifest(&manifest, &conf, Some(&root)).expect("校验过程无工具错误");
    assert!(
        errors.is_empty(),
        "关键回归清单存在问题：\n{}",
        errors.join("\n")
    );

    // 六类必选能力均已覆盖且均有已通过阻断项
    for &cat in critical::REQUIRED_CATEGORIES {
        assert!(
            manifest
                .entries
                .iter()
                .any(|e| e.category == cat && e.status == critical::CriticalStatus::Pass),
            "类别 {cat} 缺少 status = pass 的阻断项"
        );
    }

    // 同时存在未通过单列项
    assert!(
        manifest
            .entries
            .iter()
            .any(|e| e.status == critical::CriticalStatus::Unpassed),
        "清单应单列追踪已知未通过的关键项"
    );
}

#[test]
fn critical_guard_passes_baseline_and_blocks_missing_and_regression() {
    let root = repo_root();
    let text =
        fs::read_to_string(root.join("conformance/critical_regressions.toml")).expect("清单可读");
    let manifest = critical::CriticalManifest::from_toml(&text).expect("TOML 合法");

    // 1. 基线全部吻合 → 通过，且未通过项单列汇报
    let baseline_json = build_baseline_engine_checks(&manifest);
    let baseline_checks: critical::EngineChecksFile =
        serde_json::from_value(baseline_json.clone()).unwrap();
    let ok_report = critical::check_results(&manifest, &baseline_checks);
    assert!(ok_report.ok, "基线应通过：{ok_report:?}");
    assert_eq!(ok_report.blocking_passed, ok_report.blocking_total);
    assert!(ok_report.blocking_total >= 20);
    assert!(ok_report.unpassed_total > 0);
    assert_eq!(ok_report.unpassed_still_failing, ok_report.unpassed_total);
    assert!(ok_report.promotion_candidates.is_empty());

    let md = critical::render_markdown(&ok_report);
    assert!(md.contains("关键 L2 / L3 回归守卫（G7）：通过"));
    assert!(md.contains("未通过项单列追踪"));

    // 2. 故意制造 pass 条目回退 → 阻断
    let mut regressed = baseline_json.clone();
    let pass_entry = manifest
        .entries
        .iter()
        .find(|e| e.status == critical::CriticalStatus::Pass)
        .unwrap();
    for row in regressed["results"].as_array_mut().unwrap() {
        if row["id"] == pass_entry.case_id && row["variant"] == pass_entry.variants[0] {
            row["pass"] = serde_json::json!(false);
            row["failedPixels"] = serde_json::json!(128);
            break;
        }
    }
    let regressed_checks: critical::EngineChecksFile = serde_json::from_value(regressed).unwrap();
    let reg_report = critical::check_results(&manifest, &regressed_checks);
    assert!(!reg_report.ok, "已通过关键项回退必须阻断");
    assert_eq!(reg_report.regressions.len(), 1);
    assert_eq!(reg_report.regressions[0].entry_id, pass_entry.id);
    assert_eq!(reg_report.regressions[0].failed_pixels, Some(128));

    // 3. 故意制造 pass 条目漏跑 → 阻断
    let mut missing_pass = baseline_json.clone();
    missing_pass["results"]
        .as_array_mut()
        .unwrap()
        .retain(|row| {
            !(row["id"] == pass_entry.case_id && row["variant"] == pass_entry.variants[0])
        });
    let missing_pass_checks: critical::EngineChecksFile =
        serde_json::from_value(missing_pass).unwrap();
    let mp_report = critical::check_results(&manifest, &missing_pass_checks);
    assert!(!mp_report.ok, "已通过关键项漏跑必须阻断");
    assert_eq!(mp_report.missing.len(), 1);
    assert_eq!(mp_report.missing[0].entry_id, pass_entry.id);

    // 4. 故意制造 unpassed 条目漏跑 → 同样阻断（不得静默跳过）
    let unpassed_entry = manifest
        .entries
        .iter()
        .find(|e| e.status == critical::CriticalStatus::Unpassed)
        .unwrap();
    let mut missing_unpassed = baseline_json.clone();
    missing_unpassed["results"]
        .as_array_mut()
        .unwrap()
        .retain(|row| {
            !(row["id"] == unpassed_entry.case_id && row["variant"] == unpassed_entry.variants[0])
        });
    let missing_unpassed_checks: critical::EngineChecksFile =
        serde_json::from_value(missing_unpassed).unwrap();
    let mu_report = critical::check_results(&manifest, &missing_unpassed_checks);
    assert!(!mu_report.ok, "未通过单列项漏跑同样必须阻断");
    assert_eq!(mu_report.missing.len(), 1);
    assert_eq!(mu_report.missing[0].entry_id, unpassed_entry.id);

    // 5. 未通过条目全部转绿 → 不阻断，但出现在 promotion_candidates 提示评审升级
    let mut promoted = baseline_json.clone();
    for row in promoted["results"].as_array_mut().unwrap() {
        if row["id"] == unpassed_entry.case_id
            && unpassed_entry
                .variants
                .iter()
                .any(|v| row["variant"] == v.as_str())
        {
            row["pass"] = serde_json::json!(true);
            row["failedPixels"] = serde_json::json!(0);
        }
    }
    let promoted_checks: critical::EngineChecksFile = serde_json::from_value(promoted).unwrap();
    let promo_report = critical::check_results(&manifest, &promoted_checks);
    assert!(promo_report.ok, "未通过项转绿不应误报阻断");
    assert!(
        promo_report
            .promotion_candidates
            .contains(&unpassed_entry.id),
        "全部转绿的未通过项应进入升级候选：{:?}",
        promo_report.promotion_candidates
    );

    // 6. complete=false 或存在引擎运行错误 → 阻断
    let mut incomplete = baseline_json;
    incomplete["complete"] = serde_json::json!(false);
    let incomplete_checks: critical::EngineChecksFile = serde_json::from_value(incomplete).unwrap();
    let inc_report = critical::check_results(&manifest, &incomplete_checks);
    assert!(!inc_report.ok, "未完整结束的 engine-checks.json 必须阻断");
    assert!(!inc_report.fatal_errors.is_empty());
}

#[test]
fn critical_cli_validate_and_check_exit_codes() {
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let root = repo_root();
    let manifest_path = root.join("conformance/critical_regressions.toml");

    // validate 成功返回 0
    let val = Command::new(bin)
        .args([
            "critical",
            "validate",
            manifest_path.to_str().unwrap(),
            "--conformance",
            root.join("conformance").to_str().unwrap(),
            "--repo",
            root.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        val.status.code(),
        Some(0),
        "validate 应成功：{}",
        String::from_utf8_lossy(&val.stderr)
    );

    let tmp = std::env::temp_dir().join(format!("fl-critical-cli-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let manifest =
        critical::CriticalManifest::from_toml(&fs::read_to_string(&manifest_path).unwrap())
            .unwrap();
    let ok_checks = build_baseline_engine_checks(&manifest);
    let ok_path = tmp.join("ok.json");
    let report_json = tmp.join("report.json");
    let report_md = tmp.join("report.md");
    fs::write(&ok_path, serde_json::to_string_pretty(&ok_checks).unwrap()).unwrap();

    // check 通过返回 0 并写出 JSON 与 Markdown 报告
    let out = Command::new(bin)
        .args([
            "critical",
            "check",
            manifest_path.to_str().unwrap(),
            ok_path.to_str().unwrap(),
            "--json-out",
            report_json.to_str().unwrap(),
            "--markdown-out",
            report_md.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "check 应通过：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(report_json.is_file());
    assert!(report_md.is_file());

    // 故意删掉一条检查项 → 返回退出码 1（阻断）
    let mut bad_checks = ok_checks;
    bad_checks["results"].as_array_mut().unwrap().pop();
    let bad_path = tmp.join("missing.json");
    fs::write(
        &bad_path,
        serde_json::to_string_pretty(&bad_checks).unwrap(),
    )
    .unwrap();
    let fail = Command::new(bin)
        .args([
            "critical",
            "check",
            manifest_path.to_str().unwrap(),
            bad_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(fail.status.code(), Some(1), "漏跑关键项必须返回退出码 1");

    let _ = fs::remove_dir_all(&tmp);
}
