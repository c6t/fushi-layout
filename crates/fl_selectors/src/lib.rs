//! 共用 CSS 选择器层。
//!
//! 对齐 Blink（Chrome 158）的 `CSSSelectorParser` 与 `SelectorChecker`：
//! - [`parse`]：把选择器文本解析成 [`ast`]（Selectors 4 全部结构 / 逻辑 / 语言 / 表单伪类、
//!   属性大小写标志、伪元素、CSS 嵌套的 `&` 与相对选择器）。只有标准 CSS 一种语法：jQuery
//!   扩展伪类（`:visible`、`:eq()`、`:contains()` 等）与 `[a!=v]` 是语法错误，`querySelectorAll`
//!   据此抛 `SyntaxError`，jQuery 再回退到它自带的 JS 版 Sizzle（与 Chrome 的路径一致）。
//! - [`tree`]：只依赖 [`tree::Tree`] 接口的元素谓词（禁用态、方向性、语言、链接、表单状态），
//!   两个 DOM（`fl_engine::dom::DomTree`、`fl_script::dom::ScriptDom`）各自实现该接口。
//!
//! 组合器的遍历（右到左回溯、记忆化、中断轮询）仍由各端自己实现：样式级联与脚本查询的
//! 性能约束不同，但「什么算合法选择器、每个简单选择器匹配什么」只在这里定义一次。

pub mod ast;
mod ident;
mod nth;
pub mod parse;
pub mod tree;

pub use ast::{
    AttrCase, AttrOp, AttrSelector, Combinator, Complex, Compound, Dir, NthKind, PseudoClass,
    PseudoElement, Specificity,
};
pub use ident::{parse_name_list, CssName};
pub use nth::Nth;
pub use parse::{parse_selector_list, ParseError, ParseOptions};

/// CSS Syntax §4.3.10–12。按选择器相同的规则解码完整标识符，拒绝尾随记号。
pub fn parse_identifier(input: &str) -> Option<String> {
    let mut cursor = ident::Cursor::new(input);
    let name = cursor.try_ident()?;
    cursor.at_end().then_some(name)
}
