// CSSOM View §6。按每个滚动口的实际范围移动，连续操作在本会话虚拟时钟上执行。
// 从私有入口写入，不调用页面可能覆盖的 scrollTo、父节点访问器和计时函数。
const activeReveals = new NativeWeakMap();
const allowedRevealValue = uncurry(NativeArray.prototype.includes);
function stopReveal(target) {
  const stop = weakMapGet(activeReveals, target);
  if (stop) stop();
}

function revealOptions(input) {
  let block = 'start', inline = 'nearest', behavior = 'auto', container = 'all';
  if (input !== null && (typeof input === 'object' || typeof input === 'function')) {
    const option = (name, fallback, valid) => {
      const value = input[name];
      if (value === undefined) return fallback;
      if (typeof value !== 'symbol') {
        const word = str(value);
        if (allowedRevealValue(valid, word)) return word;
      }
      throw new NativeTypeError('Invalid scrollIntoView option');
    };
    const align = ['start', 'end', 'nearest', 'center'];
    behavior = scrollBehavior(input.behavior);
    block = option('block', block, align);
    container = option('container', container, ['all', 'nearest']);
    inline = option('inline', inline, align);
  } else if (input !== undefined && input !== null && !input) {
    block = 'end';
  }
  return { __proto__: null, behavior, block, container, inline };
}

function animateReveal(row, target, done) {
  const start = native.now();
  let timer;
  const finish = interrupted => {
    if (row.handle !== null) native.setScrollOffset(row.handle, false);
    weakMapSet(activeReveals, target, null);
    if (interrupted) done(true);
    else queueScrollEvent(target, 'scrollend', done);
  };
  const stop = () => {
    reflectApply(shimClearTimeout, global, [timer]);
    finish(true);
  };
  const tick = () => {
    if (weakMapGet(activeReveals, target) !== stop) return;
    // 平滑滚动的时长和曲线由实现选择。使用连续的一阶导数并在末帧写入精确目标。
    const t = mathMin(1, mathMax(0, (native.now() - start) / 240));
    const fraction = t * t * (3 - 2 * t);
    const offset = i => t === 1 ? row.to[i] :
      row.from[i] + (row.to[i] - row.from[i]) * fraction;
    if (!writeScroll(target, row.handle, offset(0), offset(1), true)) finish(true);
    else if (t < 1) timer = reflectApply(shimSetTimeout, global, [tick, 16]);
    else finish(false);
  };
  if (row.handle !== null) native.setScrollOffset(row.handle, true);
  weakMapSet(activeReveals, target, stop);
  timer = reflectApply(shimSetTimeout, global, [tick, 16]);
}

function revealElement(element, input) {
  return new NativePromise(resolve => {
    const options = revealOptions(input);
    const epoch = currentEpoch();
    const plan = jsonParse(native.layoutGeometryJson(thisId(element), epoch, animationState(epoch),
      options.block, options.inline, options.container));
    let remaining = plan.length;
    let interrupted = false;
    const finish = () => resolve({ __proto__: null, interrupted });
    const done = stopped => {
      if (stopped) interrupted = true;
      if (--remaining === 0) finish();
    };
    if (!remaining) finish();
    // JSON 数组属于当前脚本上下文。按下标读取，不执行页面覆写的迭代器。
    let next = 0;
    while (next < plan.length) {
      const row = plan[next++];
      const target = row.handle === null ? documentNode : wrapNode(row.handle);
      performScroll(target, row, options.behavior, done);
    }
  });
}
