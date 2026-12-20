# 着重号字号规范对齐说明（旧版浏览器舍入裁定已归档）

> **状态：已于 2026-12-19 归档并切换为 W3C / JLREQ 精确半字号规则。**
> 根据重定后的治理规则（[GOVERNANCE.md](../GOVERNANCE.md) 与 [docs/typography-specs.md](typography-specs.md)），引擎优先遵循 W3C CSS Text Decoration 3 §3 与 [JLREQ](https://www.w3.org/TR/jlreq/) §3.3.8 规范：着重号（圈点 / 傍点）默认字号精确取基文计算字号的 `0.5` 倍（与 `<rt>` 50% 级联字号完全一致，例如正文 `15px → 7.5px`、`17.5px → 8.75px`、`25px → 12.5px`），不再复刻 Chromium `SimpleFontData::CreateScaledFontData` 将派生字号向整像素四舍五入的历史行为。

## 历史背景（归档备查）

[测试页](../conformance/corpus/wpt/css-text-decor/text-emphasis-position-property-001.html)用 `text-emphasis` 放置圈点，[参考页](../conformance/corpus/wpt/css-text-decor/reference/text-emphasis-position-property-001-ref.html)用 `ruby` 与 `rt` 模拟。

2026-12-12 旧裁定曾为了与 Chrome for Testing 158 逐页像素对齐，模仿 Blink 将着重号字号向整像素取整（`17.5 → 9`、`15 → 8`、`25 → 13`），导致测试页与参考页（`<rt>` 保留 `8.75`、`7.5`、`12.5`）在四个非偶数正文字号矩阵组合下自身不相等（WPT L3 失败 4 项）：

| 原始矩阵组合 | 有效正文字号（CSS px） | 旧版复刻 Blink 着重号字号 | 规范精确字号（现行）与参考页 `rt` 字号 |
|---|---:|---:|---:|
| `w1920-h1080-dpr1-f14-lh2.0-hor-sepia-s1.25` | 17.5 | 9（已归档） | 8.75 |
| `w768-h1024-dpr1.5-f12-lhnormal-vrl-dark-s1.25` | 15 | 8（已归档） | 7.5 |
| `w390-h844-dpr2-f12-lh2.0-hor-light-s1.25` | 15 | 8（已归档） | 7.5 |
| `w360-h640-dpr1-f20-lh1.5-hor-light-s1.25` | 25 | 13（已归档） | 12.5 |

切换为精确 `0.5` 倍字号后，着重号与 `<rt>` 在任意奇数字号和 UI 缩放比例下保持严格的几何对称与规范自洽。
