//! `hyphens: auto` 自动断字，逐步对齐 Chromium（Blink）在 Windows / Linux / ChromeOS 上的实现。
//!
//! ## 数据来源与许可
//!
//! Blink 在这些平台上用 `HyphenationMinikin`，词典是 Chromium 组件 `hyphen-data` 里的
//! `hyph-<locale>.hyb`：Android minikin 的二进制格式，由 Android `external/hyphenation-patterns`
//! （即 TeX `hyph-utf8` 的 Liang 断字模式）编译而来。Chromium 把这批 `.hyb` 放在
//! `third_party/hyphenation-patterns/hyb/`，构建目标 `bundle_hyphen_data` 原样复制到
//! `<输出目录>/hyphen-data/`（Chrome for Testing / chrome-headless-shell 安装目录里那份即是），
//! Linux / Windows 的正式版 Chrome 则经组件更新器下载同一批文件。
//!
//! 引擎内置界面语言（英、德、法、西、意、荷、葡）的词典，逐字节取自 Chromium 158.0.8127.88
//! 的同一目录，来源、哈希与各自许可见 `data/hyphenation/README.md`；俄语词典是 LGPL-2.1，
//! 单独放在 `data/hyphenation-ru/`，只在启用 cargo feature `hyphenation-lgpl` 时编入。
//! 调用方另给 `--hyphen-data <目录>` 时，目录里的词典覆盖同名内置词典（对照时指向参考端
//! Chromium 的 `hyphen-data`，两者逐字节相同）。
//!
//! ## 算法（逐项对应 Blink 源码）
//!
//! - `.hyb` 解析与 `hyphenate()`：`third_party/blink/renderer/platform/text/hyphenation/hyphenator_aosp.{h,cc}`
//!   （Android minikin，Apache-2.0；此处为按其公开格式的独立实现）。`MIN_PREFIX = 2`、`MIN_SUFFIX = 3`、
//!   `MAX_HYPHENATED_SIZE = 64`（UTF-16 码元）。
//! - 词首尾修剪、`LastHyphenLocation` / `HyphenLocations`：`hyphenation_minikin.cc`。
//! - 最短词长 / 前缀 / 后缀（`hyphenate-limit-chars`，默认 5 / 2 / 2）与「英语以外允许断开首字母
//!   大写的词」：`hyphenation.{h,cc}` 的 `SetLimits`、`ShouldHyphenateWord`，由
//!   `ComputedStyle::GetHyphenationWithLimits` 按元素样式设置。
//! - 语言回退表 `MapLocale`：`hyphenation_minikin.cc` 的 `locale_fallback_data`。

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// minikin `.hyb` 中 `Hyphenator` 的编译期常量（`hyphenator_aosp.h`）。
const MIN_PREFIX: usize = 2;
const MIN_SUFFIX: usize = 3;
const MAX_HYPHENATED_SIZE: usize = 64;

/// Blink `Hyphenation` 的默认限制（`hyphenation.h` 的 `kDefault*`，即 CSS Text 4 建议值）。
const BLINK_MIN_PREFIX: usize = 2;
const BLINK_MIN_SUFFIX: usize = 2;
const BLINK_MIN_WORD: usize = 5;

/// 断字长度限制（UTF-16 码元数），对应 Blink `Hyphenation` 的 `min_word_length_` /
/// `min_prefix_length_` / `min_suffix_length_`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HyphenLimits {
    pub min_word: usize,
    pub min_prefix: usize,
    pub min_suffix: usize,
}

impl Default for HyphenLimits {
    fn default() -> Self {
        Self {
            min_word: BLINK_MIN_WORD,
            min_prefix: BLINK_MIN_PREFIX,
            min_suffix: BLINK_MIN_SUFFIX,
        }
    }
}

impl HyphenLimits {
    /// Blink `Hyphenation::SetLimits(min_prefix, min_suffix, min_word)`：参数取自
    /// `hyphenate-limit-chars` 的 `[词长, 前, 后]`，`0` 表示 `auto`。
    /// - 给了前缀：后缀缺省时与前缀相同；
    /// - 没给前缀：前缀取默认 2，后缀缺省取默认 2；
    /// - 词长取给定值或默认 5，且不小于前缀 + 后缀。
    pub fn from_css(word: u32, before: u32, after: u32) -> Self {
        let (min_prefix, min_suffix) = if before != 0 {
            let p = before as usize;
            (p, if after != 0 { after as usize } else { p })
        } else {
            (
                BLINK_MIN_PREFIX,
                if after != 0 {
                    after as usize
                } else {
                    BLINK_MIN_SUFFIX
                },
            )
        };
        let word = if word != 0 {
            word as usize
        } else {
            BLINK_MIN_WORD
        };
        Self {
            min_word: word.max(min_prefix + min_suffix),
            min_prefix,
            min_suffix,
        }
    }
}

/// 一个已加载的 `.hyb` 断字词典。
#[derive(Debug, Clone)]
pub struct HybDictionary {
    data: Cow<'static, [u8]>,
}

impl HybDictionary {
    /// 解析 `.hyb` 字节（只做边界校验，表结构按 minikin `Header` 读取）。
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        Self::from_cow(Cow::Owned(data))
    }

    /// 解析编进二进制的 `.hyb`（不复制字节）。
    pub fn from_static(data: &'static [u8]) -> Result<Self, String> {
        Self::from_cow(Cow::Borrowed(data))
    }

    fn from_cow(data: Cow<'static, [u8]>) -> Result<Self, String> {
        let dict = Self { data };
        let header_len = 6 * 4;
        if dict.data.len() < header_len {
            return Err("hyb 文件过短".to_owned());
        }
        let file_size = dict.u32_at(20).ok_or("hyb 头损坏")? as usize;
        if file_size > dict.data.len() {
            return Err(format!(
                "hyb 声明长度 {file_size} 超过实际 {}",
                dict.data.len()
            ));
        }
        for off in [8usize, 12, 16] {
            let table = dict.u32_at(off).ok_or("hyb 头损坏")? as usize;
            if table >= dict.data.len() {
                return Err("hyb 表偏移越界".to_owned());
            }
        }
        Ok(dict)
    }

    fn u32_at(&self, off: usize) -> Option<u32> {
        let b = self.data.get(off..off + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn alphabet_offset(&self) -> usize {
        self.u32_at(8).unwrap_or(0) as usize
    }

    fn trie_offset(&self) -> usize {
        self.u32_at(12).unwrap_or(0) as usize
    }

    fn pattern_offset(&self) -> usize {
        self.u32_at(16).unwrap_or(0) as usize
    }

    /// minikin `alphabetLookup`：把 UTF-16 词映射成字母表码，首尾各加一个 0（词边界）。
    /// 任一码元不在字母表里返回 `None`（整词不用模式断字）。
    fn alphabet_lookup(&self, word: &[u16]) -> Option<Vec<u16>> {
        let base = self.alphabet_offset();
        let version = self.u32_at(base)?;
        let mut codes: Vec<u16> = Vec::with_capacity(word.len() + 2);
        codes.push(0);
        match version {
            0 => {
                let min_cp = self.u32_at(base + 4)?;
                let max_cp = self.u32_at(base + 8)?;
                for &c in word {
                    let c32 = u32::from(c);
                    if c32 < min_cp || c32 >= max_cp {
                        return None;
                    }
                    let code = *self.data.get(base + 12 + (c32 - min_cp) as usize)?;
                    if code == 0 {
                        return None;
                    }
                    codes.push(u16::from(code));
                }
            }
            1 => {
                let n = self.u32_at(base + 4)? as usize;
                let entries_base = base + 8;
                for &c in word {
                    let key = u32::from(c) << 11;
                    // lower_bound
                    let (mut lo, mut hi) = (0usize, n);
                    while lo < hi {
                        let mid = (lo + hi) / 2;
                        if self.u32_at(entries_base + mid * 4)? < key {
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                    if lo == n {
                        return None;
                    }
                    let entry = self.u32_at(entries_base + lo * 4)?;
                    if entry >> 11 != u32::from(c) {
                        return None;
                    }
                    codes.push((entry & 0x7ff) as u16);
                }
            }
            _ => return None,
        }
        codes.push(0);
        Some(codes)
    }

    /// minikin `hyphenateFromCodes`：Liang 模式匹配，结果 `out[i] == 1` 表示可在第 `i` 个码元前断开。
    fn hyphenate_from_codes(&self, codes: &[u16], out: &mut [u8]) -> Option<()> {
        let trie = self.trie_offset();
        let char_mask = self.u32_at(trie + 4)?;
        let link_shift = self.u32_at(trie + 8)?;
        let link_mask = self.u32_at(trie + 12)?;
        let pattern_shift = self.u32_at(trie + 16)?;
        let trie_data = trie + 24;
        let pat = self.pattern_offset();
        let pat_pool = pat + self.u32_at(pat + 8)? as usize;
        let pat_data = pat + 16;

        let len = codes.len();
        let max_offset = len as isize - MIN_SUFFIX as isize - 1;
        for i in 0..len.saturating_sub(1) {
            let mut node: u32 = 0;
            for (j, &c) in codes.iter().enumerate().skip(i) {
                let entry = self.u32_at(trie_data + (node as usize + usize::from(c)) * 4)?;
                if entry & char_mask == u32::from(c) {
                    node = (entry & link_mask) >> link_shift;
                } else {
                    break;
                }
                let pat_ix = self.u32_at(trie_data + node as usize * 4)? >> pattern_shift;
                if pat_ix != 0 {
                    let pe = self.u32_at(pat_data + pat_ix as usize * 4)?;
                    let pat_len = (pe >> 26) as isize;
                    let pat_shift = ((pe >> 20) & 0x3f) as isize;
                    let buf = pat_pool + (pe & 0xfffff) as usize;
                    let offset = j as isize + 1 - (pat_len + pat_shift);
                    let start = (MIN_PREFIX as isize - offset).max(0);
                    let end = pat_len.min(max_offset - offset);
                    for k in start..end {
                        let idx = (offset + k) as usize;
                        let v = *self.data.get(buf + k as usize)?;
                        if idx < out.len() && v > out[idx] {
                            out[idx] = v;
                        }
                    }
                }
            }
        }
        for (i, v) in out.iter_mut().enumerate() {
            let in_range = i >= MIN_PREFIX && (i as isize) < max_offset;
            *v = if in_range { *v & 1 } else { 0 };
        }
        Some(())
    }

    /// minikin `Hyphenator::hyphenate`：返回与 `word` 等长的断点标记（1 = 可在该码元前断开）。
    pub fn hyphenate(&self, word: &[u16]) -> Vec<u8> {
        let mut out = vec![0u8; word.len()];
        let padded = word.len() + 2;
        if word.len() >= MIN_PREFIX + MIN_SUFFIX && padded <= MAX_HYPHENATED_SIZE {
            if let Some(codes) = self.alphabet_lookup(word) {
                if self.hyphenate_from_codes(&codes, &mut out).is_some() {
                    return out;
                }
                out.iter_mut().for_each(|v| *v = 0);
            }
        }
        // hyphenateSoft：字母表外的词只在软连字符之后断开。
        for i in 1..word.len() {
            out[i] = u8::from(word[i - 1] == 0x00AD);
        }
        out
    }
}

/// 按语言取词典的注册表。
#[derive(Debug, Clone, Default)]
pub struct HyphenationRegistry {
    /// 小写 locale（`en-us`、`de-1996`、`ru` …）→ 词典。
    dicts: BTreeMap<String, HybDictionary>,
}

/// Blink `locale_fallback_data`：(键, 映射到的 locale, 键与输入完全相同时改用的 locale)。
const LOCALE_FALLBACK: &[(&str, &str, Option<&str>)] = &[
    ("en-as", "en-us", None),
    ("en-gu", "en-us", None),
    ("en-mh", "en-us", None),
    ("en-mp", "en-us", None),
    ("en-pr", "en-us", None),
    ("en-um", "en-us", None),
    ("en-vi", "en-us", None),
    ("en", "en-gb", Some("en-us")),
    ("de", "de-1996", None),
    ("de-li-1901", "de-ch-1901", None),
    ("no", "nb", None),
    ("mn", "mn-cyrl", None),
    ("am", "und-ethi", None),
    ("byn", "und-ethi", None),
    ("gez", "und-ethi", None),
    ("ti", "und-ethi", None),
    ("wal", "und-ethi", None),
    ("und-beng", "bn", None),
    ("und-deva", "hi", None),
    ("und-gujr", "gu", None),
    ("und-guru", "pa", None),
    ("und-knda", "kn", None),
    ("und-mlym", "ml", None),
    ("und-orya", "or", None),
    ("und-taml", "ta", None),
    ("und-telu", "te", None),
    // 自映射项：截断回退在这里停止。
    ("de-1901", "de-1901", None),
    ("de-1996", "de-1996", None),
    ("de-ch-1901", "de-ch-1901", None),
    ("en-gb", "en-gb", None),
    ("en-us", "en-us", None),
    ("mn-cyrl", "mn-cyrl", None),
    ("und-ethi", "und-ethi", None),
];

/// Blink `HyphenationMinikin::MapLocale`：查表，查不到就从右侧逐段截掉子标签再查；
/// 截到没有 `-` 仍查不到时返回**截断后**的标签（`pt-BR` → `pt`、`fr-CA` → `fr`），
/// 不是原输入。
fn map_locale(locale: &str) -> String {
    let input = locale.to_ascii_lowercase();
    let mut cur = input.clone();
    loop {
        if let Some(&(key, mapped, exact)) = LOCALE_FALLBACK.iter().find(|(k, _, _)| *k == cur) {
            if let Some(e) = exact {
                if input == key {
                    return e.to_owned();
                }
            }
            return mapped.to_owned();
        }
        match cur.rfind('-') {
            // Blink：`last_hyphen == kNotFound || !last_hyphen` 时返回当前（已截断的）标签。
            Some(pos) if pos > 0 => cur.truncate(pos),
            _ => return cur,
        }
    }
}

/// 未声明 `lang` 时 Blink 使用默认区域设置（参考端 headless Chromium 为 `en-US`）。
const DEFAULT_LOCALE: &str = "en-us";

/// 编进二进制的词典：(locale 键, `.hyb` 字节)。文件逐字节取自 Chromium 158.0.8127.88 的
/// `third_party/hyphenation-patterns/hyb/`，来源、哈希与许可见 `data/hyphenation/README.md`。
const BUILTIN: &[(&str, &[u8])] = &[
    (
        "de-1996",
        include_bytes!("../data/hyphenation/hyph-de-1996.hyb"),
    ),
    (
        "en-gb",
        include_bytes!("../data/hyphenation/hyph-en-gb.hyb"),
    ),
    (
        "en-us",
        include_bytes!("../data/hyphenation/hyph-en-us.hyb"),
    ),
    ("es", include_bytes!("../data/hyphenation/hyph-es.hyb")),
    ("fr", include_bytes!("../data/hyphenation/hyph-fr.hyb")),
    ("it", include_bytes!("../data/hyphenation/hyph-it.hyb")),
    ("nl", include_bytes!("../data/hyphenation/hyph-nl.hyb")),
    ("pt", include_bytes!("../data/hyphenation/hyph-pt.hyb")),
];

/// LGPL-2.1 的俄语词典单独登记，只在启用 `hyphenation-lgpl` 时编入（见 `data/hyphenation-ru/README.md`）。
#[cfg(feature = "hyphenation-lgpl")]
const BUILTIN_LGPL: &[(&str, &[u8])] =
    &[("ru", include_bytes!("../data/hyphenation-ru/hyph-ru.hyb"))];
#[cfg(not(feature = "hyphenation-lgpl"))]
const BUILTIN_LGPL: &[(&str, &[u8])] = &[];

impl HyphenationRegistry {
    /// 章节快照只保留编入程序的不可变字典。外部文件仍走完整排版。
    pub(crate) fn static_sources(&self) -> Option<Vec<(&str, &'static [u8])>> {
        self.dicts
            .iter()
            .map(|(lang, dict)| match &dict.data {
                Cow::Borrowed(data) => Some((lang.as_str(), *data)),
                Cow::Owned(_) => None,
            })
            .collect()
    }

    /// 不含任何词典（不做自动断字）。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 只含编进二进制的词典。
    pub fn builtin() -> Self {
        let mut dicts = BTreeMap::new();
        for &(locale, bytes) in BUILTIN.iter().chain(BUILTIN_LGPL) {
            // 内置字节由单测逐个校验；这里解析失败只可能是数据损坏，跳过而不是让渲染失败。
            if let Ok(dict) = HybDictionary::from_static(bytes) {
                dicts.insert(locale.to_owned(), dict);
            }
        }
        Self { dicts }
    }

    /// 内置词典，再叠加 `dir` 里的 `hyph-<locale>.hyb`（同名覆盖）。
    pub fn builtin_with_dir(dir: &Path) -> Result<Self, String> {
        let mut reg = Self::builtin();
        for (locale, dict) in Self::from_dir(dir)?.dicts {
            reg.dicts.insert(locale, dict);
        }
        Ok(reg)
    }

    /// 读取目录下全部 `hyph-<locale>.hyb`。
    pub fn from_dir(dir: &Path) -> Result<Self, String> {
        let entries =
            fs::read_dir(dir).map_err(|e| format!("读不到断字词典目录 {}：{e}", dir.display()))?;
        let mut dicts = BTreeMap::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("遍历 {} 失败：{e}", dir.display()))?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let Some(locale) = name
                .strip_prefix("hyph-")
                .and_then(|r| r.strip_suffix(".hyb"))
            else {
                continue;
            };
            let bytes = fs::read(entry.path())
                .map_err(|e| format!("读不到 {}：{e}", entry.path().display()))?;
            let dict = HybDictionary::from_bytes(bytes)
                .map_err(|e| format!("{} 不是合法 hyb：{e}", entry.path().display()))?;
            dicts.insert(locale.to_owned(), dict);
        }
        if dicts.is_empty() {
            return Err(format!("{} 里没有 hyph-*.hyb 词典", dir.display()));
        }
        Ok(Self { dicts })
    }

    /// 直接注册一个词典（单元测试用）。
    pub fn insert(&mut self, locale: &str, dict: HybDictionary) {
        self.dicts.insert(locale.to_ascii_lowercase(), dict);
    }

    /// 按元素生效的 `lang` 取断字器（Blink `LayoutLocale::GetHyphenation`）。
    pub fn for_lang(&self, lang: Option<&str>) -> Option<Hyphenator<'_>> {
        let locale = lang.unwrap_or(DEFAULT_LOCALE).replace('_', "-");
        let mapped = map_locale(&locale);
        // 映射结果与输入不同则递归（Blink 委托给映射后 locale 的 LayoutLocale）。
        let key = if mapped != locale.to_ascii_lowercase() {
            map_locale(&mapped)
        } else {
            mapped
        };
        let dict = self.dicts.get(&key)?;
        Some(Hyphenator {
            dict,
            hyphenate_capitalized: !key.starts_with("en"),
            limits: HyphenLimits::default(),
        })
    }

    /// 已登记的 locale 键（升序）。
    pub fn locales(&self) -> impl Iterator<Item = &str> {
        self.dicts.keys().map(String::as_str)
    }
}

/// 绑定到单个词典的断字器。
#[derive(Debug, Clone, Copy)]
pub struct Hyphenator<'a> {
    dict: &'a HybDictionary,
    hyphenate_capitalized: bool,
    limits: HyphenLimits,
}

fn should_skip_leading(c: char) -> bool {
    // Blink：TreatAsSpace，或 UAX #14 行断类 OP / QU。
    matches!(c, ' ' | '\t' | '\n' | '\u{00A0}') || is_line_break_open_or_quote(c)
}

fn is_line_break_open_or_quote(c: char) -> bool {
    use icu_properties::{maps, LineBreak};
    let lb = maps::line_break().get(c);
    lb == LineBreak::OpenPunctuation || lb == LineBreak::Quotation
}

fn should_skip_trailing(c: char) -> bool {
    // Blink：通用类别 Zs / P* / Cc。
    use icu_properties::{maps, GeneralCategory, GeneralCategoryGroup};
    let gc = maps::general_category().get(c);
    gc == GeneralCategory::SpaceSeparator
        || gc == GeneralCategory::Control
        || GeneralCategoryGroup::Punctuation.contains(gc)
}

impl Hyphenator<'_> {
    /// 换用元素样式给出的长度限制（Blink `ComputedStyle::GetHyphenationWithLimits`）。
    #[must_use]
    pub fn with_limits(mut self, limits: HyphenLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Blink `ShouldHyphenateWord`：长度 ≥ 最短词长（UTF-16），英语不断首字母大写的词。
    fn should_hyphenate_word(&self, word: &[u16], first: char) -> bool {
        if word.len() < self.limits.min_word {
            return false;
        }
        if !self.hyphenate_capitalized && first.is_uppercase() {
            return false;
        }
        true
    }

    /// Blink `HyphenationMinikin::HyphenLocations`：返回 `text` 内所有可断点的 **UTF-8 字节偏移**
    /// （升序）。`text` 应为两个断行机会之间的一个「词」（可带前后标点）。
    pub fn hyphen_locations(&self, text: &str) -> Vec<usize> {
        // WordToHyphenate：跳过前导空白 / 开括号 / 引号与尾随空白 / 标点 / 控制符。
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut begin = 0usize;
        while begin < chars.len() && should_skip_leading(chars[begin].1) {
            begin += 1;
        }
        let mut end = chars.len();
        while end > begin && should_skip_trailing(chars[end - 1].1) {
            end -= 1;
        }
        if begin >= end {
            return Vec::new();
        }
        let word_chars = &chars[begin..end];
        let mut utf16: Vec<u16> = Vec::new();
        // UTF-16 码元下标 → UTF-8 字节偏移（相对 text）。
        let mut unit_to_byte: Vec<usize> = Vec::new();
        for &(b, c) in word_chars {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf).iter() {
                utf16.push(*u);
                unit_to_byte.push(b);
            }
        }
        if !self.should_hyphenate_word(&utf16, word_chars[0].1) {
            return Vec::new();
        }
        let result = self.dict.hyphenate(&utf16);
        let mut out: Vec<usize> = Vec::new();
        // Blink：`for i = len - MinSuffixLength(); i >= MinPrefixLength(); --i`。
        let upper = utf16.len().saturating_sub(self.limits.min_suffix);
        for (i, &v) in result.iter().enumerate() {
            if i >= self.limits.min_prefix && i <= upper && v != 0 {
                // 只接受落在字符边界上的断点（代理对中间不可能是断点）。
                if i == 0 || unit_to_byte[i] != unit_to_byte[i - 1] {
                    out.push(unit_to_byte[i]);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{HyphenLimits, HyphenationRegistry, BUILTIN};
    use sha2::{Digest, Sha256};

    /// 内置词典与 `data/hyphenation/README.md` 登记的 Chromium 158.0.8127.88 文件逐字节一致。
    #[test]
    fn builtin_dictionaries_match_chromium_files() {
        let expected = [
            (
                "de-1996",
                "d673805547a0228d2f57a5ad551b8760cfcc521f38c49284ed3976e3515bca49",
            ),
            (
                "en-gb",
                "ae4b78009d18e849d87458677151ee3aad1608ad72ec050dfd2421d22e7d031f",
            ),
            (
                "en-us",
                "03727cd6f4aa71b203c4c74ca6987ac7d87f13037337ac6f4b6996c2a0dc5f8c",
            ),
            (
                "es",
                "137461792537a2e56a6475e81e2b9ad7a2bdabf1f4738fae186dca3022357349",
            ),
            (
                "fr",
                "00bd8b2d398d77575da2bfbbc5ec641aad7f2a87d4a31186ec169e85a27de5b7",
            ),
            (
                "it",
                "f9c027d7fd44b01cd5e1cdf802e20c63560673098af18bea0930ba9af334e0f7",
            ),
            (
                "nl",
                "5ebde398944b461cf940f0520c5a49c0882b6f36f9ac5cda0538c8c8b44fb7ca",
            ),
            (
                "pt",
                "f6fbf1bcb260cc86256fc494f388f7b27d10865fbf8f61517dee25af4d58d6e8",
            ),
        ];
        assert_eq!(BUILTIN.len(), expected.len());
        for ((locale, bytes), (want_locale, want_hash)) in BUILTIN.iter().zip(expected) {
            assert_eq!(*locale, want_locale);
            let hash: String = Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(hash, want_hash, "{locale}");
        }
        let reg = HyphenationRegistry::builtin();
        for (locale, _) in expected {
            assert!(reg.locales().any(|l| l == locale), "{locale} 未能解析");
        }
    }

    /// 俄语词典（LGPL-2.1）只在启用 `hyphenation-lgpl` 时编入。
    #[test]
    fn lgpl_dictionary_is_feature_gated() {
        let reg = HyphenationRegistry::builtin();
        assert_eq!(
            reg.locales().any(|l| l == "ru"),
            cfg!(feature = "hyphenation-lgpl")
        );
    }

    /// 内置词典走与 `--hyphen-data` 相同的查表与 Blink 规则。
    #[test]
    fn builtin_dictionaries_follow_blink_rules() {
        let reg = HyphenationRegistry::builtin();
        let de = reg.for_lang(Some("de-DE")).expect("de 回退到 de-1996");
        let word = "Rechtsschutzversicherungsgesellschaften";
        assert!(de
            .hyphen_locations(word)
            .iter()
            .any(|&i| &word[..i] == "Rechtsschutzversicherungsgesell"));
        let en = reg.for_lang(None).expect("未声明 lang 用 en-us");
        assert!(en.hyphen_locations("Internationalization").is_empty());
        assert!(!en.hyphen_locations("internationalization").is_empty());
        for lang in ["fr", "es", "it", "nl", "pt-BR", "en-GB"] {
            assert!(reg.for_lang(Some(lang)).is_some(), "{lang}");
        }
    }

    /// 没有表项的地区子标签截断到语言（Blink `MapLocale` 返回截断后的标签）。
    #[test]
    fn region_subtags_fall_back_to_language() {
        assert_eq!(super::map_locale("pt-BR"), "pt");
        assert_eq!(super::map_locale("fr-CA"), "fr");
        assert_eq!(super::map_locale("es-419"), "es");
        assert_eq!(super::map_locale("ru-RU"), "ru");
        assert_eq!(super::map_locale("de-AT"), "de-1996");
        assert_eq!(super::map_locale("en"), "en-us");
        assert_eq!(super::map_locale("en-AU"), "en-gb");
        assert_eq!(super::map_locale("en-PR"), "en-us");
        assert_eq!(super::map_locale("nl"), "nl");
        let reg = HyphenationRegistry::builtin();
        for lang in ["pt-BR", "fr-CA", "es-MX", "nl-BE", "it-CH"] {
            assert!(reg.for_lang(Some(lang)).is_some(), "{lang}");
        }
    }

    /// `hyphenate-limit-chars` → Blink `Hyphenation::SetLimits`。
    #[test]
    fn limits_follow_blink_set_limits() {
        let l = |w, b, a| {
            let x = HyphenLimits::from_css(w, b, a);
            (x.min_word, x.min_prefix, x.min_suffix)
        };
        // auto
        assert_eq!(l(0, 0, 0), (5, 2, 2));
        // 只给词长
        assert_eq!(l(8, 0, 0), (8, 2, 2));
        // 给前缀不给后缀：后缀与前缀相同；词长不小于两者之和
        assert_eq!(l(0, 4, 0), (8, 4, 4));
        // 只给后缀：前缀取默认 2
        assert_eq!(l(0, 0, 3), (5, 2, 3));
        assert_eq!(l(3, 1, 1), (3, 1, 1));
        assert_eq!(l(2, 3, 4), (7, 3, 4));
    }

    /// 限制改变可断范围：前后各至少 n 个码元。
    #[test]
    fn limits_narrow_hyphen_locations() {
        let reg = HyphenationRegistry::builtin();
        let word = "internationalization";
        let en = reg.for_lang(Some("en-US")).expect("en-us");
        let all = en.hyphen_locations(word);
        let strict = en
            .with_limits(HyphenLimits::from_css(0, 6, 6))
            .hyphen_locations(word);
        assert!(strict.len() < all.len(), "{all:?} {strict:?}");
        assert!(strict.iter().all(|&i| i >= 6 && word.len() - i >= 6));
        assert!(en
            .with_limits(HyphenLimits::from_css(21, 0, 0))
            .hyphen_locations(word)
            .is_empty());
    }
}
