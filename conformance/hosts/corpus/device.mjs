// 与阅读器同一套真机采样。非分页内容的 turn 表示沿块轴整屏进退。
import { checkFrame, compareRuns, count, deviceSuite, execute, fail, viewHistory } from '../device/harness.mjs';

export const items = Object.freeze(['manga', 'tools', 'popup', 'lyrics', 'srs']);
const overlay = item => item === 'lyrics' || item === 'manga';
const interactive = item => item === 'popup' || item === 'srs';

export function schedule() {
  const steps = [['cold', 0, 0]];
  for (let i = 0; i < 30; i++) steps.push(['warm', i, 0]);
  for (let i = 0; i < 30; i++) steps.push(['action', i, (i + 1) % 2]);
  for (let i = 0; i < 30; i++) steps.push(['scroll', i, (i + 1) * 16]);
  for (let i = 0; i < 30; i++) steps.push(['turn', i, [1, 2, 1, 0][i % 4]]);
  return steps;
}

function checkTransport(row, record, preview) {
  const { item, stage, phases: p } = row;
  const action = stage === 'action';
  const reused = record(row, action && !overlay(item));
  // 展开和翻面时再查询一次正文，核实脚本提交了目标文本。歌词与漫画只需返回标记层。
  const requests = action && interactive(item) ? 2 : 1;
  if (p.requests !== requests + preview) fail('请求数或后台传输不符');
  if (action && overlay(item)) {
    if (p.bytes) fail('标记操作不应重传底图');
  } else if (!p.bytes && !reused && stage !== 'scroll' && stage !== 'turn') {
    fail('未收到对应的绘制帧');
  }
}

// 只按本轮已发生的位移预取。脚本核验的额外请求不能冒充预取。
function checkTarget(row, from) {
  const { mode, width, height, stage, phases:p, value } = row;
  const horizontal = mode === 'horizontal-tb';
  const extent = horizontal ? height : width;
  const at = stage === 'turn' ? extent * value : value;
  if ('previewX' in p || 'previewY' in p) {
    if (!['scroll', 'turn'].includes(stage) || !Number.isSafeInteger(p.previewX) ||
        !Number.isSafeInteger(p.previewY) || (horizontal ? p.previewX : p.previewY) !== 0) {
      fail('预取没有沿滚动轴移动');
    }
    const delta = at - from;
    const gap = (horizontal ? p.previewY : -p.previewX) - at;
    if (delta * gap <= 0 || Math.abs(gap) > extent / 2 || gap % delta !== 0) {
      fail('预取位置与实际位移不符');
    }
  }
  return ['scroll', 'turn'].includes(stage) ? at : 0;
}

// 一次最多在途一条补片。下一次前台传输必须先等它返回。
// 老记录不含预取字段，只接受零后台字节。
function scrollHistory(rows) {
  const enabled = 'previewResponses' in (rows[0]?.phases ?? {});
  let issued = 0, received = 0, bytes = 0, time = 0, from = 0;
  return (row, last) => {
    const p = row.phases;
    const sending = Number('previewX' in p || 'previewY' in p);
    if (!enabled) {
      if (sending || 'previewResponses' in p || 'previewTransportUs' in p ||
          p.backgroundBytes !== 0) fail('旧记录混入后台传输');
      return 0;
    }
    from = checkTarget(row, from);
    const { previewResponses:done, backgroundBytes:total, previewTransportUs:elapsed } = p;
    if (!count(done) || !count(elapsed) || done < issued || done > issued + sending) fail('预取回执与请求不符');
    const updates = done - received;
    if (updates === 0 ? total !== bytes || elapsed !== time :
        total - bytes < updates || elapsed - time < updates) fail('预取回执与字节或耗时不符');
    received = done;
    bytes = total;
    time = elapsed;
    issued += sending;
    if (last && received !== issued) fail('预取未结束');
    return sending;
  };
}

function frameState({ item, stage, value }) {
  if (stage === 'cold' || stage === 'warm' || (stage === 'turn' && !value)) return 'first';
  if (stage === 'action' && !overlay(item) && !value) return 'first';
  return stage + '-' + value;
}

export function checkRun(rows, job) {
  const steps = schedule();
  if (!items.includes(job.item) || rows.length !== steps.length) fail('内容类型或帧数不符');
  const seen = new Map();
  const record = viewHistory();
  const preview = scrollHistory(rows);
  let last;
  for (const [i, row] of rows.entries()) {
    checkFrame(row, job, steps[i], 60);
    if (row.item !== job.item || row.html !== rows[0].html) fail('内容与输入不符');
    if (row.backend === 'flutter') checkTransport(row, record, preview(row, i === rows.length - 1));
    const hash = row.check.rgba;
    if (['action','scroll','turn'].includes(row.stage) && hash === last) fail('操作后画面没有变化');
    const state = frameState(row);
    if (seen.has(state) && seen.get(state) !== hash) fail('同一状态像素不稳定');
    seen.set(state, hash);
    last = hash;
  }
}

export function comparePair(flutter, webkit, item) {
  const stages = ['cold', 'warm', 'action', 'scroll', 'turn'];
  const result = compareRuns(flutter, webkit, stages, checkRun, item);
  const logged = flutter.filter(run => 'previewResponses' in run[0].phases);
  if (!logged.length) return result;
  if (logged.length !== flutter.length) fail('同一报告混合了不同的预取记录格式');
  const stats = result.flutter;
  stats.previewTransportUs = logged.reduce((sum, rows) => sum + rows.at(-1).phases.previewTransportUs, 0);
  for (const stage of ['scroll', 'turn']) {
    const transfer = stats.metrics[stage].transfer;
    transfer.backgroundRequests = transfer.verificationRequests;
    transfer.verificationRequests = 0;
  }
  return result;
}

export const { main, report } = deviceSuite({ suite:'corpus', items, schedule, checkRun, comparePair });
if (import.meta.main) execute(main);
