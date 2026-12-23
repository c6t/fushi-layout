//! 媒体查询（Media Queries 4/5，对齐 Blink `MediaQueryParser` / `MediaQueryEvaluator`，Chrome 158）。
//!
//! - 媒体查询列表按逗号取并集；单条查询非法时只有它变成 `not all`，其余照常；
//! - `[not | only]? <media-type> [and <media-condition-without-or>]?` 或 `<media-condition>`；
//! - 未知媒体类型合法但不命中；`not`、`and`、`or`、`only`、`layer` 不能作媒体类型；
//! - 未知特性、类型不符的取值、对离散特性用 `min-` / `max-` 都是 unknown（三值逻辑，顶层视为假）；
//! - 长度里的 `em` / `rem` / `ex` / `ch` 按初始字号（16px）计算，与根元素字号无关；
//!
//! 环境取自 [`MediaEnv`]。对照时它必须与参考端（Linux x64 Chrome for Testing，`--headless=new`，
//! 只用 `Emulation.setDeviceMetricsOverride` 设视口与 DPR，不调 `setEmulatedMedia`）一致，
//! 见 [`MediaEnv::reference`]。

#[path = "media_text.rs"]
mod text;

use super::query_cond::{
    compare_discrete, compare_range, function_parts, paren_inner, parse_feature, parse_tokens,
    Cond, Feature, Kleene,
};
use super::{split_top_level, split_top_level_ws};
use crate::css_math::LengthContext;

/// 宿主上报的指针精度和悬停能力。第一项为主指针，其余参与 any-pointer 与 any-hover。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pointer {
    Fine,
    FineHover,
    Coarse,
    CoarseHover,
}

impl Pointer {
    fn fine(self) -> bool {
        matches!(self, Self::Fine | Self::FineHover)
    }
    fn hover(self) -> bool {
        matches!(self, Self::FineHover | Self::CoarseHover)
    }
}

/// 不记录设备标识，也不按操作系统猜测。省略时与无输入设备的参考环境一致。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Pointers {
    primary: Option<Pointer>,
    fine: bool,
    coarse: bool,
    hover: bool,
}

thread_local! {
    static FILE_POINTERS: std::cell::Cell<Pointers> = const { std::cell::Cell::new(Pointers::NONE) };
}

impl Pointers {
    /// 为当前线程的文件渲染提供输入设备。嵌套调用和异常退出后恢复前值，
    /// 包宿主仍以各自 View 提供的能力为准。脚本布局对象在创建时复制本次设置。
    pub fn with_file_input<T>(self, render: impl FnOnce() -> T) -> T {
        struct Restore(Pointers);
        impl Drop for Restore {
            fn drop(&mut self) {
                FILE_POINTERS.set(self.0);
            }
        }
        let _restore = Restore(FILE_POINTERS.replace(self));
        render()
    }

    pub(crate) fn file_input() -> Self {
        FILE_POINTERS.get()
    }

    pub const NONE: Self = Self {
        primary: None,
        fine: false,
        coarse: false,
        hover: false,
    };
    pub fn new(devices: &[Pointer]) -> Self {
        Self {
            primary: devices.first().copied(),
            fine: devices.iter().any(|p| p.fine()),
            coarse: devices.iter().any(|p| !p.fine()),
            hover: devices.iter().any(|p| p.hover()),
        }
    }
}

/// 媒体查询求值环境。除视口外的字段描述参考端「设备」的能力与用户偏好。
#[derive(Debug, Clone, PartialEq)]
pub struct MediaEnv {
    /// 布局视口宽高（CSS px）。
    pub width: f64,
    pub height: f64,
    /// 设备像素比（`resolution` 以 dppx 计）。
    pub device_pixel_ratio: f64,
    /// 屏幕尺寸（`device-width` / `device-height`）。
    pub device_width: f64,
    pub device_height: f64,
    /// 媒体类型：`screen` 或 `print`。
    pub media_type: &'static str,
    /// `prefers-color-scheme: dark`。注意：矩阵主题只经注入样式表改 `color-scheme`
    /// 属性，参考端不仿真这项偏好，所以对照时恒为假。
    pub prefers_dark: bool,
    /// `prefers-reduced-motion: reduce`。
    pub reduced_motion: bool,
    /// `prefers-reduced-transparency: reduce`。
    pub reduced_transparency: bool,
    /// `prefers-contrast`：`no-preference` / `more` / `less` / `custom`。
    pub contrast: &'static str,
    /// `forced-colors: active`。
    pub forced_colors: bool,
    /// 主指针：`none` / `coarse` / `fine`；`hover` 为主指针能否悬停。
    pub pointer: &'static str,
    pub hover: bool,
    /// 全部指针中存在的精度（`any-pointer`）与是否有能悬停的指针（`any-hover`）。
    pub any_pointer_fine: bool,
    pub any_pointer_coarse: bool,
    pub any_hover: bool,
    /// 每个颜色分量的位数（`color`）、单色位数（`monochrome`）。
    pub color_bits: u32,
    pub monochrome_bits: u32,
    /// `color-gamut` 覆盖到的最大色域：`srgb` / `p3` / `rec2020`。
    pub color_gamut: &'static str,
    /// `dynamic-range` / `video-dynamic-range: high`。
    pub high_dynamic_range: bool,
    /// `display-mode`。
    pub display_mode: &'static str,
    /// `scripting`：`none` / `initial-only` / `enabled`。
    pub scripting: &'static str,
    /// `update`：`none` / `slow` / `fast`。
    pub update: &'static str,
}

/// 参考端（`--headless=new`）的默认屏幕尺寸（CSS px），`device-width` / `device-height` 取它。
const HEADLESS_SCREEN: [f64; 2] = [800., 600.];

impl MediaEnv {
    pub(crate) fn with_pointers(mut self, p: Pointers) -> Self {
        self.pointer = match p.primary {
            None => "none",
            Some(device) if device.fine() => "fine",
            Some(_) => "coarse",
        };
        self.hover = p.primary.is_some_and(Pointer::hover);
        self.any_pointer_fine = p.fine;
        self.any_pointer_coarse = p.coarse;
        self.any_hover = p.hover;
        self
    }

    /// 对照参考端的环境：Linux x64 Chrome for Testing 158，`--headless=new`。
    ///
    /// - 视口、DPR 来自 `Emulation.setDeviceMetricsOverride`（`mobile: false`），未传
    ///   `screenWidth/Height`：屏幕尺寸保持无头模式的默认屏幕 800×600，与视口无关（CfT 158 实测：
    ///   视口 1920×1080 与 360×640 下 `screen.width` / `height` 都是 800 / 600，
    ///   `(min-device-width: 800px)` 命中、`(min-device-width: 801px)` 不命中，
    ///   `(device-aspect-ratio: 4/3)` 命中）；
    /// - 无头 Linux（Ozone headless）没有任何输入设备：`pointer` / `any-pointer` 为 `none`，
    ///   `hover` / `any-hover` 为 `none`（Windows 本机 Chrome 有鼠标，会是 `fine` / `hover`，
    ///   因此本地 Windows 参考与 CI 在这些特性上不一致，以 CI 为准）；
    /// - 未调 `Emulation.setEmulatedMedia`：媒体类型 `screen`，各项用户偏好为默认值，
    ///   `prefers-color-scheme` 为 `light`（与矩阵主题无关）；
    /// - 无头屏幕为 sRGB、8 位色深、非 HDR。
    pub fn reference(width: f64, height: f64, device_pixel_ratio: f64) -> Self {
        MediaEnv {
            width,
            height,
            device_pixel_ratio,
            device_width: HEADLESS_SCREEN[0],
            device_height: HEADLESS_SCREEN[1],
            media_type: "screen",
            prefers_dark: false,
            reduced_motion: false,
            reduced_transparency: false,
            contrast: "no-preference",
            forced_colors: false,
            pointer: "none",
            hover: false,
            any_pointer_fine: false,
            any_pointer_coarse: false,
            any_hover: false,
            color_bits: 8,
            monochrome_bits: 0,
            color_gamut: "srgb",
            high_dynamic_range: false,
            display_mode: "browser",
            scripting: "enabled",
            update: "fast",
        }
    }

    /// 媒体查询里的相对长度：初始字号 16px，视口单位按视口。
    fn length_ctx(&self) -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: self.width,
            viewport_h: self.height,
            percent_base: None,
        }
    }
}

/// 一条媒体查询。
#[derive(Debug, Clone, PartialEq)]
struct MediaQuery {
    negated: bool,
    /// `None` 等同 `all`。
    media_type: Option<String>,
    condition: Option<Cond<Feature>>,
}

/// 已解析的媒体查询列表（`@media`、`@import`、`<style media>` / `<link media>` 共用）。
#[derive(Debug, Clone, PartialEq)]
pub struct MediaQueryList {
    /// 每项为 `None` 表示该查询非法（`not all`）。空列表恒真。
    queries: Vec<Option<MediaQuery>>,
}

impl MediaQueryList {
    pub fn parse(text: &str) -> Self {
        let source = text::Source::new(text);
        MediaQueryList {
            queries: source.queries().map(parse_query).collect(),
        }
    }

    /// CSSOM 的媒体查询列表序列化，保留子句顺序和未识别条件。
    pub(crate) fn serialize(text: &str, env: &MediaEnv) -> String {
        text::serialize(text, env)
    }

    pub fn matches(&self, env: &MediaEnv) -> bool {
        self.queries.is_empty()
            || self
                .queries
                .iter()
                .any(|q| q.as_ref().is_some_and(|q| eval_query(q, env)))
    }
}

fn media_leaf(token: &str) -> Option<Option<Feature>> {
    // 函数式 general-enclosed（如 `foo(1)`）合法，求值 unknown。
    if function_parts(token).is_some() {
        return Some(None);
    }
    Some(paren_inner(token).and_then(parse_feature))
}

fn parse_query(text: &str) -> Option<MediaQuery> {
    let tokens = split_top_level_ws(text.trim_ascii());
    let first = *tokens.first()?;
    if text::group(first)
        || first.eq_ignore_ascii_case("not") && tokens.get(1).is_some_and(|t| text::group(t))
    {
        let cond = parse_tokens(&tokens, true, &mut media_leaf, 0)?;
        return Some(MediaQuery {
            negated: false,
            media_type: None,
            condition: Some(cond),
        });
    }
    let mut rest = tokens.as_slice();
    let mut negated = false;
    if first.eq_ignore_ascii_case("not") || first.eq_ignore_ascii_case("only") {
        negated = first.eq_ignore_ascii_case("not");
        rest = &rest[1..];
    }
    let ty = text::media_type(rest.first()?)?;
    if ["not", "and", "or", "only", "layer"]
        .iter()
        .any(|k| ty.eq_ignore_ascii_case(k))
    {
        return None;
    }
    rest = &rest[1..];
    let condition = match rest {
        [] => None,
        [and, tail @ ..] if and.eq_ignore_ascii_case("and") && !tail.is_empty() => {
            Some(parse_tokens(tail, false, &mut media_leaf, 0)?)
        }
        _ => return None,
    };
    Some(MediaQuery {
        negated,
        media_type: Some(ty),
        condition,
    })
}

fn eval_query(q: &MediaQuery, env: &MediaEnv) -> bool {
    let type_ok = match q.media_type.as_deref() {
        None | Some("all") => Kleene::True,
        Some(t) => Kleene::from_bool(t == env.media_type),
    };
    let cond = q
        .condition
        .as_ref()
        .map_or(Kleene::True, |c| c.eval(&mut |f| eval_feature(f, env)));
    let mut v = type_ok.and(cond);
    if q.negated {
        v = v.not();
    }
    v.is_true()
}

fn eval_feature(f: &Feature, env: &MediaEnv) -> Kleene {
    let ctx = env.length_ctx();
    let mut integer = |v: &str| text::value::integer(v, ctx);
    let mut scalar = |v: &str| text::value::feature_number(v, ctx);
    let length = |actual| text::value::compare_length(f, actual, ctx);
    let ratio = |w, h| text::value::compare_ratio(f, w, h, ctx);
    match f.name.as_str() {
        "width" => length(env.width),
        "height" => length(env.height),
        "device-width" => length(env.device_width),
        "device-height" => length(env.device_height),
        "aspect-ratio" => ratio(env.width, env.height),
        "device-aspect-ratio" => ratio(env.device_width, env.device_height),
        "resolution" => compare_range(env.device_pixel_ratio, f, &mut |v| {
            text::value::resolution(v, ctx)
        }),
        // 旧前缀：只接受 min-/max- 或等值，值是不带单位的数。
        "-webkit-device-pixel-ratio" => {
            if f.range_syntax {
                return Kleene::Unknown;
            }
            compare_range(env.device_pixel_ratio, f, &mut scalar)
        }
        "color" => compare_range(f64::from(env.color_bits), f, &mut integer),
        "color-index" => compare_range(0., f, &mut integer),
        "monochrome" => compare_range(f64::from(env.monochrome_bits), f, &mut integer),
        "horizontal-viewport-segments" | "vertical-viewport-segments" => {
            compare_range(1., f, &mut integer)
        }
        "grid" | "-webkit-transform-3d" => {
            if f.prefixed || f.range_syntax {
                return Kleene::Unknown;
            }
            let actual = if f.name == "grid" { 0. } else { 1. };
            compare_range(actual, f, &mut |v| {
                scalar(v).filter(|n| *n == 0. || *n == 1.)
            })
        }
        "orientation" => {
            let cur = if env.height >= env.width {
                "portrait"
            } else {
                "landscape"
            };
            compare_discrete(f, &["portrait", "landscape"], cur, "")
        }
        "prefers-color-scheme" => compare_discrete(
            f,
            &["light", "dark"],
            if env.prefers_dark { "dark" } else { "light" },
            // 布尔上下文恒真（两个取值都不是 none）。
            "",
        ),
        "prefers-reduced-motion" => compare_discrete(
            f,
            &["no-preference", "reduce"],
            if env.reduced_motion {
                "reduce"
            } else {
                "no-preference"
            },
            "no-preference",
        ),
        "prefers-reduced-transparency" => compare_discrete(
            f,
            &["no-preference", "reduce"],
            if env.reduced_transparency {
                "reduce"
            } else {
                "no-preference"
            },
            "no-preference",
        ),
        "prefers-contrast" => compare_discrete(
            f,
            &["no-preference", "more", "less", "custom"],
            env.contrast,
            "no-preference",
        ),
        "forced-colors" => compare_discrete(
            f,
            &["none", "active"],
            if env.forced_colors { "active" } else { "none" },
            "none",
        ),
        "hover" => compare_discrete(
            f,
            &["none", "hover"],
            if env.hover { "hover" } else { "none" },
            "none",
        ),
        "any-hover" => compare_discrete(
            f,
            &["none", "hover"],
            if env.any_hover { "hover" } else { "none" },
            "none",
        ),
        "pointer" => compare_discrete(f, &["none", "coarse", "fine"], env.pointer, "none"),
        "any-pointer" => {
            // 多个指针时 `any-pointer` 对每种存在的精度都为真。
            if f.prefixed || f.range_syntax {
                return Kleene::Unknown;
            }
            let has = |v: &str| match v {
                "fine" => env.any_pointer_fine,
                "coarse" => env.any_pointer_coarse,
                _ => !env.any_pointer_fine && !env.any_pointer_coarse,
            };
            match f.cmps.as_slice() {
                [] => Kleene::from_bool(env.any_pointer_fine || env.any_pointer_coarse),
                [(_, v)] => {
                    let v = v.trim().to_ascii_lowercase();
                    if !["none", "coarse", "fine"].contains(&v.as_str()) {
                        return Kleene::Unknown;
                    }
                    Kleene::from_bool(has(&v))
                }
                _ => Kleene::Unknown,
            }
        }
        "color-gamut" => {
            if f.prefixed || f.range_syntax {
                return Kleene::Unknown;
            }
            let rank = |g: &str| match g {
                "srgb" => Some(0),
                "p3" => Some(1),
                "rec2020" => Some(2),
                _ => None,
            };
            match f.cmps.as_slice() {
                [] => Kleene::True,
                [(_, v)] => match rank(v.trim().to_ascii_lowercase().as_str()) {
                    Some(r) => Kleene::from_bool(rank(env.color_gamut).unwrap_or(0) >= r),
                    None => Kleene::Unknown,
                },
                _ => Kleene::Unknown,
            }
        }
        "dynamic-range" | "video-dynamic-range" => {
            if f.prefixed || f.range_syntax {
                return Kleene::Unknown;
            }
            match f.cmps.as_slice() {
                // 布尔上下文非法（离散特性没有「假」值时 Blink 判 unknown 之外的真）。
                [] => Kleene::True,
                [(_, v)] => match v.trim().to_ascii_lowercase().as_str() {
                    "standard" => Kleene::True,
                    "high" => Kleene::from_bool(env.high_dynamic_range),
                    _ => Kleene::Unknown,
                },
                _ => Kleene::Unknown,
            }
        }
        "display-mode" => compare_discrete(
            f,
            &[
                "browser",
                "fullscreen",
                "standalone",
                "minimal-ui",
                "window-controls-overlay",
                "picture-in-picture",
                "borderless",
                "tabbed",
            ],
            env.display_mode,
            "",
        ),
        "scripting" => compare_discrete(
            f,
            &["none", "initial-only", "enabled"],
            env.scripting,
            "none",
        ),
        "update" => compare_discrete(f, &["none", "slow", "fast"], env.update, "none"),
        "overflow-block" => {
            let cur = if env.media_type == "print" {
                "paged"
            } else {
                "scroll"
            };
            compare_discrete(f, &["none", "scroll", "paged"], cur, "none")
        }
        "overflow-inline" => compare_discrete(f, &["none", "scroll"], "scroll", "none"),
        // Chrome 158 未发布（或仅在实验开关下）的特性：按未知特性处理。
        _ => Kleene::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> MediaEnv {
        MediaEnv::reference(800., 600., 2.)
    }

    fn m(q: &str) -> bool {
        MediaQueryList::parse(q).matches(&env())
    }

    #[test]
    fn types_and_keywords() {
        assert!(m(""));
        assert!(m("screen"));
        assert!(m("all and (min-width: 100px)"));
        assert!(!m("print"));
        assert!(m("not print"));
        assert!(!m("tv"));
        assert!(m("not tv"));
        assert!(m("only screen and (width: 800px)"));
        assert!(!m("only (width: 800px)"));
        assert!(!m("screen and"));
        assert!(!m("not"));
        // 一条非法不影响列表里的其它查询。
        assert!(m("screen and or, (min-width: 1px)"));
    }

    #[test]
    fn ranges_and_units() {
        assert!(m("(400px <= width < 801px)"));
        assert!(!m("(400px <= width < 800px)"));
        assert!(m("(width > 49em)"));
        assert!(m("(max-height: 600px)"));
        assert!(m("(min-width: calc(50vw + 1px))"));
        assert!(m("(aspect-ratio: 4/3)"));
        assert!(m("(min-aspect-ratio: 1)"));
        assert!(m("(orientation: landscape)"));
        assert!(m("(resolution: 2dppx)"));
        assert!(m("(min-resolution: 192dpi)"));
        assert!(m("(-webkit-min-device-pixel-ratio: 1.5)"));
    }

    #[test]
    fn three_valued_logic() {
        assert!(!m("(unknown-feature)"));
        assert!(!m("not (unknown-feature)"));
        assert!(m("(unknown-feature) or (width)"));
        assert!(!m("(min-hover: hover)"));
        assert!(!m("not all and (unknown-feature)"));
        assert!(m("not ((width < 10px) and (height < 10px))"));
    }

    #[test]
    fn reference_environment() {
        assert!(m("(prefers-color-scheme: light)"));
        assert!(!m("(prefers-color-scheme: dark)"));
        assert!(m("(hover: none) and (pointer: none)"));
        assert!(!m("(any-pointer: fine)"));
        assert!(m("(color) and (color: 8) and (not (monochrome))"));
        assert!(m("(color-gamut: srgb)"));
        assert!(!m("(color-gamut: p3)"));
        assert!(m("(scripting: enabled) and (update: fast)"));
        assert!(m("(display-mode: browser) and (overflow-block: scroll)"));
        assert!(m("(prefers-reduced-motion: no-preference)"));
        assert!(!m("(prefers-reduced-motion)"));
        assert!(m("(dynamic-range: standard)"));
        assert!(!m("(forced-colors)"));
    }

    #[test]
    fn cssom_serialization_preserves_invalid_entries_and_unknown_tokens() {
        for (raw, expected) in [
            (" /*x*/ ", ""),
            (
                "only SCREEN AND (max-WIDTH:00300.0Px)",
                "only screen and (max-width: 300px)",
            ),
            (
                "all and (1.5<ASPECT-RATIO<=16/9)",
                "(1.5 / 1 < aspect-ratio <= 16 / 9)",
            ),
            (
                r"s\63 reen/**/and/**/(\77 idth: +1e2PX",
                "screen and (width: 100px)",
            ),
            ("(color)or (min-width:0.0)", "(color) or (min-width: 0)"),
            ("(color)or(hover),,PRINT", "not all, not all, print"),
            (
                "(width: 1 px), (MAX-width: 2em)",
                "(width: 1 px), (max-width: 2em)",
            ),
            (
                "not (unknown: Foo), foo( ABC /*c*/ )",
                "not (unknown: Foo), foo( ABC /*c*/ )",
            ),
            (r"(f\6f o:  中 文),（bad）", r"(f\6f o:  中 文), （bad）"),
            (
                "not ((color) OR (HEIGHT >1.00dVh))",
                "not ((color) or (height > 1dvh))",
            ),
            ("all and not (COLOR)", "not (color)"),
            ("(width: 1e-7px)", "(width: 1e-07px)"),
            ("(width: 1000000px)", "(width: 1e+06px)"),
        ] {
            assert_eq!(MediaQueryList::serialize(raw, &env()), expected, "{raw}");
            assert_eq!(
                MediaQueryList::serialize(expected, &env()),
                expected,
                "{expected}"
            );
            assert_eq!(m(raw), m(expected), "{raw}");
        }
    }

    #[test]
    fn media_calculations_keep_relative_units_until_evaluation() {
        for (input, output) in [
            ("calc(5em + 10px + 5em)", "calc(10em + 10px)"),
            ("calc(1in + 5pt)", "calc(102.667px)"),
            ("calc(100vw - 1em)", "calc(-1em + 100vw)"),
            ("min(1in, 15px)", "calc(15px)"),
            ("clamp(5px,10em,20px)", "clamp(5px, 10em, 20px)"),
            ("calc((3px + 2px) * 1e1 / 2)", "calc(25px)"),
        ] {
            let raw = format!("(WIDTH:{input})");
            let expected = format!("(width: {output})");
            for width in [200., 800., 900.] {
                assert_eq!(
                    MediaQueryList::serialize(&raw, &MediaEnv::reference(width, 600., 1.)),
                    expected
                );
            }
        }
        assert!(m("(width: calc(50dvw + 25em))"));
        assert!(m("(width: 100vi) and (height: 100vb)"));
        assert!(m("(width: calc(100ch)) and (min-height:1Q)"));
        let fallback = crate::fonts::FontMetrics::fallback(16.);
        let e = MediaEnv::reference(fallback.ascent, fallback.line_height_normal, 1.);
        assert!(MediaQueryList::parse("(width: 1cap) and (height: 1rlh)").matches(&e));
        for bad in [
            "4 px",
            "20%",
            "calc(10px+1px)",
            "calc(10px +3px)",
            "calc(0 + 2px)",
        ] {
            let raw = format!("not (WIDTH:{bad})");
            assert_eq!(MediaQueryList::serialize(&raw, &env()), raw);
            assert!(!m(&raw));
        }
    }

    #[test]
    fn media_token_boundaries_follow_css_syntax() {
        for (raw, expected, active) in [
            ("(color)\\61 nd (width)", "(color) and (width)", true),
            (r"(width:8\30 0px)", r"(width:8\30 0px)", false),
            (r"screen, {x,y}, print", "screen, not all, print", true),
            (r"\31 name(a, b", r"\31 name(a, b", false),
            ("(unknown: 词/*", "(unknown: 词/*", false),
            ("(width: 800px", "(width: 800px)", true),
            ("scr\0een", "scr�een", false),
            ("(f: (abc", "(f: (abc", false),
            ("(foo: \"abc\\", "(foo: \"abc\\", false),
            ("screen\\\n", "not all", false),
        ] {
            assert_eq!(MediaQueryList::serialize(raw, &env()), expected, "{raw:?}");
            assert_eq!(m(raw), active, "{raw:?}");
        }
    }

    #[test]
    fn media_measurements_keep_strict_bounds_and_do_not_reparse_display_text() {
        assert!(m("(width: 800.015625px) and (width < 800.015625px)"));
        assert!(!m("(width: 800.015626px)"));
        assert!(m("(width > 799.99999px)"));
        assert!(m("(aspect-ratio: 1.5 / 1.125)"));
        assert!(m("(aspect-ratio: calc(1.5) / calc(1.5))"));
        assert!(m("(aspect-ratio > calc(4 / 3))"));
        assert!(m("(aspect-ratio < calc(8 / 3) / 2)"));
        assert!(m("(aspect-ratio < 0 / 0) and (aspect-ratio < 2 / 0)"));
        for (raw, text) in [
            ("(aspect-ratio:0/calc(0))", "(aspect-ratio: 1 / 0)"),
            ("(aspect-ratio:2/0)", "(aspect-ratio: 2 / 0)"),
            (
                "(aspect-ratio:4/calc(1 - 1))",
                "(aspect-ratio: 4 / calc(0))",
            ),
        ] {
            assert_eq!(MediaQueryList::serialize(raw, &env()), text);
        }
    }

    #[test]
    fn nested_functions_keep_three_valued_logic_and_bound_recursion() {
        assert!(m("(future(x) or (width))"));
        assert!(!m("not future(x)"));
        assert!(!m("not (future(x) and (color))"));
        let deep = format!("(width:calc({}1px{}))", "(".repeat(8192), ")".repeat(8192));
        assert!(!m(&deep));
        assert_eq!(MediaQueryList::serialize(&deep, &env()), deep);
        let signs = format!("(width:calc({}1px))", "+".repeat(8192));
        assert!(!m(&signs));
    }
}
