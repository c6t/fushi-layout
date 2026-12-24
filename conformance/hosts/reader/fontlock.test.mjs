// fontlock.mjs 的单元测试：node --test conformance/hosts/reader/fontlock.test.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import {
  completeLockStack,
  embeddedFamilies,
  languageRules,
  lockCss,
  lockHtml,
  lockedFontFaces,
  supplementalFamilies,
  lockStack,
  stripEngineUnloadableFontFaces,
} from './fontlock.mjs';

const JA = lockStack('ja');

test('锁定栈按语言选择', () => {
  assert.deepEqual(lockStack('ja-JP'), ['FL Noto Sans JP', 'FL Noto Serif']);
  assert.deepEqual(lockStack('zh-Hant'), ['FL Noto Sans HK', 'FL Noto Serif']);
  assert.deepEqual(lockStack('zh'), ['FL Noto Sans SC', 'FL Noto Serif']);
  assert.deepEqual(lockStack('en'), ['FL Noto Serif', 'FL Noto Sans JP']);
  assert.deepEqual(lockStack(null), ['FL Noto Serif', 'FL Noto Sans JP']);
});

test('只把指向书内文件的 @font-face 算作书自带字体', () => {
  const css = `
    @font-face { font-family: "Book Mincho"; src: url(../fonts/a.otf); }
    @font-face { font-family: 'Remote'; src: url("https://fushi.local/f.woff2") format("woff2"); }
    @font-face { font-family: serif-ja; src: local("Noto Serif CJK JP"); }`;
  assert.deepEqual([...embeddedFamilies(css)], ['book mincho']);
});

test('font-family：保留书自带字体，去掉平台字体与通用族，补锁定栈，保留 !important', () => {
  const embedded = new Set(['book mincho']);
  const out = lockCss('p{font-family:"Book Mincho", "Yu Mincho", serif !important;color:red}', embedded, JA);
  assert.equal(out, 'p{font-family:"Book Mincho", "FL Noto Sans JP", "FL Noto Serif" !important;color:red}');
});

test('font 简写只改族名部分；@font-face 描述符不动；inherit 不动', () => {
  const css = '@font-face{font-family:"X";src:url(a.ttf)} h1{font: bold 1.2em/1.5 sans-serif} b{font-family: inherit}';
  const out = lockCss(css, new Set(['x']), JA);
  assert.equal(
    out,
    '@font-face{font-family:"X";src:url(a.ttf)} h1{font: bold 1.2em/1.5 "FL Noto Sans JP", "FL Noto Serif"} b{font-family: inherit}',
  );
});

test('HTML：改 <style> 与 style 属性，锁定 @font-face 追加进 fushi-reader-style，编码声明改 utf-8', () => {
  const html =
    '<?xml version="1.0" encoding="Shift_JIS"?><html><head><meta charset="shift_jis"/>' +
    '<style id="fushi-reader-style">body{font-family:serif}</style></head>' +
    '<body><p style="font-family: monospace">x</p></body></html>';
  const out = lockHtml(html, new Set(), JA, '@font-face{font-family:"FL Noto Serif"}');
  assert.match(out, /encoding="UTF-8"/);
  assert.match(out, /<meta charset="utf-8"\/>/);
  assert.match(out, /body\{font-family:"FL Noto Sans JP", "FL Noto Serif"\}\n@font-face\{font-family:"FL Noto Serif"\}\n<\/style>/);
  assert.match(out, /<p style="font-family: 'FL Noto Sans JP', 'FL Noto Serif'">/);
});

test('引擎可加载性：远程 / 缺文件 / 非 字体容器判问题，WOFF2 保留，只有 local() 的跳过', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-lock-'));
  writeFileSync(join(dir, 'a.ttf'), Buffer.from([0, 1, 0, 0, 0, 0]));
  writeFileSync(join(dir, 'b.woff2'), Buffer.from('wOF2xxxx'));
  writeFileSync(join(dir, 'bad.ttf'), Buffer.from('????'));
  const css = [
    '@font-face{font-family:A;src:url(a.ttf)}',
    '@font-face{font-family:B;src:url(b.woff2) format("woff2")}',
    '@font-face{font-family:Invalid;src:url(bad.ttf)}',
    '@font-face{font-family:C;src:url("https://fushi.local/x.woff2")}',
    '@font-face{font-family:D;src:url(missing.otf)}',
    '@font-face{font-family:E;src:local("Noto Serif CJK JP")}',
  ].join('\n');
  const r = stripEngineUnloadableFontFaces(css, dir);
  assert.deepEqual(r.problems, { format: 1, remote: 1, missing: 1 });
  assert.equal(r.css, '@font-face{font-family:A;src:url(a.ttf)}\n@font-face{font-family:B;src:url(b.woff2) format("woff2")}\n\n\n\n@font-face{font-family:E;src:local("Noto Serif CJK JP")}');
});

test('诊断不应删除首项失败但后备字体存在的规则', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-reader-face-'));
  try {
    writeFileSync(join(dir, 'local face.woff2'), Buffer.from('wOF2xxxx'));
    const css = '@font-face{font-family:Book;src:url(https://example.invalid/face),url("local%20face.woff2?rev=1")}';
    assert.deepEqual(stripEngineUnloadableFontFaces(css, dir), { css, problems: {} });
    const data = '@font-face{font-family:Inline;src:url(data:font/woff2;base64,d09GMg==)}';
    assert.deepEqual(stripEngineUnloadableFontFaces(data, dir), { css: data, problems: {} });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('引用公共锁定字体，保留扩展 B–F/I 的码位限定，路径相对当前文档', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-reader-stack-'));
  try {
    const fonts = JSON.parse(readFileSync(new URL('../../fonts/fonts.json', import.meta.url), 'utf8')).files;
    for (const f of fonts) writeFileSync(join(dir, f.file), 'test');
    const book = join(dir, 'book');
    const css = lockedFontFaces(dir, book, join(book, 'EPUB'));
    assert.match(css, /url\("\.\.\/__fl_fonts\/NotoSerif\.ttf"\)/);
    assert.doesNotMatch(css, /url\("files\/|FL Ahem/);
    assert.match(css, /unicode-range:\s*U\+20000-2A6DF, U\+2A700-2B73F, U\+2B740-2B81E, U\+2B820-2CEAD, U\+2CEB0-2EBE0, U\+2EBF0-2EE5D;/);
    for (const family of supplementalFamilies) assert.ok(css.includes('"' + family + '"'));
    assert.equal(lockStack('th-TH')[0], 'FL Noto Sans Thai');
    assert.equal(lockStack('ar')[0], 'FL Noto Naskh Arabic');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('按文字、地区及章节 lang 锁定混排回退，非语言字符串不得拼入选择器', () => {
  assert.equal(lockStack('zh-MO')[0], 'FL Noto Sans HK');
  assert.equal(lockStack('zh-Hans-HK')[0], 'FL Noto Sans SC');
  assert.equal(lockStack('zh-Hant-CN')[0], 'FL Noto Sans HK');
  assert.equal(lockStack('lo')[0], 'FL Noto Sans Lao');
  assert.equal(lockStack('ur-PK')[0], 'FL Noto Nastaliq Urdu');
  assert.equal(lockStack('pa-Guru')[0], 'FL Noto Serif');
  assert.equal(lockStack('ja-Latn')[0], 'FL Noto Serif');
  const stack = completeLockStack('ja');
  assert.deepEqual(stack.slice(0, 2), JA);
  assert.equal(stack.length, new Set(stack).size);
  for (const name of [...supplementalFamilies, 'FL Noto Sans SC', 'FL Noto Sans KR']) assert.ok(stack.includes(name));
  assert.ok(!stack.includes('FL Ahem'));
  const css = languageRules(['ko', 'ko', 'ko-KR', 'zh-TW', 'ja"] { color:red } /*']);
  assert.match(css, /:where\(\[lang="ko"\], \[lang="ko-KR"\]\) \{ font-family: "FL Noto Sans KR"/);
  assert.match(css, /\[lang="zh-TW"\]\) \{ font-family: "FL Noto Sans HK"/);
  assert.doesNotMatch(css, /color:red/);
});
