//! CSS Overscroll Behavior 1 §4。解析入口供级联、CSSOM 和脚本指定值复用。
pub const SHORTHAND: &str = "overscroll-behavior";
pub const X: &str = "overscroll-behavior-x";
pub const Y: &str = "overscroll-behavior-y";
pub const INLINE: &str = "overscroll-behavior-inline";
pub const BLOCK: &str = "overscroll-behavior-block";

/// 仅约束用户发起的边界动作。程序化滚动沿用 CSSOM View 的独立路径。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Behavior {
    #[default]
    Auto,
    Contain,
    None,
}

impl Behavior {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "auto" => Self::Auto,
            "contain" => Self::Contain,
            "none" => Self::None,
            _ => return None,
        })
    }
    pub fn css(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Contain => "contain",
            Self::None => "none",
        }
    }
}

/// 流向属性按被声明元素的最终书写模式映射，不随父元素的方向重新解释。
pub fn axes(name: &str, vertical: bool) -> Option<[bool; 2]> {
    let x = match name {
        SHORTHAND => return Some([true, true]),
        X => true,
        Y => false,
        INLINE => !vertical,
        BLOCK => vertical,
        _ => return None,
    };
    Some([x, !x])
}

const GLOBAL: [&str; 5] = ["initial", "inherit", "unset", "revert", "revert-layer"];

pub fn parse(name: &str, lower: &str) -> Option<[&'static str; 2]> {
    axes(name, false)?;
    let mut parts = lower.split_ascii_whitespace();
    let first = parts.next()?;
    let second = parts.next();
    if parts.next().is_some() || (second.is_some() && name != SHORTHAND) {
        return None;
    }
    if second.is_none() && GLOBAL.contains(&first) {
        let keyword = GLOBAL.into_iter().find(|&k| k == first)?;
        return Some([keyword; 2]);
    }
    Some([
        Behavior::parse(first)?.css(),
        Behavior::parse(second.unwrap_or(first))?.css(),
    ])
}

pub(crate) fn parts(name: &str, raw: &str) -> Option<Vec<(&'static str, String)>> {
    let lower = raw.trim().to_ascii_lowercase();
    let values = if lower.contains("var(") {
        if !crate::transition::variables::valid(raw) {
            return None;
        }
        [raw; 2]
    } else {
        parse(name, &lower)?
    };
    if name == SHORTHAND {
        return Some(vec![(X, values[0].into()), (Y, values[1].into())]);
    }
    let key = [X, Y, INLINE, BLOCK].into_iter().find(|&k| k == name)?;
    Some(vec![(key, values[0].into())])
}

pub(crate) fn shorthand(x: &str, y: &str) -> Option<String> {
    if x == y {
        Some(x.to_owned())
    } else if GLOBAL.contains(&x) || GLOBAL.contains(&y) {
        None
    } else {
        Some(format!("{x} {y}"))
    }
}

/// 只传递本组的有序声明，不能把其他行内属性带到布局端。部分覆盖的待代入简写
/// 会在 CSSOM 序列化时变成空串，和流向属性交错的长属性也可能被合并到错误的位置。
pub(crate) fn snapshot(entries: &[crate::transition::inline::Entry]) -> Option<String> {
    let mut needs = false;
    let mut list = Vec::new();
    for entry in entries {
        if axes(&entry.name, false).is_none() {
            continue;
        }
        needs |= entry.pending || matches!(entry.name.as_str(), INLINE | BLOCK);
        list.push((&entry.name, &entry.value, entry.important, entry.pending));
    }
    if needs {
        serde_json::to_string(&list).ok()
    } else {
        None
    }
}
