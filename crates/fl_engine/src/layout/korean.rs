//! KLREQ 语节内的断行优先级。只对已有合法断点计价，不额外开放字间断点。
mod punctuation;

use super::{BTreeMap, InlineItem, LayoutContext, NodeId};
use crate::style::{LineBreak, WordBreak};
use icu_properties::{maps, Script};

/// 现代韩文音节既可由单个预组字符表示，也可用初声、中声和可选终声表示。
/// 仅为后缀匹配合成比较键，原始 DOM 范围和整形文本不变。
fn syllable(item: &InlineItem) -> Option<char> {
    if !item.is_plain_text() {
        return None;
    }
    let mut chars = item.shaped_text.chars();
    let first = chars.next()?;
    if first.is_ascii() || !matches!(maps::script().get(first), Script::Hangul | Script::Han) {
        return None;
    }
    if let ('\u{1100}'..='\u{1112}', Some(v @ '\u{1161}'..='\u{1175}')) = (first, chars.next()) {
        let t = match chars.next() {
            Some(c @ '\u{11a8}'..='\u{11c2}') => c as u32 - 0x11a7,
            _ => 0,
        };
        return char::from_u32(
            0xac00 + ((first as u32 - 0x1100) * 21 + v as u32 - 0x1161) * 28 + t,
        );
    }
    Some(first)
}

/// 语节末尾允许格助词之后叠加辅助词，如「에서 + 부터 + 는」。
/// 自右向左保留所有可达分界，避免短后缀抢先消费长后缀的一部分。
fn attached_start(word: &[char]) -> usize {
    const CASE: &[&str] = &[
        "이",
        "가",
        "을",
        "를",
        "의",
        "에",
        "께",
        "와",
        "과",
        "로",
        "랑",
        "로서",
        "로써",
        "에서",
        "에게",
        "한테",
        "께서",
        "으로",
        "처럼",
        "보다",
        "하고",
        "이나",
        "이랑",
        "이라",
        "이라고",
        "라고",
        "이든",
        "이든지",
        "에게서",
        "한테서",
        "으로서",
        "으로써",
        "으로부터",
    ];
    const AUX: &[&str] = &[
        "은",
        "는",
        "도",
        "만",
        "나",
        "뿐",
        "씩",
        "조차",
        "마저",
        "부터",
        "까지",
        "마다",
        "밖에",
        "라도",
        "이라도",
        "든지",
        "이나마",
        "나마",
        "커녕",
        "이야",
        "야",
    ];
    // 语节至少保留一个词干音节。末尾单音节即使无法判定词性，也优先避免孤立。
    let mut earliest = word.len() - 1;
    let mut reachable = vec![false; word.len() + 1];
    reachable[word.len()] = true;
    for end in (2..=word.len()).rev() {
        if !reachable[end] {
            continue;
        }
        for (forms, stackable) in [(CASE, false), (AUX, true)] {
            for form in forms {
                let n = form.chars().count();
                if n < end && word[end - n..end].iter().copied().eq(form.chars()) {
                    earliest = earliest.min(end - n);
                    if stackable {
                        reachable[end - n] = true;
                    }
                }
            }
        }
    }
    earliest
}

impl LayoutContext<'_> {
    fn korean_language(&self, owner: NodeId) -> bool {
        self.dom.effective_lang(owner).is_some_and(|lang| {
            lang.split(['-', '_'])
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("ko"))
        })
    }

    pub(super) fn eojeol_penalties(&self, items: &[InlineItem]) -> BTreeMap<usize, (usize, usize)> {
        let mut penalties = BTreeMap::new();
        let mut word = Vec::new();
        let mut start = 0;
        for at in 0..=items.len() {
            let key = items.get(at).and_then(|it| {
                let c = syllable(it)?;
                self.korean_language(it.owner_elem).then_some(c)
            });
            if let Some(c) = key {
                word.push(c);
                continue;
            }
            if word.len() > 1 {
                let tail = start + attached_start(&word);
                for i in start + 1..at {
                    let st = self.style(items[i - 1].owner_elem);
                    if st.word_break == WordBreak::Normal && st.line_break != LineBreak::Anywhere {
                        penalties.insert(i, (1, usize::from(i >= tail)));
                    }
                }
            }
            word.clear();
            start = at + 1;
        }
        penalties
    }
}
