import assert from 'node:assert/strict';
import test from 'node:test';
import {verifyBoxes} from './verify_paragraph_boxes.mjs';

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
