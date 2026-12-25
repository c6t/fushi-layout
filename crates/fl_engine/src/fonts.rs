//! 锁定字体加载器、度量计算（对齐 Blink `line-height: normal`）与字体回退栈。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use rustybuzz::ttf_parser;
use rustybuzz::{Direction as HbDirection, Face, Language, UnicodeBuffer};

/// CSS Fonts 4 字体样式匹配与合成（族内按描述符选面、可变轴映射、合成粗斜体）。
#[path = "font_match.rs"]
pub mod font_match;
use font_match::{FontCapabilities, FontInstance};

/// Blink `HanKerning::CharType` 解析后的标点挤压类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HanPunctClass {
    Other,
    Open,
    Close,
    Middle,
    OpenNarrow,
    CloseNarrow,
}

/// 单个字体在特定书写方向与语言下的 `HanKerning` 字形特征（对齐 Blink `HanKerning::FontData`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HanKerningFontData {
    pub has_alternate_spacing: bool,
    /// 字体有 `chws`（竖排 `vchw`）：段内相邻标点交给字体特性（Blink `has_contextual_spacing`）。
    pub has_contextual_spacing: bool,
    pub is_quote_fullwidth: bool,
    pub type_for_dot: HanPunctClass,
    pub type_for_colon: HanPunctClass,
    pub type_for_semicolon: HanPunctClass,
}

impl Default for HanKerningFontData {
    fn default() -> Self {
        Self {
            has_alternate_spacing: false,
            has_contextual_spacing: false,
            is_quote_fullwidth: false,
            type_for_dot: HanPunctClass::Other,
            type_for_colon: HanPunctClass::Other,
            type_for_semicolon: HanPunctClass::Other,
        }
    }
}

/// 单个已加载的 `@font-face` 字体文件。
#[derive(Debug, Clone)]
pub struct LoadedFont {
    pub family: String,
    pub data: Arc<Vec<u8>>,
    pub face_index: u32,
    /// 只依赖字体字节的派生数据，与同一份字体数据的所有注册（含字体匹配得到的各个实例）共享
    /// （见 [`FaceCaches`]）。
    caches: Arc<FaceCaches>,
    /// 字体匹配得到的实例（变体轴坐标与合成标记）；`None` 时沿用按字重设 `wght` 的旧行为。
    pub instance: Option<Arc<FontInstance>>,
}

/// 整形缓存的容量上限：超过即整表清空（同 Blink `ShapeCache::kMaxSize` 的处理）。
const SHAPE_CACHE_MAX_ENTRIES: usize = 10_000;
/// 整形缓存按字节的上限（键与结果的堆内存估计之和）。条目数有界还不够：单条可以是整段
/// 长文本，进程级共享的缓存要另按字节封顶，超过同样整表清空。
const SHAPE_CACHE_MAX_BYTES: usize = 64 << 20;
/// 预 gamma 字形覆盖率蒙版缓存上限（单字体）；超过即整表清空，避免长生命周期进程内存无限增长。
const GLYPH_MASK_CACHE_MAX_ENTRIES: usize = 16_384;
const GLYPH_MASK_CACHE_MAX_BYTES: usize = 16 << 20;
const VERTICAL_INK_CACHE_MAX_ENTRIES: usize = 16_384;
const CLUSTER_DRAWABLE_CACHE_MAX_ENTRIES: usize = 16_384;

/// 从字体表读取的字号无关原始垂直度量，缓存后避免每次 `metrics()` 重复解析 SFNT 表。
#[derive(Debug, Clone, Copy)]
struct RawFontMetrics {
    upem: f64,
    raw_asc: f64,
    raw_desc: f64,
    raw_gap: f64,
    typo_a: f64,
    typo_d: f64,
}

/// 一张字体的整形缓存与其占用字节数的估计（按 64 位哈希分桶，命中时零堆分配校验精确相等）。
#[derive(Debug, Default)]
struct ShapeCache {
    buckets: HashMap<u64, Vec<(crate::text::ShapeKey, crate::text::ShapedRun)>>,
    entries: usize,
    bytes: usize,
}

/// 多脚本整段整形缓存（缓存 `shape_context_run_within` 含多脚本切分后的合并结果）。
#[derive(Debug, Default)]
struct WholeShapeCache {
    buckets: HashMap<u64, Vec<(crate::text::WholeShapeKey, crate::text::ShapedRun)>>,
    entries: usize,
    bytes: usize,
}

/// 一张字体的预 gamma 字形覆盖率蒙版缓存与其占用字节数的估计。
#[derive(Debug, Default)]
struct GlyphMaskCache {
    map: HashMap<crate::glyph_mask::GlyphMaskKey, Arc<crate::glyph_mask::CachedGlyphMask>>,
    bytes: usize,
}

/// 只依赖字体文件字节的派生数据。
///
/// 对齐 Blink：`FontCache` 按平台字体数据共享 `SimpleFontData`，字形覆盖、字体特征探测与
/// `ShapeCache`（按字体挂载的整形结果缓存）都随字体对象跨文档复用，不在每次排版时重建。
/// 这些结果都是字体字节与输入的纯函数，共享不改变任何排版结果。
#[derive(Debug, Default)]
struct FaceCaches {
    // 跨字号、字重和滚动帧共享。弱引用校验字节对象，防止公开字段 data 被替换后复用旧摘要。
    digest: OnceLock<(std::sync::Weak<Vec<u8>>, String)>,
    han_kerning: Mutex<Vec<((bool, String), HanKerningFontData)>>,
    /// 见 [`LoadedFont::advance_probe_face`]：`None` 表示字体没有 GPOS 连笔附着。
    /// 同一字节的字体在进程内共用一个 [`AdvanceProbe`]（见 [`AdvanceProbe::shared`]），
    /// 这里只记住取到的那一个，免得每次都按内容哈希查找。
    advance_probe: OnceLock<Option<Arc<AdvanceProbe>>>,
    windows_color_metrics: OnceLock<bool>,
    /// 字体表原始垂直度量（字号无关）。
    raw_metrics: OnceLock<Option<RawFontMetrics>>,
    x_height_ratio: OnceLock<Option<f64>>,
    ideographic_em_ratio: OnceLock<Option<f64>>,
    has_color_table: OnceLock<bool>,
    /// BMP 码位（U+0000..=U+FFFF）cmap 覆盖位图（8 KB），无锁 O(1) 查询 `has_glyph`。
    cmap_bmp: OnceLock<Box<[u64; 1024]>>,
    /// 非 BMP 字符的 cmap 缓存。
    glyphs: Mutex<HashMap<char, bool>>,
    /// 整簇整形可绘制性缓存（`pick_font_for_cluster` 回退探测，避免对同一字素簇反复整形）。
    cluster_drawable: Mutex<HashMap<String, bool>>,
    /// 预组字符能否由同一字体的基字与附加符号整形得到（见 [`can_shape_decomposition`]）。
    decompositions: Mutex<BTreeMap<char, bool>>,
    /// 整形结果（`ShapedRun::font_family` 取用时按注册名改写）。键含实例的轴坐标，
    /// 同一文件的不同匹配实例共用这张表而互不串用（见 [`crate::text::ShapeKey`]）。
    shapes: Mutex<ShapeCache>,
    /// 多脚本整段整形结果缓存。
    whole_shapes: Mutex<WholeShapeCache>,
    /// 预 gamma 字形覆盖率蒙版（颜色无关，跨帧共享）。
    glyph_masks: Mutex<GlyphMaskCache>,
    /// 直立竖排字形的顶边修正（CSS px，跨帧共享）。
    vertical_ink_shifts: Mutex<HashMap<crate::glyph_mask::VerticalInkKey, f64>>,
}

/// 进程内已读入的字体文件：同一路径、同一长度与修改时间只读取、解码一次。
///
/// 对齐 Blink `FontCache`：同一字体文件在各文档、各次排版之间共享一份解码后的数据和
/// [`FaceCaches`]。脚本同步布局每次读几何都要按新文档完整排一遍，若每次都重新读入
/// 数十 MB 的锁定字体并丢掉整形缓存，单次排版的大半时间都耗在重复工作上。嵌套浏览上下文的
/// 各个子文档注册表引用同一份锁定字体时也经这里共用（取代原先按单次渲染共享的 `FontFiles`）。
type FileKey = (PathBuf, u64, Option<SystemTime>);

/// 一个字体文件解码后的数据与其派生缓存。
type SharedFile = (Arc<Vec<u8>>, Arc<FaceCaches>);

/// 包资源必须每次重新向提供方取字节。只在同一资源根内、解码结果逐字节相等且上个
/// 使用方仍持有字体时共享派生数据。弱引用不能延长旧文档字体或整形缓存的生命周期。
#[derive(Default)]
pub(crate) struct PackageFonts {
    entries: Mutex<HashMap<PathBuf, PackageFace>>,
}

struct PackageFace {
    data: std::sync::Weak<Vec<u8>>,
    caches: std::sync::Weak<FaceCaches>,
}

impl PackageFonts {
    fn acquire(&self, path: &Path, bytes: Arc<Vec<u8>>) -> Result<SharedFile, String> {
        // 字体校验、解压和宿主读取均在锁外完成。文件路径只用来找到待比较的对象。
        let data = crate::woff::decompress(&bytes)?
            .map(Arc::new)
            .unwrap_or(bytes);
        validate_font(&data)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = entries.get(path) {
            if let (Some(saved), Some(caches)) =
                (previous.data.upgrade(), previous.caches.upgrade())
            {
                if Arc::ptr_eq(&saved, &data) || saved == data {
                    return Ok((saved, caches));
                }
            }
        }
        let caches = Arc::default();
        if path.as_os_str().len() <= 4096 {
            if entries.len() >= 64 {
                entries.retain(|_, v| v.data.strong_count() > 0 && v.caches.strong_count() > 0);
            }
            if entries.len() < 64 || entries.contains_key(path) {
                entries.insert(
                    path.to_owned(),
                    PackageFace {
                        data: Arc::downgrade(&data),
                        caches: Arc::downgrade(&caches),
                    },
                );
            }
        }
        Ok((data, caches))
    }
}

fn shared_font_file(path: &Path) -> Result<SharedFile, String> {
    let meta = fs::metadata(path).map_err(|e| format!("读不到字体文件 {}：{e}", path.display()))?;
    // 键用规范化后的绝对路径：`@font-face` 的相对 URL 按各文档所在目录拼接，
    // 不同目录的文档引用同一字体会得到 `a/../../fonts/x.ttf`、`b/c/../../../fonts/x.ttf` 这样
    // 字面不同的路径。对齐 Blink 按解析后的 URL（已消去 `.` / `..` 段）共享字体资源，
    // 否则每个新目录都会再解码并常驻一份数十 MB 的字体，批处理内存随目录数线性增长。
    // canonicalize 失败（个别网络盘、虚拟文件系统）时退回按字面规范化，同一文件的两种写法仍得同一个键。
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| lexical_absolute(path));
    shared_font_file_canonical(canonical, meta.len(), meta.modified().ok())
}

fn normalize_file_key_path(canonical: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = canonical.to_str() {
            if s.bytes().any(|b| b.is_ascii_uppercase()) {
                return PathBuf::from(s.to_ascii_lowercase());
            }
        }
    }
    canonical.to_path_buf()
}

fn shared_font_file_canonical(
    canonical: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
) -> Result<SharedFile, String> {
    static FILES: OnceLock<Mutex<HashMap<FileKey, SharedFile>>> = OnceLock::new();
    static ENABLED: OnceLock<bool> = OnceLock::new();
    // `FL_FONT_CACHE=0` 关闭进程内共享（只供确定性比对：开与关的输出必须逐字节一致）。
    if !*ENABLED.get_or_init(|| std::env::var_os("FL_FONT_CACHE").is_none_or(|v| v != "0")) {
        let bytes = fs::read(&canonical)
            .map_err(|e| format!("读不到字体文件 {}：{e}", canonical.display()))?;
        let bytes = decode_checked(bytes)
            .map_err(|e| format!("字体文件 {} 无法加载：{e}", canonical.display()))?;
        return Ok((Arc::new(bytes), Arc::default()));
    }
    let key: FileKey = (normalize_file_key_path(&canonical), len, modified);
    let files = FILES.get_or_init(Mutex::default);
    if let Some(hit) = files
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        return Ok(hit.clone());
    }
    let bytes =
        fs::read(&canonical).map_err(|e| format!("读不到字体文件 {}：{e}", canonical.display()))?;
    let bytes = decode_checked(bytes)
        .map_err(|e| format!("字体文件 {} 无法加载：{e}", canonical.display()))?;
    let entry = (Arc::new(bytes), Arc::new(FaceCaches::default()));
    let mut files = files
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // 同一文件的旧版本（长度或修改时间已变）不再可能命中，移除以免常驻。
    files.retain(|(p, _, _), _| *p != key.0);
    Ok(files.entry(key).or_insert(entry).clone())
}

/// 不访问文件系统的路径规范化：`std::path::absolute` 补成绝对路径，再按字面消去 `.` 与 `..` 段
/// （`..` 抵掉前一个普通段，到根为止）。只作 `fs::canonicalize` 失败时的回退：不解析符号链接，
/// 所以「链接/..」与真实路径的 `..` 可能指向不同目录，但同一文件的字面写法（`a/../b`、`./b`）一定得同一结果。
fn lexical_absolute(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // 根之上没有父目录；absolute 失败、仍是相对路径时开头的 `..` 原样保留。
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => out.push(".."),
            },
            other => out.push(other),
        }
    }
    out
}

/// 解开 WOFF / WOFF2 容器并确认是合法的 TrueType / OpenType。
fn decode_checked(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    let bytes = crate::woff::decode_font_container(bytes)?;
    validate_font(&bytes)?;
    Ok(bytes)
}

fn validate_font(bytes: &[u8]) -> Result<(), String> {
    Face::from_slice(bytes, 0).ok_or_else(|| "字体数据不是合法 TrueType/OpenType".to_owned())?;
    Ok(())
}

/// 连笔附着探测（见 [`LoadedFont::advance_probe_face`]）的整形输入。探测结果只由这些输入
/// 和字体本身决定（字号不参与：HarfBuzz 的前进量以设计单位比较），可以安全复用。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AdvanceProbeKey {
    pub weight: u16,
    pub text: String,
    pub before: String,
    pub after: String,
    pub previous: Option<char>,
    pub rtl: bool,
    pub vertical: bool,
    pub lang: Option<String>,
    /// `font-language-override` 给出的 OpenType 语言系统（影响 `locl` 等查找，与 `lang` 分开）。
    pub language_override: Option<String>,
    /// 每个 OpenType 特性的 (tag, value, start, end)。
    pub features: Vec<(u32, u32, u32, u32)>,
}

/// 探测位图缓存键：实例轴坐标（f32 按位）与整形输入。
type ProbeMemoKey = (Vec<([u8; 4], u32)>, AdvanceProbeKey);

/// 单个探测缓存最多保留的整形结果数，超过时整体清空（只影响速度，不影响结果）。
const ADVANCE_PROBE_MEMO_LIMIT: usize = 1 << 15;
/// 进程内最多保留的探测字体数，超过时整体清空。
const ADVANCE_PROBE_FONT_LIMIT: usize = 32;

/// 一个含 GPOS 连笔附着的字体的探测数据：探测字体字节，以及按整形输入缓存的
/// 「哪些字形的前进被连笔附着改写」位图。
///
/// 只存字节、不存解析后的 `Face`，避免自引用：未命中时才从字节解析探测字体并整形。
#[derive(Debug)]
pub(crate) struct AdvanceProbe {
    /// 原字体字节。指纹相同时逐字节比较，确认是同一字体。
    source: Arc<Vec<u8>>,
    face_index: u32,
    /// 每个 `hmtx` 标称前进加 1 设计单位的字体字节。
    data: Vec<u8>,
    /// 键含实例的轴坐标（按位比较）：同一字节的不同匹配实例共用探测字体，但整形结果不同。
    rewritten: Mutex<BTreeMap<ProbeMemoKey, Arc<[bool]>>>,
}

impl AdvanceProbe {
    /// 取进程内与 `data` 逐字节相同的字体共用的探测数据；字体没有 GPOS 连笔附着时返回 `None`。
    ///
    /// 批量排版里每份文档各自读入字体文件，按内容而非指针共用，后续文档直接命中位图。
    fn shared(data: &Arc<Vec<u8>>, face_index: u32) -> Option<Arc<Self>> {
        use std::hash::{Hash, Hasher};
        type Probes = Mutex<BTreeMap<(u64, usize, u32), Vec<Arc<AdvanceProbe>>>>;
        static PROBES: OnceLock<Probes> = OnceLock::new();
        if !has_cursive_attachment(data, face_index) {
            return None;
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        data.as_slice().hash(&mut hasher);
        let key = (hasher.finish(), data.len(), face_index);
        let mut probes = PROBES
            .get_or_init(Probes::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(found) = probes.get(&key).and_then(|bucket| {
            bucket
                .iter()
                .find(|probe| Arc::ptr_eq(&probe.source, data) || probe.source == *data)
        }) {
            return Some(Arc::clone(found));
        }
        let probe = Arc::new(Self {
            source: Arc::clone(data),
            face_index,
            data: advance_probe_data(data, face_index)?,
            rewritten: Mutex::default(),
        });
        if probes.values().map(Vec::len).sum::<usize>() >= ADVANCE_PROBE_FONT_LIMIT {
            probes.clear();
        }
        probes.entry(key).or_default().push(Arc::clone(&probe));
        Some(probe)
    }

    /// 解析探测字体并设置变体轴：有匹配实例时取实例的全部轴坐标，否则按字重设 `wght`
    /// （与 [`LoadedFont::rustybuzz_face`] 相同）。
    fn face(&self, weight: u16, instance: Option<&FontInstance>) -> Option<Face<'_>> {
        let mut face = Face::from_slice(&self.data, self.face_index)?;
        if face.is_variable() {
            match instance {
                Some(instance) => instance.apply(&mut face),
                None => {
                    font_match::set_rounded_variation(
                        &mut face,
                        ttf_parser::Tag::from_bytes(b"wght"),
                        f32::from(weight),
                    );
                }
            }
        }
        Some(face)
    }
}

/// 从字体表按指定字号算出的垂直度量（CSS px）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontMetrics {
    pub ascent: f64,
    pub descent: f64,
    pub line_gap: f64,
    /// `line-height: normal` 对应的整数 CSS px 行高（对齐 Blink `LineSpacing`）。
    pub line_height_normal: f64,
    /// OS/2 `sTypoAscender` 归一化后升部的末像素下标（空时为 -1）。
    pub typo_ascent: f64,
    /// OS/2 `-sTypoDescender` 归一化后降部的末像素下标（空时为 -1）。
    pub typo_descent: f64,
}

impl FontMetrics {
    /// 没有可用字面时的初始度量。CSS Values 4 §6.1.1 的媒体单位使用同一套回退。
    pub(crate) fn fallback(font_size: f64) -> Self {
        let asc = (font_size * 0.8).round();
        let desc = (font_size * 0.2).round();
        Self {
            ascent: asc,
            descent: desc,
            line_gap: 0.0,
            line_height_normal: (font_size * 1.2).round(),
            typo_ascent: asc,
            typo_descent: desc,
        }
    }
}

/// 字素簇用变体选择符显式要求的呈现方式（UTS #51 §4：VS15 文本呈现、VS16 emoji 呈现）。
///
/// 对齐 Blink 带变体选择符的回退优先级（`kEmojiTextWithVS` / `kEmojiEmojiWithVS`）：
/// 只有显式的变体选择符才约束字体选择；没有变体选择符的簇（包括默认 emoji 呈现的 `⌚`、
/// 肤色修饰序列）仍取回退栈中第一个有字形的字体，无论它是彩色还是单色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmojiPresentation {
    /// U+FE0E：跳过字形为彩色的字体。
    Text,
    /// U+FE0F：跳过字形不是彩色的字体。
    Emoji,
}

impl EmojiPresentation {
    /// U+FE0E / U+FE0F 对应的呈现方式，其他字符返回 `None`。
    fn of_selector(c: char) -> Option<Self> {
        match c {
            '\u{FE0E}' => Some(Self::Text),
            '\u{FE0F}' => Some(Self::Emoji),
            _ => None,
        }
    }

    /// 该呈现方式对应的变体选择符。
    pub fn selector(self) -> char {
        match self {
            Self::Text => '\u{FE0E}',
            Self::Emoji => '\u{FE0F}',
        }
    }

    /// 簇内全部 emoji 变体序列：`Emoji` 属性字符紧跟 VS15 / VS16（Blink
    /// `unicode::IsEmojiVariationSequence`）。非 emoji 字符后的 VS15 / VS16 不约束字体选择。
    /// 多个序列（如 ZWJ 组合里的 `❤️`）逐个返回，HarfBuzz 对每个基字分别取字形。
    pub fn sequences_of_cluster(cluster: &str) -> Vec<(char, Self)> {
        if !cluster.contains(['\u{FE0E}', '\u{FE0F}']) {
            return Vec::new();
        }
        let emoji = icu_properties::sets::emoji();
        let mut sequences = Vec::new();
        let mut previous: Option<char> = None;
        for c in cluster.chars() {
            if let (Some(base), Some(presentation)) = (previous, Self::of_selector(c)) {
                if emoji.contains(base) {
                    sequences.push((base, presentation));
                }
            }
            previous = Some(c);
        }
        sequences
    }
}

/// 文档级字体注册表（只加载 `@font-face` 声明的锁定字体，不做系统字体回退）。
#[derive(Debug, Default, Clone)]
pub struct FontRegistry {
    /// 只在宿主提供字体时有值，各子文档独立注册，共享字体字节。
    fallback: Vec<String>,
    /// 同一族可以按 Unicode 分片，重叠的范围按样式表逆序匹配。
    faces: BTreeMap<String, Vec<RegisteredFace>>,
    /// `@font-feature-values` 按小写字族名登记的命名值。
    feature_values: crate::font_features::FeatureValuesMap,
    /// 字体匹配登记过的实例族（见 [`font_match::FontBindings`]）；登记新字体时清空。
    bindings: font_match::FontBindings,
}

#[derive(Debug, Clone)]
struct RegisteredFace {
    font: LoadedFont,
    /// 空表示未声明范围，即 U+0-10FFFF。
    ranges: Vec<(u32, u32)>,
    /// `@font-face` 的 font-weight / font-stretch / font-style 描述符范围。
    caps: FontCapabilities,
}

impl RegisteredFace {
    fn same_layout(&self, other: &Self) -> bool {
        self.ranges == other.ranges
            && self.caps == other.caps
            && self.font.family == other.font.family
            && self.font.face_index == other.font.face_index
            && self.font.instance == other.font.instance
            && (Arc::ptr_eq(&self.font.data, &other.font.data) || self.font.data == other.font.data)
    }

    fn supports(&self, ch: char) -> bool {
        if self.font.has_glyph(ch) {
            return true;
        }
        if icu_properties::sets::nfd_inert().contains(ch) {
            return false;
        }
        let Ok(face) = ttf_parser::Face::parse(&self.font.data, self.font.face_index) else {
            return false;
        };
        let mut cache = self
            .font
            .caches
            .decompositions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *cache
            .entry(ch)
            .or_insert_with(|| can_shape_decomposition(face, ch))
    }

    fn allows(&self, ch: char) -> bool {
        self.ranges.is_empty()
            || self
                .ranges
                .iter()
                .any(|&(lo, hi)| (lo..=hi).contains(&(ch as u32)))
    }
}

impl FontRegistry {
    /// 重新授权并完成样式绑定后，按实际匹配顺序比较字面、范围及实例。
    /// 共享的是不可变字节。只用族名或 URI 无法识别包内被替换的字体。
    pub(crate) fn same_layout_faces(&self, other: &Self) -> bool {
        self.fallback == other.fallback
            && self.feature_values == other.feature_values
            && self.bindings == other.bindings
            && self.faces.len() == other.faces.len()
            && self.faces.iter().zip(&other.faces).all(|((k, a), (l, b))| {
                k == l && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_layout(b))
            })
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn add_fallback_fonts(&mut self, fonts: &[LoadedFont]) {
        for font in fonts {
            let key = format!("\u{3}host-{}", self.fallback.len());
            self.adopt(&key, font);
            self.fallback.push(key);
        }
    }

    /// 子文档的注册表：字体族各自独立（CSS 作用域按文档）；字体文件经进程内的
    /// [`shared_font_file`] 与本注册表共用同一份解码数据与派生缓存。
    pub(crate) fn sharing_files(&self) -> Self {
        Self {
            faces: BTreeMap::new(),
            fallback: Vec::new(),
            // `@font-feature-values` 与字体族一样按文档作用域，子文档从空表开始。
            feature_values: Default::default(),
            bindings: Default::default(),
        }
    }

    /// 找一个与 `font` 字节和字体索引都相同、已注册的分片，返回其帧内键。
    pub(crate) fn key_of(&self, font: &LoadedFont) -> Option<&str> {
        self.faces
            .values()
            .flatten()
            .map(|face| &face.font)
            .find(|f| {
                f.face_index == font.face_index
                    && (Arc::ptr_eq(&f.data, &font.data) || f.data == font.data)
                    // 同一文件的不同匹配实例（可变轴坐标、合成粗斜体）是不同的帧字体。
                    && f.instance == font.instance
            })
            .map(|f| f.family.as_str())
    }

    /// 登记子文档帧里引用、本文档没有的字体。`key` 只作帧内键，不含 NUL，
    /// 以控制字符开头，不会与作者样式里的任何族名相同，因而不参与本文档的字体匹配。
    pub(crate) fn adopt(&mut self, key: &str, font: &LoadedFont) {
        debug_assert!(!key.contains('\0'));
        let mut font = font.clone();
        font.family = key.to_owned();
        self.bindings = font_match::FontBindings::default();
        self.faces
            .entry(normalize_family(key))
            .or_default()
            .push(RegisteredFace {
                font,
                ranges: Vec::new(),
                // 子文档的字体已带匹配实例，本文档不再按描述符分组。
                caps: FontCapabilities::default(),
            });
    }

    /// 合并一条 `@font-feature-values` 规则。
    pub(crate) fn add_feature_values(&mut self, prelude: &str, body: &str) {
        crate::font_features::parse_feature_values_rule(prelude, body, &mut self.feature_values);
    }

    /// 当前登记的全部 `@font-feature-values`。
    pub(crate) fn feature_values(&self) -> &crate::font_features::FeatureValuesMap {
        &self.feature_values
    }

    /// 注册一个 @font-face 字体文件（TrueType / OpenType / WOFF / WOFF2）。
    pub fn load_file(&mut self, family: &str, path: &Path) -> Result<(), String> {
        // 注册表 API 的再次加载替换旧族；样式表内部仍通过带范围的入口追加字体分片。
        let mut replacement = Self::new();
        replacement.load_file_with_ranges(family, path, &[])?;
        self.faces.extend(replacement.faces);
        Ok(())
    }

    pub(crate) fn load_file_with_ranges(
        &mut self,
        family: &str,
        path: &Path,
        ranges: &[(u32, u32)],
    ) -> Result<(), String> {
        self.load_file_with_capabilities(family, path, ranges, FontCapabilities::default())
    }

    /// 同 [`Self::load_file_with_ranges`]，并登记 `@font-face` 的样式描述符范围。
    /// 解码后的字节与派生缓存按路径（+ 长度 + 修改时间）在进程内共用（[`shared_font_file`]）。
    pub(crate) fn load_file_with_capabilities(
        &mut self,
        family: &str,
        path: &Path,
        ranges: &[(u32, u32)],
        caps: FontCapabilities,
    ) -> Result<(), String> {
        let (data, caches) = shared_font_file(path)?;
        self.push_face(family, data, caches, ranges, caps);
        Ok(())
    }

    /// 同 [`Self::load_file_with_capabilities`]，直接复用调用方（`ResourceRoot::resolve_with_meta`）
    /// 已校验的规范路径与元数据，避免重复执行 `canonicalize`/`metadata` 系统调用。
    pub(crate) fn load_canonical_file_with_capabilities(
        &mut self,
        family: &str,
        canonical: PathBuf,
        len: u64,
        modified: Option<SystemTime>,
        ranges: &[(u32, u32)],
        caps: FontCapabilities,
    ) -> Result<(), String> {
        let (data, caches) = shared_font_file_canonical(canonical, len, modified)?;
        self.push_face(family, data, caches, ranges, caps);
        Ok(())
    }

    /// 从原始字节注册一个 @font-face 字体（供本地文件与 data: URL 共用）。
    pub fn load_bytes(&mut self, family: &str, bytes: Vec<u8>) -> Result<(), String> {
        self.load_bytes_with_ranges(family, bytes, &[])
    }

    pub(crate) fn load_bytes_with_ranges(
        &mut self,
        family: &str,
        bytes: Vec<u8>,
        ranges: &[(u32, u32)],
    ) -> Result<(), String> {
        self.load_bytes_with_capabilities(family, bytes, ranges, FontCapabilities::default())
    }

    /// 同 [`Self::load_bytes_with_ranges`]，并登记 `@font-face` 的样式描述符范围。
    pub(crate) fn load_bytes_with_capabilities(
        &mut self,
        family: &str,
        bytes: Vec<u8>,
        ranges: &[(u32, u32)],
        caps: FontCapabilities,
    ) -> Result<(), String> {
        let bytes = decode_checked(bytes)?;
        self.push_face(family, Arc::new(bytes), Arc::default(), ranges, caps);
        Ok(())
    }

    pub(crate) fn load_package_face(
        &mut self,
        package: &PackageFonts,
        path: &Path,
        family: &str,
        bytes: Arc<Vec<u8>>,
        ranges: &[(u32, u32)],
        caps: FontCapabilities,
    ) -> Result<(), String> {
        let (data, caches) = package.acquire(path, bytes)?;
        self.push_face(family, data, caches, ranges, caps);
        Ok(())
    }

    fn push_face(
        &mut self,
        family: &str,
        data: Arc<Vec<u8>>,
        caches: Arc<FaceCaches>,
        ranges: &[(u32, u32)],
        caps: FontCapabilities,
    ) {
        self.bindings = font_match::FontBindings::default();
        let faces = self.faces.entry(normalize_family(family)).or_default();
        // 字形 ID 只在对应字体内有意义。多分片时为每个分片保留独立的帧内键，
        // 使整形、度量和显示列表回查到同一个文件。CSS 输入的 NUL 不是合法族名字符。
        if let [first] = faces.as_mut_slice() {
            first.font.family.push_str("\u{0}0");
        }
        let name = if faces.is_empty() {
            family.to_owned()
        } else {
            format!("{family}\0{}", faces.len())
        };
        faces.push(RegisteredFace {
            font: LoadedFont {
                family: name,
                data,
                face_index: 0,
                caches,
                instance: None,
            },
            ranges: ranges.to_vec(),
            caps,
        });
    }

    /// 零堆分配按字族名查找已注册分片（短 ASCII 名称用栈缓冲规范化，避免反复分配 `String`）。
    #[inline]
    fn lookup_faces(&self, family: &str) -> Option<&[RegisteredFace]> {
        let trimmed = family.trim().trim_matches(|c| c == '"' || c == '\'');
        if trimmed.len() <= 128 && trimmed.is_ascii() {
            let mut buf = [0_u8; 128];
            for (dst, &src) in buf.iter_mut().zip(trimmed.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            if let Ok(key) = std::str::from_utf8(&buf[..trimmed.len()]) {
                return self.faces.get(key).map(Vec::as_slice);
            }
        }
        self.faces.get(&normalize_family(family)).map(Vec::as_slice)
    }

    /// 当回退栈中首个已加载族仅含单张无 `unicode-range` 限制的字体面时返回该字体，
    /// 供行内单标量快路径直接走无锁 BMP cmap 检查。
    #[inline]
    pub(crate) fn single_unconditional_first(&self, stack: &[String]) -> Option<&LoadedFont> {
        for family in stack {
            if let Some(faces) = self.lookup_faces(family) {
                if let [only] = faces {
                    if only.ranges.is_empty() {
                        return Some(&only.font);
                    }
                }
                return None;
            }
        }
        None
    }

    /// 按字体族或分片键查找已加载字体。
    pub fn get(&self, family: &str) -> Option<&LoadedFont> {
        let face = if let Some((family, index)) = family.rsplit_once('\0') {
            self.lookup_faces(family)?
                .get(index.parse::<usize>().ok()?)?
        } else {
            self.lookup_faces(family)?.last()?
        };
        Some(&face.font)
    }

    /// CSS Fonts 4 §4.5.1：先按族顺序、再按声明逆序尝试允许该字符的分片。
    fn registered_for_char<'a, 'b>(
        &'a self,
        stack: &'b [String],
        ch: char,
    ) -> impl Iterator<Item = &'a RegisteredFace> + 'b
    where
        'a: 'b,
    {
        stack.iter().flat_map(move |family| {
            self.lookup_faces(family)
                .into_iter()
                .flatten()
                .rev()
                .filter(move |face| face.allows(ch))
        })
    }

    pub(crate) fn candidates_for_char<'a, 'b>(
        &'a self,
        stack: &'b [String],
        ch: char,
    ) -> impl Iterator<Item = &'a LoadedFont> + 'b
    where
        'a: 'b,
    {
        self.registered_for_char(stack, ch).map(|face| &face.font)
    }

    /// 基字符和变体选择符组成的单个序列，先尝试支持该变体的 cmap format 14。
    /// 未找到时仍沿原有字形回退链尝试默认形式。多字符连写交给整簇整形判断。
    pub(crate) fn variation_face(&self, stack: &[String], cluster: &str) -> Option<&LoadedFont> {
        let mut chars = cluster.chars();
        let base = chars.next()?;
        let variant = chars.next()?;
        if !matches!(variant,'\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
            || chars.next().is_some()
        {
            return None;
        }
        self.candidates_for_char(stack, base).find(|font| {
            ttf_parser::Face::parse(&font.data, font.face_index).is_ok_and(|face| {
                face.glyph_variation_index(base, variant)
                    .is_some_and(|id| id.0 != 0)
            })
        })
    }

    /// 沿 font-family 回退栈寻找包含字符的锁定字体。全都缺字时只允许范围内的字体显示缺字框。
    pub fn resolve_for_char(&self, stack: &[String], ch: char) -> Option<&LoadedFont> {
        self.resolve_for_presentation(stack, ch, None)
    }

    /// 同 [`Self::resolve_for_char`]，但按变体选择符要求的呈现方式跳过不接受该序列的字体
    /// （规则见 [`LoadedFont::accepts_emoji_sequence`]）。栈中没有接受的字体时，与 Blink
    /// 忽略变体选择符的第二轮相同，退回第一个含该字符的字体（锁定字体之外不做系统回退）。
    pub fn resolve_for_presentation(
        &self,
        stack: &[String],
        ch: char,
        presentation: Option<EmojiPresentation>,
    ) -> Option<&LoadedFont> {
        let mut first_loaded: Option<&LoadedFont> = None;
        let mut first_supporting: Option<&LoadedFont> = None;
        for face in self.registered_for_char(stack, ch) {
            first_loaded.get_or_insert(&face.font);
            if !face.supports(ch) {
                continue;
            }
            let Some(presentation) = presentation else {
                return Some(&face.font);
            };
            if face.font.accepts_emoji_sequence(ch, presentation) {
                return Some(&face.font);
            }
            first_supporting.get_or_insert(&face.font);
        }
        first_supporting.or(first_loaded)
    }

    /// 行高的默认度量按空格所匹配的字体计算，不能让仅覆盖标点的分片替代正文。
    pub fn primary_font(&self, stack: &[String]) -> Option<&LoadedFont> {
        self.candidates_for_char(stack, ' ')
            .next()
            .or_else(|| stack.iter().find_map(|fam| self.get(fam)))
    }
}

impl LoadedFont {
    pub(crate) fn windows_color_face(&self) -> Option<skrifa::FontRef<'_>> {
        if !*self.caches.windows_color_metrics.get_or_init(|| {
            self.has_color_table() && crate::glyph_metrics::fontations_routed(&self.data)
        }) {
            return None;
        }
        skrifa::FontRef::from_index(&self.data, self.face_index).ok()
    }

    /// 宿主显式选择的 SFNT 或字体集合字面。每个字面独享派生缓存，避免同一 TTC 的
    /// 两种语言复用字形覆盖或整形结果。设备文件路径和用户字体名不进入文档。
    pub fn device_face(data: Arc<Vec<u8>>, face_index: u32) -> Result<Self, String> {
        if face_index >= ttf_parser::fonts_in_collection(&data).unwrap_or(1)
            || Face::from_slice(&data, face_index).is_none()
        {
            return Err("设备字体或字面索引无效".to_owned());
        }
        Ok(Self {
            family: String::new(),
            data,
            face_index,
            caches: Arc::default(),
            instance: None,
        })
    }

    pub(crate) fn frame_digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let digest = || format!("{:x}", Sha256::digest(self.data.as_slice()));
        let bytes = Arc::downgrade(&self.data);
        let (original, hash) = self.caches.digest.get_or_init(|| (bytes.clone(), digest()));
        if original.ptr_eq(&bytes) {
            hash.clone()
        } else {
            digest()
        }
    }

    /// 构建指定字重（可变字体 `wght` 轴）的 `rustybuzz::Face`。
    /// 匹配得到的实例自带完整的轴坐标，此时忽略 `weight`。
    pub fn rustybuzz_face(&self, weight: u16) -> Option<Face<'_>> {
        let mut face = Face::from_slice(&self.data, self.face_index)?;
        self.apply_variations(&mut face, weight);
        Some(face)
    }

    /// 构建轻量 `ttf_parser::Face` 并设置与 [`Self::rustybuzz_face`] 一致的变体轴坐标，
    /// 用于查询字形包围盒等表信息，避免解析 GSUB/GPOS。
    pub(crate) fn ttf_face(&self, weight: u16) -> Option<ttf_parser::Face<'_>> {
        let mut face = ttf_parser::Face::parse(&self.data, self.face_index).ok()?;
        if face.is_variable() {
            match &self.instance {
                Some(instance) => instance.apply_ttf(&mut face),
                None => {
                    font_match::set_rounded_variation_ttf(
                        &mut face,
                        ttf_parser::Tag::from_bytes(b"wght"),
                        f32::from(weight),
                    );
                }
            }
        }
        Some(face)
    }

    fn apply_variations(&self, face: &mut Face<'_>, weight: u16) {
        if !face.is_variable() {
            return;
        }
        match &self.instance {
            Some(instance) => instance.apply(face),
            None => {
                font_match::set_rounded_variation(
                    face,
                    ttf_parser::Tag::from_bytes(b"wght"),
                    f32::from(weight),
                );
            }
        }
    }

    /// 匹配实例要求的合成粗体（Skia `setEmbolden`）。
    pub fn synthetic_bold(&self) -> bool {
        self.instance.as_ref().is_some_and(|i| i.synthetic_bold)
    }

    /// 匹配实例要求的合成斜体（Skia `setSkewX(-1/4)`）。
    pub fn synthetic_italic(&self) -> bool {
        self.instance.as_ref().is_some_and(|i| i.synthetic_italic)
    }

    /// 把每个 `hmtx` 标称前进加 1 设计单位的探测字体，只在字体含 GPOS 连笔附着
    /// （LookupType 3）时构建。
    ///
    /// HarfBuzz 的连笔附着会用锚点坐标整体改写一部分字形的前进量（RTL 时改写
    /// 后一个字形），这些前进量不再含字体后端给的标称前进。对同一缓冲区用探测字体
    /// 再整形一次，前进量没有随之加 1 的字形就是被改写的字形。
    pub fn advance_probe_face(&self, weight: u16) -> Option<Face<'_>> {
        self.advance_probe()?.face(weight, self.instance.as_deref())
    }

    /// 字体是否含 GPOS 连笔附着（O(1) 缓存判断，避免为检查存在性而解析探测字体）。
    pub(crate) fn has_advance_probe(&self) -> bool {
        self.advance_probe().is_some()
    }

    fn advance_probe(&self) -> Option<&AdvanceProbe> {
        self.caches
            .advance_probe
            .get_or_init(|| AdvanceProbe::shared(&self.data, self.face_index))
            .as_deref()
    }

    /// 按整形输入取「各字形前进是否被连笔附着改写」的位图（下标与整形输出的字形一一对应）。
    /// 字体没有 GPOS 连笔附着时返回 `None`。未命中缓存时用 `probe` 以探测字体整形并比较，
    /// 结果按 `key` 缓存；同一输入的整形输出不变，所以命中与重算逐字节相同。
    pub(crate) fn advance_rewrites(
        &self,
        key: AdvanceProbeKey,
        probe: impl FnOnce(Face<'_>) -> Vec<bool>,
    ) -> Option<Arc<[bool]>> {
        let state = self.advance_probe()?;
        let lock = || {
            state
                .rewritten
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let instance = self.instance.as_deref();
        let axes = instance.map_or_else(Vec::new, |i| {
            i.variations
                .iter()
                .map(|&(t, v)| (t, v.to_bits()))
                .collect()
        });
        let key = (axes, key);
        if let Some(hit) = lock().get(&key) {
            return Some(Arc::clone(hit));
        }
        let flags: Arc<[bool]> = probe(state.face(key.1.weight, instance)?).into();
        let mut memo = lock();
        if memo.len() >= ADVANCE_PROBE_MEMO_LIMIT {
            memo.clear();
        }
        memo.insert(key, Arc::clone(&flags));
        Some(flags)
    }

    /// 计算对齐 Blink `SimpleFontData::PlatformInit` 的垂直度量。
    pub fn metrics(&self, font_size: f64) -> FontMetrics {
        let Some(raw) = *self.caches.raw_metrics.get_or_init(|| {
            let face = ttf_parser::Face::parse(&self.data, self.face_index).ok()?;
            let upem = f64::from(face.units_per_em()).max(1.0);
            // Blink / Skia 规则：若 OS/2 表设置 USE_TYPO_METRICS（fsSelection bit 7）优先用 typo 度量，
            // 否则用 hhea 度量（Google Noto 家族与 Blink 一致）。
            let (raw_asc, raw_desc, raw_gap) = match face.tables().os2 {
                Some(os2) if os2.use_typographic_metrics() => (
                    f64::from(os2.typographic_ascender()),
                    f64::from(-os2.typographic_descender()),
                    f64::from(os2.typographic_line_gap()),
                ),
                _ => (
                    f64::from(face.ascender()),
                    f64::from(-face.descender()),
                    f64::from(face.line_gap()),
                ),
            };
            let (typo_a, typo_d) = face
                .tables()
                .os2
                .map(|os2| {
                    (
                        f64::from(os2.typographic_ascender()),
                        -f64::from(os2.typographic_descender()),
                    )
                })
                .filter(|&(a, d)| a > 0.0 && d >= 0.0)
                .unwrap_or((raw_asc, raw_desc));
            Some(RawFontMetrics {
                upem,
                raw_asc,
                raw_desc,
                raw_gap,
                typo_a,
                typo_d,
            })
        }) else {
            return FontMetrics::fallback(font_size);
        };

        let size = cached_font_size(font_size);
        let scale = size / raw.upem;

        // Blink `FontMetrics::Ascent/Descent/LineSpacing` 对 ascent、descent、line_gap 分别取整；
        // 字号为 0 时三者都是 0，`line-height: normal` 与文本片段高度也是 0。
        let ascent = (raw.raw_asc * scale).round();
        let descent = (raw.raw_desc * scale).round();
        let line_gap = (raw.raw_gap * scale).round();
        let line_height_normal = ascent + descent + line_gap;

        // 字体缓存先按 1/100 px 截断字号。Blink 的 SimpleFontData 把两段 typo
        // 度量按比例归一化到 1 em，再对总高和升部分别取最近的 LayoutUnit。
        // 两段的和不一定是 units_per_em（例如 Noto Serif），降部不能独立取整。
        let em = crate::text::snap_layout_unit(size);
        let em_ascent = if raw.typo_a + raw.typo_d > 0.0 {
            crate::text::snap_layout_unit(raw.typo_a * size / (raw.typo_a + raw.typo_d))
        } else {
            ascent
        };
        // 记录两侧字面内最后一个像素的下标。整数边界本身已在字面外（半开区间）。
        let typo_ascent = em_ascent.ceil() - 1.0;
        let typo_descent = (em - em_ascent).ceil() - 1.0;

        FontMetrics {
            ascent,
            descent,
            line_gap,
            line_height_normal,
            typo_ascent,
            typo_descent,
        }
    }

    /// 读取字体 `OS/2` 表的 `sxHeight`（若缺失或非正则回退测 `'x'` 字形包围盒 `y_max`）
    /// 除以 `units_per_em`，供中西文混排计算从属西文字体的视觉字高比。
    pub fn x_height_ratio(&self) -> Option<f64> {
        *self.caches.x_height_ratio.get_or_init(|| {
            let face = ttf_parser::Face::parse(&self.data, self.face_index).ok()?;
            let upem = f64::from(face.units_per_em());
            if upem <= 0.0 {
                return None;
            }
            let height = face.x_height().filter(|&h| h > 0).or_else(|| {
                face.glyph_bounding_box(face.glyph_index('x')?)
                    .map(|rect| rect.y_max)
            })?;
            (height > 0).then(|| f64::from(height) / upem)
        })
    }

    /// 读取表意参考字形 `'水'`（U+6C34）或 `'〇'`（U+3007）的水平前进除以 `units_per_em`。
    /// 字体不含上述表意字形或前进非正时返回 `None`。
    pub fn ideographic_em_ratio(&self) -> Option<f64> {
        *self.caches.ideographic_em_ratio.get_or_init(|| {
            let face = ttf_parser::Face::parse(&self.data, self.face_index).ok()?;
            let upem = f64::from(face.units_per_em());
            if upem <= 0.0 {
                return None;
            }
            for ch in ['\u{6C34}', '\u{3007}'] {
                if let Some(advance) = face
                    .glyph_index(ch)
                    .filter(|g| g.0 != 0)
                    .and_then(|gid| face.glyph_hor_advance(gid))
                    .filter(|&a| a > 0)
                {
                    return Some(f64::from(advance) / upem);
                }
            }
            None
        })
    }

    /// 跨脚本字体视觉字高协调比例。
    ///
    /// 当 `primary` 是表意主字体（含有效 [`Self::ideographic_em_ratio`]）而 `self` 是回退西文字体
    /// （不含 `'水'` 但有有效 [`Self::x_height_ratio`]），且两者 `x_height_ratio` 均有效时，
    /// 按 `(primary_x_ratio / self_x_ratio).clamp(0.85, 1.15)` 给出温和的视觉字高协调比例；
    /// 无法比较或不适用时返回 `1.0`。
    pub fn harmonized_scale_to(&self, primary: &LoadedFont) -> f64 {
        if Arc::ptr_eq(&self.data, &primary.data) && self.face_index == primary.face_index {
            return 1.0;
        }
        if primary.ideographic_em_ratio().is_none() || self.has_glyph('\u{6C34}') {
            return 1.0;
        }
        let (Some(primary_x), Some(self_x)) = (primary.x_height_ratio(), self.x_height_ratio())
        else {
            return 1.0;
        };
        if !primary_x.is_finite() || !self_x.is_finite() || primary_x <= 0.0 || self_x <= 0.0 {
            return 1.0;
        }
        (primary_x / self_x).clamp(0.85, 1.15)
    }

    /// 字体 cmap 是否含字符 `ch`（BMP 码位走无锁 8 KB 位图，非 BMP 走互斥缓存）。
    #[inline]
    pub fn has_glyph(&self, ch: char) -> bool {
        let cp = ch as u32;
        if cp < 0x1_0000 {
            let bits = self.caches.cmap_bmp.get_or_init(|| {
                let mut table = Box::new([0_u64; 1024]);
                if let Ok(face) = ttf_parser::Face::parse(&self.data, self.face_index) {
                    if let Some(cmap) = face.tables().cmap {
                        for subtable in cmap.subtables {
                            if !subtable.is_unicode() {
                                continue;
                            }
                            subtable.codepoints(|code| {
                                if code < 0x1_0000
                                    && subtable.glyph_index(code).is_some_and(|id| id.0 != 0)
                                {
                                    table[(code >> 6) as usize] |= 1_u64 << (code & 63);
                                }
                            });
                        }
                    }
                }
                table
            });
            return (bits[(cp >> 6) as usize] & (1_u64 << (cp & 63))) != 0;
        }
        let mut glyphs = self
            .caches
            .glyphs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *glyphs.entry(ch).or_insert_with(|| {
            ttf_parser::Face::parse(&self.data, self.face_index)
                .is_ok_and(|face| face.glyph_index(ch).is_some_and(|id| id.0 != 0))
        })
    }

    /// 缓存字体按默认参数（weight=400）整簇整形是否无 `.notdef`，避免对多标量与回退字符重复整形。
    pub(crate) fn can_shape_cluster(&self, cluster: &str, probe: impl FnOnce() -> bool) -> bool {
        if let Some(&hit) = self
            .caches
            .cluster_drawable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(cluster)
        {
            return hit;
        }
        let ok = probe();
        let mut cache = self
            .caches
            .cluster_drawable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() >= CLUSTER_DRAWABLE_CACHE_MAX_ENTRIES {
            cache.clear();
        }
        cache.insert(cluster.to_owned(), ok);
        ok
    }

    /// 零堆分配查询整形结果（字体族名改写为本次注册的名字）。
    pub(crate) fn cached_shape_ref(
        &self,
        hash: u64,
        key: &crate::text::ShapeKeyRef<'_>,
    ) -> Option<crate::text::ShapedRun> {
        let shapes = self
            .caches
            .shapes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = shapes.buckets.get(&hash)?;
        let (_, run) = bucket.iter().find(|(k, _)| k.matches(key))?;
        let mut run = run.clone();
        run.font_family.clone_from(&self.family);
        Some(run)
    }

    /// 记下整形结果；条目数或字节数到上限时先整表清空。单条超过字节上限的不缓存。
    pub(crate) fn store_shape(
        &self,
        hash: u64,
        key: crate::text::ShapeKey,
        run: &crate::text::ShapedRun,
    ) {
        let bytes = key.heap_bytes() + run.heap_bytes();
        if bytes > SHAPE_CACHE_MAX_BYTES {
            return;
        }
        let mut guard = self
            .caches
            .shapes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let shapes = &mut *guard;
        if shapes.entries >= SHAPE_CACHE_MAX_ENTRIES || shapes.bytes + bytes > SHAPE_CACHE_MAX_BYTES
        {
            shapes.buckets.clear();
            shapes.entries = 0;
            shapes.bytes = 0;
        }
        let bucket = shapes.buckets.entry(hash).or_default();
        if let Some((_, old)) = bucket.iter_mut().find(|(k, _)| *k == key) {
            let old_bytes = old.heap_bytes();
            *old = run.clone();
            shapes.bytes = shapes.bytes.saturating_sub(old_bytes) + run.heap_bytes();
        } else {
            bucket.push((key, run.clone()));
            shapes.entries += 1;
            shapes.bytes += bytes;
        }
    }

    /// 零堆分配查询多脚本整段整形结果。
    pub(crate) fn cached_whole_shape_ref(
        &self,
        hash: u64,
        key: &crate::text::WholeShapeKeyRef<'_>,
    ) -> Option<crate::text::ShapedRun> {
        let shapes = self
            .caches
            .whole_shapes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = shapes.buckets.get(&hash)?;
        let (_, run) = bucket.iter().find(|(k, _)| k.matches(key))?;
        let mut run = run.clone();
        run.font_family.clone_from(&self.family);
        Some(run)
    }

    /// 记下多脚本整段整形结果；条目数或字节数达上限时先整表清空。
    pub(crate) fn store_whole_shape(
        &self,
        hash: u64,
        key: crate::text::WholeShapeKey,
        run: &crate::text::ShapedRun,
    ) {
        let bytes = key.heap_bytes() + run.heap_bytes();
        if bytes > SHAPE_CACHE_MAX_BYTES {
            return;
        }
        let mut guard = self
            .caches
            .whole_shapes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let shapes = &mut *guard;
        if shapes.entries >= SHAPE_CACHE_MAX_ENTRIES || shapes.bytes + bytes > SHAPE_CACHE_MAX_BYTES
        {
            shapes.buckets.clear();
            shapes.entries = 0;
            shapes.bytes = 0;
        }
        let bucket = shapes.buckets.entry(hash).or_default();
        if let Some((_, old)) = bucket.iter_mut().find(|(k, _)| *k == key) {
            let old_bytes = old.heap_bytes();
            *old = run.clone();
            shapes.bytes = shapes.bytes.saturating_sub(old_bytes) + run.heap_bytes();
        } else {
            bucket.push((key, run.clone()));
            shapes.entries += 1;
            shapes.bytes += bytes;
        }
    }

    /// 取缓存的预 gamma 字形覆盖率蒙版。
    pub(crate) fn cached_glyph_mask(
        &self,
        key: &crate::glyph_mask::GlyphMaskKey,
    ) -> Option<Arc<crate::glyph_mask::CachedGlyphMask>> {
        self.caches
            .glyph_masks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map
            .get(key)
            .cloned()
    }

    /// 记下预 gamma 字形覆盖率蒙版；条目数或字节数达上限时整表清空。
    pub(crate) fn store_glyph_mask(
        &self,
        key: crate::glyph_mask::GlyphMaskKey,
        mask: Arc<crate::glyph_mask::CachedGlyphMask>,
    ) {
        let bytes = key.heap_bytes() + mask.heap_bytes();
        if bytes > GLYPH_MASK_CACHE_MAX_BYTES {
            return;
        }
        let mut cache = self
            .caches
            .glyph_masks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.map.len() >= GLYPH_MASK_CACHE_MAX_ENTRIES
            || cache.bytes + bytes > GLYPH_MASK_CACHE_MAX_BYTES
        {
            cache.map.clear();
            cache.bytes = 0;
        }
        if let Some(old) = cache.map.insert(key, mask) {
            cache.bytes = cache.bytes.saturating_sub(old.heap_bytes());
        }
        cache.bytes += bytes;
    }

    /// 取缓存的直立竖排字形顶边修正（CSS px）。
    pub(crate) fn cached_vertical_ink_shift(
        &self,
        key: &crate::glyph_mask::VerticalInkKey,
    ) -> Option<f64> {
        self.caches
            .vertical_ink_shifts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .copied()
    }

    /// 记下直立竖排字形顶边修正（CSS px）。
    pub(crate) fn store_vertical_ink_shift(
        &self,
        key: crate::glyph_mask::VerticalInkKey,
        shift: f64,
    ) {
        let mut map = self
            .caches
            .vertical_ink_shifts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() >= VERTICAL_INK_CACHE_MAX_ENTRIES {
            map.clear();
        }
        map.insert(key, shift);
    }

    /// 字体是否带 Skia 支持的彩色表，对齐 Blink
    /// `ColorTableLookup::TypefaceHasAnySupportedColorTable`：含 `sbix`，或成对含
    /// `COLR`+`CPAL`、`CBDT`+`CBLC`。只看整字体的表，不看单个字形，也不把 `SVG ` 算作彩色。
    pub fn has_color_table(&self) -> bool {
        *self.caches.has_color_table.get_or_init(|| {
            let Ok(raw) = ttf_parser::RawFace::parse(&self.data, self.face_index) else {
                return false;
            };
            let has = |tag: &[u8; 4]| {
                let tag = ttf_parser::Tag::from_bytes(tag);
                raw.table_records.into_iter().any(|r| r.tag == tag)
            };
            has(b"sbix") || (has(b"COLR") && has(b"CPAL")) || (has(b"CBDT") && has(b"CBLC"))
        })
    }

    /// 字体能否为 emoji 变体序列 `base` + VS15 / VS16 给出字形，对齐 Blink
    /// `HarfBuzzFontData` 取字形（`harfbuzz_face.cc`）：cmap format 14 收录该序列即接受，
    /// 不论彩色与否；否则须有基字，且整字体有无彩色表（[`Self::has_color_table`]）与
    /// 所求呈现一致——Blink 在此返回 `kUnmatchedVsGlyphId`，让回退继续找下一个字体。
    pub fn accepts_emoji_sequence(&self, base: char, presentation: EmojiPresentation) -> bool {
        let Ok(face) = ttf_parser::Face::parse(&self.data, self.face_index) else {
            return false;
        };
        if face
            .glyph_variation_index(base, presentation.selector())
            .is_some_and(|id| id.0 != 0)
        {
            return true;
        }
        face.glyph_index(base).is_some_and(|id| id.0 != 0)
            && self.has_color_table() == (presentation == EmojiPresentation::Emoji)
    }

    /// 按 Blink `HanKerning::FontData` 探测当前字体在指定方向与语言下的 `halt`/`vhal` 支持及
    /// 句读、冒号、分号、弯引号的字形边界盒类别，并缓存结果（查询零堆分配）。
    pub(crate) fn han_kerning_data(
        &self,
        vertical: bool,
        lang: Option<&str>,
    ) -> HanKerningFontData {
        let lang_str = lang.unwrap_or("");
        {
            let guard = self
                .caches
                .han_kerning
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(&(_, cached)) = guard
                .iter()
                .find(|((v, l), _)| *v == vertical && l.eq_ignore_ascii_case(lang_str))
            {
                return cached;
            }
        }
        let computed = compute_han_kerning_font_data(&self.data, self.face_index, vertical, lang);
        let mut guard = self
            .caches
            .han_kerning
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard
            .iter()
            .any(|((v, l), _)| *v == vertical && l.eq_ignore_ascii_case(lang_str))
        {
            guard.push(((vertical, lang_str.to_ascii_lowercase()), computed));
        }
        computed
    }
}

fn han_punct_class_from_bounds(half_em: f64, start: f64, end: f64) -> HanPunctClass {
    if half_em <= 0.0 {
        return HanPunctClass::Other;
    }
    if end <= half_em {
        HanPunctClass::Close
    } else if start >= half_em {
        HanPunctClass::Open
    } else if (end - start) <= half_em && start >= half_em / 2.0 {
        HanPunctClass::Middle
    } else {
        HanPunctClass::Other
    }
}

fn han_punct_class_from_group(glyphs: &[(u16, f64, f64, f64)]) -> HanPunctClass {
    let mut first: Option<(f64, HanPunctClass)> = None;
    for &(gid, advance, start, end) in glyphs {
        if gid == 0 {
            continue;
        }
        let cls = han_punct_class_from_bounds(advance / 2.0, start, end);
        match first {
            None => first = Some((advance, cls)),
            Some((adv0, cls0)) => {
                if (advance - adv0).abs() > 1e-6 || cls != cls0 {
                    return HanPunctClass::Other;
                }
            }
        }
    }
    first.map_or(HanPunctClass::Other, |(_, cls)| cls)
}

fn compute_han_kerning_font_data(
    data: &[u8],
    face_index: u32,
    vertical: bool,
    lang: Option<&str>,
) -> HanKerningFontData {
    let Some(face) = Face::from_slice(data, face_index) else {
        return HanKerningFontData::default();
    };
    let alt_tag = if vertical {
        ttf_parser::Tag::from_bytes(b"vhal")
    } else {
        ttf_parser::Tag::from_bytes(b"halt")
    };
    let has_alternate_spacing = face
        .tables()
        .gpos
        .is_some_and(|gpos| gpos.features.index(alt_tag).is_some());
    if !has_alternate_spacing {
        return HanKerningFontData::default();
    }
    let chws_tag = if vertical {
        ttf_parser::Tag::from_bytes(b"vchw")
    } else {
        ttf_parser::Tag::from_bytes(b"chws")
    };
    let has_contextual_spacing = face
        .tables()
        .gpos
        .is_some_and(|gpos| gpos.features.index(chws_tag).is_some());

    // 与 Blink `HanKerning::FontData` 相同的 10 个探测字符：
    // 0..4 句读（、。，．）、4 冒号（：）、5 分号（；）、6..8 开弯引号（“‘）、8..10 闭弯引号（”’）。
    const PROBE_CHARS: [char; 10] = ['、', '。', '，', '．', '：', '；', '“', '‘', '”', '’'];
    let mut buffer = UnicodeBuffer::new();
    for (idx, &ch) in PROBE_CHARS.iter().enumerate() {
        buffer.add(ch, idx as u32);
    }
    buffer.set_direction(if vertical {
        HbDirection::TopToBottom
    } else {
        HbDirection::LeftToRight
    });
    buffer.set_script(rustybuzz::script::HAN);
    if let Some(l) = lang {
        if let Ok(hb_lang) = Language::from_str(l) {
            buffer.set_language(hb_lang);
        }
    }
    let output = rustybuzz::shape(&face, &[], buffer);
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();
    if infos.len() != PROBE_CHARS.len() {
        return HanKerningFontData::default();
    }

    let mut metrics: [(u16, f64, f64, f64); 10] = [(0, 0.0, 0.0, 0.0); 10];
    for (idx, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
        if info.cluster as usize != idx {
            return HanKerningFontData::default();
        }
        let gid = info.glyph_id as u16;
        if gid == 0 {
            continue;
        }
        let Some(bbox) = face.glyph_bounding_box(ttf_parser::GlyphId(gid)) else {
            continue;
        };
        let (advance, start, end) = if vertical {
            // HarfBuzz 竖排的 `y_offset` 已含 `-v_origin_y`（y 向上为正）；取反转为向下坐标。
            let adv = f64::from(-pos.y_advance);
            let top = -f64::from(pos.y_offset) - f64::from(bbox.y_max);
            let bottom = -f64::from(pos.y_offset) - f64::from(bbox.y_min);
            (adv, top, bottom)
        } else {
            let adv = f64::from(pos.x_advance);
            let left = f64::from(bbox.x_min) + f64::from(pos.x_offset);
            let right = f64::from(bbox.x_max) + f64::from(pos.x_offset);
            (adv, left, right)
        };
        metrics[idx] = (gid, advance, start, end);
    }

    let type_for_dot = han_punct_class_from_group(&metrics[0..4]);
    let type_for_colon = han_punct_class_from_group(&metrics[4..5]);
    let type_for_semicolon = han_punct_class_from_group(&metrics[5..6]);
    let is_quote_fullwidth = han_punct_class_from_group(&metrics[6..8]) == HanPunctClass::Open
        && han_punct_class_from_group(&metrics[8..10]) == HanPunctClass::Close;

    HanKerningFontData {
        has_alternate_spacing: true,
        has_contextual_spacing,
        is_quote_fullwidth,
        type_for_dot,
        type_for_colon,
        type_for_semicolon,
    }
}

/// 去掉字族名两侧的空白与引号，保留大小写（注册实例族名时用作显示部分）。
pub(crate) fn unquote_family(family: &str) -> &str {
    family.trim().trim_matches('"').trim_matches('\'').trim()
}

/// 字族名的规范形：去引号、去空白、ASCII 小写。注册表、`@font-feature-values` 等
/// 按族查找的地方都用它。
pub(crate) fn normalize_family(family: &str) -> String {
    unquote_family(family).to_ascii_lowercase()
}

/// [`LoadedFont::family`] 对应的源字族名规范形：去掉同族多个字体文件的 `\0n` 后缀与
/// 字体匹配实例的 `\u{1}N` 后缀（见 `font_match`），再规范化。
pub(crate) fn source_family_key(family: &str) -> String {
    let base = family.split(['\0', '\u{1}']).next().unwrap_or(family);
    normalize_family(base)
}

/// Blink 允许的最大字号（`computed_style_constants.h` 的 `kMaximumAllowedFontSize`）：
/// `FontBuilder::SetSize` 把指定字号截到它，过大的字号会让部分平台的字体栈崩溃。
pub const MAXIMUM_ALLOWED_FONT_SIZE: f32 = 10000.0;

/// 有效字号规范化（CSS px）。
/// - 默认 `Exact` 度量后端保留完整双精度字号，仅钳制到 `[0, MAXIMUM_ALLOWED_FONT_SIZE]`；
/// - 归档浏览器对照后端（`DirectWrite` / `FreeType`）模拟 Blink 字体缓存按百分之一 CSS px 向下截断。
pub fn cached_font_size(px: f64) -> f64 {
    if px.is_nan() || px <= 0.0 {
        return 0.0;
    }
    if crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::Exact {
        return px.min(f64::from(MAXIMUM_ALLOWED_FONT_SIZE));
    }
    let px = (px as f32).min(MAXIMUM_ALLOWED_FONT_SIZE);
    f64::from((px * 100.0).floor()) / 100.0
}

/// 字体是否含 GPOS 连笔附着（LookupType 3）。
fn has_cursive_attachment(data: &[u8], face_index: u32) -> bool {
    use ttf_parser::gpos::PositioningSubtable;
    let Ok(face) = ttf_parser::Face::parse(data, face_index) else {
        return false;
    };
    face.tables().gpos.is_some_and(|gpos| {
        gpos.lookups.into_iter().any(|lookup| {
            lookup
                .subtables
                .into_iter::<PositioningSubtable>()
                .any(|sub| matches!(sub, PositioningSubtable::Cursive(_)))
        })
    })
}

/// 构建 [`LoadedFont::advance_probe_face`] 的字体数据（调用方已确认含 GPOS 连笔附着）；
/// 表结构不合法时返回 `None`。
fn advance_probe_data(data: &[u8], face_index: u32) -> Option<Vec<u8>> {
    let raw = ttf_parser::RawFace::parse(data, face_index).ok()?;
    let record = |tag: &[u8; 4]| {
        let tag = ttf_parser::Tag::from_bytes(tag);
        raw.table_records.into_iter().find(|r| r.tag == tag)
    };
    let hhea = record(b"hhea")?;
    let hmtx = record(b"hmtx")?;
    let count_at = usize::try_from(hhea.offset).ok()? + 34;
    let count = usize::from(u16::from_be_bytes(
        data.get(count_at..count_at + 2)?.try_into().ok()?,
    ));
    let start = usize::try_from(hmtx.offset).ok()?;
    if count * 4 > usize::try_from(hmtx.length).ok()? {
        return None;
    }
    let mut probe = data.to_vec();
    for i in 0..count {
        let at = start + i * 4;
        let advance = u16::from_be_bytes(probe.get(at..at + 2)?.try_into().ok()?);
        probe[at..at + 2].copy_from_slice(&advance.saturating_add(1).to_be_bytes());
    }
    Some(probe)
}

/// 预组字符可能没有自己的 cmap 条目，但可由同一字体的基字和附加符号组成。
/// 仅在查表失败且字符可能发生规范分解时试整形，缺少任何一个字形都继续回退。
fn can_shape_decomposition(face: ttf_parser::Face<'_>, ch: char) -> bool {
    let mut buf = UnicodeBuffer::new();
    buf.add(ch, 0);
    let shaped = rustybuzz::shape(&Face::from_face(face), &[], buf);
    let glyphs = shaped.glyph_infos();
    !glyphs.is_empty() && glyphs.iter().all(|g| g.glyph_id != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_collection_uses_requested_face_and_isolates_caches() {
        let sfnt =
            decode_checked(include_bytes!("../tests/corpus/assets/ahem.woff").to_vec()).unwrap();
        assert!(LoadedFont::device_face(Arc::new(sfnt.clone()), 1).is_err());
        // 将两个 SFNT 放进独立的 TTC，表偏移以集合开头为基准。
        let mut ttc = b"ttcf\x00\x01\x00\x00\x00\x00\x00\x02".to_vec();
        let start = 20_u32;
        let second = start + (sfnt.len() as u32).next_multiple_of(4);
        ttc.extend(start.to_be_bytes());
        ttc.extend(second.to_be_bytes());
        for offset in [start, second] {
            ttc.resize(offset as usize, 0);
            let mut bytes = sfnt.clone();
            let count = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
            for table in bytes[12..].chunks_exact_mut(16).take(count) {
                let old = u32::from_be_bytes(table[8..12].try_into().unwrap());
                table[8..12].copy_from_slice(&(old + offset).to_be_bytes());
                if offset == start && &table[..4] == b"cmap" {
                    table[..4].copy_from_slice(b"hide");
                }
            }
            ttc.extend(bytes);
        }
        let bytes = Arc::new(ttc);
        let a = LoadedFont::device_face(bytes.clone(), 0).unwrap();
        let b = LoadedFont::device_face(bytes.clone(), 1).unwrap();
        assert!(!a.has_glyph('A'));
        assert!(b.has_glyph('A'));
        assert!(Arc::ptr_eq(&a.data, &b.data));
        assert!(!Arc::ptr_eq(&a.caches, &b.caches));
        assert!(LoadedFont::device_face(bytes, 2).is_err());
        assert!(LoadedFont::device_face(Arc::new(b"ttcf".to_vec()), 0).is_err());
    }

    #[test]
    fn compressed_package_faces_validate_the_decoded_sfnt_before_reuse() {
        let package = PackageFonts::default();
        let name = Path::new("typeface");
        for source in [
            include_bytes!("../tests/corpus/assets/ahem.woff").as_slice(),
            include_bytes!("../tests/corpus/assets/ahem.woff2").as_slice(),
        ] {
            let compressed = Arc::new(source.to_vec());
            let expected = decode_checked(source.to_vec()).unwrap();
            let (decoded, caches) = package.acquire(name, compressed.clone()).unwrap();
            assert_eq!(*decoded, expected);
            assert!(!Arc::ptr_eq(&compressed, &decoded));
            assert!(package
                .acquire(name, Arc::new(source[..16].to_vec()))
                .is_err());
            let (same, shared) = package.acquire(name, Arc::new(expected)).unwrap();
            assert!(Arc::ptr_eq(&same, &decoded));
            assert!(Arc::ptr_eq(&shared, &caches));
        }
    }

    #[test]
    fn live_package_faces_require_equal_bytes_and_do_not_keep_the_font_alive() {
        let package = PackageFonts::default();
        let name = Path::new("a.ttf");
        let font =
            decode_checked(include_bytes!("../tests/corpus/assets/ahem.woff2").to_vec()).unwrap();
        let (data, caches) = package.acquire(name, Arc::new(font.clone())).unwrap();
        let (same, other) = package.acquire(name, Arc::new(font.clone())).unwrap();
        assert!(Arc::ptr_eq(&same, &data) && Arc::ptr_eq(&other, &caches));
        assert!(package
            .acquire(name, Arc::new(vec![0; font.len()]))
            .is_err());
        let isolated = PackageFonts::default()
            .acquire(name, Arc::new(font.clone()))
            .unwrap();
        assert!(!Arc::ptr_eq(&data, &isolated.0));
        let mut modified = font;
        // 使用等长且同样可读的字体，不能把文件名和长度当成内容身份。
        modified[8] ^= 1;
        let (changed, fresh) = package.acquire(name, Arc::new(modified)).unwrap();
        assert!(!Arc::ptr_eq(&changed, &data) && !Arc::ptr_eq(&fresh, &caches));
        let weak = (Arc::downgrade(&changed), Arc::downgrade(&fresh));
        drop((changed, fresh));
        assert!(weak.0.upgrade().is_none() && weak.1.upgrade().is_none());
    }

    #[test]
    fn digest_is_bound_to_font_bytes_not_a_shared_family_or_cache() {
        let mut registry = FontRegistry::new();
        registry
            .load_bytes(
                "Square",
                include_bytes!("../tests/corpus/assets/ahem.woff2").to_vec(),
            )
            .unwrap();
        let original = registry.get("Square").unwrap();
        let mut replaced = original.clone();
        let hash = original.frame_digest();
        assert_eq!(replaced.frame_digest(), hash);
        Arc::make_mut(&mut replaced.data).push(0);
        assert_ne!(replaced.frame_digest(), hash);
        assert_eq!(original.frame_digest(), hash);
    }

    #[test]
    fn font_cache_preserves_exact_precision_by_default_and_truncates_in_legacy_backends() {
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::Exact,
            || {
                assert_eq!(cached_font_size(14.0 * 1.2), 14.0 * 1.2);
                assert_eq!(cached_font_size(14.375), 14.375);
                assert_eq!(cached_font_size(17.5 * 0.5), 8.75);
                assert_eq!(cached_font_size(1e36), 10000.0);
                assert_eq!(cached_font_size(f64::INFINITY), 10000.0);
            },
        );
        crate::glyph_metrics::with_backend(
            crate::glyph_metrics::GlyphMetricsBackend::FreeType,
            || {
                assert_eq!(cached_font_size(14.0 * 1.2), 16.79);
                assert_eq!(cached_font_size(14.375), 14.37);
                assert_eq!(cached_font_size(16.0 * 1.2), 19.2);
                assert_eq!(cached_font_size(20.0), 20.0);
                // 超大字号截到上限，不溢出成无穷。
                assert_eq!(cached_font_size(1e36), 10000.0);
                assert_eq!(cached_font_size(f64::INFINITY), 10000.0);
            },
        );
    }

    #[test]
    fn source_family_key_strips_instance_suffixes_and_case() {
        assert_eq!(source_family_key("My Font"), "my font");
        assert_eq!(source_family_key("\"My Font\""), "my font");
        assert_eq!(source_family_key("My Font\u{1}12"), "my font");
        assert_eq!(source_family_key("My Font\u{1}12\u{0}1"), "my font");
        assert_eq!(source_family_key("My Font\u{0}3"), "my font");
    }

    /// 不同目录的文档以不同的相对路径引用同一字体文件时，必须命中同一份解码数据，
    /// 否则批处理每遇到一个新目录就多常驻一份字体（内存随目录数线性增长）。
    #[test]
    fn font_cache_shares_one_file_across_path_spellings() {
        let manifest = without_verbatim_prefix(Path::new(env!("CARGO_MANIFEST_DIR")));
        let direct = join_all(&manifest, &["tests", "corpus", "assets", "ahem.woff2"]);
        let detour = join_all(
            &manifest,
            &[
                "tests",
                "corpus",
                "..",
                "..",
                "src",
                "..",
                "tests",
                "corpus",
                "assets",
                "ahem.woff2",
            ],
        );
        // 两种写法必须确实不同，否则下面的共享断言是空转。
        assert_ne!(direct, detour);
        let (a, a_caches) = shared_font_file(&direct).unwrap();
        let (b, b_caches) = shared_font_file(&detour).unwrap();
        if std::env::var_os("FL_FONT_CACHE").is_none_or(|v| v != "0") {
            assert!(Arc::ptr_eq(&a, &b) && Arc::ptr_eq(&a_caches, &b_caches));
        } else {
            assert_eq!(a, b);
        }
    }

    /// canonicalize 失败时的回退键：同一文件的不同字面写法规范化后相同，且不访问文件系统。
    #[test]
    fn lexical_absolute_folds_dot_segments() {
        let base = without_verbatim_prefix(&std::env::temp_dir());
        let plain = join_all(&base, &["fl-no-such-dir", "fonts", "x.ttf"]);
        let detour = join_all(
            &base,
            &[
                "fl-no-such-dir",
                ".",
                "a",
                "b",
                "..",
                "..",
                "fonts",
                ".",
                "x.ttf",
            ],
        );
        assert_ne!(plain, detour);
        assert_eq!(lexical_absolute(&plain), lexical_absolute(&detour));
        assert_eq!(lexical_absolute(&detour), plain);
        // 根之上的 `..` 停在根。
        let root: PathBuf = base
            .components()
            .take_while(|c| !matches!(c, Component::Normal(_)))
            .collect();
        assert_eq!(
            lexical_absolute(&join_all(&root, &["..", "..", "y"])),
            root.join("y")
        );
    }

    /// 逐段拼接，不依赖 `/` 在各平台、各前缀下是否被当作分隔符。
    fn join_all(base: &Path, parts: &[&str]) -> PathBuf {
        let mut out = base.to_path_buf();
        for part in parts {
            out.push(part);
        }
        out
    }

    /// Windows 上 `CARGO_MANIFEST_DIR` 可能是 `\\?\D:\...` 这样的逐字路径：其中 `..` 不被系统解析，
    /// 测试先换成等价的普通盘符路径再拼 `..`。其他平台原样返回。
    fn without_verbatim_prefix(path: &Path) -> PathBuf {
        let mut components = path.components();
        if let Some(Component::Prefix(prefix)) = components.next() {
            if let std::path::Prefix::VerbatimDisk(drive) = prefix.kind() {
                let mut out = PathBuf::from(format!("{}:\\", char::from(drive)));
                out.extend(components.filter(|c| !matches!(c, Component::RootDir)));
                return out;
            }
        }
        path.to_path_buf()
    }

    #[test]
    #[ignore = "需要 conformance/fonts/files 中的锁定字体"]
    fn fallback_checks_the_whole_decomposition() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
        let mut fonts = FontRegistry::new();
        fonts.load_file("kr", &dir.join("NotoSansKR.ttf")).unwrap();
        fonts
            .load_file("serif", &dir.join("NotoSerif.ttf"))
            .unwrap();
        let stack = ["kr".to_owned(), "serif".to_owned()];
        let kr = fonts.get("kr").unwrap();
        assert!(!kr.has_glyph('ź') && kr.has_glyph('z') && kr.has_glyph('\u{301}'));
        assert!(!kr.has_glyph('ą') && kr.has_glyph('a') && !kr.has_glyph('\u{328}'));
        for (ch, expected) in [('ź', "kr"), ('ą', "serif"), ('Ł', "serif")] {
            assert_eq!(fonts.resolve_for_char(&stack, ch).unwrap().family, expected);
        }
        // 同名字体被替换后，不能沿用之前的阴性缓存。
        fonts.load_file("kr", &dir.join("NotoSerif.ttf")).unwrap();
        assert_eq!(fonts.resolve_for_char(&stack, 'ą').unwrap().family, "kr");
    }

    #[test]
    fn emoji_variation_sequences_need_an_emoji_base() {
        use EmojiPresentation::{Emoji, Text};
        assert!(EmojiPresentation::sequences_of_cluster("\u{263A}").is_empty());
        assert_eq!(
            EmojiPresentation::sequences_of_cluster("\u{263A}\u{FE0E}"),
            [('\u{263A}', Text)]
        );
        // 键帽：`#` 有 Emoji 属性。
        assert_eq!(
            EmojiPresentation::sequences_of_cluster("#\u{FE0F}\u{20E3}"),
            [('#', Emoji)]
        );
        // ZWJ 组合里的序列跟在中间的基字后面，不归首字。
        assert_eq!(
            EmojiPresentation::sequences_of_cluster(
                "\u{1F469}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F468}"
            ),
            [('\u{2764}', Emoji)]
        );
        // 非 emoji 字符（拉丁字母、U+2192 右箭头）后的 VS16 不是 emoji 变体序列（Blink `IsEmojiVariationSequence`）。
        assert!(EmojiPresentation::sequences_of_cluster("A\u{FE0F}").is_empty());
        assert!(EmojiPresentation::sequences_of_cluster("\u{2192}\u{FE0F}").is_empty());
    }

    #[test]
    #[ignore = "需要 conformance/fonts/files 中的锁定字体"]
    fn variation_selectors_pick_fonts_by_color_glyph_in_either_stack_order() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
        let mut fonts = FontRegistry::new();
        fonts
            .load_file("color", &dir.join("NotoColorEmoji.ttf"))
            .unwrap();
        fonts.load_file("mono", &dir.join("NotoEmoji.ttf")).unwrap();
        let color = fonts.get("color").unwrap();
        let mono = fonts.get("mono").unwrap();
        // Blink 只看整字体有无彩色表：COLRv1 字体按彩色字体处理，单色字体没有彩色表。
        assert!(color.has_color_table() && !mono.has_color_table());
        // cmap format 14 只收录 VS16；VS15 序列靠「有基字且整字体无彩色表」匹配。
        assert!(color.accepts_emoji_sequence('\u{2764}', EmojiPresentation::Emoji));
        assert!(!color.accepts_emoji_sequence('\u{2764}', EmojiPresentation::Text));
        assert!(mono.accepts_emoji_sequence('\u{2764}', EmojiPresentation::Text));
        assert!(!mono.accepts_emoji_sequence('\u{2764}', EmojiPresentation::Emoji));

        for stack in [["color", "mono"], ["mono", "color"]] {
            let stack = stack.map(str::to_owned);
            let first = stack[0].as_str();
            let pick = |p| {
                fonts
                    .resolve_for_presentation(&stack, '\u{263A}', p)
                    .unwrap()
                    .family
                    .clone()
            };
            // 没有变体选择符：取栈中第一个有字形的字体，不看彩色与否。
            assert_eq!(pick(None), first);
            assert_eq!(pick(Some(EmojiPresentation::Text)), "mono");
            assert_eq!(pick(Some(EmojiPresentation::Emoji)), "color");
        }

        // 栈里没有符合呈现方式的字体时，退回第一个有字形的字体。
        let only_color = ["color".to_owned()];
        let font =
            fonts.resolve_for_presentation(&only_color, '\u{263A}', Some(EmojiPresentation::Text));
        assert_eq!(font.unwrap().family, "color");
    }

    #[test]
    fn han_punct_class_from_bounds_covers_open_close_middle_and_other() {
        assert_eq!(
            han_punct_class_from_bounds(500.0, 50.0, 480.0),
            HanPunctClass::Close
        );
        assert_eq!(
            han_punct_class_from_bounds(500.0, 520.0, 950.0),
            HanPunctClass::Open
        );
        assert_eq!(
            han_punct_class_from_bounds(500.0, 300.0, 700.0),
            HanPunctClass::Middle
        );
        assert_eq!(
            han_punct_class_from_bounds(500.0, 200.0, 800.0),
            HanPunctClass::Other
        );
    }

    #[test]
    #[ignore = "需要 conformance/fonts/files 中的锁定字体"]
    fn han_kerning_font_data_matches_blink_glyph_bounds() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
        let mut fonts = FontRegistry::new();
        fonts.load_file("sc", &dir.join("NotoSansSC.ttf")).unwrap();
        fonts.load_file("hk", &dir.join("NotoSansHK.ttf")).unwrap();
        fonts.load_file("jp", &dir.join("NotoSansJP.ttf")).unwrap();
        fonts
            .load_file("serif", &dir.join("NotoSerif.ttf"))
            .unwrap();

        let sc = fonts.get("sc").unwrap();
        let sc_h = sc.han_kerning_data(false, Some("zh-CN"));
        assert!(sc_h.has_alternate_spacing && sc_h.is_quote_fullwidth);
        assert_eq!(sc_h.type_for_dot, HanPunctClass::Close);
        assert_eq!(sc_h.type_for_colon, HanPunctClass::Close);
        assert_eq!(sc_h.type_for_semicolon, HanPunctClass::Close);
        let sc_v = sc.han_kerning_data(true, Some("zh-CN"));
        assert!(sc_v.has_alternate_spacing);
        assert_eq!(sc_v.type_for_colon, HanPunctClass::Other);
        assert_eq!(sc_v.type_for_semicolon, HanPunctClass::Other);

        let hk = fonts.get("hk").unwrap();
        let hk_h = hk.han_kerning_data(false, Some("zh-HK"));
        assert!(hk_h.has_alternate_spacing && hk_h.is_quote_fullwidth);
        assert_eq!(hk_h.type_for_dot, HanPunctClass::Middle);
        assert_eq!(hk_h.type_for_colon, HanPunctClass::Middle);
        assert_eq!(hk_h.type_for_semicolon, HanPunctClass::Middle);
        let hk_v = hk.han_kerning_data(true, Some("zh-HK"));
        assert!(hk_v.has_alternate_spacing);
        assert_eq!(hk_v.type_for_colon, HanPunctClass::Other);
        assert_eq!(hk_v.type_for_semicolon, HanPunctClass::Other);

        let jp = fonts.get("jp").unwrap();
        let jp_v = jp.han_kerning_data(true, Some("ja"));
        assert!(jp_v.has_alternate_spacing);
        assert_eq!(jp_v.type_for_colon, HanPunctClass::Middle);
        assert_eq!(jp_v.type_for_semicolon, HanPunctClass::Other);

        let serif = fonts.get("serif").unwrap();
        assert!(
            !serif
                .han_kerning_data(false, Some("en"))
                .has_alternate_spacing
        );
    }

    /// 查找 SFNT 表目录中指定标签的 `(offset, length)`。
    fn sfnt_table_range(sfnt: &[u8], tag: &[u8; 4]) -> (usize, usize) {
        let count = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
        for table in sfnt[12..].chunks_exact(16).take(count) {
            if &table[..4] == tag {
                let offset = u32::from_be_bytes(table[8..12].try_into().unwrap()) as usize;
                let length = u32::from_be_bytes(table[12..16].try_into().unwrap()) as usize;
                return (offset, length);
            }
        }
        panic!("SFNT 缺少表 {:?}", std::str::from_utf8(tag));
    }

    /// 改写 SFNT `OS/2` 表的 `sxHeight`（version ≥ 2，位于表内偏移 86..88）。
    fn patch_os2_x_height(sfnt: &mut [u8], sx_height: i16) {
        let (offset, length) = sfnt_table_range(sfnt, b"OS/2");
        assert!(length >= 88);
        sfnt[offset + 86..offset + 88].copy_from_slice(&sx_height.to_be_bytes());
    }

    /// 将 SFNT 表目录中指定标签重命名为 `replacement`（保持目录字母序不变）。
    fn rename_sfnt_table(sfnt: &mut [u8], tag: &[u8; 4], replacement: &[u8; 4]) {
        let count = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
        for table in sfnt[12..].chunks_exact_mut(16).take(count) {
            if &table[..4] == tag {
                table[..4].copy_from_slice(replacement);
                return;
            }
        }
        panic!("SFNT 缺少表 {:?}", std::str::from_utf8(tag));
    }

    /// 将 cmap format 4 中恰好覆盖单码位 `from` 的段移到 `to`（保持段表有序，使 `from` 缺字）。
    fn shift_cmap_single_codepoint(sfnt: &mut [u8], from: u16, to: u16) {
        let (offset, length) = sfnt_table_range(sfnt, b"cmap");
        let cmap = &mut sfnt[offset..offset + length];
        let sub_offset = u32::from_be_bytes(cmap[8..12].try_into().unwrap()) as usize;
        let sub = &mut cmap[sub_offset..];
        assert_eq!(u16::from_be_bytes([sub[0], sub[1]]), 4);
        let seg_count = usize::from(u16::from_be_bytes([sub[6], sub[7]])) / 2;
        for i in 0..seg_count {
            let end_at = 14 + 2 * i;
            let start_at = 16 + 2 * seg_count + 2 * i;
            let end = u16::from_be_bytes([sub[end_at], sub[end_at + 1]]);
            let start = u16::from_be_bytes([sub[start_at], sub[start_at + 1]]);
            if start == from && end == from {
                sub[end_at..end_at + 2].copy_from_slice(&to.to_be_bytes());
                sub[start_at..start_at + 2].copy_from_slice(&to.to_be_bytes());
                return;
            }
        }
        panic!("cmap 中未找到单码位段 U+{from:04X}");
    }

    /// 改写 SFNT `hmtx` 表中指定字形的水平前进宽度。
    fn patch_hmtx_advance(sfnt: &mut [u8], glyph_id: u16, advance: u16) {
        let (offset, length) = sfnt_table_range(sfnt, b"hmtx");
        let at = usize::from(glyph_id) * 4;
        assert!(at + 2 <= length);
        sfnt[offset + at..offset + at + 2].copy_from_slice(&advance.to_be_bytes());
    }

    #[test]
    fn cross_script_metric_ratios_and_harmonized_scale_bounds() {
        let base_sfnt =
            decode_checked(include_bytes!("../tests/corpus/assets/ahem.woff").to_vec()).unwrap();
        let make_font = |bytes: Vec<u8>| LoadedFont::device_face(Arc::new(bytes), 0).unwrap();

        // Ahem 原始 upem=1000、OS/2 sxHeight=800、'水'/'〇' 前进均为 1000。
        let base = make_font(base_sfnt.clone());
        assert_eq!(base.x_height_ratio(), Some(0.8));
        assert_eq!(base.ideographic_em_ratio(), Some(1.0));

        // OS/2 的 sxHeight 非正或表缺失时，回退到 'x' 字形包围盒 y_max / upem（800 / 1000）。
        let mut zero_sx = base_sfnt.clone();
        patch_os2_x_height(&mut zero_sx, 0);
        assert_eq!(make_font(zero_sx).x_height_ratio(), Some(0.8));

        let mut no_os2 = base_sfnt.clone();
        rename_sfnt_table(&mut no_os2, b"OS/2", b"NO02");
        assert_eq!(make_font(no_os2).x_height_ratio(), Some(0.8));

        // 缺 '水' 但含 '〇' 时，ideographic_em_ratio 回退读取 '〇' 的水平前进。
        let mut only_zero = base_sfnt.clone();
        shift_cmap_single_codepoint(&mut only_zero, 0x6C34, 0x6C35);
        let zero_gid = ttf_parser::Face::parse(&only_zero, 0)
            .unwrap()
            .glyph_index('\u{3007}')
            .unwrap()
            .0;
        patch_hmtx_advance(&mut only_zero, zero_gid, 900);
        let only_zero_font = make_font(only_zero);
        assert!(!only_zero_font.has_glyph('\u{6C34}'));
        assert_eq!(only_zero_font.ideographic_em_ratio(), Some(0.9));

        // 表意主字体（含 '水'，x_height_ratio = 0.54）与西文回退字体（不含 '水' / '〇'）。
        let mut primary_bytes = base_sfnt.clone();
        patch_os2_x_height(&mut primary_bytes, 540);
        let primary = make_font(primary_bytes);
        assert_eq!(primary.x_height_ratio(), Some(0.54));

        let make_latin = |sx_height: i16| {
            let mut bytes = base_sfnt.clone();
            patch_os2_x_height(&mut bytes, sx_height);
            shift_cmap_single_codepoint(&mut bytes, 0x6C34, 0x6C35);
            shift_cmap_single_codepoint(&mut bytes, 0x3007, 0x3008);
            make_font(bytes)
        };

        // 区间内按 primary_x / self_x 精确协调（0.54 / 0.50 = 1.08）。
        let latin_mid = make_latin(500);
        assert_eq!(latin_mid.ideographic_em_ratio(), None);
        assert_eq!(latin_mid.x_height_ratio(), Some(0.5));
        assert!((latin_mid.harmonized_scale_to(&primary) - 1.08).abs() < 1e-12);

        // 超过上限时钳制到 1.15（0.54 / 0.35 ≈ 1.543 → 1.15）。
        let latin_small_x = make_latin(350);
        assert_eq!(latin_small_x.harmonized_scale_to(&primary), 1.15);

        // 低于下限时钳制到 0.85（0.54 / 0.75 = 0.72 → 0.85）。
        let latin_large_x = make_latin(750);
        assert_eq!(latin_large_x.harmonized_scale_to(&primary), 0.85);

        // 主字体不含表意字形时不做协调，返回 1.0。
        assert_eq!(latin_small_x.harmonized_scale_to(&latin_mid), 1.0);
        // 回退字体含 '水' 或与主字体相同时返回 1.0。
        let mut other_cjk_bytes = base_sfnt.clone();
        patch_os2_x_height(&mut other_cjk_bytes, 500);
        let other_cjk = make_font(other_cjk_bytes);
        assert_eq!(other_cjk.harmonized_scale_to(&primary), 1.0);
        assert_eq!(primary.harmonized_scale_to(&primary), 1.0);
    }
}
