"""以锁定字体和冒烟文本复现字形级差异。需要 Python 3.11 及以上。"""
from collections import Counter
from hashlib import sha256
from html.parser import HTMLParser
import json
from pathlib import Path
import re
from statistics import median
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2] / 'conformance'


class Samples(HTMLParser):
    def __init__(self):
        super().__init__()
        self.lang = 'und'
        self.body = False
        self.samples = []
        self.suppressed = 0

    def handle_starttag(self, tag, attrs):
        if tag == 'html':
            self.lang = dict(attrs).get('lang') or 'und'
        if tag == 'body':
            self.body = True
        if tag in ('style', 'script'):
            self.suppressed += 1

    def handle_endtag(self, tag):
        if tag in ("style", "script"):
            self.suppressed -= 1
        if tag == 'body':
            self.body = False

    def handle_data(self, data):
        if self.body and not self.suppressed and data.strip():
            self.samples.append((self.lang, ' '.join(data.split())))


def compare(script, file):
    name = 'shaping-eval.exe' if sys.platform == 'win32' else 'shaping-eval'
    binary = Path(__file__).resolve().parent / 'target' / 'release' / name
    lines = []
    for page in sorted((ROOT / 'corpus/smoke' / script).rglob('*.html')):
        parser = Samples()
        parser.feed(page.read_text(encoding='utf-8'))
        lines.extend(parser.samples)
    if not lines:
        raise ValueError(script)
    payload = ''.join(f'{lang}\t{s}\n' for lang, s in lines)
    result = subprocess.run([binary, file], input=payload, capture_output=True,
                            encoding='utf-8', check=True)
    rows = result.stdout.splitlines()
    if len(rows) != 2 * len(lines):
        raise ValueError(script)
    counts = Counter()
    times = []
    for n, row in enumerate(rows):
        index, vertical, status, old, new, diff = row.split('\t')
        if (int(index), vertical) != (n // 2, ('false', 'true')[n % 2]):
            raise ValueError(row)
        counts[status] += 1
        if status != 'missing':
            times.append((int(old), int(new)))
        if status in ('glyph', 'position'):
            print(script, index, vertical, status, diff, file=sys.stderr)
    timings = [round(median(t) / 1000, 2) for t in zip(*times)] if times else ['—', '—']
    print('|', script, '|', ' | '.join(map(str, [len(rows), counts['same'],
          counts['glyph'], counts['position'], counts['missing'], *timings])), '|')


def main():
    fonts = ROOT / 'fonts'
    files = {f['family']: f for f in json.loads((fonts / 'fonts.json').read_bytes())['files']}
    css = (fonts / 'fonts.css').read_text(encoding='utf-8')
    scripts = tomllib.loads((ROOT / 'scripts.toml').read_text(encoding='utf-8'))['scripts']
    print('| 文字 | 样本 | 完全一致 | 字形或簇不同 | 仅位置不同 | 缺字或为空 | 原库 µs | 候选 µs |')
    print('|---|---:|---:|---:|---:|---:|---:|---:|')
    for script in scripts:
        family = re.search(r'--fl-font-' + re.escape(script) + r':\s*"([^"]+)"', css)[1]
        f = files[family]
        path = fonts / 'files' / f['file']
        if sha256(path.read_bytes()).hexdigest() != f['sha256']:
            raise ValueError(path)
        compare(script, path)


if __name__ == '__main__':
    main()
