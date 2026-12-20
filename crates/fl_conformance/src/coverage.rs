//! 语言覆盖与登记源一致性守卫。
//!
//! 唯一登记源是 `conformance/scripts.toml`（配套 `ui_locales.txt`、`ratchet.json`、
//! `fonts/fonts.json`、`fonts/fonts.css`、`matrix.toml`、`divergences.toml`）。守卫保证：
//! 1. `conformance/ui_locales.txt`（从 Fushi 同步的界面语言清单）与 `scripts.toml [locales]` 一一对齐；
//! 2. 界面语言用到的文字必须是 T0；
//! 3. 每个 T0 文字在 `conformance/corpus/smoke/<文字>/` 下至少有一个 `.html` 冒烟用例；
//! 4. 每个 T0 文字的每个特性在 `conformance/ratchet.json` 里都有守卫格子，且不存在未登记的孤儿格子
//!    （`dict-<格式>/<能力>` 格子的登记源是 `dictionaries.toml`，见 [`crate::dictionaries::registered_cells`]）；
//! 5. 锁定字体清单、矩阵配置与分歧裁定表结构合法且与文字登记源一致。
//!
//! 新增界面语言、新增文字或特性而没接上语料 / 守卫 / 锁定字体，CI 就红。
//!
//! 词典格式的同类守卫见 [`crate::dictionaries`]；[`check_dir`] 两者一起跑。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ratchet::Ratchet;

#[derive(Debug, Deserialize)]
pub struct ScriptsFile {
    /// 界面语言 → 文字 id。
    pub locales: BTreeMap<String, String>,
    pub scripts: BTreeMap<String, Script>,
}

#[derive(Debug, Deserialize)]
pub struct Script {
    pub name: String,
    /// 0 = Fushi 界面语言用到的文字，切换前必须 100%；1 = 其余主要文字。
    pub tier: u8,
    pub features: Vec<String>,
    /// GitHub 账号；空表示还没人认领，欢迎认领。
    #[serde(default)]
    pub owners: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct FontsManifest {
    pub source: String,
    pub files: Vec<FontEntry>,
}

#[derive(Debug, Deserialize)]
pub struct FontEntry {
    pub family: String,
    pub path: String,
    pub file: String,
    pub sha256: String,
    #[serde(default)]
    pub stylesheet: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MatrixFile {
    pub dimensions: MatrixDimensions,
    #[serde(default)]
    pub core: Vec<MatrixVariant>,
}

#[derive(Debug, Deserialize)]
pub struct MatrixDimensions {
    pub viewport: Vec<String>,
    pub device_pixel_ratio: Vec<f64>,
    pub font_size_px: Vec<u32>,
    pub line_height: Vec<String>,
    pub writing_mode: Vec<String>,
    pub theme: Vec<String>,
    pub ui_scale: Vec<f64>,
}

#[derive(Debug, Deserialize)]
pub struct MatrixVariant {
    pub viewport: String,
    pub device_pixel_ratio: f64,
    pub font_size_px: u32,
    pub line_height: String,
    pub writing_mode: String,
    pub theme: String,
    pub ui_scale: f64,
}

#[derive(Debug, Deserialize)]
pub struct DivergencesFile {
    #[serde(default, rename = "divergence")]
    pub divergences: Vec<Divergence>,
}

#[derive(Debug, Deserialize)]
pub struct Divergence {
    pub case: String,
    pub variant: String,
    pub chromium: String,
    pub webkit: String,
    pub spec: String,
    pub ruling: String,
    pub decided_by: String,
    pub date: String,
}

/// 读取 `<conformance_dir>` 下的全部登记源（文字 + 词典格式 + 关键回归清单）并检查；返回全部问题，空表示通过。
pub fn check_dir(conformance_dir: &Path) -> Result<Vec<String>, String> {
    let mut errors = check_scripts_dir(conformance_dir)?;
    errors.extend(crate::dictionaries::check_dir(conformance_dir)?);
    errors.extend(crate::critical::check_dir(conformance_dir)?);
    Ok(errors)
}

/// 只检查文字登记源（`scripts.toml` / `ui_locales.txt`）及其配套的字体、矩阵、分歧裁定表；
/// 词典格式守卫不在这里跑，`dictionaries.toml` 只用来认可 `ratchet.json` 里的 `dict-*` 格子。
pub fn check_scripts_dir(conformance_dir: &Path) -> Result<Vec<String>, String> {
    let read = |name: &str| -> Result<String, String> {
        fs::read_to_string(conformance_dir.join(name)).map_err(|e| format!("读不到 {name}：{e}"))
    };
    let scripts: ScriptsFile = toml::from_str(&read("scripts.toml")?)
        .map_err(|e| format!("scripts.toml 无法解析：{e}"))?;
    let ui_locales: Vec<String> = read("ui_locales.txt")?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let ratchet = Ratchet::from_json(&read("ratchet.json")?)?;
    let fonts_manifest: FontsManifest = serde_json::from_str(&read("fonts/fonts.json")?)
        .map_err(|e| format!("fonts/fonts.json 无法解析：{e}"))?;
    let fonts_css = read("fonts/fonts.css")?;
    let matrix: MatrixFile =
        toml::from_str(&read("matrix.toml")?).map_err(|e| format!("matrix.toml 无法解析：{e}"))?;
    let divergences: DivergencesFile = toml::from_str(&read("divergences.toml")?)
        .map_err(|e| format!("divergences.toml 无法解析：{e}"))?;

    let smoke_dir = conformance_dir.join("corpus").join("smoke");
    let has_smoke = |script: &str| -> bool {
        fs::read_dir(smoke_dir.join(script))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|e| e.path().extension().is_some_and(|x| x == "html"))
            })
            .unwrap_or(false)
    };

    // dict-<格式>/<能力> 格子的登记源是 dictionaries.toml。
    let dict_cells = crate::dictionaries::registered_cells(&crate::dictionaries::parse(&read(
        "dictionaries.toml",
    )?)?);

    let mut errors =
        check_with_registered_cells(&scripts, &ui_locales, &ratchet, has_smoke, &dict_cells);
    let supplemental = if fonts_manifest
        .files
        .iter()
        .any(|f| f.stylesheet.as_deref() == Some("supplemental.css"))
    {
        read("fonts/supplemental.css")?
    } else {
        String::new()
    };
    errors.extend(check_font_stylesheets(
        &fonts_manifest,
        &fonts_css,
        &supplemental,
        &scripts,
    ));
    errors.extend(check_matrix(&matrix));
    errors.extend(check_divergences(&divergences));
    Ok(errors)
}

/// 纯语言与 ratchet 覆盖检查逻辑（便于单测）；ratchet 格子只认 `scripts.toml` 登记的。
pub fn check(
    scripts: &ScriptsFile,
    ui_locales: &[String],
    ratchet: &Ratchet,
    has_smoke: impl Fn(&str) -> bool,
) -> Vec<String> {
    check_with_registered_cells(scripts, ui_locales, ratchet, has_smoke, &BTreeSet::new())
}

/// 同 [`check`]，另外把 `other_registered` 里的格子（如 [`crate::dictionaries::registered_cells`] 求出的
/// `dict-<格式>/<能力>`）视为已在其他登记源登记，不判孤儿。
pub fn check_with_registered_cells(
    scripts: &ScriptsFile,
    ui_locales: &[String],
    ratchet: &Ratchet,
    has_smoke: impl Fn(&str) -> bool,
    other_registered: &BTreeSet<String>,
) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    check_locales(scripts, ui_locales, &mut errors);
    let mut valid_cells = check_scripts_and_collect_cells(scripts, ratchet, has_smoke, &mut errors);
    valid_cells.extend(other_registered.iter().cloned());
    check_ratchet_cells(ratchet, &valid_cells, &mut errors);
    errors
}

fn check_locales(scripts: &ScriptsFile, ui_locales: &[String], errors: &mut Vec<String>) {
    let mut seen_locales: BTreeSet<&str> = BTreeSet::new();
    for locale in ui_locales {
        if !seen_locales.insert(locale.as_str()) {
            errors.push(format!("ui_locales.txt 存在重复界面语言：{locale}"));
            continue;
        }
        match scripts.locales.get(locale) {
            None => errors.push(format!(
                "界面语言 {locale} 没有在 scripts.toml [locales] 里映射到文字"
            )),
            Some(script_id) => match scripts.scripts.get(script_id) {
                None => errors.push(format!("界面语言 {locale} 映射到不存在的文字 {script_id}")),
                Some(s) if s.tier != 0 => errors.push(format!(
                    "界面语言 {locale} 用到的文字 {script_id} 必须是 tier 0（现在是 {}）",
                    s.tier
                )),
                Some(_) => {}
            },
        }
    }
    for (locale, script_id) in &scripts.locales {
        if !seen_locales.contains(locale.as_str()) {
            errors.push(format!(
                "[locales] {locale} 不在 ui_locales.txt 中，请同步两份清单"
            ));
        }
        if !scripts.scripts.contains_key(script_id) {
            errors.push(format!("[locales] {locale} 映射到不存在的文字 {script_id}"));
        }
    }
}

fn check_scripts_and_collect_cells(
    scripts: &ScriptsFile,
    ratchet: &Ratchet,
    has_smoke: impl Fn(&str) -> bool,
    errors: &mut Vec<String>,
) -> BTreeSet<String> {
    let mut valid_cells: BTreeSet<String> = BTreeSet::new();
    for (id, s) in &scripts.scripts {
        if s.name.trim().is_empty() {
            errors.push(format!("文字 {id} 缺 name"));
        }
        if s.tier > 1 {
            errors.push(format!(
                "文字 {id} 的 tier 必须为 0 或 1（现在是 {}）",
                s.tier
            ));
        }
        if s.features.is_empty() {
            errors.push(format!("文字 {id} 没有列任何特性"));
        }
        let mut seen_features: BTreeSet<&str> = BTreeSet::new();
        for feature in &s.features {
            if feature.trim().is_empty() {
                errors.push(format!("文字 {id} 包含空特性名"));
                continue;
            }
            if !seen_features.insert(feature.as_str()) {
                errors.push(format!("文字 {id} 存在重复特性：{feature}"));
            }
            valid_cells.insert(format!("{id}/{feature}"));
        }
        if s.tier != 0 {
            continue;
        }
        if !has_smoke(id) {
            errors.push(format!(
                "T0 文字 {id} 在 corpus/smoke/{id}/ 下没有 .html 冒烟用例"
            ));
        }
        for feature in &seen_features {
            let key = format!("{id}/{feature}");
            if !ratchet.cells.contains_key(&key) {
                errors.push(format!("T0 特性 {key} 在 ratchet.json 里没有守卫格子"));
            }
        }
    }
    valid_cells
}

fn check_ratchet_cells(
    ratchet: &Ratchet,
    valid_cells: &BTreeSet<String>,
    errors: &mut Vec<String>,
) {
    for (key, cell) in &ratchet.cells {
        if cell.pass > cell.total {
            errors.push(format!(
                "ratchet.json 中 {key} 的通过数 {} 大于总数 {}",
                cell.pass, cell.total
            ));
        }
        if !valid_cells.contains(key) {
            errors.push(format!(
                "ratchet.json 中的格子 {key} 未在 scripts.toml（文字）或 dictionaries.toml（dict-*）里登记"
            ));
        }
    }
}

/// 校验锁定字体清单（`fonts.json`）、`fonts.css` 与 T0 文字变量的一致性。
pub fn check_fonts(
    manifest: &FontsManifest,
    fonts_css: &str,
    scripts: &ScriptsFile,
) -> Vec<String> {
    check_font_stylesheets(manifest, fonts_css, "", scripts)
}

/// 每份样式表只认分配给它的文件，不能用宿主专用声明补齐普通语料必须具备的字体。
fn check_font_stylesheets(
    manifest: &FontsManifest,
    fonts_css: &str,
    supplemental: &str,
    scripts: &ScriptsFile,
) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    if manifest.source.trim().is_empty() {
        errors.push("fonts.json 缺 source".to_owned());
    }
    if manifest.files.is_empty() {
        errors.push("fonts.json 没有登记任何字体文件".to_owned());
    }

    let mut manifest_files: BTreeSet<&str> = BTreeSet::new();
    for entry in &manifest.files {
        if entry.family.trim().is_empty()
            || entry.path.trim().is_empty()
            || entry.file.trim().is_empty()
        {
            errors.push(format!(
                "fonts.json 存在缺少 family / path / file 的条目：{:?}",
                entry.file
            ));
        }
        if !manifest_files.insert(entry.file.as_str()) {
            errors.push(format!("fonts.json 存在重复文件名：{}", entry.file));
        }
        if !is_sha256_hex(&entry.sha256) {
            errors.push(format!(
                "fonts.json 中 {} 的 sha256 格式非法（须为 64 位小写十六进制）",
                entry.file
            ));
        }
    }

    let cleaned_css = strip_css_comments(fonts_css);
    let mut declared = BTreeSet::new();
    for (sheet, css) in [
        ("fonts.css", &cleaned_css),
        ("supplemental.css", &strip_css_comments(supplemental)),
    ] {
        for url in extract_css_urls(css) {
            match url.strip_prefix("files/") {
                Some(file) if !file.is_empty() && !file.contains('/') => {
                    if !manifest_files.contains(file) {
                        errors.push(format!("{sheet} 引用了未在 fonts.json 登记的字体：{file}"));
                    }
                    declared.insert((sheet, file.to_owned()));
                }
                _ => errors.push(format!(
                    "{sheet} 中的字体路径必须位于 files/ 下（实际为 {url}）"
                )),
            }
        }
    }
    for entry in &manifest.files {
        let sheet = entry.stylesheet.as_deref().unwrap_or("fonts.css");
        if !declared.remove(&(sheet, entry.file.clone())) {
            errors.push(format!(
                "fonts.json 登记的字体 {} 未在 {sheet} 中声明",
                entry.file
            ));
        }
    }
    for (sheet, file) in declared {
        if manifest_files.contains(file.as_str()) {
            errors.push(format!("{sheet} 声明了应在其他样式表加载的字体：{file}"));
        }
    }

    for (id, s) in &scripts.scripts {
        if s.tier == 0 && !has_css_custom_property(&cleaned_css, &format!("--fl-font-{id}")) {
            errors.push(format!(
                "T0 文字 {id} 在 fonts.css 中缺少 --fl-font-{id} 字体栈定义"
            ));
        }
    }

    errors
}

/// 校验 `matrix.toml` 的维度定义与 `[[core]]` 组合有效性。
pub fn check_matrix(matrix: &MatrixFile) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    let d = &matrix.dimensions;

    if d.viewport.is_empty() {
        errors.push("matrix.toml [dimensions] viewport 不能为空".to_owned());
    }
    let mut seen_vp: BTreeSet<&str> = BTreeSet::new();
    for vp in &d.viewport {
        if !is_valid_viewport(vp) {
            errors.push(format!("matrix.toml viewport 格式非法：{vp}"));
        }
        if !seen_vp.insert(vp.as_str()) {
            errors.push(format!("matrix.toml viewport 存在重复值：{vp}"));
        }
    }

    check_positive_f64_dim("device_pixel_ratio", &d.device_pixel_ratio, &mut errors);
    check_positive_f64_dim("ui_scale", &d.ui_scale, &mut errors);

    if d.font_size_px.is_empty() {
        errors.push("matrix.toml [dimensions] font_size_px 不能为空".to_owned());
    }
    let mut seen_fs: BTreeSet<u32> = BTreeSet::new();
    for &fs in &d.font_size_px {
        if fs == 0 {
            errors.push("matrix.toml font_size_px 必须大于 0".to_owned());
        }
        if !seen_fs.insert(fs) {
            errors.push(format!("matrix.toml font_size_px 存在重复值：{fs}"));
        }
    }

    check_string_dim("line_height", &d.line_height, &mut errors);
    check_string_dim("writing_mode", &d.writing_mode, &mut errors);
    check_string_dim("theme", &d.theme, &mut errors);

    if matrix.core.is_empty() {
        errors.push("matrix.toml 至少需要一个 [[core]] 组合".to_owned());
    }
    for (i, c) in matrix.core.iter().enumerate() {
        if !d.viewport.contains(&c.viewport) {
            errors.push(format!(
                "matrix.toml core[{i}] 的 viewport={} 不在 [dimensions] 中",
                c.viewport
            ));
        }
        if !d.device_pixel_ratio.contains(&c.device_pixel_ratio) {
            errors.push(format!(
                "matrix.toml core[{i}] 的 device_pixel_ratio={} 不在 [dimensions] 中",
                c.device_pixel_ratio
            ));
        }
        if !d.font_size_px.contains(&c.font_size_px) {
            errors.push(format!(
                "matrix.toml core[{i}] 的 font_size_px={} 不在 [dimensions] 中",
                c.font_size_px
            ));
        }
        if !d.line_height.contains(&c.line_height) {
            errors.push(format!(
                "matrix.toml core[{i}] 的 line_height={} 不在 [dimensions] 中",
                c.line_height
            ));
        }
        if !d.writing_mode.contains(&c.writing_mode) {
            errors.push(format!(
                "matrix.toml core[{i}] 的 writing_mode={} 不在 [dimensions] 中",
                c.writing_mode
            ));
        }
        if !d.theme.contains(&c.theme) {
            errors.push(format!(
                "matrix.toml core[{i}] 的 theme={} 不在 [dimensions] 中",
                c.theme
            ));
        }
        if !d.ui_scale.contains(&c.ui_scale) {
            errors.push(format!(
                "matrix.toml core[{i}] 的 ui_scale={} 不在 [dimensions] 中",
                c.ui_scale
            ));
        }
    }

    errors
}

/// 校验 `divergences.toml` 分歧裁定条目合法性。
pub fn check_divergences(file: &DivergencesFile) -> Vec<String> {
    file.divergences
        .iter()
        .enumerate()
        .flat_map(|(i, d)| divergence_errors(i, d))
        .collect()
}

/// GOVERNANCE.md 规定的裁定取值。
pub const RULINGS: [&str; 3] = ["chromium", "webkit", "spec"];

/// 单条裁定的问题：字段为空、仍是模板占位（`TODO` 开头）、`ruling` 不在枚举里。
/// 空表示这条裁定完整、可以自动沿用。
pub fn divergence_errors(i: usize, d: &Divergence) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    for (field, value) in [
        ("case", &d.case),
        ("variant", &d.variant),
        ("chromium", &d.chromium),
        ("webkit", &d.webkit),
        ("spec", &d.spec),
        ("decided_by", &d.decided_by),
        ("date", &d.date),
    ] {
        let v = value.trim();
        if v.is_empty() {
            errors.push(format!("divergences.toml 第 {i} 条缺少 {field}"));
        } else if v.to_ascii_uppercase().starts_with("TODO") {
            errors.push(format!(
                "divergences.toml 第 {i} 条的 {field} 仍是模板占位（{v}），未裁定"
            ));
        }
    }
    if !RULINGS.contains(&d.ruling.as_str()) {
        errors.push(format!(
            "divergences.toml 第 {i} 条的 ruling={} 非法（须为 chromium / webkit / spec）",
            d.ruling
        ));
    }
    errors
}

/// `fl-conformance divergences` 的逐条结果（供 `compare_refs.mjs` 读取）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DivergenceStatus {
    pub case: String,
    pub variant: String,
    pub ruling: String,
    /// 空表示裁定完整、可自动沿用；非空时这条不算已裁定。
    pub errors: Vec<String>,
}

/// 逐条给出裁定状态。
pub fn divergence_statuses(file: &DivergencesFile) -> Vec<DivergenceStatus> {
    file.divergences
        .iter()
        .enumerate()
        .map(|(i, d)| DivergenceStatus {
            case: d.case.clone(),
            variant: d.variant.clone(),
            ruling: d.ruling.clone(),
            errors: divergence_errors(i, d),
        })
        .collect()
}

fn check_positive_f64_dim(name: &str, values: &[f64], errors: &mut Vec<String>) {
    if values.is_empty() {
        errors.push(format!("matrix.toml [dimensions] {name} 不能为空"));
        return;
    }
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    for &v in values {
        if !v.is_finite() || v <= 0.0 {
            errors.push(format!("matrix.toml {name} 必须是有限正数（实际为 {v}）"));
            continue;
        }
        if !seen.insert(v.to_bits()) {
            errors.push(format!("matrix.toml {name} 存在重复值：{v}"));
        }
    }
}

fn check_string_dim(name: &str, values: &[String], errors: &mut Vec<String>) {
    if values.is_empty() {
        errors.push(format!("matrix.toml [dimensions] {name} 不能为空"));
        return;
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for v in values {
        if v.trim().is_empty() {
            errors.push(format!("matrix.toml {name} 包含空值"));
            continue;
        }
        if !seen.insert(v.as_str()) {
            errors.push(format!("matrix.toml {name} 存在重复值：{v}"));
        }
    }
}

fn is_valid_viewport(vp: &str) -> bool {
    let Some((w, h)) = vp.split_once('x') else {
        return false;
    };
    let is_pos_digits = |s: &str| -> bool {
        !s.is_empty()
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse::<u32>().is_ok_and(|n| n > 0)
    };
    is_pos_digits(w) && is_pos_digits(h)
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("*/") {
            Some(end) => rest = &after[end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn extract_css_urls(css: &str) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    let mut rest = css;
    while let Some(pos) = rest.find("url(") {
        let after = &rest[pos + 4..];
        let Some(end) = after.find(')') else {
            break;
        };
        let raw = after[..end].trim();
        let trimmed = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(raw)
            .trim();
        urls.push(trimmed.to_owned());
        rest = &after[end + 1..];
    }
    urls
}

fn has_css_custom_property(css: &str, prop: &str) -> bool {
    let mut offset = 0;
    while let Some(rel) = css[offset..].find(prop) {
        let idx = offset + rel;
        let prev_ok = idx == 0
            || !css[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let after = &css[idx + prop.len()..];
        if prev_ok && after.trim_start().starts_with(':') {
            return true;
        }
        offset = idx + prop.len();
    }
    false
}

#[cfg(test)]
mod font_tests {
    use super::*;

    #[test]
    fn supplementary_faces_must_be_in_the_registered_stylesheet() {
        let scripts: ScriptsFile = toml::from_str("[locales]\n[scripts]").unwrap();
        let manifest: FontsManifest = serde_json::from_str(r#"{
            "source":"https://example.invalid/",
            "files":[{"family":"Extra","file":"Extra.ttf","path":"Extra.ttf","stylesheet":"supplemental.css",
                      "sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}]
        }"#).unwrap();
        let css = r#"@font-face {font-family:"Extra";src:url("files/Extra.ttf")}"#;
        assert!(check_font_stylesheets(&manifest, "", css, &scripts).is_empty());
        for (main, extra) in [(css, ""), (css, css), ("", "")] {
            let errors = check_font_stylesheets(&manifest, main, extra, &scripts);
            assert!(errors.iter().any(|e| e.contains("Extra.ttf")));
        }
    }
}
