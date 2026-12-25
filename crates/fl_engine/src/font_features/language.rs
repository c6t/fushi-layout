//! CSS Fonts 4 §6.13 与 OpenType ScriptList、LangSys。用实际文字系统选表，
//! 未知语言不应阻断内容语言已有的本地化字形。

use super::{FontVariantStyle, Language, Script, Tag};
use rustybuzz::ttf_parser::{opentype_layout, Face};

impl FontVariantStyle {
    /// rustybuzz 把 x-hbot 后的字母转为大写，在非字母数字处停止。
    /// 不能把大小写不同或带标点的未知标签悄悄替换成已注册的另一个标签。
    fn tag_name(&self) -> Option<&str> {
        let key = self.language_override.as_deref()?.trim_end_matches(' ');
        if key.is_empty() || key.len() > 4 || key == "DFLT" {
            return None;
        }
        key.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            .then_some(key)
    }

    pub(crate) fn override_language(&self) -> Option<Language> {
        format!("x-hbot{}", self.tag_name()?).parse().ok()
    }

    pub(crate) fn matching_override(
        &self,
        face: &Face<'_>,
        script: Script,
    ) -> Option<(Tag, Language)> {
        let tag = Tag::from_bytes_lossy(self.tag_name()?.as_bytes());
        let tables = face.tables();
        for table in [tables.gsub, tables.gpos].into_iter().flatten() {
            if select_script(table, script)
                .and_then(|record| record.languages.find(tag))
                .is_some()
            {
                return Some((tag, self.override_language()?));
            }
        }
        None
    }
}

/// 旧式标签中的空格不能替换为 ISO 15924 的重复末字母。
pub(crate) fn opentype_script_tag(script: Script) -> Tag {
    let bytes = script.tag().to_bytes();
    match &bytes {
        b"Hira" | b"Kana" => Tag::from_bytes(b"kana"),
        b"Laoo" => Tag::from_bytes(b"lao "),
        b"Yiii" => Tag::from_bytes(b"yi  "),
        b"Nkoo" => Tag::from_bytes(b"nko "),
        b"Vaii" => Tag::from_bytes(b"vai "),
        b"Zyyy" | b"Zinh" | b"Zzzz" => Tag::from_bytes(b"DFLT"),
        _ => Tag::from_bytes(&bytes.map(|b| b.to_ascii_lowercase())),
    }
}

/// OpenType 的印度系文字依次试用第三版、第二版、旧式。缅甸文没有第三版。
fn modern_tags(script: Script) -> [Option<Tag>; 2] {
    let second = match &script.tag().to_bytes() {
        b"Beng" => b"bng2",
        b"Deva" => b"dev2",
        b"Gujr" => b"gjr2",
        b"Guru" => b"gur2",
        b"Knda" => b"knd2",
        b"Mlym" => b"mlm2",
        b"Orya" => b"ory2",
        b"Taml" => b"tml2",
        b"Telu" => b"tel2",
        b"Mymr" => return [None, Some(Tag::from_bytes(b"mym2"))],
        _ => return [None, None],
    };
    let mut third = *second;
    third[3] = b'3';
    [Some(Tag::from_bytes(&third)), Some(Tag::from_bytes(second))]
}

fn script_tags(script: Script) -> impl Iterator<Item = Tag> {
    modern_tags(script)
        .into_iter()
        .flatten()
        .chain([opentype_script_tag(script)])
        .chain([b"DFLT", b"dflt", b"latn"].map(Tag::from_bytes))
}

pub(crate) fn select_script(
    table: opentype_layout::LayoutTable<'_>,
    script: Script,
) -> Option<opentype_layout::Script<'_>> {
    script_tags(script).find_map(|tag| table.scripts.find(tag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustybuzz::script;

    #[test]
    fn ot_script_tags_follow_the_shapers_search_order() {
        let first = |sc| {
            script_tags(sc)
                .take(3)
                .map(|t| t.to_bytes())
                .collect::<Vec<_>>()
        };
        assert_eq!(first(script::DEVANAGARI), [*b"dev3", *b"dev2", *b"deva"]);
        assert_eq!(first(script::MYANMAR), [*b"mym2", *b"mymr", *b"DFLT"]);
        for (sc, tag) in [
            (script::LAO, b"lao "),
            (script::YI, b"yi  "),
            (script::NKO, b"nko "),
            (script::VAI, b"vai "),
        ] {
            assert_eq!(first(sc)[0], *tag);
        }
    }
}
