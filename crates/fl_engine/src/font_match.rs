//! CSS Fonts 4 §5.2 字体样式匹配与合成，对齐 Blink 的三段实现：
//!
//! 1. `FontFaceCache::FontSelectionQueryResult::GetOrCreate` + `FontSelectionAlgorithm`：
//!    同一族内按 `@font-face` 的 `font-stretch` / `font-style` / `font-weight` 描述符范围
//!    分组（`CSSSegmentedFontFace`），先比宽度、再比倾斜、最后比字重，选出一组；
//! 2. `CSSSegmentedFontFace::GetFontData`：按整组的能力决定是否请求合成粗体、合成斜体；
//! 3. `FontCustomPlatformData::GetFontPlatformData`：对组内每个文件按请求和描述符算出
//!    可变字体轴坐标（`wght`、`wdth`、`ital`、`slnt` 自动映射，随后追加
//!    `font-variation-settings`，最后是 `font-optical-sizing` 的 `opsz`），并按轴范围与
//!    文件自身的粗斜体属性收窄合成决定。
//!
//! 样式计算结束后由 [`bind_styles`] 把每个样式的 `font-family` 栈改写为“已匹配实例族”：
//! 组内文件被复制成带 [`FontInstance`] 的 [`LoadedFont`]，按新的族键登记到注册表。
//! 整形、度量、显示列表与两个绘制端都通过族键查到同一个实例，因此不需要在每个调用点
//! 传递匹配请求。实例与旧行为（只按 `font_weight` 设 `wght`）等价时保留原族名，
//! 不改变既有输出。

use std::collections::BTreeMap;
use std::sync::Arc;

use rustybuzz::ttf_parser;

use super::{normalize_family, FontRegistry, LoadedFont, RegisteredFace};

/// Blink `FontSelectionValue`：16 位有符号定点数，两位小数（最小精度 0.25）。
/// 这里以四分之一为单位存成整数；算术不回绕，比较与 Blink 一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FontSelectionValue(i32);

impl FontSelectionValue {
    /// 对齐 `FontSelectionValue(float)`：乘 4 后向零截断并钳到 int16。NaN 视为 0。
    pub fn new(x: f64) -> Self {
        if x.is_nan() {
            return Self(0);
        }
        Self(
            (x * 4.)
                .trunc()
                .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i32,
        )
    }

    const fn int(x: i32) -> Self {
        Self(x * 4)
    }

    /// 对齐 `operator float()`。
    pub fn to_f32(self) -> f32 {
        self.0 as f32 / 4.
    }

    fn raw(self) -> i32 {
        self.0
    }
}

const NORMAL_WEIGHT: FontSelectionValue = FontSelectionValue::int(400);
/// `kBoldThreshold`：请求字重达到 600 才考虑合成粗体。
const BOLD_THRESHOLD: FontSelectionValue = FontSelectionValue::int(600);
const LOWER_WEIGHT_SEARCH: FontSelectionValue = FontSelectionValue::int(400);
const UPPER_WEIGHT_SEARCH: FontSelectionValue = FontSelectionValue::int(500);
const NORMAL_WIDTH: FontSelectionValue = FontSelectionValue::int(100);
const NORMAL_SLOPE: FontSelectionValue = FontSelectionValue::int(0);
/// `kItalicSlopeValue` 与 `kItalicThreshold` 都是 14（`oblique` 的默认角度）。
const ITALIC_SLOPE: FontSelectionValue = FontSelectionValue::int(14);

/// `font-stretch` 关键字对应的百分数（CSS Fonts 4 §2.3）。
fn stretch_keyword(word: &str) -> Option<f32> {
    Some(match word {
        "ultra-condensed" => 50.,
        "extra-condensed" => 62.5,
        "condensed" => 75.,
        "semi-condensed" => 87.5,
        "normal" => 100.,
        "semi-expanded" => 112.5,
        "expanded" => 125.,
        "extra-expanded" => 150.,
        "ultra-expanded" => 200.,
        _ => return None,
    })
}

/// Blink `FontSelectionRange`。`auto` 对应 `kSetFromAuto`：未声明或写 `auto` 的描述符，
/// 可变字体会改用字体自身的轴范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontSelectionRange {
    pub min: FontSelectionValue,
    pub max: FontSelectionValue,
    pub auto: bool,
}

impl FontSelectionRange {
    fn normal(value: FontSelectionValue) -> Self {
        Self {
            min: value,
            max: value,
            auto: true,
        }
    }

    fn explicit(a: FontSelectionValue, b: FontSelectionValue) -> Self {
        Self {
            min: a.min(b),
            max: a.max(b),
            auto: false,
        }
    }

    fn is_valid(&self) -> bool {
        self.min <= self.max
    }

    fn includes(&self, value: FontSelectionValue) -> bool {
        value >= self.min && value <= self.max
    }

    /// `ClampToRange`（`std::clamp`）。
    fn clamp(&self, value: FontSelectionValue) -> FontSelectionValue {
        value.max(self.min).min(self.max)
    }

    /// `Expand`：并入另一范围。
    fn expand(&mut self, other: &Self) {
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    fn same_bounds(&self, other: &Self) -> bool {
        self.min == other.min && self.max == other.max
    }
}

/// Blink `FontSelectionCapabilities`：一个 `@font-face` 声明的宽度、倾斜、字重范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontCapabilities {
    pub width: FontSelectionRange,
    pub slope: FontSelectionRange,
    pub weight: FontSelectionRange,
}

impl Default for FontCapabilities {
    /// 三个描述符都未声明：`FontFace::GetFontSelectionCapabilities` 的 normal 能力，
    /// 范围类型保持默认的 `kSetFromAuto`。
    fn default() -> Self {
        Self {
            width: FontSelectionRange::normal(NORMAL_WIDTH),
            slope: FontSelectionRange::normal(NORMAL_SLOPE),
            weight: FontSelectionRange::normal(NORMAL_WEIGHT),
        }
    }
}

impl FontCapabilities {
    /// 由 `@font-face` 的 `font-weight`、`font-stretch`、`font-style` 描述符构造。
    /// 无法解析的描述符按未声明处理（CSS 解析器丢弃整条声明）。
    pub fn from_descriptors(
        weight: Option<&str>,
        stretch: Option<&str>,
        style: Option<&str>,
    ) -> Self {
        let mut caps = Self::default();
        if let Some(range) = weight.and_then(parse_weight_descriptor) {
            caps.weight = range;
        }
        if let Some(range) = stretch.and_then(parse_stretch_descriptor) {
            caps.width = range;
        }
        if let Some(range) = style.and_then(parse_style_descriptor) {
            caps.slope = range;
        }
        caps
    }

    fn same_bounds(&self, other: &Self) -> bool {
        self.width.same_bounds(&other.width)
            && self.slope.same_bounds(&other.slope)
            && self.weight.same_bounds(&other.weight)
    }
}

/// 把描述符值拆成一到两个空白分隔的记号。
fn one_or_two(value: &str) -> Option<Vec<String>> {
    let lower = value.trim().to_ascii_lowercase();
    let words: Vec<String> = lower.split_ascii_whitespace().map(str::to_owned).collect();
    (1..=2).contains(&words.len()).then_some(words)
}

fn parse_weight_descriptor(value: &str) -> Option<FontSelectionRange> {
    let words = one_or_two(value)?;
    if words.len() == 1 && words[0] == "auto" {
        return Some(FontSelectionRange::normal(NORMAL_WEIGHT));
    }
    let numbers = words
        .iter()
        .map(|w| match w.as_str() {
            "normal" => Some(400.),
            "bold" => Some(700.),
            n => n.parse::<f64>().ok().filter(|v| (1.0..=1000.0).contains(v)),
        })
        .collect::<Option<Vec<f64>>>()?;
    let a = FontSelectionValue::new(numbers[0]);
    let b = FontSelectionValue::new(*numbers.last()?);
    Some(FontSelectionRange::explicit(a, b))
}

fn parse_percentage(word: &str) -> Option<f64> {
    word.strip_suffix('%')?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.)
}

fn parse_stretch_descriptor(value: &str) -> Option<FontSelectionRange> {
    let words = one_or_two(value)?;
    if words.len() == 1 && words[0] == "auto" {
        return Some(FontSelectionRange::normal(NORMAL_WIDTH));
    }
    let numbers = words
        .iter()
        .map(|w| {
            stretch_keyword(w)
                .map(f64::from)
                .or_else(|| parse_percentage(w))
        })
        .collect::<Option<Vec<f64>>>()?;
    let a = FontSelectionValue::new(numbers[0]);
    let b = FontSelectionValue::new(*numbers.last()?);
    Some(FontSelectionRange::explicit(a, b))
}

/// CSS `<angle>` 换算为度。`0` 可省略单位。
fn parse_angle(word: &str) -> Option<f64> {
    if word == "0" {
        return Some(0.);
    }
    let (number, factor) = [
        ("deg", 1.),
        ("grad", 0.9),
        ("rad", 180. / std::f64::consts::PI),
        ("turn", 360.),
    ]
    .into_iter()
    .find_map(|(unit, k)| word.strip_suffix(unit).map(|v| (v, k)))?;
    let degrees = number.parse::<f64>().ok()? * factor;
    degrees.is_finite().then_some(degrees)
}

/// `oblique` 角度必须在 [-90deg, 90deg] 内。
fn parse_oblique_angle(word: &str) -> Option<f64> {
    parse_angle(word).filter(|d| (-90.0..=90.0).contains(d))
}

fn parse_style_descriptor(value: &str) -> Option<FontSelectionRange> {
    let lower = value.trim().to_ascii_lowercase();
    let words: Vec<&str> = lower.split_ascii_whitespace().collect();
    Some(match words.as_slice() {
        ["auto"] => FontSelectionRange::normal(NORMAL_SLOPE),
        ["normal"] => FontSelectionRange::explicit(NORMAL_SLOPE, NORMAL_SLOPE),
        ["italic"] | ["oblique"] => FontSelectionRange::explicit(ITALIC_SLOPE, ITALIC_SLOPE),
        ["oblique", a] => {
            let a = FontSelectionValue::new(parse_oblique_angle(a)?);
            FontSelectionRange::explicit(a, a)
        }
        ["oblique", a, b] => FontSelectionRange::explicit(
            FontSelectionValue::new(parse_oblique_angle(a)?),
            FontSelectionValue::new(parse_oblique_angle(b)?),
        ),
        _ => return None,
    })
}

/// Blink `FontSelectionRequest`：元素请求的字重、宽度、倾斜角。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontSelectionRequest {
    pub weight: FontSelectionValue,
    pub width: FontSelectionValue,
    pub slope: FontSelectionValue,
}

/// Blink `FontSelectionAlgorithm`：距离以四分之一为单位。
struct FontSelectionAlgorithm {
    request: FontSelectionRequest,
    bounds: FontCapabilities,
}

impl FontSelectionAlgorithm {
    fn stretch_distance(&self, caps: &FontCapabilities) -> i32 {
        let width = caps.width;
        let r = self.request.width;
        if width.includes(r) {
            return 0;
        }
        if r > NORMAL_WIDTH {
            if width.min > r {
                return width.min.raw() - r.raw();
            }
            let threshold = r.max(self.bounds.width.max);
            return threshold.raw() - width.max.raw();
        }
        if width.max < r {
            return r.raw() - width.max.raw();
        }
        let threshold = r.min(self.bounds.width.min);
        width.min.raw() - threshold.raw()
    }

    fn style_distance(&self, caps: &FontCapabilities) -> i32 {
        let slope = caps.slope;
        let r = self.request.slope;
        let zero = FontSelectionValue::default();
        if slope.includes(r) {
            return 0;
        }
        if r >= ITALIC_SLOPE {
            if slope.min > r {
                return slope.min.raw() - r.raw();
            }
            let threshold = r.max(self.bounds.slope.max);
            return threshold.raw() - slope.max.raw();
        }
        if r >= zero {
            if slope.max >= zero && slope.max < r {
                return r.raw() - slope.max.raw();
            }
            if slope.min > r {
                // Blink 原样返回 slope.minimum 作为距离。
                return slope.min.raw();
            }
            let threshold = r.max(self.bounds.slope.max);
            return threshold.raw() - slope.max.raw();
        }
        if r.raw() > -ITALIC_SLOPE.raw() {
            if slope.min > r && slope.min <= zero {
                return slope.min.raw() - r.raw();
            }
            if slope.max < r {
                return -slope.max.raw();
            }
            let threshold = r.min(self.bounds.slope.min);
            return slope.min.raw() - threshold.raw();
        }
        if slope.max < r {
            return r.raw() - slope.max.raw();
        }
        let threshold = r.min(self.bounds.slope.min);
        slope.min.raw() - threshold.raw()
    }

    fn weight_distance(&self, caps: &FontCapabilities) -> i32 {
        let weight = caps.weight;
        let r = self.request.weight;
        if weight.includes(r) {
            return 0;
        }
        if r >= LOWER_WEIGHT_SEARCH && r <= UPPER_WEIGHT_SEARCH {
            if weight.min > r && weight.min <= UPPER_WEIGHT_SEARCH {
                return weight.min.raw() - r.raw();
            }
            if weight.max < r {
                return UPPER_WEIGHT_SEARCH.raw() - weight.max.raw();
            }
            let threshold = r.min(self.bounds.weight.min);
            return weight.min.raw() - threshold.raw();
        }
        if r < LOWER_WEIGHT_SEARCH {
            if weight.max < r {
                return r.raw() - weight.max.raw();
            }
            let threshold = r.min(self.bounds.weight.min);
            return weight.min.raw() - threshold.raw();
        }
        if weight.min > r {
            return weight.min.raw() - r.raw();
        }
        let threshold = r.max(self.bounds.weight.max);
        threshold.raw() - weight.max.raw()
    }

    /// `IsBetterMatchForRequest`：宽度、倾斜、字重依次比较，严格更近才算更好。
    fn is_better(&self, first: &FontCapabilities, second: &FontCapabilities) -> bool {
        let (a, b) = (self.stretch_distance(first), self.stretch_distance(second));
        if a != b {
            return a < b;
        }
        let (a, b) = (self.style_distance(first), self.style_distance(second));
        if a != b {
            return a < b;
        }
        self.weight_distance(first) < self.weight_distance(second)
    }
}

/// 在能力分组中选出最佳一组（下标）。并列时保留先声明的组。
pub fn select_group(request: FontSelectionRequest, groups: &[FontCapabilities]) -> Option<usize> {
    let mut bounds = *groups.first()?;
    for caps in &groups[1..] {
        bounds.width.expand(&caps.width);
        bounds.slope.expand(&caps.slope);
        bounds.weight.expand(&caps.weight);
    }
    let algorithm = FontSelectionAlgorithm { request, bounds };
    let mut best = 0;
    for (i, caps) in groups.iter().enumerate().skip(1) {
        if algorithm.is_better(caps, &groups[best]) {
            best = i;
        }
    }
    Some(best)
}

/// Skia `SkScalerContext` 伪粗体：描边宽度 = 字号 × 按字号在 {9, 36} 间线性插值的
/// {1/24, 1/32}（`kStdFakeBoldInterpKeys` / `kStdFakeBoldInterpValues`）。描边与填充
/// 一起绘制，前进量不变。返回值是相对字号的比例，字体单位下的描边宽度为 `upem × 比例`。
pub fn fake_bold_scale(font_size: f32) -> f32 {
    const KEYS: [f32; 2] = [9., 36.];
    const VALUES: [f32; 2] = [1. / 24., 1. / 32.];
    if font_size <= KEYS[0] {
        return VALUES[0];
    }
    if font_size >= KEYS[1] {
        return VALUES[1];
    }
    let fract = (font_size - KEYS[0]) / (KEYS[1] - KEYS[0]);
    VALUES[0] + (VALUES[1] - VALUES[0]) * fract
}

/// Skia 合成斜体的切变量（`setSkewX(-1/4)`），与请求的倾斜角无关。
pub const SYNTHETIC_ITALIC_SKEW: f64 = 0.25;

/// 一个已匹配的字体实例：按顺序设置的变体轴坐标与合成标记。
#[derive(Debug, Clone, PartialEq)]
pub struct FontInstance {
    /// 依次写入的 (轴标签, 设计坐标)。同一轴后写覆盖先写（与 Skia `makeClone` 去重一致）。
    pub variations: Vec<([u8; 4], f32)>,
    pub synthetic_bold: bool,
    pub synthetic_italic: bool,
}

/// 按 OpenType `fvar` / FreeType / HarfBuzz / Skrifa 口径四舍五入 F2Dot14 后设置变体轴。
///
/// `ttf-parser` 0.25 的 `NormalizedCoordinate::from(f32)` 向零截断 `(n * 16384.0) as i16`，
/// 例如 `NotoSerif` 的 `wdth=75`（`n = -2/3`）会截成 `-10922` 而非 `-10923`，使 `avar`
/// 与 `HVAR` 偏移 1 档。补足半档偏移让 `ttf-parser` 落到正确的四舍五入 F2Dot14 坐标。
/// 对齐 HarfBuzz / Skia 的 `fvar` 归一化坐标 F2Dot14 四舍五入，补偿 `ttf-parser` 0.25 截断。
fn compensate_fvar_truncation(min: f32, def: f32, max: f32, value: f32) -> f32 {
    let v = value.clamp(min, max);
    if v == def {
        return v;
    }
    let (norm, span) = if v < def {
        let s = def - min;
        if s <= 0.0 {
            return v;
        }
        ((v - def) / s, s)
    } else {
        let s = max - def;
        if s <= 0.0 {
            return v;
        }
        ((v - def) / s, s)
    };
    let norm = norm.clamp(-1.0, 1.0);
    let target = libm::roundf(norm * 16384.0) as i16;
    let truncated = (norm * 16384.0) as i16;
    if target == truncated {
        return v;
    }
    if target <= -16384 {
        min
    } else if target >= 16384 {
        max
    } else if target < 0 {
        let n_adj = ((f32::from(target) - 0.5) / 16384.0).clamp(-1.0, 0.0);
        (def + n_adj * span).clamp(min, def)
    } else {
        let n_adj = ((f32::from(target) + 0.5) / 16384.0).clamp(0.0, 1.0);
        (def + n_adj * span).clamp(def, max)
    }
}

pub(crate) fn set_rounded_variation_ttf(
    face: &mut ttf_parser::Face<'_>,
    tag: ttf_parser::Tag,
    value: f32,
) {
    let adjusted = face
        .variation_axes()
        .into_iter()
        .find(|a| a.tag == tag)
        .map_or(value, |a| {
            compensate_fvar_truncation(a.min_value, a.def_value, a.max_value, value)
        });
    let _ = face.set_variation(tag, adjusted);
}

pub(crate) fn set_rounded_variation(
    face: &mut rustybuzz::Face<'_>,
    tag: ttf_parser::Tag,
    value: f32,
) {
    let adjusted = face
        .variation_axes()
        .into_iter()
        .find(|a| a.tag == tag)
        .map_or(value, |a| {
            compensate_fvar_truncation(a.min_value, a.def_value, a.max_value, value)
        });
    let _ = face.set_variation(tag, adjusted);
}

impl FontInstance {
    /// 把坐标写进整形用的字体。每个轴只写最后一次出现的值，轴范围外的值由
    /// `ttf_parser` 归一化时钳制（与 Skia 一致）。
    pub fn apply(&self, face: &mut rustybuzz::Face<'_>) {
        if !face.is_variable() {
            return;
        }
        for (i, (tag, value)) in self.variations.iter().enumerate() {
            if self.variations[i + 1..].iter().any(|(t, _)| t == tag) {
                continue;
            }
            set_rounded_variation(face, ttf_parser::Tag::from_bytes(tag), *value);
        }
    }

    /// 把坐标写进轻量 `ttf_parser::Face`（用于查询字形包围盒，避免解析 GSUB/GPOS 表）。
    pub(crate) fn apply_ttf(&self, face: &mut ttf_parser::Face<'_>) {
        if !face.is_variable() {
            return;
        }
        for (i, (tag, value)) in self.variations.iter().enumerate() {
            if self.variations[i + 1..].iter().any(|(t, _)| t == tag) {
                continue;
            }
            set_rounded_variation_ttf(face, ttf_parser::Tag::from_bytes(tag), *value);
        }
    }

    /// 写入帧协议时按轴去重（保留最后一次）并保持首次出现的顺序。
    pub fn resolved_variations(&self) -> Vec<([u8; 4], f32)> {
        let mut out: Vec<([u8; 4], f32)> = Vec::new();
        for (tag, value) in &self.variations {
            if let Some(slot) = out.iter_mut().find(|(t, _)| t == tag) {
                slot.1 = *value;
            } else {
                out.push((*tag, *value));
            }
        }
        out
    }
}

/// 计算样式里与字体匹配相关、但旧字段表达不了的部分。
#[derive(Debug, Clone, PartialEq)]
pub struct FontMatchStyle {
    /// `font-weight` 计算值。旧字段 `font_weight` 会被 `'wght'` 覆盖，匹配必须用这里的值。
    pub weight: f32,
    /// `font-stretch` 百分数。
    pub width: f32,
    /// `font-style` 的倾斜角（度）：normal 为 0，italic / oblique 为 14。
    pub slope: f32,
    /// 是否写的是 `italic` 关键字（只有它会把 `ital` 轴设为 1）。
    pub italic_keyword: bool,
    /// `font-synthesis-weight: auto`。
    pub synthesize_weight: bool,
    /// `font-optical-sizing: auto`。
    pub optical_sizing: bool,
    /// `font-variation-settings` 的完整列表，按声明顺序。
    pub variations: Vec<([u8; 4], f32)>,
    /// 已由 [`bind_styles`] 把族栈换成实例族。
    pub bound: bool,
}

impl Default for FontMatchStyle {
    fn default() -> Self {
        Self {
            weight: 400.,
            width: 100.,
            slope: 0.,
            italic_keyword: false,
            synthesize_weight: true,
            optical_sizing: true,
            variations: Vec::new(),
            bound: false,
        }
    }
}

/// `font-weight` 计算值（CSS Fonts 4 §2.2，`bolder` / `lighter` 按 Blink
/// `FontDescription::BolderWeight` / `LighterWeight` 的相对字重表）。
pub fn computed_weight(value: &str, parent: f32) -> Option<f32> {
    let lower = value.trim().to_ascii_lowercase();
    Some(match lower.as_str() {
        "inherit" | "unset" => parent,
        "initial" | "normal" => 400.,
        "bold" => 700.,
        "bolder" => {
            if parent < 350. {
                400.
            } else if parent < 550. {
                700.
            } else if parent < 900. {
                900.
            } else {
                parent
            }
        }
        "lighter" => {
            if parent < 100. {
                parent
            } else if parent < 550. {
                100.
            } else if parent < 750. {
                400.
            } else {
                700.
            }
        }
        n => {
            let v = n.parse::<f32>().ok()?;
            if !(1.0..=1000.0).contains(&v) {
                return None;
            }
            v
        }
    })
}

/// `font-stretch` 属性值：关键字或非负百分数。
fn parse_stretch(value: &str) -> Option<f32> {
    stretch_keyword(value).or_else(|| parse_percentage(value).map(|v| v as f32))
}

/// `font-style` 属性值 → (倾斜角, 是否 italic 关键字)。
fn parse_font_style(value: &str) -> Option<(f32, bool)> {
    let words: Vec<&str> = value.split_ascii_whitespace().collect();
    Some(match words.as_slice() {
        ["normal"] => (0., false),
        ["italic"] => (14., true),
        ["oblique"] => (14., false),
        ["oblique", angle] => (parse_oblique_angle(angle)? as f32, false),
        _ => return None,
    })
}

/// `font-variation-settings`：`normal` 或逗号分隔的 `<string> <number>`。
/// 标签必须是四个可打印 ASCII 字符（区分大小写）。
pub fn parse_variation_settings(value: &str) -> Option<Vec<([u8; 4], f32)>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        let quote = part.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let rest = &part[1..];
        let end = rest.find(quote)?;
        let tag = &rest.as_bytes()[..end];
        let number = rest[end + 1..].trim();
        if tag.len() != 4 || !tag.iter().all(|c| (0x20..=0x7e).contains(c)) || number.is_empty() {
            return None;
        }
        let v = number.parse::<f32>().ok().filter(|v| v.is_finite())?;
        out.push(([tag[0], tag[1], tag[2], tag[3]], v));
    }
    Some(out)
}

/// 处理只影响字体匹配的声明。返回 `true` 表示属性完全由本模块负责；
/// `font-style`、`font-synthesis`、`font-variation-settings` 更新本模块的字段后返回
/// `false`，由原有分支继续维护旧字段。
pub fn apply_declaration(
    style: &mut FontMatchStyle,
    parent: &FontMatchStyle,
    key: &str,
    value: &str,
) -> bool {
    if !key.starts_with("font-") {
        return false;
    }
    let lower = value.trim().to_ascii_lowercase();
    let inherit = matches!(lower.as_str(), "inherit" | "unset");
    let initial = lower == "initial";
    match key {
        "font-stretch" => {
            if inherit {
                style.width = parent.width;
            } else if initial {
                style.width = 100.;
            } else if let Some(width) = parse_stretch(&lower) {
                style.width = width;
            }
            true
        }
        "font-optical-sizing" => {
            match lower.as_str() {
                "auto" | "initial" => style.optical_sizing = true,
                "none" => style.optical_sizing = false,
                "inherit" | "unset" => style.optical_sizing = parent.optical_sizing,
                _ => {}
            }
            true
        }
        "font-synthesis-weight" => {
            match lower.as_str() {
                "auto" | "initial" => style.synthesize_weight = true,
                "none" => style.synthesize_weight = false,
                "inherit" | "unset" => style.synthesize_weight = parent.synthesize_weight,
                _ => {}
            }
            true
        }
        "font-style" => {
            if inherit {
                style.slope = parent.slope;
                style.italic_keyword = parent.italic_keyword;
            } else if initial {
                style.slope = 0.;
                style.italic_keyword = false;
            } else if let Some((slope, italic)) = parse_font_style(&lower) {
                style.slope = slope;
                style.italic_keyword = italic;
            }
            false
        }
        "font-synthesis" => {
            let words: Vec<&str> = lower.split_ascii_whitespace().collect();
            match words.as_slice() {
                ["none"] => style.synthesize_weight = false,
                ["inherit" | "unset"] => style.synthesize_weight = parent.synthesize_weight,
                ["initial"] => style.synthesize_weight = true,
                keys if !keys.is_empty()
                    && keys.iter().enumerate().all(|(i, k)| {
                        matches!(*k, "style" | "weight" | "small-caps" | "position")
                            && !keys[..i].contains(k)
                    }) =>
                {
                    style.synthesize_weight = keys.contains(&"weight");
                }
                _ => {}
            }
            false
        }
        "font-variation-settings" => {
            if inherit {
                style.variations = parent.variations.clone();
            } else if initial {
                style.variations.clear();
            } else if let Some(list) = parse_variation_settings(value) {
                style.variations = list;
            }
            false
        }
        _ => false,
    }
}

/// `@supports` 对本模块负责的字体属性的判定；其它属性返回 `None`。
pub fn supports(name: &str, value: &str) -> Option<bool> {
    Some(match name {
        "font-weight" => computed_weight(value, 400.).is_some(),
        "font-stretch" => parse_stretch(value).is_some(),
        "font-style" => parse_font_style(value).is_some(),
        "font-optical-sizing" | "font-synthesis-weight" => matches!(value, "auto" | "none"),
        "font-variation-settings" => parse_variation_settings(value).is_some(),
        _ => return None,
    })
}

/// 一次匹配的完整输入。
#[derive(Debug, Clone, PartialEq)]
pub struct FontQuery {
    pub request: FontSelectionRequest,
    pub italic_keyword: bool,
    /// `font-synthesis-weight` / `font-synthesis-style` 是否允许。
    pub synthesize_weight: bool,
    pub synthesize_style: bool,
    pub optical_sizing: bool,
    /// `opsz` 自动值：Blink `AdjustedSpecifiedSize`（CSS px）。
    pub font_size: f32,
    pub variations: Vec<([u8; 4], f32)>,
    /// 旧行为写入 `wght` 的字重，用于判断实例是否与旧输出等价。
    pub legacy_weight: u16,
}

impl FontQuery {
    pub fn from_style(style: &crate::style::ComputedStyle) -> Self {
        let m = &style.font_match;
        Self {
            request: FontSelectionRequest {
                weight: FontSelectionValue::new(f64::from(m.weight)),
                width: FontSelectionValue::new(f64::from(m.width)),
                slope: FontSelectionValue::new(f64::from(m.slope)),
            },
            italic_keyword: m.italic_keyword,
            synthesize_weight: m.synthesize_weight,
            synthesize_style: style.synthesize_style,
            optical_sizing: m.optical_sizing,
            font_size: style.font_size as f32,
            variations: m.variations.clone(),
            legacy_weight: style.font_weight,
        }
    }
}

/// 字体文件的变体轴（`fvar`）。
fn axis(face: &ttf_parser::Face<'_>, tag: &[u8; 4]) -> Option<ttf_parser::VariationAxis> {
    let tag = ttf_parser::Tag::from_bytes(tag);
    face.variation_axes().into_iter().find(|a| a.tag == tag)
}

fn axis_range(axis: &ttf_parser::VariationAxis) -> FontSelectionRange {
    FontSelectionRange {
        min: FontSelectionValue::new(f64::from(axis.min_value)),
        max: FontSelectionValue::new(f64::from(axis.max_value)),
        auto: true,
    }
}

/// 解析 `font-optical-sizing: auto` 在 `opsz` 轴上的目标坐标。
///
/// 在 `Exact` 度量后端下直接使用精确字号（不经 `1/100 px` 截断），并钳制在字体 `opsz` 轴的
/// `[min, max]` 区间内；字号无效（NaN 或非正）时回退至轴默认值。
fn resolve_optical_size(font_size: f32, min: f32, def: f32, max: f32) -> f32 {
    if !min.is_finite() || !max.is_finite() || min > max {
        return def;
    }
    if font_size.is_nan() || font_size <= 0.0 {
        return def.clamp(min, max);
    }
    font_size.clamp(min, max)
}

/// `FontCustomPlatformData::GetFontPlatformData`：单个文件在给定请求下的实例。
/// `bold` / `italic` 是 `CSSSegmentedFontFace` 按整组能力给出的合成请求。
pub fn instance_for(
    data: &[u8],
    face_index: u32,
    caps: &FontCapabilities,
    query: &FontQuery,
    bold: bool,
    italic: bool,
) -> FontInstance {
    let Ok(face) = ttf_parser::Face::parse(data, face_index) else {
        return FontInstance {
            variations: Vec::new(),
            synthetic_bold: bold,
            synthetic_italic: italic,
        };
    };
    let request = query.request;
    let mut synthetic_bold = bold;
    let mut synthetic_italic = italic;
    let mut variations = Vec::new();
    if face.is_variable() {
        let mut weight = caps.weight.clamp(request.weight);
        if caps.weight.auto {
            if let Some(range) = axis(&face, b"wght").map(|a| axis_range(&a)) {
                if range.is_valid() {
                    weight = range.clamp(request.weight);
                    let has_bold_variations = range.max > NORMAL_WEIGHT;
                    synthetic_bold =
                        bold && !has_bold_variations && request.weight >= BOLD_THRESHOLD;
                }
            }
        }
        let mut width = caps.width.clamp(request.width);
        if caps.width.auto {
            if let Some(range) = axis(&face, b"wdth").map(|a| axis_range(&a)) {
                if range.is_valid() {
                    width = range.clamp(request.width);
                }
            }
        }
        // `ital` 轴：只有 italic 关键字把它设为 1，其余 font-style 设为 0（不用它满足 oblique）。
        let ital = axis(&face, b"ital");
        let use_ital =
            query.italic_keyword && ital.is_some_and(|a| a.min_value <= 1. && a.max_value >= 1.);
        if ital.is_some() {
            variations.push((*b"ital", if use_ital { 1. } else { 0. }));
        }
        // CSS 与 OpenType 的倾斜方向相反：CSS 正角顺时针，`slnt` 正值逆时针。
        let mut slant = -caps.slope.clamp(request.slope).to_f32();
        let slnt = axis(&face, b"slnt");
        if let (true, Some(a)) = (use_ital, slnt) {
            slant = a.def_value;
        } else if let (true, Some(a)) = (caps.slope.auto, slnt) {
            let range = axis_range(&a);
            if range.is_valid() {
                let negated = FontSelectionValue(-request.slope.raw());
                slant = range.clamp(negated).to_f32();
                let has_right_slanted_variations = range.min < NORMAL_SLOPE;
                synthetic_italic =
                    italic && !has_right_slanted_variations && request.slope >= ITALIC_SLOPE;
            }
        }
        if use_ital {
            synthetic_italic = false;
        }
        variations.push((*b"wght", weight.to_f32()));
        variations.push((*b"wdth", width.to_f32()));
        variations.push((*b"slnt", slant));
        let explicit_opsz = query.variations.iter().any(|(tag, _)| tag == b"opsz");
        variations.extend(query.variations.iter().copied());
        if !explicit_opsz {
            if let Some(a) = axis(&face, b"opsz") {
                let opsz = if query.optical_sizing {
                    resolve_optical_size(query.font_size, a.min_value, a.def_value, a.max_value)
                } else {
                    a.def_value
                };
                variations.push((*b"opsz", opsz));
            }
        }
    }
    // 文件本身已是粗体 / 斜体（OS/2 usWeightClass ≥ 600、fsSelection 斜体或倾斜位）时，
    // Skia `isBold()` / `isItalic()` 为真，不再合成。
    let file_bold = face.weight().to_number() >= 600;
    let file_italic = face.is_italic() || face.is_oblique();
    FontInstance {
        variations,
        synthetic_bold: synthetic_bold && !file_bold,
        synthetic_italic: synthetic_italic && !file_italic,
    }
}

/// 实例与旧行为（`rustybuzz_face(legacy_weight)`）是否产生相同的归一化坐标且不合成。
fn equivalent_to_legacy(font: &LoadedFont, instance: &FontInstance, legacy_weight: u16) -> bool {
    if instance.synthetic_bold || instance.synthetic_italic {
        return false;
    }
    let Ok(mut a) = ttf_parser::Face::parse(&font.data, font.face_index) else {
        return true;
    };
    if !a.is_variable() {
        return true;
    }
    let Ok(mut b) = ttf_parser::Face::parse(&font.data, font.face_index) else {
        return true;
    };
    set_rounded_variation_ttf(
        &mut a,
        ttf_parser::Tag::from_bytes(b"wght"),
        f32::from(legacy_weight),
    );
    instance.apply_ttf(&mut b);
    a.variation_coordinates() == b.variation_coordinates()
}

/// [`FontQuery`] 的可哈希整数键（避免每次 `bind_family` 走 `format!("{query:?}")` 堆分配）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontQueryKey {
    request: FontSelectionRequest,
    italic_keyword: bool,
    synthesize_weight: bool,
    synthesize_style: bool,
    optical_sizing: bool,
    font_size_bits: u32,
    variations: Vec<([u8; 4], u32)>,
    legacy_weight: u16,
}

impl FontQueryKey {
    fn from_query(q: &FontQuery) -> Self {
        Self {
            request: q.request,
            italic_keyword: q.italic_keyword,
            synthesize_weight: q.synthesize_weight,
            synthesize_style: q.synthesize_style,
            optical_sizing: q.optical_sizing,
            font_size_bits: q.font_size.to_bits(),
            variations: q
                .variations
                .iter()
                .map(|&(t, v)| (t, v.to_bits()))
                .collect(),
            legacy_weight: q.legacy_weight,
        }
    }
}

/// 字体匹配的结果缓存，挂在 [`FontRegistry`] 上，跨 `bind_styles` 调用保留。
///
/// 容器查询的 settle 循环每轮都重新绑定样式：缓存若随每次调用新建，同样的实例每轮再登记
/// 一次，注册表逐轮膨胀，实例族键（含登记序号）也随轮次变化。
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct FontBindings {
    /// `(规范化族名, 匹配输入)` → 实例族键；`None` 表示与旧行为等价、沿用原族名。
    /// 命中时连分组与实例求值都省掉。
    by_query: std::collections::HashMap<(String, FontQueryKey), Option<String>>,
    /// 实例内容签名 → 实例族键：不同输入得到同样的实例时只登记一次。
    by_instance: BTreeMap<String, String>,
}

impl FontRegistry {
    /// 把某族的 `@font-face` 按能力分组（`FontFaceCache::CapabilitiesSet`），
    /// 返回每组的能力与组内面的下标（声明顺序）。
    fn capability_groups(faces: &[RegisteredFace]) -> Vec<(FontCapabilities, Vec<usize>)> {
        let mut groups: Vec<(FontCapabilities, Vec<usize>)> = Vec::new();
        for (i, face) in faces.iter().enumerate() {
            if let Some(group) = groups.iter_mut().find(|(c, _)| c.same_bounds(&face.caps)) {
                group.1.push(i);
            } else {
                groups.push((face.caps, vec![i]));
            }
        }
        groups
    }

    /// 为一个族名求出匹配后的实例族键；实例与旧行为等价时返回 `None`（沿用原族名）。
    /// 结果缓存在注册表上（[`FontBindings`]），同样的输入与同样的实例都只求、只登记一次。
    pub fn bind_family(&mut self, family: &str, query: &FontQuery) -> Option<String> {
        if family.contains('\u{1}') {
            return None;
        }
        self.lookup_faces(family)?;
        let normalized = normalize_family(family);
        let qk = FontQueryKey::from_query(query);
        let cache_key = (normalized, qk);
        if let Some(hit) = self.bindings.by_query.get(&cache_key) {
            return hit.clone();
        }
        let bound = self.bind_family_uncached(family, &cache_key.0, query);
        self.bindings.by_query.insert(cache_key, bound.clone());
        bound
    }

    fn bind_family_uncached(
        &mut self,
        family: &str,
        normalized: &str,
        query: &FontQuery,
    ) -> Option<String> {
        let faces = self.faces.get(normalized)?;
        let groups = Self::capability_groups(faces);
        let caps: Vec<FontCapabilities> = groups.iter().map(|(c, _)| *c).collect();
        let chosen = select_group(query.request, &caps)?;
        let (group_caps, members) = &groups[chosen];
        // CSSSegmentedFontFace::GetFontData：按整组能力请求合成。
        let bold = group_caps.weight.max < BOLD_THRESHOLD
            && query.request.weight >= BOLD_THRESHOLD
            && query.synthesize_weight;
        let italic = group_caps.slope.max < ITALIC_SLOPE
            && query.request.slope >= ITALIC_SLOPE
            && query.synthesize_style;
        let instances: Vec<(usize, FontInstance)> = members
            .iter()
            .map(|&i| {
                let face = &faces[i];
                let instance = instance_for(
                    &face.font.data,
                    face.font.face_index,
                    group_caps,
                    query,
                    bold,
                    italic,
                );
                (i, instance)
            })
            .collect();
        let trivial = groups.len() == 1
            && instances
                .iter()
                .all(|(i, inst)| equivalent_to_legacy(&faces[*i].font, inst, query.legacy_weight));
        if trivial {
            return None;
        }
        let signature = format!("{normalized}\u{1}{chosen}\u{1}{instances:?}");
        if let Some(key) = self.bindings.by_instance.get(&signature) {
            return Some(key.clone());
        }
        let base = super::unquote_family(family);
        let key = format!("{base}\u{1}{}", self.faces.len());
        let several = instances.len() > 1;
        let registered: Vec<RegisteredFace> = instances
            .into_iter()
            .enumerate()
            .map(|(n, (i, instance))| {
                let source = &faces[i];
                let name = if several {
                    format!("{key}\0{n}")
                } else {
                    key.clone()
                };
                RegisteredFace {
                    font: LoadedFont {
                        family: name,
                        data: Arc::clone(&source.font.data),
                        face_index: source.font.face_index,
                        // 派生缓存只依赖字体字节，与源分片共用；整形缓存的键含实例轴坐标。
                        caches: Arc::clone(&source.font.caches),
                        instance: Some(Arc::new(instance)),
                    },
                    ranges: source.ranges.clone(),
                    caps: source.caps,
                }
            })
            .collect();
        self.faces.insert(normalize_family(&key), registered);
        self.bindings.by_instance.insert(signature, key.clone());
        Some(key)
    }
}

/// 样式计算完成后，把每个样式（含伪元素样式）的族栈换成匹配后的实例族。
pub fn bind_styles(
    styles: &mut BTreeMap<crate::dom::NodeId, crate::style::ComputedStyle>,
    fonts: &mut FontRegistry,
) {
    for style in styles.values_mut() {
        bind_style(style, fonts);
        for pseudo in style.pseudo_styles_mut() {
            bind_style(pseudo, fonts);
        }
    }
}

fn bind_style(style: &mut crate::style::ComputedStyle, fonts: &mut FontRegistry) {
    if style.font_match.bound {
        return;
    }
    let query = FontQuery::from_style(style);
    style.font_family.extend(fonts.fallback.iter().cloned());
    let used = style
        .font_family
        .iter()
        .map(|family| {
            fonts
                .bind_family(family, &query)
                .unwrap_or_else(|| family.clone())
        })
        .collect();
    style.font_family = used;
    style.font_match.bound = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(weight: &str, stretch: &str, style: &str) -> FontCapabilities {
        FontCapabilities::from_descriptors(Some(weight), Some(stretch), Some(style))
    }

    fn request(weight: f64, width: f64, slope: f64) -> FontSelectionRequest {
        FontSelectionRequest {
            weight: FontSelectionValue::new(weight),
            width: FontSelectionValue::new(width),
            slope: FontSelectionValue::new(slope),
        }
    }

    #[test]
    fn selection_value_truncates_to_quarters() {
        assert_eq!(FontSelectionValue::new(62.5).to_f32(), 62.5);
        assert_eq!(FontSelectionValue::new(400.3).to_f32(), 400.25);
        assert_eq!(FontSelectionValue::new(-14.1).to_f32(), -14.);
        assert_eq!(FontSelectionValue::new(f64::NAN).to_f32(), 0.);
    }

    #[test]
    fn descriptors_parse_ranges_and_swap_decreasing_bounds() {
        let c = caps("900 300", "condensed", "oblique 20deg 10deg");
        assert_eq!(c.weight.min.to_f32(), 300.);
        assert_eq!(c.weight.max.to_f32(), 900.);
        assert!(!c.weight.auto);
        assert_eq!(c.width.min.to_f32(), 75.);
        assert_eq!(c.slope.min.to_f32(), 10.);
        assert_eq!(c.slope.max.to_f32(), 20.);
        let auto = caps("auto", "auto", "auto");
        assert!(auto.weight.auto && auto.width.auto && auto.slope.auto);
        // 越界或无法解析的描述符按未声明处理。
        let bad = caps("0", "-5%", "oblique 91deg");
        assert_eq!(bad, FontCapabilities::default());
    }

    #[test]
    fn weight_search_follows_the_css_fonts_4_order() {
        let groups = [
            caps("300", "auto", "auto"),
            caps("500", "auto", "auto"),
            caps("700", "auto", "auto"),
        ];
        // 400 先向上找到 500 为止。
        assert_eq!(select_group(request(400., 100., 0.), &groups), Some(1));
        // 450 在 400–500 之间：500 满足；没有 500 时先找更轻的。
        assert_eq!(select_group(request(450., 100., 0.), &groups), Some(1));
        let no500 = [caps("300", "auto", "auto"), caps("700", "auto", "auto")];
        assert_eq!(select_group(request(450., 100., 0.), &no500), Some(0));
        // 小于 400 先向下，大于 500 先向上。
        assert_eq!(select_group(request(350., 100., 0.), &groups), Some(0));
        assert_eq!(select_group(request(600., 100., 0.), &groups), Some(2));
        assert_eq!(select_group(request(200., 100., 0.), &groups[1..]), Some(0));
        assert_eq!(select_group(request(900., 100., 0.), &groups[..2]), Some(1));
    }

    #[test]
    fn stretch_beats_style_and_style_beats_weight() {
        let groups = [
            caps("700", "100%", "normal"),
            caps("400", "100%", "italic"),
            caps("700", "75%", "italic"),
        ];
        // 宽度优先：condensed 请求选 75% 的组，即使字重不同。
        assert_eq!(select_group(request(400., 75., 14.), &groups), Some(2));
        // 宽度相同时倾斜优先于字重。
        assert_eq!(select_group(request(700., 100., 14.), &groups), Some(1));
        // 正常请求下 italic 组距离更远。
        assert_eq!(select_group(request(400., 100., 0.), &groups), Some(0));
    }

    #[test]
    fn oblique_requests_prefer_obliques_then_italics_then_normal() {
        let groups = [
            caps("auto", "auto", "normal"),
            caps("auto", "auto", "oblique 30deg"),
            caps("auto", "auto", "oblique -20deg"),
        ];
        assert_eq!(select_group(request(400., 100., 14.), &groups), Some(1));
        assert_eq!(select_group(request(400., 100., -14.), &groups), Some(2));
        assert_eq!(select_group(request(400., 100., 0.), &groups), Some(0));
        let only_negative = [
            caps("auto", "auto", "oblique -20deg"),
            caps("auto", "auto", "oblique 40deg"),
        ];
        assert_eq!(
            select_group(request(400., 100., 14.), &only_negative),
            Some(1)
        );
    }

    #[test]
    fn fake_bold_interpolates_between_9_and_36_px() {
        assert_eq!(fake_bold_scale(8.), 1. / 24.);
        assert_eq!(fake_bold_scale(40.), 1. / 32.);
        let mid = fake_bold_scale(22.5);
        assert!((mid - (1. / 24. + 1. / 32.) / 2.).abs() < 1e-7);
    }

    #[test]
    fn relative_weights_and_style_values() {
        assert_eq!(computed_weight("bolder", 300.), Some(400.));
        assert_eq!(computed_weight("bolder", 400.), Some(700.));
        assert_eq!(computed_weight("bolder", 600.), Some(900.));
        assert_eq!(computed_weight("bolder", 950.), Some(950.));
        assert_eq!(computed_weight("lighter", 50.), Some(50.));
        assert_eq!(computed_weight("lighter", 500.), Some(100.));
        assert_eq!(computed_weight("lighter", 700.), Some(400.));
        assert_eq!(computed_weight("lighter", 800.), Some(700.));
        assert_eq!(computed_weight("1001", 400.), None);
        assert_eq!(parse_font_style("oblique 0.5turn"), None);
        assert_eq!(parse_font_style("oblique -10deg"), Some((-10., false)));
        assert_eq!(parse_font_style("italic"), Some((14., true)));
    }

    #[test]
    fn variation_settings_keep_order_and_reject_bad_tags() {
        assert_eq!(
            parse_variation_settings("'wdth' 75, \"wght\" 600.5, 'wdth' 80"),
            Some(vec![(*b"wdth", 75.), (*b"wght", 600.5), (*b"wdth", 80.)])
        );
        assert_eq!(parse_variation_settings("normal"), Some(Vec::new()));
        assert_eq!(parse_variation_settings("'wgh' 1"), None);
        assert_eq!(parse_variation_settings("'wght'"), None);
        let instance = FontInstance {
            variations: vec![(*b"wdth", 75.), (*b"wght", 600.5), (*b"wdth", 80.)],
            synthetic_bold: false,
            synthetic_italic: false,
        };
        assert_eq!(
            instance.resolved_variations(),
            vec![(*b"wdth", 80.), (*b"wght", 600.5)]
        );
    }

    #[test]
    fn fvar_f2dot14_rounding_compensates_truncation() {
        // NotoSerif wdth 轴 [62.5, 100, 100] 在 75% 处归一化坐标为 -2/3：
        // 截断得 -10922，四舍五入得 -10923；补偿后的用户坐标经 ttf-parser 截断必须落回 -10923。
        let adj = compensate_fvar_truncation(62.5, 100.0, 100.0, 75.0);
        let norm_after = (adj - 100.0) / (100.0 - 62.5);
        assert_eq!((norm_after * 16384.0) as i16, -10923);
        // 正向同理：2/3 经截断为 +10922，四舍五入应落到 +10923。
        let adj_pos = compensate_fvar_truncation(100.0, 100.0, 137.5, 125.0);
        let norm_pos = (adj_pos - 100.0) / (137.5 - 100.0);
        assert_eq!((norm_pos * 16384.0) as i16, 10923);
        // 端点与默认值不变。
        assert_eq!(compensate_fvar_truncation(62.5, 100.0, 100.0, 100.0), 100.0);
        assert_eq!(compensate_fvar_truncation(62.5, 100.0, 100.0, 62.5), 62.5);
    }

    #[test]
    fn optical_size_preserves_exact_size_and_clamps_to_axis_bounds() {
        // 精确字号不经 1/100 px 截断，落在轴区间内时原样保留。
        assert_eq!(resolve_optical_size(14.375, 8.0, 12.0, 144.0), 14.375);
        assert_eq!(resolve_optical_size(16.125, 8.0, 12.0, 144.0), 16.125);
        // 超出轴区间时钳制到 [min, max]。
        assert_eq!(resolve_optical_size(4.0, 8.0, 12.0, 144.0), 8.0);
        assert_eq!(resolve_optical_size(200.0, 8.0, 12.0, 144.0), 144.0);
        assert_eq!(resolve_optical_size(f32::INFINITY, 8.0, 12.0, 144.0), 144.0);
        // 无效或非正字号回退到轴默认值。
        assert_eq!(resolve_optical_size(0.0, 8.0, 12.0, 144.0), 12.0);
        assert_eq!(resolve_optical_size(-10.0, 8.0, 12.0, 144.0), 12.0);
        assert_eq!(resolve_optical_size(f32::NAN, 8.0, 12.0, 144.0), 12.0);
        // 畸形轴（min > max）安全回退到 def，不 panic。
        assert_eq!(resolve_optical_size(16.0, 144.0, 12.0, 8.0), 12.0);
    }
}
