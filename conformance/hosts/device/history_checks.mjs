// 用两个完整送达的不同画面起步，再让宿主各自的实际操作序列连续三次命中。
import assert from 'node:assert/strict';

export function exerciseHistory(rows, verify) {
  const latestWarm = rows.findLastIndex(row => row.stage === 'warm');
  assert.ok(latestWarm > 0);
  const mark = (i, revision) => Object.assign(rows[latestWarm + i].phases, {
    viewDocument:7, viewRevision:revision,
  });
  mark(0, 0);
  mark(1, 1);
  for (const i of [2, 3, 4]) {
    Object.assign(mark(i, i), {
      bytes:0, sourceView:i-2, offeredDocument:7, offeredLatest:i-1, offeredEarlier:i-2,
    });
  }
  verify(rows);
  const reject = (i, change) => {
    const bad = structuredClone(rows);
    Object.assign(bad[latestWarm + i].phases, change);
    assert.throws(() => verify(bad));
  };
  for (const change of [
    { viewDocument:8 }, { viewDocument:undefined }, { viewRevision:4 }, { sourceView:undefined },
    { offeredLatest:2 }, { offeredDocument:8 }, { offeredEarlier:undefined },
    { sourceView:2 }, { sourceView:-1 }, { sourceView:1 }, { sourceView:1.25 }, { bytes:100 },
  ]) reject(2, change);
  reject(0, { viewRevision:17 });
  reject(0, { bytes:0, sourceView:0, offeredDocument:7, offeredLatest:0 });
  reject(1, { viewDocument:8 });
  reject(1, { viewRevision:3 });
  reject(1, { viewDocument:undefined, viewRevision:undefined });
  reject(1, { offeredLatest:0 });
  reject(4, { sourceView:0, offeredEarlier:0 });
  reject(-1, { viewDocument:7, viewRevision:0 });
  const scroll = rows.findIndex(row => row.stage === 'scroll');
  reject(scroll - latestWarm, { viewDocument:7, viewRevision:31 });
}
