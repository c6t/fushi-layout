import assert from 'node:assert/strict';
import test from 'node:test';
import {archiveRows, losses, verifyBoxes} from './verify_paragraph_boxes.mjs';

function paragraph(height, y) {
  const rect = {x:0,y:0,width:80,height};
  const cluster = top => ({rects:[{x:0,y:top,width:16,height:16}]});
  return {path:'', tag:'p', rect, texts:[{clusters:[cluster(0),cluster(y)]}]};
}

// 以单个全角字标定 em，两个生成的引号没有 DOM 字簇。
function quoteRun(left, right) {
  const rect = (x, width) => ({x,y:20,width,height:22});
  const parts = [rect(10,left),rect(10+left,16),rect(26+left,right)];
  return {path:'',tag:'q',rect:rect(10,left+16+right),fragments:parts,
    texts:[{node_index:0,clusters:[{offset:0,text:'詞',rects:[{...parts[1]}]}]}]};
}

test('简繁引号换形后，原字与两侧生成片段完整且相邻', () => {
  const a = quoteRun(7,7);
  const b = quoteRun(8,16);
  const check = current => verifyBoxes(a,current,'引号核验','自动引号');
  assert.equal(check(b),1);
  assert.throws(() => verifyBoxes(a,b,'普通','标准'),/普通/);
  assert.throws(() => verifyBoxes({...a,tag:'b'},{...b,tag:'b'},'误用','自动引号'),/误用/);
  assert.throws(() => check(quoteRun(16,8)),/引号核验/);
  assert.throws(() => check(quoteRun(8,15)),/引号核验/);
  for (const edit of [
    q => q.fragments.pop(),
    q => q.rect.width++,
    q => q.fragments[2].x--,
    q => q.fragments[0].height++,
    q => q.texts[0].clusters[0].rects[0].x--,
  ]) {
    const bad = structuredClone(b);
    edit(bad);
    assert.throws(() => check(bad), /引号核验/);
  }
});

test('行数增加时块高须按末行位移增长', () => {
  const a = paragraph(20,0);
  assert.equal(verifyBoxes(a,paragraph(40,20),'多行'),1);
  assert.throws(() => verifyBoxes(a,paragraph(41,20),'多行'), /多行/);
});

test('容器移动须带动内部文字', () => {
  const a = paragraph(20,0);
  const b = structuredClone(a);
  b.rect.y++;
  assert.throws(() => verifyBoxes(a,b,'平移'), /平移/);
  for (const c of b.texts[0].clusters) c.rects[0].y++;
  assert.equal(verifyBoxes(a,b,'平移'),1);
});

test('即使文字未变也拒绝节点路径变化', () => {
  const a = paragraph(20,0);
  const b = structuredClone(a);
  b.children = [{...a,path:'0'}];
  assert.throws(() => verifyBoxes(a,b,'结构'), /结构/);
});

test('即使盒不变也拒绝丢字、换序、原文偏移变化和坏坐标', () => {
  const a = paragraph(20, 0);
  a.texts[0].clusters.forEach((c,i) => Object.assign(c, {offset:i,text:'甲乙'[i]}));
  for (const change of [
    cs => cs.pop(), cs => cs.reverse(), cs => cs[0].offset++,
    cs => cs[0].rects[0].x = NaN, cs => cs[0].rects[0].width = -1,
  ]) {
    const b = structuredClone(a);
    change(b.texts[0].clusters);
    assert.throws(() => verifyBoxes(a,b,'字簇核验'), /字簇核验/);
  }
});

test('注音伸出占位框后两轨仍须覆盖相同边界', () => {
  const ruby = inset => {
    const n = paragraph(16, 0);
    n.tag = 'ruby';
    n.rect.x = inset;
    n.rect.width = 32 - 2 * inset;
    n.texts[0].clusters[1].rects[0].x = 16;
    n.children = [{tag:'rt', path:'0',rect:{x:0,y:-8,width:32,height:8}}];
    return n;
  };
  const a = ruby(2);
  const b = ruby(4);
  assert.equal(verifyBoxes(a,b,'对称','注音探出'),1);
  b.children[0].rect.width -= 1/64;
  assert.throws(() => verifyBoxes(a,b,'错位','注音探出'), /错位/);
});

test('对照少跑、条件变化或同键重复不能被相同总数掩盖', () => {
  const sample = (id,pass) => ({level:'L1',id,variant:'test',pass});
  const report = (...results) => ({complete:true, failures:[], scope:{glyphMetrics:'exact'}, results});
  const a = report(sample('文',true),sample('词',false));
  const b = report(sample('词',true),sample('文',false));
  assert.deepEqual(losses(a,b), new Set(['文@test']));
  assert.throws(() => losses(a,{...b,complete:false}));
  assert.throws(() => losses(a,{...b,failures:['字体缺失']}));
  assert.throws(() => losses(a,{...b,scope:{glyphMetrics:'freetype'}}));
  assert.throws(() => losses(a,report(sample('文',true),sample('文',false))));
  assert.throws(() => losses(a,report(sample('字',true),sample('词',false))));
});

test('归档按用例和矩阵组合核对，缺行与重复均报错', () => {
  const head = '归档文字对照差异 2 组\r\n';
  const row = variant => '测例.html ' + variant + '：1 处不一致，首处 BoxRect\r\n';
  assert.deepEqual(archiveRows(head + row('A') + row('B')),new Set(['测例.html@A','测例.html@B']));
  assert.throws(() => archiveRows(head + row('A')));
  assert.throws(() => archiveRows(head + row('A') + row('A')));
  assert.throws(() => archiveRows('未执行'));
});
