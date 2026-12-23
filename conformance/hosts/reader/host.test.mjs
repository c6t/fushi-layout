// host.mjs / static_page.mjs 中不依赖 Chromium、flutter 与引擎的逻辑的单测（node --test，只用内置模块）。
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';

import {
  assertSafeOut,
  allPrimaryPassed,
  assertSameRender,
  bookDirectory,
  bucket,
  buildDiag,
  buildSummary,
  classifyDiff,
  classifyEngineError,
  errorKind,
  isEngineError,
  primaryOf,
  redact,
  referenceProblems,
} from './host.mjs';
import { expandProfiles } from './profiles.mjs';
import { htmlDocumentMode, toStandardsMode } from './static_page.mjs';

/** 参考端 L1：html > body > (p「文字」, img)。 */
const REF = {
  path: '',
  children: [{ path: '0' }, { path: '1', children: [{ path: '1/0', texts: [{}] }, { path: '1/1' }] }],
};

test('classifyDiff：取文档顺序第一个不一致叶子的机制作主因，祖先差异不算源头', () => {
  const mism = [
    { kind: 'box_rect', path: '' },
    { kind: 'box_rect', path: '1' },
    { kind: 'cluster_rect', path: '1/0' },
    { kind: 'box_rect', path: '1/1' },
  ];
  const features = { '': [], 1: [], '1/0': ['inline', 'book-font'], '1/1': ['image'] };
  const r = classifyDiff(mism, features, REF);
  assert.equal(r.pass, false);
  assert.equal(r.mismatches, 4);
  assert.equal(r.primary, 'book-font');
  assert.deepEqual(r.mechanisms, ['image', 'book-font', 'inline']);
  assert.deepEqual(r.kinds, { box_rect: 3, cluster_rect: 1 });
});

test('classifyDiff：结构差异归 dom-structure；没有差异即通过', () => {
  assert.equal(classifyDiff([{ kind: 'missing_child', path: '1' }], {}, REF).primary, 'dom-structure');
  const ok = classifyDiff([], {}, REF);
  assert.equal(ok.pass, true);
  assert.equal(ok.primary, null);
});

test('primaryOf：按优先级取；竖排细分为 vertical/<次级机制>', () => {
  assert.equal(primaryOf(['inline', 'image']), 'image');
  assert.equal(primaryOf(['vertical', 'inline']), 'vertical/inline');
  assert.equal(primaryOf(['vertical']), 'vertical/block');
  assert.equal(primaryOf([]), null);
});

test('classifyEngineError：只看退出码与诊断变体是否跑通，不匹配报错文字', () => {
  assert.equal(classifyEngineError(101, true), 'engine-error:panic');
  assert.equal(classifyEngineError(2, true), 'engine-error:font-face');
  assert.equal(classifyEngineError(2, false), 'engine-error:other');
});

test('isEngineError：只认引擎报错，不把跑通后的差异算进去', () => {
  assert.equal(isEngineError({ primary: 'engine-error:other' }), true);
  assert.equal(isEngineError({ primary: 'engine-error:font-face' }), true);
  assert.equal(isEngineError({ primary: 'line-break' }), false);
  assert.equal(isEngineError({ pass: true }), false);
  assert.equal(isEngineError(undefined), false);
});

test('referenceProblems：字体回退、字体加载失败、外网请求都判为参考端无法判定', () => {
  assert.deepEqual(referenceProblems({ unlocked: [], fontErrors: [], blocked: [] }), []);
  assert.deepEqual(referenceProblems({ unlocked: ['Arial'], fontErrors: ['X'], blocked: ['https://a/'] }), [
    'unlocked-font',
    'font-load-error',
    'external-request',
  ]);
});

test('buildDiag：去掉引擎加载不了的 @font-face，样式表副本按组合区分；无问题返回 null', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-reader-diag-'));
  try {
    writeFileSync(join(dir, 'book.css'), '@font-face{font-family:R;src:url("https://x.invalid/r.woff2")} p{color:red}');
    const page = join(dir, 'ch.fl-a.html');
    writeFileSync(
      page,
      '<html><head><link rel="stylesheet" href="book.css"><style>@font-face{font-family:M;src:url("missing.ttf")}</style></head><body></body></html>',
    );
    const d = buildDiag(page, 'desktop-vertical');
    assert.ok(d);
    assert.deepEqual(d.problems, { missing: 1, remote: 1 });
    const html = readFileSync(d.file, 'utf8');
    assert.match(html, /href="book\.fl-diag\.desktop-vertical\.css"/);
    assert.doesNotMatch(html, /missing\.ttf/);
    assert.equal(readFileSync(join(dir, 'book.fl-diag.desktop-vertical.css'), 'utf8'), ' p{color:red}');
    const clean = join(dir, 'clean.html');
    writeFileSync(clean, '<html><head><style>p{}</style></head></html>');
    assert.equal(buildDiag(clean, 'x'), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('redact 与 bucket：去掉路径 / URL，计数只给量级', () => {
  const s = redact('读不到 C:\\books\\a.html，又见 /home/u/书.epub 与 file:///tmp/x.html 和 https://fushi.local/f.woff2');
  assert.doesNotMatch(s, /books|home|tmp|fushi\.local|a\.html|书/);
  assert.deepEqual([0, 7, 42, 512, 48155].map(bucket), ['0', '1-9', '10-99', '100-999', '1000+']);
});

test('buildSummary：匿名章节编号、计数分桶、参考端无法判定不计入通过率、主对照无保真字段', () => {
  const manifest = {
    codehibiki: { commit: 'abc', dirty: false },
    chromium: 'chromium/1',
    samples: 2,
    profiles: [
      { id: 'd-h', group: 'primary' },
      { id: 'd-p', group: 'paged-reference' },
    ],
    books: [
      {
        id: 'b01',
        language: 'ja-JP',
        chapterCount: 123,
        embeddedFontFamilies: 5,
        chapters: [
          { index: 17, sourceMode: 'quirks', served: { 'd-h': { writingMode: 'h' }, 'd-p': { writingMode: 'v' } } },
          { index: 40, sourceMode: 'no-quirks', served: { 'd-h': { writingMode: 'h' }, 'd-p': { writingMode: 'v' } } },
        ],
      },
    ],
  };
  const strict = { pass: false, primary: 'image', mechanisms: ['image'], mismatches: 48155, kinds: { cluster_rect: 48000 } };
  /** @type {Record<string, any>} */
  const data = {
    'b01/17/d-h': { info: { ok: true, reference: 'ok', referenceProblems: [] }, base: { strict } },
    'b01/17/d-p': { info: { ok: true, reference: 'ok', referenceProblems: [] }, base: { strict, fidelityMismatches: 0, fidelityKinds: {} } },
    'b01/40/d-h': { info: { ok: true, reference: 'undetermined', referenceProblems: ['unlocked-font'] }, base: {} },
    'b01/40/d-p': { info: { ok: false, error: '打不开 /home/u/b.html' }, base: {} },
  };
  const s = buildSummary(manifest, (b, c, p) => data[`${b}/${c}/${p}`]);
  const text = JSON.stringify(s);
  assert.doesNotMatch(text, /48155|48000|chapterCount|"17"|:17|home/);
  assert.deepEqual(
    s.rows.map((/** @type {any} */ r) => r.chapter),
    ['c1', 'c1', 'c2', 'c2'],
  );
  assert.equal(s.rows[0].strict.mismatches, '1000+');
  assert.equal(s.rows[0].fidelity, null);
  assert.equal(s.rows[1].fidelity.ok, true);
  assert.equal(s.books[0].embeddedFontFamilies, '4+');
  assert.equal(s.byProfile['d-h'].referenceUndetermined, 1);
  assert.equal(s.byProfile['d-h'].fidelityOk, null);
  assert.equal(s.byProfile['d-p'].fidelityOk, 1);
  assert.equal(s.byGroup.primary.judged, 1);
  assert.deepEqual(s.byGroup.primary.primaryChapters, { image: 1 });
});

test('assertSafeOut：仓库外与 conformance/out/ 之下放行；仓库里其余位置（含语料目录）拒绝', () => {
  const repo = resolve(import.meta.dirname, '..', '..', '..');
  assert.doesNotThrow(() => assertSafeOut(join(tmpdir(), 'fl-reader-out'), repo));
  assert.doesNotThrow(() => assertSafeOut(join(repo, 'conformance', 'out', 'reader'), repo));
  assert.throws(() => assertSafeOut(join(repo, 'conformance', 'corpus', 'x'), repo), /conformance\/out/);
  assert.throws(() => assertSafeOut(join(repo, 'crates', 'x'), repo), /gitignore/);
  assert.throws(() => assertSafeOut(repo, repo), /gitignore/);
  assert.throws(() => assertSafeOut(join(repo, 'conformance', 'out'), repo), /gitignore/);
  // 仓库里名字以 .. 开头的目录不是仓库外
  assert.throws(() => assertSafeOut(join(repo, '..tmp', 'x'), repo), /gitignore/);
  assert.doesNotThrow(() => assertSafeOut(join(repo, '..', 'sibling'), repo));
});

test('htmlDocumentMode：按 HTML 规范的 doctype 判定表', () => {
  assert.equal(htmlDocumentMode('<?xml version="1.0"?>\n<html></html>'), 'quirks');
  assert.equal(htmlDocumentMode('<!DOCTYPE html><html></html>'), 'no-quirks');
  assert.equal(htmlDocumentMode('\u00a0<!DOCTYPE html><html></html>'), 'quirks');
  assert.equal(
    htmlDocumentMode(
      '<?xml version="1.0"?>\n<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">',
    ),
    'limited-quirks',
  );
  assert.equal(
    htmlDocumentMode('<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">'),
    'no-quirks',
  );
  assert.equal(htmlDocumentMode('<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">'), 'quirks');
  assert.equal(
    htmlDocumentMode('<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd">'),
    'limited-quirks',
  );
  assert.equal(htmlDocumentMode('<!-- c --><!DOCTYPE svg><svg/>'), 'quirks');
  assert.equal(
    htmlDocumentMode('<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd">'),
    'quirks',
  );
});

test('toStandardsMode：去 XML 声明、原 doctype 统一换成 <!DOCTYPE html>', () => {
  assert.equal(toStandardsMode('\uFEFF<?xml version="1.0"?>\n<html><body/></html>'), '<!DOCTYPE html>\n<html><body/></html>');
  assert.equal(
    toStandardsMode('<?xml version="1.0"?>\n<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "x.dtd">\n<html></html>'),
    '<!DOCTYPE html>\n<html></html>',
  );
  assert.equal(htmlDocumentMode(toStandardsMode('<html></html>')), 'no-quirks');
});

test('errorKind：只给错误类别，不带路径或文件名', () => {
  const enoent = Object.assign(new Error("ENOENT: no such file, open 'C:\\Users\\me\\My Books\\Some Title Vol 1\\OEBPS\\c1.xhtml'"), { code: 'ENOENT' });
  assert.equal(errorKind(enoent), 'ENOENT');
  assert.equal(errorKind(new Error('Runtime.evaluate timed out after 30000ms')), 'timeout');
  assert.equal(errorKind(new TypeError('/home/u/My Books/Title X.epub 无法读取')), 'TypeError');
  assert.equal(errorKind('\\\\server\\share\\Book Name.epub 失败'), 'error');
});

test('doctype 边缘写法：内部子集判 quirks 且能整体剥掉；PUBLIC 后缺空白标识符照样生效', () => {
  const subset = '<?xml version="1.0"?>\n<!DOCTYPE html [<!ENTITY nbsp "&#160;">]>\n<html><body>x</body></html>';
  assert.equal(htmlDocumentMode(subset), 'quirks');
  assert.equal(toStandardsMode(subset), '<!DOCTYPE html>\n<html><body>x</body></html>');
  assert.equal(
    htmlDocumentMode('<!DOCTYPE html PUBLIC"-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><html></html>'),
    'limited-quirks',
  );
});

test('汇总不携带错误原文、语言字段中的自由文本、实际滚动坐标和精确计数', () => {
  const manifest = {
    profiles: [{ id: 'desktop-paged', group: 'paged-reference' }],
    books: [{
      id: 'b01', language: 'private-title', originalWritingMode: 'private',
      chapters: [{ index: 7, served: { 'desktop-paged': {} } }],
    }],
  };
  const info = {
    ok: false, error: 'private-title private-book.xhtml',
    freezeNotes: ['scrolled:0,4756', 'cssom-rewritten'], jsErrors: 4756, diagProblems: { missing: 4756 },
  };
  const s = buildSummary(manifest, () => ({ info, base: {} }));
  assert.doesNotMatch(JSON.stringify(s), /private|4756/);
  assert.deepEqual(s.rows[0].freezeNotes, ['scrolled', 'cssom-rewritten']);
  assert.equal(s.rows[0].diagProblems.missing, '1000+');
});

test('缺组合、未判定、诊断变体或单个视口通过都不算整章通过', () => {
  const profiles = expandProfiles([]).filter((p) => p.group === 'primary');
  const served = Object.fromEntries(profiles.map(({ id }) => [id, {}]));
  const manifest = { profiles, books: [{ id: 'b01', chapters: [{ index: 0, served }] }] };
  const ok = { info: { ok: true, reference: 'ok' }, base: { strict: { pass: true } } };
  const result = (bad) => buildSummary(manifest, (_, __, p) => p === 'desktop-vertical' ? bad : ok);
  assert.equal(allPrimaryPassed(result(ok)), true);
  for (const row of [
    { info: { ok: true, reference: 'undetermined' }, base: {} },
    { info: { ok: false }, base: {} },
    { info: ok.info, base: { strict: { pass: false, primary: 'engine-error:font-face' }, diag: { pass: true } } },
  ]) {
    const s = result(row);
    assert.equal(s.byGroup.primary.chaptersPassingAllProfiles, 0);
    assert.equal(s.byGroup.primary.strictPass, 5);
    assert.equal(allPrimaryPassed(s), false);
  }
  delete served['desktop-vertical'];
  assert.throws(() => result(ok), /缺少已选组合/);
  manifest.profiles = profiles.slice(0, 1);
  assert.equal(allPrimaryPassed(result(ok)), false);
});

test('旧输出不得冒充新渲染的结果', () => {
  assert.throws(() => assertSameRender({ version: 'new' }, { version: 'old' }), /baseline/);
  assert.throws(() => assertSameRender({}, {}), /baseline/);
  assert.doesNotThrow(() => assertSameRender({ version: 'new' }, { version: 'new' }));
});

test('只将外部样式表的诊断副本写入当前解包目录', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-reader-boundary-'));
  try {
    const sub = join(dir, 'book');
    mkdirSync(sub);
    writeFileSync(join(dir, 'unrelated.css'), '@font-face{font-family:X;src:url(missing.ttf)}');
    const page = join(sub, 'ch.html');
    writeFileSync(page, '<link rel="stylesheet" href="../unrelated.css">');
    assert.equal(buildDiag(page, 'phone-horizontal'), null);
    assert.equal(existsSync(join(dir, 'unrelated.fl-diag.phone-horizontal.css')), false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('引擎的图片权限仅授予当前批次的单本书目录', () => {
  const out = mkdtempSync(join(tmpdir(), 'fl-reader-books-'));
  try {
    const books = join(out, 'run-abc123', 'books');
    const book = join(books, 'b01');
    mkdirSync(book, { recursive: true });
    assert.equal(bookDirectory(out, 'run-abc123', 'b01'), realpathSync(book));
    assert.throws(() => bookDirectory(out, 'run-abc123', '..'));
    assert.throws(() => bookDirectory(out, 'run-abc123', 'b01/../b01'));
    assert.throws(() => bookDirectory(out, '../run-abc123', 'b01'));
    symlinkSync(book, join(books, 'b02'), 'junction');
    assert.throws(() => bookDirectory(out, 'run-abc123', 'b02'));
  } finally {
    rmSync(out, { recursive: true, force: true });
  }
});
