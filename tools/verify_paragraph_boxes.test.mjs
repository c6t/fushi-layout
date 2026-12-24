import assert from 'node:assert/strict';
import test from 'node:test';
import {archiveRows, losses, verifyBoxes} from './verify_paragraph_boxes.mjs';

function paragraph(height, y) {
  const rect = {x:0,y:0,width:80,height};
  const cluster = top => ({rects:[{x:0,y:top,width:16,height:16}]});
  return {path:'', tag:'p', rect, texts:[{clusters:[cluster(0),cluster(y)]}]};
}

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

// 外层每行两边各 3。内层终端有宽 5 的装饰，后文移到下一行后由它决定首行末端。
function nestedSpan(wrap) {
  const rect = (x,y,width) => ({x,y,width,height:16});
  const cluster = (x,y,offset) => ({text:'甲',offset,rects:[rect(x,y,10)]});
  const inner = rect(13,0,15);
  return {
    path:'', tag:'span',
    rect:{x:0,y:0,width:wrap?31:41,height:wrap?36:16},
    fragments:wrap?[rect(0,0,31),rect(0,20,16)]:[rect(0,0,41)],
    texts:[{clusters:[cluster(3,0,0),wrap?cluster(3,20,1):cluster(28,0,1)]}],
    children:[{path:'0',tag:'span',rect:inner,fragments:[{...inner}],texts:[{clusters:[cluster(13,0,0)]}]}],
  };
}

test('内层行内装饰随断行成为外层的内容边', () => {
  assert.equal(verifyBoxes(nestedSpan(false),nestedSpan(true),'内边'),1);
  assert.equal(verifyBoxes(nestedSpan(true),nestedSpan(false),'内边'),1);
});

test('漏算、重复计算、篡改嵌套盒片段或缺片段都应报错', () => {
  for (const change of [
    n => { n.rect.width -= 5; n.fragments[0].width -= 5; },
    n => { n.rect.width += 5; n.fragments[0].width += 5; },
    n => { n.fragments[0].width++; },
    n => { n.children[0].fragments[0].width--; },
    n => { n.children[0].fragments.length = 0; },
    n => { n.fragments[1].x = NaN; },
  ]) {
    const after = nestedSpan(true);
    change(after);
    assert.throws(() => verifyBoxes(nestedSpan(false),after,'内边'), /内边/);
  }
});

test('片段列表保留零宽边，外包矩形取非空并集或首个空片段', () => {
  const empty = {x:5,y:6,width:0,height:16};
  const full = {x:11,y:22,width:16,height:16};
  const span = {tag:'span',path:'',rect:full,fragments:[empty,full]};
  assert.equal(verifyBoxes(span,span,'零宽'),0);
  assert.throws(() => verifyBoxes(span,{...span,rect:empty},'零宽'), /零宽/);
  const blank = {...span,rect:empty,fragments:[empty,{...empty,y:23}]};
  assert.equal(verifyBoxes(blank,blank,'全空'),0);
  assert.throws(() => verifyBoxes(blank,{...blank,rect:blank.fragments[1]},'全空'), /全空/);
});
