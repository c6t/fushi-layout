"""生成 CSS Fonts 4 §9.3 测试专用的原创矩形字形。需要 fontTools 4.69.1。
python3 tools/emoji_test_font.py
"""

from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables._g_l_y_f import Glyph


def box(width: int) -> Glyph:
    pen = TTGlyphPen(None)
    pen.moveTo((0, 0))
    pen.lineTo((0, 650))
    pen.lineTo((width - 30, 650))
    pen.lineTo((width - 30, 0))
    pen.closePath()
    return pen.glyph()


def main() -> None:
    out = Path(__file__).resolve().parents[1] / "crates/fl_engine/tests/corpus/assets"
    # 相同基字在基本 cmap、VS15 与 VS16 下的前进分别为 0.2、0.4 和 0.8 em。
    advances = {".notdef": 500, "base": 200, "text": 400, "emoji": 800, "letter": 300}
    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder(list(advances))
    bases = "❤⌚#*3👍🛳☀"
    cmap = {ord(c): "base" for c in bases}
    # A 和 😀 不在表情变体序列中。即使字体提供这两个非标准映射也不能触发。
    cmap.update({ord(c): "letter" for c in "A😀"})
    uvs = [(cp, vs, name) for cp in cmap for vs, name in [(0xFE0E, "text"), (0xFE0F, "emoji")]]
    fb.setupCharacterMap(cmap, uvs=uvs)
    fb.setupGlyf({name: box(w) for name, w in advances.items()})
    fb.setupHorizontalMetrics({name: (w, 0) for name, w in advances.items()})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    fb.setupNameTable({"familyName": "FL Selector", "styleName": "Regular"})
    fb.setupPost()
    fb.font["head"].created = fb.font["head"].modified = 3800000000
    fb.font.recalcTimestamp = False
    fb.font.flavor = "woff"
    fb.save(out / "emoji-variants.woff")


if __name__ == "__main__":
    main()
