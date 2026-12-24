"""生成原创 EPUB，供阅读器真实输入链路做小规模回归。"""
import argparse
import json
from html.parser import HTMLParser
from pathlib import Path
from typing import Any
from zipfile import ZIP_STORED, ZipFile, ZipInfo


class ChapterTags(HTMLParser):
    """对实际下发的 HTML 做独立检查，不把导出器的语言和图片元数据当作期望值。"""

    def __init__(self) -> None:
        super().__init__()
        self.languages: list[tuple[str, str | None]] = []
        self.images: list[str | None] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        values = dict(attrs)
        if "lang" in values:
            self.languages.append((tag, values["lang"]))
        if tag == "img":
            self.images.append(values.get("src"))


SECOND_CHAPTER = "EPUB/two.xhtml"
BODY_START = "<body>"


def require(condition: bool, reason: str) -> None:
    if not condition:
        raise ValueError(reason)


def check_centered_image(folder: Path, case: str) -> None:
    for name in ["frozen.json", "engine.frozen.json"]:
        root = json.loads((folder / name).read_bytes())["root"]
        wrapper = root["children"][1]["children"][0]
        image, = wrapper["children"]
        r, w = image["rect"], wrapper["rect"]
        require(image["tag"] == "img" and (r["width"], r["height"]) == (48, 32),
                f"{case} {name} 图片固有尺寸不符")
        require(2 * r["x"] + 48 == 2 * w["x"] + w["width"]
                and 2 * r["y"] + 32 == 2 * w["y"] + w["height"],
                f"{case} {name} 合页图片未居中")


def check_illustrated_case(folder: Path, case: str, index: int, static: bool,
                           served: dict[str, Any], languages: list[tuple[str, str]],
                           images: list[str]) -> None:
    tags = ChapterTags()
    tags.feed(Path(served["file"]).read_text(encoding="utf-8"))
    tags.close()
    require(tags.languages == languages, f"{case} 元素语言不符")
    require(tags.images == images, f"{case} 图片路径不符")
    require(served["mergedImageChapters"] == ([0] if index == 1 else []), f"{case} 插图归属不符")
    info = json.loads((folder / "render.json").read_bytes())
    result = json.loads((folder / "baseline.json").read_bytes())
    check = "image-map.json" if index == 0 else "anchor-map.json"
    anchors = json.loads((folder / check).read_bytes())
    require(all(x["caseId"] == case and x["version"] == info["version"]
                for x in [info, result, anchors]), f"{case} 结果不属于同一批次")
    require(info["ok"] and info["reference"] == "ok" and result["strict"]["pass"]
            and anchors["pass"], f"{case} 严格几何或阅读器恢复有差异")
    if not static:
        require(result["fidelityMismatches"] == 0, f"{case} 分页定格失真")
    if index == 0:
        require(anchors["decoded"] == 1, f"{case} 扉页没有正确解码")
    if index == 1:
        check_centered_image(folder, case)


def check_illustrated(out: Path) -> None:
    """同时核对书籍解包、语言继承、插图跨目录合页、几何与旧阅读器的实际恢复。"""
    manifest = json.loads((out / "manifest.json").read_bytes())
    report = json.loads((out / "anchors.json").read_bytes())
    require(report["run"] == manifest["run"] and report["complete"] and report["pass"], "定位批次无效")
    book, = manifest["books"]
    require(book["language"] == "ja" and book["id"] == "b01", "插图书语种或编号不符")
    profiles = manifest["profiles"]
    require(len(profiles) == 8 and set(report["byProfile"]) == {p["id"] for p in profiles}, "缺少组合")
    require([c["index"] for c in book["chapters"]] == [0, 1, 2], "缺少章节或书脊顺序不符")
    for c in book["chapters"]:
        index = c["index"]
        languages = [[("html", "ja")], [("html", "zh-CN")], [("html", "ja"), ("span", "ko")]]
        images = [["../art/blue%20glass.svg"], ["art/blue%20glass.svg"], []]
        for profile in profiles:
            key = profile["id"]
            served = c["served"][key]
            case = f"b01/ch{index:04}/{key}"
            folder = out / manifest["run"] / "cases" / case
            check_illustrated_case(folder, case, index, profile["staticPage"], served,
                                   languages[index], images[index])
    print("插图书 3 章 × 8 组语言、目录、合页、双端尺寸、恢复与分页定格均通过")


def main() -> None:
    dest = Path(__file__).resolve().parents[2] / "out" / "reader-source" / "smoke.epub"
    parser = argparse.ArgumentParser()
    choices = parser.add_mutually_exclusive_group()
    choices.add_argument("--extended", action="store_true", help="生成跨屏、重复句和混排定位语料")
    choices.add_argument("--illustrated", action="store_true", help="生成跨目录插图、语言继承和覆盖语料")
    choices.add_argument("--check-illustrated", type=Path, help="核验插图书的完整对照输出")
    args = parser.parse_args()
    if args.check_illustrated is not None:
        check_illustrated(args.check_illustrated)
        return
    extended = args.extended
    if extended:
        dest = dest.with_name('extended.epub')
    dest.parent.mkdir(parents=True, exist_ok=True)
    entries = {
        "mimetype": 'application/epub+zip',
        "META-INF/container.xml": '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        "EPUB/package.opf": '<?xml version="1.0"?><package version="3.0" unique-identifier="id" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>原创对照短篇</dc:title><dc:language>zh-CN</dc:language><dc:identifier id="id">fl-test-fushi-smoke</dc:identifier><meta property="dcterms:modified">2026-01-01T00:00:00Z</meta></metadata><manifest><item id="one" href="one.xhtml" media-type="application/xhtml+xml"/><item id="two" href="two.xhtml" media-type="application/xhtml+xml"/><item id="toc" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/></manifest><spine page-progression-direction="ltr"><itemref idref="one"/><itemref idref="two"/></spine></package>',
        "EPUB/one.xhtml": '<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN"><head><title>短篇</title></head><body><p>窗台上有两颗蓝色的玻璃珠。</p></body></html>',
        SECOND_CHAPTER: '<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN"><head><title>短篇</title></head><body><p>她用<ruby>水<rt>水</rt></ruby>浇了花。</p></body></html>',
        "EPUB/nav.xhtml": '<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN"><head><title>短篇</title></head><body><nav epub:type="toc"><ol><li><a href="one.xhtml">窗台</a></li><li><a href="two.xhtml">花盆</a></li></ol></nav></body></html>',
    }
    if extended:
        entries["EPUB/package.opf"] = entries["EPUB/package.opf"].replace(
            "fl-test-fushi-smoke", "fl-test-fushi-extended")
        for file, body in [
            ("one", "窗边有两颗蓝色的玻璃珠。Don't move，Cafe&#x301; 2026。她把它们移到日历旁。"),
            ("two", "雨上がり。<ruby>水<rp>（</rp><rt>みず</rt><rp>）</rp></ruby>を注ぐ。<span>花盆</span>旁的路灯亮了。"),
        ]:
            path = f'EPUB/{file}.xhtml'
            paragraphs = ''.join(f'<p>第{i}节。{body}</p>' for i in range(1, 49))
            entries[path] = entries[path].partition(BODY_START)[0] + BODY_START + paragraphs + '</body></html>'
    if args.illustrated:
        dest = dest.with_name("illustrated.epub")
        # 书籍语言与第一章的 xml:lang 不同；第二章根元素没有声明，内文单独改用韩语。
        entries["EPUB/package.opf"] = (entries["EPUB/package.opf"]
            .replace("fl-test-fushi-smoke", "fl-test-fushi-illustrated")
            .replace("zh-CN", "ja")
            .replace("<manifest>", '<manifest><item id="plate" href="plates/front.xhtml" media-type="application/xhtml+xml"/>'
                     '<item id="art" href="art/blue%20glass.svg" media-type="image/svg+xml"/>')
            .replace('<itemref idref="one"/>', '<itemref idref="plate"/><itemref idref="one"/>'))
        entries["EPUB/plates/front.xhtml"] = (
            '<!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml"><head><title>扉页</title></head>'
            '<body><img src="../art/blue%20glass.svg" alt=""/></body></html>')
        entries["EPUB/art/blue glass.svg"] = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32">'
            '<circle cx="18" cy="16" r="9" fill="#185cb8"/></svg>')
        entries[SECOND_CHAPTER] = (entries[SECOND_CHAPTER]
            .replace(' xml:lang="zh-CN"', '')
            .replace(BODY_START, '<body><p>窓辺。<span xml:lang="ko">구슬</span></p>'))
    with ZipFile(dest, "w", compression=ZIP_STORED) as book:
        for name, text in entries.items():
            book.writestr(ZipInfo(name), text.encode("utf-8"))
    print(dest)


if __name__ == "__main__":
    main()
