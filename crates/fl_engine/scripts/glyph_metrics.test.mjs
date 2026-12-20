import { test } from 'node:test';
import assert from 'node:assert/strict';
import { backendForPlatform, resolveGlyphMetrics } from './glyph_metrics.mjs';

test('参考端平台决定后端', () => {
  assert.equal(backendForPlatform('linux'), 'freetype');
  assert.equal(backendForPlatform('android'), 'freetype');
  assert.equal(backendForPlatform('win32'), 'directwrite');
  assert.equal(backendForPlatform('darwin'), 'directwrite');
  assert.throws(() => backendForPlatform('aix'), /--glyph-metrics/);
});

test('显式参数优先于环境变量，环境变量优先于参考端平台', () => {
  assert.equal(resolveGlyphMetrics({ explicit: 'exact', env: 'freetype', referencePlatform: 'linux' }), 'exact');
  assert.equal(resolveGlyphMetrics({ explicit: 'directwrite', env: 'freetype', referencePlatform: 'linux' }), 'directwrite');
  assert.equal(resolveGlyphMetrics({ env: 'directwrite', referencePlatform: 'linux' }), 'directwrite');
  assert.equal(resolveGlyphMetrics({ env: '', referencePlatform: 'win32' }), 'directwrite');
  assert.equal(resolveGlyphMetrics({ referencePlatform: 'linux' }), 'freetype');
});

test('参考端平台未知且没有显式取值时报错，不按运行平台推断', () => {
  assert.throws(() => resolveGlyphMetrics({}), /--glyph-metrics/);
  assert.throws(() => resolveGlyphMetrics({ explicit: 'coretext' }), /--glyph-metrics 只接受/);
  assert.throws(() => resolveGlyphMetrics({ env: 'coretext', referencePlatform: 'linux' }), /FL_GLYPH_METRICS 只接受/);
});
