//! CSS Fonts / Values：字体最终选定后解析依赖字形度量的单位。
//! 仅查询实际加载的字体，不回退到平台字体；未提供度量时采用 CSS 规定的后备比例。

use super::{split_top_level, split_top_level_ws, ComputedStyle, FontRegistry, FontSizeAdjust};

/// 轴标签为区分大小写的四个可打印 ASCII 字符，重复轴最后出现的值优先。
/// 外层 None 表示声明无效，内层 None 代表没有 wght 覆盖。
pub(super) fn weight_axis(value: &str) -> Option<Option<u16>> {
    if value.eq_ignore_ascii_case("normal") || value.eq_ignore_ascii_case("initial") {
        return Some(None);
    }
    let mut weight = None;
    for part in split_top_level(value, b',') {
        let tokens = split_top_level_ws(part);
        let [tag, number] = tokens.as_slice() else {
            return None;
        };
        let tag = tag
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| tag.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))?;
        if tag.len() != 4 || !tag.bytes().all(|c| (32..=126).contains(&c)) {
            return None;
        }
        let n = number.parse::<f64>().ok().filter(|v| v.is_finite())?;
        if tag == "wght" {
            weight = Some(n.round().clamp(1., 1000.) as u16);
        }
    }
    Some(weight)
}

pub(super) struct FontUnits {
    ex: f64,
    ch: f64,
    pub(super) used_size: f64,
}

impl FontUnits {
    pub(super) fn new(style: &ComputedStyle, fonts: &FontRegistry) -> Self {
        let weight = style.weight_axis.unwrap_or(style.font_weight);
        let face = |c| {
            fonts
                .resolve_for_char(&style.font_family, c)?
                .rustybuzz_face(weight)
        };
        let aspect = face('x')
            .and_then(|face| {
                let height = face.x_height().filter(|&h| h > 0).or_else(|| {
                    face.glyph_bounding_box(face.glyph_index('x')?)
                        .map(|r| r.y_max)
                })?;
                (height > 0).then(|| f64::from(height) / f64::from(face.units_per_em()))
            })
            .unwrap_or(0.5);
        let ic_aspect = || {
            fonts
                .resolve_for_char(&style.font_family, '\u{6C34}')
                .and_then(crate::fonts::LoadedFont::ideographic_em_ratio)
                .or_else(|| {
                    fonts
                        .resolve_for_char(&style.font_family, '\u{3007}')
                        .and_then(crate::fonts::LoadedFont::ideographic_em_ratio)
                })
                .unwrap_or(1.0)
        };
        let size = match style.font_size_adjust {
            None => style.font_size,
            Some(FontSizeAdjust::ExHeight(v)) => style.font_size * v / aspect,
            Some(FontSizeAdjust::ExFromFont) => fonts
                .primary_font(&style.font_family)
                .and_then(crate::fonts::LoadedFont::x_height_ratio)
                .map_or(style.font_size, |target| style.font_size * target / aspect),
            Some(FontSizeAdjust::IcWidth(v)) => style.font_size * v / ic_aspect(),
            Some(FontSizeAdjust::IcFromFont) => fonts
                .primary_font(&style.font_family)
                .and_then(crate::fonts::LoadedFont::ideographic_em_ratio)
                .or_else(|| {
                    style
                        .font_family
                        .iter()
                        .find_map(|fam| fonts.get(fam))
                        .and_then(crate::fonts::LoadedFont::ideographic_em_ratio)
                })
                .map_or(style.font_size, |target| {
                    style.font_size * target / ic_aspect()
                }),
        };
        let used_size = if size.is_finite() && size >= 0.0 {
            size
        } else {
            style.font_size
        };
        // 默认 `Exact` 与 `DirectWrite` 下 `ch` 为 `'0'` 的设计前进线性缩放值；
        // 归档 `FreeType` 后端取 linearHoriAdvance 的 16.16 定点值（Ahem 20px 为 19.99998px）。
        let freetype =
            crate::glyph_metrics::backend() == crate::glyph_metrics::GlyphMetricsBackend::FreeType;
        let ch = face('0')
            .and_then(|face| {
                let advance = face.glyph_hor_advance(face.glyph_index('0')?)?;
                Some(if freetype {
                    crate::glyph_metrics::freetype_advance_px(
                        i32::from(advance),
                        face.units_per_em(),
                        crate::fonts::cached_font_size(used_size),
                    )
                } else {
                    f64::from(advance) / f64::from(face.units_per_em()) * used_size
                })
            })
            .unwrap_or(0.5 * used_size);
        Self {
            ex: aspect * used_size,
            ch,
            used_size,
        }
    }

    /// 条件判断只校验语法，无需取得实际字体。与级联共用单位名判定。
    pub(super) fn probe_units(value: &str) -> std::borrow::Cow<'_, str> {
        if super::has_metric_unit(value) {
            Self::replace(value, 1., 1.)
        } else {
            std::borrow::Cow::Borrowed(value)
        }
    }

    /// 仅换算数值单位，不改写标识符、引号内字符串或 URL。
    /// 在长度语法分析之前换算，故四边简写、数学函数、变换等共用同一实现。
    pub(super) fn resolve(&self, value: &str) -> String {
        Self::replace(value, self.ch, self.ex).into_owned()
    }

    fn replace(value: &str, ch: f64, ex: f64) -> std::borrow::Cow<'_, str> {
        super::dimensions::replace(value, |unit, n| {
            if unit.eq_ignore_ascii_case("ch") {
                Some(n * ch)
            } else if unit.eq_ignore_ascii_case("ex") {
                Some(n * ex)
            } else {
                None
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn token_boundaries() {
        let units = FontUnits {
            ex: 8.,
            ch: 10.,
            used_size: 16.,
        };
        assert_eq!(
            units.resolve("calc(2CH + .5ex) -1ch 0"),
            "calc(20px + 4px) -10px 0"
        );
        assert_eq!(
            units.resolve("'1ch' url(3ex) foo1ch 2check"),
            "'1ch' url(3ex) foo1ch 2check"
        );
    }
    #[test]
    fn weight_axis_validation() {
        assert_eq!(
            weight_axis("'wdth' 65, 'wght' 40, \"wght\" 905.8"),
            Some(Some(906))
        );
        assert_eq!(weight_axis("'WGHT' 54"), Some(None));
        assert_eq!(weight_axis("'wght' 32, garbage"), None);
    }
}
