//! CSS Multi-column Layout 1 §3。列数和列宽在得到容器的内容尺寸后才能确定。
//! 顺序分栏与列平衡见 column_layout.rs。
//! 断点属性按 CSS Fragmentation 3 §3 解析，取值与旧别名映射对齐 Blink
//! （`MapFromPageBreakBetween` / `MapFromColumnBreakBetween`）。规范见 docs/pagination.md。
use super::{
    eval_length_px, parse_length_percentage, split_top_level_ws, ComputedStyle, LengthContext,
    LengthPercentage,
};
use crate::text::floor_layout_unit;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Columns {
    /// 跨栏盒划出的匿名栏组。末组接收容器尚未消耗的确定块尺寸。
    line: Option<bool>,
    /// 跨栏断开后续片段对应的源元素。
    pub(crate) continuation: Option<crate::dom::NodeId>,
    pub(super) rule: Option<Box<super::column_rule::Rule>>,
    count: Option<u32>,
    fill: Fill,
    /// `break-inside`（含 `page-break-inside`、`-webkit-column-break-inside`）。不继承。
    pub(crate) inside: BreakInside,
    /// `break-before`（含两种旧别名）。不继承。
    pub(crate) before: BreakBetween,
    /// `break-after`（含两种旧别名）。不继承。
    pub(crate) after: BreakBetween,
    /// `box-decoration-break`（含 `-webkit-` 前缀）。不继承。
    pub(crate) decoration: BoxDecorationBreak,
    /// `page`（css-page-3 §4.1）：`None` 为 `auto`（使用值取父盒的）。不继承。
    pub(crate) page: Option<String>,
    width: Option<f64>,
    // normal 在多栏中为 1em，在 flex 中为 0。
    gap: Option<LengthPercentage>,
}

/// 跨碎片容器的盒怎样绘制块轴两端的边框、内边距与背景（CSS Fragmentation 3 §5.4）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Fill {
    Auto,
    #[default]
    Balance,
    BalanceAll,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BoxDecorationBreak {
    /// 按未断开的整盒绘制再切开：中间断开处没有边框与内边距。
    #[default]
    Slice,
    /// 每段都有完整的边框、内边距与背景，并占用每个碎片容器的空间。
    Clone,
}

/// 碎片化上下文的种类（CSS Fragmentation 3 §1.1）。分栏只响应 `column`，
/// 分页只响应页级取值；与 Blink `IsForcedBreakValue` 的判断一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FragmentationKind {
    Column,
    Page,
}

/// 兄弟之间（A 类断点）的断点取值，CSS Fragmentation 3 §3.1。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BreakBetween {
    #[default]
    Auto,
    Avoid,
    AvoidPage,
    AvoidColumn,
    Column,
    Always,
    All,
    Page,
    Left,
    Right,
    Recto,
    Verso,
}

impl BreakBetween {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "auto" => Self::Auto,
            "avoid" => Self::Avoid,
            "avoid-page" => Self::AvoidPage,
            "avoid-column" => Self::AvoidColumn,
            "column" => Self::Column,
            "always" => Self::Always,
            "all" => Self::All,
            "page" => Self::Page,
            "left" => Self::Left,
            "right" => Self::Right,
            "recto" => Self::Recto,
            "verso" => Self::Verso,
            _ => return None,
        })
    }

    /// 旧属性 `page-break-before/after`：always → page，其余只接受 auto / avoid / left / right。
    fn parse_page_alias(value: &str) -> Option<Self> {
        match value {
            "always" => Some(Self::Page),
            "auto" | "avoid" | "left" | "right" => Self::parse(value),
            _ => None,
        }
    }

    /// 旧属性 `-webkit-column-break-before/after`：always → column，avoid 保持 avoid。
    fn parse_column_alias(value: &str) -> Option<Self> {
        match value {
            "always" => Some(Self::Column),
            "auto" | "avoid" => Self::parse(value),
            _ => None,
        }
    }

    /// 已滤掉不适用的取值。向外层强制断开同时结束内层，指定页侧还会约束落页。
    fn precedence(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::AvoidColumn => 1,
            Self::AvoidPage => 2,
            Self::Avoid => 3,
            Self::Column => 4,
            Self::Always => 5,
            Self::Page => 6,
            Self::All => 7,
            Self::Left | Self::Right | Self::Recto | Self::Verso => 8,
        }
    }

    /// 合并同一断点上先后出现的两个取值：优先级高者胜，相同时取流中较后者
    /// （CSS Fragmentation 3 §4.1 对方向冲突的规定，亦即 Blink `JoinFragmentainerBreakValues`）。
    pub(crate) fn join(self, later: Self) -> Self {
        if later.precedence() >= self.precedence() {
            later
        } else {
            self
        }
    }

    /// CSS Fragmentation 3 §3.1。recto / verso 由书页推进方向决定，与实际首页的覆盖无关。
    pub(crate) fn required_left(self, rtl: bool) -> Option<bool> {
        match self {
            Self::Left => Some(true),
            Self::Right => Some(false),
            Self::Recto => Some(rtl),
            Self::Verso => Some(!rtl),
            _ => None,
        }
    }

    /// 先去掉不适用的页级或栏级值，再合并同一个断点。连续媒体上单独的
    /// page 指令不能覆盖对侧的 column。always 只在最近的碎片化上下文生效。
    pub(crate) fn applicable(self, kind: FragmentationKind, paged: bool) -> Self {
        match self {
            Self::Column | Self::AvoidColumn if kind == FragmentationKind::Page => Self::Auto,
            Self::Page | Self::Left | Self::Right | Self::Recto | Self::Verso | Self::AvoidPage
                if !paged =>
            {
                Self::Auto
            }
            _ => self,
        }
    }

    pub(crate) fn through_columns(self) -> Self {
        match self {
            Self::Column | Self::AvoidColumn | Self::Always => Self::Auto,
            _ => self,
        }
    }

    /// 在给定种类的碎片化上下文里是否构成强制断点。
    pub(crate) fn forces(self, kind: FragmentationKind) -> bool {
        match self {
            Self::Always | Self::All => true,
            Self::Column => kind == FragmentationKind::Column,
            Self::Page | Self::Left | Self::Right | Self::Recto | Self::Verso => {
                kind == FragmentationKind::Page
            }
            _ => false,
        }
    }

    /// 在给定种类的碎片化上下文里是否要求避免断开。
    pub(crate) fn avoids(self, kind: FragmentationKind) -> bool {
        match self {
            Self::Avoid => true,
            Self::AvoidColumn => kind == FragmentationKind::Column,
            Self::AvoidPage => kind == FragmentationKind::Page,
            _ => false,
        }
    }
}

/// 盒内（C 类以外的断点）的 `break-inside` 取值，CSS Fragmentation 3 §3.2。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BreakInside {
    #[default]
    Auto,
    Avoid,
    AvoidPage,
    AvoidColumn,
}

impl BreakInside {
    fn parse(value: &str, legacy: bool) -> Option<Self> {
        Some(match value {
            "auto" => Self::Auto,
            "avoid" => Self::Avoid,
            // 旧别名只接受 auto / avoid（Blink 的 page-break-inside 与 -webkit-column-break-inside）。
            "avoid-page" if !legacy => Self::AvoidPage,
            "avoid-column" if !legacy => Self::AvoidColumn,
            _ => return None,
        })
    }

    pub(crate) fn avoids(self, kind: FragmentationKind) -> bool {
        match self {
            Self::Avoid => true,
            Self::AvoidColumn => kind == FragmentationKind::Column,
            Self::AvoidPage => kind == FragmentationKind::Page,
            Self::Auto => false,
        }
    }
}

impl ComputedStyle {
    /// CSS Multi-column 1 §6。流内块级盒只要指定 all 就建立独立格式化上下文，
    /// 即使媒体查询关掉外层多栏、或中途遇到另一个包含块也一样。
    pub(crate) fn span_context(&self) -> bool {
        self.column_span_all
            && self.float == super::FloatSide::None
            && !self.position.out_of_flow()
            && matches!(
                self.display,
                super::Display::Block | super::Display::ListItem | super::Display::Flex
            )
    }
}

impl Columns {
    /// CSSOM 读取层叠后的值，不能用剩余空间算出的实际栏数和栏宽代替。
    pub(crate) fn computed(&self) -> (Option<f64>, Option<u32>, &'static str) {
        let fill = match self.fill {
            Fill::Auto => "auto",
            Fill::Balance => "balance",
            Fill::BalanceAll => "balance-all",
        };
        (self.width, self.count, fill)
    }

    pub(crate) fn line(&self, last: bool) -> Self {
        Self {
            count: self.count,
            rule: self.rule.clone(),
            width: self.width,
            gap: self.gap.clone(),
            fill: if last || self.fill == Fill::BalanceAll {
                self.fill
            } else {
                Fill::Balance
            },
            line: Some(last),
            ..Self::default()
        }
    }

    pub(crate) fn take_lines(&mut self) {
        self.count = None;
        self.width = None;
    }

    pub(crate) fn is_line(&self) -> bool {
        self.line.is_some()
    }
    pub(crate) fn last_line(&self) -> bool {
        self.line == Some(true)
    }

    pub(crate) fn active(&self) -> bool {
        self.count.is_some() || self.width.is_some()
    }

    pub(crate) fn sequential(&self) -> bool {
        self.active() && self.fill == Fill::Auto
    }

    /// 分片上下文中只有 balance-all 会平衡包含后续内容的页。
    pub(crate) fn balance_all(&self) -> bool {
        self.fill == Fill::BalanceAll
    }
    /// 声明的 `column-gap`（`normal` 为 `None`），供弹性布局按容器内容盒行内尺寸求百分比。
    pub(crate) fn gap_value(&self) -> Option<&LengthPercentage> {
        self.gap.as_ref()
    }

    /// 栏高是否由内容决定（Blink `ColumnLayoutAlgorithm::LayoutLine` 的
    /// `has_content_based_block_size`）：`column-fill: balance`，或块向尺寸不确定（auto）。
    /// 后者在 `column-fill: auto` 时不平衡：不分配隐式断点，栏高取最高的内容段（整条内容只在
    /// 强制断点处换栏），再受 max-height 约束（`ResolveColumnAutoBlockSizeInternal`、
    /// `ConstrainColumnBlockSize`）。是否平衡见 [`Self::sequential`]。
    pub(crate) fn balances(&self, block_size_auto: bool) -> bool {
        self.active() && (self.fill != Fill::Auto || block_size_auto)
    }

    /// 第 `index` 栏（从 0 起，溢出栏接着数）起点相对第 0 栏的逻辑行内偏移。Blink
    /// `ColumnLayoutAlgorithm`：`inline_stride_ = combined_column_inline_size_ +
    /// column_gap_size_until_overflow`（栏宽之和加 N 个栏距），每行 N 栏由 `LayoutUnitDiffuser`
    /// 把这一跨度按 Bresenham 分到各栏，余数不丢；第 N 栏起重新分配。各栏偏移因此是跨度的
    /// 等分点舍入到 1/64 px，而不是取整后的栏宽加栏距的整数倍。
    pub(crate) fn stride(&self, available: f64, em: f64) -> ColumnStride {
        let gap = self.gap_size(available, em);
        let n = self.count_for(available, gap).max(1.);
        let combined = floor_layout_unit((available - (n - 1.) * gap).max(0.));
        ColumnStride {
            total: ((combined + n * gap) * 64.).round() as i64,
            count: n as i64,
        }
    }

    /// 使用的列数（§3.4 伪算法），与 `inline_size` 的计算共用。
    pub(crate) fn used_count(&self, available: f64, em: f64) -> usize {
        self.count_for(available, self.gap_size(available, em)) as usize
    }

    fn count_for(&self, available: f64, gap: f64) -> f64 {
        let count = self.count.map(f64::from);
        if let Some(width) = self.width {
            let fit = ((available + gap) / (floor_layout_unit(width).max(1.) + gap))
                .floor()
                .max(1.);
            count.map_or(fit, |n| n.min(fit))
        } else {
            count.unwrap_or(1.)
        }
    }
    pub(crate) fn gap_size(&self, available: f64, em: f64) -> f64 {
        floor_layout_unit(
            self.gap
                .as_ref()
                .map_or(em, |g| g.resolve(Some(available)))
                .max(0.),
        )
    }
    /// 返回一个列盒的可用行内尺寸。容器本身和绝对定位子盒的包含块不受影响。
    pub(crate) fn inline_size(&self, available: f64, em: f64) -> f64 {
        let gap = self.gap_size(available, em);
        let n = self.count_for(available, gap);
        floor_layout_unit(((available + gap) / n - gap).max(0.))
    }
}

/// 一行 N 栏的总跨度（1/64 px 整数）与栏数，见 [`Columns::stride`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ColumnStride {
    total: i64,
    count: i64,
}

impl ColumnStride {
    /// 第 `index` 栏（从 0 起，溢出栏接着数）相对第 0 栏的逻辑行内偏移。
    pub(crate) fn offset(self, index: usize) -> f64 {
        if self.count == 0 {
            return 0.;
        }
        let n = self.count;
        let (row, k) = (index as i64 / n, index as i64 % n);
        // Bresenham 的第 k 个累计值：k·total/n 舍入到最近的 1/64（恰在中点时向下）。
        let within = (2 * k * self.total + n).div_euclid(2 * n);
        (row * self.total + within) as f64 / 64.
    }
}

fn width(value: &str, ctx: LengthContext) -> Option<f64> {
    // 非零的无单位数不能当成长度，简写里它只能表示列数。
    if value.parse::<f64>().is_ok_and(|v| v != 0.) {
        return None;
    }
    eval_length_px(value, ctx).filter(|v| v.is_finite() && *v >= 0.)
}

fn count(value: &str) -> Option<u32> {
    value.parse().ok().filter(|&v| v > 0)
}

fn shorthand(value: &str, ctx: LengthContext) -> Option<(Option<u32>, Option<f64>)> {
    let parts = split_top_level_ws(value);
    if !(1..=2).contains(&parts.len()) {
        return None;
    }
    let (mut n, mut w) = (None, None);
    for part in parts {
        if part.eq_ignore_ascii_case("auto") {
            continue;
        }
        if let Some(k) = count(part) {
            n.replace(k).is_none().then_some(())?;
        } else {
            w.replace(width(part, ctx)?).is_none().then_some(())?;
        }
    }
    Some((n, w))
}

fn parse_gap(value: &str, ctx: LengthContext) -> Option<Option<LengthPercentage>> {
    if value.eq_ignore_ascii_case("normal") {
        return Some(None);
    }
    let gap = parse_length_percentage(value, ctx)?;
    match gap {
        LengthPercentage::Px(v) | LengthPercentage::Percent(v) if v < 0. => None,
        _ => Some(Some(gap)),
    }
}

/// 多栏与 flex 共用间距属性。简写有非法分量时整条忽略。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) -> bool {
    let cols = &mut style.columns;
    let initial = value.eq_ignore_ascii_case("initial") || value.eq_ignore_ascii_case("unset");
    let inherit = value.eq_ignore_ascii_case("inherit");
    let auto = initial || value.eq_ignore_ascii_case("auto");
    match key.strip_prefix("-webkit-").unwrap_or(key) {
        "column-rule-color" | "column-rule-style" | "column-rule-width" => {
            super::column_rule::apply(cols, &parent.columns, key, value, ctx);
        }
        "column-fill" => match value.to_ascii_lowercase().as_str() {
            "auto" => cols.fill = Fill::Auto,
            "balance" | "initial" | "unset" => cols.fill = Fill::Balance,
            "balance-all" => cols.fill = Fill::BalanceAll,
            "inherit" => cols.fill = parent.columns.fill,
            _ => {}
        },
        "page" => {
            let Some(name) = fl_selectors::parse_identifier(value.trim()) else {
                return true;
            };
            match name.to_ascii_lowercase().as_str() {
                "inherit" => cols.page.clone_from(&parent.columns.page),
                "initial" | "unset" | "auto" => cols.page = None,
                "revert" | "revert-layer" | "default" => {}
                _ => cols.page = Some(name),
            }
        }
        "box-decoration-break" => match value.to_ascii_lowercase().as_str() {
            "slice" | "initial" | "unset" => cols.decoration = BoxDecorationBreak::Slice,
            "clone" => cols.decoration = BoxDecorationBreak::Clone,
            "inherit" => cols.decoration = parent.columns.decoration,
            _ => {}
        },
        k @ ("column-break-inside" | "page-break-inside" | "break-inside") => {
            let v = value.to_ascii_lowercase();
            match v.as_str() {
                "initial" | "unset" => cols.inside = BreakInside::Auto,
                "inherit" => cols.inside = parent.columns.inside,
                v => {
                    if let Some(b) = BreakInside::parse(v, k != "break-inside") {
                        cols.inside = b;
                    }
                }
            }
        }
        k @ ("break-before"
        | "break-after"
        | "page-break-before"
        | "page-break-after"
        | "column-break-before"
        | "column-break-after") => {
            let before = k.ends_with("before");
            let v = value.to_ascii_lowercase();
            let parsed = match v.as_str() {
                "initial" | "unset" => Some(BreakBetween::Auto),
                "inherit" => Some(if before {
                    parent.columns.before
                } else {
                    parent.columns.after
                }),
                v if k.starts_with("page-") => BreakBetween::parse_page_alias(v),
                v if k.starts_with("column-") => BreakBetween::parse_column_alias(v),
                v => BreakBetween::parse(v),
            };
            if let Some(b) = parsed {
                if before {
                    cols.before = b;
                } else {
                    cols.after = b;
                }
            }
        }
        "orphans" | "widows" => {
            let old = if key == "orphans" {
                parent.orphans
            } else {
                parent.widows
            };
            let v = if initial && !value.eq_ignore_ascii_case("unset") {
                Some(2)
            } else if inherit || initial {
                Some(old)
            } else {
                count(value)
            };
            if let Some(n) = v {
                if key == "orphans" {
                    style.orphans = n;
                } else {
                    style.widows = n;
                }
            }
        }
        "columns" => {
            if inherit {
                cols.count = parent.columns.count;
                cols.width = parent.columns.width;
            } else if initial {
                cols.count = None;
                cols.width = None;
            } else if let Some((count, width)) = shorthand(value, ctx) {
                cols.count = count;
                cols.width = width;
            }
        }
        "column-count" => {
            if inherit {
                cols.count = parent.columns.count;
            } else if auto {
                cols.count = None;
            } else if let Some(n) = count(value) {
                cols.count = Some(n);
            }
        }
        "column-width" => {
            if inherit {
                cols.width = parent.columns.width;
            } else if auto {
                cols.width = None;
            } else if let Some(w) = width(value, ctx) {
                cols.width = Some(w);
            }
        }
        k @ ("gap" | "column-gap") => {
            if inherit {
                cols.gap.clone_from(&parent.columns.gap);
                style.gap = parent.gap;
                if k == "gap" {
                    style.row_gap = parent.row_gap;
                    style.flex_ext.row_gap.clone_from(&parent.flex_ext.row_gap);
                }
                return true;
            }
            let parts = split_top_level_ws(if initial { "normal" } else { value });
            let (row, col) = match parts.as_slice() {
                [one] => (*one, *one),
                [row, col] if k == "gap" => (*row, *col),
                _ => return true,
            };
            if let (Some(r), Some(c)) = (parse_gap(row, ctx), parse_gap(col, ctx)) {
                if k == "gap" {
                    style.row_gap = r.as_ref().map_or(0., |g| g.resolve(None).max(0.));
                    style.flex_ext.row_gap = r;
                }
                style.gap = c.as_ref().map_or(0., |g| g.resolve(None).max(0.));
                cols.gap = c;
            }
        }
        _ => return false,
    }
    true
}
