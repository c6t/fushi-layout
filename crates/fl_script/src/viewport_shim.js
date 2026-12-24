// 只在 live_viewport 主框架安装。页面可以改写公开方法，宿主调度只用捕获的入口。
defineAccessor(global, 'devicePixelRatio', () => native.pixelRatio(), undefined);
const viewportWeakRef = global.WeakRef;
const viewportDeref = uncurry(viewportWeakRef.prototype.deref);
const viewportAdd = EventTarget.prototype.addEventListener;
const viewportRemove = EventTarget.prototype.removeEventListener;
const viewportState = new NativeWeakMap();
let viewportQueries = list();
let sweepAt = 256;

// 不因登记顺序持有已失效的查询或查询字符串。大量存活查询按倍增间隔清理。
function sweepQueries() {
  const live = list();
  for (let i = 0; i < viewportQueries.length; i++) {
    if (viewportDeref(viewportQueries[i])) listPush(live, viewportQueries[i]);
  }
  viewportQueries = live;
  sweepAt = mathMax(256, live.length * 2);
}

class MediaQueryListEvent extends Event {
  constructor(type, init = {}) {
    super(type, init);
    objectDefineProperty(this, 'media', { __proto__: null, value: str(init.media ?? ''), enumerable: true });
    objectDefineProperty(this, 'matches', { __proto__: null, value: NativeBoolean(init.matches), enumerable: true });
  }
}
defineGlobal('MediaQueryListEvent', MediaQueryListEvent);

function observeQuery(target, source, media) {
  let handler = null;
  const run = event => reflectApply(handler, target, [event]);
  defineAccessor(target, 'onchange', () => handler, value => {
    const fn = typeof value === 'function' ? value : null;
    if (!handler && fn) reflectApply(viewportAdd, target, ['change', run]);
    if (handler && !fn) reflectApply(viewportRemove, target, ['change', run]);
    handler = fn;
  });
  if (viewportQueries.length >= sweepAt) sweepQueries();
  weakMapSet(viewportState, target, { __proto__: null, media, source, matches: native.matchMedia(source) });
  listPush(viewportQueries, new viewportWeakRef(target));
}

function fireViewport(resized) {
  if (resized) reflectApply(originalDispatch, windowEvents, [new UIEvent('resize', { __proto__: null, view: global })]);
  // 先记下这一轮的所有变化。监听器里创建的查询从新视口开始，不在本轮递归触发。
  const live = list(), changed = list();
  for (let i = 0; i < viewportQueries.length; i++) {
    const target = viewportDeref(viewportQueries[i]);
    if (!target) continue;
    listPush(live, viewportQueries[i]);
    const row = weakMapGet(viewportState, target);
    const matches = native.matchMedia(row.source);
    if (row.matches === matches) continue;
    row.matches = matches;
    listPush(changed, { __proto__: null, target, media: row.media, matches });
  }
  viewportQueries = live;
  sweepAt = mathMax(256, live.length * 2);
  for (let i = 0; i < changed.length; i++) {
    const row = changed[i];
    reflectApply(originalDispatch, row.target, [new MediaQueryListEvent('change', row)]);
  }
}
