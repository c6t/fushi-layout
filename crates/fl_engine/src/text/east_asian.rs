//! CLREQ §2、§5.2、KLREQ §6.1.3。按 BCP 47 中的语言、文字、地区
//! 选取引号和 OpenType 语言系统。扩展及私用子标签不能充当地区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Locale {
    Japanese,
    Korean,
    Simplified,
    Traditional,
    HongKong,
    Macao,
}
impl Locale {
    pub(crate) fn parse(tag: &str) -> Option<Self> {
        let lower = tag.trim().to_ascii_lowercase();
        let mut parts = lower.split(['-', '_']).peekable();
        let mut primary = parts.next()?;
        match primary {
            "ko" => return Some(Self::Korean),
            "ja" => return Some(Self::Japanese),
            "zh" => {
                if let Some(ext) = parts.next_if(|s| {
                    s.len() == 3 && super::cjk_spacing::is_macrolanguage_chinese(Some(s))
                }) {
                    primary = ext;
                }
            }
            _ if !super::cjk_spacing::is_macrolanguage_chinese(Some(primary)) => return None,
            _ => {}
        }
        let script = parts.next_if(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphabetic()));
        let region = parts.next();
        Self::chinese(primary, script, region)
    }

    fn chinese(primary: &str, script: Option<&str>, region: Option<&str>) -> Option<Self> {
        match script {
            Some("hans") => return Some(Self::Simplified),
            Some("hant" | "hani") | None => {}
            Some(_) => return None,
        }
        Some(match region {
            Some("hk") => Self::HongKong,
            Some("mo") => Self::Macao,
            Some("tw") => Self::Traditional,
            _ if primary == "yue" => Self::HongKong,
            _ if script == Some("hant") => Self::Traditional,
            _ => Self::Simplified,
        })
    }

    pub(crate) fn language_system(self) -> &'static [u8; 4] {
        match self {
            Self::Japanese => b"JAN ",
            Self::Korean => b"KOR ",
            Self::Simplified => b"ZHS ",
            Self::Traditional => b"ZHT ",
            Self::HongKong => b"ZHH ",
            Self::Macao => b"ZHTM",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::opentype_lang_tag;
    use rustybuzz::ttf_parser::Tag;
    #[test]
    fn gpos_language_system_accepts_scripts_regions_and_extensions() {
        for (lang, tag) in [
            ("zh-Hans", b"ZHS "),
            ("zh-Hans-HK", b"ZHS "),
            ("zh-Hant", b"ZHT "),
            ("zh-TW-u-nu-hanidec", b"ZHT "),
            ("ZH_hAnT_HK", b"ZHH "),
            ("zh-Hant-MO", b"ZHTM"),
            ("zh-x-hk", b"ZHS "),
            ("yue-Hant", b"ZHH "),
            ("zh-cmn-Hant-TW", b"ZHT "),
            ("KO-Kore-KR", b"KOR "),
            ("ja-Jpan-JP", b"JAN "),
        ] {
            assert_eq!(
                opentype_lang_tag(lang),
                Some(Tag::from_bytes(tag)),
                "{lang}"
            );
        }
        for other in ["zhoid", "kon", "jae", "en-HK", "zh-Cyrl"] {
            assert!(opentype_lang_tag(other).is_none(), "{other}");
        }
    }
}
