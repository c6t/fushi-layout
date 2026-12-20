import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { isolate, isolateGlyphMetrics, planCases, summarize, validateImage, verifyHash } from './isolate_reftests.mjs';
import { matrixArgs } from './collect_evidence.mjs';

const variant = Object.freeze({
  id: 'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1.25', viewport: '390x844',
  viewport_width: 390, viewport_height: 844, device_pixel_ratio: 3,
  font_size_px: 20, line_height: '1.5', writing_mode: 'vertical-rl', theme: 'dark', ui_scale: 1.25,
  core: true, extract_id: 'w390-h844-dpr3-f20-lh1.5',
});

test('仅覆盖行高和主题，原始矩阵不变，生成实际编号供渲染和校验', () => {
  const { original, effective } = isolate(variant);
  assert.deepEqual(original, variant);
  assert.equal(effective.id, 'w390-h844-dpr3-f20-lhnormal-vrl-light-s1.25');
  assert.deepEqual(matrixArgs(effective), ['--viewport', '390x844', '--dpr', '3', '--font-size', '20',
    '--line-height', 'normal', '--writing-mode', 'vertical-rl', '--theme', 'light', '--ui-scale', '1.25']);
  assert.equal(effective.core, undefined);
  assert.equal(effective.extract_id, undefined);
  assert.throws(() => isolate({ ...variant, id: effective.id }));
});

test('遍历新旧格式下的所有页面对。共享的参考页只需渲染一次，不减少比对数', () => {
  const a = { id: 'a', test: 'a.html', reference: 'ref/a.html', reference_known_failure: '["*"]' };
  const b = { ...a, id: 'b', test: 'b.html', match_type: 'match' };
  const { cases, pages } = planCases([a, b]);
  assert.equal(cases.length, 2);
  assert.deepEqual(pages, ['a.html', 'ref/a.html', 'b.html']);
  assert.throws(() => planCases([]));
  assert.throws(() => planCases([a, a]));
  assert.throws(() => planCases([{ ...a, match_type: 'mismatch' }]));
  assert.throws(() => planCases([{ ...a, reference: a.test }]));
});

const plans = [isolate(variant), isolate({
  ...variant, id: 'w390-h844-dpr3-f20-lh2.0-vrl-sepia-s1.25', line_height: '2.0', theme: 'sepia',
})];
const pairs = [{ id: 'a' }, { id: 'b' }];
const groups = plans.map(p => ({
  originalId: p.original.id, effectiveId: p.effective.id, artifacts: [{ png: 'a' }, { png: 'b' }],
  results: [{ id: 'a', pass: false, failedPixels: 1 }, { id: 'b', pass: true, failedPixels: 0 }],
}));

test('重复实际组合仍保留原始分母和失败，不按唯一实际组合重复记分', () => {
  assert.deepEqual(summarize(plans, pairs, 2, groups), {
    scheduled: { variants: 2, total: 4, pass: 2 },
    unique: { variants: 1, total: 2, pass: 1 },
  });
});

test('拒绝缺页、缺项、编号错位、状态冲突和重复参数渲染不稳定', () => {
  for (const mutate of [
    g => g.pop(),
    g => g.reverse(),
    g => g[0].results.pop(),
    g => g[1].artifacts.pop(),
    g => g[1].results.reverse(),
    g => { g[0].results[0].pass = true; },
    g => { g[0].effectiveId = variant.id; },
    g => { g[1].results[0].failedPixels = 7; },
    g => { g[0].artifacts[0].png = 'changed'; },
  ]) {
    const changed = structuredClone(groups);
    mutate(changed);
    assert.throws(() => summarize(plans, pairs, 2, changed));
  }
});

test('复核程序快照哈希与物理像素尺寸，拒绝伪造版本或帧', () => {
  const file = fileURLToPath(import.meta.url);
  const digest = createHash('sha256').update(readFileSync(file)).digest('hex');
  assert.equal(verifyHash(file, digest.toUpperCase()), digest);
  assert.throws(() => verifyHash(file, '0'.repeat(64)));
  const png = Buffer.from('89504e470d0a1a0a0000000d4948445200000492000009e4', 'hex');
  validateImage(png, variant);
  assert.throws(() => validateImage(png, { ...variant, device_pixel_ratio: 1 }));
  assert.throws(() => validateImage(Buffer.alloc(0), variant));
});

test('字形度量后端只解析一次：参数 > 环境变量 > 引擎默认，并记下来源', () => {
  assert.deepEqual(isolateGlyphMetrics('directwrite', 'freetype'), { glyphMetrics: 'directwrite', glyphMetricsSource: '--glyph-metrics' });
  assert.deepEqual(isolateGlyphMetrics(undefined, 'directwrite'), { glyphMetrics: 'directwrite', glyphMetricsSource: 'FL_GLYPH_METRICS' });
  assert.deepEqual(isolateGlyphMetrics(undefined, ''), { glyphMetrics: 'exact', glyphMetricsSource: 'engine-default' });
  assert.throws(() => isolateGlyphMetrics('coretext', undefined));
});
