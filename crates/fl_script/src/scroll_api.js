// CSSOM View §4、§6、§13。完整几何会话使用同一套调用和事件队列。
// 按 (目标, 类型) 分别去重。取走本帧快照后产生的事件归到下一帧。
let scrollWritten = false;
let pendingScrollTargets = list();
let scrollFrameTimer = 0;
const shimSetTimeout = global.setTimeout;
const shimClearTimeout = global.clearTimeout;
function queueScrollEvent(target, type, done) {
  let next = 0;
  while (next < pendingScrollTargets.length) {
    const row = pendingScrollTargets[next++];
    if (row.target === target && row.type === type) {
      if (done) listPush(row.waiters, done);
      return;
    }
  }
  const waiters = list();
  if (done) listPush(waiters, done);
  listPush(pendingScrollTargets, { __proto__: null, target, type, waiters });
  if (scrollFrameTimer === 0) {
    scrollFrameTimer = reflectApply(shimSetTimeout, global, [function scrollFrame() {
      scrollFrameTimer = 0;
      runScrollSteps();
    }, 16]);
  }
}
// CSS Scroll Anchoring 1 §2.2。在微任务之后及帧队列取快照前完成本轮补偿。
// 使用私有入口，避免用户覆写 activeElement、事件方法或原型后改变宿主的目标。
function syncAnchors() {
  const epoch = currentEpoch();
  const handles = jsonParse(native.anchorEvents(epoch, animationState(epoch)));
  let index = 0;
  while (index < handles.length) {
    const handle = handles[index++];
    const target = handle === null ? documentNode : wrapNode(handle);
    queueScrollEvent(target, 'scroll');
    queueScrollEvent(target, 'scrollend');
  }
}
function runScrollSteps() {
  syncAnchors();
  if (scrollFrameTimer !== 0) {
    reflectApply(shimClearTimeout, global, [scrollFrameTimer]);
    scrollFrameTimer = 0;
  }
  if (pendingScrollTargets.length === 0) return;
  // 队列是无原型数组。交换整批记录，禁止重入事件和页面自定义迭代器修改当前快照。
  const targets = pendingScrollTargets;
  pendingScrollTargets = list();
  let next = 0;
  while (next < targets.length) {
    const { target, type, waiters } = targets[next++];
    const ev = new Event(type, { bubbles: target === documentNode });
    try {
      reflectApply(originalDispatch, target, [ev]);
    } catch (err) {
      reportError(err);
    }
    let pending = 0;
    while (pending < waiters.length) waiters[pending++](false);
  }
}


function writeScroll(target, handle, left, top, animated) {
  if (target === documentNode) native.setViewportScroll(left, top);
  else if (animated) {
    if (!native.setScrollOffset(handle, left, top, true)) return false;
  } else native.setScrollOffset(handle, left, top);
  scrollWritten = true;
  queueScrollEvent(target, 'scroll');
  return true;
}

function performScroll(target, row, behavior, done) {
  stopReveal(target);
  if (row.from[0] === row.to[0] && row.from[1] === row.to[1]) return done(false);
  if (behavior === 'smooth' || (behavior === 'auto' && row.smooth)) {
    animateReveal(row, target, done);
    return;
  }
  writeScroll(target, row.handle, row.to[0], row.to[1], false);
  queueScrollEvent(target, 'scrollend');
  done(false);
}

function scrollPoint(el, left, top, by, behavior, done) {
  const view = el === documentNode || isViewportScroller(el);
  const epoch = currentEpoch();
  const animations = animationState(epoch);
  const info = jsonParse(view ? native.viewportScrollJson(epoch, animations, true) :
    native.layoutGeometryJson(thisId(el), epoch, animations, true));
  if (info === null) return done(true);
  scrollFromInfo(el, view, info, { __proto__: null, left, top, by, behavior }, done);
}

// 只在宿主入口使用上一帧已发布的范围。滚动处理器中的 CSSOM 读取仍按新纪元求值。
function hostScrollTo(left, top, x, y, ...bounds) {
  const info = {
    __proto__: null, scroll: [x, y], range: [[bounds[0], bounds[1]], [bounds[2], bounds[3]]],
    smooth: !!bounds[4],
  };
  scrollFromInfo(documentNode, true, info,
    { __proto__: null, left, top, by: false, behavior: 'auto' }, () => {});
}
function scrollFromInfo(el, view, info, {left, top, by, behavior}, done) {
  const from = view ? info.scroll : info.scroll_offset;
  const position = (axis, v) => {
    if (v === undefined) return from[axis];
    const next = mathRound(by ? from[axis] + v : v);
    return view ? clampToRange(info.range[axis], next) : clampScroll(info, axis, next);
  };
  performScroll(view ? documentNode : el, {
    __proto__: null, handle: view ? null : thisId(el), smooth: info.smooth,
    from, to: [position(0, left), position(1, top)],
  }, behavior, done);
}
function setScroll(el, axis, value) {
  const next = finiteOr0(value);
  scrollPoint(el, axis === 0 ? next : undefined, axis === 1 ? next : undefined,
    false, 'auto', () => {});
}

function setViewportScroll(x, y) {
  scrollPoint(documentNode, x === undefined ? undefined : finiteOr0(x),
    y === undefined ? undefined : finiteOr0(y), false, 'auto', () => {});
}

function scrollBehavior(value) {
  if (value === undefined) return 'auto';
  if (typeof value !== 'symbol') {
    const name = str(value);
    if (name === 'auto' || name === 'instant' || name === 'smooth') return name;
  }
  throw new NativeTypeError('Invalid scroll behavior');
}

function scrollCommand(el, x, y, count, by) {
  return new NativePromise(resolve => {
    let left, top, behavior = 'auto';
    if (count >= 2) {
      left = finiteOr0(x);
      top = finiteOr0(y);
    } else if (count && x !== undefined && x !== null) {
      if (typeof x !== 'object' && typeof x !== 'function') {
        throw new NativeTypeError('Invalid scroll options');
      }
      // Web IDL 字典按声明层次和字典序各读取一次，取值器可以修改页面或抛出异常。
      behavior = scrollBehavior(x.behavior);
      const l = x.left;
      if (l !== undefined) left = finiteOr0(l);
      const t = x.top;
      if (t !== undefined) top = finiteOr0(t);
    }
    scrollPoint(el, left, top, by, behavior, interrupted =>
      resolve({ __proto__: null, interrupted }));
  });
}
function elementScrollTo(x, y) {
  return scrollCommand(this, x, y, arguments.length, false);
}
defineMethod(elementProto, 'scrollTo', elementScrollTo);
defineMethod(elementProto, 'scroll', elementScrollTo);
defineMethod(elementProto, 'scrollBy', function scrollBy(x, y) {
  return scrollCommand(this, x, y, arguments.length, true);
});
defineMethod(elementProto, 'scrollIntoView', function scrollIntoView() {
  thisId(this);
  return revealElement(this, arguments[0]);
});

function windowScrollTo(x, y) {
  return scrollCommand(documentNode, x, y, arguments.length, false);
}
defineGlobal('scrollTo', windowScrollTo);
defineGlobal('scroll', function scroll(x, y) {
  return reflectApply(windowScrollTo, this, arguments);
});
defineGlobal('scrollBy', function scrollBy(x, y) {
  return scrollCommand(documentNode, x, y, arguments.length, true);
});
