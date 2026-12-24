import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {parseCells,sameArchivedResults} from './verify_linux_cells.mjs';

const csv = readFileSync(new URL('../docs/paragraph-linux-cells.csv',import.meta.url),'utf8');

test('总数、历史工单、平台列和每个格子都须完整', () => {
  const columns = parseCells(csv);
  assert.equal(columns.length,5);
  const [header,first,...others] = csv.trimEnd().split('\n');
  assert.throws(() => parseCells([header,...others].join('\n')));
  assert.throws(() => parseCells(csv+first),/重复/);
  for (const [i,value] of [[0,'不存在'],[1,'2'],[2,'0'],[3,'-1'],[4,'1.5'],[6,'10000'],[8,'']]) {
    const fields = first.split(',');
    fields[i] = value;
    assert.throws(() => parseCells([header,fields.join(','),...others].join('\n')));
  }
});

test('归档通过数不变仍能发现交换结果、换矩阵或两边同时漏测', () => {
  const scope = {matrix:'core',painter:'tiny-skia',glyphMetrics:'exact',geometryOnly:false};
  const pair = ['甲','乙'].map((id,i) => ({level:'L1',group:'features',variant:'一',id,pass:i===0}));
  const exact = {scope,results:pair};
  const a = {scope:{...scope,painter:null,geometryOnly:true,glyphMetrics:'freetype'},results:pair};
  assert.equal(sameArchivedResults(a,{...a,results:pair.toReversed()},exact),1);
  assert.throws(() => sameArchivedResults(a,{...a,results:pair.map(r=>({...r,pass:!r.pass}))},exact));
  assert.throws(() => sameArchivedResults(a,{...a,scope:{...a.scope,matrix:'pairwise'}},exact));
  for (const results of [[pair[0]],[pair[0],pair[0]],[pair[0],{...pair[1],pass:1}]]) {
    const changed = {...a,results};
    assert.throws(() => sameArchivedResults(changed,changed,exact));
  }
});
