"""对锁定 EPUB 页逐条核验，断言不借用被测引擎的断行、转换和方向判定代码。"""
from dataclasses import dataclass
from typing import Iterator

from locked_epub import ensure

UPRIGHT = (1, 0, 0, 1)
ROTATED = (0, 1, -1, 0)


@dataclass(frozen=True)
class Page:
    tree: dict
    frame: dict

    @property
    def body(self) -> list[dict]:
        root = self.tree["root"]
        [body] = [n for n in root["children"] if n["tag"] == "body"]
        return body["children"]

    def glyphs(self, block: dict, axis: str) -> Iterator[dict]:
        box = block["rect"]
        start = box[axis]
        end = start + box["width" if axis == "x" else "height"]
        for run in self.frame["commands"]:
            if run["op"] == "glyph_run" and start <= run["glyphs"][0][axis] < end:
                yield run

    def family(self, run: dict) -> str:
        return self.frame["fonts"][run["font"]]["family"].partition("\x01")[0]


Runs = dict[int, list[Page]]


def clusters(box: dict) -> list[dict]:
    # 下列断行样例只取单个纯文本段。纵中横与下划线样例另取子行内盒。
    result = [c for t in box["texts"] for c in t["clusters"] if c.get("rects")]
    ensure(bool(result), "缺少可定位的文字")
    return result


def lines(box: dict) -> list[list[dict]]:
    rows = {}
    for c in clusters(box):
        rows.setdefault(c["rects"][0]["y"], []).append(c)
    return list(rows.values())


def inside_words(box: dict) -> list[dict]:
    rows = lines(box)
    return [a[-1] for a, b in zip(rows, rows[1:]) if b[0]["text"].isalpha()
            and (a[-1]["text"].isalpha() or a[-1]["text"] == "\u00ad")]


def hyphens(runs: Runs, calibration: Page) -> None:
    ref, = [r for r in calibration.frame["commands"] if r["op"] == "glyph_run"]
    glyph, = ref["glyphs"]
    hits = set()
    for [page] in runs.values():
        for i, mode in [(4, "none"), (6, "manual"), (8, "auto")]:
            box = page.body[i]
            breaks = inside_words(box)
            rendered = [g for r in page.glyphs(box, "y") if page.family(r) == calibration.family(ref)
                        for g in r["glyphs"] if g["glyph_id"] == glyph["glyph_id"]]
            ensure(len(rendered) == len(breaks), "连字符数量与词内断点数不同")
            if breaks:
                hits.add(mode)
            # L1 的断字矩形同时属于断点两侧的字素。右侧字素的最后一个矩形才是下行正文。
            source = clusters(box)
            for last, mark in zip(breaks, rendered):
                before = source[source.index(last) - 1]
                ensure((mode == "manual") == (before["text"] == "\u00ad"), "手动断字位置不符")
                rect, start = last["rects"]
                ensure(start["y"] > rect["y"] and rect["y"] <= mark["y"] < rect["y"] + rect["height"]
                       and abs(mark["x"] - rect["x"]) < 0.02 and mark["x_advance"] > 0,
                       "断字处没有绘出连字符")
    ensure(hits == {"manual", "auto"}, f"未区分禁止、手动与自动断字，已观察到 {sorted(hits)}")


def check_japanese_row(row: list[dict], width: int, mode: str) -> str:
    for cluster in row:
        rect = cluster["rects"][0]
        ensure(0 <= rect["x"] <= rect["x"] + rect["width"] <= width, "字素越过视口")
    # CSS Text 3 §5.3 规定这两种禁则在 loose 下才可放宽。
    start = row[0]["text"]
    if mode in {"strict", "normal"}:
        ensure(start not in {"々", "ぁ"}, f"{mode} 行首禁则失效")
    return start


def line_break(runs: Runs) -> None:
    for i, mode in zip([4, 6, 8, 10], ["auto", "loose", "normal", "strict"]):
        wraps, starts = set(), set()
        for width, [page] in runs.items():
            block = page.body[i]
            rows = lines(block)[1:]  # 跳过 br 前的英文标签
            ensure(len(rows) >= 2, "缺少两行日文样本")
            wraps.add(tuple(len(line) for line in rows))
            starts.update(check_japanese_row(row, width, mode) for row in rows)
        if mode == "loose":
            ensure({"々", "ぁ"}.issubset(starts), "未观察到 loose 放宽行首禁则")
        ensure(len(wraps) > 1, f"{mode} 未随可用宽度重排")


def word_break(runs: Runs) -> None:
    for [page] in runs.values():
        normal, keep, split = (page.body[n] for n in (3, 5, 7))
        ensure(not inside_words(normal) and not inside_words(keep), "不允许的英文词内断行")
        ensure(bool(inside_words(split)), "break-all 没有在词内换行")


def check_alignment(box: dict, i: int) -> None:
    last = [c["rects"][0] for c in lines(box)[-1]]
    left = min(r["x"] for r in last) - box["rect"]["x"]
    right = box["rect"]["x"] + box["rect"]["width"] - max(r["x"] + r["width"] for r in last)
    # auto、start、RTL 的 end、left 均靠左。其余依次为 right、center 和 justify。
    if i <= 10:
        ensure(left == 0 and right > 0, "末行未靠左")
    if i == 12:
        ensure(right == 0 and left > 0, "末行未靠右")
    if i == 14:
        ensure(left == right and left > 0, "末行未居中")
    if i == 16:
        ensure(left == right == 0, "末行未撑满")


def last_line(runs: Runs) -> None:
    for [page] in runs.values():
        for i in range(4, 17, 2):
            check_alignment(page.body[i], i)


def check_digits(span: dict, paired: bool) -> None:
    digits = [c["rects"][0] for c in clusters(span)]
    axis, fixed = ("x", "y") if paired else ("y", "x")
    ensure(len(digits) == (2 if paired else 6) and all(
        a[axis] < b[axis] and a[fixed] == b[fixed] for a, b in zip(digits, digits[1:])),
        "组合内或独立数字的排布方向错误")


def combine(runs: Runs) -> None:
    for [page] in runs.values():
        for i in (3, 5, 7, 9):
            spans = page.body[i]["children"]
            paired = i in (5, 9)
            ensure(len(spans) == (3 if paired else 1), "数字组合数量错误")
            for span in spans:
                check_digits(span, paired)


def orientation(runs: Runs) -> None:
    for _, page in runs.values():
        for i, (latin, japanese) in enumerate([
                (ROTATED, UPRIGHT), (UPRIGHT, UPRIGHT), (ROTATED, ROTATED), (ROTATED, ROTATED)], 2):
            actual = {(page.family(r), tuple(r["linear"])) for r in page.glyphs(page.body[i], "x")}
            ensure(actual == {("E0", latin), ("E1", japanese)}, f"第 {i-1} 组拉丁或日文字形方向错误")


def full_width(runs: Runs) -> None:
    for [page] in runs.values():
        block = page.body[-1]
        glyphs = list(page.glyphs(block, "x"))
        ensure(bool(glyphs) and all(tuple(r["linear"]) == UPRIGHT for r in glyphs), "全角字形发生侧转")
        base = clusters(block)[0]["rects"][0]["height"]
        japanese, converted = block["texts"]
        ensure(bool(japanese["clusters"]), "缺少日文宽度对照")
        latin = converted["clusters"]
        ensure(len(latin) == 12 and all(c["text"].isascii() and c["rects"][0]["height"] == base
                                        for c in latin), "全角转换改写了原文或未采用日文字宽")


def underline(runs: Runs) -> None:
    for pages in runs.values():
        # 自动位置靠近基线，under 位于降部下方。使用同一字体、同一字号下的实际基线。
        gaps = []
        for page, i in [(pages[0], 3), (pages[1], 1)]:
            baseline = next(page.glyphs(page.body[i], "y"))["glyphs"][0]["y"]
            first = min(c["rect"]["y"] for c in page.frame["commands"] if c["op"] == "box")
            gaps.append(first - baseline)
        ensure(0 <= gaps[0] < gaps[1], "下划线没有区分自动与降部下方")
        for n in (2, 4):
            page = pages[n]
            [span] = page.body[0]["children"]
            rect = span["rect"]
            middle = rect["x"] + rect["width"] / 2
            rules = [c["rect"] for c in page.frame["commands"] if c["op"] == "box"]
            ensure(bool(rules) and all(r["height"] > r["width"] and
                    (r["x"] + r["width"] <= middle if n == 2 else r["x"] >= middle)
                    for r in rules), "竖排下划线方向或左右位置错误")


def writing_mode(runs: Runs) -> None:
    for horizontal, right, left in runs.values():
        for page, vertical in [(horizontal, False), (right, True), (left, True)]:
            first, second = [c["rects"][0] for c in clusters(page.body[-1])[:2]]
            axis, fixed = ("y", "x") if vertical else ("x", "y")
            ensure(first[axis] < second[axis] and first[fixed] == second[fixed], "行内方向错误")
        for page, direction in [(right, -1), (left, 1)]:
            title, line = page.body
            ensure((line["rect"]["x"] - title["rect"]["x"]) * direction > 0, "列推进方向错误")


ASSERTIONS = {
    "hyphens": hyphens,
    "line-break": line_break,
    "text-align-last": last_line,
    "text-combine-horizontal": combine,
    "text-orientation": orientation,
    "text-transform": full_width,
    "text-underline-position": underline,
    "word-break": word_break,
    "writing-mode": writing_mode,
}
