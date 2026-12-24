// node --test conformance/reference/extract.stress.test.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { caseIdFor, corpusRoot, matrixVariant } from './common.mjs';
import { differentFiles, parseStressArgs } from './extract.stress.mjs';

test('压力测试使用报告中的变体，七维可覆盖，禁止空跑或改写参考目录', () => {
  const parse = (...argv) => parseStressArgs(['--chrome', 'chrome', ...argv]);
  assert.equal(matrixVariant(parse()).variant, 'w390-h844-dpr3-f20-lh1.5-hor-light-s1');
  const dark = parse('--writing-mode', 'vertical-rl', '--theme', 'dark', '--ui-scale', '1.25');
  assert.equal(matrixVariant(dark).variant, 'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1.25');
  assert.equal(parse('--font-delay-ms', '0').delay, 0);
  assert.throws(() => parse('--font-delay-ms', '-1'), /font-delay-ms/);
  assert.throws(() => parse('--rounds', '0'), /rounds/);
  assert.throws(() => parse('--concurrency', '1.5'), /concurrency/);
  assert.throws(() => parse('--out', 'conformance/out/reference'), /未知参数/);
});

test('回归语料可指定根目录，用例仍须在根内且不能空跑', () => {
  const root = join(corpusRoot, '..', '..', 'crates', 'fl_engine', 'tests', 'corpus');
  const file = join(root, 'images-webp.html');
  const argv = ['--chrome', 'chrome', '--case-root', root];
  const opt = parseStressArgs([...argv, file]);
  assert.equal(caseIdFor(file, opt), 'images-webp.html');
  assert.throws(() => caseIdFor(join(root, '..', 'other.html'), opt), /不在/);
  assert.throws(() => caseIdFor(file, parseStressArgs(['--chrome', 'chrome'])), /不在/);
  assert.throws(() => parseStressArgs(argv), /必须提供用例/);
});

test('并发结果同时检查 L1、PNG 与交互步骤的增删', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-stress-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const serial = mkdtempSync(join(dir, 'serial-'));
  const current = mkdtempSync(join(dir, 'current-'));
  for (const base of [serial, current]) {
    writeFileSync(join(base, 'v.json'), '{"x":4.5}');
    writeFileSync(join(base, 'v.png'), Buffer.from([0, 255]));
  }
  assert.deepEqual(differentFiles(serial, current), []);
  writeFileSync(join(current, 'v.json'), '{"x":8}');
  assert.deepEqual(differentFiles(serial, current), ['v.json']);
  writeFileSync(join(current, 'v.png'), Buffer.from([0, 254]));
  writeFileSync(join(serial, 'v-step1.json'), '{}');
  writeFileSync(join(current, 'v-step2.png'), '');
  assert.deepEqual(differentFiles(serial, current), ['v-step1.json', 'v-step2.png', 'v.json', 'v.png']);
});
