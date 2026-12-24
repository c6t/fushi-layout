"""离线核对打包、原文摘要和书脊，测试数据不依赖上游下载。"""
import hashlib
from pathlib import Path
import tempfile
import unittest
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

from locked_epub import PACKAGE, read_book, spine

MIME = "mimetype"
XHTML = "EPUB/body.xhtml"
FILES = {
    MIME: b"application/epub+zip",
    XHTML: b"<html/>",
    PACKAGE: b'<package xmlns="http://www.idpf.org/2007/opf">'
             b'<manifest><item id="x" href="body.xhtml"/></manifest>'
             b'<spine><itemref idref="x"/><itemref idref="x"/></spine></package>',
}
DIGESTS = {key: hashlib.sha256(value).hexdigest() for key, value in FILES.items()}


class LockedBook(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "test.epub"

    def pack(self, files, compression=ZIP_STORED):
        with ZipFile(self.path, "w") as book:
            for name, data in files.items():
                book.writestr(ZipInfo(name), data, compress_type=compression)

    def test_order_and_repeated_spine_entries(self):
        self.pack(FILES)
        files = read_book(self.path, DIGESTS)
        self.assertEqual([name for _, name in spine(files)], [XHTML, XHTML])

    def test_reject_unregistered_changed_and_missing_entries(self):
        for case in ({**FILES, "extra": b""}, {**FILES, XHTML: b"a"}, {MIME: FILES[MIME]},
                     dict(reversed(list(FILES.items())))):
            with self.subTest(names=list(case)):
                self.pack(case)
                with self.assertRaises(ValueError):
                    read_book(self.path, DIGESTS)

    def test_reject_compressed_book(self):
        self.pack(FILES, ZIP_DEFLATED)
        with self.assertRaises(ValueError):
            read_book(self.path, DIGESTS)

    def test_reject_missing_resource_and_duplicate_ids(self):
        with self.assertRaises(ValueError):
            spine({PACKAGE: FILES[PACKAGE]})
        other = FILES[PACKAGE].replace(b"</manifest>", b'<item id="x" href="b.xhtml"/></manifest>')
        with self.assertRaises(ValueError):
            spine({**FILES, PACKAGE: other})


if __name__ == "__main__":
    unittest.main()
