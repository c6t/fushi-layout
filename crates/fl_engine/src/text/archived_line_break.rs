//! 已归档的 ICU4C 断行配置。只供历史 FreeType 和 DirectWrite 对照使用。
//! 这两种模式原来按主语言选规则表，不能借用出版模式的书写系统和显式等级。
//! 与精确模式共用 LB1、LB9、词典及标点禁则，差别限于配置解析和 loose 的例外。

use super::{
    is_east_asian_afw, EastAsianWidth, LbUnit, LineBreak, LineBreakProfile as Profile, UaxLb,
};

/// Auto 与 AutoChinese 分别对应归档的 line_normal 和 line_normal_cj。
pub(super) fn resolve(line_break: LineBreak, lang: Option<&str>) -> Profile {
    let primary = lang
        .unwrap_or_default()
        .split(['-', '_'])
        .next()
        .unwrap_or_default();
    let zh = primary.eq_ignore_ascii_case("zh");
    let ko = primary.eq_ignore_ascii_case("ko");
    let cjk = zh || ko || primary.eq_ignore_ascii_case("ja");
    match line_break {
        LineBreak::Anywhere => Profile::Anywhere,
        LineBreak::Auto if zh => Profile::AutoChinese,
        LineBreak::Normal if cjk => Profile::AutoChinese,
        LineBreak::Strict if !ko => Profile::Strict,
        LineBreak::Auto | LineBreak::Normal | LineBreak::Strict => Profile::Auto,
        LineBreak::Loose if cjk => Profile::ArchivedLooseCj,
        LineBreak::Loose => Profile::ArchivedLoose,
    }
}

/// line_loose_cj 中的 PRX 转为 ID，正负号仍按 PR 处理。
pub(super) fn reclassifies_prefix(
    profile: Profile,
    ch: char,
    raw: UaxLb,
    ea: EastAsianWidth,
) -> bool {
    profile == Profile::ArchivedLooseCj
        && raw == UaxLb::PrefixNumeric
        && is_east_asian_afw(ea)
        && ch != '±'
}

/// line_loose_cj 只在表意文字、谚文和数字表达式后放开宽 PO。
pub(super) fn wide_suffix(profile: Profile, right: LbUnit) -> bool {
    profile == Profile::ArchivedLooseCj
        && right.raw_lb == UaxLb::PostfixNumeric
        && is_east_asian_afw(right.ea)
}

/// 数字后的度数符号仍禁止断行，含 break-all 将数字映射为 ID 的情形。
pub(super) fn numeric_suffix(profile: Profile, right: LbUnit) -> bool {
    wide_suffix(profile, right) && right.base_char != '°'
}

/// break-all 将数字映射为 ID 时仍按原始数字类判定后缀。
pub(super) fn allows_suffix(profile: Profile, left: LbUnit, right: LbUnit) -> bool {
    if left.base_lb == UaxLb::Numeric {
        numeric_suffix(profile, right)
    } else {
        wide_suffix(profile, right)
    }
}
