import {test} from 'node:test';
import assert from 'node:assert/strict';
import {verifyRun} from './verify_typography_run.mjs';

test('出版验收区分 Chrome 诊断、自绘回归、漏跑和工具错误', () => {
  const r = {ok:false, fatal_errors:[], missing:[], blocking_total:1, blocking_passed:0, regressions:[{level:'L2'}]};
  const c = {complete:true, failures:[], scope:{matrix:'core',glyphMetrics:'exact',variants:['v']},
    results:[{level:'L3',id:'a',variant:'v',pass:true,failedPixels:0}]};
  const base = {cells:{x:{total:1,pass:1}}};
  const check = (status=1, report=r, run=c, actual={cells:{x:{total:1,pass:0}}}) =>
    verifyRun(status, report, run, base, actual, [{id:'a'}]);
  assert.equal(check(), 1);
  assert.throws(() => check(2));
  assert.throws(() => check(1,{...r,regressions:[{level:'L3'}]}));
  assert.throws(() => check(1,{...r,missing:['a']}));
  assert.throws(() => check(1,r,{...c,results:[]}));
  assert.throws(() => check(1,r,{...c,failures:['a']}));
  assert.throws(() => check(1,r,c,{cells:{}}));
});
