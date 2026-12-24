//! CSS Text 3 附录 F。明确的文字子标签决定书写系统，语言只在未写文字时补足。
//! 扩展、变体、私用标签不能充当文字。语言学转换与 OpenType 选字另用原语言标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WritingSystem {
    Chinese,
    Japanese,
    Korean,
    Other,
}

impl WritingSystem {
    pub(crate) fn of(tag: Option<&str>) -> Self {
        let mut parts = tag.unwrap_or_default().trim().split(['-', '_']);
        let primary = parts.next().unwrap_or_default();
        if !(2..=8).contains(&primary.len()) || !ascii_letters(primary) {
            return Self::Other;
        }
        // BCP 47 的 extlang 只能紧跟长度为 2 或 3 的主语言子标签，最多三个。
        if let Some(script) = script(parts, primary.len() <= 3) {
            return match script.to_ascii_lowercase().as_str() {
                "hant" | "hans" | "hani" | "hanb" | "bopo" => Self::Chinese,
                "jpan" | "hrkt" | "hira" | "kana" => Self::Japanese,
                "kore" | "hang" | "jamo" => Self::Korean,
                _ => Self::Other,
            };
        }
        if primary.eq_ignore_ascii_case("ja") {
            Self::Japanese
        } else if primary.eq_ignore_ascii_case("ko") {
            Self::Korean
        } else if primary.eq_ignore_ascii_case("zh")
            || (primary.len() == 3 && super::cjk_spacing::is_macrolanguage_chinese(Some(primary)))
        {
            Self::Chinese
        } else {
            Self::Other
        }
    }
}

fn ascii_letters(part: &str) -> bool {
    part.bytes().all(|c| c.is_ascii_alphabetic())
}

fn script<'a>(mut parts: impl Iterator<Item = &'a str>, extlang: bool) -> Option<&'a str> {
    let mut part = parts.next()?;
    if extlang {
        for _ in 0..3 {
            if part.len() != 3 || !ascii_letters(part) {
                break;
            }
            part = parts.next()?;
        }
    }
    (part.len() == 4 && ascii_letters(part)).then_some(part)
}
