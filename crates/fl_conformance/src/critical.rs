//! 关键 L2 / L3 回归清单与防回退守卫（工作包 G7）。
//!
//! 登记文件为 `conformance/critical_regressions.toml`，覆盖六类核心视觉/规范能力：
//! 正文（`text`）、图片（`image`）、裁剪（`clip`）、遮挡（`occlusion`）、竖排（`vertical`）、`ruby`。
//!
//! 判定规则（失败关闭）：
//! - `engine-checks.json` 必须完整结束（`complete == true`）且无引擎运行错误；
//! - `status = "pass"` 的关键条目在所有登记 `variants` 上均不得回退或漏跑，任一异常即阻断；
//! - `status = "unpassed"` 的条目单列追踪：同样必须执行（漏跑即阻断），当前未通过不阻断，
//!   当其全部登记 `variants` 转绿时列出升级候选，交由 Maintainer 评审后升为 `status = "pass"`；
//! - 清单本身受 `.github/CODEOWNERS` 保护，并由 [`validate_manifest`] 与 `coverage` 守卫校验完整性。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::matrix;

/// 关键回归清单格式版本。
pub const CRITICAL_SCHEMA: &str = "fl-critical-regressions/1";

/// G7 必须覆盖的六类能力（顺序固定，用于报告汇总）。
pub const REQUIRED_CATEGORIES: &[&str] =
    &["text", "image", "clip", "occlusion", "vertical", "ruby"];

/// 类别中文展示名。
pub fn category_label(category: &str) -> &'static str {
    match category {
        "text" => "正文",
        "image" => "图片",
        "clip" => "裁剪",
        "occlusion" => "遮挡",
        "vertical" => "竖排",
        "ruby" => "ruby",
        _ => "未知",
    }
}

/// 关键回归清单根结构（对应 `conformance/critical_regressions.toml`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriticalManifest {
    pub meta: CriticalMeta,
    #[serde(default)]
    pub entries: Vec<CriticalEntry>,
}

/// 清单元数据：基线提交、运行记录与环境口径。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriticalMeta {
    pub schema: String,
    pub baseline_commit: String,
    #[serde(default)]
    pub baseline_run: String,
    pub baseline_date: String,
    pub reference_env: String,
    pub required_categories: Vec<String>,
}

/// 校验层级（仅覆盖 L2 与 L3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CriticalLevel {
    L2,
    L3,
}

impl CriticalLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L2 => "L2",
            Self::L3 => "L3",
        }
    }
}

/// 条目基线状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CriticalStatus {
    /// 基线已通过：回退或漏跑均阻断。
    Pass,
    /// 基线未通过：单列追踪，漏跑仍阻断，全部转绿时提示升级。
    Unpassed,
}

impl CriticalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Unpassed => "unpassed",
        }
    }
}

/// 单条关键回归登记项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriticalEntry {
    pub id: String,
    pub category: String,
    pub level: CriticalLevel,
    pub group: String,
    pub case_id: String,
    pub variants: Vec<String>,
    pub status: CriticalStatus,
    pub owner: String,
    pub baseline: String,
    pub repro: String,
}

impl CriticalManifest {
    pub fn from_toml(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| format!("critical_regressions.toml 无法解析：{e}"))
    }
}

/// `conformance.mjs` 输出的 `engine-checks.json` 子集结构。
#[derive(Debug, Clone, Deserialize)]
pub struct EngineChecksFile {
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub failures: Vec<serde_json::Value>,
    #[serde(default)]
    pub results: Vec<EngineCheckRow>,
}

/// `engine-checks.json` 中的单条检查记录。
#[derive(Debug, Clone, Deserialize)]
pub struct EngineCheckRow {
    pub level: String,
    pub group: String,
    pub id: String,
    pub variant: String,
    pub pass: bool,
    #[serde(default, rename = "failedPixels")]
    pub failed_pixels: Option<u64>,
}

impl EngineChecksFile {
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("engine-checks.json 无法解析：{e}"))
    }
}

/// 单条阻断违规（回退或漏跑）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CriticalViolation {
    pub entry_id: String,
    pub category: String,
    pub level: CriticalLevel,
    pub group: String,
    pub case_id: String,
    pub variant: String,
    pub status: CriticalStatus,
    pub owner: String,
    pub baseline: String,
    pub repro: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_pixels: Option<u64>,
    pub reason: String,
}

/// 单列追踪的未通过条目汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnpassedEntryReport {
    pub entry_id: String,
    pub category: String,
    pub level: CriticalLevel,
    pub group: String,
    pub case_id: String,
    pub owner: String,
    pub baseline: String,
    pub repro: String,
    pub total_variants: usize,
    pub passed_variants: usize,
    pub failed_variants: usize,
    pub missing_variants: usize,
    pub promotion_ready: bool,
}

/// 按六大类别汇总的守卫结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CategorySummary {
    pub category: String,
    pub label: String,
    pub blocking_passed: usize,
    pub blocking_total: usize,
    pub blocking_regressions: usize,
    pub missing: usize,
    pub unpassed_total: usize,
    pub unpassed_still_failing: usize,
    pub unpassed_now_passing: usize,
}

/// 关键回归守卫完整报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CriticalCheckReport {
    pub schema: String,
    pub baseline_commit: String,
    pub ok: bool,
    pub blocking_passed: usize,
    pub blocking_total: usize,
    pub unpassed_total: usize,
    pub unpassed_still_failing: usize,
    pub unpassed_now_passing: usize,
    pub fatal_errors: Vec<String>,
    pub regressions: Vec<CriticalViolation>,
    pub missing: Vec<CriticalViolation>,
    pub unpassed_entries: Vec<UnpassedEntryReport>,
    pub promotion_candidates: Vec<String>,
    pub categories: Vec<CategorySummary>,
}

#[derive(Debug, Deserialize)]
struct WptManifestLite {
    #[serde(default)]
    cases: Vec<WptCaseLite>,
}

#[derive(Debug, Deserialize)]
struct WptCaseLite {
    id: String,
}

fn is_valid_hex_commit(s: &str) -> bool {
    (7..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn is_valid_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn is_safe_relative_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && !p
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

/// 检查 `.github/CODEOWNERS` 是否为 `/conformance/critical_regressions.toml` 配置了维护者评审保护。
pub fn check_codeowners_protection(codeowners_text: &str) -> bool {
    for raw_line in codeowners_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(pattern) = parts.next() else {
            continue;
        };
        let matches_manifest = pattern == "/conformance/critical_regressions.toml"
            || pattern == "conformance/critical_regressions.toml";
        if matches_manifest && parts.any(|tok| tok.starts_with('@') && tok.len() >= 2) {
            return true;
        }
    }
    false
}

/// 校验关键回归清单的结构、六类覆盖、用例/组合存在性与 CODEOWNERS 评审保护。
pub fn validate_manifest(
    manifest: &CriticalManifest,
    conformance_dir: &Path,
    repo_root: Option<&Path>,
) -> Result<Vec<String>, String> {
    let mut errors: Vec<String> = Vec::new();

    if manifest.meta.schema != CRITICAL_SCHEMA {
        errors.push(format!(
            "meta.schema 必须为 {CRITICAL_SCHEMA}（实际：{}）",
            manifest.meta.schema
        ));
    }
    if !is_valid_hex_commit(manifest.meta.baseline_commit.trim()) {
        errors.push(format!(
            "meta.baseline_commit 必须为 7–40 位小写十六进制提交哈希（实际：{}）",
            manifest.meta.baseline_commit
        ));
    }
    if !is_valid_iso_date(manifest.meta.baseline_date.trim()) {
        errors.push(format!(
            "meta.baseline_date 必须为 YYYY-MM-DD（实际：{}）",
            manifest.meta.baseline_date
        ));
    }
    if manifest.meta.reference_env.trim().is_empty() {
        errors.push("meta.reference_env 不能为空".to_owned());
    }

    let mut seen_req: BTreeSet<&str> = BTreeSet::new();
    for cat in &manifest.meta.required_categories {
        if !REQUIRED_CATEGORIES.contains(&cat.as_str()) {
            errors.push(format!("meta.required_categories 包含未知类别：{cat}"));
        }
        if !seen_req.insert(cat.as_str()) {
            errors.push(format!("meta.required_categories 存在重复类别：{cat}"));
        }
    }
    for &req in REQUIRED_CATEGORIES {
        if !seen_req.contains(req) {
            errors.push(format!("meta.required_categories 缺少必需类别：{req}"));
        }
    }

    let matrix_text = fs::read_to_string(conformance_dir.join("matrix.toml"))
        .map_err(|e| format!("读不到 matrix.toml：{e}"))?;
    let matrix_cfg = matrix::MatrixConfig::from_toml(&matrix_text)?;
    let valid_variants: BTreeSet<String> = matrix::expand(&matrix_cfg, false)?
        .into_iter()
        .map(|v| v.id)
        .collect();

    let wpt_text = fs::read_to_string(conformance_dir.join("corpus/wpt/wpt.toml"))
        .map_err(|e| format!("读不到 corpus/wpt/wpt.toml：{e}"))?;
    let wpt_manifest: WptManifestLite =
        toml::from_str(&wpt_text).map_err(|e| format!("corpus/wpt/wpt.toml 无法解析：{e}"))?;
    let valid_wpt: BTreeSet<String> = wpt_manifest.cases.into_iter().map(|c| c.id).collect();

    if manifest.entries.is_empty() {
        errors.push("关键回归清单 entries 不能为空".to_owned());
    }

    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    let mut seen_keys: BTreeSet<(CriticalLevel, &str, &str, &str)> = BTreeSet::new();
    let mut pass_counts_by_cat: BTreeMap<&str, usize> = BTreeMap::new();

    for entry in &manifest.entries {
        if entry.id.trim().is_empty() {
            errors.push("存在空 id 条目".to_owned());
        } else if !seen_ids.insert(entry.id.as_str()) {
            errors.push(format!("条目 id 重复：{}", entry.id));
        }

        if !REQUIRED_CATEGORIES.contains(&entry.category.as_str()) {
            errors.push(format!(
                "条目 {} 的 category 非法：{}（仅允许 {:?}）",
                entry.id, entry.category, REQUIRED_CATEGORIES
            ));
        }
        if !entry.owner.starts_with('@')
            || entry.owner.len() < 2
            || entry.owner.chars().any(char::is_whitespace)
        {
            errors.push(format!(
                "条目 {} 的 owner 须为 @账号 格式（实际：{}）",
                entry.id, entry.owner
            ));
        }
        if entry.baseline.trim().is_empty() {
            errors.push(format!("条目 {} 缺少 baseline 说明", entry.id));
        }
        if entry.repro.trim().is_empty() {
            errors.push(format!("条目 {} 缺少 repro 复现命令", entry.id));
        }
        if entry.variants.is_empty() {
            errors.push(format!("条目 {} 的 variants 不能为空", entry.id));
        }

        validate_entry_case(entry, conformance_dir, repo_root, &valid_wpt, &mut errors);

        let mut local_variants: BTreeSet<&str> = BTreeSet::new();
        for variant in &entry.variants {
            if !local_variants.insert(variant.as_str()) {
                errors.push(format!("条目 {} 包含重复组合：{variant}", entry.id));
            }
            if !valid_variants.contains(variant.as_str()) {
                errors.push(format!(
                    "条目 {} 的组合 {variant} 不在 matrix.toml 展开范围内",
                    entry.id
                ));
            }
            let key = (
                entry.level,
                entry.group.as_str(),
                entry.case_id.as_str(),
                variant.as_str(),
            );
            if !seen_keys.insert(key) {
                errors.push(format!(
                    "重复登记同一检查项：{} / {} / {} @ {}（条目 {}）",
                    entry.level.as_str(),
                    entry.group,
                    entry.case_id,
                    variant,
                    entry.id
                ));
            }
        }

        if entry.status == CriticalStatus::Pass {
            *pass_counts_by_cat
                .entry(entry.category.as_str())
                .or_insert(0) += 1;
        }
    }

    for &cat in REQUIRED_CATEGORIES {
        if pass_counts_by_cat.get(cat).copied().unwrap_or(0) == 0 {
            errors.push(format!(
                "必需类别 {cat}（{}）至少需要 1 条 status = \"pass\" 的阻断基线条目",
                category_label(cat)
            ));
        }
    }

    if let Some(root) = repo_root {
        let codeowners_path = root.join(".github/CODEOWNERS");
        if codeowners_path.is_file() {
            let text = fs::read_to_string(&codeowners_path)
                .map_err(|e| format!("读不到 .github/CODEOWNERS：{e}"))?;
            if !check_codeowners_protection(&text) {
                errors.push(
                    ".github/CODEOWNERS 缺少 /conformance/critical_regressions.toml 的 Maintainer 评审规则"
                        .to_owned(),
                );
            }
        }
    }

    Ok(errors)
}

fn validate_entry_case(
    entry: &CriticalEntry,
    conformance_dir: &Path,
    repo_root: Option<&Path>,
    valid_wpt: &BTreeSet<String>,
    errors: &mut Vec<String>,
) {
    if !is_safe_relative_path(&entry.case_id) {
        errors.push(format!(
            "条目 {} 的 case_id 不是合法相对路径：{}",
            entry.id, entry.case_id
        ));
        return;
    }

    match entry.level {
        CriticalLevel::L3 => {
            if entry.group != "wpt" {
                errors.push(format!(
                    "条目 {} 为 L3，但 group 不是 wpt（实际：{}）",
                    entry.id, entry.group
                ));
            }
            if !valid_wpt.contains(&entry.case_id) {
                errors.push(format!(
                    "条目 {} 引用的 WPT 用例不存在于 wpt.toml：{}",
                    entry.id, entry.case_id
                ));
            }
        }
        CriticalLevel::L2 => match entry.group.as_str() {
            "smoke" | "features" | "dict" => {
                let prefix = format!("{}/", entry.group);
                if !entry.case_id.starts_with(&prefix) || !entry.case_id.ends_with(".html") {
                    errors.push(format!(
                        "条目 {} 的 case_id 应以 {prefix} 开头并以 .html 结尾（实际：{}）",
                        entry.id, entry.case_id
                    ));
                    return;
                }
                let path = conformance_dir.join("corpus").join(&entry.case_id);
                if !path.is_file() {
                    errors.push(format!(
                        "条目 {} 引用的语料文件不存在：{}",
                        entry.id,
                        path.display()
                    ));
                }
            }
            "regression" => {
                if !entry.case_id.ends_with(".html") {
                    errors.push(format!(
                        "条目 {} 的 regression case_id 必须以 .html 结尾（实际：{}）",
                        entry.id, entry.case_id
                    ));
                    return;
                }
                if let Some(root) = repo_root {
                    let path = root
                        .join("crates/fl_engine/tests/corpus")
                        .join(&entry.case_id);
                    if !path.is_file() {
                        errors.push(format!(
                            "条目 {} 引用的引擎回归用例不存在：{}",
                            entry.id,
                            path.display()
                        ));
                    }
                }
            }
            other => {
                errors.push(format!(
                    "条目 {} 为 L2，不支持的 group：{other}（允许 smoke/features/dict/regression）",
                    entry.id
                ));
            }
        },
    }
}

/// 校验 `conformance/critical_regressions.toml`（供 `coverage::check_dir` 调用）。
pub fn check_dir(conformance_dir: &Path) -> Result<Vec<String>, String> {
    let path = conformance_dir.join("critical_regressions.toml");
    let text =
        fs::read_to_string(&path).map_err(|e| format!("读不到 critical_regressions.toml：{e}"))?;
    let manifest = CriticalManifest::from_toml(&text)?;
    let repo_root = conformance_dir
        .parent()
        .filter(|p| p.join("crates/fl_engine/tests/corpus").is_dir());
    validate_manifest(&manifest, conformance_dir, repo_root)
}

/// 用实际对照输出 `engine-checks.json` 执行关键 L2 / L3 回归守卫。
pub fn check_results(
    manifest: &CriticalManifest,
    checks: &EngineChecksFile,
) -> CriticalCheckReport {
    let mut fatal_errors: Vec<String> = Vec::new();
    if !checks.complete {
        fatal_errors.push("engine-checks.json 未完整结束（complete != true）".to_owned());
    }
    if !checks.failures.is_empty() {
        fatal_errors.push(format!(
            "engine-checks.json 包含 {} 项引擎运行错误",
            checks.failures.len()
        ));
    }

    let mut index: BTreeMap<(&str, &str, &str, &str), &EngineCheckRow> = BTreeMap::new();
    for row in &checks.results {
        if row.level != "L2" && row.level != "L3" {
            continue;
        }
        let key = (
            row.level.as_str(),
            row.group.as_str(),
            row.id.as_str(),
            row.variant.as_str(),
        );
        if index.insert(key, row).is_some() {
            fatal_errors.push(format!(
                "engine-checks.json 存在重复检查记录：{} / {} / {} @ {}",
                row.level, row.group, row.id, row.variant
            ));
        }
    }

    let mut regressions: Vec<CriticalViolation> = Vec::new();
    let mut missing: Vec<CriticalViolation> = Vec::new();
    let mut unpassed_entries: Vec<UnpassedEntryReport> = Vec::new();
    let mut promotion_candidates: Vec<String> = Vec::new();
    let mut cat_map: BTreeMap<String, CategorySummary> = REQUIRED_CATEGORIES
        .iter()
        .map(|&cat| {
            (
                cat.to_owned(),
                CategorySummary {
                    category: cat.to_owned(),
                    label: category_label(cat).to_owned(),
                    blocking_passed: 0,
                    blocking_total: 0,
                    blocking_regressions: 0,
                    missing: 0,
                    unpassed_total: 0,
                    unpassed_still_failing: 0,
                    unpassed_now_passing: 0,
                },
            )
        })
        .collect();

    let mut blocking_passed: usize = 0;
    let mut blocking_total: usize = 0;
    let mut unpassed_total: usize = 0;
    let mut unpassed_still_failing: usize = 0;
    let mut unpassed_now_passing: usize = 0;

    for entry in &manifest.entries {
        let cat_summary =
            cat_map
                .entry(entry.category.clone())
                .or_insert_with(|| CategorySummary {
                    category: entry.category.clone(),
                    label: category_label(&entry.category).to_owned(),
                    blocking_passed: 0,
                    blocking_total: 0,
                    blocking_regressions: 0,
                    missing: 0,
                    unpassed_total: 0,
                    unpassed_still_failing: 0,
                    unpassed_now_passing: 0,
                });

        let mut entry_passed: usize = 0;
        let mut entry_failed: usize = 0;
        let mut entry_missing: usize = 0;

        for variant in &entry.variants {
            match entry.status {
                CriticalStatus::Pass => {
                    blocking_total += 1;
                    cat_summary.blocking_total += 1;
                }
                CriticalStatus::Unpassed => {
                    unpassed_total += 1;
                    cat_summary.unpassed_total += 1;
                }
            }

            let key = (
                entry.level.as_str(),
                entry.group.as_str(),
                entry.case_id.as_str(),
                variant.as_str(),
            );
            let Some(row) = index.get(&key) else {
                entry_missing += 1;
                cat_summary.missing += 1;
                missing.push(CriticalViolation {
                    entry_id: entry.id.clone(),
                    category: entry.category.clone(),
                    level: entry.level,
                    group: entry.group.clone(),
                    case_id: entry.case_id.clone(),
                    variant: variant.clone(),
                    status: entry.status,
                    owner: entry.owner.clone(),
                    baseline: entry.baseline.clone(),
                    repro: entry.repro.clone(),
                    failed_pixels: None,
                    reason: "漏跑：engine-checks.json 中缺少该关键用例组合".to_owned(),
                });
                continue;
            };

            let row_passed = row.pass && row.failed_pixels == Some(0);
            if row_passed {
                entry_passed += 1;
                match entry.status {
                    CriticalStatus::Pass => {
                        blocking_passed += 1;
                        cat_summary.blocking_passed += 1;
                    }
                    CriticalStatus::Unpassed => {
                        unpassed_now_passing += 1;
                        cat_summary.unpassed_now_passing += 1;
                    }
                }
            } else {
                entry_failed += 1;
                match entry.status {
                    CriticalStatus::Pass => {
                        cat_summary.blocking_regressions += 1;
                        let reason = match (row.pass, row.failed_pixels) {
                            (true, px) => {
                                format!("异常结果：pass=true 但 failedPixels={px:?}（须为 0）")
                            }
                            (false, Some(px)) => format!("回退：失败像素 {px}"),
                            (false, None) => "回退：缺少像素差异统计".to_owned(),
                        };
                        regressions.push(CriticalViolation {
                            entry_id: entry.id.clone(),
                            category: entry.category.clone(),
                            level: entry.level,
                            group: entry.group.clone(),
                            case_id: entry.case_id.clone(),
                            variant: variant.clone(),
                            status: entry.status,
                            owner: entry.owner.clone(),
                            baseline: entry.baseline.clone(),
                            repro: entry.repro.clone(),
                            failed_pixels: row.failed_pixels,
                            reason,
                        });
                    }
                    CriticalStatus::Unpassed => {
                        unpassed_still_failing += 1;
                        cat_summary.unpassed_still_failing += 1;
                    }
                }
            }
        }

        if entry.status == CriticalStatus::Unpassed {
            let promotion_ready =
                entry_missing == 0 && entry_failed == 0 && entry_passed == entry.variants.len();
            if promotion_ready {
                promotion_candidates.push(entry.id.clone());
            }
            unpassed_entries.push(UnpassedEntryReport {
                entry_id: entry.id.clone(),
                category: entry.category.clone(),
                level: entry.level,
                group: entry.group.clone(),
                case_id: entry.case_id.clone(),
                owner: entry.owner.clone(),
                baseline: entry.baseline.clone(),
                repro: entry.repro.clone(),
                total_variants: entry.variants.len(),
                passed_variants: entry_passed,
                failed_variants: entry_failed,
                missing_variants: entry_missing,
                promotion_ready,
            });
        }
    }

    let mut categories: Vec<CategorySummary> = Vec::with_capacity(cat_map.len());
    for &cat in REQUIRED_CATEGORIES {
        if let Some(s) = cat_map.remove(cat) {
            categories.push(s);
        }
    }
    categories.extend(cat_map.into_values());

    let ok = fatal_errors.is_empty() && regressions.is_empty() && missing.is_empty();

    CriticalCheckReport {
        schema: manifest.meta.schema.clone(),
        baseline_commit: manifest.meta.baseline_commit.clone(),
        ok,
        blocking_passed,
        blocking_total,
        unpassed_total,
        unpassed_still_failing,
        unpassed_now_passing,
        fatal_errors,
        regressions,
        missing,
        unpassed_entries,
        promotion_candidates,
        categories,
    }
}

/// 生成面向 PR / CI 汇总页的 Markdown 报告（已通过阻断项与未通过单列项分开呈现）。
pub fn render_markdown(report: &CriticalCheckReport) -> String {
    let mut out = String::new();
    let badge = if report.ok { "通过" } else { "阻断失败" };
    let _ = writeln!(out, "## 关键 L2 / L3 回归守卫（G7）：{badge}\n");
    let _ = writeln!(
        out,
        "- 已通过基线（阻断）：**{}/{}**（回退 {}，漏跑 {}）",
        report.blocking_passed,
        report.blocking_total,
        report.regressions.len(),
        report.missing.len()
    );
    let _ = writeln!(
        out,
        "- 未通过单列追踪：共 {} 项（仍未通过 {}，已转绿待评审升级 {}）",
        report.unpassed_total, report.unpassed_still_failing, report.unpassed_now_passing
    );
    let _ = writeln!(out, "- 基线提交：`{}`\n", report.baseline_commit);

    let _ = writeln!(out, "| 类别 | 已通过基线 | 回退 | 漏跑 | 未通过单列 |");
    let _ = writeln!(out, "|---|---:|---:|---:|---:|");
    for cat in &report.categories {
        let _ = writeln!(
            out,
            "| {}（`{}`） | {}/{} | {} | {} | {}/{} |",
            cat.label,
            cat.category,
            cat.blocking_passed,
            cat.blocking_total,
            cat.blocking_regressions,
            cat.missing,
            cat.unpassed_still_failing,
            cat.unpassed_total
        );
    }

    if !report.fatal_errors.is_empty() {
        let _ = writeln!(out, "\n### 阻断错误\n");
        for e in &report.fatal_errors {
            let _ = writeln!(out, "- {e}");
        }
    }

    if !report.regressions.is_empty() {
        let _ = writeln!(out, "\n### 回退项（阻断）\n");
        let _ = writeln!(out, "| 条目 | 层级 | 组合 | 责任人 | 原因 |");
        let _ = writeln!(out, "|---|---|---|---|---|");
        for v in &report.regressions {
            let _ = writeln!(
                out,
                "| `{}` | {} | `{}` | {} | {} |",
                v.entry_id,
                v.level.as_str(),
                v.variant,
                v.owner,
                v.reason
            );
        }
    }

    if !report.missing.is_empty() {
        let _ = writeln!(out, "\n### 漏跑项（阻断）\n");
        let _ = writeln!(out, "| 条目 | 层级 | 基线状态 | 组合 | 责任人 |");
        let _ = writeln!(out, "|---|---|---|---|---|");
        for v in &report.missing {
            let _ = writeln!(
                out,
                "| `{}` | {} | `{}` | `{}` | {} |",
                v.entry_id,
                v.level.as_str(),
                v.status.as_str(),
                v.variant,
                v.owner
            );
        }
    }

    if !report.unpassed_entries.is_empty() {
        let _ = writeln!(out, "\n### 未通过项单列追踪\n");
        let _ = writeln!(out, "| 条目 | 类别 | 层级 | 通过/总数 | 责任人 | 状态 |");
        let _ = writeln!(out, "|---|---|---|---:|---|---|");
        for u in &report.unpassed_entries {
            let state = if u.missing_variants > 0 {
                "漏跑（阻断）"
            } else if u.promotion_ready {
                "全部转绿（建议评审升为 pass）"
            } else {
                "未通过（单列追踪）"
            };
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {}/{} | {} | {} |",
                u.entry_id,
                category_label(&u.category),
                u.level.as_str(),
                u.passed_variants,
                u.total_variants,
                u.owner,
                state
            );
        }
    }

    out
}
