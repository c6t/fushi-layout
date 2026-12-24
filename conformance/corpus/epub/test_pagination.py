"""分页结果只接受原书的完整检查集，整数、缺测、额外字段均不能充当布尔通过。"""
from copy import deepcopy
import unittest

from check_pagination import EXPECTED, report

PAGINATED = "lay-pkg-flow-paginated"
DEFAULT = "lay-pp-layout-default"


def measured():
    return {
        PAGINATED: {"chapters": 4, "paginated": True, "return": True},
        "lay-pkg-flow-scrolled-doc": {"chapters": 4, "scrolledDoc": True, "boundary": True},
        "lay-pkg-flow-scrolled-continuous": {"chapters": 4, "continuous": True, "reverseScroll": True},
        "lay-rendition-flow-pre-pag": {
            "chapters": 4, "prePaginated": True, "ignoreFlow": True, "fixedViewport": True,
        },
        "lay-reflow-align-x-center": {"chapters": 3, "center": True, "pageSize": True},
        DEFAULT: {"chapters": 1, "reflowable": True, "resize": True},
    }


class PaginationReport(unittest.TestCase):
    def test_all_books_with_only_boolean_checks(self):
        result = report(measured())
        self.assertEqual(result["schema"], "fl-epub-rs/1")
        self.assertEqual(set(result["results"]), set(EXPECTED))
        for record in result["results"].values():
            self.assertNotIn("chapters", record)
            self.assertTrue(record and all(x is True for x in record.values()))

    def test_missing_and_invalid_records(self):
        rows = measured()
        for update in ({"chapters": 0}, {"chapters": True}, {"resize": 1}, {"resize": False},
                       {"resize": "true"}, {"extra": True}):
            case = deepcopy(rows)
            case[DEFAULT].update(update)
            with self.subTest(update=update), self.assertRaises(ValueError):
                report(case)
        del rows[PAGINATED]["return"]
        with self.assertRaises(ValueError):
            report(rows)
        del rows[PAGINATED]
        with self.assertRaises(ValueError):
            report(rows)


if __name__ == "__main__":
    unittest.main()
