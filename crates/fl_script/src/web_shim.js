// 词典脚本常用 Web API 补全（与 dom_shim.js 同一外层闭包，只有垫片初始化函数能调用）。
//
// 覆盖（docs/script-engine.md §3 第一阶段 8～14 条）：
// - 与排版引擎联动的几何（getBoundingClientRect / getClientRects / offset* / client* / scroll*）与
//   getComputedStyle：每个会改树的原生调用前后推进「布局代」，几何查询带上当前代，Rust 侧代没变
//   读缓存、变了同步重排（layout_bridge.rs）；
// - 行内 style（CSSStyleDeclaration，含优先级、cssFloat、厂商前缀）、classList（有序集合语义与
//   校验）、dataset（规范的名字转换）、属性反射与 ParentNode / ChildNode 便捷方法；
// - 事件：UIEvent / MouseEvent / PointerEvent / KeyboardEvent / FocusEvent / InputEvent、
//   document.createEvent、AbortController（监听器 signal 选项）、passive、composedPath、
//   on* 事件处理器（IDL 属性与内容属性）、click 的激活行为（复选框 / 单选框、<summary>、<label>）；
// - localStorage / sessionStorage（内存版）、MutationObserver（微任务投递）、DOMParser /
//   XMLSerializer、<template>.content、TextEncoder / TextDecoder、atob / btoa、queueMicrotask；
// - Intl 子集（NumberFormat / DateTimeFormat / Collator / PluralRules / RelativeTimeFormat /
//   ListFormat），纯 JS、与宿主区域设置无关。
//
// 时间相关的一律走虚拟时钟（AbortSignal.timeout 用虚拟定时器，DateTimeFormat 缺省取虚拟 Date.now）。
// 与 dom_shim.js 相同的约束：本函数在任何词典脚本运行前执行，运行时路径只用这里捕获的内建，
// 内部列表 / 记录不带原型，脚本截获不到内部数据。
function installWebApis(api) {
  'use strict';

  const {
    global, native, wrapNode, wrapNullable, wrapIdList, idOf, thisId, tokenListId, domResult,
    listenerMap, removeListener, newList, listPush, splitTokens, DOMException, Event, CustomEvent,
    EventTarget, Node, Element, HTMLElement, Document, DocumentFragment, Text, Comment,
    DOMTokenList, documentNode, windowEvents, reportError, scheduleCallback, setOpen, nowMs,
    // ErrorEvent 只有 dom_shim.js 一份：window.onerror 的五参数调用按它做 instanceof 判定。
    ErrorEvent,
    devicePixelRatio,
    // 表单过去名称映射的维护（dom_shim.js）：摘下节点之前、树或属性变更之后各调一次。
    pastNamesDetaching, pastNamesDetachingChildren, pastNamesRecheck,
    // form.elements / fieldset.elements 的活集合（dom_shim.js）。
    controlCollection,
    // 单选按钮组成员的节点 id（HTML §4.10.5.1.15，dom_shim.js）。
    radioGroupOf,
  } = api;

  // ---------- 捕获内建 ----------
  const {
    Object: NativeObject,
    Array: NativeArray,
    String: NativeString,
    Number: NativeNumber,
    Boolean: NativeBoolean,
    Map: NativeMap,
    WeakMap: NativeWeakMap,
    Proxy: NativeProxy,
    Reflect: NativeReflect,
    JSON: NativeJSON,
    Math: NativeMath,
    Symbol: NativeSymbol,
    TypeError: NativeTypeError,
    RangeError: NativeRangeError,
    Uint8Array: NativeUint8Array,
    ArrayBuffer: NativeArrayBuffer,
    Promise: NativePromise,
    Function: NativeFunction,
    BigInt: NativeBigInt,
  } = global;
  const NativeDate = global.Date;
  const reflectApply = NativeReflect.apply;
  const reflectGet = NativeReflect.get;
  const reflectSet = NativeReflect.set;
  const reflectConstruct = NativeReflect.construct;
  const reflectOwnKeys = NativeReflect.ownKeys;
  const functionCall = NativeFunction.prototype.call;
  const functionBind = NativeFunction.prototype.bind;
  const uncurry = (fn) => reflectApply(functionBind, functionCall, [fn]);
  const objectDefineProperty = NativeObject.defineProperty;
  const objectGetOwnPropertyDescriptor = NativeObject.getOwnPropertyDescriptor;
  const objectSetProto = NativeObject.setPrototypeOf;
  const objectHasOwn = NativeObject.hasOwn;
  const jsonParse = NativeJSON.parse;
  const jsonStringify = NativeJSON.stringify;
  const styleBang = uncurry(NativeString.prototype.lastIndexOf);
  const mathRound = NativeMath.round;
  const mathMax = NativeMath.max;
  const mathMin = NativeMath.min;
  const mathFloor = NativeMath.floor;
  const mathAbs = NativeMath.abs;
  const numberIsFinite = NativeNumber.isFinite;
  const stringFromCharCode = NativeString.fromCharCode;
  const stringFromCodePoint = NativeString.fromCodePoint;
  const stringProto = NativeString.prototype;
  const sSlice = uncurry(stringProto.slice);
  const sIndexOf = uncurry(stringProto.indexOf);
  const sCharCodeAt = uncurry(stringProto.charCodeAt);
  const sToLower = uncurry(stringProto.toLowerCase);
  const sToUpper = uncurry(stringProto.toUpperCase);
  const sTrim = uncurry(stringProto.trim);
  const sPadStart = uncurry(stringProto.padStart);
  const sNormalize = uncurry(stringProto.normalize);
  const sRepeat = uncurry(stringProto.repeat);
  const nativeLocaleCompare = stringProto.localeCompare;
  const numberProto = NativeNumber.prototype;
  const nToFixed = uncurry(numberProto.toFixed);
  const nToExponential = uncurry(numberProto.toExponential);
  const nToString = uncurry(numberProto.toString);
  const bigintToString = NativeBigInt ? uncurry(NativeBigInt.prototype.toString) : null;
  const arrayJoin = uncurry(NativeArray.prototype.join);
  // 页面可以改写迭代协议。访问内部声明表时只调用加载页面前保存的内建方法。
  const arrayIncludes = uncurry(NativeArray.prototype.includes);
  const arrayEvery = uncurry(NativeArray.prototype.every);
  const arrayEach = uncurry(NativeArray.prototype.forEach);
  const arrayValues = NativeArray.prototype.values;
  const arrayEntries = NativeArray.prototype.entries;
  const arrayKeys = NativeArray.prototype.keys;
  const mapGet = uncurry(NativeMap.prototype.get);
  const mapSet = uncurry(NativeMap.prototype.set);
  const mapHas = uncurry(NativeMap.prototype.has);
  const mapDelete = uncurry(NativeMap.prototype.delete);
  const mapForEach = uncurry(NativeMap.prototype.forEach);
  const mapClear = uncurry(NativeMap.prototype.clear);
  const weakMapGet = uncurry(NativeWeakMap.prototype.get);
  const weakMapSet = uncurry(NativeWeakMap.prototype.set);
  const weakMapHas = uncurry(NativeWeakMap.prototype.has);
  const promiseThen = uncurry(NativePromise.prototype.then);
  const resolvedPromise = NativePromise.resolve();
  const dateGetTime = uncurry(NativeDate.prototype.getTime);
  const symbolIterator = NativeSymbol.iterator;
  const symbolToStringTag = NativeSymbol.toStringTag;
  const nodeProto = Node.prototype;
  const elementProto = Element.prototype;
  const htmlProto = HTMLElement.prototype;
  const documentProto = Document.prototype;
  const fragmentProto = DocumentFragment.prototype;
  const eventProto = Event.prototype;
  const originalDispatch = EventTarget.prototype.dispatchEvent;
  const originalAppendChild = nodeProto.appendChild;
  const originalInsertBefore = nodeProto.insertBefore;
  const originalCloneNode = nodeProto.cloneNode;

  function list() {
    return newList();
  }

  function toArray(l) {
    const out = new NativeArray(l.length);
    for (let i = 0; i < l.length; i++) out[i] = l[i];
    return out;
  }

  function str(v) {
    return NativeString(v);
  }

  function defineMethod(obj, name, fn) {
    objectDefineProperty(obj, name, {
      __proto__: null, value: fn, writable: true, enumerable: false, configurable: true,
    });
  }

  function defineAccessor(obj, name, get, set) {
    objectDefineProperty(obj, name, {
      __proto__: null, get, set, enumerable: false, configurable: true,
    });
  }

  function defineGlobal(name, value) {
    objectDefineProperty(global, name, {
      __proto__: null, value, writable: true, enumerable: false, configurable: true,
    });
  }

  function tagOf(el) {
    return el !== null && typeof el === 'object' && el.nodeType === 1 ? sToLower(el.tagName) : '';
  }

  function isAsciiSpace(c) {
    return c === 32 || c === 9 || c === 10 || c === 12 || c === 13;
  }

  function hasAsciiSpace(s) {
    for (let i = 0; i < s.length; i++) if (isAsciiSpace(sCharCodeAt(s, i))) return true;
    return false;
  }

  function asciiLower(s) {
    let out = '';
    for (let i = 0; i < s.length; i++) {
      const c = sCharCodeAt(s, i);
      out += c >= 65 && c <= 90 ? stringFromCharCode(c + 32) : stringFromCharCode(c);
    }
    return out;
  }

  // 微任务：用捕获的 Promise.prototype.then 排队（脚本改写 Promise 不影响）。
  function microtask(fn) {
    promiseThen(resolvedPromise, () => {
      try {
        fn();
      } catch (err) {
        reportError(err);
      }
    });
  }

  // =====================================================================================
  // 1. 布局代与 MutationObserver：包装所有会改树的原生调用
  // =====================================================================================
  // 布局代 + 脏标记（Blink：改 DOM 只把样式 / 布局标脏，读几何时才同步重排）。
  // - 会改树的原生调用先 touch：只有影响已连入文档的节点（目标或被移走的节点在文档里）才置脏；
  //   改游离子树、模板内容、DOMParser 文档、同值写属性都不置脏。
  // - 几何 / 计算样式读取经 currentEpoch()：脏时代加一并清脏。一次任务里「改多处、读多次」
  //   只推进一次代，Rust 侧（layout_bridge.rs）代没变就复用上次布局，快照没变也复用。
  let layoutEpoch = 1;
  let layoutDirty = false;
  function touch(id) {
    if (!layoutDirty && native.isConnected(id)) layoutDirty = true;
  }
  function invalidateLayout() {
    layoutDirty = true;
  }
  function currentEpoch() {
    if (layoutDirty) {
      layoutEpoch++;
      layoutDirty = false;
    }
    return layoutEpoch;
  }
  // 动画状态（Blink：强制样式重算时把动画效果算进计算样式，getComputedStyle 与几何读取都看到当前时刻的
  // 动画值）。anim_shim.js 安装时经 setLayoutAnimations 换成它的导出函数：传入当前布局代，代变了先做一次
  // 样式变更事件（CSS 动画 / 过渡的建立），再导出与渲染快照同一份的动画状态 JSON（没有动画时为空串）。
  // Rust 侧把它与序列化文档一起交给排版引擎（layout_bridge.rs）。
  let animationState = function (epoch) {
    return '';
  };

  const raw = {
    __proto__: null,
    setAttr: native.setAttr,
    removeAttr: native.removeAttr,
    setText: native.setText,
    setInnerHtml: native.setInnerHtml,
    appendChild: native.appendChild,
    insertBefore: native.insertBefore,
    removeChild: native.removeChild,
    replaceChild: native.replaceChild,
    getAttr: native.getAttr,
    getText: native.getText,
    getParent: native.getParent,
    getChildNodesJson: native.getChildNodesJson,
    contains: native.contains,
  };

  // 样式表的 disabled 标记与同名内容属性独立。外链和表单仍沿用属性反射。
  const reflectedDisabled = objectGetOwnPropertyDescriptor(elementProto, 'disabled');
  defineAccessor(elementProto, 'disabled', function () {
    const disabled = native.inlineStyleDisabled(thisId(this));
    return disabled === null ? reflectApply(reflectedDisabled.get, this, []) : disabled;
  }, function (value) {
    const id = thisId(this);
    const disabled = !!value;
    const before = native.inlineStyleDisabled(id, disabled);
    if (before === null) reflectApply(reflectedDisabled.set, this, [disabled]);
    else if (before !== disabled) touch(id);
  });

  /* HOST_TRAVERSAL */
  /* HOST_CONSOLE */

  // ---- MutationObserver 状态 ----
  // 观察者按创建顺序登记；每个观察者的注册与待投递记录存在私有表里。
  const observers = list();
  const observerState = new NativeWeakMap();
  let registrationCount = 0;
  let deliveryQueued = false;

  function childHandles(id) {
    return jsonParse(reflectApply(raw.getChildNodesJson, native, [id]));
  }

  function wrapHandles(ids) {
    const out = new NativeArray(ids.length);
    for (let i = 0; i < ids.length; i++) out[i] = wrapNode(ids[i]);
    return out;
  }

  function nodeTypeOf(id) {
    return wrapNode(id).nodeType;
  }

  // 注册是否关心 target 上的这类变更（subtree 选项沿真实父链判定）。
  function registrationMatches(reg, targetId, type, attrName) {
    const opts = reg.options;
    if (reg.nodeId !== targetId) {
      if (!opts.subtree) return false;
      if (!reflectApply(raw.contains, native, [reg.nodeId, targetId])) return false;
    }
    if (type === 'attributes') {
      if (!opts.attributes) return false;
      if (opts.attributeFilter !== null) {
        let hit = false;
        for (let i = 0; i < opts.attributeFilter.length; i++) {
          if (opts.attributeFilter[i] === attrName) hit = true;
        }
        if (!hit) return false;
      }
      return true;
    }
    if (type === 'characterData') return opts.characterData;
    return opts.childList;
  }

  function anyInterest(targetId, type, attrName) {
    if (registrationCount === 0) return false;
    for (let i = 0; i < observers.length; i++) {
      const st = weakMapGet(observerState, observers[i]);
      for (let j = 0; j < st.registrations.length; j++) {
        if (registrationMatches(st.registrations[j], targetId, type, attrName)) return true;
      }
    }
    return false;
  }

  class MutationRecord {
    constructor(token) {
      if (token !== recordToken) throw new NativeTypeError('Illegal constructor');
    }
  }
  const recordToken = {};

  // 按规范「queue a mutation record」：对每个关心的观察者各建一条记录，返回这些记录对象
  // （插入类操作在原生调用之后才知道前后兄弟，由调用方回填）。
  function queueRecord(type, targetId, attrName, oldValue, added, removed, prev, next) {
    const made = list();
    for (let i = 0; i < observers.length; i++) {
      const observer = observers[i];
      const st = weakMapGet(observerState, observer);
      let match = null;
      for (let j = 0; j < st.registrations.length; j++) {
        const reg = st.registrations[j];
        if (registrationMatches(reg, targetId, type, attrName)) {
          match = reg;
          break;
        }
      }
      if (match === null) continue;
      const rec = new MutationRecord(recordToken);
      const wantOld =
        (type === 'attributes' && match.options.attributeOldValue) ||
        (type === 'characterData' && match.options.characterDataOldValue);
      rec.type = type;
      rec.target = wrapNode(targetId);
      rec.addedNodes = added === null ? [] : added;
      rec.removedNodes = removed === null ? [] : removed;
      rec.previousSibling = prev;
      rec.nextSibling = next;
      rec.attributeName = type === 'attributes' ? attrName : null;
      rec.attributeNamespace = null;
      rec.oldValue = wantOld ? oldValue : null;
      listPush(st.records, rec);
      listPush(made, { __proto__: null, rec, records: st.records });
    }
    if (made.length > 0 && !deliveryQueued) {
      deliveryQueued = true;
      microtask(deliverMutations);
    }
    return made;
  }

  // 原生调用失败（返回错误串 / 抛异常）时撤回预先排队的记录。
  function retract(made) {
    for (let i = 0; i < made.length; i++) {
      const records = made[i].records;
      const kept = list();
      for (let j = 0; j < records.length; j++) {
        if (records[j] !== made[i].rec) listPush(kept, records[j]);
      }
      records.length = 0;
      for (let j = 0; j < kept.length; j++) listPush(records, kept[j]);
    }
  }

  function fillSiblings(made, parentId, added) {
    if (made.length === 0 || added.length === 0) return;
    const kids = childHandles(parentId);
    const first = idOf(added[0]);
    const last = idOf(added[added.length - 1]);
    let prev = null;
    let next = null;
    for (let i = 0; i < kids.length; i++) {
      if (kids[i] === first) prev = i > 0 ? wrapNode(kids[i - 1]) : null;
      if (kids[i] === last) next = i + 1 < kids.length ? wrapNode(kids[i + 1]) : null;
    }
    for (let i = 0; i < made.length; i++) {
      made[i].rec.previousSibling = prev;
      made[i].rec.nextSibling = next;
    }
  }

  function deliverMutations() {
    deliveryQueued = false;
    // 先复制观察者列表：回调里新建 / 断开观察者不影响本轮。
    const snapshot = list();
    for (let i = 0; i < observers.length; i++) listPush(snapshot, observers[i]);
    for (let i = 0; i < snapshot.length; i++) {
      const observer = snapshot[i];
      const st = weakMapGet(observerState, observer);
      if (st.records.length === 0) continue;
      const records = toArray(st.records);
      st.records.length = 0;
      try {
        reflectApply(st.callback, observer, [records, observer]);
      } catch (err) {
        reportError(err);
      }
    }
  }

  // 移除 child（在 parentId 下）的记录，前后兄弟在移除前确定。
  function queueRemoval(parentId, childId) {
    if (!anyInterest(parentId, 'childList')) return list();
    const kids = childHandles(parentId);
    let prev = null;
    let next = null;
    for (let i = 0; i < kids.length; i++) {
      if (kids[i] === childId) {
        prev = i > 0 ? wrapNode(kids[i - 1]) : null;
        next = i + 1 < kids.length ? wrapNode(kids[i + 1]) : null;
      }
    }
    return queueRecord('childList', parentId, null, null, null, [wrapNode(childId)], prev, next);
  }

  // 被插入的节点：文档片段插入的是它的子节点（先从片段移除），其余节点先从旧父节点移除。
  function prepareInsertion(childId) {
    const out = { __proto__: null, added: null, removals: list() };
    if (registrationCount === 0) return out;
    if (nodeTypeOf(childId) === 11) {
      const kids = childHandles(childId);
      out.added = wrapHandles(kids);
      if (kids.length > 0 && anyInterest(childId, 'childList')) {
        out.removals = queueRecord('childList', childId, null, null, null, wrapHandles(kids), null, null);
      }
    } else {
      out.added = [wrapNode(childId)];
      const oldParent = reflectApply(raw.getParent, native, [childId]);
      if (oldParent >= 0) out.removals = queueRemoval(oldParent, childId);
    }
    return out;
  }

  function failed(r) {
    return typeof r === 'string';
  }

  function concatMade(a, b) {
    const out = list();
    for (let i = 0; i < a.length; i++) listPush(out, a[i]);
    for (let i = 0; i < b.length; i++) listPush(out, b[i]);
    return out;
  }

  native.setAttr = function setAttr(id, name, value, entries) {
    // 同值写入不改变排版快照，不置脏（jQuery 等库常反复写同一个 class / style）。
    const before = reflectApply(raw.getAttr, native, [id, name]);
    // 可见字符串相同的简写也可能来自不同的实时列表。直接写属性则清除旧列表。
    if (before !== value || entries !== undefined ||
        (asciiLower(name) === 'style' && before !== null && sIndexOf(before, 'transition') !== -1)) touch(id);
    let made = null;
    if (registrationCount > 0 && anyInterest(id, 'attributes', name)) {
      made = queueRecord('attributes', id, name, before, null, null, null, null);
    }
    try {
      return reflectApply(raw.setAttr, native, entries === undefined ?
        [id, name, value] : [id, name, value, entries]);
    } catch (err) {
      if (made !== null) retract(made);
      throw err;
    } finally {
      pastNamesRecheck();
    }
  };

  native.removeAttr = function removeAttr(id, name) {
    const old = reflectApply(raw.getAttr, native, [id, name]);
    if (old !== null) touch(id);
    if (old !== null && registrationCount > 0 && anyInterest(id, 'attributes', name)) {
      queueRecord('attributes', id, name, old, null, null, null, null);
    }
    try {
      return reflectApply(raw.removeAttr, native, [id, name]);
    } finally {
      pastNamesRecheck();
    }
  };

  // 替换全部子节点（textContent / innerHTML 写入）：一条 childList 记录。被替换的旧子节点先包装
  // （标记为已暴露），Rust 侧就不会把它们回收，记录里的引用始终有效。`target` 是子节点真正被替换的
  // 节点：通常就是 id；对 <template> 写 innerHTML 时是它的模板内容（见 setInnerHtml）。
  function replaceAll(rawFn, id, value, target) {
    touch(target);
    pastNamesDetachingChildren(target);
    let removed = null;
    if (registrationCount > 0 && anyInterest(target, 'childList')) {
      removed = wrapHandles(childHandles(target));
    }
    const commit = prepareTraversalRemoval(target, -1, -1);
    const r = reflectApply(rawFn, native, [id, value]);
    if (commit && !failed(r)) commit();
    if (removed !== null && !failed(r)) {
      const added = wrapHandles(childHandles(target));
      if (added.length > 0 || removed.length > 0) {
        queueRecord('childList', target, null, null, added, removed, null, null);
      }
    }
    pastNamesRecheck();
    return r;
  }

  native.setText = function setText(id, value) {
    const type = registrationCount > 0 ? nodeTypeOf(id) : 0;
    if (type === 3 || type === 8 || type === 7) {
      touch(id);
      let made = null;
      if (anyInterest(id, 'characterData')) {
        const old = reflectApply(raw.getText, native, [id]);
        made = queueRecord('characterData', id, null, old, null, null, null, null);
      }
      try {
        return reflectApply(raw.setText, native, [id, value]);
      } catch (err) {
        if (made !== null) retract(made);
        throw err;
      }
    }
    return replaceAll(raw.setText, id, value, id);
  };

  // HTML §4.12.3 / DOM Parsing：对 <template> 写 innerHTML 时，「替换全部」作用在模板内容
  // （template.content）上，所以 MutationObserver 记录的 target 是模板内容片段，不是模板本身
  // （Blink `Element::setInnerHTML` → `ReplaceChildrenWithFragment(content())`）。观察模板本身
  // （哪怕带 subtree）收不到记录：模板内容不是模板的后代。
  native.setInnerHtml = function setInnerHtml(id, html) {
    let target = id;
    if (registrationCount > 0 && nodeTypeOf(id) === 1 && tagOf(wrapNode(id)) === 'template') {
      const content = domResult(native.templateContent(id));
      if (content >= 0) target = content;
    }
    return replaceAll(raw.setInnerHtml, id, html, target);
  };

  function insertWith(rawFn, args, parentId, childId) {
    // 插入到文档里，或把节点从文档里移走（移动到游离子树）都会改变排版。
    touch(parentId);
    touch(childId);
    // 插入已有父节点的节点先把它从原处摘下（文档片段只交出子节点，片段自身不在任何表单里）。
    pastNamesDetaching(childId);
    const prep = prepareInsertion(childId);
    let made = list();
    if (prep.added !== null && prep.added.length > 0 && anyInterest(parentId, 'childList')) {
      made = queueRecord('childList', parentId, null, null, prep.added, null, null, null);
    }
    let r;
    try {
      const commit = prepareTraversalRemoval(-1, childId, -1);
      r = reflectApply(rawFn, native, args);
      if (commit && !failed(r)) commit();
    } catch (err) {
      retract(concatMade(prep.removals, made));
      throw err;
    }
    if (failed(r)) retract(concatMade(prep.removals, made));
    else if (prep.added !== null) fillSiblings(made, parentId, prep.added);
    pastNamesRecheck();
    return r;
  }

  native.appendChild = function appendChild(parentId, childId) {
    return insertWith(raw.appendChild, [parentId, childId], parentId, childId);
  };

  native.insertBefore = function insertBefore(parentId, childId, refId) {
    return insertWith(raw.insertBefore, [parentId, childId, refId], parentId, childId);
  };

  native.removeChild = function removeChild(parentId, childId) {
    touch(parentId);
    pastNamesDetaching(childId);
    const made = registrationCount > 0 ? queueRemoval(parentId, childId) : list();
    const commit = prepareTraversalRemoval(-1, -1, childId);
    const r = reflectApply(raw.removeChild, native, [parentId, childId]);
    if (commit && !failed(r)) commit();
    if (failed(r)) retract(made);
    pastNamesRecheck();
    return r;
  };

  native.replaceChild = function replaceChild(parentId, newId, oldId) {
    touch(parentId);
    touch(newId);
    pastNamesDetaching(oldId);
    pastNamesDetaching(newId);
    let made = list();
    let prep = { __proto__: null, added: null, removals: list() };
    if (registrationCount > 0) {
      prep = prepareInsertion(newId);
      if (anyInterest(parentId, 'childList')) {
        const kids = childHandles(parentId);
        let prev = null;
        let next = null;
        for (let i = 0; i < kids.length; i++) {
          if (kids[i] === oldId) {
            prev = i > 0 && kids[i - 1] !== newId ? wrapNode(kids[i - 1]) : null;
            next = i + 1 < kids.length && kids[i + 1] !== newId ? wrapNode(kids[i + 1]) : null;
          }
        }
        made = queueRecord('childList', parentId, null, null, prep.added, [wrapNode(oldId)], prev, next);
      }
    }
    const commit = prepareTraversalRemoval(-1, newId, oldId);
    const r = reflectApply(raw.replaceChild, native, [parentId, newId, oldId]);
    if (commit && !failed(r)) commit();
    if (failed(r)) retract(concatMade(prep.removals, made));
    pastNamesRecheck();
    return r;
  };

  function observerStateOf(self) {
    const st = self !== null && typeof self === 'object' ? weakMapGet(observerState, self) : undefined;
    if (st === undefined) throw new NativeTypeError('Illegal invocation');
    return st;
  }

  class MutationObserver {
    constructor(callback) {
      if (typeof callback !== 'function') {
        throw new NativeTypeError(
          "Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'.");
      }
      weakMapSet(observerState, this, {
        __proto__: null, callback, registrations: list(), records: list(), active: false,
      });
    }
    observe(target, init) {
      const st = observerStateOf(this);
      const nodeId = idOf(target, 'target');
      const o = init === undefined || init === null ? {} : init;
      let childList = NativeBoolean(o.childList);
      let attributes = o.attributes === undefined ? undefined : NativeBoolean(o.attributes);
      let characterData = o.characterData === undefined ? undefined : NativeBoolean(o.characterData);
      const attributeOldValue = o.attributeOldValue === undefined ? undefined : NativeBoolean(o.attributeOldValue);
      const characterDataOldValue =
        o.characterDataOldValue === undefined ? undefined : NativeBoolean(o.characterDataOldValue);
      let filter = null;
      if (o.attributeFilter !== undefined) {
        filter = list();
        const src = o.attributeFilter;
        const n = src.length >>> 0;
        for (let i = 0; i < n; i++) listPush(filter, str(src[i]));
      }
      if (attributes === undefined && (attributeOldValue !== undefined || filter !== null)) attributes = true;
      if (characterData === undefined && characterDataOldValue !== undefined) characterData = true;
      if (!childList && !attributes && !characterData) {
        throw new NativeTypeError(
          "Failed to execute 'observe' on 'MutationObserver': The options object must set at least " +
          "one of 'attributes', 'characterData', or 'childList' to true.");
      }
      if (attributeOldValue && attributes === false) {
        throw new NativeTypeError(
          "Failed to execute 'observe' on 'MutationObserver': The options object may only set " +
          "'attributeOldValue' to true when 'attributes' is true or not present.");
      }
      if (filter !== null && attributes === false) {
        throw new NativeTypeError(
          "Failed to execute 'observe' on 'MutationObserver': The options object may only set " +
          "'attributeFilter' when 'attributes' is true or not present.");
      }
      if (characterDataOldValue && characterData === false) {
        throw new NativeTypeError(
          "Failed to execute 'observe' on 'MutationObserver': The options object may only set " +
          "'characterDataOldValue' to true when 'characterData' is true or not present.");
      }
      const options = {
        __proto__: null,
        childList,
        attributes: NativeBoolean(attributes),
        characterData: NativeBoolean(characterData),
        subtree: NativeBoolean(o.subtree),
        attributeOldValue: NativeBoolean(attributeOldValue),
        characterDataOldValue: NativeBoolean(characterDataOldValue),
        attributeFilter: filter,
      };
      // 同一节点再次 observe 替换原选项（规范）。
      for (let i = 0; i < st.registrations.length; i++) {
        if (st.registrations[i].nodeId === nodeId) {
          st.registrations[i].options = options;
          return;
        }
      }
      listPush(st.registrations, { __proto__: null, nodeId, options });
      registrationCount++;
      if (!st.active) {
        st.active = true;
        listPush(observers, this);
      }
    }
    disconnect() {
      const st = observerStateOf(this);
      registrationCount -= st.registrations.length;
      st.registrations.length = 0;
      st.records.length = 0;
    }
    takeRecords() {
      const st = observerStateOf(this);
      const out = toArray(st.records);
      st.records.length = 0;
      return out;
    }
  }

  // =====================================================================================
  // 2. 几何：与排版引擎联动（CSSOM View）
  // =====================================================================================
  class DOMRectReadOnly {
    constructor(x, y, width, height) {
      this.x = x === undefined ? 0 : +x;
      this.y = y === undefined ? 0 : +y;
      this.width = width === undefined ? 0 : +width;
      this.height = height === undefined ? 0 : +height;
    }
    get top() {
      return mathMin(this.y, this.y + this.height);
    }
    get left() {
      return mathMin(this.x, this.x + this.width);
    }
    get right() {
      return mathMax(this.x, this.x + this.width);
    }
    get bottom() {
      return mathMax(this.y, this.y + this.height);
    }
    toJSON() {
      return {
        x: this.x, y: this.y, width: this.width, height: this.height,
        top: this.top, right: this.right, bottom: this.bottom, left: this.left,
      };
    }
    static fromRect(r) {
      const o = r || {};
      return new this(o.x, o.y, o.width, o.height);
    }
  }
  class DOMRect extends DOMRectReadOnly {}

  function rectList(rects) {
    const out = new NativeArray(rects.length);
    for (let i = 0; i < rects.length; i++) out[i] = rects[i];
    defineMethod(out, 'item', function item(i) {
      return i >= 0 && i < this.length ? this[i] : null;
    });
    return out;
  }

  // CSSOM View §5。独立解析的文档没有视口。只接收当前文档源元素的句柄，
  // 即使命中的是嵌入内容，也不在这里跨进子窗口。
  function elementsAt(doc, x, y, firstOnly) {
    if (jsonParse(native.getNodeInfoJson(thisId(doc))).nodeType !== 9) {
      throw new NativeTypeError('Illegal invocation');
    }
    x = +x;
    if (!numberIsFinite(x)) throw new NativeTypeError('Non-finite x');
    y = +y;
    if (!numberIsFinite(y)) throw new NativeTypeError('Non-finite y');
    if (doc !== documentNode || x < 0 || y < 0) return [];
    const epoch = currentEpoch();
    return wrapIdList(native.elementsAtJson(x, y, firstOnly, epoch, animationState(epoch)));
  }
  defineMethod(documentProto, 'elementFromPoint', function elementFromPoint(x, y) {
    const matches = elementsAt(this, x, y, true);
    return matches.length ? matches[0] : null;
  });
  defineMethod(documentProto, 'elementsFromPoint', function elementsFromPoint(x, y) {
    return elementsAt(this, x, y, false);
  });

  function geometryOf(el) {
    const epoch = currentEpoch();
    return jsonParse(native.layoutGeometryJson(thisId(el), epoch, animationState(epoch)));
  }

  function viewport() {
    const epoch = currentEpoch();
    return jsonParse(native.viewportJson(epoch, animationState(epoch)));
  }

  // Blink `SnapSizeToPixel`：尺寸按「终点取整 − 起点取整」对齐像素网格。
  function snap(size, pos) {
    return mathRound(pos + size) - mathRound(pos);
  }

  function isRootElement(el) {
    return el === documentNode.documentElement;
  }

  function isBodyElement(el) {
    return el === documentNode.body;
  }

  // 行内非替换盒：client* 为 0（CSSOM View）。
  function isInlineBox(g) {
    return g.display === 'inline' || g.display === 'ruby' || g.display === 'ruby-text';
  }

  function parentElementOf(el) {
    const p = wrapNullable(reflectApply(raw.getParent, native, [thisId(el)]));
    return p !== null && p.nodeType === 1 ? p : null;
  }

  // offsetParent（CSSOM View §6.1；body 未定位时偏移相对文档，同 Blink）。
  function offsetParentOf(el, g) {
    if (!g.has_box || isRootElement(el) || isBodyElement(el) || g.position === 'fixed') return null;
    const selfStatic = g.position === 'static';
    let cur = parentElementOf(el);
    while (cur !== null) {
      const cg = geometryOf(cur);
      if (cg.position !== 'static') return cur;
      if (isBodyElement(cur)) return cur;
      const tag = tagOf(cur);
      if (selfStatic && (tag === 'td' || tag === 'th' || tag === 'table')) return cur;
      cur = parentElementOf(cur);
    }
    return null;
  }

  // 从 el 沿包含块链走到 stop（含 stop；stop 为 null 时走到根元素之前），累加途经滚动容器的
  // 滚动偏移。几何是滚动后的视口坐标（布局位置 − 各级滚动容器的偏移），offset* 却是布局位置：
  // Blink `LayoutBoxModelObject::AdjustedPositionRelativeTo` 只累加各级盒的 PhysicalLocation，
  // 不扣任何滚动偏移（offsetParent 自身是滚动容器时同样不扣），所以要把这些偏移加回去。
  function scrollShift(el, g, stop) {
    let x = 0;
    let y = 0;
    let cur = el;
    let cg = g;
    while (cg.position !== 'fixed') {
      let next = parentElementOf(cur);
      if (cg.position === 'absolute') {
        while (next !== null && next !== stop && !isRootElement(next) && geometryOf(next).position === 'static') {
          next = parentElementOf(next);
        }
      }
      // 根元素的滚动就是视口滚动，由调用方按视口另算。
      if (next === null || isRootElement(next)) break;
      const ng = geometryOf(next);
      x += ng.scroll_offset[0];
      y += ng.scroll_offset[1];
      if (next === stop) break;
      cur = next;
      cg = ng;
    }
    return [x, y];
  }

  // (offsetParent, 未取整的 left / top)。
  function offsetInfo(el) {
    const g = geometryOf(el);
    if (!g.has_box) return { __proto__: null, g, parent: null, left: 0, top: 0 };
    const parent = offsetParentOf(el, g);
    const shift = scrollShift(el, g, parent);
    let left = g.rect.x + shift[0];
    let top = g.rect.y + shift[1];
    if (parent !== null && !(isBodyElement(parent) && geometryOf(parent).position === 'static')) {
      const pg = geometryOf(parent);
      left -= pg.rect.x + pg.border[3];
      top -= pg.rect.y + pg.border[0];
    } else if (g.position !== 'fixed') {
      // 相对文档（offsetParent 为 null 或未定位的 body）：几何是视口坐标，加回视口滚动位置。
      const vs = viewportScroll().scroll;
      left += vs[0];
      top += vs[1];
    }
    return { __proto__: null, g, parent, left, top };
  }

  defineMethod(elementProto, 'getBoundingClientRect', function getBoundingClientRect() {
    const g = geometryOf(this);
    if (!g.has_box) return new DOMRect(0, 0, 0, 0);
    // 变换之后的包围盒（offset* / client* 用 g.rect，即变换之前的布局盒）。
    return new DOMRect(g.client_rect.x, g.client_rect.y, g.client_rect.width, g.client_rect.height);
  });

  defineMethod(elementProto, 'getClientRects', function getClientRects() {
    const g = geometryOf(this);
    if (!g.has_box) return rectList([]);
    const src = g.fragments.length > 0 ? g.fragments : [g.client_rect];
    const out = new NativeArray(src.length);
    for (let i = 0; i < src.length; i++) out[i] = new DOMRect(src[i].x, src[i].y, src[i].width, src[i].height);
    return rectList(out);
  });

  defineAccessor(elementProto, 'offsetParent', function () {
    const g = geometryOf(this);
    return offsetParentOf(this, g);
  });
  defineAccessor(elementProto, 'offsetLeft', function () {
    return mathRound(offsetInfo(this).left);
  });
  defineAccessor(elementProto, 'offsetTop', function () {
    return mathRound(offsetInfo(this).top);
  });
  defineAccessor(elementProto, 'offsetWidth', function () {
    const info = offsetInfo(this);
    return info.g.has_box ? snap(info.g.rect.width, info.left) : 0;
  });
  defineAccessor(elementProto, 'offsetHeight', function () {
    const info = offsetInfo(this);
    return info.g.has_box ? snap(info.g.rect.height, info.top) : 0;
  });
  defineAccessor(elementProto, 'clientTop', function () {
    const g = geometryOf(this);
    return g.has_box && !isInlineBox(g) ? mathRound(g.border[0]) : 0;
  });
  defineAccessor(elementProto, 'clientLeft', function () {
    const g = geometryOf(this);
    return g.has_box && !isInlineBox(g) ? mathRound(g.border[3]) : 0;
  });
  // Blink `LayoutBox::ClientWidth` / `ClientHeight`：内边距盒扣掉滚动条与 scrollbar-gutter 稳定槽
  // （`ComputeScrollbarsInternal`，横排的槽在左右、竖排的在上下），负值取 0；再按
  // `PixelSnappedClientWidth` 以「边框盒起点 + clientLeft / clientTop」对齐像素。
  defineAccessor(elementProto, 'clientWidth', function () {
    if (isRootElement(this)) return viewport()[0];
    const g = geometryOf(this);
    if (!g.has_box || isInlineBox(g)) return 0;
    const w = mathMax(0, g.rect.width - g.border[1] - g.border[3] - g.scrollbar[1] - g.scrollbar[3]);
    return snap(w, g.rect.x + g.border[3]);
  });
  defineAccessor(elementProto, 'clientHeight', function () {
    if (isRootElement(this)) return viewport()[1];
    const g = geometryOf(this);
    if (!g.has_box || isInlineBox(g)) return 0;
    const h = mathMax(0, g.rect.height - g.border[0] - g.border[2] - g.scrollbar[0] - g.scrollbar[2]);
    return snap(h, g.rect.y + g.border[0]);
  });
  // 滚动元素（document.scrollingElement）的 scrollWidth / scrollHeight 是视口的可滚动溢出：
  // 视口尺寸加上视口滚动区间的跨度（与 window.scrollTo 的夹取同一口径）。
  defineAccessor(elementProto, 'scrollWidth', function () {
    if (isViewportScroller(this)) {
      const r = viewportScroll().range[0];
      return mathRound(viewport()[0] + r[1] - r[0]);
    }
    const g = geometryOf(this);
    if (!g.has_box) return 0;
    const w = snap(g.scroll_width, g.rect.x + g.border[3]);
    return isRootElement(this) ? mathMax(w, viewport()[0]) : w;
  });
  defineAccessor(elementProto, 'scrollHeight', function () {
    if (isViewportScroller(this)) {
      const r = viewportScroll().range[1];
      return mathRound(viewport()[1] + r[1] - r[0]);
    }
    const g = geometryOf(this);
    if (!g.has_box) return 0;
    const h = snap(g.scroll_height, g.rect.y + g.border[0]);
    return isRootElement(this) ? mathMax(h, viewport()[1]) : h;
  });

  // 元素与视口的滚动位置（CSSOM View §7）。偏移记在 Rust 侧的 DOM 上（ScriptDom::set_scroll_offset /
  // set_viewport_scroll），序列化进排版快照，引擎据此平移被滚动的内容并在容器的裁剪内绘制
  // （fl_engine scroll_offset.rs），所以写入会影响画面，也影响后代的 getBoundingClientRect。
  // 读取取引擎夹取后的值（内容变短后偏移随之收回，同 Blink ClampScrollOffsetAfterLayout）。
  //
  // 取值区间按 Blink 的 scroll origin 语义由引擎给出（g.scroll_range / 视口的 range）：滚动原点在
  // 右侧的容器（横排 RTL、vertical-rl）scrollLeft 取 [−溢出, 0]，竖排 RTL 的 scrollTop 取 [−溢出, 0]，
  // 其余取 [0, 溢出]。不是滚动容器（overflow 为 visible / clip，或 overflow 已传播给视口的根元素 /
  // body）时区间为 0，写入无效。
  //
  // 视口：document.scrollingElement（标准模式为根元素；怪异模式为 body）的 scrollTop / scrollLeft
  // 就是视口滚动位置，与 window.scrollX / scrollY / scrollTo 同一份状态。
  function isScrollContainer(g, axis) {
    const v = g.overflow[axis];
    return v === 'hidden' || v === 'scroll' || v === 'auto';
  }
  function clampToRange(range, value) {
    const v = +value;
    if (v !== v) return 0;
    return mathMax(range[0], mathMin(v, range[1]));
  }
  function clampScroll(g, axis, value) {
    if (!g.has_box || !isScrollContainer(g, axis)) return 0;
    return clampToRange(g.scroll_range[axis], value);
  }
  function viewportScroll() {
    const epoch = currentEpoch();
    return jsonParse(native.viewportScrollJson(epoch, animationState(epoch)));
  }

  // ---- scroll 事件（HTML「更新渲染」的 run the scroll steps）----
  // 滚动位置真正改变时，把目标（元素，或视口滚动时的 Document）记进待派发列表（同一目标只记一次）；
  // 下一帧在 requestAnimationFrame 回调之前派发：元素上的 scroll 不冒泡，Document 上的冒泡到 window。
  // 虚拟时钟里「下一帧」是最早到期的 rAF 回调（dom_shim.js 的 invokeTimer 在触发 rAF 回调前调用
  // runScrollSteps）；没有待触发的 rAF 时，由 16 ms 后的一次帧任务派发（与 rAF 的帧间隔一致）。
  // 派发前先取出整张列表：监听器里再滚动，事件留到再下一帧。
  /* HOST_STATIC_SCROLL */
  const pendingScrollTargets = list();
  let scrollFrameTimer = 0;
  const shimSetTimeout = global.setTimeout;
  const shimClearTimeout = global.clearTimeout;
  function queueScrollEvent(target) {
    for (let i = 0; i < pendingScrollTargets.length; i++) {
      if (pendingScrollTargets[i] === target) return;
    }
    listPush(pendingScrollTargets, target);
    if (scrollFrameTimer === 0) {
      scrollFrameTimer = reflectApply(shimSetTimeout, global, [function scrollFrame() {
        scrollFrameTimer = 0;
        runScrollSteps();
      }, 16]);
    }
  }
  function runScrollSteps() {
    if (scrollFrameTimer !== 0) {
      reflectApply(shimClearTimeout, global, [scrollFrameTimer]);
      scrollFrameTimer = 0;
    }
    if (pendingScrollTargets.length === 0) return;
    const targets = toArray(pendingScrollTargets);
    pendingScrollTargets.length = 0;
    for (let i = 0; i < targets.length; i++) {
      const target = targets[i];
      const ev = new Event('scroll', { bubbles: target === documentNode });
      try {
        reflectApply(originalDispatch, target, [ev]);
      } catch (err) {
        reportError(err);
      }
    }
  }

  function setScroll(el, axis, value) {
    const g = geometryOf(el);
    const next = clampScroll(g, axis, value);
    if (next === g.scroll_offset[axis]) return;
    const x = axis === 0 ? next : g.scroll_offset[0];
    const y = axis === 1 ? next : g.scroll_offset[1];
    native.setScrollOffset(thisId(el), x, y);
    invalidateLayout();
    queueScrollEvent(el);
  }
  // 视口滚动：缺省的轴保持原值（window.scrollTo({ top }) 不动 scrollX）。
  function setViewportScroll(x, y) {
    const vs = viewportScroll();
    const nx = x === undefined ? vs.scroll[0] : clampToRange(vs.range[0], x);
    const ny = y === undefined ? vs.scroll[1] : clampToRange(vs.range[1], y);
    if (nx === vs.scroll[0] && ny === vs.scroll[1]) return;
    native.setViewportScroll(nx, ny);
    invalidateLayout();
    queueScrollEvent(documentNode);
  }

  /* HOST_END_STATIC_SCROLL */
  // Blink Document::scrollingElement：标准模式为根元素；怪异模式为 body（body 自身可滚动时为 null）。
  function scrollingElementOf(doc) {
    if (doc !== documentNode) return doc.documentElement;
    if (doc.compatMode !== 'BackCompat') return doc.documentElement;
    const body = doc.body;
    if (body === null) return null;
    const g = geometryOf(body);
    return isScrollContainer(g, 0) || isScrollContainer(g, 1) ? null : body;
  }
  function isViewportScroller(el) {
    return el === scrollingElementOf(documentNode);
  }

  defineAccessor(elementProto, 'scrollLeft', function () {
    thisId(this);
    if (isViewportScroller(this)) return viewportScroll().scroll[0];
    return geometryOf(this).scroll_offset[0];
  }, function (v) {
    thisId(this);
    if (isViewportScroller(this)) {
      setViewportScroll(v, undefined);
      return;
    }
    setScroll(this, 0, v);
  });
  defineAccessor(elementProto, 'scrollTop', function () {
    thisId(this);
    if (isViewportScroller(this)) return viewportScroll().scroll[1];
    return geometryOf(this).scroll_offset[1];
  }, function (v) {
    thisId(this);
    if (isViewportScroller(this)) {
      setViewportScroll(undefined, v);
      return;
    }
    setScroll(this, 1, v);
  });
  // CSSOM View：scrollTo / scroll 的参数是坐标对或 ScrollToOptions；非有限值按 0（normalize non-finite）。
  function finiteOr0(v) {
    const n = +v;
    return numberIsFinite(n) ? n : 0;
  }
  /* HOST_STATIC_SCROLL */
  function scrollArgs(x, y, nargs) {
    // 一个参数时按 ScrollToOptions 字典转换（undefined / null 是空字典），两个参数时是坐标对。
    if (nargs === 0 || (nargs === 1 && (x === undefined || x === null))) {
      return { __proto__: null, left: undefined, top: undefined };
    }
    if (nargs === 1 && (typeof x === 'object' || typeof x === 'function')) {
      return {
        __proto__: null,
        left: x.left === undefined ? undefined : finiteOr0(x.left),
        top: x.top === undefined ? undefined : finiteOr0(x.top),
      };
    }
    if (nargs === 1) {
      throw new NativeTypeError("Failed to execute 'scrollTo': parameter 1 ('options') is not an object.");
    }
    return { __proto__: null, left: finiteOr0(x), top: finiteOr0(y) };
  }
  function elementScrollTo(x, y) {
    const a = scrollArgs(x, y, arguments.length);
    if (a.left !== undefined) this.scrollLeft = a.left;
    if (a.top !== undefined) this.scrollTop = a.top;
  }
  defineMethod(elementProto, 'scrollTo', elementScrollTo);
  defineMethod(elementProto, 'scroll', elementScrollTo);
  defineMethod(elementProto, 'scrollBy', function scrollBy(x, y) {
    const a = scrollArgs(x, y, arguments.length);
    if (a.left !== undefined) this.scrollLeft = this.scrollLeft + a.left;
    if (a.top !== undefined) this.scrollTop = this.scrollTop + a.top;
  });
  defineMethod(elementProto, 'scrollIntoView', function scrollIntoView() {
    thisId(this);
  });

  /* HOST_END_STATIC_SCROLL */
  // 视口：尺寸取布局提供者的视口，滚动位置取引擎夹取后的视口滚动（window.scrollX / scrollY）。
  defineAccessor(global, 'innerWidth', () => viewport()[0], undefined);
  defineAccessor(global, 'innerHeight', () => viewport()[1], undefined);
  defineAccessor(global, 'outerWidth', () => viewport()[0], undefined);
  defineAccessor(global, 'outerHeight', () => viewport()[1], undefined);
  for (const name of ['scrollX', 'pageXOffset']) {
    defineAccessor(global, name, () => viewportScroll().scroll[0], undefined);
  }
  for (const name of ['scrollY', 'pageYOffset']) {
    defineAccessor(global, name, () => viewportScroll().scroll[1], undefined);
  }
  for (const name of ['screenX', 'screenY', 'screenLeft', 'screenTop']) {
    defineAccessor(global, name, () => 0, undefined);
  }
  // 设备像素比取宿主给出的渲染设备像素比（Chromium：deviceScaleFactor × 页面缩放，参考端不缩放）。
  defineGlobal('devicePixelRatio', devicePixelRatio);
  /* HOST_VIEWPORT */
  /* HOST_STATIC_SCROLL */
  function windowScrollTo(x, y) {
    const a = scrollArgs(x, y, arguments.length);
    if (a.left === undefined && a.top === undefined) return;
    setViewportScroll(a.left, a.top);
  }
  defineGlobal('scrollTo', windowScrollTo);
  defineGlobal('scroll', function scroll(x, y) {
    return reflectApply(windowScrollTo, this, arguments);
  });
  defineGlobal('scrollBy', function scrollBy(x, y) {
    const a = scrollArgs(x, y, arguments.length);
    const vs = viewportScroll();
    setViewportScroll(
      a.left === undefined ? undefined : vs.scroll[0] + a.left,
      a.top === undefined ? undefined : vs.scroll[1] + a.top,
    );
  });
  /* HOST_END_STATIC_SCROLL */
  defineGlobal('screen', {
    get width() { return viewport()[0]; },
    get height() { return viewport()[1]; },
    get availWidth() { return viewport()[0]; },
    get availHeight() { return viewport()[1]; },
    colorDepth: 24,
    pixelDepth: 24,
  });

  // matchMedia：媒体查询求值交给排版引擎（style::media，全仓唯一的一份实现；环境与样式级联同一个
  // MediaEnv），经原生桥 matchMedia 调布局提供者（layout_bridge.rs 的 LayoutProvider::match_media）。
  class MediaQueryList extends EventTarget {
    /* HOST_QUERY_FIELDS */
    constructor(token, media) {
      super();
      if (token !== recordToken) throw new NativeTypeError('Illegal constructor');
      /* HOST_QUERY_INIT */
      this.onchange = null;
      /* HOST_QUERY */
    }
    get media() {
      return this._media /* HOST_QUERY_TEXT */;
    }
    get matches() {
      return native.matchMedia(this._media /* HOST_QUERY_SOURCE */);
    }
    addListener(fn) {
      this.addEventListener('change', fn);
    }
    removeListener(fn) {
      this.removeEventListener('change', fn);
    }
  }
  defineGlobal('matchMedia', function matchMedia(query) {
    /* HOST_QUERY_ARGUMENT */
    return new MediaQueryList(recordToken, str(query));
  });

  // =====================================================================================
  // 3. getComputedStyle：活的只读 CSSStyleDeclaration
  // =====================================================================================
  function cssNameFromProp(prop) {
    if (prop === 'cssFloat') return 'float';
    if (sSlice(prop, 0, 2) === '--') return prop;
    let s = prop;
    let prefix = '';
    const c6 = s.length > 6 ? sCharCodeAt(s, 6) : 0;
    if ((sSlice(s, 0, 6) === 'webkit' || sSlice(s, 0, 6) === 'Webkit') && c6 >= 65 && c6 <= 90) {
      prefix = '-webkit-';
      s = sSlice(s, 6);
    } else if (sSlice(s, 0, 3) === 'Moz' || (sSlice(s, 0, 3) === 'moz' && s.length > 3 &&
      sCharCodeAt(s, 3) >= 65 && sCharCodeAt(s, 3) <= 90)) {
      prefix = '-moz-';
      s = sSlice(s, 3);
    } else if (sSlice(s, 0, 2) === 'ms' && s.length > 2 && sCharCodeAt(s, 2) >= 65 && sCharCodeAt(s, 2) <= 90) {
      prefix = '-ms-';
      s = sSlice(s, 2);
    }
    let out = '';
    for (let i = 0; i < s.length; i++) {
      const c = sCharCodeAt(s, i);
      if (c >= 65 && c <= 90) {
        out += (i === 0 && prefix !== '' ? '' : '-') + stringFromCharCode(c + 32);
      } else {
        out += stringFromCharCode(c);
      }
    }
    return prefix + out;
  }

  function normalizeCssName(name) {
    const s = sTrim(str(name));
    if (sSlice(s, 0, 2) === '--') return s;
    const key = asciiLower(s);
    if (sSlice(key, 0, 8) === '-webkit-') {
      const rest = sSlice(key, 8);
      // CSSOM 中别名、优先级、删除与枚举都使用同一个长属性槽位。
      if (rest === 'appearance' || rest === 'text-size-adjust') return rest;
      if (rest === 'transition' || (arrayIncludes(transitionFields, rest) && rest !== 'transition-behavior')) return rest;
    }
    return key;
  }

  function isIndexKey(prop) {
    if (typeof prop !== 'string' || prop === '') return false;
    for (let i = 0; i < prop.length; i++) {
      const c = sCharCodeAt(prop, i);
      if (c < 48 || c > 57) return false;
    }
    return prop.length === 1 || sCharCodeAt(prop, 0) !== 48;
  }

  function computedKeys(names) {
    const keys = list();
    for (let i = 0; i < names.length; i++) listPush(keys, names[i]);
    return keys;
  }

  // Rust 侧回 `{values, longhands}`：values 含长属性与由它们序列化的简写（margin、border、
  // font、flex……，Blink ComputedStyleUtils 的规则），longhands 是枚举顺序（只列长属性）。
  function createComputedStyle(nodeId) {
    const cache = { __proto__: null, epoch: -1, animations: '', map: null, names: null, keys: null };
    function current() {
      const epoch = currentEpoch();
      const animations = animationState(epoch);
      if (cache.epoch !== epoch || cache.animations !== animations) {
        const reply = jsonParse(native.getComputedStyleJson(nodeId, epoch, animations));
        const m = reply.values;
        objectSetProto(m, null);
        cache.map = m;
        cache.names = reply.longhands;
        cache.keys = null;
        cache.epoch = epoch;
        cache.animations = animations;
      }
      return cache.map;
    }
    function keys() {
      current();
      if (cache.keys === null) cache.keys = computedKeys(cache.names);
      return cache.keys;
    }
    function getPropertyValue(name) {
      const m = current();
      const key = normalizeCssName(name);
      return objectHasOwn(m, key) ? m[key] : '';
    }
    const readonly = () => {
      throw new DOMException(
        "Failed to execute 'setProperty' on 'CSSStyleDeclaration': These styles are computed, and " +
        'therefore are read-only.', 'NoModificationAllowedError');
    };
    const target = {
      getPropertyValue,
      getPropertyPriority() {
        return '';
      },
      item(i) {
        const k = keys();
        const n = i >>> 0;
        return n < k.length ? k[n] : '';
      },
      get length() {
        return keys().length;
      },
      get cssText() {
        return '';
      },
      setProperty: readonly,
      removeProperty: readonly,
      parentRule: null,
    };
    return new NativeProxy(target, {
      __proto__: null,
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) return reflectGet(obj, prop, receiver);
        if (isIndexKey(prop)) {
          const k = keys();
          const n = +prop;
          return n < k.length ? k[n] : undefined;
        }
        return getPropertyValue(cssNameFromProp(prop));
      },
      set(obj, prop) {
        if (typeof prop === 'symbol' || prop in obj) return false;
        readonly();
        return false;
      },
      has(obj, prop) {
        return typeof prop === 'string' || prop in obj;
      },
    });
  }

  defineGlobal('getComputedStyle', function getComputedStyle(el, pseudo) {
    const id = idOf(el, 'elt');
    // 伪元素（::before / ::after）没有单独的级联结果：按所属元素的值返回（已知限制）。
    void pseudo;
    return createComputedStyle(id);
  });

  // =====================================================================================
  // 4. 行内 style：CSSStyleDeclaration（优先级、cssText、item / length、厂商前缀）
  // =====================================================================================
  // 按分号切分声明，引号与括号内的分号不切（`url("data:…;base64,…")`）。
  function eachDeclaration(s, accept) {
    let start = 0;
    let depth = 0;
    let quote = 0;
    for (let i = 0; i < s.length; i++) {
      const c = sCharCodeAt(s, i);
      if (quote !== 0) {
        if (c === 92) i++;
        else if (c === quote) quote = 0;
      } else if (c === 34 || c === 39) {
        quote = c;
      } else if (c === 40) {
        depth++;
      } else if (c === 41) {
        if (depth > 0) depth--;
      } else if (c === 59 && depth === 0) {
        accept(sSlice(s, start, i));
        start = i + 1;
      }
    }
    accept(sSlice(s, start));
  }

  // 过渡按长属性保存。指定值保留毫秒，直到计算样式时才按秒表示。
  const transitionFields = ['transition-property', 'transition-duration', 'transition-delay',
    'transition-timing-function', 'transition-behavior'];

  const boundaryFields = ['overscroll-behavior-x', 'overscroll-behavior-y'];

  function fieldsOf(name) {
    if (name === 'transition') return transitionFields;
    if (name === 'overscroll-behavior') return boundaryFields;
    return null;
  }

  function shorthandOf(name) {
    if (arrayIncludes(transitionFields, name)) return 'transition';
    if (arrayIncludes(boundaryFields, name)) return 'overscroll-behavior';
    return null;
  }

  function logicalBoundary(name) {
    return name === 'overscroll-behavior-inline' || name === 'overscroll-behavior-block';
  }

  function grouped(name) {
    return fieldsOf(name) !== null || shorthandOf(name) !== null || logicalBoundary(name);
  }

  function putDeclared(decls, name, value, important, fromText, pending) {
    if (fromText) {
      const prev = mapGet(decls, name);
      if (prev !== undefined && prev.important && !important) return;
      if (prev !== undefined) mapDelete(decls, name);
    } else if (logicalBoundary(name) || arrayIncludes(boundaryFields, name)) {
      // 重设某一轴时，必须越过与它竞争的逻辑或物理长属性。
      const logical = logicalBoundary(name);
      let seen = false;
      let reorder = false;
      mapForEach(decls, (_, k) => {
        if (k === name) seen = true;
        else if (seen && (logical ? arrayIncludes(boundaryFields, k) : logicalBoundary(k))) reorder = true;
      });
      if (reorder) mapDelete(decls, name);
    }
    mapSet(decls, name, { __proto__: null, value, important, pending });
  }

  function putInline(decls, name, value, important, fromText) {
    if (grouped(name)) {
      const parts = jsonParse(native.inlineParts(name, value));
      if (parts === null) return false;
      const pending = fieldsOf(name) !== null && sIndexOf(asciiLower(value), 'var(') !== -1;
      for (let i = 0; i < parts.length; i++) {
        putDeclared(decls, parts[i][0], parts[i][1], important, fromText, pending);
      }
    } else {
      const specified = native.specifiedValue(name, value);
      if (specified === '') return false;
      putDeclared(decls, name, specified, important, fromText, false);
    }
    return true;
  }

  function readInline(decls, name) {
    const fields = fieldsOf(name);
    if (fields === null) return mapGet(decls, name);
    const first = mapGet(decls, fields[0]);
    if (first === undefined) return undefined;
    const values = list();
    const compatible = arrayEvery(fields, (key) => {
      const d = mapGet(decls, key);
      if (d === undefined || d.important !== first.important || d.pending !== first.pending) return false;
      if (d.pending && d.value !== first.value) return false;
      listPush(values, d.value);
      return true;
    });
    if (!compatible) return undefined;
    const value = first.pending ? first.value : reflectApply(native.inlineText, native, values);
    if (value === '') return undefined;
    return { __proto__: null, value, important: first.important, pending: false };
  }

  function removeInline(decls, name) {
    const fields = fieldsOf(name);
    if (fields === null) return mapDelete(decls, name);
    let removed = false;
    arrayEach(fields, (key) => {
      if (mapDelete(decls, key)) removed = true;
    });
    return removed;
  }

  // 解析为有序声明表：name → { value, important }；同名后者覆盖前者，但普通声明不覆盖 !important。
  function parseStyleAttr(rawText, saved = null) {
    const decls = new NativeMap();
    if (rawText === null || rawText === '') return decls;
    eachDeclaration(str(rawText), (part) => {
      const colon = sIndexOf(part, ':');
      if (colon <= 0) return;
      const name = normalizeCssName(sSlice(part, 0, colon));
      let value = sTrim(sSlice(part, colon + 1));
      let important = false;
      const bang = styleBang(value, '!');
      if (bang >= 0 && asciiLower(sTrim(sSlice(value, bang + 1))) === 'important') {
        value = sTrim(sSlice(value, 0, bang));
        important = true;
      }
      if (name === '' || value === '') return;
      if (saved !== null && grouped(name)) return;
      putInline(decls, name, value, important, true);
    });
    if (saved === null) return decls;
    const live = new NativeMap();
    let index = 0;
    let next = 0;
    function restore() {
      while (next < saved.length && saved[next].index <= index) {
        const entry = saved[next++];
        mapSet(live, entry.name, entry);
        index++;
      }
    }
    mapForEach(decls, (d, name) => {
      restore();
      mapSet(live, name, d);
      index++;
    });
    restore();
    return live;
  }

  // Chromium 的序列化：`name: value;` 以空格连接，!important 写成 ` !important`。
  function serializeDecls(decls, entries) {
    const parts = list();
    const combined = { __proto__: null };
    let index = 0;
    mapForEach(decls, (d, name) => {
      const group = shorthandOf(name);
      if (entries !== undefined && (group !== null || logicalBoundary(name))) {
        listPush(entries, { __proto__: null, index, name, value: d.value,
          important: d.important, pending: d.pending });
      }
      index++;
      if (group !== null) {
        if (combined[group]) return;
        const pair = readInline(decls, group);
        if (pair !== undefined) {
          combined[group] = true;
          name = group;
          d = pair;
        }
      }
      listPush(parts, name + ': ' + (d.pending ? '' : d.value) + (d.important ? ' !important' : '') + ';');
    });
    return arrayJoin(parts, ' ');
  }

  function createInlineStyle(nodeId) {
    function read() {
      const raw = native.getAttr(nodeId, 'style');
      const saved = raw !== null && (sIndexOf(raw, 'transition') !== -1 ||
          sIndexOf(raw, 'overscroll-behavior') !== -1) ?
        jsonParse(native.getAttr(nodeId, 'style', true)) : null;
      return parseStyleAttr(raw, saved);
    }
    function write(decls) {
      const entries = list();
      const s = serializeDecls(decls, entries);
      if (s === '') {
        if (native.getAttr(nodeId, 'style') !== null) native.setAttr(nodeId, 'style', '');
      } else {
        native.setAttr(nodeId, 'style', s, entries.length ? jsonStringify(entries) : undefined);
      }
    }
    function names() {
      const out = list();
      mapForEach(read(), (_, name) => listPush(out, name));
      return out;
    }
    function getPropertyValue(name) {
      const d = readInline(read(), normalizeCssName(name));
      return d === undefined || d.pending ? '' : d.value;
    }
    function setProperty(name, value, priority) {
      const key = normalizeCssName(name);
      if (key === '') return;
      const v = value === null || value === undefined ? '' : sTrim(str(value));
      const prio = priority === undefined || priority === null ? '' : asciiLower(str(priority));
      if (prio !== '' && prio !== 'important') return;
      const decls = read();
      if (v === '') {
        if (!removeInline(decls, key)) return;
      } else if (!putInline(decls, key, v, prio === 'important', false)) {
        return;
      }
      write(decls);
    }
    function removeProperty(name) {
      const key = normalizeCssName(name);
      const decls = read();
      const d = readInline(decls, key);
      if (removeInline(decls, key)) write(decls);
      return d === undefined || d.pending ? '' : d.value;
    }
    const target = {
      get cssText() {
        return serializeDecls(read());
      },
      set cssText(val) {
        const s = val === null || val === undefined ? '' : str(val);
        write(parseStyleAttr(s));
      },
      get length() {
        return names().length;
      },
      item(i) {
        const n = names();
        const k = i >>> 0;
        return k < n.length ? n[k] : '';
      },
      getPropertyValue,
      getPropertyPriority(name) {
        const d = readInline(read(), normalizeCssName(name));
        return d !== undefined && d.important ? 'important' : '';
      },
      setProperty,
      removeProperty,
      parentRule: null,
    };
    return new NativeProxy(target, {
      __proto__: null,
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) return reflectGet(obj, prop, receiver);
        if (isIndexKey(prop)) {
          const n = names();
          const k = +prop;
          return k < n.length ? n[k] : undefined;
        }
        return getPropertyValue(cssNameFromProp(prop));
      },
      set(obj, prop, value, receiver) {
        if (typeof prop === 'symbol' || prop in obj) return reflectSet(obj, prop, value, receiver);
        if (isIndexKey(prop)) return false;
        setProperty(cssNameFromProp(prop), value, '');
        return true;
      },
      has(obj, prop) {
        return typeof prop === 'string' || prop in obj;
      },
    });
  }

  const inlineStyles = new NativeWeakMap();
  defineAccessor(elementProto, 'style', function () {
    const id = thisId(this);
    let s = weakMapGet(inlineStyles, this);
    if (s === undefined) {
      s = createInlineStyle(id);
      weakMapSet(inlineStyles, this, s);
    }
    return s;
  }, function (val) {
    const id = thisId(this);
    const s = val === null || val === undefined ? '' : str(val);
    if (s === '') native.removeAttr(id, 'style');
    else native.setAttr(id, 'style', s);
  });

  // =====================================================================================
  // 5. classList（DOMTokenList 有序集合语义）与 dataset
  // =====================================================================================
  function validateToken(token, method) {
    const s = str(token);
    if (s === '') {
      throw new DOMException(
        "Failed to execute '" + method + "' on 'DOMTokenList': The token provided must not be empty.",
        'SyntaxError');
    }
    if (hasAsciiSpace(s)) {
      throw new DOMException(
        "Failed to execute '" + method + "' on 'DOMTokenList': The token provided ('" + s +
        "') contains HTML space characters, which are not valid in tokens.", 'InvalidCharacterError');
    }
    return s;
  }

  // 「有序集合解析」：去重、保留首次出现的顺序。
  function tokenSet(id) {
    const rawClass = native.getAttr(id, 'class');
    const tokens = splitTokens(rawClass === null ? '' : rawClass);
    const out = list();
    for (let i = 0; i < tokens.length; i++) {
      let dup = false;
      for (let j = 0; j < out.length; j++) if (out[j] === tokens[i]) dup = true;
      if (!dup) listPush(out, tokens[i]);
    }
    return out;
  }

  function tokenIndex(l, t) {
    for (let i = 0; i < l.length; i++) if (l[i] === t) return i;
    return -1;
  }

  // 「更新步骤」：没有 class 属性且集合为空时不新建属性。
  function tokenUpdate(id, l) {
    if (native.getAttr(id, 'class') === null && l.length === 0) return;
    native.setAttr(id, 'class', arrayJoin(l, ' '));
  }

  const tokenListProto = DOMTokenList.prototype;
  defineAccessor(tokenListProto, 'length', function () {
    return tokenSet(tokenListId(this)).length;
  });
  defineAccessor(tokenListProto, 'value', function () {
    const v = native.getAttr(tokenListId(this), 'class');
    return v === null ? '' : v;
  }, function (v) {
    native.setAttr(tokenListId(this), 'class', str(v));
  });
  defineMethod(tokenListProto, 'item', function item(index) {
    const l = tokenSet(tokenListId(this));
    const i = index >>> 0;
    return i < l.length ? l[i] : null;
  });
  defineMethod(tokenListProto, 'contains', function contains(token) {
    return tokenIndex(tokenSet(tokenListId(this)), str(token)) >= 0;
  });
  defineMethod(tokenListProto, 'add', function add(...tokens) {
    const id = tokenListId(this);
    const checked = list();
    for (let i = 0; i < tokens.length; i++) listPush(checked, validateToken(tokens[i], 'add'));
    const l = tokenSet(id);
    for (let i = 0; i < checked.length; i++) if (tokenIndex(l, checked[i]) < 0) listPush(l, checked[i]);
    tokenUpdate(id, l);
  });
  defineMethod(tokenListProto, 'remove', function remove(...tokens) {
    const id = tokenListId(this);
    const checked = list();
    for (let i = 0; i < tokens.length; i++) listPush(checked, validateToken(tokens[i], 'remove'));
    const l = tokenSet(id);
    const kept = list();
    for (let i = 0; i < l.length; i++) if (tokenIndex(checked, l[i]) < 0) listPush(kept, l[i]);
    tokenUpdate(id, kept);
  });
  defineMethod(tokenListProto, 'toggle', function toggle(token, force) {
    const id = tokenListId(this);
    const t = validateToken(token, 'toggle');
    const l = tokenSet(id);
    const at = tokenIndex(l, t);
    if (at >= 0) {
      if (force === undefined || !force) {
        const kept = list();
        for (let i = 0; i < l.length; i++) if (i !== at) listPush(kept, l[i]);
        tokenUpdate(id, kept);
        return false;
      }
      return true;
    }
    if (force === undefined || force) {
      listPush(l, t);
      tokenUpdate(id, l);
      return true;
    }
    return false;
  });
  defineMethod(tokenListProto, 'replace', function replace(oldToken, newToken) {
    const id = tokenListId(this);
    const o = validateToken(oldToken, 'replace');
    const n = validateToken(newToken, 'replace');
    const l = tokenSet(id);
    const at = tokenIndex(l, o);
    if (at < 0) return false;
    const out = list();
    for (let i = 0; i < l.length; i++) {
      if (i === at) {
        if (tokenIndex(out, n) < 0) listPush(out, n);
      } else if (l[i] !== n || tokenIndex(out, n) < 0) {
        if (tokenIndex(out, l[i]) < 0) listPush(out, l[i]);
      }
    }
    tokenUpdate(id, out);
    return true;
  });
  defineMethod(tokenListProto, 'supports', function supports() {
    throw new NativeTypeError("DOMTokenList has no supported tokens.");
  });
  defineMethod(tokenListProto, 'toString', function toString() {
    const v = native.getAttr(tokenListId(this), 'class');
    return v === null ? '' : v;
  });
  defineMethod(tokenListProto, 'forEach', function forEach(fn, thisArg) {
    const l = tokenSet(tokenListId(this));
    for (let i = 0; i < l.length; i++) reflectApply(fn, thisArg, [l[i], i, this]);
  });
  defineMethod(tokenListProto, 'values', function values() {
    return reflectApply(arrayValues, toArray(tokenSet(tokenListId(this))), []);
  });
  defineMethod(tokenListProto, 'keys', function keys() {
    return reflectApply(arrayKeys, toArray(tokenSet(tokenListId(this))), []);
  });
  defineMethod(tokenListProto, 'entries', function entries() {
    return reflectApply(arrayEntries, toArray(tokenSet(tokenListId(this))), []);
  });
  defineMethod(tokenListProto, symbolIterator, tokenListProto.values);

  // dataset：data-* 属性与 camelCase 名字的互转（HTML §3.2.6.6），不经过 CSS 名字转换
  // （`data-float` 是 `dataset.float`，不是 `cssFloat`）。
  function hasDashLower(s) {
    for (let i = 0; i + 1 < s.length; i++) {
      const n = sCharCodeAt(s, i + 1);
      if (sCharCodeAt(s, i) === 45 && n >= 97 && n <= 122) return true;
    }
    return false;
  }
  function camelToData(s) {
    let out = 'data-';
    for (let i = 0; i < s.length; i++) {
      const c = sCharCodeAt(s, i);
      out += c >= 65 && c <= 90 ? '-' + stringFromCharCode(c + 32) : stringFromCharCode(c);
    }
    return out;
  }
  function dataToCamel(attrName) {
    let out = '';
    for (let i = 5; i < attrName.length; i++) {
      const c = sCharCodeAt(attrName, i);
      const n = i + 1 < attrName.length ? sCharCodeAt(attrName, i + 1) : -1;
      if (c === 45 && n >= 97 && n <= 122) {
        out += stringFromCharCode(n - 32);
        i++;
      } else {
        out += stringFromCharCode(c);
      }
    }
    return out;
  }
  function dataKeys(nodeId) {
    const pairs = jsonParse(native.getAttrsJson(nodeId));
    const keys = list();
    for (let i = 0; i < pairs.length; i++) {
      const k = pairs[i][0];
      if (sSlice(k, 0, 5) !== 'data-') continue;
      let upper = false;
      for (let j = 5; j < k.length; j++) {
        const c = sCharCodeAt(k, j);
        if (c >= 65 && c <= 90) upper = true;
      }
      if (!upper) listPush(keys, dataToCamel(k));
    }
    return keys;
  }
  function createDataset(nodeId) {
    const lookup = (prop) => {
      if (typeof prop !== 'string' || hasDashLower(prop)) return null;
      return native.getAttr(nodeId, camelToData(prop));
    };
    const setData = (prop, value) => {
      const name = str(prop);
      if (hasDashLower(name)) {
        throw new DOMException(
          "Failed to set a named property '" + name + "' on 'DOMStringMap': '" + name +
          "' is not a valid property name.", 'SyntaxError');
      }
      native.setAttr(nodeId, camelToData(name), str(value));
      return true;
    };
    return new NativeProxy({}, {
      __proto__: null,
      get(_, prop) {
        if (typeof prop === 'symbol') return undefined;
        const v = lookup(prop);
        return v === null ? undefined : v;
      },
      set(_, prop, value) {
        if (typeof prop === 'symbol') return false;
        return setData(prop, value);
      },
      defineProperty(_, prop, desc) {
        if (typeof prop === 'symbol' || !desc || !('value' in desc)) return false;
        return setData(prop, desc.value);
      },
      deleteProperty(_, prop) {
        if (typeof prop === 'symbol' || hasDashLower(prop)) return true;
        native.removeAttr(nodeId, camelToData(prop));
        return true;
      },
      has(_, prop) {
        return lookup(prop) !== null;
      },
      ownKeys() {
        return dataKeys(nodeId);
      },
      getOwnPropertyDescriptor(_, prop) {
        const v = lookup(prop);
        if (v === null) return undefined;
        return { __proto__: null, value: v, writable: true, enumerable: true, configurable: true };
      },
    });
  }
  const datasets = new NativeWeakMap();
  defineAccessor(elementProto, 'dataset', function () {
    const id = thisId(this);
    let d = weakMapGet(datasets, this);
    if (d === undefined) {
      d = createDataset(id);
      weakMapSet(datasets, this, d);
    }
    return d;
  });

  // =====================================================================================
  // 6. 属性反射、表单控件状态与 DOM 便捷方法
  // =====================================================================================
  function reflectString(proto, prop, attr) {
    defineAccessor(proto, prop, function () {
      const v = native.getAttr(thisId(this), attr);
      return v === null ? '' : v;
    }, function (v) {
      native.setAttr(thisId(this), attr, str(v));
    });
  }
  function reflectBool(proto, prop, attr) {
    defineAccessor(proto, prop, function () {
      return native.hasAttr(thisId(this), attr);
    }, function (v) {
      const id = thisId(this);
      if (v) native.setAttr(id, attr, '');
      else native.removeAttr(id, attr);
    });
  }
  function parseHtmlInteger(v) {
    if (v === null) return null;
    let s = v;
    let i = 0;
    while (i < s.length && isAsciiSpace(sCharCodeAt(s, i))) i++;
    let sign = 1;
    if (i < s.length && (sCharCodeAt(s, i) === 45 || sCharCodeAt(s, i) === 43)) {
      if (sCharCodeAt(s, i) === 45) sign = -1;
      i++;
    }
    let n = 0;
    let digits = 0;
    while (i < s.length) {
      const c = sCharCodeAt(s, i);
      if (c < 48 || c > 57) break;
      n = n * 10 + (c - 48);
      digits++;
      i++;
    }
    return digits === 0 ? null : sign * n;
  }
  function reflectLong(proto, prop, attr, fallback, min) {
    defineAccessor(proto, prop, function () {
      const n = parseHtmlInteger(native.getAttr(thisId(this), attr));
      const d = typeof fallback === 'function' ? fallback(this) : fallback;
      if (n === null || n > 2147483647 || n < -2147483648) return d;
      if (min !== undefined && n < min) return d;
      return n;
    }, function (v) {
      native.setAttr(thisId(this), attr, str(NativeNumber(v) | 0));
    });
  }

  for (const [prop, attr] of [
    ['title', 'title'], ['lang', 'lang'], ['dir', 'dir'], ['name', 'name'], ['alt', 'alt'],
    ['rel', 'rel'], ['target', 'target'], ['placeholder', 'placeholder'], ['htmlFor', 'for'],
    ['accessKey', 'accesskey'], ['download', 'download'], ['hreflang', 'hreflang'],
    ['media', 'media'], ['autocomplete', 'autocomplete'], ['inputMode', 'inputmode'],
    ['max', 'max'], ['min', 'min'], ['step', 'step'], ['pattern', 'pattern'], ['wrap', 'wrap'],
    ['action', 'action'], ['method', 'method'], ['enctype', 'enctype'], ['content', 'content'],
    ['httpEquiv', 'http-equiv'], ['charset', 'charset'], ['coords', 'coords'], ['shape', 'shape'],
    ['abbr', 'abbr'], ['scope', 'scope'], ['headers', 'headers'], ['dateTime', 'datetime'],
    ['cite', 'cite'], ['useMap', 'usemap'], ['srcset', 'srcset'], ['sizes', 'sizes'],
    ['poster', 'poster'], ['preload', 'preload'], ['kind', 'kind'], ['srclang', 'srclang'],
    ['align', 'align'], ['bgColor', 'bgcolor'], ['color', 'color'], ['face', 'face'],
  ]) {
    reflectString(htmlProto, prop, attr);
  }
  for (const [prop, attr] of [
    ['hidden', 'hidden'], ['multiple', 'multiple'], ['readOnly', 'readonly'],
    ['required', 'required'], ['autofocus', 'autofocus'], ['noValidate', 'novalidate'],
    ['defaultChecked', 'checked'], ['defaultSelected', 'selected'], ['reversed', 'reversed'],
    ['controls', 'controls'], ['loop', 'loop'], ['muted', 'muted'], ['autoplay', 'autoplay'],
    ['noWrap', 'nowrap'], ['isMap', 'ismap'], ['inert', 'inert'], ['draggable', 'draggable'],
  ]) {
    reflectBool(htmlProto, prop, attr);
  }
  reflectLong(htmlProto, 'colSpan', 'colspan', 1, 1);
  reflectLong(htmlProto, 'rowSpan', 'rowspan', 1, 0);
  reflectLong(htmlProto, 'maxLength', 'maxlength', -1, 0);
  reflectLong(htmlProto, 'minLength', 'minlength', -1, 0);
  reflectLong(htmlProto, 'size', 'size', (el) => (tagOf(el) === 'select' ? 0 : 20), 1);
  reflectLong(htmlProto, 'cols', 'cols', 20, 1);
  reflectLong(htmlProto, 'rows', 'rows', (el) => (tagOf(el) === 'textarea' ? 2 : 0), 1);
  reflectLong(htmlProto, 'start', 'start', 1);
  reflectLong(htmlProto, 'span', 'span', 1, 1);
  // tabIndex：可聚焦元素缺省 0，其余 -1。
  reflectLong(htmlProto, 'tabIndex', 'tabindex', (el) => {
    const t = tagOf(el);
    if (t === 'input' || t === 'select' || t === 'textarea' || t === 'button' || t === 'iframe' ||
      t === 'summary') return 0;
    if ((t === 'a' || t === 'area') && native.hasAttr(thisId(el), 'href')) return 0;
    return -1;
  });
  reflectLong(htmlProto, 'width', 'width', 0, 0);
  reflectLong(htmlProto, 'height', 'height', 0, 0);
  defineAccessor(htmlProto, 'defaultValue', function () {
    const id = thisId(this);
    if (tagOf(this) === 'textarea') return native.getText(id);
    const v = native.getAttr(id, 'value');
    return v === null ? '' : v;
  }, function (v) {
    const id = thisId(this);
    if (tagOf(this) === 'textarea') domResult(native.setText(id, str(v)));
    else native.setAttr(id, 'value', str(v));
  });
  defineAccessor(elementProto, 'localName', function () {
    return sToLower(thisId(this) >= 0 ? this.tagName : '');
  });
  defineAccessor(elementProto, 'prefix', () => null);
  defineAccessor(htmlProto, 'isContentEditable', () => false);
  defineAccessor(htmlProto, 'contentEditable', () => 'inherit', () => {});

  // 表单控件：选项 / 选中状态与属性同步（与现有 checked / value 的「属性即状态」模型一致）。
  function optionsOf(select) {
    return wrapIdList(native.queryAllJson(thisId(select), 'option'));
  }
  function optionValue(opt) {
    const v = native.getAttr(thisId(opt), 'value');
    return v === null ? stripCollapse(native.getText(thisId(opt))) : v;
  }
  function stripCollapse(s) {
    let out = '';
    let space = false;
    for (let i = 0; i < s.length; i++) {
      const c = sCharCodeAt(s, i);
      if (isAsciiSpace(c)) {
        space = out !== '';
      } else {
        if (space) out += ' ';
        space = false;
        out += stringFromCharCode(c);
      }
    }
    return out;
  }
  // 选项是否被禁用：自身 disabled，或父 optgroup disabled（HTML §4.10.10 option「disabled」）。
  function optionDisabled(opt) {
    const id = thisId(opt);
    if (native.hasAttr(id, 'disabled')) return true;
    const parent = parentElementOf(opt);
    return parent !== null && tagOf(parent) === 'optgroup' && native.hasAttr(thisId(parent), 'disabled');
  }
  // HTML §4.10.7「selectedness setting algorithm」：单选且显示尺寸为 1 时，多个选中取最后一个，
  // 没有选中则取第一个未禁用的选项；multiple 取第一个选中项。
  function selectedIndexOf(select) {
    const opts = optionsOf(select);
    const multiple = native.hasAttr(thisId(select), 'multiple');
    if (multiple) {
      for (let i = 0; i < opts.length; i++) if (native.hasAttr(thisId(opts[i]), 'selected')) return i;
      return -1;
    }
    for (let i = opts.length - 1; i >= 0; i--) if (native.hasAttr(thisId(opts[i]), 'selected')) return i;
    const size = parseHtmlInteger(native.getAttr(thisId(select), 'size'));
    if (size !== null && size > 1) return -1;
    for (let i = 0; i < opts.length; i++) if (!optionDisabled(opts[i])) return i;
    return -1;
  }
  function selectIndex(select, index) {
    const opts = optionsOf(select);
    for (let i = 0; i < opts.length; i++) {
      const oid = thisId(opts[i]);
      if (i === index) native.setAttr(oid, 'selected', '');
      else if (native.hasAttr(oid, 'selected')) native.removeAttr(oid, 'selected');
    }
  }
  defineAccessor(htmlProto, 'options', function () {
    return tagOf(this) === 'select' ? optionsOf(this) : undefined;
  });
  defineAccessor(htmlProto, 'selectedOptions', function () {
    if (tagOf(this) !== 'select') return undefined;
    const opts = optionsOf(this);
    const out = list();
    for (let i = 0; i < opts.length; i++) if (opts[i].selected) listPush(out, opts[i]);
    return toArray(out);
  });
  defineAccessor(htmlProto, 'selectedIndex', function () {
    return tagOf(this) === 'select' ? selectedIndexOf(this) : undefined;
  }, function (v) {
    if (tagOf(this) === 'select') selectIndex(this, NativeNumber(v) | 0);
  });
  defineAccessor(htmlProto, 'selected', function () {
    if (tagOf(this) !== 'option') return native.hasAttr(thisId(this), 'selected');
    if (native.hasAttr(thisId(this), 'selected')) return true;
    const sel = this.closest('select');
    if (sel === null) return false;
    return optionsOf(sel)[selectedIndexOf(sel)] === this;
  }, function (v) {
    const id = thisId(this);
    if (tagOf(this) === 'option' && v) {
      const sel = this.closest('select');
      if (sel !== null && !native.hasAttr(thisId(sel), 'multiple')) {
        const opts = optionsOf(sel);
        for (let i = 0; i < opts.length; i++) {
          if (opts[i] !== this && native.hasAttr(thisId(opts[i]), 'selected')) {
            native.removeAttr(thisId(opts[i]), 'selected');
          }
        }
      }
    }
    if (v) native.setAttr(id, 'selected', '');
    else native.removeAttr(id, 'selected');
  });
  defineAccessor(htmlProto, 'index', function () {
    if (tagOf(this) !== 'option') return undefined;
    const sel = this.closest('select');
    if (sel === null) return 0;
    const opts = optionsOf(sel);
    for (let i = 0; i < opts.length; i++) if (opts[i] === this) return i;
    return 0;
  });
  defineAccessor(htmlProto, 'label', function () {
    const id = thisId(this);
    const v = native.getAttr(id, 'label');
    if (v !== null) return v;
    return tagOf(this) === 'option' ? stripCollapse(native.getText(id)) : '';
  }, function (v) {
    native.setAttr(thisId(this), 'label', str(v));
  });
  // value：select 取选中项的值；option 缺省取文本；textarea 取文本；checkbox / radio 缺省 "on"。
  // 快照模型「属性 / 文本即状态」：textarea 的值写成元素文本，排版引擎据此画出当前内容。
  const elementValue = objectGetOwnPropertyDescriptor(elementProto, 'value');
  // 写控件值的唯一入口：IDL value 写入与宿主驱动的输入（dom_shim.js dispatchValue）都经这里。
  function setControlValue(el, v) {
    const t = tagOf(el);
    if (t === 'select') {
      const want = str(v);
      const opts = optionsOf(el);
      let hit = -1;
      for (let i = 0; i < opts.length; i++) if (hit < 0 && optionValue(opts[i]) === want) hit = i;
      selectIndex(el, hit);
      return;
    }
    if (t === 'textarea') {
      domResult(native.setText(thisId(el), str(v)));
      return;
    }
    reflectApply(elementValue.set, el, [v]);
  }
  defineAccessor(htmlProto, 'value', function () {
    const id = thisId(this);
    const t = tagOf(this);
    if (t === 'select') {
      const i = selectedIndexOf(this);
      return i < 0 ? '' : optionValue(optionsOf(this)[i]);
    }
    if (t === 'option') return optionValue(this);
    if (t === 'textarea') return native.getText(id);
    if (t === 'input' && !native.hasAttr(id, 'value')) {
      const type = asciiLower(this.type);
      if (type === 'checkbox' || type === 'radio') return 'on';
    }
    return reflectApply(elementValue.get, this, []);
  }, function (v) {
    setControlValue(this, v);
  });
  defineAccessor(htmlProto, 'text', function () {
    return native.getText(thisId(this));
  }, function (v) {
    domResult(native.setText(thisId(this), v === null || v === undefined ? '' : str(v)));
  });
  defineAccessor(htmlProto, 'form', function () {
    const t = tagOf(this);
    if (t !== 'input' && t !== 'select' && t !== 'textarea' && t !== 'button' && t !== 'fieldset' &&
      t !== 'output' && t !== 'object' && t !== 'label' && t !== 'option' && t !== 'legend') return undefined;
    const fid = native.getAttr(thisId(this), 'form');
    if (fid !== null) {
      const f = documentNode.getElementById(fid);
      return f !== null && tagOf(f) === 'form' ? f : null;
    }
    const f = this.parentElement === null ? null : this.parentElement.closest('form');
    return f;
  });
  // HTML §4.10.3 / §4.10.15：form.elements 是 HTMLFormControlsCollection，fieldset.elements 是
  // HTMLCollection，都是活的且每次返回同一个对象（dom_shim.js 的 controlCollection）。
  defineAccessor(htmlProto, 'elements', function () {
    const t = tagOf(this);
    if (t !== 'form' && t !== 'fieldset') return undefined;
    return controlCollection(thisId(this), t === 'fieldset');
  });
  defineMethod(htmlProto, 'submit', function submit() {
    thisId(this);
  });
  defineMethod(htmlProto, 'reset', function reset() {
    thisId(this);
  });
  defineMethod(htmlProto, 'checkValidity', function checkValidity() {
    thisId(this);
    return true;
  });
  defineMethod(htmlProto, 'reportValidity', function reportValidity() {
    thisId(this);
    return true;
  });
  defineMethod(htmlProto, 'select', function select() {
    thisId(this);
  });
  defineMethod(htmlProto, 'setSelectionRange', function setSelectionRange() {
    thisId(this);
  });
  defineAccessor(htmlProto, 'indeterminate', function () {
    thisId(this);
    return false;
  }, function () {});
  // 关联的 label 控件（HTML §4.10.4）。
  function labeledControl(label) {
    const forId = native.getAttr(thisId(label), 'for');
    let control = null;
    if (forId !== null) {
      control = documentNode.getElementById(forId);
    } else {
      const all = label.querySelectorAll('button, input, meter, output, progress, select, textarea');
      for (let i = 0; i < all.length && control === null; i++) {
        if (!(tagOf(all[i]) === 'input' && inputType(all[i]) === 'hidden')) control = all[i];
      }
    }
    if (control === null) return null;
    const t = tagOf(control);
    if (t === 'input' && asciiLower(control.type) === 'hidden') return null;
    if (t !== 'button' && t !== 'input' && t !== 'meter' && t !== 'output' && t !== 'progress' &&
      t !== 'select' && t !== 'textarea') return null;
    return control;
  }
  defineAccessor(htmlProto, 'control', function () {
    return tagOf(this) === 'label' ? labeledControl(this) : undefined;
  });

  // ---- 节点便捷方法（ParentNode / ChildNode / Element）----
  function nodesToNode(args, method) {
    if (args.length === 1 && !(args[0] !== null && typeof args[0] === 'object' && weakIsNode(args[0]))) {
      return documentNode.createTextNode(str(args[0]));
    }
    if (args.length === 1) return args[0];
    const frag = documentNode.createDocumentFragment();
    for (let i = 0; i < args.length; i++) {
      const a = args[i];
      const n = a !== null && typeof a === 'object' && weakIsNode(a) ? a : documentNode.createTextNode(str(a));
      reflectApply(originalAppendChild, frag, [n]);
    }
    void method;
    return frag;
  }
  function weakIsNode(v) {
    try {
      idOf(v);
      return true;
    } catch (_) {
      return false;
    }
  }
  function parentOf(node) {
    return wrapNullable(reflectApply(raw.getParent, native, [thisId(node)]));
  }
  function childList(node) {
    return wrapIdList(native.getChildNodesJson(thisId(node)));
  }
  const parentNodeMixin = {
    append(...nodes) {
      thisId(this);
      if (nodes.length === 0) return;
      reflectApply(originalAppendChild, this, [nodesToNode(nodes, 'append')]);
    },
    prepend(...nodes) {
      thisId(this);
      if (nodes.length === 0) return;
      const first = childList(this)[0];
      reflectApply(originalInsertBefore, this, [nodesToNode(nodes, 'prepend'), first === undefined ? null : first]);
    },
    replaceChildren(...nodes) {
      const id = thisId(this);
      const node = nodes.length === 0 ? null : nodesToNode(nodes, 'replaceChildren');
      domResult(native.setText(id, ''));
      if (node !== null) reflectApply(originalAppendChild, this, [node]);
    },
  };
  for (const proto of [elementProto, documentProto, fragmentProto]) {
    defineMethod(proto, 'append', parentNodeMixin.append);
    defineMethod(proto, 'prepend', parentNodeMixin.prepend);
    defineMethod(proto, 'replaceChildren', parentNodeMixin.replaceChildren);
    defineAccessor(proto, 'childElementCount', function () {
      return jsonParse(native.getChildrenJson(thisId(this))).length;
    });
  }
  for (const proto of [documentProto]) {
    defineAccessor(proto, 'children', function () {
      return wrapIdList(native.getChildrenJson(thisId(this)));
    });
    defineAccessor(proto, 'firstElementChild', function () {
      const c = wrapIdList(native.getChildrenJson(thisId(this)));
      return c.length > 0 ? c[0] : null;
    });
    defineAccessor(proto, 'lastElementChild', function () {
      const c = wrapIdList(native.getChildrenJson(thisId(this)));
      return c.length > 0 ? c[c.length - 1] : null;
    });
  }
  // 「viable sibling」：插入的参照节点不能是被插入的节点本身（DOM §4.2.8）。
  function viableSibling(node, nodes, dir) {
    let cur = dir < 0 ? node.previousSibling : node.nextSibling;
    while (cur !== null) {
      let inList = false;
      for (let i = 0; i < nodes.length; i++) if (nodes[i] === cur) inList = true;
      if (!inList) return cur;
      cur = dir < 0 ? cur.previousSibling : cur.nextSibling;
    }
    return null;
  }
  const childNodeMixin = {
    before(...nodes) {
      const parent = parentOf(this);
      if (parent === null) return;
      const prev = viableSibling(this, nodes, -1);
      const node = nodesToNode(nodes, 'before');
      const ref = prev === null ? childList(parent)[0] : prev.nextSibling;
      reflectApply(originalInsertBefore, parent, [node, ref === undefined ? null : ref]);
    },
    after(...nodes) {
      const parent = parentOf(this);
      if (parent === null) return;
      const next = viableSibling(this, nodes, 1);
      reflectApply(originalInsertBefore, parent, [nodesToNode(nodes, 'after'), next]);
    },
    replaceWith(...nodes) {
      const parent = parentOf(this);
      if (parent === null) return;
      const next = viableSibling(this, nodes, 1);
      const node = nodesToNode(nodes, 'replaceWith');
      if (parentOf(this) === parent) {
        parent.replaceChild(node, this);
      } else {
        reflectApply(originalInsertBefore, parent, [node, next]);
      }
    },
  };
  for (const proto of [elementProto, Text.prototype, Comment.prototype]) {
    defineMethod(proto, 'before', childNodeMixin.before);
    defineMethod(proto, 'after', childNodeMixin.after);
    defineMethod(proto, 'replaceWith', childNodeMixin.replaceWith);
  }
  defineMethod(elementProto, 'toggleAttribute', function toggleAttribute(name, force) {
    const id = thisId(this);
    const n = asciiLower(str(name));
    const has = native.hasAttr(id, n);
    if (has) {
      if (force === undefined || !force) {
        native.removeAttr(id, n);
        return false;
      }
      return true;
    }
    if (force === undefined || force) {
      native.setAttr(id, n, '');
      return true;
    }
    return false;
  });
  defineMethod(elementProto, 'getAttributeNames', function getAttributeNames() {
    const pairs = jsonParse(native.getAttrsJson(thisId(this)));
    const out = new NativeArray(pairs.length);
    for (let i = 0; i < pairs.length; i++) out[i] = pairs[i][0];
    return out;
  });
  defineMethod(elementProto, 'hasAttributes', function hasAttributes() {
    return jsonParse(native.getAttrsJson(thisId(this))).length > 0;
  });
  defineMethod(elementProto, 'getAttributeNS', function getAttributeNS(_, name) {
    return native.getAttr(thisId(this), str(name));
  });
  defineMethod(elementProto, 'setAttributeNS', function setAttributeNS(_, name, value) {
    native.setAttr(thisId(this), str(name), str(value));
  });
  defineMethod(elementProto, 'removeAttributeNS', function removeAttributeNS(_, name) {
    native.removeAttr(thisId(this), str(name));
  });
  defineMethod(elementProto, 'hasAttributeNS', function hasAttributeNS(_, name) {
    return native.hasAttr(thisId(this), str(name));
  });
  // 把 HTML 片段解析成文档片段（上下文元素决定解析模式，HTML §8.5 片段算法）。
  function fragmentFromHtml(contextTag, html) {
    const holder = documentNode.createElement(contextTag === '' ? 'body' : contextTag);
    domResult(native.setInnerHtml(thisId(holder), html));
    const frag = documentNode.createDocumentFragment();
    const kids = childList(holder);
    for (let i = 0; i < kids.length; i++) reflectApply(originalAppendChild, frag, [kids[i]]);
    return frag;
  }
  function insertAdjacent(el, where, node, method) {
    const w = asciiLower(str(where));
    if (w === 'beforebegin') {
      const parent = parentOf(el);
      if (parent === null || parent.nodeType === 9) return null;
      reflectApply(originalInsertBefore, parent, [node, el]);
      return node;
    }
    if (w === 'afterbegin') {
      const first = childList(el)[0];
      reflectApply(originalInsertBefore, el, [node, first === undefined ? null : first]);
      return node;
    }
    if (w === 'beforeend') {
      reflectApply(originalAppendChild, el, [node]);
      return node;
    }
    if (w === 'afterend') {
      const parent = parentOf(el);
      if (parent === null || parent.nodeType === 9) return null;
      reflectApply(originalInsertBefore, parent, [node, el.nextSibling]);
      return node;
    }
    throw new DOMException(
      "Failed to execute '" + method + "' on 'Element': The value provided ('" + str(where) +
      "') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.", 'SyntaxError');
  }
  defineMethod(elementProto, 'insertAdjacentHTML', function insertAdjacentHTML(where, html) {
    thisId(this);
    const w = asciiLower(str(where));
    let ctx = tagOf(this);
    if (w === 'beforebegin' || w === 'afterend') {
      const parent = parentOf(this);
      if (parent === null || parent.nodeType === 9) {
        throw new DOMException(
          "Failed to execute 'insertAdjacentHTML' on 'Element': The element has no parent.",
          'NoModificationAllowedError');
      }
      ctx = parent.nodeType === 1 ? tagOf(parent) : 'body';
    }
    if (ctx === 'html') ctx = 'body';
    insertAdjacent(this, where, fragmentFromHtml(ctx, str(html)), 'insertAdjacentHTML');
  });
  defineMethod(elementProto, 'insertAdjacentElement', function insertAdjacentElement(where, el) {
    thisId(this);
    idOf(el, 'element');
    return insertAdjacent(this, where, el, 'insertAdjacentElement');
  });
  defineMethod(elementProto, 'insertAdjacentText', function insertAdjacentText(where, text) {
    thisId(this);
    insertAdjacent(this, where, documentNode.createTextNode(str(text)), 'insertAdjacentText');
  });
  defineAccessor(elementProto, 'outerHTML', function () {
    return native.getOuterHtml(thisId(this));
  }, function (html) {
    thisId(this);
    const parent = parentOf(this);
    if (parent === null) return;
    if (parent.nodeType === 9) {
      throw new DOMException(
        "Failed to set the 'outerHTML' property on 'Element': This element's parent is of type " +
        "'#document', which is not an element node.", 'NoModificationAllowedError');
    }
    const ctx = parent.nodeType === 1 ? tagOf(parent) : 'body';
    parent.replaceChild(fragmentFromHtml(ctx, str(html)), this);
  });
  // innerText：未渲染时同 textContent；渲染中跳过 <script> / <style> 等不显示的内容（近似：
  // 不按 CSS 盒子插入换行，见文档已知限制）。设置时换行变成 <br>。
  defineAccessor(htmlProto, 'innerText', function () {
    const id = thisId(this);
    const text = native.getText(id);
    if (native.queryOne(id, 'script, style, template, noscript') < 0) return text;
    let out = '';
    const walk = (node) => {
      const kids = childList(node);
      for (let i = 0; i < kids.length; i++) {
        const k = kids[i];
        if (k.nodeType === 3) out += k.data;
        else if (k.nodeType === 1) {
          const t = tagOf(k);
          if (t === 'script' || t === 'style' || t === 'template' || t === 'noscript') continue;
          if (t === 'br') out += '\n';
          else walk(k);
        }
      }
    };
    walk(this);
    return out;
  }, function (v) {
    const id = thisId(this);
    const s = v === null || v === undefined ? '' : str(v);
    domResult(native.setText(id, ''));
    let start = 0;
    for (let i = 0; i <= s.length; i++) {
      const c = i < s.length ? sCharCodeAt(s, i) : -1;
      if (c === 10 || c === 13 || c === -1) {
        if (i > start) reflectApply(originalAppendChild, this, [documentNode.createTextNode(sSlice(s, start, i))]);
        if (c !== -1) {
          reflectApply(originalAppendChild, this, [documentNode.createElement('br')]);
          if (c === 13 && i + 1 < s.length && sCharCodeAt(s, i + 1) === 10) i++;
        }
        start = i + 1;
      }
    }
  });
  defineAccessor(htmlProto, 'outerText', function () {
    return this.innerText;
  });

  // ownerDocument：沿真实父链找到根，根是文档就是它（DOMParser / createHTMLDocument 的子文档），
  // 否则是主文档（脚本建的节点都属于主文档）。
  defineAccessor(nodeProto, 'ownerDocument', function () {
    let id = thisId(this);
    if (this.nodeType === 9) return null;
    for (;;) {
      const p = reflectApply(raw.getParent, native, [id]);
      if (p < 0) break;
      id = p;
    }
    const root = wrapNode(id);
    return root.nodeType === 9 ? root : documentNode;
  });
  defineMethod(nodeProto, 'getRootNode', function getRootNode() {
    let id = thisId(this);
    for (;;) {
      const p = reflectApply(raw.getParent, native, [id]);
      if (p < 0) break;
      id = p;
    }
    return wrapNode(id);
  });
  defineMethod(nodeProto, 'isSameNode', function isSameNode(other) {
    thisId(this);
    return this === other;
  });
  defineMethod(nodeProto, 'isEqualNode', function isEqualNode(other) {
    thisId(this);
    if (other === null || other === undefined) return false;
    idOf(other, 'otherNode');
    if (this.nodeType !== other.nodeType) return false;
    if (this.nodeType === 1) return native.getOuterHtml(thisId(this)) === native.getOuterHtml(thisId(other));
    if (this.nodeType === 3 || this.nodeType === 8) return this.nodeValue === other.nodeValue;
    return native.getInnerHtml(thisId(this)) === native.getInnerHtml(thisId(other));
  });
  defineMethod(nodeProto, 'normalize', function normalize() {
    thisId(this);
    const kids = childList(this);
    let run = null;
    for (let i = 0; i < kids.length; i++) {
      const k = kids[i];
      if (k.nodeType === 3) {
        if (k.data === '') {
          this.removeChild(k);
        } else if (run === null) {
          run = k;
        } else {
          run.data = run.data + k.data;
          this.removeChild(k);
        }
      } else {
        run = null;
        if (k.nodeType === 1) k.normalize();
      }
    }
  });
  defineAccessor(nodeProto, 'baseURI', () => 'about:blank');
  defineMethod(Text.prototype, 'splitText', function splitText(offset) {
    const id = thisId(this);
    const data = native.getText(id);
    const o = offset >>> 0;
    if (o > data.length) {
      throw new DOMException("Failed to execute 'splitText' on 'Text': The offset " + o +
        ' is larger than the Text node\'s length.', 'IndexSizeError');
    }
    const tail = documentNode.createTextNode(sSlice(data, o));
    domResult(native.setText(id, sSlice(data, 0, o)));
    const parent = parentOf(this);
    if (parent !== null) reflectApply(originalInsertBefore, parent, [tail, this.nextSibling]);
    return tail;
  });
  defineAccessor(Text.prototype, 'wholeText', function () {
    return native.getText(thisId(this));
  });
  for (const proto of [Text.prototype, Comment.prototype]) {
    defineMethod(proto, 'appendData', function appendData(s) {
      this.data = this.data + str(s);
    });
    defineMethod(proto, 'substringData', function substringData(offset, count) {
      return sSlice(this.data, offset >>> 0, (offset >>> 0) + (count >>> 0));
    });
    defineAccessor(proto, 'length', function () {
      return native.getText(thisId(this)).length;
    });
  }

  // ---- Document 扩展 ----
  defineMethod(documentProto, 'getElementsByName', function getElementsByName(name) {
    const out = list();
    const all = this.querySelectorAll('[name]');
    const want = str(name);
    for (let i = 0; i < all.length; i++) if (all[i].getAttribute('name') === want) listPush(out, all[i]);
    return toArray(out);
  });
  for (const [prop, sel] of [
    ['forms', 'form'], ['images', 'img'], ['links', 'a[href], area[href]'], ['scripts', 'script'],
    ['anchors', 'a[name]'], ['embeds', 'embed'], ['plugins', 'embed'],
  ]) {
    defineAccessor(documentProto, prop, function () {
      return this.querySelectorAll(sel);
    });
  }
  // document.title 由 dom_shim.js 实现（HTML §3.1.3，只取 title 元素的直接子文本），这里不重复。
  // cookie：沙箱里没有持久化；读为空串，写入忽略（不联网、不落盘）。
  defineAccessor(documentProto, 'cookie', () => '', () => {});
  defineAccessor(documentProto, 'hidden', () => false);
  defineAccessor(documentProto, 'visibilityState', () => 'visible');
  defineAccessor(documentProto, 'characterSet', () => 'UTF-8');
  defineAccessor(documentProto, 'charset', () => 'UTF-8');
  defineAccessor(documentProto, 'inputEncoding', () => 'UTF-8');
  defineAccessor(documentProto, 'contentType', () => 'text/html');
  defineAccessor(documentProto, 'URL', () => 'about:blank');
  defineAccessor(documentProto, 'documentURI', () => 'about:blank');
  defineAccessor(documentProto, 'referrer', () => '');
  defineAccessor(documentProto, 'domain', () => '', () => {});
  defineAccessor(documentProto, 'dir', function () {
    const root = this.documentElement;
    return root === null ? '' : root.dir;
  }, function (v) {
    const root = this.documentElement;
    if (root !== null) root.dir = v;
  });
  defineAccessor(documentProto, 'scrollingElement', function () {
    thisId(this);
    return scrollingElementOf(this);
  });
  defineMethod(documentProto, 'hasFocus', function hasFocus() {
    return true;
  });
  defineMethod(documentProto, 'importNode', function importNode(node, deep) {
    thisId(this);
    idOf(node, 'node');
    if (node.nodeType === 9) {
      throw new DOMException("Failed to execute 'importNode' on 'Document': The node provided is a document, which may not be imported.", 'NotSupportedError');
    }
    return reflectApply(originalCloneNode, node, [NativeBoolean(deep)]);
  });
  defineMethod(documentProto, 'adoptNode', function adoptNode(node) {
    thisId(this);
    idOf(node, 'node');
    if (node.nodeType === 9) {
      throw new DOMException("Failed to execute 'adoptNode' on 'Document': The node provided is a document, which may not be adopted.", 'NotSupportedError');
    }
    const parent = parentOf(node);
    if (parent !== null) parent.removeChild(node);
    return node;
  });

  // =====================================================================================
  // 7. 事件：子类、createEvent、AbortController、passive / signal、on* 处理器、激活行为
  // =====================================================================================
  for (const [name, value] of [['NONE', 0], ['CAPTURING_PHASE', 1], ['AT_TARGET', 2], ['BUBBLING_PHASE', 3]]) {
    objectDefineProperty(Event, name, { __proto__: null, value, enumerable: true });
    objectDefineProperty(eventProto, name, { __proto__: null, value, enumerable: true });
  }
  defineAccessor(eventProto, 'cancelBubble', function () {
    return NativeBoolean(this._stopped);
  }, function (v) {
    if (v) this._stopped = true;
  });
  defineAccessor(eventProto, 'returnValue', function () {
    return !this.defaultPrevented;
  }, function (v) {
    if (!v) this.preventDefault();
  });
  defineAccessor(eventProto, 'srcElement', function () {
    return this.target;
  });
  defineMethod(eventProto, 'composedPath', function composedPath() {
    const path = this._path;
    return path === undefined || path === null ? [] : toArray(path);
  });
  defineMethod(eventProto, 'initEvent', function initEvent(type, bubbles, cancelable) {
    if (this._dispatching) return;
    this.type = str(type);
    this.bubbles = NativeBoolean(bubbles);
    this.cancelable = NativeBoolean(cancelable);
    this.defaultPrevented = false;
    this._stopped = false;
    this._immediateStopped = false;
    this._initialized = true;
  });
  defineMethod(CustomEvent.prototype, 'initCustomEvent', function initCustomEvent(type, bubbles, cancelable, detail) {
    this.initEvent(type, bubbles, cancelable);
    this.detail = detail === undefined ? null : detail;
  });

  function initBool(o, k) {
    return NativeBoolean(o[k]);
  }
  function initNum(o, k, d) {
    const v = o[k];
    return v === undefined ? d : +v;
  }

  class UIEvent extends Event {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.view = o.view === undefined ? null : o.view;
      this.detail = initNum(o, 'detail', 0) | 0;
    }
  }
  class MouseEvent extends UIEvent {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.screenX = initNum(o, 'screenX', 0);
      this.screenY = initNum(o, 'screenY', 0);
      this.clientX = initNum(o, 'clientX', 0);
      this.clientY = initNum(o, 'clientY', 0);
      this.ctrlKey = initBool(o, 'ctrlKey');
      this.shiftKey = initBool(o, 'shiftKey');
      this.altKey = initBool(o, 'altKey');
      this.metaKey = initBool(o, 'metaKey');
      this.button = initNum(o, 'button', 0) | 0;
      this.buttons = initNum(o, 'buttons', 0) | 0;
      this.relatedTarget = o.relatedTarget === undefined ? null : o.relatedTarget;
      this.movementX = initNum(o, 'movementX', 0);
      this.movementY = initNum(o, 'movementY', 0);
    }
    get pageX() {
      return this.clientX;
    }
    get pageY() {
      return this.clientY;
    }
    get x() {
      return this.clientX;
    }
    get y() {
      return this.clientY;
    }
    get offsetX() {
      return this.clientX;
    }
    get offsetY() {
      return this.clientY;
    }
    // Blink MouseEvent::which：button + 1。
    get which() {
      return this.button + 1;
    }
    getModifierState(key) {
      const k = str(key);
      if (k === 'Control') return this.ctrlKey;
      if (k === 'Shift') return this.shiftKey;
      if (k === 'Alt') return this.altKey;
      if (k === 'Meta') return this.metaKey;
      return false;
    }
    initMouseEvent(type, bubbles, cancelable, view, detail, sx, sy, cx, cy, ctrl, alt, shift, meta, button, related) {
      this.initEvent(type, bubbles, cancelable);
      this.view = view === undefined ? null : view;
      this.detail = detail | 0;
      this.screenX = +sx || 0;
      this.screenY = +sy || 0;
      this.clientX = +cx || 0;
      this.clientY = +cy || 0;
      this.ctrlKey = NativeBoolean(ctrl);
      this.altKey = NativeBoolean(alt);
      this.shiftKey = NativeBoolean(shift);
      this.metaKey = NativeBoolean(meta);
      this.button = button | 0;
      this.relatedTarget = related === undefined ? null : related;
    }
  }
  class PointerEvent extends MouseEvent {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.pointerId = initNum(o, 'pointerId', 0);
      this.width = initNum(o, 'width', 1);
      this.height = initNum(o, 'height', 1);
      this.pressure = initNum(o, 'pressure', 0);
      this.tangentialPressure = initNum(o, 'tangentialPressure', 0);
      this.tiltX = initNum(o, 'tiltX', 0);
      this.tiltY = initNum(o, 'tiltY', 0);
      this.twist = initNum(o, 'twist', 0);
      this.pointerType = o.pointerType === undefined ? '' : str(o.pointerType);
      this.isPrimary = initBool(o, 'isPrimary');
    }
  }
  class WheelEvent extends MouseEvent {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.deltaX = initNum(o, 'deltaX', 0);
      this.deltaY = initNum(o, 'deltaY', 0);
      this.deltaZ = initNum(o, 'deltaZ', 0);
      this.deltaMode = initNum(o, 'deltaMode', 0) | 0;
    }
  }
  class KeyboardEvent extends UIEvent {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.key = o.key === undefined ? '' : str(o.key);
      this.code = o.code === undefined ? '' : str(o.code);
      this.location = initNum(o, 'location', 0) | 0;
      this.ctrlKey = initBool(o, 'ctrlKey');
      this.shiftKey = initBool(o, 'shiftKey');
      this.altKey = initBool(o, 'altKey');
      this.metaKey = initBool(o, 'metaKey');
      this.repeat = initBool(o, 'repeat');
      this.isComposing = initBool(o, 'isComposing');
      this.charCode = initNum(o, 'charCode', 0) | 0;
      this.keyCode = initNum(o, 'keyCode', 0) | 0;
    }
    get which() {
      return this.keyCode || this.charCode;
    }
    getModifierState(key) {
      return MouseEvent.prototype.getModifierState.call(this, key);
    }
  }
  class FocusEvent extends UIEvent {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.relatedTarget = o.relatedTarget === undefined ? null : o.relatedTarget;
    }
  }
  class InputEvent extends UIEvent {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.data = o.data === undefined ? null : o.data;
      this.inputType = o.inputType === undefined ? '' : str(o.inputType);
      this.isComposing = initBool(o, 'isComposing');
    }
  }
  class CompositionEvent extends UIEvent {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.data = o.data === undefined ? '' : str(o.data);
    }
  }
  class AnimationEvent extends Event {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.animationName = o.animationName === undefined ? '' : str(o.animationName);
      this.elapsedTime = initNum(o, 'elapsedTime', 0);
      this.pseudoElement = o.pseudoElement === undefined ? '' : str(o.pseudoElement);
    }
  }
  class TransitionEvent extends Event {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.propertyName = o.propertyName === undefined ? '' : str(o.propertyName);
      this.elapsedTime = initNum(o, 'elapsedTime', 0);
      this.pseudoElement = o.pseudoElement === undefined ? '' : str(o.pseudoElement);
    }
  }
  class StorageEvent extends Event {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.key = o.key === undefined ? null : o.key;
      this.oldValue = o.oldValue === undefined ? null : o.oldValue;
      this.newValue = o.newValue === undefined ? null : o.newValue;
      this.url = o.url === undefined ? '' : str(o.url);
      this.storageArea = o.storageArea === undefined ? null : o.storageArea;
    }
  }

  // document.createEvent：接口名大小写不敏感（DOM §4.5 的映射表）。
  const createEventTable = {
    __proto__: null,
    event: Event, events: Event, htmlevents: Event, svgevents: Event,
    customevent: CustomEvent, uievent: UIEvent, uievents: UIEvent,
    mouseevent: MouseEvent, mouseevents: MouseEvent, keyboardevent: KeyboardEvent,
    focusevent: FocusEvent, compositionevent: CompositionEvent, textevent: CompositionEvent,
    storageevent: StorageEvent, errorevent: ErrorEvent, animationevent: AnimationEvent,
    transitionevent: TransitionEvent, wheelevent: WheelEvent, pointerevent: PointerEvent,
  };
  defineMethod(documentProto, 'createEvent', function createEvent(name) {
    thisId(this);
    const Ctor = createEventTable[asciiLower(str(name))];
    if (Ctor === undefined) {
      throw new DOMException(
        "Failed to execute 'createEvent' on 'Document': The provided event type ('" + str(name) +
        "') is invalid.", 'NotSupportedError');
    }
    const ev = new Ctor('');
    ev._initialized = false;
    return ev;
  });

  // ---- AbortController / AbortSignal（AbortSignal.timeout 走虚拟定时器）----
  const signalToken = {};
  const signalState = new NativeWeakMap();
  function abortSignal(signal, reason) {
    const st = weakMapGet(signalState, signal);
    if (st === undefined || st.aborted) return;
    st.aborted = true;
    st.reason = reason === undefined
      ? new DOMException('signal is aborted without reason', 'AbortError')
      : reason;
    const algos = st.algorithms;
    st.algorithms = list();
    for (let i = 0; i < algos.length; i++) {
      try {
        algos[i]();
      } catch (err) {
        reportError(err);
      }
    }
    reflectApply(originalDispatch, signal, [new Event('abort')]);
  }
  class AbortSignal extends EventTarget {
    constructor(token) {
      super();
      if (token !== signalToken) throw new NativeTypeError('Illegal constructor');
      weakMapSet(signalState, this, { __proto__: null, aborted: false, reason: undefined, algorithms: list() });
    }
    get aborted() {
      const st = weakMapGet(signalState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      return st.aborted;
    }
    get reason() {
      const st = weakMapGet(signalState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      return st.reason;
    }
    throwIfAborted() {
      const st = weakMapGet(signalState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      if (st.aborted) throw st.reason;
    }
    static abort(reason) {
      const s = new AbortSignal(signalToken);
      abortSignal(s, reason);
      return s;
    }
    static timeout(ms) {
      const s = new AbortSignal(signalToken);
      const delay = +ms;
      if (!(delay >= 0) || !numberIsFinite(delay)) {
        throw new NativeTypeError("Failed to execute 'timeout' on 'AbortSignal': Value is outside the 'unsigned long long' value range.");
      }
      scheduleCallback(() => {
        abortSignal(s, new DOMException('signal timed out', 'TimeoutError'));
      }, delay, false, []);
      return s;
    }
    static any(signals) {
      const s = new AbortSignal(signalToken);
      const src = list();
      for (const x of signals) listPush(src, x);
      for (let i = 0; i < src.length; i++) {
        const st = weakMapGet(signalState, src[i]);
        if (st === undefined) throw new NativeTypeError('Illegal invocation');
        if (st.aborted) {
          abortSignal(s, st.reason);
          return s;
        }
      }
      for (let i = 0; i < src.length; i++) {
        const other = src[i];
        listPush(weakMapGet(signalState, other).algorithms, () => {
          abortSignal(s, weakMapGet(signalState, other).reason);
        });
      }
      return s;
    }
  }
  class AbortController {
    constructor() {
      defineMethod(this, '_signal', new AbortSignal(signalToken));
    }
    get signal() {
      return this._signal;
    }
    abort(reason) {
      abortSignal(this._signal, reason);
    }
  }
  // addEventListener 的 signal 选项：已中止返回 false（不添加）；否则中止时移除监听器。
  function onAbort(signal, fn) {
    const st = signal !== null && typeof signal === 'object' ? weakMapGet(signalState, signal) : undefined;
    if (st === undefined) {
      throw new NativeTypeError(
        "Failed to execute 'addEventListener' on 'EventTarget': member signal is not of type 'AbortSignal'.");
    }
    if (st.aborted) return false;
    listPush(st.algorithms, fn);
    return true;
  }

  // ---- click 的激活行为（HTML §6.6.1 / DOM §2.9 的 legacy-pre-activation）----
  // 全仓唯一的激活实现：复选框 / 单选框、<summary>、<label>、<a href> 都在这里。on* 事件处理器
  // （内容属性与 IDL 属性）由 dom_shim.js 的「事件处理器」一节实现，这里不重复。
  function inputType(el) {
    const t = native.getAttr(thisId(el), 'type');
    return t === null ? 'text' : asciiLower(t);
  }
  function isDisabledControl(el) {
    const t = tagOf(el);
    if (t !== 'button' && t !== 'input' && t !== 'select' && t !== 'textarea' && t !== 'optgroup' &&
      t !== 'option' && t !== 'fieldset') return false;
    if (native.hasAttr(thisId(el), 'disabled')) return true;
    // 祖先 <fieldset disabled>（不在其第一个 <legend> 里）。
    let cur = parentElementOf(el);
    while (cur !== null) {
      if (tagOf(cur) === 'fieldset' && native.hasAttr(thisId(cur), 'disabled')) {
        const legend = firstChildElement(cur, 'legend');
        if (legend === null || !legend.contains(el)) return true;
      }
      cur = parentElementOf(cur);
    }
    return false;
  }
  function activationKind(el) {
    if (el === null || typeof el !== 'object' || el.nodeType !== 1) return null;
    const t = tagOf(el);
    if (t === 'input') {
      if (isDisabledControl(el)) return null;
      const type = inputType(el);
      if (type === 'checkbox') return 'checkbox';
      if (type === 'radio') return 'radio';
      if (type === 'submit' || type === 'reset' || type === 'button' || type === 'image') return 'button';
      return null;
    }
    if (t === 'button') return isDisabledControl(el) ? null : 'button';
    if (t === 'a' || t === 'area') return native.hasAttr(thisId(el), 'href') ? 'anchor' : null;
    if (t === 'label') return 'label';
    if (t === 'summary') {
      const parent = parentElementOf(el);
      if (parent === null || tagOf(parent) !== 'details') return null;
      return firstChildElement(parent, 'summary') === el ? 'summary' : null;
    }
    return null;
  }
  function firstChildElement(parent, tag) {
    const kids = wrapIdList(native.getChildrenJson(thisId(parent)));
    for (let i = 0; i < kids.length; i++) if (tagOf(kids[i]) === tag) return kids[i];
    return null;
  }
  // 单选按钮组（含自身，树序），规则见 dom_shim.js 的 radioGroupOf。
  function radioGroup(el) {
    const ids = radioGroupOf(thisId(el));
    const out = list();
    for (let i = 0; i < ids.length; i++) listPush(out, wrapNode(ids[i]));
    return toArray(out);
  }
  function setChecked(el, flag) {
    const id = thisId(el);
    if (flag) native.setAttr(id, 'checked', '');
    else if (native.hasAttr(id, 'checked')) native.removeAttr(id, 'checked');
  }
  // 设置 checkedness 的唯一入口：单选按钮设为真时同组其它单选按钮随之取消（HTML §4.10.5.1.18
  // 「单选按钮」状态）。IDL checked 写入、RadioNodeList.value 写入（dom_shim.js）与激活行为
  // （preActivation）都经这里。
  function setCheckedness(el, flag) {
    if (flag && inputType(el) === 'radio') {
      const group = radioGroup(el);
      for (let i = 0; i < group.length; i++) if (group[i] !== el) setChecked(group[i], false);
    }
    setChecked(el, flag);
  }

  function isActivationEvent(event) {
    return event.type === 'click' && event instanceof MouseEvent;
  }

  // dispatchEvent 开始时调用：找激活目标（目标自身，冒泡事件再沿父链找），执行 legacy-pre-activation。
  function preActivation(target, event) {
    if (!isActivationEvent(event)) return null;
    let el = target;
    let kind = activationKind(el);
    if (kind === null && event.bubbles) {
      el = target !== null && typeof target === 'object' && target.nodeType === 1 ? parentElementOf(target) : null;
      while (el !== null) {
        kind = activationKind(el);
        if (kind !== null) break;
        el = parentElementOf(el);
      }
    }
    if (kind === null || el === null) return null;
    const state = { __proto__: null, el, kind, wasChecked: false, group: null };
    if (kind === 'checkbox') {
      state.wasChecked = native.hasAttr(thisId(el), 'checked');
      setCheckedness(el, !state.wasChecked);
    } else if (kind === 'radio') {
      state.wasChecked = native.hasAttr(thisId(el), 'checked');
      const group = radioGroup(el);
      const prev = list();
      for (let i = 0; i < group.length; i++) {
        if (group[i] !== el && native.hasAttr(thisId(group[i]), 'checked')) listPush(prev, group[i]);
      }
      state.group = prev;
      setCheckedness(el, true);
    }
    return state;
  }

  function fireSimple(target, type, Ctor, bubbles) {
    const ev = new Ctor(type, { bubbles, cancelable: false, composed: true });
    reflectApply(originalDispatch, target, [ev]);
  }

  // dispatchEvent 结束时调用：取消了就恢复（legacy-canceled-activation），否则执行激活行为。
  function postActivation(state, event) {
    if (state === null) return;
    const el = state.el;
    if (event.defaultPrevented) {
      if (state.kind === 'checkbox') setChecked(el, state.wasChecked);
      if (state.kind === 'radio') {
        setChecked(el, state.wasChecked);
        for (let i = 0; i < state.group.length; i++) setChecked(state.group[i], true);
      }
      return;
    }
    if (state.kind === 'checkbox' || state.kind === 'radio') {
      if (!el.isConnected) return;
      if (state.kind === 'radio' && state.wasChecked) return;
      fireSimple(el, 'input', Event, true);
      fireSimple(el, 'change', Event, true);
    } else if (state.kind === 'anchor') {
      // <a href> 的激活行为：由 Rust 判断协议（大小写不敏感、去首尾空白），且只在宿主驱动的
      // 用户点击期间产生宿主动作；脚本自行 dispatch 的点击不会。
      native.activateAnchor(thisId(el));
    } else if (state.kind === 'summary') {
      const details = parentElementOf(el);
      if (details !== null) setOpen(thisId(details), !native.hasAttr(thisId(details), 'open'));
    } else if (state.kind === 'label') {
      const control = labeledControl(el);
      if (control !== null && control !== event.target && !control.contains(event.target)) {
        clickElement(control);
      }
    }
  }

  // HTMLElement.click()：禁用的表单控件不派发；派发合成的 PointerEvent（Chromium 的 click()
  // 派发 PointerEvent，pointerId -1、pointerType ""），激活行为由 dispatchEvent 的钩子执行。
  const clicking = new NativeWeakMap();
  function clickElement(el) {
    if (isDisabledControl(el)) return;
    if (weakMapHas(clicking, el) && weakMapGet(clicking, el)) return;
    weakMapSet(clicking, el, true);
    try {
      const ev = new PointerEvent('click', {
        bubbles: true, cancelable: true, composed: true, view: global, pointerId: -1,
      });
      reflectApply(originalDispatch, el, [ev]);
    } finally {
      weakMapSet(clicking, el, false);
    }
  }

  // =====================================================================================
  // 8. Storage（内存版 localStorage / sessionStorage）
  // =====================================================================================
  const STORAGE_QUOTA = 5 * 1024 * 1024; // 与 Chromium 相同：每源 5 MiB（按 UTF-16 码元计）。
  const storageState = new NativeWeakMap();
  function storageOf(self) {
    const st = self !== null && typeof self === 'object' ? weakMapGet(storageState, self) : undefined;
    if (st === undefined) throw new NativeTypeError('Illegal invocation');
    return st;
  }
  class Storage {
    constructor(token) {
      if (token !== signalToken) throw new NativeTypeError('Illegal constructor');
    }
    get length() {
      let n = 0;
      mapForEach(storageOf(this).items, () => {
        n++;
      });
      return n;
    }
    key(index) {
      const st = storageOf(this);
      const want = index >>> 0;
      let i = 0;
      let found = null;
      mapForEach(st.items, (_, k) => {
        if (i === want) found = k;
        i++;
      });
      return found;
    }
    getItem(key) {
      const v = mapGet(storageOf(this).items, str(key));
      return v === undefined ? null : v;
    }
    setItem(key, value) {
      const st = storageOf(this);
      const k = str(key);
      const v = str(value);
      const old = mapGet(st.items, k);
      const delta = (old === undefined ? k.length : -old.length) + v.length;
      if (st.used + delta > STORAGE_QUOTA) {
        throw new DOMException(
          "Failed to execute 'setItem' on 'Storage': Setting the value of '" + k + "' exceeded the quota.",
          'QuotaExceededError');
      }
      st.used += delta;
      mapSet(st.items, k, v);
    }
    removeItem(key) {
      const st = storageOf(this);
      const k = str(key);
      const old = mapGet(st.items, k);
      if (old === undefined) return;
      st.used -= k.length + old.length;
      mapDelete(st.items, k);
    }
    clear() {
      const st = storageOf(this);
      mapClear(st.items);
      st.used = 0;
    }
  }
  function createStorage() {
    const inner = new Storage(signalToken);
    const st = { __proto__: null, items: new NativeMap(), used: 0 };
    weakMapSet(storageState, inner, st);
    const proxy = new NativeProxy(inner, {
      __proto__: null,
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return reflectGet(obj, prop, receiver === proxy ? obj : receiver);
        }
        const v = mapGet(st.items, prop);
        return v === undefined ? undefined : v;
      },
      set(obj, prop, value) {
        if (typeof prop === 'symbol' || prop in obj) return reflectSet(obj, prop, value, obj);
        reflectApply(Storage.prototype.setItem, obj, [prop, value]);
        return true;
      },
      deleteProperty(obj, prop) {
        if (typeof prop === 'symbol') return false;
        if (mapHas(st.items, prop)) reflectApply(Storage.prototype.removeItem, obj, [prop]);
        return true;
      },
      has(obj, prop) {
        return (typeof prop === 'string' && mapHas(st.items, prop)) || prop in obj;
      },
      ownKeys() {
        const keys = list();
        mapForEach(st.items, (_, k) => listPush(keys, k));
        return keys;
      },
      getOwnPropertyDescriptor(_, prop) {
        if (typeof prop !== 'string' || !mapHas(st.items, prop)) return undefined;
        return { __proto__: null, value: mapGet(st.items, prop), writable: true, enumerable: true, configurable: true };
      },
      defineProperty(obj, prop, desc) {
        if (typeof prop === 'symbol' || !desc || !('value' in desc)) return false;
        reflectApply(Storage.prototype.setItem, obj, [prop, desc.value]);
        return true;
      },
    });
    weakMapSet(storageState, proxy, st);
    return proxy;
  }
  const localStorageObject = createStorage();
  const sessionStorageObject = createStorage();
  defineAccessor(global, 'localStorage', () => localStorageObject, undefined);
  defineAccessor(global, 'sessionStorage', () => sessionStorageObject, undefined);

  // =====================================================================================
  // 9. DOMParser / XMLSerializer / <template>.content
  // =====================================================================================
  const parserTypes = {
    __proto__: null, 'text/html': true, 'text/xml': true, 'application/xml': true,
    'application/xhtml+xml': true, 'image/svg+xml': true,
  };
  class DOMParser {
    parseFromString(source, type) {
      const t = str(type);
      if (!parserTypes[t]) {
        throw new NativeTypeError(
          "Failed to execute 'parseFromString' on 'DOMParser': The provided value '" + t +
          "' is not a valid enum value of type DOMParserSupportedType.");
      }
      // XML 类型同样走 HTML 解析器（已知限制：没有 XML 解析器，命名空间与大小写按 HTML 处理）。
      return wrapNode(domResult(native.parseHtmlDocument(str(source))));
    }
  }
  class XMLSerializer {
    serializeToString(node) {
      idOf(node, 'root');
      if (node.nodeType === 1) return native.getOuterHtml(thisId(node));
      if (node.nodeType === 9) {
        const root = node.documentElement;
        return '<!DOCTYPE html>' + (root === null ? '' : native.getOuterHtml(thisId(root)));
      }
      if (node.nodeType === 11) return native.getInnerHtml(thisId(node));
      if (node.nodeType === 8) return '<!--' + node.data + '-->';
      const holder = documentNode.createElement('div');
      reflectApply(originalAppendChild, holder, [reflectApply(originalCloneNode, node, [false])]);
      return native.getInnerHtml(thisId(holder));
    }
  }

  // template.content：模板内容是独立的 DocumentFragment（Rust 侧 ScriptDom::template_content，
  // 解析器把模板里的标记直接放进它）。它不是模板的子节点，选择器查不到、不连入文档、不参与布局；
  // innerHTML / outerHTML 按规范序列化模板内容，对模板写 innerHTML 写进模板内容。
  const htmlContentDesc = objectGetOwnPropertyDescriptor(htmlProto, 'content');
  defineAccessor(htmlProto, 'content', function () {
    if (tagOf(this) === 'template') {
      const h = domResult(native.templateContent(thisId(this)));
      return h < 0 ? null : wrapNode(h);
    }
    return reflectApply(htmlContentDesc.get, this, []);
  }, function (v) {
    if (tagOf(this) === 'template') return;
    reflectApply(htmlContentDesc.set, this, [v]);
  });
  defineAccessor(fragmentProto, 'innerHTML', function () {
    return native.getInnerHtml(thisId(this));
  }, undefined);

  // =====================================================================================
  // 10. TextEncoder / TextDecoder / atob / btoa / queueMicrotask
  // =====================================================================================
  function utf8Encode(s) {
    const bytes = list();
    for (let i = 0; i < s.length; i++) {
      let c = sCharCodeAt(s, i);
      if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
        const d = sCharCodeAt(s, i + 1);
        if (d >= 0xdc00 && d <= 0xdfff) {
          c = 0x10000 + ((c - 0xd800) << 10) + (d - 0xdc00);
          i++;
        } else {
          c = 0xfffd;
        }
      } else if (c >= 0xd800 && c <= 0xdfff) {
        c = 0xfffd; // 孤立代理项按 USVString 规则换成 U+FFFD
      }
      if (c < 0x80) {
        listPush(bytes, c);
      } else if (c < 0x800) {
        listPush(bytes, 0xc0 | (c >> 6));
        listPush(bytes, 0x80 | (c & 63));
      } else if (c < 0x10000) {
        listPush(bytes, 0xe0 | (c >> 12));
        listPush(bytes, 0x80 | ((c >> 6) & 63));
        listPush(bytes, 0x80 | (c & 63));
      } else {
        listPush(bytes, 0xf0 | (c >> 18));
        listPush(bytes, 0x80 | ((c >> 12) & 63));
        listPush(bytes, 0x80 | ((c >> 6) & 63));
        listPush(bytes, 0x80 | (c & 63));
      }
    }
    return bytes;
  }
  class TextEncoder {
    get encoding() {
      return 'utf-8';
    }
    encode(input) {
      const bytes = utf8Encode(input === undefined ? '' : str(input));
      const out = new NativeUint8Array(bytes.length);
      for (let i = 0; i < bytes.length; i++) out[i] = bytes[i];
      return out;
    }
    encodeInto(input, dest) {
      const s = str(input);
      let read = 0;
      let written = 0;
      for (let i = 0; i < s.length; i++) {
        const c = sCharCodeAt(s, i);
        const pair = c >= 0xd800 && c <= 0xdbff && i + 1 < s.length &&
          sCharCodeAt(s, i + 1) >= 0xdc00 && sCharCodeAt(s, i + 1) <= 0xdfff;
        const unit = pair ? sSlice(s, i, i + 2) : sSlice(s, i, i + 1);
        const b = utf8Encode(unit);
        if (written + b.length > dest.length) break;
        for (let j = 0; j < b.length; j++) dest[written + j] = b[j];
        written += b.length;
        read += pair ? 2 : 1;
        if (pair) i++;
      }
      return { read, written };
    }
  }
  function byteView(input) {
    if (input === undefined) return new NativeUint8Array(0);
    if (input instanceof NativeArrayBuffer) return new NativeUint8Array(input);
    if (input !== null && typeof input === 'object' && input.buffer instanceof NativeArrayBuffer) {
      return new NativeUint8Array(input.buffer, input.byteOffset, input.byteLength);
    }
    throw new NativeTypeError(
      "Failed to execute 'decode' on 'TextDecoder': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
  }
  const decoderLabels = {
    __proto__: null,
    'utf-8': 'utf-8', utf8: 'utf-8', 'unicode-1-1-utf-8': 'utf-8', 'unicode11utf8': 'utf-8',
    'unicode20utf8': 'utf-8', 'x-unicode20utf8': 'utf-8',
    'utf-16le': 'utf-16le', 'utf-16': 'utf-16le', ucs2: 'utf-16le', 'ucs-2': 'utf-16le',
    'iso-10646-ucs-2': 'utf-16le', unicode: 'utf-16le', csunicode: 'utf-16le', unicodefeff: 'utf-16le',
    'utf-16be': 'utf-16be', unicodefffe: 'utf-16be',
  };
  function decodeUtf8(bytes, fatal) {
    let out = '';
    let i = 0;
    const n = bytes.length;
    const bad = () => {
      if (fatal) throw new NativeTypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.");
      out += '\ufffd';
    };
    while (i < n) {
      const b = bytes[i];
      if (b < 0x80) {
        out += stringFromCharCode(b);
        i++;
        continue;
      }
      let need = 0;
      let cp = 0;
      let lower = 0x80;
      let upper = 0xbf;
      if (b >= 0xc2 && b <= 0xdf) {
        need = 1;
        cp = b & 0x1f;
      } else if (b >= 0xe0 && b <= 0xef) {
        need = 2;
        cp = b & 0xf;
        if (b === 0xe0) lower = 0xa0;
        if (b === 0xed) upper = 0x9f;
      } else if (b >= 0xf0 && b <= 0xf4) {
        need = 3;
        cp = b & 0x7;
        if (b === 0xf0) lower = 0x90;
        if (b === 0xf4) upper = 0x8f;
      } else {
        bad();
        i++;
        continue;
      }
      let j = 1;
      let ok = true;
      for (; j <= need; j++) {
        if (i + j >= n) {
          ok = false;
          break;
        }
        const c = bytes[i + j];
        const lo = j === 1 ? lower : 0x80;
        const hi = j === 1 ? upper : 0xbf;
        if (c < lo || c > hi) {
          ok = false;
          break;
        }
        cp = (cp << 6) | (c & 63);
      }
      if (!ok) {
        bad();
        i += j; // WHATWG：错误时消费已确认的前缀字节
        continue;
      }
      out += stringFromCodePoint(cp);
      i += need + 1;
    }
    return out;
  }
  class TextDecoder {
    constructor(label, opts) {
      const l = label === undefined ? 'utf-8' : sTrim(asciiLower(str(label)));
      const enc = decoderLabels[l];
      if (enc === undefined) {
        throw new NativeRangeError(
          "Failed to construct 'TextDecoder': The encoding label provided ('" + str(label) + "') is invalid.");
      }
      const o = opts || {};
      defineMethod(this, '_enc', enc);
      defineMethod(this, '_fatal', NativeBoolean(o.fatal));
      defineMethod(this, '_ignoreBOM', NativeBoolean(o.ignoreBOM));
    }
    get encoding() {
      return this._enc;
    }
    get fatal() {
      return this._fatal;
    }
    get ignoreBOM() {
      return this._ignoreBOM;
    }
    decode(input) {
      // 不支持 stream 选项的跨调用状态（已知限制）：每次调用按完整输入解码。
      const bytes = byteView(input);
      let start = 0;
      if (this._enc === 'utf-8') {
        if (!this._ignoreBOM && bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) start = 3;
        return decodeUtf8(start === 0 ? bytes : bytes.subarray(start), this._fatal);
      }
      const le = this._enc === 'utf-16le';
      if (!this._ignoreBOM && bytes.length >= 2 &&
        ((le && bytes[0] === 0xff && bytes[1] === 0xfe) || (!le && bytes[0] === 0xfe && bytes[1] === 0xff))) start = 2;
      let out = '';
      let i = start;
      for (; i + 1 < bytes.length; i += 2) {
        out += stringFromCharCode(le ? bytes[i] | (bytes[i + 1] << 8) : (bytes[i] << 8) | bytes[i + 1]);
      }
      if (i < bytes.length) {
        if (this._fatal) throw new NativeTypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.");
        out += '\ufffd';
      }
      return this._fatal ? out : sToWellFormed(out);
    }
  }
  const sToWellFormed = typeof stringProto.toWellFormed === 'function'
    ? uncurry(stringProto.toWellFormed)
    : (s) => s;

  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  function btoaImpl(data) {
    const s = str(data);
    let out = '';
    for (let i = 0; i < s.length; i++) {
      if (sCharCodeAt(s, i) > 255) {
        throw new DOMException(
          "Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.",
          'InvalidCharacterError');
      }
    }
    for (let i = 0; i < s.length; i += 3) {
      const a = sCharCodeAt(s, i);
      const b = i + 1 < s.length ? sCharCodeAt(s, i + 1) : -1;
      const c = i + 2 < s.length ? sCharCodeAt(s, i + 2) : -1;
      out += B64[a >> 2];
      out += B64[((a & 3) << 4) | (b < 0 ? 0 : b >> 4)];
      out += b < 0 ? '=' : B64[((b & 15) << 2) | (c < 0 ? 0 : c >> 6)];
      out += c < 0 ? '=' : B64[c & 63];
    }
    return out;
  }
  function atobImpl(data) {
    let s = '';
    const input = str(data);
    for (let i = 0; i < input.length; i++) {
      const c = sCharCodeAt(input, i);
      if (!isAsciiSpace(c)) s += stringFromCharCode(c);
    }
    if (s.length % 4 === 0) {
      if (sSlice(s, -2) === '==') s = sSlice(s, 0, -2);
      else if (sSlice(s, -1) === '=') s = sSlice(s, 0, -1);
    }
    const invalid = () => new DOMException(
      "Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.",
      'InvalidCharacterError');
    if (s.length % 4 === 1) throw invalid();
    let out = '';
    let buffer = 0;
    let bits = 0;
    for (let i = 0; i < s.length; i++) {
      const v = sIndexOf(B64, s[i]);
      if (v < 0) throw invalid();
      buffer = (buffer << 6) | v;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out += stringFromCharCode((buffer >> bits) & 255);
      }
    }
    return out;
  }
  if (typeof global.btoa !== 'function') defineGlobal('btoa', function btoa(data) { return btoaImpl(data); });
  if (typeof global.atob !== 'function') defineGlobal('atob', function atob(data) { return atobImpl(data); });
  if (typeof global.queueMicrotask !== 'function') {
    defineGlobal('queueMicrotask', function queueMicrotask(fn) {
      if (typeof fn !== 'function') {
        throw new NativeTypeError("Failed to execute 'queueMicrotask' on 'Window': The callback provided as parameter 1 is not a function.");
      }
      microtask(() => fn());
    });
  }

  // =====================================================================================
  // 11. Intl 子集（QuickJS-ng 不带 Intl；纯 JS、确定性、与宿主区域设置无关）
  // =====================================================================================
  // 支持的区域：数字 en / ja / zh / ko / de / fr / es / it / pt / nl / ru / pl / sv / tr / id / vi
  // （分组 / 小数分隔符与最小分组位数取 CLDR）；日期 en / ja / zh / ko；其余按 en-US 解析
  // （resolvedOptions().locale 报 en-US，与「实现不支持该区域时回退到缺省区域」一致）。
  function canonicalizeTag(tag) {
    const s = str(tag);
    if (s === '' || hasAsciiSpace(s)) throw new NativeRangeError('Incorrect locale information provided');
    const parts = list();
    let start = 0;
    for (let i = 0; i <= s.length; i++) {
      if (i === s.length || s[i] === '-' || s[i] === '_') {
        listPush(parts, sSlice(s, start, i));
        start = i + 1;
      }
    }
    let out = '';
    for (let i = 0; i < parts.length; i++) {
      const p = parts[i];
      if (p === '') throw new NativeRangeError('Incorrect locale information provided');
      let seg;
      if (i === 0) seg = asciiLower(p);
      else if (p.length === 2) seg = sToUpper(p);
      else if (p.length === 4) seg = sToUpper(p[0]) + asciiLower(sSlice(p, 1));
      else seg = asciiLower(p);
      out += (i === 0 ? '' : '-') + seg;
    }
    return out;
  }
  function requestedLocales(locales) {
    const out = list();
    if (locales === undefined) return out;
    if (typeof locales === 'string') {
      listPush(out, canonicalizeTag(locales));
      return out;
    }
    const n = locales.length >>> 0;
    for (let i = 0; i < n; i++) {
      const c = canonicalizeTag(locales[i]);
      if (tokenIndex(out, c) < 0) listPush(out, c);
    }
    return out;
  }
  function languageOf(tag) {
    const at = sIndexOf(tag, '-');
    return at < 0 ? tag : sSlice(tag, 0, at);
  }
  function resolveLocale(locales, supported) {
    const req = requestedLocales(locales);
    for (let i = 0; i < req.length; i++) {
      const lang = languageOf(req[i]);
      if (supported[lang]) return { __proto__: null, locale: req[i], lang };
    }
    return { __proto__: null, locale: 'en-US', lang: 'en' };
  }
  function supportedLocalesOf(supported, locales) {
    const req = requestedLocales(locales);
    const out = list();
    for (let i = 0; i < req.length; i++) if (supported[languageOf(req[i])]) listPush(out, req[i]);
    return toArray(out);
  }

  // ---- NumberFormat ----
  // [分组分隔符, 小数点, 最小分组位数]
  const numberSymbols = {
    __proto__: null,
    en: [',', '.', 1], ja: [',', '.', 1], zh: [',', '.', 1], ko: [',', '.', 1], th: [',', '.', 1],
    de: ['.', ',', 1], it: ['.', ',', 1], nl: ['.', ',', 1], id: ['.', ',', 1], tr: ['.', ',', 1],
    vi: ['.', ',', 1], da: ['.', ',', 1], pt: ['.', ',', 1], es: ['.', ',', 2],
    fr: ['\u202f', ',', 1], ru: ['\u00a0', ',', 1], uk: ['\u00a0', ',', 1], sv: ['\u00a0', ',', 1],
    fi: ['\u00a0', ',', 1], nb: ['\u00a0', ',', 1], cs: ['\u00a0', ',', 1], pl: ['\u00a0', ',', 2],
  };
  const numberLocales = numberSymbols;
  const currencyDigits = { __proto__: null, JPY: 0, KRW: 0, VND: 0, CLP: 0, ISK: 0 };
  const currencySymbols = {
    __proto__: null, USD: '$', EUR: '€', GBP: '£', JPY: '¥', CNY: 'CN¥', KRW: '₩', INR: '₹',
  };

  // 非负有限数按 [最少, 最多] 小数位取十进制串（toFixed 对精确二进制值做「两个候选取较大者」，
  // 即 ECMA-402 缺省的 halfExpand）。≥ 1e21 的数是整数，经 BigInt 取全部位。
  function fixedDigits(x, minFrac, maxFrac) {
    let s;
    if (x >= 1e21) {
      s = bigintToString !== null ? bigintToString(NativeBigInt(x)) : nToString(x);
      if (minFrac > 0) s += '.' + sRepeat('0', minFrac);
      return s;
    }
    s = nToFixed(x, maxFrac);
    if (maxFrac > minFrac) {
      let end = s.length;
      const dot = sIndexOf(s, '.');
      if (dot >= 0) {
        const minEnd = dot + 1 + minFrac;
        while (end > minEnd && sCharCodeAt(s, end - 1) === 48) end--;
        if (end === dot + 1) end = dot;
        s = sSlice(s, 0, end);
      }
    }
    return s;
  }
  // 有效数字：toExponential 取 maxSig 位后展开成定点，再去掉 minSig 之外的尾零。
  function significantDigits(x, minSig, maxSig) {
    if (x === 0) {
      return minSig > 1 ? '0.' + sRepeat('0', minSig - 1) : '0';
    }
    const e = nToExponential(x, maxSig - 1);
    const at = sIndexOf(e, 'e');
    const mant = sSlice(e, 0, at);
    const exp = +sSlice(e, at + 1);
    let digits = '';
    for (let i = 0; i < mant.length; i++) if (mant[i] !== '.') digits += mant[i];
    let keep = digits.length;
    while (keep > minSig && sCharCodeAt(digits, keep - 1) === 48) keep--;
    digits = sSlice(digits, 0, keep);
    const intLen = exp + 1;
    if (intLen <= 0) return '0.' + sRepeat('0', -intLen) + digits;
    if (intLen >= digits.length) return digits + sRepeat('0', intLen - digits.length);
    return sSlice(digits, 0, intLen) + '.' + sSlice(digits, intLen);
  }
  function groupInteger(intPart, sep, minGrouping, useGrouping) {
    if (!useGrouping || intPart.length < 4 + (minGrouping - 1)) return intPart;
    let out = '';
    let count = 0;
    for (let i = intPart.length - 1; i >= 0; i--) {
      out = intPart[i] + out;
      count++;
      if (count % 3 === 0 && i > 0) out = sep + out;
    }
    return out;
  }
  function getOption(o, key, allowed, fallback) {
    const v = o[key];
    if (v === undefined) return fallback;
    const s = str(v);
    if (allowed !== null && tokenIndex(allowed, s) < 0) {
      throw new NativeRangeError('Value ' + s + ' out of range for Intl options property ' + key);
    }
    return s;
  }
  function getNumberOption(o, key, min, max, fallback) {
    const v = o[key];
    if (v === undefined) return fallback;
    const n = +v;
    if (n !== n || n < min || n > max) throw new NativeRangeError(key + ' value is out of range.');
    return mathFloor(n);
  }
  function toAllowed(arr) {
    const l = list();
    for (let i = 0; i < arr.length; i++) listPush(l, arr[i]);
    return l;
  }
  const nfState = new NativeWeakMap();
  class NumberFormat {
    constructor(locales, options) {
      const o = options === undefined ? {} : options;
      const r = resolveLocale(locales, numberLocales);
      const style = getOption(o, 'style', toAllowed(['decimal', 'percent', 'currency', 'unit']), 'decimal');
      let currency = o.currency === undefined ? undefined : sToUpper(str(o.currency));
      if (style === 'currency' && currency === undefined) {
        throw new NativeTypeError('Currency code is required with currency style.');
      }
      const currencyDisplay = getOption(o, 'currencyDisplay', toAllowed(['symbol', 'narrowSymbol', 'code', 'name']), 'symbol');
      const unit = o.unit === undefined ? undefined : str(o.unit);
      const unitDisplay = getOption(o, 'unitDisplay', toAllowed(['short', 'narrow', 'long']), 'short');
      const notation = getOption(o, 'notation', toAllowed(['standard', 'scientific', 'engineering', 'compact']), 'standard');
      const cDigits = style === 'currency' ? (currencyDigits[currency] === undefined ? 2 : currencyDigits[currency]) : 0;
      const minInt = getNumberOption(o, 'minimumIntegerDigits', 1, 21, 1);
      const defMin = style === 'currency' ? cDigits : 0;
      const defMax = style === 'currency' ? cDigits : style === 'percent' ? 0 : 3;
      let minFrac = getNumberOption(o, 'minimumFractionDigits', 0, 100, undefined);
      let maxFrac = getNumberOption(o, 'maximumFractionDigits', 0, 100, undefined);
      if (minFrac === undefined && maxFrac === undefined) {
        minFrac = defMin;
        maxFrac = defMax;
      } else if (minFrac === undefined) {
        minFrac = mathMin(defMin, maxFrac);
      } else if (maxFrac === undefined) {
        maxFrac = mathMax(defMax, minFrac);
      } else if (minFrac > maxFrac) {
        throw new NativeRangeError('maximumFractionDigits value is out of range.');
      }
      let minSig;
      let maxSig;
      if (o.minimumSignificantDigits !== undefined || o.maximumSignificantDigits !== undefined) {
        minSig = getNumberOption(o, 'minimumSignificantDigits', 1, 21, 1);
        maxSig = getNumberOption(o, 'maximumSignificantDigits', minSig, 21, 21);
      }
      let grouping = o.useGrouping;
      grouping = grouping === undefined ? (notation === 'compact' ? 'min2' : 'auto') : grouping;
      const signDisplay = getOption(o, 'signDisplay', toAllowed(['auto', 'never', 'always', 'exceptZero', 'negative']), 'auto');
      weakMapSet(nfState, this, {
        __proto__: null, locale: r.locale, lang: r.lang, style, currency, currencyDisplay, unit,
        unitDisplay, notation, minInt, minFrac, maxFrac, minSig, maxSig, grouping, signDisplay,
      });
    }
    format(value) {
      return partsToString(formatNumberParts(nfOf(this), value));
    }
    formatToParts(value) {
      return toArray(formatNumberParts(nfOf(this), value));
    }
    resolvedOptions() {
      const st = nfOf(this);
      const out = {
        locale: st.locale, numberingSystem: 'latn', style: st.style,
      };
      if (st.style === 'currency') {
        out.currency = st.currency;
        out.currencyDisplay = st.currencyDisplay;
      }
      if (st.style === 'unit') {
        out.unit = st.unit;
        out.unitDisplay = st.unitDisplay;
      }
      out.minimumIntegerDigits = st.minInt;
      if (st.minSig !== undefined) {
        out.minimumSignificantDigits = st.minSig;
        out.maximumSignificantDigits = st.maxSig;
      } else {
        out.minimumFractionDigits = st.minFrac;
        out.maximumFractionDigits = st.maxFrac;
      }
      out.useGrouping = st.grouping === false ? false : st.grouping === true ? 'always' : str(st.grouping);
      out.notation = st.notation;
      out.signDisplay = st.signDisplay;
      return out;
    }
    static supportedLocalesOf(locales) {
      return supportedLocalesOf(numberLocales, locales);
    }
  }
  function nfOf(self) {
    const st = self !== null && typeof self === 'object' ? weakMapGet(nfState, self) : undefined;
    if (st === undefined) throw new NativeTypeError('Method Intl.NumberFormat.prototype.format called on incompatible receiver');
    return st;
  }
  function partsToString(parts) {
    let s = '';
    for (let i = 0; i < parts.length; i++) s += parts[i].value;
    return s;
  }
  function part(type, value) {
    return { type, value };
  }
  const compactEn = [[1e12, 'T'], [1e9, 'B'], [1e6, 'M'], [1e3, 'K']];
  const compactCjk = { __proto__: null, ja: [[1e12, '兆'], [1e8, '億'], [1e4, '万']], zh: [[1e12, '万亿'], [1e8, '亿'], [1e4, '万']] };
  function formatNumberParts(st, value) {
    let x = typeof value === 'bigint' ? NativeNumber(value) : +value;
    const sym = numberSymbols[st.lang] === undefined ? numberSymbols.en : numberSymbols[st.lang];
    const parts = list();
    const negative = x < 0 || (x === 0 && 1 / x < 0);
    if (negative) x = -x;
    const body = list();
    let suffix = '';
    if (x !== x) {
      listPush(body, part('nan', 'NaN'));
    } else if (x === Infinity) {
      listPush(body, part('infinity', '∞'));
    } else {
      if (st.style === 'percent') x = x * 100;
      let compactSuffix = '';
      if (st.notation === 'compact') {
        const table = compactCjk[st.lang] !== undefined ? compactCjk[st.lang] : compactEn;
        for (let i = 0; i < table.length; i++) {
          if (x >= table[i][0]) {
            x = x / table[i][0];
            compactSuffix = table[i][1];
            break;
          }
        }
      }
      let digits;
      if (st.minSig !== undefined) digits = significantDigits(x, st.minSig, st.maxSig);
      else if (st.notation === 'compact' && st.minFrac === 0 && st.maxFrac <= 3 && st.maxSig === undefined) {
        // compact 缺省：两位有效数字以内取整到 1 位小数（CLDR 的 compact 规则）。
        digits = x < 100 ? significantDigits(x, 1, 2) : fixedDigits(x, 0, 0);
      } else digits = fixedDigits(x, st.minFrac, st.maxFrac);
      const dot = sIndexOf(digits, '.');
      let intPart = dot < 0 ? digits : sSlice(digits, 0, dot);
      const frac = dot < 0 ? '' : sSlice(digits, dot + 1);
      if (intPart.length < st.minInt) intPart = sRepeat('0', st.minInt - intPart.length) + intPart;
      const useGrouping = st.grouping !== false && st.grouping !== 'false';
      const minGrouping = st.grouping === 'min2' ? 2 : st.grouping === 'always' || st.grouping === true ? 1 : sym[2];
      const grouped = groupInteger(intPart, sym[0], minGrouping, useGrouping);
      // 拆出 integer / group 片段。
      let run = '';
      for (let i = 0; i < grouped.length; i++) {
        const ch = grouped[i];
        if (ch === sym[0]) {
          listPush(body, part('integer', run));
          listPush(body, part('group', ch));
          run = '';
        } else {
          run += ch;
        }
      }
      listPush(body, part('integer', run));
      if (frac !== '') {
        listPush(body, part('decimal', sym[1]));
        listPush(body, part('fraction', frac));
      }
      if (compactSuffix !== '') suffix = compactSuffix;
    }
    const isZero = x === 0;
    let sign = '';
    if (st.signDisplay === 'auto') sign = negative ? '-' : '';
    else if (st.signDisplay === 'always') sign = negative ? '-' : '+';
    else if (st.signDisplay === 'exceptZero') sign = isZero ? '' : negative ? '-' : '+';
    else if (st.signDisplay === 'negative') sign = negative && !isZero ? '-' : '';
    if (sign !== '') listPush(parts, part(sign === '-' ? 'minusSign' : 'plusSign', sign));
    if (st.style === 'currency') {
      const code = st.currency;
      let symText = code;
      if (st.currencyDisplay !== 'code' && currencySymbols[code] !== undefined) {
        symText = currencySymbols[code];
        if (st.lang === 'en' && code === 'CNY') symText = 'CN¥';
        if ((st.lang === 'ja' || st.lang === 'zh') && (code === 'JPY' || code === 'CNY')) symText = code === 'JPY' && st.lang === 'ja' ? '￥' : '¥';
      }
      // 货币符号在数字之后的区域（CLDR：de / fr / es / it / ru / pl / sv 等）。
      const after = st.lang === 'de' || st.lang === 'fr' || st.lang === 'es' || st.lang === 'it' ||
        st.lang === 'ru' || st.lang === 'pl' || st.lang === 'sv';
      if (after) {
        for (let i = 0; i < body.length; i++) listPush(parts, body[i]);
        listPush(parts, part('literal', '\u00a0'));
        listPush(parts, part('currency', symText));
      } else {
        listPush(parts, part('currency', symText));
        if (st.currencyDisplay === 'code') listPush(parts, part('literal', '\u00a0'));
        for (let i = 0; i < body.length; i++) listPush(parts, body[i]);
      }
    } else {
      for (let i = 0; i < body.length; i++) listPush(parts, body[i]);
    }
    if (suffix !== '') listPush(parts, part('compact', suffix));
    if (st.style === 'percent') {
      if (st.lang === 'fr') listPush(parts, part('literal', '\u202f'));
      else if (st.lang === 'de' || st.lang === 'sv' || st.lang === 'ru' || st.lang === 'es') {
        listPush(parts, part('literal', '\u00a0'));
      }
      listPush(parts, part('percentSign', '%'));
    }
    if (st.style === 'unit' && st.unit !== undefined) {
      listPush(parts, part('literal', st.unitDisplay === 'narrow' ? '' : ' '));
      listPush(parts, part('unit', unitLabel(st.unit, st.unitDisplay)));
    }
    return parts;
  }
  const unitLabels = {
    __proto__: null,
    percent: '%', second: 'sec', minute: 'min', hour: 'hr', day: 'day', kilometer: 'km', meter: 'm',
    centimeter: 'cm', millimeter: 'mm', kilogram: 'kg', gram: 'g', byte: 'byte', kilobyte: 'kB',
    megabyte: 'MB', gigabyte: 'GB', liter: 'L', 'kilometer-per-hour': 'km/h', celsius: '°C',
  };
  function unitLabel(unit, display) {
    void display;
    const v = unitLabels[unit];
    return v === undefined ? unit : v;
  }

  // ---- DateTimeFormat（时区只认 UTC 与少数无夏令时的东亚时区；见文档已知限制）----
  const dateLocales = { __proto__: null, en: true, ja: true, zh: true, ko: true };
  const fixedZones = {
    __proto__: null, UTC: 0, 'Etc/UTC': 0, GMT: 0, 'Etc/GMT': 0, 'Asia/Tokyo': 540, 'Asia/Seoul': 540,
    'Asia/Shanghai': 480, 'Asia/Hong_Kong': 480, 'Asia/Taipei': 480, 'Asia/Singapore': 480,
    'Asia/Kolkata': 330,
  };
  const enMonths = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August',
    'September', 'October', 'November', 'December'];
  const enMonthsShort = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  const enDays = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
  const enDaysShort = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const jaDays = ['日', '月', '火', '水', '木', '金', '土'];
  const zhDays = ['日', '一', '二', '三', '四', '五', '六'];
  const koDays = ['일', '월', '화', '수', '목', '금', '토'];
  const dtfState = new NativeWeakMap();
  const dateFields = ['weekday', 'era', 'year', 'month', 'day', 'hour', 'minute', 'second'];
  class DateTimeFormat {
    constructor(locales, options) {
      const o = options === undefined ? {} : options;
      const r = resolveLocale(locales, dateLocales);
      let tz = o.timeZone === undefined ? 'UTC' : str(o.timeZone);
      if (fixedZones[tz] === undefined) {
        const up = sToUpper(tz);
        if (up === 'UTC' || up === 'GMT' || up === 'ETC/UTC') tz = 'UTC';
        else throw new NativeRangeError('Invalid time zone specified: ' + tz);
      }
      const st = {
        __proto__: null, locale: r.locale, lang: r.lang, timeZone: tz, offset: fixedZones[tz],
        dateStyle: getOption(o, 'dateStyle', toAllowed(['full', 'long', 'medium', 'short']), undefined),
        timeStyle: getOption(o, 'timeStyle', toAllowed(['full', 'long', 'medium', 'short']), undefined),
        weekday: getOption(o, 'weekday', toAllowed(['long', 'short', 'narrow']), undefined),
        era: getOption(o, 'era', toAllowed(['long', 'short', 'narrow']), undefined),
        year: getOption(o, 'year', toAllowed(['numeric', '2-digit']), undefined),
        month: getOption(o, 'month', toAllowed(['numeric', '2-digit', 'long', 'short', 'narrow']), undefined),
        day: getOption(o, 'day', toAllowed(['numeric', '2-digit']), undefined),
        hour: getOption(o, 'hour', toAllowed(['numeric', '2-digit']), undefined),
        minute: getOption(o, 'minute', toAllowed(['numeric', '2-digit']), undefined),
        second: getOption(o, 'second', toAllowed(['numeric', '2-digit']), undefined),
        timeZoneName: getOption(o, 'timeZoneName', toAllowed(['long', 'short', 'shortOffset', 'longOffset', 'shortGeneric', 'longGeneric']), undefined),
        hour12: o.hour12 === undefined ? undefined : NativeBoolean(o.hour12),
        hourCycle: getOption(o, 'hourCycle', toAllowed(['h11', 'h12', 'h23', 'h24']), undefined),
      };
      let any = false;
      for (let i = 0; i < dateFields.length; i++) if (st[dateFields[i]] !== undefined) any = true;
      if ((st.dateStyle !== undefined || st.timeStyle !== undefined) && any) {
        throw new NativeTypeError("Can't set option " + 'dateStyle/timeStyle' + ' when other date-time components are set');
      }
      // 缺省组件：年月日数字（ToDateTimeOptions "any", "date"）。
      if (!any && st.dateStyle === undefined && st.timeStyle === undefined) {
        st.year = 'numeric';
        st.month = 'numeric';
        st.day = 'numeric';
      }
      if (st.hour12 === undefined && st.hourCycle === undefined) {
        st.h12 = r.lang === 'en' || r.lang === 'ko';
      } else if (st.hour12 !== undefined) {
        st.h12 = st.hour12;
      } else {
        st.h12 = st.hourCycle === 'h11' || st.hourCycle === 'h12';
      }
      weakMapSet(dtfState, this, st);
    }
    format(date) {
      return partsToString(formatDateParts(dtfOf(this), date));
    }
    formatToParts(date) {
      return toArray(formatDateParts(dtfOf(this), date));
    }
    formatRange(a, b) {
      return this.format(a) + ' – ' + this.format(b);
    }
    resolvedOptions() {
      const st = dtfOf(this);
      const out = { locale: st.locale, calendar: 'gregory', numberingSystem: 'latn', timeZone: st.timeZone };
      if (st.hour !== undefined || st.timeStyle !== undefined) {
        out.hourCycle = st.h12 ? 'h12' : 'h23';
        out.hour12 = st.h12;
      }
      for (let i = 0; i < dateFields.length; i++) {
        const k = dateFields[i];
        if (st[k] !== undefined) out[k] = st[k];
      }
      if (st.timeZoneName !== undefined) out.timeZoneName = st.timeZoneName;
      if (st.dateStyle !== undefined) out.dateStyle = st.dateStyle;
      if (st.timeStyle !== undefined) out.timeStyle = st.timeStyle;
      return out;
    }
    static supportedLocalesOf(locales) {
      return supportedLocalesOf(dateLocales, locales);
    }
  }
  function dtfOf(self) {
    const st = self !== null && typeof self === 'object' ? weakMapGet(dtfState, self) : undefined;
    if (st === undefined) throw new NativeTypeError('Method Intl.DateTimeFormat.prototype.format called on incompatible receiver');
    return st;
  }
  function two(n) {
    return sPadStart(str(n), 2, '0');
  }
  // 日期分量（UTC 加固定偏移，纯整数运算，Howard Hinnant 的 civil_from_days）。
  function civil(t, offsetMin) {
    const ms = t + offsetMin * 60000;
    const days = mathFloor(ms / 86400000);
    let rem = ms - days * 86400000;
    const hour = mathFloor(rem / 3600000);
    rem -= hour * 3600000;
    const minute = mathFloor(rem / 60000);
    rem -= minute * 60000;
    const second = mathFloor(rem / 1000);
    const z = days + 719468;
    const era = mathFloor(z / 146097);
    const doe = z - era * 146097;
    const yoe = mathFloor((doe - mathFloor(doe / 1460) + mathFloor(doe / 36524) - mathFloor(doe / 146096)) / 365);
    const doy = doe - (365 * yoe + mathFloor(yoe / 4) - mathFloor(yoe / 100));
    const mp = mathFloor((5 * doy + 2) / 153);
    const day = doy - mathFloor((153 * mp + 2) / 5) + 1;
    const month = mp < 10 ? mp + 3 : mp - 9;
    const year = yoe + era * 400 + (month <= 2 ? 1 : 0);
    const weekday = ((days % 7) + 11) % 7; // 1970-01-01 是星期四
    return { __proto__: null, year, month, day, hour, minute, second, weekday };
  }
  function timeValueOf(date) {
    if (date === undefined) return nowMs();
    if (date instanceof NativeDate) return dateGetTime(date);
    return +date;
  }
  function formatDateParts(st, date) {
    const t = timeValueOf(date);
    if (t !== t || !numberIsFinite(t)) throw new NativeRangeError('Invalid time value');
    const c = civil(t, st.offset);
    const lang = st.lang;
    const parts = list();
    const lit = (v) => listPush(parts, part('literal', v));
    const push = (type, v) => listPush(parts, part(type, v));
    // 样式 → 组件。
    let o = st;
    if (st.dateStyle !== undefined || st.timeStyle !== undefined) {
      o = { __proto__: null };
      const ds = st.dateStyle;
      if (ds === 'full') { o.weekday = 'long'; o.year = 'numeric'; o.month = 'long'; o.day = 'numeric'; }
      else if (ds === 'long') { o.year = 'numeric'; o.month = 'long'; o.day = 'numeric'; }
      else if (ds === 'medium') {
        o.year = 'numeric';
        o.month = lang === 'en' ? 'short' : lang === 'zh' ? 'long' : '2-digit';
        o.day = lang === 'en' || lang === 'zh' ? 'numeric' : '2-digit';
      } else if (ds === 'short') {
        o.year = lang === 'en' || lang === 'ko' ? '2-digit' : 'numeric';
        o.month = lang === 'en' ? 'numeric' : '2-digit';
        o.day = lang === 'en' ? 'numeric' : '2-digit';
      }
      const ts = st.timeStyle;
      if (ts !== undefined) {
        o.hour = 'numeric';
        o.minute = '2-digit';
        if (ts !== 'short') o.second = '2-digit';
        if (ts === 'full') o.timeZoneName = 'long';
        else if (ts === 'long') o.timeZoneName = 'short';
      }
      o.style = true;
    }
    const hasDate = o.year !== undefined || o.month !== undefined || o.day !== undefined || o.weekday !== undefined;
    const hasTime = o.hour !== undefined || o.minute !== undefined || o.second !== undefined;
    const year = o.year === '2-digit' ? two(((c.year % 100) + 100) % 100) : str(c.year);
    const dayStr = o.day === '2-digit' ? two(c.day) : str(c.day);
    const monthNum = o.month === '2-digit' ? two(c.month) : str(c.month);
    const textMonth = o.month === 'long' || o.month === 'short' || o.month === 'narrow';
    // 日期部分
    if (hasDate) {
      if (lang === 'en') {
        if (o.weekday !== undefined) {
          push('weekday', o.weekday === 'long' ? enDays[c.weekday] : o.weekday === 'short' ? enDaysShort[c.weekday] : enDays[c.weekday][0]);
          if (o.year !== undefined || o.month !== undefined || o.day !== undefined) lit(', ');
        }
        if (textMonth) {
          const m = o.month === 'long' ? enMonths[c.month - 1] : o.month === 'short' ? enMonthsShort[c.month - 1] : enMonths[c.month - 1][0];
          if (o.month !== undefined) push('month', m);
          if (o.day !== undefined) {
            lit(' ');
            push('day', dayStr);
          }
          if (o.year !== undefined) {
            lit(o.day !== undefined ? ', ' : ' ');
            push('year', year);
          }
        } else {
          let first = true;
          const sep = () => {
            if (!first) lit('/');
            first = false;
          };
          if (o.month !== undefined) { sep(); push('month', monthNum); }
          if (o.day !== undefined) { sep(); push('day', dayStr); }
          if (o.year !== undefined) { sep(); push('year', year); }
        }
      } else {
        // ja / zh / ko：年 → 月 → 日（数字月用 /，文字月用 年月日）。
        const days = lang === 'ja' ? jaDays : lang === 'zh' ? zhDays : koDays;
        if (textMonth || (o.year !== undefined && o.month === undefined) || (o.month !== undefined && o.year === undefined && o.day === undefined)) {
          const ys = lang === 'ko' ? '년 ' : '年';
          const ms = lang === 'ko' ? '월 ' : '月';
          const ds = lang === 'ko' ? '일' : '日';
          if (o.year !== undefined) { push('year', year); lit(ys); }
          if (o.month !== undefined) { push('month', str(c.month)); lit(o.day !== undefined ? ms : sTrim(ms)); }
          if (o.day !== undefined) { push('day', dayStr); lit(ds); }
        } else {
          let first = true;
          const sepChar = lang === 'ko' ? '. ' : '/';
          const sep = () => {
            if (!first) lit(sepChar);
            first = false;
          };
          if (o.year !== undefined) { sep(); push('year', year); }
          if (o.month !== undefined) { sep(); push('month', monthNum); }
          if (o.day !== undefined) { sep(); push('day', dayStr); }
          if (lang === 'ko') lit('.');
        }
        if (o.weekday !== undefined) {
          if (lang === 'ja') {
            if (o.weekday === 'long') push('weekday', days[c.weekday] + '曜日');
            else { lit('('); push('weekday', days[c.weekday]); lit(')'); }
          } else if (lang === 'zh') {
            push('weekday', (o.weekday === 'long' ? '星期' : '周') + days[c.weekday]);
          } else {
            lit(' ');
            push('weekday', days[c.weekday] + (o.weekday === 'long' ? '요일' : ''));
          }
        }
      }
    }
    // 时间部分
    if (hasTime) {
      if (hasDate) {
        if (lang === 'en') lit(st.dateStyle === 'full' || st.dateStyle === 'long' ? ' at ' : ', ');
        else lit(' ');
      }
      const h12 = st.h12;
      let h = c.hour;
      let dayPeriod = '';
      if (h12) {
        dayPeriod = h < 12 ? 'AM' : 'PM';
        h = h % 12;
        if (h === 0) h = 12;
      }
      if (h12 && lang !== 'en') {
        push('dayPeriod', lang === 'ko' ? (c.hour < 12 ? '오전' : '오후') : lang === 'ja' ? (c.hour < 12 ? '午前' : '午後') : (c.hour < 12 ? '上午' : '下午'));
        if (lang === 'ko') lit(' ');
      }
      if (o.hour !== undefined) {
        // CLDR：en / zh 的 24 小时制模式是 HH:mm（补零），ja 是 H:mm。
        const padHour = o.hour === '2-digit' || (!h12 && (lang === 'en' || lang === 'zh') && o.minute !== undefined);
        push('hour', padHour ? two(h) : str(h));
      }
      if (o.minute !== undefined) {
        if (o.hour !== undefined) lit(':');
        push('minute', o.hour !== undefined || o.minute === '2-digit' ? two(c.minute) : str(c.minute));
      }
      if (o.second !== undefined) {
        if (o.hour !== undefined || o.minute !== undefined) lit(':');
        push('second', o.minute !== undefined || o.second === '2-digit' ? two(c.second) : str(c.second));
      }
      if (h12 && lang === 'en' && o.hour !== undefined) {
        lit(' ');
        push('dayPeriod', dayPeriod);
      }
      if (o.hour !== undefined && o.minute === undefined && o.second === undefined && !h12 && lang === 'ja') lit('時');
    }
    const tzn = o.timeZoneName !== undefined ? o.timeZoneName : st.timeZoneName;
    if (tzn !== undefined) {
      lit(hasDate && !hasTime && lang === 'en' ? ', ' : ' ');
      let name;
      if (st.offset === 0) name = tzn === 'long' ? 'Coordinated Universal Time' : 'UTC';
      else {
        const sign = st.offset < 0 ? '-' : '+';
        const a = mathAbs(st.offset);
        name = 'GMT' + sign + mathFloor(a / 60) + (a % 60 ? ':' + two(a % 60) : '');
      }
      push('timeZoneName', name);
    }
    return parts;
  }

  // ---- Collator（近似 UCA：先比去掉变音符号、忽略大小写的基本字符，再比变音，再比大小写——
  // 小写在前；numeric 选项按数值比较数字串）----
  const collatorState = new NativeWeakMap();
  function stripMarks(s) {
    const d = sNormalize(s, 'NFD');
    let out = '';
    for (let i = 0; i < d.length; i++) {
      const c = sCharCodeAt(d, i);
      if (c >= 0x300 && c <= 0x36f) continue;
      out += d[i];
    }
    return out;
  }
  function compareCodeUnits(a, b) {
    return a < b ? -1 : a > b ? 1 : 0;
  }
  function chunkCompare(a, b, numeric) {
    if (!numeric) return compareCodeUnits(a, b);
    let i = 0;
    let j = 0;
    while (i < a.length && j < b.length) {
      const ca = sCharCodeAt(a, i);
      const cb = sCharCodeAt(b, j);
      const da = ca >= 48 && ca <= 57;
      const db = cb >= 48 && cb <= 57;
      if (da && db) {
        let ei = i;
        while (ei < a.length && sCharCodeAt(a, ei) >= 48 && sCharCodeAt(a, ei) <= 57) ei++;
        let ej = j;
        while (ej < b.length && sCharCodeAt(b, ej) >= 48 && sCharCodeAt(b, ej) <= 57) ej++;
        let na = sSlice(a, i, ei);
        let nb = sSlice(b, j, ej);
        let k = 0;
        while (k < na.length - 1 && na[k] === '0') k++;
        na = sSlice(na, k);
        k = 0;
        while (k < nb.length - 1 && nb[k] === '0') k++;
        nb = sSlice(nb, k);
        if (na.length !== nb.length) return na.length < nb.length ? -1 : 1;
        const c = compareCodeUnits(na, nb);
        if (c !== 0) return c;
        i = ei;
        j = ej;
        continue;
      }
      if (ca !== cb) return ca < cb ? -1 : 1;
      i++;
      j++;
    }
    return a.length - i < b.length - j ? -1 : a.length - i > b.length - j ? 1 : 0;
  }
  function collatorCompare(st, x, y) {
    const a = str(x);
    const b = str(y);
    if (a === b) return 0;
    const ignore = st.ignorePunctuation;
    const clean = (s) => {
      if (!ignore) return s;
      let out = '';
      for (let i = 0; i < s.length; i++) {
        const c = sCharCodeAt(s, i);
        if ((c >= 33 && c <= 47) || (c >= 58 && c <= 64) || (c >= 91 && c <= 96) || (c >= 123 && c <= 126) || c === 32) continue;
        out += s[i];
      }
      return out;
    };
    const pa = clean(a);
    const pb = clean(b);
    const base = chunkCompare(sToLower(stripMarks(pa)), sToLower(stripMarks(pb)), st.numeric);
    if (base !== 0 || st.sensitivity === 'base') return base;
    const accent = chunkCompare(sToLower(sNormalize(pa, 'NFD')), sToLower(sNormalize(pb, 'NFD')), st.numeric);
    if (accent !== 0 || st.sensitivity === 'accent') return accent;
    // 大小写：小写排在大写前（ICU 缺省 caseFirst "false" 的三级权重）。
    for (let i = 0; i < pa.length && i < pb.length; i++) {
      const ca = pa[i];
      const cb = pb[i];
      if (ca === cb) continue;
      const la = sToLower(ca) === ca;
      const lb = sToLower(cb) === cb;
      if (la !== lb) return (st.caseFirst === 'upper' ? !la : la) ? -1 : 1;
    }
    if (st.sensitivity === 'case') return 0;
    return chunkCompare(pa, pb, st.numeric);
  }
  class Collator {
    constructor(locales, options) {
      const o = options === undefined ? {} : options;
      const r = resolveLocale(locales, numberLocales);
      const usage = getOption(o, 'usage', toAllowed(['sort', 'search']), 'sort');
      const st = {
        __proto__: null, locale: r.locale, usage,
        sensitivity: getOption(o, 'sensitivity', toAllowed(['base', 'accent', 'case', 'variant']), 'variant'),
        ignorePunctuation: NativeBoolean(o.ignorePunctuation),
        numeric: NativeBoolean(o.numeric),
        caseFirst: getOption(o, 'caseFirst', toAllowed(['upper', 'lower', 'false']), 'false'),
      };
      weakMapSet(collatorState, this, st);
      const self = this;
      defineMethod(this, '_compare', (a, b) => collatorCompare(weakMapGet(collatorState, self), a, b));
    }
    get compare() {
      if (weakMapGet(collatorState, this) === undefined) throw new NativeTypeError('Illegal invocation');
      return this._compare;
    }
    resolvedOptions() {
      const st = weakMapGet(collatorState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      return {
        locale: st.locale, usage: st.usage, sensitivity: st.sensitivity,
        ignorePunctuation: st.ignorePunctuation, collation: 'default', numeric: st.numeric,
        caseFirst: st.caseFirst,
      };
    }
    static supportedLocalesOf(locales) {
      return supportedLocalesOf(numberLocales, locales);
    }
  }

  // ---- PluralRules（CLDR：en / de / it / nl / sv 等 one|other；fr / pt；ru / uk；pl；ja / zh / ko 只有 other）----
  const pluralState = new NativeWeakMap();
  function operands(n, minFrac, maxFrac) {
    const s = fixedDigits(mathAbs(n), minFrac, maxFrac);
    const dot = sIndexOf(s, '.');
    const i = +(dot < 0 ? s : sSlice(s, 0, dot));
    const f = dot < 0 ? '' : sSlice(s, dot + 1);
    return { __proto__: null, i, v: f.length, n: +s };
  }
  function pluralCategory(lang, type, n, minFrac, maxFrac) {
    const op = operands(n, minFrac, maxFrac);
    if (type === 'ordinal') {
      if (lang === 'en') {
        const m10 = op.i % 10;
        const m100 = op.i % 100;
        if (m10 === 1 && m100 !== 11) return 'one';
        if (m10 === 2 && m100 !== 12) return 'two';
        if (m10 === 3 && m100 !== 13) return 'few';
        return 'other';
      }
      if (lang === 'fr') return op.n === 1 ? 'one' : 'other';
      return 'other';
    }
    if (lang === 'ja' || lang === 'zh' || lang === 'ko' || lang === 'th' || lang === 'vi' || lang === 'id') return 'other';
    if (lang === 'fr' || lang === 'pt') return op.i === 0 || op.i === 1 ? 'one' : 'other';
    if (lang === 'ru' || lang === 'uk') {
      if (op.v !== 0) return 'other';
      const m10 = op.i % 10;
      const m100 = op.i % 100;
      if (m10 === 1 && m100 !== 11) return 'one';
      if (m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14)) return 'few';
      return 'many';
    }
    if (lang === 'pl') {
      if (op.v !== 0) return 'other';
      if (op.i === 1) return 'one';
      const m10 = op.i % 10;
      const m100 = op.i % 100;
      if (m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14)) return 'few';
      return 'many';
    }
    if (lang === 'cs') {
      if (op.v !== 0) return 'many';
      if (op.i === 1) return 'one';
      if (op.i >= 2 && op.i <= 4) return 'few';
      return 'other';
    }
    return op.i === 1 && op.v === 0 ? 'one' : 'other';
  }
  const pluralLocales = numberLocales;
  class PluralRules {
    constructor(locales, options) {
      const o = options === undefined ? {} : options;
      const r = resolveLocale(locales, pluralLocales);
      const type = getOption(o, 'type', toAllowed(['cardinal', 'ordinal']), 'cardinal');
      const minFrac = getNumberOption(o, 'minimumFractionDigits', 0, 100, 0);
      const maxFrac = getNumberOption(o, 'maximumFractionDigits', minFrac, 100, mathMax(3, minFrac));
      weakMapSet(pluralState, this, { __proto__: null, locale: r.locale, lang: r.lang, type, minFrac, maxFrac });
    }
    select(n) {
      const st = weakMapGet(pluralState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      const x = +n;
      if (x !== x || !numberIsFinite(x)) return 'other';
      return pluralCategory(st.lang, st.type, x, st.minFrac, st.maxFrac);
    }
    resolvedOptions() {
      const st = weakMapGet(pluralState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      return {
        locale: st.locale, type: st.type, minimumIntegerDigits: 1,
        minimumFractionDigits: st.minFrac, maximumFractionDigits: st.maxFrac,
      };
    }
    static supportedLocalesOf(locales) {
      return supportedLocalesOf(pluralLocales, locales);
    }
  }

  // ---- RelativeTimeFormat（en / ja / zh）----
  const rtfLocales = { __proto__: null, en: true, ja: true, zh: true };
  const rtfState = new NativeWeakMap();
  const rtfUnits = {
    __proto__: null, second: 'second', seconds: 'second', minute: 'minute', minutes: 'minute',
    hour: 'hour', hours: 'hour', day: 'day', days: 'day', week: 'week', weeks: 'week',
    month: 'month', months: 'month', quarter: 'quarter', quarters: 'quarter', year: 'year', years: 'year',
  };
  const cjkUnits = {
    __proto__: null,
    ja: { second: '秒', minute: '分', hour: '時間', day: '日', week: '週間', month: 'か月', quarter: '四半期', year: '年' },
    zh: { second: '秒钟', minute: '分钟', hour: '小时', day: '天', week: '周', month: '个月', quarter: '个季度', year: '年' },
  };
  const autoWords = {
    __proto__: null,
    en: {
      day: ['yesterday', 'today', 'tomorrow'], year: ['last year', 'this year', 'next year'],
      month: ['last month', 'this month', 'next month'], week: ['last week', 'this week', 'next week'],
      quarter: ['last quarter', 'this quarter', 'next quarter'], second: [null, 'now', null],
      hour: [null, 'this hour', null], minute: [null, 'this minute', null],
    },
    ja: {
      day: ['昨日', '今日', '明日'], year: ['昨年', '今年', '来年'], month: ['先月', '今月', '来月'],
      week: ['先週', '今週', '来週'], second: [null, '今', null],
    },
    zh: {
      day: ['昨天', '今天', '明天'], year: ['去年', '今年', '明年'], month: ['上个月', '本月', '下个月'],
      week: ['上周', '本周', '下周'], second: [null, '现在', null],
    },
  };
  class RelativeTimeFormat {
    constructor(locales, options) {
      const o = options === undefined ? {} : options;
      const r = resolveLocale(locales, rtfLocales);
      weakMapSet(rtfState, this, {
        __proto__: null, locale: r.locale, lang: r.lang,
        numeric: getOption(o, 'numeric', toAllowed(['always', 'auto']), 'always'),
        style: getOption(o, 'style', toAllowed(['long', 'short', 'narrow']), 'long'),
        nf: new NumberFormat(r.locale),
      });
    }
    format(value, unit) {
      const st = weakMapGet(rtfState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      const u = rtfUnits[str(unit)];
      if (u === undefined) throw new NativeRangeError('Invalid unit argument for format() \'' + str(unit) + '\'');
      const v = +value;
      if (!numberIsFinite(v)) throw new NativeRangeError('Invalid value');
      if (st.numeric === 'auto' && (v === -1 || v === 0 || v === 1)) {
        const words = autoWords[st.lang] !== undefined ? autoWords[st.lang][u] : undefined;
        const w = words === undefined ? null : words[v + 1];
        if (w !== null && w !== undefined) return w;
      }
      const past = v < 0 || (v === 0 && 1 / v < 0);
      const amount = st.nf.format(mathAbs(v));
      if (st.lang === 'en') {
        const plural = pluralCategory('en', 'cardinal', mathAbs(v), 0, 3) === 'one' ? '' : 's';
        const word = u + plural;
        return past ? amount + ' ' + word + ' ago' : 'in ' + amount + ' ' + word;
      }
      const label = cjkUnits[st.lang][u];
      if (st.lang === 'ja') return amount + ' ' + label + (past ? '前' : '後');
      return amount + label + (past ? '前' : '后');
    }
    resolvedOptions() {
      const st = weakMapGet(rtfState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      return { locale: st.locale, style: st.style, numeric: st.numeric, numberingSystem: 'latn' };
    }
    static supportedLocalesOf(locales) {
      return supportedLocalesOf(rtfLocales, locales);
    }
  }

  // ---- ListFormat（en / ja / zh）----
  const lfState = new NativeWeakMap();
  class ListFormat {
    constructor(locales, options) {
      const o = options === undefined ? {} : options;
      const r = resolveLocale(locales, rtfLocales);
      weakMapSet(lfState, this, {
        __proto__: null, locale: r.locale, lang: r.lang,
        type: getOption(o, 'type', toAllowed(['conjunction', 'disjunction', 'unit']), 'conjunction'),
        style: getOption(o, 'style', toAllowed(['long', 'short', 'narrow']), 'long'),
      });
    }
    format(items) {
      return partsToString(this.formatToParts(items));
    }
    formatToParts(items) {
      const st = weakMapGet(lfState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      const xs = list();
      for (const it of items) {
        if (typeof it !== 'string') throw new NativeTypeError('Iterable yielded ' + str(it) + ' which is not a string');
        listPush(xs, it);
      }
      const parts = list();
      const n = xs.length;
      for (let i = 0; i < n; i++) {
        if (i > 0) {
          let sep;
          const last = i === n - 1;
          if (st.lang === 'en') {
            if (st.type === 'unit') sep = st.style === 'narrow' ? ' ' : ', ';
            else if (last) {
              const word = st.type === 'disjunction' ? 'or' : st.style === 'long' ? 'and' : '&';
              sep = (n > 2 ? ', ' : ' ') + word + ' ';
              if (st.style === 'narrow' && st.type === 'conjunction') sep = n > 2 ? ', ' : ', ';
            } else sep = ', ';
          } else if (st.lang === 'ja') {
            sep = last && st.type === 'disjunction' ? 'または' : '、';
          } else {
            sep = last ? (st.type === 'disjunction' ? '或' : '和') : '、';
          }
          listPush(parts, part('literal', sep));
        }
        listPush(parts, part('element', xs[i]));
      }
      return toArray(parts);
    }
    resolvedOptions() {
      const st = weakMapGet(lfState, this);
      if (st === undefined) throw new NativeTypeError('Illegal invocation');
      return { locale: st.locale, type: st.type, style: st.style };
    }
    static supportedLocalesOf(locales) {
      return supportedLocalesOf(rtfLocales, locales);
    }
  }

  const Intl = {};
  defineMethod(Intl, 'NumberFormat', NumberFormat);
  defineMethod(Intl, 'DateTimeFormat', DateTimeFormat);
  defineMethod(Intl, 'Collator', Collator);
  defineMethod(Intl, 'PluralRules', PluralRules);
  defineMethod(Intl, 'RelativeTimeFormat', RelativeTimeFormat);
  defineMethod(Intl, 'ListFormat', ListFormat);
  defineMethod(Intl, 'getCanonicalLocales', function getCanonicalLocales(locales) {
    return toArray(requestedLocales(locales));
  });
  defineMethod(Intl, 'supportedValuesOf', function supportedValuesOf(key) {
    const k = str(key);
    if (k === 'timeZone') return ['Asia/Hong_Kong', 'Asia/Kolkata', 'Asia/Seoul', 'Asia/Shanghai', 'Asia/Singapore', 'Asia/Taipei', 'Asia/Tokyo', 'UTC'];
    if (k === 'calendar') return ['gregory'];
    if (k === 'numberingSystem') return ['latn'];
    if (k === 'collation') return ['default'];
    if (k === 'currency') return ['CNY', 'EUR', 'GBP', 'INR', 'JPY', 'KRW', 'USD'];
    if (k === 'unit') return ['byte', 'celsius', 'centimeter', 'day', 'gigabyte', 'gram', 'hour', 'kilobyte', 'kilogram', 'kilometer', 'kilometer-per-hour', 'liter', 'megabyte', 'meter', 'millimeter', 'minute', 'percent', 'second'];
    throw new NativeRangeError('Invalid key : ' + k);
  });
  objectDefineProperty(Intl, symbolToStringTag, { __proto__: null, value: 'Intl', configurable: true });
  if (global.Intl === undefined) defineGlobal('Intl', Intl);

  // 内建的区域敏感方法改走这里的 Intl 子集（与 Chromium 的 V8 + ICU 同一套语义；缺省参数时的
  // Date#toLocale*String 仍由 dom_shim.js 的确定性格式给出，结果与 en-US 一致）。
  defineMethod(numberProto, 'toLocaleString', function toLocaleString(locales, options) {
    const x = typeof this === 'number' ? this : reflectApply(numberProto.valueOf, this, []);
    return partsToString(formatNumberParts(nfOf(new NumberFormat(locales, options)), x));
  });
  if (NativeBigInt) {
    defineMethod(NativeBigInt.prototype, 'toLocaleString', function toLocaleString(locales, options) {
      return partsToString(formatNumberParts(nfOf(new NumberFormat(locales, options)), this));
    });
  }
  const dateProto = NativeDate.prototype;
  for (const [name, defaults] of [
    ['toLocaleDateString', { year: 'numeric', month: 'numeric', day: 'numeric' }],
    ['toLocaleTimeString', { hour: 'numeric', minute: '2-digit', second: '2-digit' }],
    ['toLocaleString', { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' }],
  ]) {
    const original = dateProto[name];
    defineMethod(dateProto, name, function (locales, options) {
      if (locales === undefined && options === undefined) return reflectApply(original, this, []);
      const t = dateGetTime(this);
      if (t !== t) return 'Invalid Date';
      let opts = options === undefined ? {} : options;
      let any = false;
      for (let i = 0; i < dateFields.length; i++) if (opts[dateFields[i]] !== undefined) any = true;
      if (opts.dateStyle !== undefined || opts.timeStyle !== undefined) any = true;
      if (!any) {
        const merged = {};
        for (const k of reflectOwnKeys(opts)) merged[k] = opts[k];
        for (const k of reflectOwnKeys(defaults)) merged[k] = defaults[k];
        opts = merged;
      }
      return partsToString(formatDateParts(dtfOf(new DateTimeFormat(locales, opts)), t));
    });
  }
  defineMethod(stringProto, 'localeCompare', function localeCompare(that, locales, options) {
    if (this === null || this === undefined) {
      throw new NativeTypeError('String.prototype.localeCompare called on null or undefined');
    }
    const st = { __proto__: null, sensitivity: 'variant', ignorePunctuation: false, numeric: false, caseFirst: 'false' };
    if (locales !== undefined || options !== undefined) {
      const c = new Collator(locales, options);
      return collatorCompare(weakMapGet(collatorState, c), this, that);
    }
    return collatorCompare(st, this, that);
  });
  void nativeLocaleCompare;

  // =====================================================================================
  // 12. 全局导出与交给 dom_shim.js 的钩子
  // =====================================================================================
  for (const [name, value] of [
    ['MutationObserver', MutationObserver], ['MutationRecord', MutationRecord],
    ['DOMRect', DOMRect], ['DOMRectReadOnly', DOMRectReadOnly], ['MediaQueryList', MediaQueryList],
    ['UIEvent', UIEvent], ['MouseEvent', MouseEvent], ['PointerEvent', PointerEvent],
    ['WheelEvent', WheelEvent], ['KeyboardEvent', KeyboardEvent], ['FocusEvent', FocusEvent],
    ['InputEvent', InputEvent], ['CompositionEvent', CompositionEvent],
    ['AnimationEvent', AnimationEvent], ['TransitionEvent', TransitionEvent],
    ['StorageEvent', StorageEvent],
    ['AbortController', AbortController], ['AbortSignal', AbortSignal], ['Storage', Storage],
    ['DOMParser', DOMParser], ['XMLSerializer', XMLSerializer], ['TextEncoder', TextEncoder],
    ['TextDecoder', TextDecoder], ['HTMLDocument', Document], ['CharacterData', Text],
  ]) {
    defineGlobal(name, value);
  }
  // 按元素名区分的接口名（instanceof 检查只到 HTMLElement 粒度：都指向 HTMLElement）。
  for (const name of [
    'HTMLDivElement', 'HTMLSpanElement', 'HTMLAnchorElement', 'HTMLInputElement',
    'HTMLSelectElement', 'HTMLOptionElement', 'HTMLTextAreaElement', 'HTMLButtonElement',
    'HTMLFormElement', 'HTMLLabelElement', 'HTMLImageElement', 'HTMLTemplateElement',
    'HTMLDetailsElement', 'HTMLTableElement', 'HTMLTableRowElement', 'HTMLTableCellElement',
    'HTMLScriptElement', 'HTMLStyleElement', 'HTMLParagraphElement', 'HTMLUListElement',
    'HTMLOListElement', 'HTMLLIElement', 'HTMLBodyElement', 'HTMLHeadElement', 'HTMLHtmlElement',
    'HTMLAudioElement', 'HTMLMediaElement', 'HTMLIFrameElement', 'HTMLCanvasElement', 'HTMLBRElement',
    'HTMLHeadingElement', 'HTMLPreElement', 'HTMLUnknownElement', 'HTMLLinkElement', 'HTMLMetaElement',
  ]) {
    if (global[name] === undefined) defineGlobal(name, HTMLElement);
  }

  return {
    __proto__: null,
    /* HOST_VIEWPORT_HOOK */
    preActivation,
    postActivation,
    clickElement,
    onAbort,
    epoch: currentEpoch,
    // anim_shim.js 交出动画状态的导出函数（见 animationState）。
    setLayoutAnimations(fn) {
      animationState = fn;
    },
    runScrollSteps,
    setCheckedness,
    setControlValue,
    // anim_shim.js 派发 CSS 动画 / 过渡事件用同一组事件类（与 createEvent、全局构造器一致）。
    AnimationEvent,
    TransitionEvent,
  };
}
