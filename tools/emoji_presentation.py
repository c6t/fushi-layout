#!/usr/bin/env python3
"""把两个本地 Unicode 17.0 数据文件转换为 CSS Fonts 4 §9.3 和自动对齐所需的区间。
用法：python3 tools/emoji_presentation.py <UCD 的 emoji 目录> [--check]
原始文件：https://www.unicode.org/Public/17.0.0/ucd/emoji/
"""

import argparse
import hashlib
from pathlib import Path

FILE_HASHES = {
    "emoji-variation-sequences.txt": "bb3d09ef03f206012c7532dd52dc0a21c9efddba0135ea4cf0d9201b8b9bba7e",
    "emoji-data.txt": "2cb2bb9455cda83e8481541ecf5b6dfda66a3bb89efa3fa7c5297eccf607b72b",
}
OUTPUT = Path(__file__).resolve().parents[1] / "crates/fl_engine/data/emoji/ranges.rs"


def rows(root: Path, name: str) -> list[tuple[str, str]]:
    data = (root / name).read_bytes()
    if hashlib.sha256(data).hexdigest() != FILE_HASHES[name]:
        raise ValueError(f"{name} 与锁定的 Unicode 17.0 数据不符")
    result = []
    for line in data.decode("utf-8").splitlines():
        line = line.partition("#")[0].strip()
        if line:
            key, kind = line.rstrip(";").split(";")
            result.append((key.strip(), kind.strip()))
    return result


def participants(root: Path) -> set[int]:
    selectors = {"FE0E": set(), "FE0F": set()}
    for sequence, kind in rows(root, "emoji-variation-sequences.txt"):
        base, vs = sequence.split()
        expected = {"FE0E": "text style", "FE0F": "emoji style"}[vs]
        if kind != expected or int(base, 16) in selectors[vs]:
            raise ValueError(f"变体序列错误或重复 {sequence}")
        selectors[vs].add(int(base, 16))
    if selectors["FE0E"] != selectors["FE0F"] or len(selectors["FE0E"]) != 371:
        raise ValueError("文本和表情基字集合应一致且包含 371 个字符")
    return selectors["FE0E"]


def property_values(root: Path, name: str) -> set[int]:
    result = set()
    for key, kind in rows(root, "emoji-data.txt"):
        if kind == name:
            bounds = key.split("..")
            result.update(range(int(bounds[0], 16), int(bounds[-1], 16) + 1))
    return result


def property_table(name: str, values: set[int]) -> list[str]:
    blocks: list[tuple[int, int]] = []
    for cp in sorted(values):
        if blocks and blocks[-1][1] + 1 == cp:
            blocks[-1] = (blocks[-1][0], cp)
        else:
            blocks.append((cp, cp))
    prefix = f"pub(super) const {name}: &[(u32, u32)] = &["
    if len(blocks) == 1:
        start, end = blocks[0]
        return [f"{prefix}(0x{start:04X}, 0x{end:04X})];"]
    return [
        prefix,
        *(f"    (0x{a:04X}, 0x{b:04X})," for a, b in blocks),
        "];",
    ]


def table(root: Path) -> str:
    default = property_values(root, "Emoji_Presentation")
    runs = []
    for cp in sorted(participants(root)):
        emoji = cp in default
        if runs and cp == runs[-1][1] + 1 and emoji == runs[-1][2]:
            runs[-1] = (runs[-1][0], cp, emoji)
        else:
            runs.append((cp, cp, emoji))
    lines = [
        "// 由 tools/emoji_presentation.py 从 Unicode 17.0 生成，勿手改。",
        "// © 2025 Unicode, Inc. 许可见同目录 LICENSE。",
        "// 闭区间的两个端点，以及该区间的 Emoji_Presentation 值。",
        "pub(super) const RANGES: &[(u32, u32, bool)] = &[",
    ]
    for start, end, emoji in runs:
        lines.append(f"    (0x{start:04X}, 0x{end:04X}, {str(emoji).lower()}),")
    # 修饰序列看基字与紧随的修饰符。仅出现基字不能说明该字以表情呈现。
    modifiers = property_values(root, "Emoji_Modifier")
    bases = property_values(root, "Emoji_Modifier_Base")
    if (len(default), len(bases), len(modifiers)) != (1219, 134, 5):
        raise ValueError("Unicode 17.0 的表情及修饰序列属性不完整")
    return "\n".join([
        *lines, "];", "",
        *property_table("DEFAULT_EMOJI", default), "",
        *property_table("MODIFIER_BASE", bases), "",
        *property_table("MODIFIER", modifiers), "",
    ])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = table(args.root).encode("utf-8")
    if args.check:
        if OUTPUT.read_bytes() != data:
            raise SystemExit("表情变体区间表与 Unicode 数据不符")
    else:
        OUTPUT.write_bytes(data)


if __name__ == "__main__":
    main()
