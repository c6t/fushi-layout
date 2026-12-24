// 离线核验同一份 Linux Chrome 参考下的格子，保留现有 ratchet，不执行更新。
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {linuxScope} from './verify_paragraph_linux.mjs';

const read = path => JSON.parse(readFileSync(path, 'utf8'));
const official = read(new URL('../conformance/ratchet.json',import.meta.url)).cells;
const table = new URL('../docs/paragraph-linux-cells.csv',import.meta.url);

export function parseCells(csv) {
  const [header,...lines] = csv.trimEnd().split(/\r?\n/);
  assert.equal(header,'格子,曾列入111,组合数,登记通过数,主线Exact,全段断行Exact,叠加分片Exact,主线与断行FreeType,主线与断行DirectWrite');
  const columns = Array.from({length:5},() => new Map());
  let history = 0;
  for (const line of lines) {
    const [name,reported,total,baseline,...scores] = line.split(',');
    assert.ok(Object.hasOwn(official,name),name);
    assert.ok(!columns[0].has(name),name + ' 重复');
    assert.match(reported,/^[01]$/,name);
    history += Number(reported);
    assert.equal(total,String(official[name].total),name);
    assert.equal(baseline,String(official[name].pass),name);
    assert.equal(scores.length,columns.length,name);
    for (const [i,score] of scores.entries()) {
      assert.match(score,/^(?:0|[1-9]\d*)$/,name);
      assert.ok(Number(score)<=Number(total),name);
      columns[i].set(name,{pass:Number(score),total:Number(total)});
    }
  }
  assert.equal(history,29,'原工单格子数');
  assert.equal(columns[0].size,Object.keys(official).length,'格子不齐');
  return columns.map(column => Object.fromEntries(column));
}

function checkRun(dir, metric, expected) {
  const report = read(join(dir,'engine-checks.json'));
  assert.equal(report.complete,true,dir);
  assert.deepEqual(report.failures,[],dir);
  assert.equal(report.scope.glyphMetrics,metric,dir);
  assert.equal(report.scope.geometryOnly,metric!=='exact',dir);
  if (metric==='exact') linuxScope(report);
  const batch = read(join(dir,'engine-batch-report.json'));
  assert.deepEqual(batch.case_errors,[],dir);
  assert.deepEqual(batch.ratchet.cells,expected,dir);
  assert.deepEqual(read(join(dir,'engine-results.json')).cells,expected,dir);
  return report;
}

function geometry(report) {
  const map = new Map();
  for (const row of report.results.filter(r => r.level==='L1')) {
    const id = [row.group,row.id,row.variant].join('@');
    assert.ok(!map.has(id),id + ' 重复');
    assert.equal(typeof row.pass,'boolean',id);
    map.set(id,row.pass);
  }
  return map;
}

export function sameArchivedResults(a,b,exact) {
  assert.deepEqual(a.scope,b.scope);
  assert.deepEqual(a.scope,{...exact.scope,painter:null,geometryOnly:true,glyphMetrics:a.scope.glyphMetrics});
  const before = geometry(a);
  assert.deepEqual(new Set(before.keys()),new Set(geometry(exact).keys()),'对照组合不同');
  assert.deepEqual(before,geometry(b),'归档度量的逐项结果不同');
  return [...before.values()].filter(Boolean).length;
}

export function verifyCells(paths) {
  assert.equal(paths.length,7,'需要三份 Exact 转储和两对归档转储');
  const columns = parseCells(readFileSync(table,'utf8'));
  const exact = paths.slice(0,3).map((dir,i) => checkRun(dir,'exact',columns[i]));
  for (const report of exact) assert.deepEqual(report.scope,exact[0].scope);
  const passed = {};
  for (const [i,metric] of ['freetype','directwrite'].entries()) {
    const before = checkRun(paths[3+2*i],metric,columns[3+i]);
    const after = checkRun(paths[4+2*i],metric,columns[3+i]);
    passed[metric] = sameArchivedResults(before,after,exact[0]);
  }
  return {格子数:Object.keys(official).length,归档L1通过数:passed};
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  console.log(verifyCells(process.argv.slice(2)));
}
