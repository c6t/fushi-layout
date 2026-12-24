"""把锁定的分页组交给真实 fl_view_host 和 Flutter 阅读组件。原书与临时导出均不入库。"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

from locked_epub import BOOKS, CONF, OPF, PACKAGE, UPSTREAM, ensure, spine, suite, verified

HTML = "{http://www.w3.org/1999/xhtml}"
FONT = "NotoSerif.ttf"
FONT_FACE = "@font-face{font-family:EPUBTest;src:url(NotoSerif.ttf)}html{font-family:EPUBTest}"
EXPECTED = {
    "lay-pkg-flow-paginated": 4,
    "lay-pkg-flow-scrolled-doc": 4,
    "lay-pkg-flow-scrolled-continuous": 4,
    "lay-rendition-flow-pre-pag": 4,
    "lay-reflow-align-x-center": 3,
    "lay-pp-layout-default": 1,
}


def word_count(body: ET.Element) -> int:
    # 这六本书只含拉丁字母和数字。逐文本节点计数，由原生加载器独立复核。
    count = 0
    for text in body.itertext():
        ensure(all(c.isascii() or not c.isalnum() for c in text), "新增文字需要扩展学习单元统计")
        count += len(re.findall(r"[A-Za-z0-9][A-Za-z0-9'’ʼ]*", text))
    ensure(count > 0, "空章")
    return count


def fixed_style(files: dict[str, bytes], head: ET.Element, text: str) -> str:
    links = head.findall(HTML + "link")
    if not links:
        return text
    ensure(len(links) == 1, "固定页只应引用一份样式表")
    link = links[0]
    ensure(link.get("href") == "fixed.css" and link.get("rel") == "stylesheet", "未登记的样式表")
    # 原书保留定位规则。以锁定字体替代没有随附的 STIX 字体文件。
    css = files["EPUB/fixed.css"].decode("utf-8")
    css = css.replace("fonts/STIXTwoText-Regular.otf", FONT)
    text, n = re.subn(r"<link\b[^>]+/>", lambda _: f"<style>{css}</style>", text)
    ensure(n == 1, "固定版式样式表未载入")
    return text


def chapter(files: dict[str, bytes], ref: ET.Element, path: str) -> dict:
    text = files[path].decode("utf-8")
    doc = ET.fromstring(text)
    head, body = doc.find(HTML + "head"), doc.find(HTML + "body")
    ensure(head is not None and body is not None and text.count("</head>") == 1, "缺少正文或头部")
    viewport = head.find(HTML + "meta[@name='viewport']")
    mode = None
    for style in head.findall(HTML + "style"):
        rule = re.fullmatch(r"\s*html\s*\{([^{}]+)\}\s*", style.text or "")
        ensure(rule is not None, "未知的根元素样式")
        match = re.search(r"(?:^|;)\s*writing-mode\s*:\s*([\w-]+)\s*;", rule[1])
        ensure(match is not None, "未读到根元素书写方向")
        mode = match[1]
    text = fixed_style(files, head, text)
    return {
        "resource": path, "properties": ref.get("properties", ""),
        "viewport": viewport.get("content") if viewport is not None else None,
        "writingMode": mode, "units": word_count(body),
        "html": text.replace("</head>", f"<style>{FONT_FACE}</style></head>"),
    }


def book(files: dict[str, bytes]) -> dict:
    package = ET.fromstring(files[PACKAGE])
    metadata = {}
    for meta in package.findall(f"{OPF}metadata/{OPF}meta"):
        key = meta.get("property", "")
        if key.startswith("rendition:"):
            ensure(key not in metadata and "refines" not in meta.attrib, "不是唯一的全局属性")
            metadata[key] = meta.text.strip()
    direction = package.find(OPF + "spine").get("page-progression-direction")
    return {
        "metadata": metadata, "direction": direction,
        "chapters": [chapter(files, ref, path) for ref, path in spine(files)],
    }


def run(args: argparse.Namespace) -> dict:
    books = {name: book(data) for name, data in suite(args.books, "pagination").items()}
    ensure({k: len(v["chapters"]) for k, v in books.items()} == EXPECTED, "分页组或书脊长度变化")
    fonts = json.loads((CONF / "fonts/fonts.json").read_text(encoding="utf-8"))["files"]
    digest, = [f["sha256"] for f in fonts if f["file"] == FONT]
    flutter = shutil.which("flutter")
    ensure(flutter is not None, "找不到 Flutter")
    with tempfile.TemporaryDirectory(prefix="fl-epub-rs-") as folder:
        root = Path(folder)
        (root / FONT).write_bytes(verified((CONF / "fonts/files" / FONT).read_bytes(), digest, FONT))
        (root / "books.json").write_text(json.dumps(books, ensure_ascii=False), encoding="utf-8")
        env = dict(os.environ, FL_EPUB_RENDITION=str(root))
        if args.host:
            env["FL_TEST_EXE"] = str(args.host.resolve(strict=True))
        subprocess.run([flutter, "test", "--no-pub", "-r", "expanded", "tool/rendition_w3c_test.dart"],
                       env=env, cwd=CONF.parent / "bindings/flutter/example", stdout=sys.stderr, check=True)
        results = json.loads((root / "result.json").read_text(encoding="utf-8"))
    return report(results)


def report(results: dict) -> dict:
    ensure(isinstance(results, dict) and results.keys() == EXPECTED.keys(), "有漏测的书籍")
    # fl-epub-rs/1 的检查项必须都是布尔值。章节数只用于阻止漏测。
    checks = {
        "lay-pkg-flow-paginated": ("paginated", "return"),
        "lay-pkg-flow-scrolled-doc": ("scrolledDoc", "boundary"),
        "lay-pkg-flow-scrolled-continuous": ("continuous", "reverseScroll"),
        "lay-rendition-flow-pre-pag": ("prePaginated", "ignoreFlow", "fixedViewport"),
        "lay-reflow-align-x-center": ("center", "pageSize"),
        "lay-pp-layout-default": ("reflowable", "resize"),
    }
    for name, record in results.items():
        count = record.pop("chapters", None) if isinstance(record, dict) else None
        ensure(type(count) is int and count == EXPECTED[name], f"{name} 未覆盖整条书脊")
        ensure(set(record) == set(checks[name]) and all(value is True for value in record.values()),
               f"{name} 缺少检查或未通过")
    return {"schema": "fl-epub-rs/1", "commit": UPSTREAM["commit"], "results": results}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--books", type=Path, default=BOOKS)
    parser.add_argument("--host", type=Path, help="fl_view_host 可执行文件路径")
    print(json.dumps(run(parser.parse_args()), ensure_ascii=False, indent=2))
