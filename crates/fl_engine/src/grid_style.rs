//! CSS Grid 1 / 2 的计算值（对应 Blink `ComputedGridTrackList`、`GridPosition`、
//! `ComputedGridTemplateAreas`）：
//! - 轨道列表：命名线、`repeat(<整数>)`、`repeat(auto-fill | auto-fit)`、`minmax()`、
//!   `fit-content()`、`fr`、`subgrid [名字]*`；
//! - `grid-template-areas` 与由它隐式产生的 `名字-start` / `名字-end` 线；
//! - `grid-auto-rows / columns`、`grid-auto-flow`（含 `dense`）；
//! - 项目放置 `grid-row / column-start / end` 及其简写；
//! - `justify-items / self`、`align-items / self`、`justify / align-content` 的网格语义；
//! - 简写 `grid-template`、`grid`、`place-*`，旧别名 `grid-gap` 等。
//!
//! 百分比轨道保留到包含块尺寸已知时再解析；em 等相对单位在计算期按 `LengthContext` 解析。
use super::{
    apply_flex_declaration, box_align, columns, eval_length_px, parse_length_percentage,
    split_top_level, AlignItems, ComputedStyle, LengthContext, LengthPercentage,
};

/// 单个轨道尺寸函数的「宽度」部分。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Breadth {
    Px(f64),
    /// 0..=1 的比例（`50%` 记作 0.5）。
    Percent(f64),
    Fr(f64),
    Auto,
    MinContent,
    MaxContent,
}

impl Breadth {
    /// `<fixed-breadth>`：长度或百分比。
    pub(crate) fn is_fixed(self) -> bool {
        matches!(self, Self::Px(_) | Self::Percent(_))
    }
}

/// 轨道尺寸函数：`min` 永远不是 `fr`（`1fr` 记作 `minmax(auto, 1fr)`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrackSize {
    pub min: Breadth,
    pub max: Breadth,
    /// `fit-content(<长度百分比>)` 的上限；此时 `min = auto`、`max = max-content`。
    pub fit: Option<Breadth>,
}

impl TrackSize {
    pub(crate) const AUTO: Self = Self {
        min: Breadth::Auto,
        max: Breadth::Auto,
        fit: None,
    };

    fn single(b: Breadth) -> Self {
        match b {
            Breadth::Fr(_) => Self {
                min: Breadth::Auto,
                max: b,
                fit: None,
            },
            _ => Self {
                min: b,
                max: b,
                fit: None,
            },
        }
    }

    /// CSS Grid §7.2.3 `<fixed-size>`：auto 重复体与同列表其余轨道必须满足。
    fn is_fixed_size(self) -> bool {
        // `<fixed-breadth>` | `minmax(<fixed>, <任意>)` | `minmax(<非 fr>, <fixed>)`；
        // min 永远不是 fr，所以任一端为定长即可。
        self.fit.is_none() && (self.min.is_fixed() || self.max.is_fixed())
    }
}

/// 轨道列表的一个分量：一组线名或一条轨道。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Component {
    Names(Vec<String>),
    Track(TrackSize),
}

/// `repeat(auto-fill | auto-fit, …)` 的重复体。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AutoRepeat {
    pub fit: bool,
    pub body: Vec<Component>,
}

/// `grid-template-rows / columns` 的计算值。空表示 `none`。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TrackList {
    /// auto 重复之前的分量（没有 auto 重复时就是全部）。
    pub head: Vec<Component>,
    pub repeat: Option<AutoRepeat>,
    pub tail: Vec<Component>,
    /// `subgrid [名字]*`：本轴沿用父网格的轨道；内层为各条线的名字（不含 auto-fill 重复体）。
    pub subgrid: Option<Vec<Vec<String>>>,
    /// subgrid 名字列表里的 `repeat(auto-fill, [名字]+)`：`(插入位置, 重复体)`。
    /// 重复次数要等子网格跨度确定后才能求（CSS Grid 2 §9.2，见 [`TrackList::subgrid_line_names`]）。
    pub subgrid_fill: Option<(usize, Vec<Vec<String>>)>,
}

/// 按给定的 auto 重复次数展开后的显式轨道。
#[derive(Clone, Debug, Default)]
pub(crate) struct Expanded {
    pub tracks: Vec<TrackSize>,
    /// 长度为 `tracks.len() + 1`：每条网格线的名字。
    pub names: Vec<Vec<String>>,
    /// auto 重复展开出的轨道：`(首条轨道下标, 轨道数, 是否 auto-fit)`。
    pub repeat: Option<(usize, usize, bool)>,
}

impl TrackList {
    /// subgrid 跨 `lines - 1` 条轨道时各条线的名字（长度恰为 `lines`）。
    ///
    /// `repeat(auto-fill, …)` 在不超出线数的前提下尽量多重复（Blink
    /// `ComputedGridTrackList` 的 subgrid 自动重复：`(线数 - 固定名字数) / 重复体长度`，向下取整，
    /// 可以是 0 次）；多出的名字丢弃，缺的线没有名字。
    pub(crate) fn subgrid_line_names(&self, lines: usize) -> Vec<Vec<String>> {
        let mut names = self.subgrid.clone().unwrap_or_default();
        if let Some((at, body)) = &self.subgrid_fill {
            if !body.is_empty() {
                let reps = lines.saturating_sub(names.len()) / body.len();
                let at = (*at).min(names.len());
                let fill: Vec<Vec<String>> = (0..reps.min(MAX_TRACKS))
                    .flat_map(|_| body.iter().cloned())
                    .collect();
                let tail = names.split_off(at);
                names.extend(fill);
                names.extend(tail);
            }
        }
        names.resize(lines, Vec::new());
        names
    }

    /// 未指定跨度的 subgrid 按名字列表决定跨度（线数 - 1，至少 1）；auto-fill 重复体不计入。
    pub(crate) fn subgrid_span_hint(&self) -> Option<u32> {
        self.subgrid
            .as_ref()
            .map(|n| n.len().saturating_sub(1).max(1) as u32)
    }

    /// 非 auto 重复部分与重复体各自的轨道。用于求 auto 重复次数（§7.2.3.2）。
    pub(crate) fn repeat_parts(&self) -> Option<(Vec<TrackSize>, Vec<TrackSize>)> {
        let rep = self.repeat.as_ref()?;
        let tracks = |list: &[Component]| -> Vec<TrackSize> {
            list.iter()
                .filter_map(|c| match c {
                    Component::Track(t) => Some(*t),
                    Component::Names(_) => None,
                })
                .collect()
        };
        let mut fixed = tracks(&self.head);
        fixed.extend(tracks(&self.tail));
        Some((fixed, tracks(&rep.body)))
    }

    /// 线名在重复边界处合并：`[a] repeat(auto-fill, [b] 10px [c]) [d]` 的首条线名为 a b。
    pub(crate) fn expand(&self, repetitions: usize) -> Expanded {
        let mut out = Expanded {
            tracks: Vec::new(),
            names: vec![Vec::new()],
            repeat: None,
        };
        let push = |out: &mut Expanded, list: &[Component]| {
            for c in list {
                match c {
                    Component::Names(n) => {
                        if let Some(last) = out.names.last_mut() {
                            for name in n {
                                if !last.contains(name) {
                                    last.push(name.clone());
                                }
                            }
                        }
                    }
                    Component::Track(t) => {
                        out.tracks.push(*t);
                        out.names.push(Vec::new());
                    }
                }
            }
        };
        push(&mut out, &self.head);
        if let Some(rep) = &self.repeat {
            let first = out.tracks.len();
            for _ in 0..repetitions {
                push(&mut out, &rep.body);
            }
            out.repeat = Some((first, out.tracks.len() - first, rep.fit));
        }
        push(&mut out, &self.tail);
        out
    }
}

/// `grid-template-areas` 的计算值。区域用 0 起的网格线下标 `[行起, 行止, 列起, 列止]`。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Areas {
    pub rows: usize,
    pub columns: usize,
    pub named: Vec<(String, [usize; 4])>,
}

/// `grid-row-start` 等单个放置属性（CSS Grid §8.3）。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Line {
    #[default]
    Auto,
    /// `<整数> && <名字>?`，整数非零。
    Index(i32, Option<String>),
    /// `span && [<正整数> || <名字>]`。
    Span(u32, Option<String>),
    /// 单独的 `<custom-ident>`：先找 `名字-start / 名字-end`，否则等同 `1 名字`。
    Ident(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Placement {
    pub row_start: Line,
    pub row_end: Line,
    pub column_start: Line,
    pub column_end: Line,
}

/// `justify-content / align-content` 的网格语义（CSS Box Alignment 3 §5）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ContentAlign {
    #[default]
    Normal,
    Stretch,
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Left,
    Right,
}

/// 网格容器与网格项目的全部计算值。不继承：子元素的 `ComputedStyle` 一律取默认值。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Grid {
    pub active: bool,
    pub columns: TrackList,
    pub rows: TrackList,
    pub areas: Option<Areas>,
    /// 空表示 `auto`。隐式轨道按此模式循环取尺寸。
    pub auto_columns: Vec<TrackSize>,
    pub auto_rows: Vec<TrackSize>,
    pub flow_column: bool,
    pub dense: bool,
    pub placement: Placement,
    /// `justify-items / justify-self`；块轴的 `align-items / align-self` 与弹性布局共用
    /// [`ComputedStyle::align_items`] / [`ComputedStyle::align_self`]。
    pub justify_items: AlignItems,
    pub justify_self: AlignItems,
    pub justify_content: ContentAlign,
    pub align_content: ContentAlign,
    /// `justify-content / align-content` 的 `safe` 溢出对齐：溢出时剩余空间按 0
    /// （Blink `ComputeSetGeometry` 的 `FreeSpace`）。
    pub justify_content_safe: bool,
    pub align_content_safe: bool,
    /// 行 / 列间距的原始值；百分比要按网格容器内容盒解析，`None` 表示 `normal`。
    pub row_gap: Option<LengthPercentage>,
    pub column_gap: Option<LengthPercentage>,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            active: false,
            columns: TrackList::default(),
            rows: TrackList::default(),
            areas: None,
            auto_columns: Vec::new(),
            auto_rows: Vec::new(),
            flow_column: false,
            dense: false,
            placement: Placement::default(),
            justify_items: AlignItems::Normal,
            justify_self: AlignItems::Auto,
            justify_content: ContentAlign::Normal,
            align_content: ContentAlign::Normal,
            justify_content_safe: false,
            align_content_safe: false,
            row_gap: None,
            column_gap: None,
        }
    }
}

// ---------------------------------------------------------------- 词法

/// 在括号、方括号与引号之外按空白切分；`[a b]`、`minmax(1px, 2fr)`、`"a b"` 各为一个记号。
fn tokens(s: &str) -> Option<Vec<&str>> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut paren = 0usize;
        let mut bracket = 0usize;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                    i += 1;
                    if paren == 0 && bracket == 0 {
                        break;
                    }
                    continue;
                }
                i += 1;
                continue;
            }
            if paren == 0 && bracket == 0 && b.is_ascii_whitespace() {
                break;
            }
            match b {
                b'"' | b'\'' => {
                    if paren == 0 && bracket == 0 && i != start {
                        // 字符串紧贴前一记号：在此切开。
                        break;
                    }
                    quote = Some(b);
                }
                b'(' => paren += 1,
                b')' => paren = paren.checked_sub(1)?,
                b'[' => bracket += 1,
                b']' => {
                    bracket = bracket.checked_sub(1)?;
                    if bracket == 0 && paren == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if quote.is_some() || paren != 0 || bracket != 0 {
            return None;
        }
        out.push(&s[start..i]);
    }
    Some(out)
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let first_ok = first.is_alphabetic() || first == '_' || first == '-' || !first.is_ascii();
    first_ok
        && !first.is_ascii_digit()
        && !(first == '-' && s[1..].starts_with(|c: char| c.is_ascii_digit()))
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || !c.is_ascii())
}

/// `<custom-ident>`：排除 CSS 全局关键字与网格保留字。
fn custom_ident(s: &str) -> Option<String> {
    let lower = s.to_ascii_lowercase();
    if !is_ident(s)
        || matches!(
            lower.as_str(),
            "span" | "auto" | "inherit" | "initial" | "unset" | "default" | "revert"
        )
    {
        return None;
    }
    Some(s.to_owned())
}

fn function<'a>(token: &'a str, name: &str) -> Option<&'a str> {
    let open = token.find('(')?;
    if !token[..open].eq_ignore_ascii_case(name) {
        return None;
    }
    token[open + 1..].strip_suffix(')')
}

// ---------------------------------------------------------------- 轨道

fn non_negative(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x >= 0.)
}

fn length(value: &str, ctx: LengthContext) -> Option<f64> {
    // 只有 0 允许省略单位。
    if value.parse::<f64>().is_ok_and(|x| x != 0.) {
        return None;
    }
    eval_length_px(value, ctx).filter(|x| x.is_finite() && *x >= 0.)
}

fn length_percentage(value: &str, ctx: LengthContext) -> Option<Breadth> {
    if let Some(n) = value.strip_suffix('%') {
        return Some(Breadth::Percent(non_negative(n)? / 100.));
    }
    Some(Breadth::Px(length(value, ctx)?))
}

fn breadth(value: &str, ctx: LengthContext) -> Option<Breadth> {
    match value.to_ascii_lowercase().as_str() {
        "auto" => Some(Breadth::Auto),
        "min-content" => Some(Breadth::MinContent),
        "max-content" => Some(Breadth::MaxContent),
        lower => {
            if let Some(n) = lower.strip_suffix("fr") {
                if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                    return Some(Breadth::Fr(non_negative(n)?));
                }
            }
            length_percentage(value, ctx)
        }
    }
}

fn track_size(token: &str, ctx: LengthContext) -> Option<TrackSize> {
    if let Some(args) = function(token, "minmax") {
        let parts = split_top_level(args, b',');
        let [min, max] = parts.as_slice() else {
            return None;
        };
        let min = breadth(min.trim(), ctx)?;
        let max = breadth(max.trim(), ctx)?;
        if matches!(min, Breadth::Fr(_)) {
            return None;
        }
        return Some(TrackSize {
            min,
            max,
            fit: None,
        });
    }
    if let Some(arg) = function(token, "fit-content") {
        return Some(TrackSize {
            min: Breadth::Auto,
            max: Breadth::MaxContent,
            fit: Some(length_percentage(arg.trim(), ctx)?),
        });
    }
    Some(TrackSize::single(breadth(token, ctx)?))
}

fn line_names(token: &str) -> Option<Vec<String>> {
    let inner = token.strip_prefix('[')?.strip_suffix(']')?;
    inner
        .split_ascii_whitespace()
        .map(custom_ident)
        .collect::<Option<Vec<_>>>()
}

/// 一次声明最多展开的轨道数（Blink `kGridMaxTracks` 同量级的保护）。
const MAX_TRACKS: usize = 1000;

fn components(tokens: &[&str], ctx: LengthContext, out: &mut Vec<Component>) -> Option<()> {
    for &t in tokens {
        if t.starts_with('[') {
            out.push(Component::Names(line_names(t)?));
        } else {
            out.push(Component::Track(track_size(t, ctx)?));
        }
    }
    Some(())
}

fn track_count(list: &[Component]) -> usize {
    list.iter()
        .filter(|c| matches!(c, Component::Track(_)))
        .count()
}

/// 解析 `grid-template-rows / columns` 的值。
pub(crate) fn parse_track_list(value: &str, ctx: LengthContext) -> Option<TrackList> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(TrackList::default());
    }
    let toks = tokens(value)?;
    if toks
        .first()
        .is_some_and(|t| t.eq_ignore_ascii_case("subgrid"))
    {
        let mut names = Vec::new();
        let mut fill: Option<(usize, Vec<Vec<String>>)> = None;
        for t in &toks[1..] {
            if let Some(args) = function(t, "repeat") {
                let parts = split_top_level(args, b',');
                let [count, body] = parts.as_slice() else {
                    return None;
                };
                let body: Vec<Vec<String>> = tokens(body)?
                    .into_iter()
                    .map(line_names)
                    .collect::<Option<_>>()?;
                if body.is_empty() {
                    return None;
                }
                if count.trim().eq_ignore_ascii_case("auto-fill") {
                    // 每个名字列表最多一个 auto-fill；重复次数到排版时按跨度求。
                    if fill.is_some() {
                        return None;
                    }
                    fill = Some((names.len(), body));
                    continue;
                }
                let n = count.trim().parse::<usize>().ok().filter(|&n| n > 0)?;
                for _ in 0..n.min(MAX_TRACKS) {
                    names.extend(body.iter().cloned());
                }
            } else {
                names.push(line_names(t)?);
            }
        }
        return Some(TrackList {
            subgrid: Some(names),
            subgrid_fill: fill,
            ..TrackList::default()
        });
    }
    let mut list = TrackList::default();
    let mut in_tail = false;
    for t in toks {
        // 本记号产生的分量，最后按是否已过 auto 重复追加到 head 或 tail。
        let mut produced: Vec<Component> = Vec::new();
        if let Some(args) = function(t, "repeat") {
            let parts = split_top_level(args, b',');
            let [count, body] = parts.as_slice() else {
                return None;
            };
            let mut group = Vec::new();
            components(&tokens(body)?, ctx, &mut group)?;
            if track_count(&group) == 0 {
                return None;
            }
            match count.trim().to_ascii_lowercase().as_str() {
                c @ ("auto-fill" | "auto-fit") => {
                    if list.repeat.is_some() {
                        return None;
                    }
                    list.repeat = Some(AutoRepeat {
                        fit: c == "auto-fit",
                        body: group,
                    });
                    in_tail = true;
                }
                c => {
                    let n = c.parse::<usize>().ok().filter(|&n| n > 0)?;
                    let existing = track_count(&list.head) + track_count(&list.tail);
                    if n.saturating_mul(track_count(&group)) > MAX_TRACKS - existing.min(MAX_TRACKS)
                    {
                        return None;
                    }
                    for _ in 0..n {
                        produced.extend(group.iter().cloned());
                    }
                }
            }
        } else if t.starts_with('[') {
            produced.push(Component::Names(line_names(t)?));
        } else {
            produced.push(Component::Track(track_size(t, ctx)?));
        }
        // auto 重复本身已记入 list.repeat；其后的分量属于 tail。
        if in_tail {
            list.tail.extend(produced);
        } else {
            list.head.extend(produced);
        }
        if track_count(&list.head) + track_count(&list.tail) > MAX_TRACKS {
            return None;
        }
    }
    let total = track_count(&list.head)
        + track_count(&list.tail)
        + list.repeat.as_ref().map_or(0, |r| track_count(&r.body));
    if total == 0 {
        return None;
    }
    // `<auto-track-list>`：有 auto 重复时，其余轨道与重复体都必须是 `<fixed-size>`。
    if list.repeat.is_some() {
        let (fixed, body) = list.repeat_parts()?;
        if !body.iter().all(|t| t.is_fixed_size()) || !fixed.iter().all(|t| t.is_fixed_size()) {
            return None;
        }
    }
    Some(list)
}

/// `grid-auto-rows / columns`：一组不含线名与重复的轨道尺寸。
fn parse_auto_tracks(value: &str, ctx: LengthContext) -> Option<Vec<TrackSize>> {
    let list = tokens(value)?
        .into_iter()
        .map(|t| track_size(t, ctx))
        .collect::<Option<Vec<_>>>()?;
    (!list.is_empty()).then_some(list)
}

// ---------------------------------------------------------------- 区域

/// CSS Grid §7.3：每个字符串是一行；名字连续串为命名单元，`.` 连续串为空单元。
fn area_row(s: &str) -> Option<Vec<Option<String>>> {
    let mut cells = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_whitespace() {
            chars.next();
        } else if c == '.' {
            while chars.peek() == Some(&'.') {
                chars.next();
            }
            cells.push(None);
        } else if c.is_alphanumeric() || c == '_' || c == '-' || !c.is_ascii() {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_alphanumeric() || c == '_' || c == '-' || !c.is_ascii() {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            cells.push(Some(name));
        } else {
            // 垃圾记号使整条声明无效。
            return None;
        }
    }
    (!cells.is_empty()).then_some(cells)
}

fn unquote(token: &str) -> Option<&str> {
    let q = token.as_bytes().first().copied()?;
    if q != b'"' && q != b'\'' {
        return None;
    }
    token[1..].strip_suffix(q as char)
}

fn build_areas(rows: &[&str]) -> Option<Areas> {
    let mut grid: Vec<Vec<Option<String>>> = Vec::new();
    for r in rows {
        grid.push(area_row(r)?);
    }
    let columns = grid.first()?.len();
    if grid.iter().any(|r| r.len() != columns) {
        return None;
    }
    let mut named: Vec<(String, [usize; 4])> = Vec::new();
    for (ri, row) in grid.iter().enumerate() {
        for (ci, cell) in row.iter().enumerate() {
            let Some(name) = cell else { continue };
            if let Some((_, rect)) = named.iter_mut().find(|(n, _)| n == name) {
                rect[0] = rect[0].min(ri);
                rect[1] = rect[1].max(ri + 1);
                rect[2] = rect[2].min(ci);
                rect[3] = rect[3].max(ci + 1);
            } else {
                named.push((name.clone(), [ri, ri + 1, ci, ci + 1]));
            }
        }
    }
    // 每个命名区域必须恰好是一个填满的矩形。
    for (name, [r0, r1, c0, c1]) in &named {
        let count = grid
            .iter()
            .flatten()
            .filter(|c| c.as_deref() == Some(name.as_str()))
            .count();
        if count != (r1 - r0) * (c1 - c0) {
            return None;
        }
        for row in &grid[*r0..*r1] {
            if row[*c0..*c1]
                .iter()
                .any(|c| c.as_deref() != Some(name.as_str()))
            {
                return None;
            }
        }
    }
    Some(Areas {
        rows: grid.len(),
        columns,
        named,
    })
}

fn parse_areas(value: &str) -> Option<Option<Areas>> {
    if value.trim().eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let rows = tokens(value)?
        .into_iter()
        .map(unquote)
        .collect::<Option<Vec<_>>>()?;
    Some(Some(build_areas(&rows)?))
}

/// `grid-template` 的 `[ <线名>? <字符串> <轨道>? <线名>? ]+ [ / <显式轨道列表> ]?` 形式。
fn parse_template_with_areas(
    left: &str,
    right: Option<&str>,
    ctx: LengthContext,
) -> Option<(TrackList, TrackList, Areas)> {
    let toks = tokens(left)?;
    let mut rows = TrackList::default();
    let mut strings: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let mut leading = None;
        if toks[i].starts_with('[') {
            leading = Some(line_names(toks[i])?);
            i += 1;
        }
        let s = unquote(toks.get(i)?)?;
        strings.push(s);
        i += 1;
        if let Some(names) = leading {
            rows.head.push(Component::Names(names));
        }
        let mut size = TrackSize::AUTO;
        if let Some(t) = toks.get(i) {
            if !t.starts_with('[') && unquote(t).is_none() {
                size = track_size(t, ctx)?;
                i += 1;
            }
        }
        rows.head.push(Component::Track(size));
        if let Some(t) = toks.get(i) {
            if t.starts_with('[') {
                rows.head.push(Component::Names(line_names(t)?));
                i += 1;
            }
        }
    }
    let areas = build_areas(&strings)?;
    let columns = match right {
        Some(r) => {
            let list = parse_track_list(r, ctx)?;
            // 此形式不允许 auto 重复与 subgrid。
            if list.repeat.is_some() || list.subgrid.is_some() {
                return None;
            }
            list
        }
        None => TrackList::default(),
    };
    Some((rows, columns, areas))
}

/// `grid-template` 的三元组：行、列、区域。
fn parse_template(
    value: &str,
    ctx: LengthContext,
) -> Option<(TrackList, TrackList, Option<Areas>)> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some((TrackList::default(), TrackList::default(), None));
    }
    let parts = split_top_level(value, b'/');
    let (left, right) = match parts.as_slice() {
        [one] => (one.trim(), None),
        [l, r] => (l.trim(), Some(r.trim())),
        _ => return None,
    };
    if left.contains('"') || left.contains('\'') {
        let (rows, columns, areas) = parse_template_with_areas(left, right, ctx)?;
        return Some((rows, columns, Some(areas)));
    }
    let right = right?;
    Some((
        parse_track_list(left, ctx)?,
        parse_track_list(right, ctx)?,
        None,
    ))
}

// ---------------------------------------------------------------- 放置

fn parse_line(value: &str) -> Option<Line> {
    let toks: Vec<&str> = value.split_ascii_whitespace().collect();
    if toks.is_empty() {
        return None;
    }
    if toks.len() == 1 && toks[0].eq_ignore_ascii_case("auto") {
        return Some(Line::Auto);
    }
    let mut span = false;
    let mut number: Option<i32> = None;
    let mut name: Option<String> = None;
    for t in &toks {
        if t.eq_ignore_ascii_case("span") {
            if span {
                return None;
            }
            span = true;
        } else if let Ok(n) = t.parse::<i32>() {
            if number.is_some() {
                return None;
            }
            number = Some(n.clamp(-10_000, 10_000));
        } else {
            if name.is_some() {
                return None;
            }
            name = Some(custom_ident(t)?);
        }
    }
    // `span` 必须在首或末位（`span 2 a` / `2 a span` 合法，`2 span a` 不合法）。
    if span
        && !(toks[0].eq_ignore_ascii_case("span")
            || toks[toks.len() - 1].eq_ignore_ascii_case("span"))
    {
        return None;
    }
    if span {
        let n = number.unwrap_or(1);
        if n <= 0 {
            return None;
        }
        return Some(Line::Span(n as u32, name));
    }
    match (number, name) {
        (Some(0), _) => None,
        (Some(n), name) => Some(Line::Index(n, name)),
        (None, Some(name)) => Some(Line::Ident(name)),
        (None, None) => None,
    }
}

/// 简写省略的结束端：起点是单独的名字时取同名，否则为 auto。
fn implied_end(start: &Line) -> Line {
    match start {
        Line::Ident(n) => Line::Ident(n.clone()),
        _ => Line::Auto,
    }
}

fn parse_line_pair(value: &str) -> Option<(Line, Line)> {
    let parts = split_top_level(value, b'/');
    match parts.as_slice() {
        [a] => {
            let a = parse_line(a.trim())?;
            let b = implied_end(&a);
            Some((a, b))
        }
        [a, b] => Some((parse_line(a.trim())?, parse_line(b.trim())?)),
        _ => None,
    }
}

fn parse_area(value: &str) -> Option<Placement> {
    let parts = split_top_level(value, b'/');
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let lines = parts
        .iter()
        .map(|p| parse_line(p.trim()))
        .collect::<Option<Vec<_>>>()?;
    let row_start = lines[0].clone();
    let column_start = lines
        .get(1)
        .cloned()
        .unwrap_or_else(|| implied_end(&row_start));
    let row_end = lines
        .get(2)
        .cloned()
        .unwrap_or_else(|| implied_end(&row_start));
    let column_end = lines
        .get(3)
        .cloned()
        .unwrap_or_else(|| implied_end(&column_start));
    Some(Placement {
        row_start,
        row_end,
        column_start,
        column_end,
    })
}

// ---------------------------------------------------------------- 对齐

/// 内容对齐的网格语义（共用解析见 [`box_align`]）：基线内容对齐回退为 start，`flex-start /
/// flex-end` 等同 `start / end`。返回（对齐，是否 safe）。
fn grid_content(value: box_align::ContentValue) -> (ContentAlign, bool) {
    use box_align::{ContentDistribution as D, ContentPosition as P, ContentValue as V};
    match value {
        V::Normal => (ContentAlign::Normal, false),
        V::Baseline => (ContentAlign::Start, false),
        V::Distribution(D::Stretch) => (ContentAlign::Stretch, false),
        V::Distribution(D::SpaceBetween) => (ContentAlign::SpaceBetween, false),
        V::Distribution(D::SpaceAround) => (ContentAlign::SpaceAround, false),
        V::Distribution(D::SpaceEvenly) => (ContentAlign::SpaceEvenly, false),
        V::Position { position, safe } => (
            match position {
                P::Start | P::FlexStart => ContentAlign::Start,
                P::End | P::FlexEnd => ContentAlign::End,
                P::Center => ContentAlign::Center,
                P::Left => ContentAlign::Left,
                P::Right => ContentAlign::Right,
            },
            safe,
        ),
    }
}

/// 自身对齐的网格语义：`legacy` 只影响继承，对网格项目等同 normal。
fn grid_self(value: box_align::SelfValue) -> AlignItems {
    match value {
        box_align::SelfValue::Item { align, .. } => align,
        box_align::SelfValue::Legacy(_) => AlignItems::Normal,
    }
}

// ---------------------------------------------------------------- 应用

fn grid_flow(value: &str) -> Option<(bool, bool)> {
    let mut column = None;
    let mut dense = false;
    for t in value.split_ascii_whitespace() {
        match t.to_ascii_lowercase().as_str() {
            "row" if column.is_none() => column = Some(false),
            "column" if column.is_none() => column = Some(true),
            "dense" if !dense => dense = true,
            _ => return None,
        }
    }
    if column.is_none() && !dense {
        return None;
    }
    Some((column.unwrap_or(false), dense))
}

/// `grid` 简写的 `auto-flow` 形式：`auto-flow dense? <轨道>*`。
fn auto_flow_side(value: &str, ctx: LengthContext) -> Option<Option<(bool, Vec<TrackSize>)>> {
    let toks = tokens(value)?;
    let mut flow = false;
    let mut dense = false;
    let mut rest = Vec::new();
    for t in toks {
        match t.to_ascii_lowercase().as_str() {
            "auto-flow" if !flow && rest.is_empty() => flow = true,
            "dense" if !dense && rest.is_empty() => dense = true,
            _ => rest.push(t),
        }
    }
    if !flow {
        return Some(None);
    }
    let tracks = if rest.is_empty() {
        Vec::new()
    } else {
        rest.iter()
            .map(|t| track_size(t, ctx))
            .collect::<Option<Vec<_>>>()?
    };
    Some(Some((dense, tracks)))
}

fn apply_grid_shorthand(g: &mut Grid, value: &str, ctx: LengthContext) -> Option<()> {
    let parts = split_top_level(value, b'/');
    if let [left, right] = parts.as_slice() {
        if let Some((dense, auto_rows)) = auto_flow_side(left, ctx)? {
            let columns = parse_track_list(right, ctx)?;
            *g = Grid {
                active: g.active,
                columns,
                auto_rows,
                dense,
                placement: g.placement.clone(),
                ..reset_container(g)
            };
            return Some(());
        }
        if let Some((dense, auto_columns)) = auto_flow_side(right, ctx)? {
            let rows = parse_track_list(left, ctx)?;
            *g = Grid {
                active: g.active,
                rows,
                auto_columns,
                flow_column: true,
                dense,
                placement: g.placement.clone(),
                ..reset_container(g)
            };
            return Some(());
        }
    }
    let (rows, columns, areas) = parse_template(value, ctx)?;
    *g = Grid {
        active: g.active,
        rows,
        columns,
        areas,
        placement: g.placement.clone(),
        ..reset_container(g)
    };
    Some(())
}

/// `grid` 简写重置的容器属性取初始值，其余（对齐、间距、项目属性）保持不变。
fn reset_container(g: &Grid) -> Grid {
    Grid {
        columns: TrackList::default(),
        rows: TrackList::default(),
        areas: None,
        auto_columns: Vec::new(),
        auto_rows: Vec::new(),
        flow_column: false,
        dense: false,
        ..g.clone()
    }
}

fn gap_raw(value: &str, ctx: LengthContext) -> Option<Option<LengthPercentage>> {
    if value.eq_ignore_ascii_case("normal") {
        return Some(None);
    }
    let gap = parse_length_percentage(value, ctx)?;
    match gap {
        LengthPercentage::Px(v) | LengthPercentage::Percent(v) if v < 0. => None,
        _ => Some(Some(gap)),
    }
}

/// 处理网格属性。返回 `true` 表示本声明已完全处理；对齐与间距这类与 flex 共享的属性
/// 只记录网格语义并返回 `false`，让后续的 flex / 多栏处理继续写入共享字段。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) -> bool {
    if !key.starts_with("grid")
        && !matches!(
            key,
            "justify-items"
                | "justify-self"
                | "justify-content"
                | "align-content"
                | "place-items"
                | "place-self"
                | "place-content"
                | "row-gap"
                | "gap"
                | "column-gap"
        )
    {
        return false;
    }
    let lower = value.trim().to_ascii_lowercase();
    let inherit = lower == "inherit";
    let initial = matches!(lower.as_str(), "initial" | "unset" | "revert");
    let fresh = Grid::default();
    let src: &Grid = if inherit { &parent.grid } else { &fresh };
    let keyword = inherit || initial;
    let g = &mut style.grid;
    match key {
        "grid-template-columns" | "grid-template-rows" => {
            let rows = key.ends_with("rows");
            let parsed = if keyword {
                Some(if rows {
                    src.rows.clone()
                } else {
                    src.columns.clone()
                })
            } else {
                parse_track_list(value, ctx)
            };
            if let Some(list) = parsed {
                if rows {
                    g.rows = list;
                } else {
                    g.columns = list;
                }
            }
        }
        "grid-template-areas" => {
            if keyword {
                g.areas = src.areas.clone();
            } else if let Some(a) = parse_areas(value) {
                g.areas = a;
            }
        }
        "grid-template" => {
            if keyword {
                g.rows = src.rows.clone();
                g.columns = src.columns.clone();
                g.areas = src.areas.clone();
            } else if let Some((rows, columns, areas)) = parse_template(value, ctx) {
                g.rows = rows;
                g.columns = columns;
                g.areas = areas;
            }
        }
        "grid" => {
            if keyword {
                let placement = g.placement.clone();
                let active = g.active;
                *g = Grid {
                    active,
                    placement,
                    ..reset_container(src)
                };
                g.rows = src.rows.clone();
                g.columns = src.columns.clone();
                g.areas = src.areas.clone();
                g.auto_rows = src.auto_rows.clone();
                g.auto_columns = src.auto_columns.clone();
                g.flow_column = src.flow_column;
                g.dense = src.dense;
            } else {
                let _ = apply_grid_shorthand(g, value, ctx);
            }
        }
        "grid-auto-columns" | "grid-auto-rows" => {
            let rows = key.ends_with("rows");
            let parsed = if keyword {
                Some(if rows {
                    src.auto_rows.clone()
                } else {
                    src.auto_columns.clone()
                })
            } else {
                parse_auto_tracks(value, ctx)
            };
            if let Some(list) = parsed {
                // 单个 auto 与空表等价。
                let list = if list == [TrackSize::AUTO] {
                    Vec::new()
                } else {
                    list
                };
                if rows {
                    g.auto_rows = list;
                } else {
                    g.auto_columns = list;
                }
            }
        }
        "grid-auto-flow" => {
            if keyword {
                g.flow_column = src.flow_column;
                g.dense = src.dense;
            } else if let Some((column, dense)) = grid_flow(value) {
                g.flow_column = column;
                g.dense = dense;
            }
        }
        "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => {
            let parsed = if keyword {
                Some(match key {
                    "grid-row-start" => src.placement.row_start.clone(),
                    "grid-row-end" => src.placement.row_end.clone(),
                    "grid-column-start" => src.placement.column_start.clone(),
                    _ => src.placement.column_end.clone(),
                })
            } else {
                parse_line(value.trim())
            };
            if let Some(line) = parsed {
                match key {
                    "grid-row-start" => g.placement.row_start = line,
                    "grid-row-end" => g.placement.row_end = line,
                    "grid-column-start" => g.placement.column_start = line,
                    _ => g.placement.column_end = line,
                }
            }
        }
        "grid-row" | "grid-column" => {
            let parsed = if keyword {
                Some(if key == "grid-row" {
                    (
                        src.placement.row_start.clone(),
                        src.placement.row_end.clone(),
                    )
                } else {
                    (
                        src.placement.column_start.clone(),
                        src.placement.column_end.clone(),
                    )
                })
            } else {
                parse_line_pair(value)
            };
            if let Some((a, b)) = parsed {
                if key == "grid-row" {
                    g.placement.row_start = a;
                    g.placement.row_end = b;
                } else {
                    g.placement.column_start = a;
                    g.placement.column_end = b;
                }
            }
        }
        "grid-area" => {
            let parsed = if keyword {
                Some(src.placement.clone())
            } else {
                parse_area(value)
            };
            if let Some(p) = parsed {
                g.placement = p;
            }
        }
        "justify-items" | "justify-self" => {
            let parsed = if keyword {
                Some(if key == "justify-items" {
                    src.justify_items
                } else {
                    src.justify_self
                })
            } else {
                let property = if key == "justify-items" {
                    box_align::SelfProperty::JustifyItems
                } else {
                    box_align::SelfProperty::JustifySelf
                };
                box_align::parse_self(value, property).map(grid_self)
            };
            match parsed {
                Some(a) if key == "justify-items" => g.justify_items = a,
                Some(a) => g.justify_self = a,
                None => {}
            }
        }
        "justify-content" | "align-content" => {
            let justify = key == "justify-content";
            let parsed = if keyword {
                Some(if justify {
                    (src.justify_content, src.justify_content_safe)
                } else {
                    (src.align_content, src.align_content_safe)
                })
            } else {
                let axis = if justify {
                    box_align::ContentAxis::Justify
                } else {
                    box_align::ContentAxis::Align
                };
                box_align::parse_content(value, axis).map(grid_content)
            };
            if let Some((a, safe)) = parsed {
                if justify {
                    (g.justify_content, g.justify_content_safe) = (a, safe);
                } else {
                    (g.align_content, g.align_content_safe) = (a, safe);
                }
            }
            // 弹性布局按 flex_style 自己的取值表写入同名属性。
            return false;
        }
        "place-items" | "place-self" | "place-content" => {
            // 交叉 / 块轴的 `align-items / align-self` 由 flex_style 写入 `ComputedStyle`，
            // 这里只取行内轴分量；整个简写按共用解析校验。
            match key {
                "place-items" => {
                    if keyword {
                        g.justify_items = src.justify_items;
                    } else if let Some((_, j)) = box_align::parse_place_self(&lower, true) {
                        g.justify_items = grid_self(j);
                    }
                }
                "place-self" => {
                    if keyword {
                        g.justify_self = src.justify_self;
                    } else if let Some((_, j)) = box_align::parse_place_self(&lower, false) {
                        g.justify_self = grid_self(j);
                    }
                }
                _ => {
                    let parsed = if keyword {
                        Some((
                            (src.align_content, src.align_content_safe),
                            (src.justify_content, src.justify_content_safe),
                        ))
                    } else {
                        box_align::parse_place_content(&lower)
                            .map(|(a, j)| (grid_content(a), grid_content(j)))
                    };
                    if let Some(((a, a_safe), (j, j_safe))) = parsed {
                        (g.align_content, g.align_content_safe) = (a, a_safe);
                        (g.justify_content, g.justify_content_safe) = (j, j_safe);
                    }
                }
            }
            // 旁路观察：弹性布局的 place-* 由 flex_style 按自己的取值表解析。
            return false;
        }
        "row-gap" | "gap" | "grid-gap" | "grid-row-gap" => {
            let row = if key == "row-gap" || key == "grid-row-gap" {
                Some(lower.as_str())
            } else {
                lower.split_ascii_whitespace().next()
            };
            if keyword {
                g.row_gap = src.row_gap.clone();
            } else if let Some(r) = row.and_then(|r| gap_raw(r, ctx)) {
                g.row_gap = r;
            }
            if matches!(key, "gap" | "grid-gap") {
                let words: Vec<&str> = lower.split_ascii_whitespace().collect();
                let col = words.get(1).or(words.first()).copied();
                if keyword {
                    g.column_gap = src.column_gap.clone();
                } else if let Some(c) = col.and_then(|c| gap_raw(c, ctx)) {
                    g.column_gap = c;
                }
            }
            match key {
                // 旧别名转交给标准属性处理。
                "grid-gap" => return columns::apply(style, parent, "gap", value, ctx),
                "grid-row-gap" => return apply_flex_declaration(style, "row-gap", value, ctx),
                _ => return false,
            }
        }
        "column-gap" | "grid-column-gap" => {
            if keyword {
                g.column_gap = src.column_gap.clone();
            } else if let Some(c) = gap_raw(&lower, ctx) {
                g.column_gap = c;
            }
            return columns::apply(style, parent, "column-gap", value, ctx);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
        }
    }

    #[test]
    fn auto_repeat_merges_names_at_boundaries() {
        let list = parse_track_list("[a] repeat(auto-fill, [b] 10px [c]) [d] 20px", ctx()).unwrap();
        let e = list.expand(2);
        assert_eq!(e.tracks.len(), 3);
        assert_eq!(e.names[0], vec!["a", "b"]);
        assert_eq!(e.names[1], vec!["c", "b"]);
        assert_eq!(e.names[2], vec!["c", "d"]);
        assert_eq!(e.repeat, Some((0, 2, false)));
    }

    #[test]
    fn auto_repeat_rejects_intrinsic_tracks() {
        assert!(parse_track_list("repeat(auto-fit, minmax(100px, 1fr))", ctx()).is_some());
        assert!(parse_track_list("repeat(auto-fit, 1fr)", ctx()).is_none());
        assert!(parse_track_list("auto repeat(auto-fill, 10px)", ctx()).is_none());
    }

    #[test]
    fn subgrid_auto_fill_names_fill_the_span() {
        let list = parse_track_list("subgrid [a] repeat(auto-fill, [b] [c]) [d]", ctx()).unwrap();
        assert_eq!(list.subgrid_fill.as_ref().map(|f| f.0), Some(1));
        // 跨 5 条轨道 = 6 条线：固定 2 个名字，余 4 条线放得下两次 [b] [c]。
        let n = list.subgrid_line_names(6);
        let flat: Vec<&str> = n
            .iter()
            .map(|v| v.first().map_or("", |s| s.as_str()))
            .collect();
        assert_eq!(flat, ["a", "b", "c", "b", "c", "d"]);
        // 只有 3 条线：放不下一次完整的重复体，重复 0 次，[d] 落在第二条线。
        let n = list.subgrid_line_names(3);
        let flat: Vec<&str> = n
            .iter()
            .map(|v| v.first().map_or("", |s| s.as_str()))
            .collect();
        assert_eq!(flat, ["a", "d", ""]);
        assert_eq!(list.subgrid_span_hint(), Some(1));
        assert!(parse_track_list(
            "subgrid repeat(auto-fill, [a]) repeat(auto-fill, [b])",
            ctx()
        )
        .is_none());
    }

    #[test]
    fn areas_must_be_rectangles() {
        assert!(parse_areas(r#""a a" "a b""#).is_none());
        let a = parse_areas(r#""a a ." "b b .""#).unwrap().unwrap();
        assert_eq!(a.named[0], ("a".to_owned(), [0, 1, 0, 2]));
        assert_eq!(a.columns, 3);
    }

    #[test]
    fn placement_shorthands() {
        let p = parse_area("main").unwrap();
        assert_eq!(p.column_end, Line::Ident("main".into()));
        let (s, e) = parse_line_pair("2 / span 3 foo").unwrap();
        assert_eq!(s, Line::Index(2, None));
        assert_eq!(e, Line::Span(3, Some("foo".into())));
        assert!(parse_line("0").is_none());
        assert!(parse_line("2 span a").is_none());
    }
}
