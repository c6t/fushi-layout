"""核对由 fetch_epub_tests.mjs 生成的本地书籍。只消费清单内字节，不展开到文件系统。"""
import hashlib
import json
from pathlib import Path
import re
import xml.etree.ElementTree as ET
from zipfile import ZIP_STORED, ZipFile

HERE = Path(__file__).resolve().parent
CONF = HERE.parents[1]
MANIFEST = json.loads((HERE / "epub-tests.json").read_text(encoding="utf-8"))
UPSTREAM = MANIFEST["upstream"]
BOOKS = CONF / "out" / "epub-tests" / "books"
PACKAGE = "EPUB/package.opf"
OPF = "{http://www.idpf.org/2007/opf}"


def ensure(condition: bool, reason: str) -> None:
    if not condition:
        raise ValueError(reason)


def verified(data: bytes, expected: str, label: str) -> bytes:
    ensure(hashlib.sha256(data).hexdigest() == expected, f"{label} 摘要不符")
    return data


def read_book(path: Path, files: dict[str, str]) -> dict[str, bytes]:
    with ZipFile(path) as book:
        entries = book.infolist()
        names = book.namelist()
        ensure(names == ["mimetype", *sorted(set(files) - {"mimetype"})],
               f"{path.name} 章节缺失、重复或顺序不符")
        ensure(all(i.compress_type == ZIP_STORED for i in entries), f"{path.name} 必须按原清单打包")
        data = {name: verified(book.read(name), files[name], f"{path.name}/{name}") for name in names}
        ensure(data["mimetype"] == b"application/epub+zip", f"{path.name} 类型错误")
        return data


def suite(books: Path, group: str) -> dict[str, dict[str, bytes]]:
    verified((books / "LICENSE.md").read_bytes(), UPSTREAM["license_notice_sha256"], "上游许可")
    result = {}
    for case in MANIFEST["cases"]:
        if case["group"] != group:
            continue
        name = case["id"].removeprefix("epub/")
        ensure(bool(re.fullmatch("[a-zA-Z0-9_.-]+", name)) and case["upstream"] == f"tests/{name}"
               and name not in result and group in case["checks"], f"{name} 检查未登记或重复")
        result[name] = read_book(books / f"{name}.epub", case["files"])
    ensure(bool(result), f"{group} 未选中任何书籍")
    return result


def spine(files: dict[str, bytes]) -> list[tuple[ET.Element, str]]:
    """这个锁定子集使用同一 OPF 路径，书脊只引用包内的 XHTML。"""
    package = ET.fromstring(files[PACKAGE])
    manifest = package.findall(f"{OPF}manifest/{OPF}item")
    hrefs = {e.attrib["id"]: e.attrib["href"] for e in manifest}
    ensure(len(hrefs) == len(manifest), "资源标识重复")
    refs = package.findall(f"{OPF}spine/{OPF}itemref")
    items = [(e, "EPUB/" + hrefs[e.attrib["idref"]]) for e in refs]
    ensure(bool(items) and all(path in files and path.endswith(".xhtml") for _, path in items),
           "书脊为空或缺少 XHTML")
    return items
