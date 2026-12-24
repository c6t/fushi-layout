// Web Animations 子集与 CSS 动画 / 过渡对象（由 fl_script 在 dom_shim.js 之后、任何词典脚本之前初始化）。
//
// 本文件求值结果是一个函数，由 Rust 以 (globalThis, native, hooks) 调用一次：
// - `native` 是 Rust 原生桥（只存在于本闭包内）；`hooks` 是 dom_shim.js 交出的内部构件（Event、
//   EventTarget、节点包装 / 句柄互转、虚拟时钟等），同样只在闭包内；
// - 返回宿主入口 { sync, rest, exportJson }，由 Rust 持有，不挂到任何全局对象上。
//
// 时间模型与参考端（conformance/reference/script_clock.mjs）一致：时间线是虚拟时钟 performance.now()，
// 动画建立即开始（没有 pending 阶段，ready 立即兑现）；动画事件（animationstart / animationend /
// animationcancel、transitionrun / transitionstart / transitionend / transitioncancel、Animation 的
// finish / cancel）不在定时器回调之间派发，而在结算的「静止」阶段（rest）统一派发——参考端也是在定时器
// 结算完之后才对有限动画调用 finish()。rest 先做一次样式变更事件，再把所有有限、未暂停（或暂停在中途）
// 的动画 finish()，最后按动画的合成顺序派发排队的事件。
//
// 与 dom_shim.js 同样的加固约定：运行时路径只用初始化时捕获的内建；内部数组用下标遍历、不走迭代器；
// 内部记录不带原型；动画的内部状态存在闭包里的 WeakMap，脚本拿不到也改不了。
function installAnimations(global, native, hooks) {
  'use strict';

  const Event = hooks.Event;
  const EventTarget = hooks.EventTarget;
  const ElementClass = hooks.Element;
  const DocumentClass = hooks.Document;
  const documentNode = hooks.documentNode;
  const wrapNode = hooks.wrapNode;
  const idOf = hooks.idOf;
  const perfNow = hooks.perfNow;
  const reportError = hooks.reportError;
  const originalDispatch = hooks.dispatch;
  const DOMException = hooks.DOMException;
  const camelToKebab = hooks.camelToKebab;

  const reflectApply = Reflect.apply;
  const jsonParse = JSON.parse;
  const jsonStringify = JSON.stringify;
  const objectDefineProperty = Object.defineProperty;
  const objectGetOwnPropertyDescriptor = Object.getOwnPropertyDescriptor;
  const objectKeys = Object.keys;
  const objectCreate = Object.create;
  const stringCharCodeAt = String.prototype.charCodeAt;
  const stringFromCharCode = String.fromCharCode;
  const isArray = Array.isArray;
  const arrayForEach = Array.prototype.forEach;
  const NativePromise = Promise;
  const promiseThen = Promise.prototype.then;
  const NativeWeakMap = WeakMap;
  const NativeMap = Map;
  const weakMapGet = WeakMap.prototype.get;
  const weakMapSet = WeakMap.prototype.set;
  const mapGet = Map.prototype.get;
  const mapSet = Map.prototype.set;
  const mapDelete = Map.prototype.delete;
  const mapForEach = Map.prototype.forEach;
  const mathFloor = Math.floor;
  const mathMax = Math.max;
  const mathMin = Math.min;
  const NumberFn = Number;
  const StringFn = String;
  const TypeErrorClass = TypeError;
  const INF = Infinity;
  const noop = function () {};

  const wget = (m, k) => reflectApply(weakMapGet, m, [k]);
  const wset = (m, k, v) => reflectApply(weakMapSet, m, [k, v]);
  const mget = (m, k) => reflectApply(mapGet, m, [k]);
  const mset = (m, k, v) => reflectApply(mapSet, m, [k, v]);
  const mdel = (m, k) => reflectApply(mapDelete, m, [k]);
  const meach = (m, fn) => reflectApply(mapForEach, m, [fn]);
  const push = (list, v) => {
    list[list.length] = v;
  };

  // ---------- 内部状态 ----------
  /** Animation → 内部记录。 */
  const records = new NativeWeakMap();
  /** KeyframeEffect → 内部记录。 */
  const effects = new NativeWeakMap();
  /** 按建立顺序排列的全部动画（含已取消、可被重新 play() 的）。 */
  let registry = [];
  let nextSeq = 1;
  /** 本轮出现过的动画（animationstart / transitionrun 事件与 animate() 调用），供 rest 判断页面是否有变化。 */
  let seen = 0;
  /** 节点句柄 → 该元素上按 animation-name 顺序排列的 CSSAnimation。 */
  const cssByHandle = new NativeMap();
  /** 节点句柄 → (属性 → CSSTransition)。 */
  const transitionsByHandle = new NativeMap();
  /** 待在 rest 阶段派发的事件：{ target, event, handler }。 */
  let pendingEvents = [];
  /** rest 开始时的 seen，flush 据此报告静止阶段里出现过的动画数。 */
  let restBase = 0;

  function rec(anim) {
    const r = wget(records, anim);
    if (r === undefined) throw new TypeErrorClass('Illegal invocation');
    return r;
  }

  function effectRec(effect) {
    const r = wget(effects, effect);
    if (r === undefined) throw new TypeErrorClass('Illegal invocation');
    return r;
  }

  function invalidState(message) {
    return new DOMException(message, 'InvalidStateError');
  }

  function deferred() {
    let resolve = noop;
    let reject = noop;
    const promise = new NativePromise((a, b) => {
      resolve = a;
      reject = b;
    });
    // 内部标记已处理：cancel() 拒绝 finished 时不报未处理的拒绝。
    reflectApply(promiseThen, promise, [undefined, noop]);
    return { __proto__: null, promise, resolve, reject, settled: false };
  }

  // ---------- 时间计算（Web Animations 1 §4，与 fl_engine 的 timing.rs 相同） ----------
  function timingDuration(t) {
    return t.duration === 'auto' ? 0 : t.duration;
  }

  function activeDuration(t) {
    const d = timingDuration(t);
    return d === 0 || t.iterations === 0 ? 0 : d * t.iterations;
  }

  function endTime(t) {
    return mathMax(t.delay + activeDuration(t) + t.endDelay, 0);
  }

  /** 计算时间（getComputedTiming 的 localTime / progress / currentIteration）。progress 为方向处理后的线性进度。 */
  function computeTiming(t, local, rate) {
    const out = { __proto__: null, phase: 'none', progress: null, currentIteration: null };
    if (local === null) return out;
    const active = activeDuration(t);
    const end = endTime(t);
    const beforeActive = mathMax(mathMin(t.delay, end), 0);
    const activeAfter = mathMax(mathMin(t.delay + active, end), 0);
    let phase;
    if (local < beforeActive || (rate < 0 && local === beforeActive)) phase = 'before';
    else if (local > activeAfter || (rate >= 0 && local === activeAfter)) phase = 'after';
    else phase = 'active';
    out.phase = phase;
    let activeTime = null;
    const fill = t.fill === 'auto' ? 'none' : t.fill;
    if (phase === 'before') {
      if (fill === 'backwards' || fill === 'both') activeTime = mathMax(local - t.delay, 0);
    } else if (phase === 'active') {
      activeTime = local - t.delay;
    } else if (fill === 'forwards' || fill === 'both') {
      activeTime = mathMax(mathMin(local - t.delay, active), 0);
    }
    if (activeTime === null) return out;
    const d = timingDuration(t);
    const overall = (d === 0 ? (phase === 'before' ? 0 : t.iterations) : activeTime / d) + t.iterationStart;
    let simple = overall === INF ? t.iterationStart % 1 : overall % 1;
    if (simple === 0 && phase !== 'before' && activeTime === active && t.iterations !== 0) simple = 1;
    let iteration;
    if (phase === 'after' && t.iterations === INF) iteration = INF;
    else if (simple === 1) iteration = mathFloor(overall) - 1;
    else iteration = mathFloor(overall);
    let forwards = true;
    if (t.direction === 'reverse') forwards = false;
    else if (t.direction === 'alternate' || t.direction === 'alternate-reverse') {
      const k = t.direction === 'alternate-reverse' ? iteration + 1 : iteration;
      forwards = k % 2 === 0;
    }
    out.progress = forwards ? simple : 1 - simple;
    out.currentIteration = iteration;
    return out;
  }

  // ---------- 选项与关键帧规范化 ----------
  const FILLS = { __proto__: null, none: 1, forwards: 1, backwards: 1, both: 1, auto: 1 };
  const DIRECTIONS = { __proto__: null, normal: 1, reverse: 1, alternate: 1, 'alternate-reverse': 1 };

  function defaultTiming() {
    return {
      __proto__: null,
      delay: 0,
      endDelay: 0,
      fill: 'auto',
      iterationStart: 0,
      iterations: 1,
      duration: 'auto',
      direction: 'normal',
      easing: 'linear',
    };
  }

  /** 按 EffectTiming 字典更新时间参数；非法值抛 TypeError（与浏览器一致）。 */
  function applyTiming(t, options) {
    if (options === undefined || options === null) return t;
    if (typeof options === 'number' || typeof options === 'string') {
      const d = NumberFn(options);
      if (!(d >= 0)) throw new TypeErrorClass('duration must be non-negative');
      t.duration = d;
      return t;
    }
    if (typeof options !== 'object') return t;
    const num = (v, name, min) => {
      const n = NumberFn(v);
      if (n !== n || (min !== undefined && n < min) || (name !== 'iterations' && !(n > -INF && n < INF))) {
        throw new TypeErrorClass(`Invalid ${name}`);
      }
      return n;
    };
    if (options.delay !== undefined) t.delay = num(options.delay, 'delay');
    if (options.endDelay !== undefined) t.endDelay = num(options.endDelay, 'endDelay');
    if (options.iterationStart !== undefined) t.iterationStart = num(options.iterationStart, 'iterationStart', 0);
    if (options.iterations !== undefined) t.iterations = num(options.iterations, 'iterations', 0);
    if (options.duration !== undefined) {
      if (options.duration === 'auto') t.duration = 'auto';
      else t.duration = num(options.duration, 'duration', 0);
    }
    if (options.fill !== undefined) {
      const f = StringFn(options.fill);
      if (FILLS[f] !== 1) throw new TypeErrorClass('Invalid fill');
      t.fill = f;
    }
    if (options.direction !== undefined) {
      const d = StringFn(options.direction);
      if (DIRECTIONS[d] !== 1) throw new TypeErrorClass('Invalid direction');
      t.direction = d;
    }
    if (options.easing !== undefined) t.easing = StringFn(options.easing);
    return t;
  }

  /** 属性名：camelCase → kebab-case；`cssFloat` → `float`、`cssOffset` → `offset`。 */
  function propertyName(key) {
    if (key === 'cssOffset') return 'offset';
    return camelToKebab(key);
  }

  /**
   * 关键帧参数规范化（Web Animations 1 §6.6.3）：数组形式或属性索引形式 → 带计算偏移的关键帧数组
   * [{ offset, computedOffset, easing, composite, props: [[属性, 值], …] }]。
   */
  function processKeyframes(input) {
    const frames = [];
    if (input === null || input === undefined) return frames;
    if (typeof input !== 'object') throw new TypeErrorClass('Keyframes must be an object');
    if (isArray(input)) {
      for (let i = 0; i < input.length; i++) {
        const kf = input[i];
        if (kf === null || typeof kf !== 'object') throw new TypeErrorClass('Keyframe must be an object');
        const frame = { __proto__: null, offset: null, easing: 'linear', composite: 'auto', props: [] };
        const keys = objectKeys(kf);
        for (let k = 0; k < keys.length; k++) {
          const key = keys[k];
          const value = kf[key];
          if (key === 'offset') {
            if (value !== null && value !== undefined) {
              const o = NumberFn(value);
              if (!(o >= 0 && o <= 1)) throw new TypeErrorClass('Offsets must be in [0, 1]');
              frame.offset = o;
            }
          } else if (key === 'easing') frame.easing = StringFn(value);
          else if (key === 'composite') frame.composite = StringFn(value);
          else push(frame.props, [propertyName(key), StringFn(value)]);
        }
        push(frames, frame);
      }
      let last = -INF;
      for (let i = 0; i < frames.length; i++) {
        const o = frames[i].offset;
        if (o !== null) {
          if (o < last) throw new TypeErrorClass('Offsets must be loosely sorted');
          last = o;
        }
      }
    } else {
      // 属性索引形式：每个属性的值列表各自等距分布，再按偏移合并。
      const keys = objectKeys(input);
      const easing = input.easing === undefined ? 'linear' : input.easing;
      for (let k = 0; k < keys.length; k++) {
        const key = keys[k];
        if (key === 'offset' || key === 'easing' || key === 'composite') continue;
        const raw = input[key];
        const values = isArray(raw) ? raw : [raw];
        const n = values.length;
        for (let i = 0; i < n; i++) {
          const offset = n === 1 ? 1 : i / (n - 1);
          let frame = null;
          for (let j = 0; j < frames.length; j++) {
            if (frames[j].offset === offset) frame = frames[j];
          }
          if (frame === null) {
            frame = { __proto__: null, offset, easing: 'linear', composite: 'auto', props: [] };
            let at = frames.length;
            while (at > 0 && frames[at - 1].offset > offset) at--;
            for (let j = frames.length; j > at; j--) frames[j] = frames[j - 1];
            frames[at] = frame;
          }
          push(frame.props, [propertyName(key), StringFn(values[i])]);
        }
      }
      const easings = isArray(easing) ? easing : [easing];
      for (let i = 0; i < frames.length && easings.length > 0; i++) {
        frames[i].easing = StringFn(easings[i % easings.length]);
      }
    }
    computeOffsets(frames);
    return frames;
  }

  /** 计算偏移（§4.? 关键帧间距）：首帧 0、末帧 1（只有一帧时为 1），中间缺省的在两侧已知偏移间等距分布。 */
  function computeOffsets(frames) {
    const n = frames.length;
    for (let i = 0; i < n; i++) frames[i].computedOffset = frames[i].offset;
    if (n === 0) return;
    if (n > 1 && frames[0].computedOffset === null) frames[0].computedOffset = 0;
    if (frames[n - 1].computedOffset === null) frames[n - 1].computedOffset = 1;
    let i = 1;
    while (i < n) {
      if (frames[i].computedOffset !== null) {
        i++;
        continue;
      }
      const start = i - 1;
      let end = i;
      while (frames[end].computedOffset === null) end++;
      const a = frames[start].computedOffset;
      const b = frames[end].computedOffset;
      for (let k = i; k < end; k++) frames[k].computedOffset = a + ((b - a) * (k - start)) / (end - start);
      i = end;
    }
  }

  // ---------- AnimationEffect / KeyframeEffect ----------
  class AnimationEffect {
    constructor() {
      throw new TypeErrorClass('Illegal constructor');
    }
  }

  function makeEffect(target, keyframes, options) {
    const effect = objectCreate(KeyframeEffect.prototype);
    let pseudo = null;
    if (options && typeof options === 'object' && options.pseudoElement !== undefined && options.pseudoElement !== null) {
      pseudo = StringFn(options.pseudoElement);
    }
    wset(effects, effect, {
      __proto__: null,
      target,
      pseudo,
      frames: processKeyframes(keyframes),
      timing: applyTiming(defaultTiming(), options),
      animation: null,
    });
    return effect;
  }

  class KeyframeEffect extends AnimationEffect {
    constructor(target, keyframes, options) {
      if (target !== null && target !== undefined) idOf(target, 'elt');
      // 不调用 AnimationEffect 的构造器（它对脚本是非法构造器），直接返回带内部记录的对象。
      return makeEffect(target === undefined ? null : target, keyframes, options);
    }
    get target() {
      return effectRec(this).target;
    }
    set target(el) {
      if (el !== null) idOf(el, 'elt');
      effectRec(this).target = el;
    }
    get pseudoElement() {
      return effectRec(this).pseudo;
    }
    get composite() {
      return 'replace';
    }
    getKeyframes() {
      const r = effectRec(this);
      const out = [];
      for (let i = 0; i < r.frames.length; i++) {
        const f = r.frames[i];
        const kf = { offset: f.offset, computedOffset: f.computedOffset, easing: f.easing, composite: f.composite };
        for (let k = 0; k < f.props.length; k++) {
          const name = f.props[k][0];
          kf[name === 'float' ? 'cssFloat' : kebabToCamelLocal(name)] = f.props[k][1];
        }
        push(out, kf);
      }
      return out;
    }
    setKeyframes(keyframes) {
      effectRec(this).frames = processKeyframes(keyframes);
    }
    getTiming() {
      const t = effectRec(this).timing;
      return {
        delay: t.delay,
        endDelay: t.endDelay,
        fill: t.fill,
        iterationStart: t.iterationStart,
        iterations: t.iterations,
        duration: t.duration,
        direction: t.direction,
        easing: t.easing,
      };
    }
    getComputedTiming() {
      const r = effectRec(this);
      const t = r.timing;
      const out = this.getTiming();
      out.fill = t.fill === 'auto' ? 'none' : t.fill;
      out.duration = timingDuration(t);
      out.activeDuration = activeDuration(t);
      out.endTime = endTime(t);
      const local = r.animation === null ? null : currentTime(rec(r.animation));
      const rate = r.animation === null ? 1 : rec(r.animation).rate;
      const c = computeTiming(t, local, rate);
      out.localTime = local;
      out.progress = c.progress;
      out.currentIteration = c.currentIteration;
      return out;
    }
    updateTiming(options) {
      const r = effectRec(this);
      const next = applyTiming({ __proto__: null, ...r.timing }, options);
      r.timing = next;
    }
  }

  function kebabToCamelLocal(prop) {
    if (prop.length > 1 && prop[0] === '-' && prop[1] === '-') return prop;
    let out = '';
    for (let i = 0; i < prop.length; i++) {
      const c = reflectApply(stringCharCodeAt, prop, [i]);
      const next = i + 1 < prop.length ? reflectApply(stringCharCodeAt, prop, [i + 1]) : -1;
      if (c === 45 && next >= 97 && next <= 122) {
        out += stringFromCharCode(next - 32);
        i++;
      } else out += stringFromCharCode(c);
    }
    return out;
  }

  // ---------- 事件 ----------
  // AnimationEvent / TransitionEvent 由 web_shim.js 定义并挂到全局（createEvent 用同一组类），这里只取用。
  const AnimationEvent = hooks.AnimationEvent;
  const TransitionEvent = hooks.TransitionEvent;

  class AnimationPlaybackEvent extends Event {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.currentTime = o.currentTime === undefined ? null : o.currentTime;
      this.timelineTime = o.timelineTime === undefined ? null : o.timelineTime;
    }
  }

  function queueEvent(target, event, handlerName) {
    push(pendingEvents, { __proto__: null, target, event, handlerName });
  }

  /** CSS 动画 / 过渡事件：在目标元素上冒泡派发；elapsedTime 单位为秒。 */
  function queueCssEvent(r, type) {
    const el = r.effectRec.target;
    if (el === null) return;
    const t = r.effectRec.timing;
    let elapsed = 0;
    if (type === 'animationend' || type === 'transitionend') elapsed = activeDuration(t);
    else if (type === 'animationstart' || type === 'transitionstart') elapsed = mathMax(-t.delay, 0);
    else if (type === 'animationcancel' || type === 'transitioncancel') {
      const ct = currentTime(r);
      elapsed = ct === null ? 0 : mathMax(mathMin(ct - t.delay, activeDuration(t)), 0);
    }
    if (type === 'transitionrun') elapsed = mathMax(-t.delay, 0);
    const init = { bubbles: true, cancelable: false, elapsedTime: elapsed / 1000, pseudoElement: '' };
    let ev;
    if (r.kind === 'css') {
      init.animationName = r.name;
      ev = new AnimationEvent(type, init);
    } else {
      init.propertyName = r.property;
      ev = new TransitionEvent(type, init);
    }
    if (type === 'animationstart' || type === 'transitionrun') seen++;
    queueEvent(el, ev, null);
  }

  function queuePlaybackEvent(anim, type) {
    const r = rec(anim);
    const ev = new AnimationPlaybackEvent(type, {
      bubbles: false,
      currentTime: type === 'cancel' ? null : currentTime(r),
      timelineTime: perfNow(),
    });
    queueEvent(anim, ev, 'on' + type);
  }

  function flushEvents() {
    // 事件处理器里新排队的事件也在本次派发（与浏览器在同一次动画帧更新里处理一致）。
    let guard = 0;
    while (pendingEvents.length > 0 && guard++ < 64) {
      const list = pendingEvents;
      pendingEvents = [];
      for (let i = 0; i < list.length; i++) {
        const item = list[i];
        try {
          reflectApply(originalDispatch, item.target, [item.event]);
          if (item.handlerName !== null) {
            const handler = item.target[item.handlerName];
            if (typeof handler === 'function') reflectApply(handler, item.target, [item.event]);
          }
        } catch (err) {
          reportError(err);
        }
      }
    }
  }

  // ---------- Animation ----------
  function currentTime(r) {
    if (r.idle) return null;
    if (r.holdTime !== null) return r.holdTime;
    if (r.startTime === null) return null;
    return (perfNow() - r.startTime) * r.rate;
  }

  function effectEnd(r) {
    return r.effectRec === null ? 0 : endTime(r.effectRec.timing);
  }

  function playState(r) {
    if (r.idle) return 'idle';
    if (r.paused) return 'paused';
    const ct = currentTime(r);
    if (ct !== null && ((r.rate > 0 && ct >= effectEnd(r)) || (r.rate < 0 && ct <= 0))) return 'finished';
    return 'running';
  }

  function setCurrent(r, t) {
    if (r.paused || r.rate === 0 || r.startTime === null) {
      r.holdTime = t;
      if (!r.paused) r.startTime = r.rate === 0 ? perfNow() : null;
    } else {
      r.holdTime = null;
      r.startTime = perfNow() - t / r.rate;
    }
    if (r.startTime === null && !r.paused) {
      r.startTime = r.rate === 0 ? perfNow() : perfNow() - t / r.rate;
      r.holdTime = r.rate === 0 ? t : null;
    }
  }

  function resetFinished(r) {
    if (r.finished.settled) r.finished = deferred();
    r.finishNotified = false;
  }

  function doPlay(anim) {
    const r = rec(anim);
    const end = effectEnd(r);
    const ct = currentTime(r);
    let seek = null;
    if (r.rate > 0 && (ct === null || ct < 0 || ct >= end)) seek = 0;
    else if (r.rate < 0 && (ct === null || ct <= 0 || ct > end)) {
      if (end === INF) throw invalidState('Cannot play reversed animation with infinite extent');
      seek = end;
    } else if (r.rate === 0 && ct === null) seek = 0;
    r.idle = false;
    r.paused = false;
    const t = seek === null ? ct : seek;
    r.holdTime = null;
    r.startTime = r.rate === 0 ? perfNow() : perfNow() - t / r.rate;
    if (r.rate === 0) r.holdTime = t;
    if (seek !== null || playState(r) !== 'finished') resetFinished(r);
    addToRegistry(anim);
  }

  function doPause(anim) {
    const r = rec(anim);
    if (r.paused) return;
    let ct = currentTime(r);
    if (ct === null) {
      if (r.rate >= 0) ct = 0;
      else {
        const end = effectEnd(r);
        if (end === INF) throw invalidState('Cannot pause reversed animation with infinite extent');
        ct = end;
      }
      resetFinished(r);
    }
    r.idle = false;
    r.paused = true;
    r.holdTime = ct;
    r.startTime = null;
    addToRegistry(anim);
  }

  /** 播完：当前时间跳到终点（速率为负时到 0），发 finish（排队）并兑现 finished。 */
  function doFinish(anim) {
    const r = rec(anim);
    const end = effectEnd(r);
    if (r.rate === 0 || (r.rate > 0 && end === INF)) {
      throw invalidState('Cannot finish animation with zero playback rate or infinite extent');
    }
    const limit = r.rate > 0 ? end : 0;
    r.idle = false;
    r.paused = false;
    r.holdTime = limit;
    r.startTime = perfNow() - limit / r.rate;
    notifyFinished(anim);
  }

  function notifyFinished(anim) {
    const r = rec(anim);
    if (r.finishNotified) return;
    r.finishNotified = true;
    if (r.kind === 'css') {
      if (!r.startDispatched) {
        r.startDispatched = true;
        queueCssEvent(r, 'animationstart');
      }
      if (!r.endDispatched) {
        r.endDispatched = true;
        queueCssEvent(r, 'animationend');
      }
    } else if (r.kind === 'transition') {
      if (!r.runDispatched) {
        r.runDispatched = true;
        queueCssEvent(r, 'transitionrun');
      }
      if (!r.startDispatched) {
        r.startDispatched = true;
        queueCssEvent(r, 'transitionstart');
      }
      if (!r.endDispatched) {
        r.endDispatched = true;
        queueCssEvent(r, 'transitionend');
      }
    }
    if (!r.finished.settled) {
      r.finished.settled = true;
      r.finished.resolve(anim);
    }
    queuePlaybackEvent(anim, 'finish');
  }

  function doCancel(anim) {
    const r = rec(anim);
    if (r.idle) return;
    if (r.kind === 'css' && r.startDispatched && !r.endDispatched) queueCssEvent(r, 'animationcancel');
    if (r.kind === 'transition' && r.runDispatched && !r.endDispatched) queueCssEvent(r, 'transitioncancel');
    if (!r.finished.settled) {
      r.finished.settled = true;
      r.finished.reject(new DOMException('The user aborted a request.', 'AbortError'));
    }
    r.finished = deferred();
    r.finishNotified = false;
    r.idle = true;
    r.paused = false;
    r.holdTime = null;
    r.startTime = null;
    queuePlaybackEvent(anim, 'cancel');
  }

  function addToRegistry(anim) {
    for (let i = 0; i < registry.length; i++) if (registry[i] === anim) return;
    push(registry, anim);
  }

  function makeAnimation(proto, effect, kind) {
    const anim = objectCreate(proto);
    const finished = deferred();
    const ready = deferred();
    ready.settled = true;
    ready.resolve(anim);
    const r = {
      __proto__: null,
      kind,
      seq: nextSeq++,
      id: '',
      effect,
      effectRec: effect === null ? null : effectRec(effect),
      startTime: null,
      holdTime: null,
      rate: 1,
      idle: true,
      paused: false,
      finished,
      ready,
      finishNotified: false,
      // CSS 动画 / 过渡
      name: '',
      index: 0,
      property: '',
      handle: -1,
      startDispatched: false,
      endDispatched: false,
      runDispatched: false,
    };
    wset(records, anim, r);
    if (r.effectRec !== null) r.effectRec.animation = anim;
    return anim;
  }

  class Animation extends EventTarget {
    constructor(effect, timeline) {
      super();
      if (effect !== undefined && effect !== null) effectRec(effect);
      const anim = makeAnimation(new.target.prototype, effect === undefined ? null : effect, 'web');
      void timeline;
      return anim;
    }
    get id() {
      return rec(this).id;
    }
    set id(v) {
      rec(this).id = StringFn(v);
    }
    get effect() {
      return rec(this).effect;
    }
    set effect(e) {
      const r = rec(this);
      if (e !== null) effectRec(e);
      r.effect = e;
      r.effectRec = e === null ? null : effectRec(e);
      if (r.effectRec !== null) r.effectRec.animation = this;
    }
    get timeline() {
      return documentTimeline;
    }
    get startTime() {
      return rec(this).startTime;
    }
    set startTime(v) {
      const r = rec(this);
      if (v === null) {
        const ct = currentTime(r);
        r.startTime = null;
        r.holdTime = ct;
        return;
      }
      r.idle = false;
      r.paused = false;
      r.startTime = NumberFn(v);
      r.holdTime = r.rate === 0 ? r.holdTime : null;
      addToRegistry(this);
    }
    get currentTime() {
      return currentTime(rec(this));
    }
    set currentTime(v) {
      const r = rec(this);
      if (v === null) {
        if (!r.idle) throw new TypeErrorClass('currentTime cannot be set to null');
        return;
      }
      const t = NumberFn(v);
      if (r.idle) {
        r.idle = false;
        r.paused = true;
      }
      setCurrent(r, t);
      if (playState(r) !== 'finished') resetFinished(r);
      addToRegistry(this);
    }
    get playbackRate() {
      return rec(this).rate;
    }
    set playbackRate(v) {
      const r = rec(this);
      const ct = currentTime(r);
      r.rate = NumberFn(v);
      if (ct !== null) setCurrent(r, ct);
    }
    updatePlaybackRate(v) {
      this.playbackRate = v;
    }
    get playState() {
      return playState(rec(this));
    }
    get replaceState() {
      return 'active';
    }
    get pending() {
      return false;
    }
    get ready() {
      return rec(this).ready.promise;
    }
    get finished() {
      return rec(this).finished.promise;
    }
    play() {
      doPlay(this);
    }
    pause() {
      doPause(this);
    }
    finish() {
      doFinish(this);
    }
    cancel() {
      doCancel(this);
    }
    reverse() {
      const r = rec(this);
      r.rate = -r.rate;
      try {
        doPlay(this);
      } catch (err) {
        r.rate = -r.rate;
        throw err;
      }
    }
    persist() {}
    /** 把效果在当前时刻的终值写进行内样式：只处理恰好落在某个关键帧偏移上的属性（常见的终态写回）。 */
    commitStyles() {
      const r = rec(this);
      const e = r.effectRec;
      if (e === null || e.target === null) return;
      const local = currentTime(r);
      const c = computeTiming(e.timing, local, r.rate);
      if (c.progress === null) return;
      const style = e.target.style;
      for (let i = 0; i < e.frames.length; i++) {
        const f = e.frames[i];
        if (f.computedOffset !== c.progress) continue;
        for (let k = 0; k < f.props.length; k++) style.setProperty(f.props[k][0], f.props[k][1]);
      }
    }
  }
  for (const name of ['onfinish', 'oncancel', 'onremove']) {
    objectDefineProperty(Animation.prototype, name, { value: null, writable: true, configurable: true });
  }

  class CSSAnimation extends Animation {
    constructor() {
      throw new TypeErrorClass('Illegal constructor');
    }
    get animationName() {
      return rec(this).name;
    }
  }

  class CSSTransition extends Animation {
    constructor() {
      throw new TypeErrorClass('Illegal constructor');
    }
    get transitionProperty() {
      return rec(this).property;
    }
  }

  class AnimationTimeline {
    constructor() {
      throw new TypeErrorClass('Illegal constructor');
    }
    get currentTime() {
      return perfNow();
    }
  }
  class DocumentTimeline extends AnimationTimeline {
    constructor() {
      return objectCreate(DocumentTimeline.prototype);
    }
  }
  const documentTimeline = objectCreate(DocumentTimeline.prototype);

  // ---------- 样式变更事件：CSS 动画与过渡的建立 / 取消 ----------
  function cssEffect(handle, frames, timing) {
    const effect = makeEffect(wrapNode(handle), null, null);
    const er = effectRec(effect);
    er.frames = frames;
    er.timing = timing;
    return effect;
  }

  // 只提交活动过渡的线性进度，不暴露闭包，也不从可被覆盖的公开方法读取计时。
  // 两层记录都没有原型，页面设置的 toJSON 不会接触内部状态。
  function readTransitions() {
    let times = null;
    let index = 0;
    meach(transitionsByHandle, (map, h) => {
      meach(map, (anim, property) => {
        const r = rec(anim);
        if (r.idle || r.effectRec === null || r.endDispatched) return;
        const ct = computeTiming(r.effectRec.timing, currentTime(r), r.rate);
        if (ct.progress === null || ct.phase === 'after') return;
        if (times === null) times = objectCreate(null);
        times[index++] = { __proto__: null, h, property, before: ct.phase === 'before', progress: ct.progress };
      });
    });
    return times;
  }

  function sync() {
    const times = registry.length === 0 ? null : readTransitions();
    const report = jsonParse(times === null ? native.animSyncJson() : native.animSyncJson(jsonStringify(times)));
    if (report.unchanged) return;
    // CSS 动画：按 (名字, 位置) 与已有的对上，没对上的取消。
    const live = new NativeMap();
    for (let i = 0; i < report.elements.length; i++) {
      const item = report.elements[i];
      const old = mget(cssByHandle, item.h) || [];
      const next = [];
      for (let k = 0; k < item.anims.length; k++) {
        const spec = item.anims[k];
        let anim = null;
        for (let j = 0; j < old.length; j++) {
          if (old[j] === null) continue;
          const r = rec(old[j]);
          if (r.name === spec.name && !r.idle) {
            anim = old[j];
            old[j] = null;
            break;
          }
        }
        const timing = defaultTiming();
        timing.duration = spec.duration;
        timing.delay = spec.delay;
        timing.iterations = spec.iterations === null ? INF : spec.iterations;
        timing.direction = spec.direction;
        timing.fill = spec.fill;
        if (anim === null) {
          anim = makeAnimation(CSSAnimation.prototype, cssEffect(item.h, [], timing), 'css');
          const r = rec(anim);
          r.name = spec.name;
          r.handle = item.h;
          if (spec.paused) doPause(anim);
          else doPlay(anim);
          // 建立即「出现过」：参考端由 animationstart 记录，这里在 rest 派发时计数。
        } else {
          const r = rec(anim);
          r.effectRec.timing = timing;
          if (spec.paused && !r.paused) doPause(anim);
          else if (!spec.paused && r.paused) doPlay(anim);
        }
        rec(anim).index = spec.index;
        rec(anim).easing = spec.easing;
        push(next, anim);
      }
      for (let j = 0; j < old.length; j++) if (old[j] !== null) doCancel(old[j]);
      mset(cssByHandle, item.h, next);
      mset(live, item.h, true);
    }
    const gone = [];
    meach(cssByHandle, (list, h) => {
      if (mget(live, h) === undefined) push(gone, h);
    });
    for (let i = 0; i < gone.length; i++) {
      const list = mget(cssByHandle, gone[i]);
      for (let j = 0; j < list.length; j++) doCancel(list[j]);
      mdel(cssByHandle, gone[i]);
    }

    // 不再渲染的元素：其上的过渡取消。
    for (let i = 0; i < report.hidden.length; i++) {
      const map = mget(transitionsByHandle, report.hidden[i]);
      if (map === undefined) continue;
      meach(map, (anim) => doCancel(anim));
      mdel(transitionsByHandle, report.hidden[i]);
    }

    // 改了属性列表、目标值或组合时长时，不能把同元素的其他过渡一起取消。
    // 原生报告不能交给页面替换过的迭代器。
    reflectApply(arrayForEach, report.stopped, [(t) => {
      const map = mget(transitionsByHandle, t.h);
      if (map === undefined) return;
      const anim = mget(map, t.property);
      if (anim !== undefined) {
        doCancel(anim);
        mdel(map, t.property);
      }
    }]);

    // 新触发的过渡：同一属性上正在跑的过渡先取消（CSS Transitions 1 §3 的替换）。
    for (let i = 0; i < report.transitions.length; i++) {
      const t = report.transitions[i];
      let map = mget(transitionsByHandle, t.h);
      if (map === undefined) {
        map = new NativeMap();
        mset(transitionsByHandle, t.h, map);
      }
      const running = mget(map, t.property);
      if (running !== undefined) doCancel(running);
      const timing = defaultTiming();
      timing.duration = t.duration;
      timing.delay = t.delay;
      timing.fill = 'backwards';
      const frames = [
        { __proto__: null, offset: 0, computedOffset: 0, easing: t.easing, composite: 'auto', props: [[t.property, t.from]] },
        { __proto__: null, offset: 1, computedOffset: 1, easing: 'linear', composite: 'auto', props: [[t.property, t.to]] },
      ];
      const anim = makeAnimation(CSSTransition.prototype, cssEffect(t.h, frames, timing), 'transition');
      const r = rec(anim);
      r.property = t.property;
      r.handle = t.h;
      doPlay(anim);
      mset(map, t.property, anim);
    }
  }

  /** 与目标元素关联、且「相关」（当前或在起效）的动画（Web Animations 1 §5.? getAnimations）。 */
  function isRelevant(r) {
    if (r.idle || r.effectRec === null || r.effectRec.target === null) return false;
    const ct = currentTime(r);
    const c = computeTiming(r.effectRec.timing, ct, r.rate);
    if (c.phase === 'before' || c.phase === 'active') return true;
    return c.progress !== null;
  }

  /** 合成顺序：CSS 过渡、CSS 动画、脚本动画，各自按建立顺序。 */
  function sortedRegistry() {
    const out = [];
    const kinds = ['transition', 'css', 'web'];
    for (let k = 0; k < kinds.length; k++) {
      for (let i = 0; i < registry.length; i++) if (rec(registry[i]).kind === kinds[k]) push(out, registry[i]);
    }
    return out;
  }

  function collectAnimations(filter) {
    sync();
    const list = sortedRegistry();
    const out = [];
    for (let i = 0; i < list.length; i++) {
      const r = rec(list[i]);
      if (isRelevant(r) && filter(r)) push(out, list[i]);
    }
    return out;
  }

  // ---------- 全局接口 ----------
  objectDefineProperty(ElementClass.prototype, 'animate', {
    configurable: true,
    writable: true,
    value: function animate(keyframes, options) {
      idOf(this, 'elt');
      const effect = makeEffect(this, keyframes, options);
      const anim = makeAnimation(Animation.prototype, effect, 'web');
      if (options && typeof options === 'object' && options.id !== undefined) rec(anim).id = StringFn(options.id);
      seen++;
      doPlay(anim);
      return anim;
    },
  });
  objectDefineProperty(ElementClass.prototype, 'getAnimations', {
    configurable: true,
    writable: true,
    value: function getAnimations(options) {
      const self = this;
      const subtree = !!(options && typeof options === 'object' && options.subtree);
      idOf(self, 'elt');
      return collectAnimations((r) => {
        const target = r.effectRec.target;
        return target === self || (subtree && self.contains(target));
      });
    },
  });
  objectDefineProperty(DocumentClass.prototype, 'getAnimations', {
    configurable: true,
    writable: true,
    value: function getAnimations() {
      return collectAnimations((r) => r.effectRec.target.isConnected);
    },
  });
  objectDefineProperty(DocumentClass.prototype, 'timeline', {
    configurable: true,
    get() {
      return documentTimeline;
    },
  });

  // 强制样式刷新的接口先做一次样式变更事件（过渡的「变更前样式」在此刻定格）。
  const originalGetComputedStyle = global.getComputedStyle;
  global.getComputedStyle = function getComputedStyle(el, pseudo) {
    sync();
    return reflectApply(originalGetComputedStyle, global, [el, pseudo]);
  };
  const elementProto = ElementClass.prototype;
  for (const name of ['getBoundingClientRect', 'getClientRects']) {
    const original = elementProto[name];
    objectDefineProperty(elementProto, name, {
      configurable: true,
      writable: true,
      value: {
        [name]() {
          sync();
          return reflectApply(original, this, []);
        },
      }[name],
    });
  }
  for (const name of ['offsetWidth', 'offsetHeight']) {
    const desc = objectGetOwnPropertyDescriptor(elementProto, name);
    if (desc === undefined || typeof desc.get !== 'function') continue;
    const getter = desc.get;
    objectDefineProperty(elementProto, name, {
      configurable: true,
      get() {
        sync();
        return reflectApply(getter, this, []);
      },
    });
  }

  // 接口对象与浏览器（及 web_shim.js 的 defineGlobal）一样可写、可配置、不可枚举。
  const interfaces = [
    ['Animation', Animation],
    ['AnimationEffect', AnimationEffect],
    ['KeyframeEffect', KeyframeEffect],
    ['CSSAnimation', CSSAnimation],
    ['CSSTransition', CSSTransition],
    ['AnimationPlaybackEvent', AnimationPlaybackEvent],
    ['AnimationTimeline', AnimationTimeline],
    ['DocumentTimeline', DocumentTimeline],
  ];
  for (let i = 0; i < interfaces.length; i++) {
    objectDefineProperty(global, interfaces[i][0], {
      __proto__: null,
      value: interfaces[i][1],
      writable: true,
      enumerable: false,
      configurable: true,
    });
  }

  // ---------- 动画状态导出（渲染快照与脚本同步布局共用） ----------
  /** 仍有效果的动画（当前虚拟时间与各动画的当前时间），以节点句柄标识；没有时为空串。 */
  function exportState() {
    const list = sortedRegistry();
    const out = [];
    for (let i = 0; i < list.length; i++) {
      const r = rec(list[i]);
      if (r.effectRec === null || r.effectRec.target === null) continue;
      let h;
      try {
        h = idOf(r.effectRec.target, 'elt');
      } catch (_) {
        continue;
      }
      const time = currentTime(r);
      const pseudo = r.effectRec.pseudo === null ? '' : r.effectRec.pseudo;
      if (r.kind === 'css') {
        // 只导出元素当前的 CSS 动画（被样式替换掉的旧对象不参与取样）。
        const current = mget(cssByHandle, r.handle);
        let isCurrent = false;
        for (let k = 0; current !== undefined && k < current.length; k++) {
          if (current[k] === list[i]) isCurrent = true;
        }
        if (isCurrent) push(out, { h, kind: 'css', pseudo, name: r.name, index: r.index, time });
        continue;
      }
      if (time === null) continue;
      const t = r.effectRec.timing;
      const frames = [];
      for (let k = 0; k < r.effectRec.frames.length; k++) {
        const f = r.effectRec.frames[k];
        push(frames, { offset: f.computedOffset, easing: f.easing, props: f.props });
      }
      push(out, {
        h,
        kind: r.kind,
        pseudo,
        time,
        rate: r.rate,
        timing: {
          delay: t.delay,
          endDelay: t.endDelay,
          fill: t.fill,
          iterationStart: t.iterationStart,
          iterations: t.iterations === INF ? null : t.iterations,
          duration: timingDuration(t),
          direction: t.direction,
          easing: t.easing,
        },
        keyframes: frames,
      });
    }
    if (out.length === 0) return '';
    return jsonStringify({ now: perfNow(), animations: out });
  }

  // 脚本同步布局（getComputedStyle、几何读取）带上的动画状态：Blink 读布局前先做样式重算，CSS 动画 /
  // 过渡在这次重算里建立或更新，动画效果算进计算样式。布局代变了（DOM 有变化）才需要重新做样式变更事件；
  // 代没变时只按当前虚拟时间重新导出（时钟推进后动画值会变）。
  let syncedEpoch = -1;
  hooks.setLayoutAnimations(function layoutAnimations(epoch) {
    if (epoch !== syncedEpoch) {
      syncedEpoch = epoch;
      sync();
    }
    return exportState();
  });

  // ---------- 宿主入口 ----------
  return {
    /* HOST_ANIMATION_FRAME */
    /** 宿主任务之后的样式变更事件。 */
    sync() {
      sync();
    },
    /**
     * 结算的静止阶段第一步：样式变更事件 → 有限动画 finish() → 自然播完的动画补记结束通知。
     * finished promise 在这里兑现；事件只排队，由 flush 派发（宿主先跑完微任务，与参考端里
     * finish() 求值结束即跑微任务、事件在下一帧派发的先后一致）。
     */
    rest() {
      restBase = seen;
      sync();
      const list = sortedRegistry();
      for (let i = 0; i < list.length; i++) {
        const anim = list[i];
        const r = rec(anim);
        const state = playState(r);
        if (state === 'idle') continue;
        if (state === 'finished') {
          // 跑过终点的动画：定格在终点并补发结束通知。
          if (r.holdTime === null) r.holdTime = r.rate > 0 ? effectEnd(r) : 0;
          notifyFinished(anim);
          continue;
        }
        const end = effectEnd(r);
        if (end === INF) {
          // 无限动画没有静止状态：只补发开始事件，按虚拟时钟继续取样。
          if (r.kind === 'css' && !r.startDispatched) {
            r.startDispatched = true;
            queueCssEvent(r, 'animationstart');
          }
          continue;
        }
        if (state === 'paused') {
          // 暂停在起点（currentTime 0）是确定的静止状态，不动它；暂停在中途的参考端判失败。
          continue;
        }
        if (r.rate === 0) continue;
        doFinish(anim);
      }
      return '';
    },
    /** 静止阶段第二步：派发排队的动画事件；返回本阶段出现过的动画数（字符串）。 */
    flush() {
      flushEvents();
      // 已取消的 CSS 动画 / 过渡不会再被用到（样式重新建立的是新对象），从登记表里移除。
      const kept = [];
      for (let i = 0; i < registry.length; i++) {
        const r = rec(registry[i]);
        if (!(r.idle && r.kind !== 'web')) push(kept, registry[i]);
      }
      registry = kept;
      return StringFn(seen - restBase);
    },
    /** 快照：仍有效果的动画，以节点句柄标识（Rust 换成元素序号写进标记）。 */
    exportJson() {
      sync();
      return exportState();
    },
  };
}
