//! 多语种正字法音节簇（Akshara）与复杂文字排版规范引擎。
//!
//! 严格参照 W3C 国际化排版需求文档系列实现四大核心能力（零外部新依赖，纯 ICU4X 1.5 属性）：
//! - **婆罗米系（W3C ILREQ）与东南亚文字（W3C SEALREQ）正字法音节簇**：在扩展字素簇
//!   （[`crate::grapheme::grapheme_boundaries`]）之上合并不可被断行、`letter-spacing`、
//!   `word-break: break-all`、`line-break: anywhere`、`::first-letter` 或 `text-emphasis`
//!   劈开的音节簇（涵盖天城、孟加拉、古尔穆基、古吉拉特、奥里亚、泰米尔、泰卢固、卡纳达、
//!   马拉雅拉姆、僧伽罗等婆罗米系文字，以及缅甸、高棉、泰、老挝与藏文音节）；
//! - **藏文排版断行规范（W3C TLREQ）**：以音节隔点 `tsek`（`་` `U+0F0B`）后为主断点，
//!   保护不换行隔点 `tsheg bstar`（`༌` `U+0F0C`）、垂线标点 `shad`（`།`/`༎`/`༔`）及叠字音节内部；
//! - **传统蒙古文竖排连接规范（W3C MLREQ）**：识别 `NNBS`（`U+202F`）、`MVS`（`U+180E`）与
//!   自由变体选择符 `FVS1–FVS4`（`U+180B..=U+180D`、`U+180F`），防止格后缀断行或词间拉伸；
//! - **阿拉伯 / 波斯 / 乌尔都书法 Kashida 选点算法**：参照 ALREQ §7.2.5，按本项目的 Naskh 延展优先级
//!   在单个连写词内选取至多 1 处合法基线拉伸连接点，严格规避仅右连字母与 `Lam-Alef` 合字。

use icu_properties::{maps, GeneralCategory, IndicSyllabicCategory, JoiningType, Script};

/// 零宽连字符（ZWJ）。
const ZWJ: char = '\u{200D}';
/// 零宽非连字符（ZWNJ）。
const ZWNJ: char = '\u{200C}';

/// 判断 Unicode 文字是否属于采用 ILREQ 婆罗米系 Akshara 结构的文字（不含独立处理的缅/高棉/泰/老挝/藏）。
#[inline]
fn is_brahmic_script(script: Script) -> bool {
    matches!(
        script,
        Script::Devanagari
            | Script::Bengali
            | Script::Gurmukhi
            | Script::Gujarati
            | Script::Oriya
            | Script::Tamil
            | Script::Telugu
            | Script::Kannada
            | Script::Malayalam
            | Script::Sinhala
            | Script::Ahom
            | Script::Balinese
            | Script::Batak
            | Script::Bhaiksuki
            | Script::Brahmi
            | Script::Buginese
            | Script::Chakma
            | Script::Cham
            | Script::DivesAkuru
            | Script::Dogra
            | Script::Grantha
            | Script::GunjalaGondi
            | Script::Javanese
            | Script::Kaithi
            | Script::Kawi
            | Script::Kharoshthi
            | Script::Lepcha
            | Script::Limbu
            | Script::MasaramGondi
            | Script::MeeteiMayek
            | Script::Modi
            | Script::Nandinagari
            | Script::Newa
            | Script::Saurashtra
            | Script::Sharada
            | Script::Siddham
            | Script::Sundanese
            | Script::SylotiNagri
            | Script::TaiTham
            | Script::Takri
            | Script::Tirhuta
    )
}

/// 判断该文字是否需要在扩展字素簇之上执行正字法音节簇合并。
#[inline]
fn needs_akshara_script(script: Script) -> bool {
    is_brahmic_script(script)
        || matches!(
            script,
            Script::Myanmar | Script::Khmer | Script::Thai | Script::Lao | Script::Tibetan
        )
}

/// 取字素簇的首个非 `Common`/`Inherited` 文字，若全为共用/继承字符则回退到首字符文字。
fn primary_script(cluster: &str) -> Script {
    let sc = maps::script();
    let mut fallback = Script::Common;
    for (idx, ch) in cluster.chars().enumerate() {
        let s = sc.get(ch);
        if idx == 0 {
            fallback = s;
        }
        if !matches!(s, Script::Common | Script::Inherited) {
            return s;
        }
    }
    fallback
}

/// 判断婆罗米系字符是否可作为音节主干（辅音、独立元音、占位符、头字或无元音辅音）。
#[inline]
fn is_brahmic_core_or_dead(insc: IndicSyllabicCategory) -> bool {
    matches!(
        insc,
        IndicSyllabicCategory::Consonant
            | IndicSyllabicCategory::VowelIndependent
            | IndicSyllabicCategory::ConsonantPlaceholder
            | IndicSyllabicCategory::ConsonantHeadLetter
            | IndicSyllabicCategory::ConsonantDead
    )
}

/// 判断字符串内是否包含婆罗米系音节主干或死辅音。
fn has_brahmic_core_or_dead(s: &str) -> bool {
    let insc = maps::indic_syllabic_category();
    s.chars().any(|ch| is_brahmic_core_or_dead(insc.get(ch)))
}

/// 判断字符是否属于婆罗米系音节前缀（前置重排 Repha 或连写前缀）。
#[inline]
fn is_brahmic_prefix(insc: IndicSyllabicCategory) -> bool {
    matches!(
        insc,
        IndicSyllabicCategory::ConsonantPrecedingRepha | IndicSyllabicCategory::ConsonantPrefixed
    )
}

/// 判断字符是否属于可依附在前置婆罗米系音节上的从属元音、鼻音/止音符或组合修饰符。
#[inline]
fn is_brahmic_trailing_attachment(insc: IndicSyllabicCategory, gc: GeneralCategory) -> bool {
    matches!(
        insc,
        IndicSyllabicCategory::VowelDependent
            | IndicSyllabicCategory::Bindu
            | IndicSyllabicCategory::Visarga
            | IndicSyllabicCategory::Avagraha
            | IndicSyllabicCategory::Nukta
            | IndicSyllabicCategory::CantillationMark
            | IndicSyllabicCategory::SyllableModifier
            | IndicSyllabicCategory::ToneMark
            | IndicSyllabicCategory::GeminationMark
            | IndicSyllabicCategory::RegisterShifter
            | IndicSyllabicCategory::ConsonantMedial
            | IndicSyllabicCategory::ConsonantSubjoined
            | IndicSyllabicCategory::ConsonantSucceedingRepha
            | IndicSyllabicCategory::ConsonantFinal
            | IndicSyllabicCategory::Virama
            | IndicSyllabicCategory::PureKiller
            | IndicSyllabicCategory::InvisibleStacker
    ) || matches!(
        gc,
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

/// 判断字符是否可作为婆罗米系连写链（`Virama/Stacker + [ZWJ/ZWNJ] + C`）的目标辅音。
#[inline]
fn is_brahmic_conjunct_target(insc: IndicSyllabicCategory) -> bool {
    matches!(
        insc,
        IndicSyllabicCategory::Consonant
            | IndicSyllabicCategory::ConsonantPlaceholder
            | IndicSyllabicCategory::ConsonantMedial
            | IndicSyllabicCategory::ConsonantSubjoined
    )
}

/// 判断婆罗米系前簇 `prev` 与后簇 `next` 是否应合并为同一 ILREQ Akshara。
fn should_merge_brahmic(prev: &str, next: &str, rest: &str, script: Script) -> bool {
    let Some(next_first) = next.chars().next() else {
        return false;
    };
    let next_script = maps::script().get(next_first);
    if next_script != script && next_script != Script::Inherited {
        return false;
    }

    let insc = maps::indic_syllabic_category();
    let gc = maps::general_category();
    let next_insc = insc.get(next_first);
    let next_gc = gc.get(next_first);

    // 1. 前置重排 / 连写前缀（如马拉雅拉姆 Dot Reph U+0D4E）与后续基辅音合并。
    let prev_is_only_prefix = !prev.is_empty()
        && prev
            .chars()
            .all(|ch| is_brahmic_prefix(insc.get(ch)) || matches!(ch, ZWJ | ZWNJ))
        && prev.chars().any(|ch| is_brahmic_prefix(insc.get(ch)));
    if prev_is_only_prefix && is_brahmic_core_or_dead(next_insc) {
        return true;
    }

    // 2. 孟加拉文 Khanda Ta（ৎ U+09CE）：作为闭音节无元音韵尾附着在前置孟加拉音节上，
    //    不吞并其后的下一个辅音。
    if script == Script::Bengali && next_first == '\u{09CE}' {
        return has_brahmic_core_or_dead(prev) && !prev.contains('\u{09CE}');
    }

    // 3. 从属元音与鼻音/止音/音调修饰符（Bindu、Visarga、Avagraha、Nukta、Cantillation_Mark、
    //    Syllable_Modifier 等）附着在前置音节主干上。
    if is_brahmic_trailing_attachment(next_insc, next_gc) && has_brahmic_core_or_dead(prev) {
        return true;
    }

    // 4. 辅音连写链：(Virama / Pure_Killer / Invisible_Stacker) + [ZWJ/ZWNJ] + Consonant。
    if !is_brahmic_conjunct_target(next_insc) {
        return false;
    }

    // 剥离尾部 ZWJ / ZWNJ，定位前簇最后一个非连接控制字符。
    let mut saw_zwj_after_killer = false;
    let mut killer_end = prev.len();
    for (idx, ch) in prev.char_indices().rev() {
        if ch == ZWJ {
            saw_zwj_after_killer = true;
            killer_end = idx;
        } else if ch == ZWNJ {
            killer_end = idx;
        } else {
            break;
        }
    }
    let before_joiners = &prev[..killer_end];
    let Some((killer_idx, killer_ch)) = before_joiners.char_indices().next_back() else {
        return false;
    };
    let prefix_before_killer = &before_joiners[..killer_idx];
    if !has_brahmic_core_or_dead(prefix_before_killer) {
        return false;
    }
    let saw_zwj_before_killer = prefix_before_killer.ends_with(ZWJ);
    let killer_insc = insc.get(killer_ch);

    let tamil_conjunct = || {
        // 泰米尔文 Pulli（U+0BCD）日常标记独立死辅音，仅在显式 ZWJ 或传统合字
        // `க்ஷ`（க+்+ஷ）与 `ஸ்ரீ`/`ஶ்ரீ`（ஸ/ஶ+்+ர+ீ）时合并为同一音节簇。
        if saw_zwj_after_killer || saw_zwj_before_killer {
            return true;
        }
        let prev_cons = prefix_before_killer
            .chars()
            .rev()
            .find(|&ch| insc.get(ch) == IndicSyllabicCategory::Consonant);
        (prev_cons == Some('\u{0B95}') && next_first == '\u{0BB7}')
            || (matches!(prev_cons, Some('\u{0BB8}' | '\u{0BB6}'))
                && (next.starts_with("\u{0BB0}\u{0BC0}")
                    || (next == "\u{0BB0}" && rest.starts_with('\u{0BC0}'))))
    };

    match killer_insc {
        IndicSyllabicCategory::Virama | IndicSyllabicCategory::InvisibleStacker => {
            if script == Script::Tamil {
                tamil_conjunct()
            } else if script == Script::Sinhala {
                // 僧伽罗文 Al-Lakuna（U+0DCA）仅在配合 ZWJ 时形成接触连写/Rakāransaya/Yansaya/Repaya；
                // 不含 ZWJ 时表示独立可见杀音辅音（W3C sinh-lreq）。
                saw_zwj_after_killer || saw_zwj_before_killer
            } else {
                true
            }
        }
        IndicSyllabicCategory::PureKiller => {
            if script == Script::Tamil {
                tamil_conjunct()
            } else {
                saw_zwj_after_killer || saw_zwj_before_killer
            }
        }
        _ => false,
    }
}

/// 判断字符是否属于缅甸文从属元音、介音、声调或杀音等尾部附着标记。
#[inline]
fn is_myanmar_trailing_mark(insc: IndicSyllabicCategory, gc: GeneralCategory) -> bool {
    matches!(
        insc,
        IndicSyllabicCategory::VowelDependent
            | IndicSyllabicCategory::ConsonantMedial
            | IndicSyllabicCategory::Visarga
            | IndicSyllabicCategory::Bindu
            | IndicSyllabicCategory::ToneMark
            | IndicSyllabicCategory::PureKiller
            | IndicSyllabicCategory::InvisibleStacker
            | IndicSyllabicCategory::SyllableModifier
            | IndicSyllabicCategory::Nukta
    ) || matches!(
        gc,
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

/// 判断缅甸文音节前簇 `prev` 是否处于未闭合状态（含声母核心，且最后声母后尚未出现杀音符 Asat）。
fn myanmar_has_open_rhyme(prev: &str) -> bool {
    let insc = maps::indic_syllabic_category();
    let last_base = prev.char_indices().rev().find(|&(_, ch)| {
        matches!(
            insc.get(ch),
            IndicSyllabicCategory::Consonant
                | IndicSyllabicCategory::VowelIndependent
                | IndicSyllabicCategory::ConsonantPlaceholder
        )
    });
    let Some((base_idx, _)) = last_base else {
        return false;
    };
    !prev[base_idx..].contains('\u{103A}')
}

/// 判断缅甸文单簇 `next` 是否为纯闭音节杀音韵尾辅音（`Consonant + [DotBelow]? + Asat U+103A + [Tone]*`）。
///
/// 严格排除：
/// - 含下标叠加符 `Virama U+1039` 的新音节（如 Kinzi `င်္ဂ`）；
/// - 带介音或从属元音的新音节（如 `တော်` = `တ + ေ + ာ + ်`）；
/// - 紧接其后仍有 `Virama` / 介音 / 从属元音开启新音节的情形。
fn is_myanmar_coda_cluster(next: &str, rest: &str) -> bool {
    let sc = maps::script();
    let insc = maps::indic_syllabic_category();
    let mut chars = next.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if sc.get(first) != Script::Myanmar || insc.get(first) != IndicSyllabicCategory::Consonant {
        return false;
    }

    let mut saw_asat = false;
    for ch in chars {
        if ch == '\u{103A}' {
            saw_asat = true;
        } else if !matches!(
            ch,
            '\u{1036}' | '\u{1037}' | '\u{1038}' | '\u{1087}'..='\u{108D}' | '\u{109A}'..='\u{109D}'
        ) {
            // 出现 Virama U+1039、第二个辅音、介音或从属元音，说明是独立新音节而非纯韵尾。
            return false;
        }
    }
    if !saw_asat {
        return false;
    }

    // 前瞻确认后文没有用 Virama、介音或从属元音把该辅音延续成新音节。
    !rest.chars().next().is_some_and(|after| {
        after == '\u{1039}'
            || matches!(
                insc.get(after),
                IndicSyllabicCategory::ConsonantMedial | IndicSyllabicCategory::VowelDependent
            )
    })
}

/// 判断缅甸文（W3C SEALREQ）前簇 `prev` 与后簇 `next` 是否应合并为同一正字法音节簇。
fn should_merge_myanmar(prev: &str, next: &str, rest: &str) -> bool {
    let Some(next_first) = next.chars().next() else {
        return false;
    };
    let next_script = maps::script().get(next_first);
    if next_script != Script::Myanmar && next_script != Script::Inherited {
        return false;
    }
    let insc = maps::indic_syllabic_category();
    let gc = maps::general_category();
    let next_insc = insc.get(next_first);
    let next_gc = gc.get(next_first);

    // 1. 缅文从属元音（如 `ာ`）、介音、声调与 Visarga（如 `း` U+1038）合并回当前音节。
    let prev_has_base = prev.chars().any(|ch| {
        matches!(
            insc.get(ch),
            IndicSyllabicCategory::Consonant
                | IndicSyllabicCategory::VowelIndependent
                | IndicSyllabicCategory::ConsonantPlaceholder
        )
    });
    if !prev_has_base {
        return false;
    }
    if is_myanmar_trailing_mark(next_insc, next_gc) {
        return true;
    }

    // 2. 显式下标叠加符 U+1039 后的辅音并入同一音节簇。
    let prev_trimmed = prev.trim_end_matches([ZWJ, ZWNJ]);
    if prev_trimmed.ends_with('\u{1039}')
        && matches!(
            next_insc,
            IndicSyllabicCategory::Consonant | IndicSyllabicCategory::VowelIndependent
        )
    {
        return true;
    }

    // 3. 开音节核心 + 纯闭音节杀音韵尾（如 `"လိ"` + `"ပ်"` -> `"လိပ်"`）。
    myanmar_has_open_rhyme(prev) && is_myanmar_coda_cluster(next, rest)
}

/// 判断高棉文（W3C SEALREQ）前簇 `prev` 与后簇 `next` 是否应合并为同一正字法音节簇。
fn should_merge_khmer(prev: &str, next: &str) -> bool {
    let Some(next_first) = next.chars().next() else {
        return false;
    };
    let next_script = maps::script().get(next_first);
    if next_script != Script::Khmer && next_script != Script::Inherited {
        return false;
    }
    let insc = maps::indic_syllabic_category();
    let gc = maps::general_category();
    let next_insc = insc.get(next_first);
    let next_gc = gc.get(next_first);

    let prev_has_base = prev.chars().any(|ch| {
        matches!(
            insc.get(ch),
            IndicSyllabicCategory::Consonant | IndicSyllabicCategory::VowelIndependent
        )
    });
    if !prev_has_base {
        return false;
    }

    // 1. Coeng（U+17D2）下标辅音链（含可选 ZWJ/ZWNJ）完整归入同一音节簇。
    let prev_trimmed = prev.trim_end_matches([ZWJ, ZWNJ]);
    if prev_trimmed.ends_with('\u{17D2}')
        && matches!(
            next_insc,
            IndicSyllabicCategory::Consonant | IndicSyllabicCategory::VowelIndependent
        )
    {
        return true;
    }

    // 2. 从属元音、RegisterShifter、Robat（U+17CC）、Bantoc（U+17CB）与修饰符归入同一音节簇。
    matches!(
        next_insc,
        IndicSyllabicCategory::VowelDependent
            | IndicSyllabicCategory::Bindu
            | IndicSyllabicCategory::Visarga
            | IndicSyllabicCategory::RegisterShifter
            | IndicSyllabicCategory::SyllableModifier
            | IndicSyllabicCategory::ConsonantSucceedingRepha
            | IndicSyllabicCategory::PureKiller
            | IndicSyllabicCategory::ToneMark
            | IndicSyllabicCategory::InvisibleStacker
    ) || matches!(
        next_gc,
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

/// 判断泰文或老挝文（W3C SEALREQ）前簇 `prev` 与后簇 `next` 是否应合并为同一正字法音节簇。
fn should_merge_thai_or_lao(prev: &str, next: &str, script: Script) -> bool {
    let Some(next_first) = next.chars().next() else {
        return false;
    };
    let next_script = maps::script().get(next_first);
    if next_script != script && next_script != Script::Inherited {
        return false;
    }
    let next_gc = maps::general_category().get(next_first);

    let mut prev_chars = prev.chars();
    let Some(prev_first) = prev_chars.next() else {
        return false;
    };
    let prev_is_single = prev_chars.next().is_none();

    if script == Script::Thai {
        // 1. 泰文视觉前置元音（เ แ โ ไ ใ）必须与紧随其后的基辅音合并。
        if prev_is_single
            && matches!(prev_first, '\u{0E40}'..='\u{0E44}')
            && matches!(next_first, '\u{0E01}'..='\u{0E2E}')
        {
            return true;
        }
        let prev_has_thai_letter = prev
            .chars()
            .any(|ch| matches!(ch, '\u{0E01}'..='\u{0E3A}' | '\u{0E40}'..='\u{0E45}'));
        // 2. 重复号 `ๆ`（U+0E46）与略语号 `ฯ`（U+0E2F）不得与前字拆断。
        if prev_has_thai_letter && matches!(next_first, '\u{0E46}' | '\u{0E2F}') {
            return true;
        }
        // 3. 泰文上下附着元音/声调符兜底合并。
        prev_has_thai_letter
            && matches!(
                next_gc,
                GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
            )
    } else {
        // 1. 老挝文视觉前置元音（ເ ແ ໂ ໄ ໃ）必须与紧随其后的基辅音合并。
        if prev_is_single
            && matches!(prev_first, '\u{0EC0}'..='\u{0EC4}')
            && matches!(next_first, '\u{0E81}'..='\u{0EAE}' | '\u{0EDC}'..='\u{0EDF}')
        {
            return true;
        }
        let prev_has_lao_letter = prev.chars().any(|ch| {
            matches!(
                ch,
                '\u{0E81}'..='\u{0EBC}' | '\u{0EC0}'..='\u{0EC4}' | '\u{0EDC}'..='\u{0EDF}'
            )
        });
        // 2. 重复号 `ໆ`（U+0EC6）与略语号 `ຯ`（U+0EAF）不得与前字拆断。
        if prev_has_lao_letter && matches!(next_first, '\u{0EC6}' | '\u{0EAF}') {
            return true;
        }
        // 3. 老挝文附着元音/声调符兜底合并。
        prev_has_lao_letter
            && matches!(
                next_gc,
                GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
            )
    }
}

/// 判断字符是否属于藏文音节构成字符（基字、前/后/再后加字、上/下加字与元音/组合符号，不含标点与数字）。
#[inline]
fn is_tibetan_syllable_char(ch: char) -> bool {
    maps::script().get(ch) == Script::Tibetan
        && matches!(
            maps::general_category().get(ch),
            GeneralCategory::OtherLetter
                | GeneralCategory::NonspacingMark
                | GeneralCategory::SpacingMark
        )
}

/// 判断藏文（W3C TLREQ）前簇 `prev` 与后簇 `next` 是否属于同一音节（含附着于音节尾部的 `tsek`）。
fn should_merge_tibetan(prev: &str, next: &str) -> bool {
    let (Some(prev_first), Some(next_first)) = (prev.chars().next(), next.chars().next()) else {
        return false;
    };
    if !is_tibetan_syllable_char(prev_first) {
        return false;
    }
    // 已以音节隔点 `་` / 不换行隔点 `༌` 封口的藏文音节不再向后吞并新音节。
    if prev.ends_with(['\u{0F0B}', '\u{0F0C}']) {
        return false;
    }
    is_tibetan_syllable_char(next_first) || matches!(next_first, '\u{0F0B}' | '\u{0F0C}')
}

/// 判断当前已累积音节簇 `text[prev_start..split]` 与下一个扩展字素簇 `text[split..next_end]`
/// 是否必须合并为同一正字法音节簇（Akshara）。
fn should_merge_akshara(text: &str, prev_start: usize, split: usize, next_end: usize) -> bool {
    let prev = &text[prev_start..split];
    let next = &text[split..next_end];
    let rest = &text[next_end..];
    let script = primary_script(prev);

    if is_brahmic_script(script) {
        should_merge_brahmic(prev, next, rest, script)
    } else if script == Script::Myanmar {
        should_merge_myanmar(prev, next, rest)
    } else if script == Script::Khmer {
        should_merge_khmer(prev, next)
    } else if matches!(script, Script::Thai | Script::Lao) {
        should_merge_thai_or_lao(prev, next, script)
    } else if script == Script::Tibetan {
        should_merge_tibetan(prev, next)
    } else {
        false
    }
}

/// 计算文本的正字法音节簇（ILREQ Akshara / SEALREQ / TLREQ）边界。
///
/// 返回递增的 UTF-8 字节偏移数组，始终包含 `0` 与 `text.len()`（空文本返回 `[0]`），
/// 且保证是 [`crate::grapheme::grapheme_boundaries`] 的子集。
/// 对拉丁、汉字、假名、谚文、阿拉伯文等无需跨字素簇合并的文字，边界与扩展字素簇完全一致。
pub fn akshara_boundaries(text: &str) -> Vec<usize> {
    let raw = crate::grapheme::grapheme_boundaries(text);
    if raw.len() <= 2 {
        return raw;
    }

    let mut out: Vec<usize> = Vec::with_capacity(raw.len());
    out.push(0);
    let mut cur_start = 0usize;
    let mut cur_end = raw[1];

    for &next_end in &raw[2..] {
        if should_merge_akshara(text, cur_start, cur_end, next_end) {
            cur_end = next_end;
        } else {
            out.push(cur_end);
            cur_start = cur_end;
            cur_end = next_end;
        }
    }
    out.push(cur_end);
    out
}

/// 判断 UTF-8 字节偏移 `byte_offset` 是否落在某个正字法音节簇（Akshara）内部。
///
/// 文本首尾（`0` 或 `>= text.len()`）返回 `false`；落在多字节字符中间或同一音节簇内部返回 `true`。
/// 可用于保护 `letter-spacing`、`word-break: break-all`、`line-break: anywhere` 与 `text-emphasis`
/// 不从音节簇中间劈开。
pub fn is_inside_akshara(text: &str, byte_offset: usize) -> bool {
    if byte_offset == 0 || byte_offset >= text.len() {
        return false;
    }
    if !text.is_char_boundary(byte_offset) {
        return true;
    }
    // 纯 ASCII 快速路径（排除 CRLF 组合）：普通拉丁字母/数字/空格/标点间必为簇边界。
    let bytes = text.as_bytes();
    let b_prev = bytes[byte_offset - 1];
    let b_next = bytes[byte_offset];
    if b_prev.is_ascii() && b_next.is_ascii() && !(b_prev == b'\r' && b_next == b'\n') {
        return false;
    }
    akshara_boundaries(text)
        .binary_search(&byte_offset)
        .is_err()
}

/// 返回文本首个正字法音节簇（Akshara）的 UTF-8 字节长度（空文本返回 `0`）。
///
/// 对拉丁、CJK 等文字走零分配快速路径，直接等价于首个扩展字素簇长度；
/// 对婆罗米系、缅甸、高棉、泰、老挝、藏文惰性推进到首个完整音节簇末尾，供 `::first-letter`
/// 与 `initial-letter` 首字下沉直接使用。
pub fn first_akshara_len(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let first_end = crate::grapheme::first_grapheme_len(text);
    if first_end >= text.len() {
        return first_end;
    }
    if !needs_akshara_script(primary_script(&text[..first_end])) {
        return first_end;
    }

    let mut cur_end = first_end;
    while cur_end < text.len() {
        let step = crate::grapheme::first_grapheme_len(&text[cur_end..]);
        if step == 0 {
            break;
        }
        let next_end = cur_end + step;
        if should_merge_akshara(text, 0, cur_end, next_end) {
            cur_end = next_end;
        } else {
            break;
        }
    }
    cur_end
}

/// 判断字符是否属于藏文行首禁则标点（`tsek`、`shad` 系列、右括号与止音符号）。
#[inline]
fn is_tibetan_line_start_forbidden(ch: char) -> bool {
    matches!(
        ch,
        '\u{0F0B}'..='\u{0F12}' | '\u{0F14}' | '\u{0F3B}' | '\u{0F3D}' | '\u{0F7F}'
    )
}

/// 判断字符是否属于藏文行尾禁则起始符号（左括号与经文卷首头符）。
#[inline]
fn is_tibetan_line_end_forbidden(ch: char) -> bool {
    matches!(ch, '\u{0F04}'..='\u{0F0A}' | '\u{0F3A}' | '\u{0F3C}')
}

/// 判断字符是否属于藏文垂线句读符号（`shad` / `nyis shad` / `gter tsheg` 等）。
#[inline]
fn is_tibetan_shad(ch: char) -> bool {
    matches!(ch, '\u{0F0D}'..='\u{0F12}' | '\u{0F14}')
}

/// 藏文排版断行判定（W3C TLREQ）。
///
/// 当 `byte_offset` 邻接藏文（`Script::Tibetan`）时返回 `Some(allow)`，非藏文上下文返回 `None`：
/// - 不换行音节隔点 `tsheg bstar`（`༌` `U+0F0C`）两侧严禁断行；
/// - 藏文音节内部（基字、上/下加字 `U+0F90..=U+0FBC`、元音符号至 `tsek` 之前）严禁断行；
/// - `tsek`（`་` `U+0F0B`）与 `shad` 之后允许断行，但若紧跟 `shad`（`།`/`༎`/`༔`）等行首禁则标点，
///   严禁断行以防 `shad` 孤立落入下一行行首。
pub fn tibetan_allows_line_break_at(text: &str, byte_offset: usize) -> Option<bool> {
    if byte_offset == 0 || byte_offset >= text.len() || !text.is_char_boundary(byte_offset) {
        return None;
    }
    let prev = text[..byte_offset].chars().next_back()?;
    let next = text[byte_offset..].chars().next()?;

    // 强制换行交由上层统一处理。
    if matches!(prev, '\n' | '\r') || matches!(next, '\n' | '\r') {
        return None;
    }

    let sc = maps::script();
    let prev_tibetan = sc.get(prev) == Script::Tibetan;
    let next_tibetan = sc.get(next) == Script::Tibetan;
    if !prev_tibetan && !next_tibetan {
        return None;
    }

    // 1. 不换行音节隔点 `༌`（U+0F0C）两侧严禁断行。
    if prev == '\u{0F0C}' || next == '\u{0F0C}' {
        return Some(false);
    }

    // 2. 行首禁则：`tsek`、`shad` 系列、右括号及任意藏文组合附加标记（含下加字 U+0F90..=U+0FBC）
    //    绝不可落入下一行行首。
    let next_gc = maps::general_category().get(next);
    if is_tibetan_line_start_forbidden(next)
        || (next_tibetan
            && matches!(
                next_gc,
                GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
            ))
    {
        return Some(false);
    }

    // 3. 行尾禁则：左括号与藏文卷首头符不得孤立留在行尾。
    if is_tibetan_line_end_forbidden(prev) {
        return Some(false);
    }

    // 4. 藏文音节内部（基字、前/后加字、叠字、元音至 `tsek` 前）严禁断行。
    if is_tibetan_syllable_char(prev) && is_tibetan_syllable_char(next) {
        return Some(false);
    }

    // 5. `tsek`（`་` U+0F0B）与 `shad` 之后允许断行（空白与非藏文闭标点交由 UAX #14 处理）。
    if prev == '\u{0F0B}' || is_tibetan_shad(prev) {
        if next.is_whitespace()
            || matches!(
                next_gc,
                GeneralCategory::ClosePunctuation | GeneralCategory::FinalPunctuation
            )
        {
            return None;
        }
        return Some(true);
    }

    None
}

/// 识别传统蒙古文排版格式连接与变体控制符（W3C MLREQ）：
/// - `U+202F`：窄不换行空格（NNBS，蒙古文格助词连接空白）；
/// - `U+180E`：蒙古文元音分隔符（MVS）；
/// - `U+180B..=U+180D`、`U+180F`：蒙古文自由变体选择符（FVS1–FVS4）。
#[inline]
pub fn is_mongolian_formatting_joiner(ch: char) -> bool {
    matches!(ch, '\u{202F}' | '\u{180A}'..='\u{180F}')
}

/// 判断字符对 `(prev, next)` 是否因传统蒙古文格式连接规范（W3C MLREQ）而禁止断行或两端对齐拉伸。
///
/// 当任一侧为 `U+180E`（MVS）或自由变体选择符 `FVS1–FVS4`，或任一侧为 `U+202F`（NNBS）且
/// 邻接蒙古文（`Script::Mongolian`）时返回 `true`，以保护格后缀整体性与上下文变形。
pub fn mongolian_forbids_break_or_spacing(prev: char, next: char) -> bool {
    let is_mvs_or_fvs = |ch: char| matches!(ch, '\u{180A}'..='\u{180F}');
    if is_mvs_or_fvs(prev) || is_mvs_or_fvs(next) {
        return true;
    }
    if prev == '\u{202F}' || next == '\u{202F}' {
        let sc = maps::script();
        return sc.get(prev) == Script::Mongolian || sc.get(next) == Script::Mongolian;
    }
    false
}

/// 阿拉伯 / 波斯 / 乌尔都书法 Kashida（Tatweel）基线延展候选位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KashidaOpportunity {
    /// 目标词内的 UTF-8 字节偏移（优先位置 1 指向显式 `ـ` U+0640 本身；其余位置指向待延展连接处后字母起始字节）。
    pub byte_offset: usize,
    /// Naskh 书法延展优先级（`1..=5`，数值越小越优先）。
    pub priority: u8,
}

/// 判断字符是否为阿拉伯/波斯/乌尔都正字字母（排除 Tatweel `ـ`、标点、数字与附加音符）。
#[inline]
pub(crate) fn is_arabic_letter(ch: char) -> bool {
    ch != '\u{0640}'
        && maps::script().get(ch) == Script::Arabic
        && maps::general_category().get(ch) == GeneralCategory::OtherLetter
}

/// 判断字符是否属于阿拉伯文 `Lam` 族（与 `Alef` 族形成强制 `Lam-Alef` 合字）。
#[inline]
fn is_arabic_lam(ch: char) -> bool {
    matches!(
        ch,
        '\u{0644}' | '\u{06B5}'..='\u{06B8}' | '\u{08A6}' | '\u{08C7}'
    )
}

/// 判断字符是否属于阿拉伯文 `Alef` 族（与 `Lam` 族形成强制 `Lam-Alef` 合字）。
#[inline]
fn is_arabic_alef(ch: char) -> bool {
    matches!(
        ch,
        '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0627}' | '\u{0671}'
            ..='\u{0673}' | '\u{0675}' | '\u{0773}' | '\u{0774}'
    )
}

/// 判断字符是否属于本项目优先级 3 的词尾目标字母（紧接在其之前的双连位置优先延展）。
#[inline]
fn is_priority3_final(ch: char) -> bool {
    matches!(
        ch,
        // Taa Marbuta / Haa (含乌尔都 Heh Goal) / Dal / Thal
        '\u{0629}' | '\u{0647}' | '\u{06C1}' | '\u{062F}' | '\u{0630}'
        // Alef Maqsura / Yeh / Farsi Yeh / Urdu Bari Yeh
        | '\u{0649}' | '\u{064A}' | '\u{06CC}' | '\u{06D2}'
        // Baa / Taa / Thaa (含波斯/乌尔都 Peh/Tteh) / Kaf / Keheh / Gaf
        | '\u{0628}' | '\u{062A}' | '\u{062B}' | '\u{067E}' | '\u{0679}'
        | '\u{0643}' | '\u{06A9}' | '\u{06AF}'
    )
}

/// 在单个阿拉伯 / 波斯 / 乌尔都连写词内选取至多 1 处最佳 Kashida 基线延展点（W3C ALREQ）。
///
/// 规则摘要：
/// - 词内必须至少包含 2 个阿拉伯文字母；
/// - 透明附标（Harakat / Tashkeel，`JoiningType::Transparent`）不阻断前后字母连写判定，
///   但 `ZWNJ`（`U+200C`，`JoiningType::NonJoining`）作为连写屏障阻断两侧延展；
/// - 仅允许在双侧连写字母（`DualJoining`）与可右连字母（`DualJoining` / `RightJoining`）之间延展，
///   严格避开 `Alef/Dal/Thal/Reh/Zain/Waw` 等仅右连字母之后以及 `Lam + Alef` 强制合字内部；
/// - 本项目的优先级 `1..=5`（数值越小越优先，同优先级靠词尾连接处优先）：
///   1. 词内用户已显式键入的有效 `Tatweel`（`ـ` `U+0640`）；
///   2. `س ش ص ض` 之后；
///   3. 词尾 `ة ه ہ د ذ`、`ى ي ی ے` 或 `ب ت ث پ ٹ ك ک گ` 之前；
///   4. `ط ظ ع غ ف ق` 之后；
///   5. 其他合法的 `DualJoining → DualJoining/RightJoining` 基线连接处。
pub fn find_arabic_kashida_opportunity(word: &str) -> Option<KashidaOpportunity> {
    arabic_kashida_where(word, |_| true)
}

struct JoiningLetter {
    byte: usize,
    ch: char,
    kind: JoiningType,
    arabic: bool,
}

impl JoiningLetter {
    fn explicit_join(letters: &[Self], index: usize) -> bool {
        index > 0
            && index + 1 < letters.len()
            && matches!(
                letters[index - 1].kind,
                JoiningType::DualJoining | JoiningType::LeftJoining | JoiningType::JoinCausing
            )
            && matches!(
                letters[index + 1].kind,
                JoiningType::DualJoining | JoiningType::RightJoining | JoiningType::JoinCausing
            )
    }

    fn joins_next(&self, next: &Self) -> bool {
        self.arabic
            && next.arabic
            && self.kind == JoiningType::DualJoining
            && matches!(
                next.kind,
                JoiningType::DualJoining | JoiningType::RightJoining
            )
            && !(is_arabic_lam(self.ch) && is_arabic_alef(next.ch))
    }

    fn priority(&self, next: &Self, final_letter: bool) -> u8 {
        match self.ch {
            '\u{0633}'..='\u{0636}' => 2,
            _ if final_letter && is_priority3_final(next.ch) => 3,
            '\u{0637}'..='\u{063A}' | '\u{0641}' | '\u{0642}' => 4,
            _ => 5,
        }
    }

    fn candidate(letters: &[Self], i: usize, last: usize) -> Option<KashidaOpportunity> {
        let current = &letters[i];
        if current.ch == '\u{0640}' {
            return Self::explicit_join(letters, i).then_some(KashidaOpportunity {
                byte_offset: current.byte,
                priority: 1,
            });
        }
        let next = letters.get(i + 1)?;
        current.joins_next(next).then(|| KashidaOpportunity {
            byte_offset: next.byte,
            priority: current.priority(next, i + 1 == last),
        })
    }
}

/// 透明附标不改变连写资格，ZWNJ 保留为屏障。先排除落在合字内部、
/// 不同绘制段等不能延展的接缝，再从同一词剩余连接点中选择，不能先选后弃。
pub(crate) fn arabic_kashida_where(
    word: &str,
    eligible: impl Fn(usize) -> bool,
) -> Option<KashidaOpportunity> {
    let kinds = maps::joining_type();
    let letters: Vec<_> = word
        .char_indices()
        .filter_map(|(byte, ch)| {
            let kind = kinds.get(ch);
            (kind != JoiningType::Transparent).then(|| JoiningLetter {
                byte,
                ch,
                kind,
                arabic: is_arabic_letter(ch),
            })
        })
        .collect();
    let last = letters.iter().rposition(|c| c.arabic)?;
    if !letters[..last].iter().any(|c| c.arabic) {
        return None;
    }
    (0..letters.len())
        .filter_map(|i| JoiningLetter::candidate(&letters, i, last))
        .filter(|opp| eligible(opp.byte_offset))
        .min_by_key(|opp| (opp.priority, std::cmp::Reverse(opp.byte_offset)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slices(text: &str) -> Vec<&str> {
        akshara_boundaries(text)
            .windows(2)
            .map(|w| &text[w[0]..w[1]])
            .collect()
    }

    #[test]
    fn brahmic_ilreq_akshara_boundaries() {
        // 天城文：क्षत्रिय = क्ष + त्रि + य。
        assert_eq!(slices("क्षत्रिय"), ["क्ष", "त्रि", "य"]);
        assert_eq!(first_akshara_len("क्षत्रिय"), "क्ष".len());
        assert!(is_inside_akshara("क्षत्रिय", "क".len()));
        assert!(!is_inside_akshara("क्षत्रिय", "क्ष".len()));
        // 天城文 Avagraha 与 Visarga 附着在前置音节上。
        assert_eq!(slices("सोऽहम्"), ["सोऽ", "ह", "म्"]);
        assert_eq!(slices("दुःख"), ["दुः", "ख"]);

        // 孟加拉文：连写簇与 Khanda Ta（ৎ U+09CE）闭音节韵尾。
        assert_eq!(slices("ক্ষ্মী"), ["ক্ষ্মী"]);
        assert_eq!(slices("উৎসব"), ["উৎ", "স", "ব"]);
        assert_eq!(slices("হঠাৎ"), ["হ", "ঠাৎ"]);
        assert_eq!(slices("মৎস্য"), ["মৎ", "স্য"]);

        // 泰米尔文：க்ஷ 与 ஸ்ரீ 合字保持整体，普通死辅音（Pulli）不吞并后一辅音。
        assert_eq!(slices("க்ஷத்திரியன்"), ["க்ஷ", "த்", "தி", "ரி", "ய", "ன்"]);
        assert_eq!(slices("ஸ்ரீராம்"), ["ஸ்ரீ", "ரா", "ம்"]);
        assert_eq!(slices("வணக்கம்"), ["வ", "ண", "க்", "க", "ம்"]);
        assert_eq!(slices("தமிழ்"), ["த", "மி", "ழ்"]);

        // 卡纳达文、古尔穆基文、泰卢固文、古吉拉特文连写簇。
        assert_eq!(slices("ಕ್ಷತ್ರಿಯ"), ["ಕ್ಷ", "ತ್ರಿ", "ಯ"]);
        assert_eq!(slices("ਪ੍ਰੇਮ"), ["ਪ੍ਰੇ", "ਮ"]);
        assert_eq!(slices("క్షత్రియ"), ["క్ష", "త్రి", "య"]);
        assert_eq!(slices("ક્ષત્રિય"), ["ક્ષ", "ત્રિ", "ય"]);

        // 马拉雅拉姆与僧伽罗 ZWJ 连写簇及前置 Dot Reph。
        assert_eq!(
            slices("\u{0D7B}\u{0D4D}\u{0D31}"),
            ["\u{0D7B}\u{0D4D}\u{0D31}"]
        );
        assert_eq!(slices("\u{0D4E}\u{0D15}"), ["\u{0D4E}\u{0D15}"]);
        assert_eq!(
            slices("\u{0D9A}\u{0DCA}\u{200D}\u{0DC2}"),
            ["\u{0D9A}\u{0DCA}\u{200D}\u{0DC2}"]
        );
        assert_eq!(
            slices("\u{0DAD}\u{0DCA}\u{200D}\u{0DBB}"),
            ["\u{0DAD}\u{0DCA}\u{200D}\u{0DBB}"]
        );
        // 僧伽罗不含 ZWJ 的普通杀音辅音不吞并后续音节。
        assert_eq!(slices("පොත්ගුල"), ["පො", "ත්", "ගු", "ල"]);
    }

    #[test]
    fn sealreq_myanmar_khmer_thai_lao_syllables() {
        // 缅甸文：အင်္ဂလိပ် 中的 လိပ် 合并为单一闭音节簇，不把 င်္ဂ 误并入 အ。
        assert_eq!(slices("အင်္ဂလိပ်"), ["အ", "င်္ဂ", "လိပ်"]);
        assert_eq!(first_akshara_len("လိပ်ပြာ"), "လိပ်".len());
        assert!(is_inside_akshara("အင်္ဂလိပ်", "အင်္ဂလိ".len()));
        assert!(!is_inside_akshara("အင်္ဂလိပ်", "အင်္ဂ".len()));
        // 缅甸文带元音的 `တော်`（တ+ေ+ာ+်）是独立新音节，不误并入前音节 `စာ`。
        assert_eq!(slices("စာတော်"), ["စာ", "တော်"]);
        assert_eq!(slices("မြန်မာ"), ["မြန်", "မာ"]);
        assert_eq!(slices("ကျောင်းသား"), ["ကျောင်း", "သား"]);
        assert_eq!(slices("ပစ္စည်း"), ["ပ", "စ္စည်း"]);

        // 高棉文：Coeng 叠辅音链、从属元音与 Robat/Bantoc 保持完整。
        assert_eq!(slices("ស្ត្រី ក្រុម"), ["ស្ត្រី", " ", "ក្រុ", "ម"]);
        assert_eq!(slices("ខ្មែរ"), ["ខ្មែ", "រ"]);
        assert_eq!(first_akshara_len("ស្ត្រី"), "ស្ត្រី".len());
        assert_eq!(slices("ធម៌"), ["ធ", "ម៌"]);
        assert_eq!(slices("កាត់"), ["កា", "ត់"]);

        // 泰文与老挝文：前置元音与后续基辅音合并，重复号/略语号不与前字拆断。
        assert_eq!(slices("เมือง"), ["เมื", "อ", "ง"]);
        assert_eq!(first_akshara_len("เมือง"), "เมื".len());
        assert!(is_inside_akshara("เมือง", "เ".len()));
        assert_eq!(slices("เด็กๆ"), ["เด็", "กๆ"]);
        assert_eq!(slices("หวานฯลฯ"), ["ห", "ว", "า", "นฯ", "ลฯ"]);
        assert_eq!(slices("ເມືອງ"), ["ເມື", "ອ", "ງ"]);
        assert_eq!(slices("ດີໆ"), ["ດີໆ"]);
    }

    #[test]
    fn tlreq_tibetan_syllable_and_line_break_rules() {
        // 藏文正字法音节簇：`བོད་` 含基字、元音、后加字与附着 tsek。
        assert_eq!(slices("བོད་སྐད་"), ["བོད་", "སྐད་"]);
        assert_eq!(first_akshara_len("བོད་སྐད་"), "བོད་".len());

        // tsek 之后允许断行，音节内部与 tsek 之前严禁断行。
        let text = "བོད་སྐད་";
        assert_eq!(tibetan_allows_line_break_at(text, "བ".len()), Some(false));
        assert_eq!(tibetan_allows_line_break_at(text, "བོ".len()), Some(false));
        assert_eq!(tibetan_allows_line_break_at(text, "བོད".len()), Some(false));
        assert_eq!(tibetan_allows_line_break_at(text, "བོད་".len()), Some(true));
        // 下加字（U+0F90 ྐ）与基字之间严禁断行。
        assert_eq!(
            tibetan_allows_line_break_at(text, "བོད་ས".len()),
            Some(false)
        );

        // tsek 后紧跟 shad（། / ༎ / ༔）时严禁断行，防止 shad 落入行首。
        assert_eq!(
            tibetan_allows_line_break_at("བོད་།", "བོད་".len()),
            Some(false)
        );
        assert_eq!(
            tibetan_allows_line_break_at("བོད་༎", "བོད་".len()),
            Some(false)
        );
        assert_eq!(
            tibetan_allows_line_break_at("བོད་༔", "བོད་".len()),
            Some(false)
        );

        // 不换行隔点 `༌`（U+0F0C）两侧严禁断行。
        let nb = "བོད\u{0F0C}སྐད་";
        assert_eq!(tibetan_allows_line_break_at(nb, "བོད".len()), Some(false));
        assert_eq!(
            tibetan_allows_line_break_at(nb, "བོད\u{0F0C}".len()),
            Some(false)
        );

        // 非藏文上下文返回 None。
        assert_eq!(tibetan_allows_line_break_at("hello world", 5), None);
        assert_eq!(tibetan_allows_line_break_at("中文排版", "中文".len()), None);
    }

    #[test]
    fn mlreq_mongolian_joiners_forbid_break_and_spacing() {
        assert!(mongolian_forbids_break_or_spacing('ᠨ', '\u{180A}'));
        assert!(mongolian_forbids_break_or_spacing('\u{180A}', 'ᠠ'));
        assert!(is_mongolian_formatting_joiner('\u{202F}'));
        assert!(is_mongolian_formatting_joiner('\u{180E}'));
        assert!(is_mongolian_formatting_joiner('\u{180B}'));
        assert!(is_mongolian_formatting_joiner('\u{180C}'));
        assert!(is_mongolian_formatting_joiner('\u{180D}'));
        assert!(is_mongolian_formatting_joiner('\u{180F}'));
        assert!(!is_mongolian_formatting_joiner(' '));

        // 蒙古文词干 + NNBS + 格后缀（如 `ᠮᠣᠩᠭᠣᠯ\u{202F}ᠤᠨ`）。
        assert!(mongolian_forbids_break_or_spacing('ᠯ', '\u{202F}'));
        assert!(mongolian_forbids_break_or_spacing('\u{202F}', 'ᠤ'));
        // MVS 与 FVS 两侧严禁断行与拉伸。
        assert!(mongolian_forbids_break_or_spacing('ᠨ', '\u{180E}'));
        assert!(mongolian_forbids_break_or_spacing('\u{180E}', 'ᠠ'));
        assert!(mongolian_forbids_break_or_spacing('ᠠ', '\u{180B}'));
        // 非蒙古文邻接 NNBS（如法文标点）不误判。
        assert!(!mongolian_forbids_break_or_spacing('«', '\u{202F}'));
        assert!(!mongolian_forbids_break_or_spacing('a', 'b'));
    }

    #[test]
    fn eligible_joins_are_ranked_in_word_byte_coordinates() {
        // 附标不打断连接。若首选接缝不可绘制，仍能用靠后的词尾或普通接缝。
        let word = "سَكَتب";
        let a = "سَ".len();
        let b = "سَكَ".len();
        let c = "سَكَت".len();
        for (allowed, expected) in [
            (&[a, b, c][..], Some((a, 2))),
            (&[b, c], Some((c, 3))),
            (&[b], Some((b, 5))),
            (&[], None),
        ] {
            assert_eq!(
                arabic_kashida_where(word, |byte| allowed.contains(&byte))
                    .map(|op| (op.byte_offset, op.priority)),
                expected
            );
        }
        // 空间上相邻也不能在 Lam-Alef 合字或 ZWNJ 两侧延展。
        for blocked in ["لَا", "ت\u{200c}ت"] {
            assert_eq!(arabic_kashida_where(blocked, |_| true), None);
        }
    }

    #[test]
    fn alreq_arabic_kashida_selection() {
        // 避开强制 Lam-Alef 合字与纯右连字母词。
        assert_eq!(find_arabic_kashida_opportunity("لا"), None);
        assert_eq!(find_arabic_kashida_opportunity("لَا"), None);
        assert_eq!(find_arabic_kashida_opportunity("دور"), None);
        assert_eq!(find_arabic_kashida_opportunity("أدب"), None);
        assert_eq!(find_arabic_kashida_opportunity("ورد"), None);
        assert_eq!(find_arabic_kashida_opportunity("أولاد"), None);
        assert_eq!(find_arabic_kashida_opportunity("س"), None);
        assert_eq!(find_arabic_kashida_opportunity("hello"), None);

        // 优先级 1：用户显式 Tatweel（ـ U+0640）优先于 Seen。
        let explicit = find_arabic_kashida_opportunity("سـلام").expect("应命中显式 Tatweel");
        assert_eq!(explicit.priority, 1);
        assert_eq!(explicit.byte_offset, "س".len());

        // 优先级 2：Seen/Sheen/Sad/Dad 之后（避开 سلام 中的 Lam-Alef）。
        let salam = find_arabic_kashida_opportunity("سلام").expect("应命中 سـ");
        assert_eq!(salam.priority, 2);
        assert_eq!(salam.byte_offset, "س".len());
        // 带附标 Harakat 时偏移落在前字附标之后、后字母之前。
        let vocalized = find_arabic_kashida_opportunity("سَلَام").expect("应命中 سَـ");
        assert_eq!(vocalized.priority, 2);
        assert_eq!(vocalized.byte_offset, "سَ".len());
        // 同优先级靠词尾连接处优先（مستشفى 中 ش 后胜过 س 后）。
        let hospital = find_arabic_kashida_opportunity("مستشفى").expect("应命中 شـ");
        assert_eq!(hospital.priority, 2);
        assert_eq!(hospital.byte_offset, "مستش".len());

        // 优先级 3：词尾 ـب / ـة / ـي / ـد 之前。
        let kataba = find_arabic_kashida_opportunity("كتب").expect("应命中 ـب");
        assert_eq!(kataba.priority, 3);
        assert_eq!(kataba.byte_offset, "كت".len());

        let maktaba = find_arabic_kashida_opportunity("مكتبة").expect("应命中 ـة");
        assert_eq!(maktaba.priority, 3);
        assert_eq!(maktaba.byte_offset, "مكتب".len());

        let arabi = find_arabic_kashida_opportunity("عربي").expect("应命中 ـي");
        assert_eq!(arabi.priority, 3);
        assert_eq!(arabi.byte_offset, "عرب".len());

        // 优先级 4：Tah/Ain/Feh/Qaf 之后（قلم 中 قـ 优先于 لـ）。
        let qalam = find_arabic_kashida_opportunity("قلم").expect("应命中 قـ");
        assert_eq!(qalam.priority, 4);
        assert_eq!(qalam.byte_offset, "ق".len());

        // 优先级 5：其余合法双连基线连接处（كلام 避开 لا，命中 كـ）。
        let kalam = find_arabic_kashida_opportunity("كلام").expect("应命中 كـ");
        assert_eq!(kalam.priority, 5);
        assert_eq!(kalam.byte_offset, "ك".len());

        // 波斯文 ZWNJ 阻断连接，但词内其余合法连接仍可命中。
        let persian = find_arabic_kashida_opportunity("می\u{200C}خواهم").expect("应命中 هـم");
        assert_eq!(persian.byte_offset, "می\u{200C}خواه".len());
    }

    #[test]
    fn ascii_and_cjk_boundaries_match_grapheme() {
        assert_eq!(akshara_boundaries(""), vec![0]);
        assert_eq!(first_akshara_len(""), 0);
        assert_eq!(slices("Hello"), ["H", "e", "l", "l", "o"]);
        assert_eq!(slices("永。字"), ["永", "。", "字"]);
        assert!(!is_inside_akshara("Hello", 0));
        assert!(!is_inside_akshara("Hello", 2));
        assert!(!is_inside_akshara("Hello", 5));
        assert!(is_inside_akshara("a\r\nb", 2));
    }
}
