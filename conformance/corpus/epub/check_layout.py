"""逐本检查 EPUB 前缀 CSS 的实际书脊页、规范等价声明、字素矩形与显示帧。"""
import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from locked_epub import BOOKS, CONF, UPSTREAM, ensure, spine, suite, verified
from layout_assertions import ASSERTIONS, Page

# 只改锁定 XHTML 的样式区域，正文有代码示例，不能做全文替换。
STYLE = re.compile(r'(<style\b[^>]*>)(.*?)(</style>)|(\bstyle=")(.*?)(")', re.S)
DECL = re.compile(r'(?P<key>[-a-z]+)\s*:\s*(?P<val>[-a-z]+(?:\s+(?:left|right))?)\s*(?=[;}]|$)')
FACES = ("NotoSerif.ttf", "NotoSansJP.ttf")
PREFIX = "-epub-"


def canonical(key: str, value: str) -> tuple[str, str]:
    """EPUB 3.3 附录 E 中本组用到的等价写法。"""
    if key == "text-transform" and value == "-epub-fullwidth":
        return key, "full-width"
    if key == "-epub-text-combine":
        return "text-combine-upright", {"none": "none", "horizontal": "all"}[value]
    if key == "-epub-text-combine-horizontal":
        return "text-combine-upright", value
    if key == "-epub-text-orientation" and value == "sideways-right":
        return "text-orientation", "sideways"
    return key.removeprefix(PREFIX), value


def styles(text: str, standard: bool) -> str:
    """移除同一声明块内功能重复的无前缀后备，确保即使前缀属性失效也不会被遮住。"""
    def block(match: re.Match) -> str:
        contents = match[0]
        aliases = {}
        for decl in DECL.finditer(contents):
            key, value = decl["key"], decl["val"]
            if key.startswith(PREFIX):
                name, mapped = canonical(key, value)
                aliases.setdefault(name, set()).add(mapped)

        def replace(decl: re.Match) -> str:
            key, value = decl["key"], decl["val"]
            if key in aliases and value in aliases[key]:
                return ""
            if not standard:
                return decl[0]
            return ": ".join(canonical(key, value))
        return DECL.sub(replace, contents)

    def region(match: re.Match) -> str:
        before, text, after = match.groups()[:3] if match[1] else match.groups()[3:]
        # 这批静态样式无嵌套区块。行内声明与每条规则独立处理。
        return before + re.sub(r"[^{}]+", block, text) + after
    return STYLE.sub(region, text)


def install_fonts(work: Path) -> str:
    font_root = CONF / "fonts"
    manifest = json.loads((font_root / "fonts.json").read_text(encoding="utf-8"))
    hashes = {f["file"]: f["sha256"] for f in manifest["files"]}
    rules = []
    for i, name in enumerate(FACES):
        data = (font_root / "files" / name).read_bytes()
        (work / name).write_bytes(verified(data, hashes[name], name))
        rules.append(f"@font-face{{font-family:E{i};src:url({name})}}")
    return "<style>" + "".join(rules) + "html{font:16px/1.6 E0,E1}</style>"


@dataclass(frozen=True)
class Renderer:
    engine: Path
    work: Path
    font_css: str

    def render(self, book: str, text: str, width: int, height: int = 840) -> Page:
        ensure(text.count("</head>") == 1, "内容页缺少唯一 head")
        path = self.work / "page.html"
        path.write_text(text.replace("</head>", self.font_css + "</head>"), encoding="utf-8")
        tree, frame = self.work / "tree.json", self.work / "frame.json"
        for output in [tree, frame]:
            output.unlink(missing_ok=True)
        subprocess.run([
            str(self.engine), str(path), "--case-id", book, "--viewport", f"{width}x{height}",
            "--dpr", "1", "--font-size", "16", "--glyph-metrics", "exact", "--matrix-injection", "none",
            "--resource-root", str(self.work), "--out", str(tree), "--frame-out", str(frame),
        ], check=True, timeout=60)
        return Page(json.loads(tree.read_bytes()), json.loads(frame.read_bytes()))


def verify_page(renderer: Renderer, book: str, text: str, width: int) -> Page:
    original = renderer.render(book, text, width)
    prefix = styles(text, False)
    standard = styles(text, True)
    pages = {text: original}
    for variant in [prefix, standard]:
        if variant not in pages:
            pages[variant] = renderer.render(book, variant, width)
        ensure(pages[variant].tree == original.tree, "前缀与无前缀 L1 不同")
        ensure(pages[variant].frame == original.frame, "前缀与无前缀显示帧不同")
    return pages[prefix]


def check_books(books: Path, renderer: Renderer) -> dict:
    inputs = suite(books, "layout")
    ensure(set(inputs) == {"css-epub-" + k for k in ASSERTIONS}, "布局清单与检查项不一致")
    results = {}
    for name, files in inputs.items():
        topic = name.removeprefix("css-epub-")
        pages = [files[path].decode("utf-8") for _, path in spine(files)]
        ensure(any(styles(text, False) != styles(text, True) for text in pages),
               f"{name} 未找到待验证的前缀")
        try:
            dimensions = [240, 360, 528]
            if topic == "hyphens":
                dimensions.append(144)
            if topic == "line-break":
                # 锁定字面下刚好在迭代符和小假名前遇到栏边。
                dimensions.append(192)
            runs = {w: [verify_page(renderer, name, text, w) for text in pages] for w in dimensions}
            if topic == "hyphens":
                calibration = renderer.render(name, "<html><head></head><body><p>‐</p></body></html>", 144)
                ASSERTIONS[topic](runs, calibration)
            else:
                ASSERTIONS[topic](runs)
        except (ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
            raise ValueError(f"{name} 校验失败，{error}") from error
        results[name] = {"layout": True, "frame": True, "behavior": True}
    return {"schema": "fl-epub-rs/1", "commit": UPSTREAM["commit"], "results": results}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--books", type=Path, default=BOOKS)
    parser.add_argument("--engine", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        renderer = Renderer(args.engine.resolve(strict=True), work, install_fonts(work))
        report = check_books(args.books, renderer)
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
