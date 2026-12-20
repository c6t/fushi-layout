// 出版排版验收。历史浏览器几何和截图差异单独报告，所有输入和自绘结果须完整。
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {loadCases} from '../conformance/corpus/wpt/wpt_manifest.mjs';

export function verifyRun(status, report, checks, baseline, actual, cases) {
  assert.ok(status === 0 || status === 1, '关键清单检查工具失败');
  assert.equal(report.ok, status === 0);
  assert.deepEqual(report.fatal_errors, []);
  assert.deepEqual(report.missing, []);
  assert.ok(report.blocking_total > 0);
  assert.equal(report.blocking_passed + report.regressions.length, report.blocking_total);
  assert.equal(report.ok, report.regressions.length === 0);
  for (const row of report.regressions) {
    assert.equal(row.level, 'L2', '关键自绘回归 ' + JSON.stringify(row));
  }
  assert.equal(checks.complete, true);
  assert.deepEqual(checks.failures, []);
  assert.equal(checks.scope.glyphMetrics, 'exact');
  assert.equal(checks.scope.matrix, 'core');
  const variants = new Set(checks.scope.variants);
  assert.ok(variants.size > 0 && cases.length > 0);
  const expected = new Set(cases.flatMap(c => [...variants].map(v => c.id + '@' + v)));
  for (const row of checks.results.filter(r => r.level === 'L3')) {
    assert.ok(expected.delete(row.id + '@' + row.variant), '重复或未知自绘用例 ' + row.id);
    assert.ok(Number.isSafeInteger(row.failedPixels) && row.failedPixels >= 0);
    assert.equal(row.pass, row.failedPixels === 0);
  }
  assert.equal(expected.size, 0, '漏跑自绘用例 ' + [...expected].join(', '));
  for (const [key, cell] of Object.entries(baseline.cells)) {
    assert.ok(actual.cells[key]?.total >= cell.total, '缺少对照样本 ' + key);
  }
  for (const cell of Object.values(actual.cells)) {
    assert.ok(Number.isSafeInteger(cell.pass) && Number.isSafeInteger(cell.total) && cell.pass >= 0 && cell.pass <= cell.total);
  }
  return report.regressions.length;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const read = file => JSON.parse(readFileSync('conformance/' + file, 'utf8'));
  const count = verifyRun(Number(process.argv[2]), read('out/engine-critical.json'),
    read('out/engine-checks.json'), read('ratchet.json'), read('out/engine-results.json'), loadCases());
  console.log('关键自绘检查通过，历史 Chrome L2 差异 ' + count + ' 项，详见 engine-critical.json');
}
