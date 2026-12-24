import assert from 'node:assert/strict';
import {mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import test from 'node:test';
import {checkHyphens, hyphenDigest, linuxScope, parseTable} from './verify_paragraph_linux.mjs';

const csv = readFileSync(new URL('../docs/paragraph-review-linux.csv',import.meta.url),'utf8');

test('Linux 归因覆盖新增与消除两个方向，逐列保留断行和叠加分片两组数据', () => {
  const rows = [...parseTable(csv).values()];
  const lost = rows.filter(r => r[2] === '新增');
  assert.equal(rows.length,241);
  assert.equal(lost.length,238);
  assert.equal(lost.filter(r => r[4] === '美学选择').length,215);
  assert.equal(lost.filter(r => r[4] === '排版规范').length,23);
  const controls = lost[0].slice(9).map((_,i) => lost.reduce((n,r) => n + Number(r[i+9]),0));
  assert.deepEqual(controls,[211,233,10,185,51,208,230,10,182,51]);
  for (const [column,changed,total] of [[7,82,316],[8,85,334]]) {
    assert.equal(lost.filter(r => Number(r[column]) > 0).length,changed);
    assert.equal(lost.reduce((n,r) => n + Number(r[column]),0),total);
  }
});

test('拒绝重复、路径越界、非法组合、缺失依据与损坏的二值列', () => {
  const [header,first] = csv.split('\n');
  assert.throws(() => parseTable(csv.replace('断行FreeType','断行DirectWrite')));
  assert.throws(() => parseTable([header,first,first].join('\n')), /重复/);
  for (const [idx,value] of [[0,'../逃逸.html'],[1,'未知'],[2,'跳过'],[3,'免验'],[4,'未定'],[6,''],[7,'-1'],[13,'X']]) {
    const fields = first.split(',');
    fields[idx] = value;
    assert.throws(() => parseTable(header + '\n' + fields.join(',')));
  }
});

test('环境和各组总数独立于两个报告之间的键比较', () => {
  const variants = [...new Set([...parseTable(csv).values()].map(r => r[1]))];
  const pointers = Object.fromEntries(variants.map(id => [id,'none']));
  const scope = {painter:'tiny-skia', matrix:'core', geometryOnly:false, variants, pointers};
  const totals = {smoke:36,features:146,dict:70,interaction:28,regression:297,wpt:33};
  const results = [];
  for (const [group,total] of Object.entries(totals)) {
    for (const v of variants) {
      const variant = group==='interaction'?v+'-step1':v;
      for (const level of group==='wpt'?['L3']:['L1','L2']) {
        for (let i=0;i<total;i++) results.push({level,group,variant,id:'用例'+i,pass:true,failedPixels:0});
      }
    }
  }
  linuxScope({scope,results});
  const invalid = data => assert.throws(() => linuxScope({scope,results:data}));
  invalid(results.filter(row => !(row.group==='smoke' && row.id==='用例1')));
  invalid(results.slice(0,-1));
  invalid([results[1],...results.slice(1)]);
  invalid(results.map(row => row.level==='L2'?{...row,failedPixels:1}:row));
  invalid(results.map(row => row.level==='L2'?{...row,id:row.id+'a'}:row));
  pointers[variants[0]] = 'fine_hover';
  invalid(results);
});

test('Linux 断字输入核对数量、名称和内容，忽略无关元数据', t => {
  const dir = mkdtempSync(join(tmpdir(),'fl-linux-hyphens-'));
  t.after(() => rmSync(dir,{recursive:true,force:true}));
  assert.throws(() => checkHyphens(dir),/数量/);
  for (let i=0; i<52; ++i) writeFileSync(join(dir,i+'.hyb'),String(i));
  assert.throws(() => checkHyphens(dir),/文件名或内容/);
  const before = hyphenDigest(dir);
  writeFileSync(join(dir,'manifest.json'),'{}');
  assert.deepEqual(hyphenDigest(dir),before);
  const first = join(dir,'0.hyb');
  const other = join(dir,'other.hyb');
  renameSync(first,other);
  assert.notEqual(hyphenDigest(dir).digest,before.digest);
  renameSync(other,first);
  writeFileSync(first,'1');
  assert.notEqual(hyphenDigest(dir).digest,before.digest);
});
