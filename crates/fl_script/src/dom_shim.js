// 词典用 DOM 子集与 W3C 事件/样式/虚拟时钟垫片（由 fl_script 在沙箱 QuickJS 上下文中初始化）。
// 零网络能力（不暴露 fetch / XMLHttpRequest / WebSocket / EventSource）。
//
// 本文件求值结果是一个函数，由 Rust 以 (globalThis, native, options) 调用一次：
// - `native` 是 Rust 原生桥，只存在于本闭包内，词典脚本无法取得；
// - 返回值是宿主入口（生命周期事件、点击、定时器），由 Rust 持有引用，不挂到任何全局对象上。
function installDom(global, native, options) {
  'use strict';

  // ---------- 初始化时捕获的内建 ----------
  // 词典脚本可以改写全局绑定（`JSON = …`）与内建对象 / 原型上的方法（`JSON.parse`、
  // `Array.prototype.map`、`Map.prototype.get`、`Array.prototype[Symbol.iterator]`、
  // `Object.prototype` 上的访问器……）。垫片若在运行时再去查找这些方法，脚本就能截获垫片
  // 传入的内部数据与闭包：改写 `JSON.parse` 可让 `wrapNode` 包装任意句柄，改写数组 `map`
  // 能拿到 `wrapNode` 回调，改写 `Map.prototype.get` 能让 `idOf` 接受伪造对象。
  //
  // 因此这里在任何词典脚本运行之前一次性捕获所需的全局构造函数与方法，之后垫片的运行时路径
  // 只经这些引用调用（`mapGet(nodeCache, k)` 而不是 `nodeCache.get(k)`）；内部数组 / Map
  // 不用 `for…of`、展开、数组解构（它们走可改写的迭代器协议），属性描述符、Proxy handler 与
  // 内部记录对象都不带原型（`__proto__: null`），缺失的键不会落到可改写的 `Object.prototype`。
  // 初始化阶段（脚本运行前）的代码不受此限制。
  const {
    Object: intrinsicObject,
    Array: intrinsicArray,
    String: intrinsicString,
    Number: intrinsicNumber,
    Boolean: intrinsicBoolean,
    Map: intrinsicMap,
    WeakMap: intrinsicWeakMap,
    Proxy: intrinsicProxy,
    Reflect: intrinsicReflect,
    JSON: intrinsicJSON,
    Math: intrinsicMath,
    Symbol: intrinsicSymbol,
    Error: intrinsicError,
    TypeError: intrinsicTypeError,
    Date: intrinsicDate,
    Int32Array: intrinsicInt32Array,
    Uint8Array: intrinsicUint8Array,
    RegExp: intrinsicRegExp,
    ArrayBuffer: intrinsicArrayBuffer,
  } = global;
  const reflectApply = intrinsicReflect.apply;
  const functionCall = Function.prototype.call;
  const functionBind = Function.prototype.bind;
  // `uncurry(Map.prototype.get)(m, k)` 等价于原始的 `m.get(k)`：绑定函数直接调用捕获的
  // `Function.prototype.call`，不再查找任何可改写的属性。
  const uncurry = (fn) => reflectApply(functionBind, functionCall, [fn]);

  const objectDefineProperty = intrinsicObject.defineProperty;
  const objectSetPrototypeOf = intrinsicObject.setPrototypeOf;
  const objectHasOwn = intrinsicObject.hasOwn;
  const jsonParse = intrinsicJSON.parse;
  const mathMax = intrinsicMath.max;
  const mathImul = intrinsicMath.imul;
  const reflectGet = intrinsicReflect.get;
  const reflectSet = intrinsicReflect.set;
  const NativeMap = intrinsicMap;
  const NativeWeakMap = intrinsicWeakMap;
  const NativeProxy = intrinsicProxy;
  const mapGet = uncurry(intrinsicMap.prototype.get);
  const mapSet = uncurry(intrinsicMap.prototype.set);
  const mapDelete = uncurry(intrinsicMap.prototype.delete);
  const mapForEach = uncurry(intrinsicMap.prototype.forEach);
  const weakMapGet = uncurry(intrinsicWeakMap.prototype.get);
  const weakMapSet = uncurry(intrinsicWeakMap.prototype.set);
  const arrayJoin = uncurry(intrinsicArray.prototype.join);
  const stringSlice = uncurry(intrinsicString.prototype.slice);
  const stringIndexOf = uncurry(intrinsicString.prototype.indexOf);
  const stringCharCodeAt = uncurry(intrinsicString.prototype.charCodeAt);
  const stringToLowerCase = uncurry(intrinsicString.prototype.toLowerCase);
  const stringToUpperCase = uncurry(intrinsicString.prototype.toUpperCase);
  const stringTrim = uncurry(intrinsicString.prototype.trim);
  const stringPadStart = uncurry(intrinsicString.prototype.padStart);
  const stringFromCharCode = intrinsicString.fromCharCode;

  // 原生桥不带原型：读一个它没有的键不会走到脚本在 `Object.prototype` 上装的访问器（那会把
  // `native` 作为 `this` 交出去）。
  objectSetPrototypeOf(native, null);

  // 内部列表：无原型数组，按下标读写不会触发 `Array.prototype` 上脚本装的访问器。
  function newList() {
    const list = [];
    objectSetPrototypeOf(list, null);
    return list;
  }

  function listPush(list, value) {
    list[list.length] = value;
  }

  // 为新对象定义普通数据属性（等价于赋值，但不会触发原型链上脚本装的 setter）。
  function defineData(obj, name, value) {
    objectDefineProperty(obj, name, {
      __proto__: null,
      value,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }

  function startsWithAt(s, prefix, at) {
    if (s.length - at < prefix.length) return false;
    for (let i = 0; i < prefix.length; i++) {
      if (stringCharCodeAt(s, at + i) !== stringCharCodeAt(prefix, i)) return false;
    }
    return true;
  }

  // ASCII 空白（HTML 的 class / token 分隔符）。
  function isAsciiSpace(c) {
    return c === 32 || c === 9 || c === 10 || c === 12 || c === 13;
  }

  // 按 ASCII 空白切分（不经过正则与可改写的 `split`）。
  function splitTokens(raw) {
    const out = newList();
    const s = intrinsicString(raw);
    let start = -1;
    for (let i = 0; i <= s.length; i++) {
      const space = i === s.length || isAsciiSpace(stringCharCodeAt(s, i));
      if (space) {
        if (start >= 0) listPush(out, stringSlice(s, start, i));
        start = -1;
      } else if (start < 0) {
        start = i;
      }
    }
    return out;
  }

  function listIndexOf(list, value) {
    for (let i = 0; i < list.length; i++) {
      if (list[i] === value) return i;
    }
    return -1;
  }

  // 把内部列表复制成交给脚本的普通数组。
  function toScriptArray(list) {
    const out = new intrinsicArray(list.length);
    for (let i = 0; i < list.length; i++) out[i] = list[i];
    return out;
  }

  const maxErrorChars = mathMax(0, intrinsicNumber(options.maxErrorChars) || 0);
  const documentHandle = intrinsicNumber(options.documentHandle) || 0;
  // 文档是否启用脚本：禁用时（不带 allow-scripts 的沙箱）内联事件处理器不编译。
  const scriptingEnabled = options.scripting !== false;
  // 虚拟时钟起点（Date.now() 的初值）。performance.now()、event.timeStamp 与 requestAnimationFrame
  // 的时间戳按浏览器语义取「文档创建以来」的毫秒数，即虚拟时钟减去起点。
  const virtualEpoch = intrinsicNumber(options.virtualEpoch) || 0;
  // 设备像素比（window.devicePixelRatio）：宿主按当前渲染的设备像素比给出，Rust 侧已保证是正的有限数。
  const devicePixelRatio = intrinsicNumber(options.devicePixelRatio) || 1;
  function perfNow() {
    return native.now() - virtualEpoch;
  }
  // 句柄 → 包装对象（同一节点始终是同一个包装）。
  const nodeCache = new NativeMap();
  // 包装对象 → 句柄：`idOf` 只认这里登记过的对象（不读脚本可伪造的 `_id`）。
  const wrapperIds = new NativeWeakMap();
  // DOMTokenList → 所属元素句柄（不放在脚本可改写的属性上）。
  const tokenListIds = new NativeWeakMap();
  const listenerMap = new NativeMap();
  const timerCallbacks = new NativeMap();
  let readyStateValue = 'loading';
  // 事件处理器：target → (处理器名 → 记录)，见「事件处理器」一节。
  const handlerRecords = new NativeMap();
  // 编译内联事件处理器与跨 realm 反序列化用到的内建（脚本改写全局 Function / Object.keys 不影响垫片）。
  const intrinsicFunction = (function () {}).constructor;
  const objectKeys = intrinsicObject.keys;
  const objectGetOwnPropertyDescriptor = intrinsicObject.getOwnPropertyDescriptor;
  // web_shim.js 交回的钩子（on* 处理器、click 激活行为、AbortSignal），初始化末尾赋值。
  let webHooks = null;

  // `fontSize` → `font-size`（逐字符处理，不经过可改写的正则 / `replace`）。
  function camelToKebab(prop) {
    if (prop === 'cssFloat' || prop === 'styleFloat') return 'float';
    if (startsWithAt(prop, '--', 0)) return prop;
    let out = '';
    for (let i = 0; i < prop.length; i++) {
      const c = stringCharCodeAt(prop, i);
      out += c >= 65 && c <= 90 ? '-' + stringFromCharCode(c + 32) : stringFromCharCode(c);
    }
    return out;
  }

  class DOMException extends intrinsicError {
    constructor(message, name) {
      super(message === undefined ? '' : intrinsicString(message));
      this.name = name === undefined ? 'Error' : intrinsicString(name);
    }
  }

  // 原生桥的变更类调用失败时返回 "Name:message" 字符串，这里转成 DOMException。
  function domResult(r) {
    if (typeof r === 'string') {
      const i = stringIndexOf(r, ':');
      throw new DOMException(stringSlice(r, i + 1), stringSlice(r, 0, i));
    }
    return r;
  }

  // 可能撞上 Rust 侧配额（属性 / 文本字节、属性条数、定时器个数）的原生调用：失败时同样抛
  // DOMException（QuotaExceededError），脚本可以捕获。
  for (const name of ['setAttr', 'setText', 'scheduleTimer', 'postMessage']) {
    const raw = native[name];
    native[name] = function (...args) {
      return domResult(reflectApply(raw, native, args));
    };
  }

  // 只接受本垫片创建的节点包装对象，拒绝 `{ _id: 123 }`、Proxy 等伪造对象。
  function idOf(node, what) {
    if (node !== null && typeof node === 'object') {
      const id = weakMapGet(wrapperIds, node);
      if (id !== undefined) return id;
    }
    throw new intrinsicTypeError((what || 'parameter') + " is not of type 'Node'.");
  }

  // 原型方法 / 访问器的接收者校验（`Node.prototype.appendChild.call({ _id: 1 }, …)` 抛 TypeError）。
  function thisId(self) {
    if (self !== null && typeof self === 'object') {
      const id = weakMapGet(wrapperIds, self);
      if (id !== undefined) return id;
    }
    throw new intrinsicTypeError('Illegal invocation');
  }

  function createComputedStyleProxy(styleObj) {
    function getPropertyValue(name) {
      const key = stringToLowerCase(stringTrim(intrinsicString(name)));
      return objectHasOwn(styleObj, key) ? styleObj[key] : '';
    }
    const target = { getPropertyValue };
    return new NativeProxy(target, {
      __proto__: null,
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return reflectGet(obj, prop, receiver);
        }
        return getPropertyValue(camelToKebab(intrinsicString(prop)));
      },
    });
  }

  // classList：所属元素句柄存在垫片私有的 WeakMap 里，脚本改不了它指向哪个节点。
  function tokenListId(self) {
    if (self !== null && typeof self === 'object') {
      const id = weakMapGet(tokenListIds, self);
      if (id !== undefined) return id;
    }
    throw new intrinsicTypeError('Illegal invocation');
  }

  function readTokens(id) {
    return splitTokens(native.getAttr(id, 'class') || '');
  }

  function saveTokens(id, list) {
    native.setAttr(id, 'class', arrayJoin(list, ' '));
  }

  class DOMTokenList {
    constructor(nodeId) {
      weakMapSet(tokenListIds, this, nodeId);
    }
    get length() {
      return readTokens(tokenListId(this)).length;
    }
    item(index) {
      const list = readTokens(tokenListId(this));
      return index >= 0 && index < list.length ? list[index] : null;
    }
    contains(token) {
      return listIndexOf(readTokens(tokenListId(this)), intrinsicString(token)) >= 0;
    }
    add(...tokens) {
      const id = tokenListId(this);
      const list = readTokens(id);
      for (let i = 0; i < tokens.length; i++) {
        const s = stringTrim(intrinsicString(tokens[i]));
        if (s && listIndexOf(list, s) < 0) listPush(list, s);
      }
      saveTokens(id, list);
    }
    remove(...tokens) {
      const id = tokenListId(this);
      const rm = newList();
      for (let i = 0; i < tokens.length; i++) listPush(rm, stringTrim(intrinsicString(tokens[i])));
      const old = readTokens(id);
      const kept = newList();
      for (let i = 0; i < old.length; i++) {
        if (listIndexOf(rm, old[i]) < 0) listPush(kept, old[i]);
      }
      saveTokens(id, kept);
    }
    toggle(token, force) {
      const s = stringTrim(intrinsicString(token));
      const has = this.contains(s);
      if (force === true) {
        this.add(s);
        return true;
      }
      if (force === false) {
        this.remove(s);
        return false;
      }
      if (has) {
        this.remove(s);
        return false;
      }
      this.add(s);
      return true;
    }
    replace(oldTok, newTok) {
      const id = tokenListId(this);
      const list = readTokens(id);
      const idx = listIndexOf(list, intrinsicString(oldTok));
      if (idx < 0) return false;
      list[idx] = intrinsicString(newTok);
      saveTokens(id, list);
      return true;
    }
    toString() {
      return native.getAttr(tokenListId(this), 'class') || '';
    }
  }

  class Event {
    constructor(type, init) {
      const opts = init || {};
      this.type = intrinsicString(type);
      this.bubbles = intrinsicBoolean(opts.bubbles);
      this.cancelable = intrinsicBoolean(opts.cancelable);
      this.composed = intrinsicBoolean(opts.composed);
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this.eventPhase = 0;
      // 与浏览器一致取 DOMHighResTimeStamp（文档创建以来的虚拟毫秒数，与 performance.now() 同一时间轴）。
      this.timeStamp = perfNow();
      // 脚本创建 / 派发的事件都不是可信事件（宿主步骤与参考端一样经 click() 等合成）。
      this.isTrusted = false;
      this._stopped = false;
      this._immediateStopped = false;
      this._inPassive = false;
      this._dispatching = false;
      this._path = null;
    }
    preventDefault() {
      // passive 监听器里调用无效（DOM §2.9「set the canceled flag」）。
      if (this.cancelable && !this._inPassive) this.defaultPrevented = true;
    }
    stopPropagation() {
      this._stopped = true;
    }
    stopImmediatePropagation() {
      this._stopped = true;
      this._immediateStopped = true;
    }
  }

  class CustomEvent extends Event {
    constructor(type, init) {
      super(type, init);
      this.detail = init && 'detail' in init ? init.detail : null;
    }
  }

  function normalizeCapture(options) {
    if (typeof options === 'boolean') return options;
    if (options && typeof options === 'object') return intrinsicBoolean(options.capture);
    return false;
  }

  // 监听器表：target → (type → 内部列表 [{fn, capture, once}])。列表与记录都不带原型。
  function addListener(target, type, fn, capture, once, passive) {
    let map = mapGet(listenerMap, target);
    if (!map) {
      map = new NativeMap();
      mapSet(listenerMap, target, map);
    }
    let list = mapGet(map, type);
    if (!list) {
      list = newList();
      mapSet(map, type, list);
    }
    for (let i = 0; i < list.length; i++) {
      if (list[i].fn === fn && list[i].capture === capture && !list[i].removed) return false;
    }
    listPush(list, { __proto__: null, fn, capture, once, passive: passive === true, removed: false });
    return true;
  }

  function removeListener(target, type, fn, capture) {
    const map = mapGet(listenerMap, target);
    if (!map) return;
    const list = mapGet(map, type);
    if (!list) return;
    const kept = newList();
    for (let i = 0; i < list.length; i++) {
      const e = list[i];
      // 正在派发的快照里还留着它：打上 removed 标记，派发时跳过（DOM §2.10 的 removed 标志）。
      if (e.fn !== fn || e.capture !== capture) listPush(kept, e);
      else e.removed = true;
    }
    mapSet(map, type, kept);
    /* HOST_REMOVE_EMPTY */
  }

  function invokeTargetListeners(target, event, capturePhase) {
    // 内联事件处理器（content attribute）在第一次派发到这个目标时登记进监听器表。
    prepareEventHandler(target, event.type);
    const map = mapGet(listenerMap, target);
    if (!map) return;
    const type = event.type;
    const entries = mapGet(map, type);
    if (!entries || entries.length === 0) return;

    // window 的监听器登记在内部的 windowEvents 上，脚本看到的 currentTarget / this 是 window。
    const current = target === windowEvents ? global : target;
    event.currentTarget = current;
    // 先复制：监听器里增删监听器不影响本轮派发。
    const snapshot = newList();
    for (let i = 0; i < entries.length; i++) listPush(snapshot, entries[i]);
    for (let i = 0; i < snapshot.length; i++) {
      const entry = snapshot[i];
      if (event._immediateStopped) break;
      if (entry.removed) continue;
      if (entry.capture !== capturePhase) continue;
      if (entry.once) {
        removeListener(target, type, entry.fn, entry.capture);
      }
      // 监听器抛错只上报、不打断后续监听器与事件传播（与浏览器一致）。
      event._inPassive = entry.passive === true;
      try {
        if (typeof entry.fn === 'function') {
          reflectApply(entry.fn, current, [event]);
        } else if (entry.fn && typeof entry.fn.handleEvent === 'function') {
          entry.fn.handleEvent(event);
        }
      } catch (err) {
        reportError(err);
      }
      event._inPassive = false;
    }
  }

  // 事件路径：沿 Rust 侧的真实父链向上（不调用脚本可改写的 `parentNode` 访问器），
  // 主文档之后接 window。
  function buildEventPath(target) {
    const path = newList();
    let cur = target;
    while (cur) {
      listPush(path, cur);
      if (cur === documentNode) {
        // 主文档之后是 window（监听器登记在 windowEvents 上）。
        listPush(path, windowEvents);
        break;
      }
      const id = weakMapGet(wrapperIds, cur);
      if (id === undefined) break;
      cur = wrapNullable(native.getParent(id));
    }
    return path;
  }

  function reportError(err) {
    let text;
    try {
      // QuickJS 的 `stack` 只有调用帧、不含 "Name: message"，两者拼起来上报。
      text = intrinsicString(err);
      const stack = err !== null && typeof err === 'object' ? err.stack : undefined;
      if (typeof stack === 'string' && stack !== '') text += '\n' + stack;
    } catch (_) {
      text = '<无法转成字符串的异常>';
    }
    // Rust 侧错误列表有字节配额；超长文本先在这里截断，不把整份复制过去。
    if (text.length > maxErrorChars) text = stringSlice(text, 0, maxErrorChars);
    native.reportError(text);
  }

  class EventTarget {
    addEventListener(type, fn, options) {
      if (!fn) return;
      const capture = normalizeCapture(options);
      const isObj = options !== null && typeof options === 'object';
      const once = intrinsicBoolean(isObj && options.once);
      const passive = intrinsicBoolean(isObj && options.passive);
      const signal = isObj ? options.signal : undefined;
      const target = this;
      const key = intrinsicString(type);
      // signal 选项：已中止则不添加；否则中止时移除（DOM §2.7 add an event listener）。
      if (signal !== undefined && webHooks !== null) {
        if (!webHooks.onAbort(signal, () => removeListener(target, key, fn, capture))) return;
      }
      addListener(this, key, fn, capture, once, passive);
    }

    removeEventListener(type, fn, options) {
      removeListener(this, intrinsicString(type), fn, normalizeCapture(options));
    }

    dispatchEvent(event) {
      if (event === null || typeof event !== 'object' || !(event instanceof Event)) {
        throw new intrinsicTypeError(
          "Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.");
      }
      if (event._dispatching || event._initialized === false) {
        throw new DOMException(
          "Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.",
          'InvalidStateError');
      }
      event._dispatching = true;
      event.target = this === windowEvents ? global : this;
      const path = buildEventPath(this);
      event._path = newList();
      for (let i = 0; i < path.length; i++) {
        listPush(event._path, path[i] === windowEvents ? global : path[i]);
      }
      // click 的激活行为（复选框切换、<summary>、<label>）：派发前 legacy-pre-activation。
      const activation = webHooks !== null ? webHooks.preActivation(this, event) : null;
      // 1. 捕获阶段（从 window/document 向下至目标父节点）
      event.eventPhase = 1;
      for (let i = path.length - 1; i > 0; i--) {
        if (event._stopped) break;
        invokeTargetListeners(path[i], event, true);
      }
      // 2. 目标阶段
      if (!event._stopped) {
        event.eventPhase = 2;
        invokeTargetListeners(this, event, true);
        if (!event._immediateStopped) {
          invokeTargetListeners(this, event, false);
        }
      }
      // 3. 冒泡阶段
      if (event.bubbles && !event._stopped) {
        event.eventPhase = 3;
        for (let i = 1; i < path.length; i++) {
          if (event._stopped) break;
          invokeTargetListeners(path[i], event, false);
        }
      }
      event.currentTarget = null;
      event.eventPhase = 0;
      event._dispatching = false;
      event._path = null;
      if (webHooks !== null) webHooks.postActivation(activation, event);
      return !event.defaultPrevented;
    }
  }

  // 原生桥返回的句柄列表（JSON 串）→ 包装对象数组。解析与遍历都只用捕获的内建；结果数组
  // 本来就交给脚本，按下标赋值即可。
  function wrapIdList(json) {
    const ids = jsonParse(json);
    // JSON 数组的每个下标都是自有数据属性。直接替换，避免写入空槽时
    // 意外执行页面安装在 Array.prototype 上的 setter 并改变原生命中结果。
    for (let i = 0; i < ids.length; i++) ids[i] = wrapNode(ids[i]);
    return ids;
  }

  function wrapNullable(id) {
    return id < 0 ? null : wrapNode(id);
  }

  class Node extends EventTarget {
    constructor(id, nodeType, nodeName) {
      super();
      // `_id` 只作信息展示；垫片识别包装对象只看私有的 wrapperIds。
      objectDefineProperty(this, '_id', {
        __proto__: null,
        value: id,
        writable: false,
        enumerable: false,
        configurable: false,
      });
      defineData(this, 'nodeType', nodeType);
      defineData(this, 'nodeName', nodeName);
      defineData(this, 'namespaceURI', null);
    }
    get ownerDocument() {
      thisId(this);
      return this.nodeType === 9 ? null : documentNode;
    }
    get parentNode() {
      return wrapNullable(native.getParent(thisId(this)));
    }
    get parentElement() {
      const p = wrapNullable(native.getParent(thisId(this)));
      return p && p.nodeType === 1 ? p : null;
    }
    get childNodes() {
      return wrapIdList(native.getChildNodesJson(thisId(this)));
    }
    get firstChild() {
      const list = wrapIdList(native.getChildNodesJson(thisId(this)));
      return list.length > 0 ? list[0] : null;
    }
    get lastChild() {
      const list = wrapIdList(native.getChildNodesJson(thisId(this)));
      return list.length > 0 ? list[list.length - 1] : null;
    }
    get previousSibling() {
      return wrapNullable(native.getSibling(thisId(this), -1, false));
    }
    get nextSibling() {
      return wrapNullable(native.getSibling(thisId(this), 1, false));
    }
    get textContent() {
      return native.getText(thisId(this));
    }
    set textContent(val) {
      domResult(native.setText(thisId(this), val == null ? '' : intrinsicString(val)));
    }
    get nodeValue() {
      const id = thisId(this);
      if (this.nodeType === 3 || this.nodeType === 8) return native.getText(id);
      return null;
    }
    set nodeValue(val) {
      const id = thisId(this);
      if (this.nodeType === 3 || this.nodeType === 8) {
        domResult(native.setText(id, val == null ? '' : intrinsicString(val)));
      }
    }
    get isConnected() {
      return native.isConnected(thisId(this));
    }
    appendChild(child) {
      domResult(native.appendChild(thisId(this), idOf(child, 'node')));
      return child;
    }
    insertBefore(newChild, refChild) {
      const id = thisId(this);
      const refId = refChild == null ? -1 : idOf(refChild, 'child');
      domResult(native.insertBefore(id, idOf(newChild, 'node'), refId));
      return newChild;
    }
    removeChild(child) {
      domResult(native.removeChild(thisId(this), idOf(child, 'child')));
      return child;
    }
    replaceChild(newChild, oldChild) {
      const id = thisId(this);
      domResult(native.replaceChild(id, idOf(newChild, 'node'), idOf(oldChild, 'child')));
      return oldChild;
    }
    cloneNode(deep) {
      return wrapNode(domResult(native.cloneNode(thisId(this), intrinsicBoolean(deep))));
    }
    contains(other) {
      const id = thisId(this);
      if (other == null) return false;
      return native.contains(id, idOf(other, 'other'));
    }
    compareDocumentPosition(other) {
      return native.comparePos(thisId(this), idOf(other, 'other'));
    }
    hasChildNodes() {
      return jsonParse(native.getChildNodesJson(thisId(this))).length > 0;
    }
    remove() {
      const id = thisId(this);
      const parent = native.getParent(id);
      if (parent >= 0) domResult(native.removeChild(parent, id));
    }
  }

  Node.ELEMENT_NODE = 1;
  Node.TEXT_NODE = 3;
  Node.COMMENT_NODE = 8;
  Node.DOCUMENT_NODE = 9;
  Node.DOCUMENT_FRAGMENT_NODE = 11;

  class Text extends Node {
    constructor(id) {
      super(id, 3, '#text');
    }
    get data() {
      return native.getText(thisId(this));
    }
    set data(val) {
      domResult(native.setText(thisId(this), val == null ? '' : intrinsicString(val)));
    }
    get length() {
      return native.getText(thisId(this)).length;
    }
  }

  class Comment extends Node {
    constructor(id) {
      super(id, 8, '#comment');
    }
    get data() {
      return native.getText(thisId(this));
    }
    set data(val) {
      domResult(native.setText(thisId(this), val == null ? '' : intrinsicString(val)));
    }
  }

  class DocumentFragment extends Node {
    constructor(id) {
      super(id, 11, '#document-fragment');
    }
    get children() {
      return wrapIdList(native.getChildrenJson(thisId(this)));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(thisId(this), intrinsicString(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(native.queryAllJson(thisId(this), intrinsicString(sel)));
    }
  }

  class Element extends Node {
    constructor(id, tagLower) {
      const upper = stringToUpperCase(tagLower);
      super(id, 1, upper);
      defineData(this, 'tagName', upper);
      defineData(this, '_classList', new DOMTokenList(id));
    }
    // style / dataset 由 web_shim.js 按元素惰性创建（CSSStyleDeclaration 与 DOMStringMap）。
    get classList() {
      thisId(this);
      return this._classList;
    }
    get id() {
      return native.getAttr(thisId(this), 'id') || '';
    }
    set id(val) {
      native.setAttr(thisId(this), 'id', intrinsicString(val));
    }
    get className() {
      return native.getAttr(thisId(this), 'class') || '';
    }
    set className(val) {
      native.setAttr(thisId(this), 'class', intrinsicString(val));
    }
    get href() {
      return native.getAttr(thisId(this), 'href') || '';
    }
    set href(val) {
      native.setAttr(thisId(this), 'href', intrinsicString(val));
    }
    get src() {
      return native.getAttr(thisId(this), 'src') || '';
    }
    set src(val) {
      native.setAttr(thisId(this), 'src', intrinsicString(val));
    }
    // iframe 的 srcdoc 反射 content attribute（设置即替换子文档，由宿主按属性加载）。
    get srcdoc() {
      return native.getAttr(thisId(this), 'srcdoc') || '';
    }
    set srcdoc(val) {
      native.setAttr(thisId(this), 'srcdoc', intrinsicString(val));
    }
    get type() {
      return native.getAttr(thisId(this), 'type') || '';
    }
    set type(val) {
      native.setAttr(thisId(this), 'type', intrinsicString(val));
    }
    get value() {
      const v = native.getAttr(thisId(this), 'value');
      return v === null ? '' : v;
    }
    set value(val) {
      native.setAttr(thisId(this), 'value', intrinsicString(val));
    }
    get checked() {
      return native.hasAttr(thisId(this), 'checked');
    }
    // 设置 checkedness：单选按钮设为真时同组其它单选按钮随之取消（web_shim.js 的 setCheckedness，
    // 与激活行为、RadioNodeList.value 写入共用一套）。
    set checked(val) {
      const id = thisId(this);
      if (webHooks !== null) {
        webHooks.setCheckedness(this, !!val);
        return;
      }
      if (val) native.setAttr(id, 'checked', '');
      else native.removeAttr(id, 'checked');
    }
    get disabled() {
      return native.hasAttr(thisId(this), 'disabled');
    }
    set disabled(val) {
      const id = thisId(this);
      if (val) native.setAttr(id, 'disabled', '');
      else native.removeAttr(id, 'disabled');
    }
    get innerHTML() {
      return native.getInnerHtml(thisId(this));
    }
    set innerHTML(val) {
      domResult(native.setInnerHtml(thisId(this), val == null ? '' : intrinsicString(val)));
    }
    get outerHTML() {
      return native.getOuterHtml(thisId(this));
    }
    get text() {
      return native.getText(thisId(this));
    }
    set text(val) {
      domResult(native.setText(thisId(this), val == null ? '' : intrinsicString(val)));
    }
    get children() {
      return wrapIdList(native.getChildrenJson(thisId(this)));
    }
    get firstElementChild() {
      const c = wrapIdList(native.getChildrenJson(thisId(this)));
      return c.length > 0 ? c[0] : null;
    }
    get lastElementChild() {
      const c = wrapIdList(native.getChildrenJson(thisId(this)));
      return c.length > 0 ? c[c.length - 1] : null;
    }
    get previousElementSibling() {
      return wrapNullable(native.getSibling(thisId(this), -1, true));
    }
    get nextElementSibling() {
      return wrapNullable(native.getSibling(thisId(this), 1, true));
    }
    get attributes() {
      const pairs = jsonParse(native.getAttrsJson(thisId(this)));
      const list = newList();
      for (let i = 0; i < pairs.length; i++) {
        listPush(list, { name: pairs[i][0], value: pairs[i][1], specified: true });
      }
      return toScriptArray(list);
    }
    getAttribute(name) {
      return native.getAttr(thisId(this), intrinsicString(name));
    }
    setAttribute(name, value) {
      const id = thisId(this);
      const key = intrinsicString(name);
      const text = intrinsicString(value);
      // 事件处理器 content attribute：先登记处理器（此前已有的属性占住原来的监听器位置），再改属性。
      const rec = handlerRecordForAttribute(this, id, stringToLowerCase(key));
      native.setAttr(id, key, text);
      if (rec !== null) setRawHandler(rec, text, id);
    }
    removeAttribute(name) {
      const id = thisId(this);
      const key = intrinsicString(name);
      const rec = handlerRecordForAttribute(this, id, stringToLowerCase(key));
      native.removeAttr(id, key);
      if (rec !== null) clearHandler(rec);
    }
    // HTML §4.8.5：iframe 的 contentWindow / contentDocument。子框架由宿主在当前任务结束后加载，
    // 加载前为 null（非 iframe 元素为 undefined）；跨源时 contentWindow 是跨源窗口代理、
    // contentDocument 为 null。
    get contentWindow() {
      const id = thisId(this);
      if (!isIframe(id)) return undefined;
      return windowFor(native.frameRealm(id));
    }
    get contentDocument() {
      const id = thisId(this);
      if (!isIframe(id)) return undefined;
      const realm = native.frameRealm(id);
      if (realm < 0) return null;
      const win = native.realmWindow(realm);
      return win === null ? null : reflectGet(win, 'document');
    }
    hasAttribute(name) {
      return native.hasAttr(thisId(this), intrinsicString(name));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(thisId(this), intrinsicString(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(native.queryAllJson(thisId(this), intrinsicString(sel)));
    }
    getElementsByTagName(tag) {
      return wrapIdList(native.getByTagJson(thisId(this), intrinsicString(tag)));
    }
    getElementsByClassName(cls) {
      return wrapIdList(native.getByClassJson(thisId(this), intrinsicString(cls)));
    }
    matches(sel) {
      return native.matches(thisId(this), intrinsicString(sel));
    }
    webkitMatchesSelector(sel) {
      return this.matches(sel);
    }
    closest(sel) {
      let cur = this;
      while (cur && cur.nodeType === 1) {
        if (cur.matches(sel)) return cur;
        cur = cur.parentElement;
      }
      return null;
    }
    click() {
      thisId(this);
      // 合成 PointerEvent 并执行激活行为（web_shim.js clickElement）。
      webHooks.clickElement(this);
    }
    getBoundingClientRect() {
      return jsonParse(native.getRectJson(thisId(this)));
    }
    getClientRects() {
      const r = jsonParse(native.getRectJson(thisId(this)));
      return r.width > 0 || r.height > 0 ? [r] : [];
    }
    get offsetWidth() {
      return jsonParse(native.getRectJson(thisId(this))).width;
    }
    get offsetHeight() {
      return jsonParse(native.getRectJson(thisId(this))).height;
    }
    get clientWidth() {
      return this.offsetWidth;
    }
    get clientHeight() {
      return this.offsetHeight;
    }
    get scrollWidth() {
      return this.offsetWidth;
    }
    get scrollHeight() {
      return this.offsetHeight;
    }
    get offsetParent() {
      return this.parentElement;
    }
  }

  let activeElement = null;
  function emit(target, type, bubbles) {
    reflectApply(originalDispatch, target, [new Event(type, { bubbles })]);
  }
  function focusElement(target) {
    if (target === activeElement || (target && target.disabled)) return;
    const previous = activeElement;
    activeElement = null;
    /* HOST_ANCHOR_FOCUS */
    if (previous) {
      emit(previous, 'blur', false);
      emit(previous, 'focusout', true);
    }
    if (target) {
      activeElement = target;
      /* HOST_ANCHOR_FOCUS */
      emit(target, 'focus', false);
      emit(target, 'focusin', true);
    }
  }
  function setOpen(id, flag) {
    if (native.hasAttr(id, 'open') === flag) return;
    if (flag) native.setAttr(id, 'open', '');
    else native.removeAttr(id, 'open');
    scheduleCallback(() => emit(wrapNode(id), 'toggle', false), 0, false, []);
  }

  class HTMLElement extends Element {
    focus() { focusElement(this); }
    blur() { if (activeElement === this) focusElement(null); }
    get open() { return native.hasAttr(this._id, 'open'); }
    set open(flag) { setOpen(this._id, Boolean(flag)); }
  }

  /* HOST_CARD_COMMAND */
  /* HOST_MEDIA_INTERFACES */
  class Document extends Node {
    constructor(id) {
      super(id, 9, '#document');
      defineData(this, 'compatMode', native.getCompatMode(id));
      defineData(this, 'defaultView', global);
      defineData(this, 'location', global.location);
      defineData(this, 'implementation', {
        createHTMLDocument() {
          return wrapNode(domResult(native.createSubDocument()));
        },
      });
    }
    get activeElement() { return activeElement || this.body; }
    get readyState() {
      thisId(this);
      return readyStateValue;
    }
    get documentElement() {
      return wrapNullable(native.getSpecialNode(thisId(this), 'html'));
    }
    get head() {
      return wrapNullable(native.getSpecialNode(thisId(this), 'head'));
    }
    get body() {
      return wrapNullable(native.getSpecialNode(thisId(this), 'body'));
    }
    // HTML §3.1.3 document.title：树序第一个 title 元素的子文本内容（只取直接子 Text 节点），
    // 去掉首尾 ASCII 空白并把内部连续 ASCII 空白折叠成一个空格；没有 title 元素时为空串。
    get title() {
      const id = thisId(this);
      const el = native.queryOne(id, 'title');
      if (el < 0) return '';
      const ids = jsonParse(native.getChildNodesJson(el));
      const parts = new intrinsicArray(0);
      for (let i = 0; i < ids.length; i++) {
        if (wrapNode(ids[i]).nodeType === 3) parts[parts.length] = native.getText(ids[i]);
      }
      const raw = arrayJoin(parts, '');
      const out = new intrinsicArray(0);
      let word = '';
      for (let i = 0; i < raw.length; i++) {
        const c = stringCharCodeAt(raw, i);
        // ASCII 空白：TAB、LF、FF、CR、SPACE。
        if (c === 9 || c === 10 || c === 12 || c === 13 || c === 32) {
          if (word !== '') out[out.length] = word;
          word = '';
        } else {
          word += raw[i];
        }
      }
      if (word !== '') out[out.length] = word;
      return arrayJoin(out, ' ');
    }
    // 设置：有 title 元素就替换它的全部子节点为一个文本节点；没有时在 head 里追加一个（无 head 则不做事）。
    set title(value) {
      const id = thisId(this);
      const text = intrinsicString(value);
      let el = native.queryOne(id, 'title');
      if (el < 0) {
        const head = native.getSpecialNode(id, 'head');
        if (head < 0) return;
        el = domResult(native.createElem('title'));
        domResult(native.appendChild(head, el));
      }
      domResult(native.setText(el, text));
    }
    createElement(tag) {
      thisId(this);
      return wrapNode(domResult(native.createElem(intrinsicString(tag))));
    }
    createElementNS(_, tag) {
      return this.createElement(tag);
    }
    createTextNode(text) {
      thisId(this);
      return wrapNode(domResult(native.createText(intrinsicString(text))));
    }
    createComment(text) {
      thisId(this);
      return wrapNode(domResult(native.createComment(intrinsicString(text))));
    }
    createDocumentFragment() {
      thisId(this);
      return wrapNode(domResult(native.createFragment()));
    }
    getElementById(id) {
      return wrapNullable(native.getById(thisId(this), intrinsicString(id)));
    }
    getElementsByTagName(tag) {
      return wrapIdList(native.getByTagJson(thisId(this), intrinsicString(tag)));
    }
    getElementsByClassName(cls) {
      return wrapIdList(native.getByClassJson(thisId(this), intrinsicString(cls)));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(thisId(this), intrinsicString(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(native.queryAllJson(thisId(this), intrinsicString(sel)));
    }
  }


  // ---------- 嵌套浏览上下文：窗口之间的访问（HTML §7.2） ----------
  //
  // 同一页面的框架是同一 QuickJS 运行时里的不同 realm。同源时直接拿到对方的全局对象；跨源时只拿到
  // realm 编号，在本 realm 里造一个跨源窗口代理（HTML §7.2.3.3 CrossOriginProperties），读写其它属性
  // 抛 SecurityError。

  const selfRealm = native.selfRealm();
  // 按下标取子框架（`window[i]`）的访问器个数。
  const MAX_INDEXED_FRAMES = 64;
  const crossOriginWindows = new NativeMap();

  function securityError(what) {
    let detail = '.';
    if (typeof what === 'string') detail = " (property '" + what + "').";
    return new DOMException(
      'Blocked a frame with origin "' + native.realmOrigin(selfRealm) + '" from accessing a cross-origin frame' + detail,
      'SecurityError',
    );
  }

  function isIframe(id) {
    return jsonParse(native.getNodeInfoJson(id)).tag === 'iframe';
  }

  function isArrayIndexKey(key) {
    if (typeof key !== 'string' || key.length === 0 || key.length > 9) return false;
    for (let i = 0; i < key.length; i++) {
      const c = stringCharCodeAt(key, i);
      if (c < 48 || c > 57) return false;
    }
    return key === '0' || stringCharCodeAt(key, 0) !== 48;
  }

  function childRealms(realm) {
    return jsonParse(native.childRealmsJson(realm));
  }

  // realm 编号 → 本 realm 看到的 WindowProxy（-1 为 null）。
  function windowFor(realm) {
    if (realm < 0) return null;
    if (realm === selfRealm) return global;
    const same = native.realmWindow(realm);
    return same !== null ? same : crossOriginWindow(realm);
  }

  function crossOriginWindow(realm) {
    const cached = mapGet(crossOriginWindows, realm);
    if (cached !== undefined) return cached;
    let proxy = null;
    const noop = function () {};
    const post = function postMessage(message, targetOrigin, transfer) {
      if (arguments.length === 0) {
        throw new intrinsicTypeError("Failed to execute 'postMessage' on 'Window': 1 argument required, but only 0 present.");
      }
      sendMessage(realm, message, targetOrigin, transfer);
    };
    // 跨源可读的属性（HTML CrossOriginProperties(Window)）。
    const allowed = {
      __proto__: null,
      window: () => proxy,
      self: () => proxy,
      frames: () => proxy,
      parent: () => windowFor(native.parentRealm(realm)),
      top: () => windowFor(native.topRealm(realm)),
      opener: () => null,
      closed: () => false,
      length: () => childRealms(realm).length,
      postMessage: () => post,
      close: () => noop,
      focus: () => noop,
      blur: () => noop,
    };
    const lookup = (key) => {
      if (typeof key === 'string') {
        const getter = allowed[key];
        if (getter !== undefined) return { __proto__: null, found: true, value: getter() };
        if (isArrayIndexKey(key)) {
          const kids = childRealms(realm);
          const i = intrinsicNumber(key);
          if (i < kids.length) return { __proto__: null, found: true, value: windowFor(kids[i]) };
        }
        // CrossOriginPropertyFallback：then 与几个知名 Symbol 读成 undefined。
        if (key === 'then') return { __proto__: null, found: true, value: undefined, fallback: true };
      } else if (
        key === intrinsicSymbol.toStringTag ||
        key === intrinsicSymbol.hasInstance ||
        key === intrinsicSymbol.isConcatSpreadable
      ) {
        return { __proto__: null, found: true, value: undefined, fallback: true };
      }
      return { __proto__: null, found: false };
    };
    proxy = new NativeProxy({ __proto__: null }, {
      __proto__: null,
      get(_target, key) {
        const r = lookup(key);
        if (!r.found) throw securityError(key);
        return r.value;
      },
      set(_target, key) {
        // 跨源只能写 location（导航），引擎不导航子框架：静默忽略。
        if (key === 'location') return true;
        throw securityError(key);
      },
      has(_target, key) {
        const r = lookup(key);
        if (!r.found) throw securityError(key);
        return true;
      },
      getOwnPropertyDescriptor(_target, key) {
        const r = lookup(key);
        if (!r.found || r.fallback) throw securityError(key);
        return { __proto__: null, value: r.value, writable: false, enumerable: false, configurable: true };
      },
      defineProperty(_target, key) {
        throw securityError(key);
      },
      deleteProperty(_target, key) {
        throw securityError(key);
      },
      ownKeys() {
        const keys = [];
        const kids = childRealms(realm);
        for (let i = 0; i < kids.length; i++) keys[keys.length] = intrinsicString(i);
        const names = objectKeys(allowed);
        for (let i = 0; i < names.length; i++) keys[keys.length] = names[i];
        return keys;
      },
      getPrototypeOf() {
        return null;
      },
      setPrototypeOf(_target, proto) {
        return proto === null;
      },
      preventExtensions() {
        return false;
      },
    });
    mapSet(crossOriginWindows, realm, proxy);
    return proxy;
  }

  // window.parent / top / frames / length / frameElement / opener / closed / name 与 window[i]。
  function installFrameTree() {
    const accessor = (name, get, replaceable) => {
      objectDefineProperty(global, name, {
        __proto__: null,
        get,
        // [Replaceable]：赋值把访问器换成普通数据属性。
        set: replaceable
          ? function (v) {
              defineData(global, name, v);
            }
          : undefined,
        enumerable: true,
        configurable: true,
      });
    };
    accessor('parent', () => windowFor(native.parentRealm(selfRealm)), true);
    accessor('top', () => windowFor(native.topRealm(selfRealm)), false);
    accessor('frames', () => global, true);
    accessor('length', () => childRealms(selfRealm).length, true);
    accessor('frameElement', () => native.frameElement(selfRealm), false);
    accessor('opener', () => null, true);
    defineData(global, 'closed', false);
    defineData(global, 'name', '');
    for (let i = 0; i < MAX_INDEXED_FRAMES; i++) {
      objectDefineProperty(global, intrinsicString(i), {
        __proto__: null,
        get() {
          const kids = childRealms(selfRealm);
          return i < kids.length ? windowFor(kids[i]) : undefined;
        },
        enumerable: false,
        configurable: true,
      });
    }
    global.postMessage = function postMessage(message, targetOrigin, transfer) {
      if (arguments.length === 0) {
        throw new intrinsicTypeError("Failed to execute 'postMessage' on 'Window': 1 argument required, but only 0 present.");
      }
      sendMessage(selfRealm, message, targetOrigin, transfer);
    };
  }

  // ---------- postMessage 与结构化克隆（HTML §2.7、§9.3.3） ----------
  //
  // 消息先在发送方 realm 里按结构化序列化写成带标签的 JSON，由 Rust 排进目标窗口的事件循环（与定时器
  // 同一条虚拟时钟队列），到期时在目标 realm 里反序列化成目标 realm 的对象。编码：有限数（-0 除外）、
  // 字符串、布尔、null 原样；其它值是以标签开头的数组，对象按先序编号，再次出现时记为 ['r', 编号]
  // （保留共享与环）。

  function dataCloneError(value) {
    let text;
    try {
      text = typeof value === 'symbol' ? 'Symbol()' : intrinsicString(value);
    } catch (_) {
      text = '#<Object>';
    }
    return new DOMException(
      "Failed to execute 'postMessage' on 'Window': " + text + ' could not be cloned.',
      'DataCloneError',
    );
  }

  function encodeNumber(n) {
    if (n !== n) return ['n', 'NaN'];
    if (n === 1 / 0) return ['n', 'Infinity'];
    if (n === -1 / 0) return ['n', '-Infinity'];
    if (n === 0 && 1 / n < 0) return ['n', '-0'];
    return n;
  }

  function decodeNumber(v) {
    if (typeof v === 'number') return v;
    const t = v[1];
    if (t === 'NaN') return 0 / 0;
    if (t === 'Infinity') return 1 / 0;
    if (t === '-Infinity') return -1 / 0;
    return -0;
  }

  // 品牌检查：调用只认对应内部槽的内建，不信任可伪造的 Symbol.toStringTag / constructor。
  function hasBrand(getterOrMethod, value) {
    try {
      reflectApply(getterOrMethod, value, []);
      return true;
    } catch (_) {
      return false;
    }
  }

  const NativeSet = global.Set;
  const NativeDataView = global.DataView;
  const NativeBigInt = global.BigInt;
  const brandDate = intrinsicDate.prototype.getTime;
  const brandRegExpSource = objectGetOwnPropertyDescriptor(intrinsicRegExp.prototype, 'source').get;
  const brandRegExpFlags = objectGetOwnPropertyDescriptor(intrinsicRegExp.prototype, 'flags').get;
  const brandMap = objectGetOwnPropertyDescriptor(intrinsicMap.prototype, 'size').get;
  const brandSet = objectGetOwnPropertyDescriptor(NativeSet.prototype, 'size').get;
  const setForEach = uncurry(NativeSet.prototype.forEach);
  const setAdd = uncurry(NativeSet.prototype.add);
  const brandArrayBuffer = objectGetOwnPropertyDescriptor(intrinsicArrayBuffer.prototype, 'byteLength').get;
  const cloneTypedArrayProto = intrinsicObject.getPrototypeOf(intrinsicUint8Array.prototype);
  const cloneTypedArrayTag = objectGetOwnPropertyDescriptor(cloneTypedArrayProto, intrinsicSymbol.toStringTag).get;
  const cloneTypedArrayBuffer = objectGetOwnPropertyDescriptor(cloneTypedArrayProto, 'buffer').get;
  const cloneTypedArrayOffset = objectGetOwnPropertyDescriptor(cloneTypedArrayProto, 'byteOffset').get;
  const cloneTypedArrayLength = objectGetOwnPropertyDescriptor(cloneTypedArrayProto, 'length').get;
  const brandDataView = objectGetOwnPropertyDescriptor(NativeDataView.prototype, 'byteLength').get;
  const dataViewBuffer = objectGetOwnPropertyDescriptor(NativeDataView.prototype, 'buffer').get;
  const dataViewOffset = objectGetOwnPropertyDescriptor(NativeDataView.prototype, 'byteOffset').get;
  const cloneTypedArrayCtors = { __proto__: null };
  for (const name of [
    'Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array',
    'Uint32Array', 'Float32Array', 'Float64Array', 'BigInt64Array', 'BigUint64Array',
  ]) {
    if (typeof global[name] === 'function') cloneTypedArrayCtors[name] = global[name];
  }
  const booleanValueOf = intrinsicBoolean.prototype.valueOf;
  const numberValueOf = intrinsicNumber.prototype.valueOf;
  const stringValueOf = intrinsicString.prototype.valueOf;
  const bigintValueOf = NativeBigInt.prototype.valueOf;
  const errorCtors = {
    __proto__: null,
    Error: global.Error,
    EvalError: global.EvalError,
    RangeError: global.RangeError,
    ReferenceError: global.ReferenceError,
    SyntaxError: global.SyntaxError,
    TypeError: global.TypeError,
    URIError: global.URIError,
  };

  // 平台对象（节点、窗口）不可克隆。其它 realm 的节点包装同样带不可写、不可枚举、不可配置的数值 `_id`；
  // 其它 realm 的全局对象满足 `window === 自身`。
  function isPlatformObject(value) {
    if (value === global || weakMapGet(wrapperIds, value) !== undefined) return true;
    let isProxyWindow = false;
    mapForEach(crossOriginWindows, (w) => {
      if (w === value) isProxyWindow = true;
    });
    if (isProxyWindow) return true;
    const id = objectGetOwnPropertyDescriptor(value, '_id');
    if (id !== undefined && typeof id.value === 'number' && !id.writable && !id.enumerable && !id.configurable) {
      return true;
    }
    const win = objectGetOwnPropertyDescriptor(value, 'window');
    return win !== undefined && win.value === value;
  }

  function serializeMessage(root) {
    const memory = new NativeMap();
    let next = 0;
    const encode = (value) => {
      const t = typeof value;
      if (value === null || t === 'boolean' || t === 'string') return value;
      if (t === 'undefined') return ['u'];
      if (t === 'number') return encodeNumber(value);
      if (t === 'bigint') return ['b', intrinsicString(value)];
      if (t === 'symbol' || t === 'function') throw dataCloneError(value);
      const seen = mapGet(memory, value);
      if (seen !== undefined) return ['r', seen];
      if (isPlatformObject(value)) throw dataCloneError(value);
      mapSet(memory, value, next++);
      if (hasBrand(booleanValueOf, value)) return ['B', reflectApply(booleanValueOf, value, [])];
      if (hasBrand(numberValueOf, value)) return ['N', encodeNumber(reflectApply(numberValueOf, value, []))];
      if (hasBrand(bigintValueOf, value)) return ['Bi', intrinsicString(reflectApply(bigintValueOf, value, []))];
      if (hasBrand(stringValueOf, value)) return ['S', reflectApply(stringValueOf, value, [])];
      if (hasBrand(brandDate, value)) return ['D', encodeNumber(reflectApply(brandDate, value, []))];
      if (hasBrand(brandRegExpSource, value)) {
        return ['R', reflectApply(brandRegExpSource, value, []), reflectApply(brandRegExpFlags, value, [])];
      }
      if (hasBrand(brandArrayBuffer, value)) {
        const bytes = new intrinsicUint8Array(value);
        const out = new intrinsicArray(bytes.length);
        for (let i = 0; i < bytes.length; i++) out[i] = bytes[i];
        return ['AB', out];
      }
      const tag = reflectApply(cloneTypedArrayTag, value, []);
      if (tag !== undefined) {
        return [
          'T',
          tag,
          encode(reflectApply(cloneTypedArrayBuffer, value, [])),
          reflectApply(cloneTypedArrayOffset, value, []),
          reflectApply(cloneTypedArrayLength, value, []),
        ];
      }
      if (hasBrand(brandDataView, value)) {
        return [
          'DV',
          encode(reflectApply(dataViewBuffer, value, [])),
          reflectApply(dataViewOffset, value, []),
          reflectApply(brandDataView, value, []),
        ];
      }
      if (hasBrand(brandMap, value)) {
        const pairs = newList();
        mapForEach(value, (v, k) => listPush(pairs, [k, v]));
        const out = new intrinsicArray(pairs.length);
        for (let i = 0; i < pairs.length; i++) out[i] = [encode(pairs[i][0]), encode(pairs[i][1])];
        return ['M', out];
      }
      if (hasBrand(brandSet, value)) {
        const items = newList();
        setForEach(value, (v) => listPush(items, v));
        const out = new intrinsicArray(items.length);
        for (let i = 0; i < items.length; i++) out[i] = encode(items[i]);
        return ['St', out];
      }
      if (value instanceof intrinsicError) {
        const nameProp = value.name;
        const name = typeof nameProp === 'string' && errorCtors[nameProp] !== undefined ? nameProp : 'Error';
        const msg = objectGetOwnPropertyDescriptor(value, 'message');
        return ['E', name, msg !== undefined ? intrinsicString(value.message) : ['u']];
      }
      const props = (keys) => {
        const out = new intrinsicArray(keys.length);
        for (let i = 0; i < keys.length; i++) out[i] = [keys[i], encode(value[keys[i]])];
        return out;
      };
      if (arrayIsArray(value)) return ['A', value.length, props(objectKeys(value))];
      return ['O', props(objectKeys(value))];
    };
    return intrinsicJSON.stringify(encode(root));
  }

  function deserializeMessage(text) {
    const memory = newList();
    const decode = (v) => {
      if (v === null || typeof v !== 'object') return v;
      const tag = v[0];
      if (tag === 'u') return undefined;
      if (tag === 'n') return decodeNumber(v);
      if (tag === 'b') return NativeBigInt(v[1]);
      if (tag === 'r') return memory[v[1]];
      // 先占编号（与序列化时的先序一致），再解码子项：环与共享引用都指回同一个对象。
      const index = memory.length;
      listPush(memory, undefined);
      let obj;
      switch (tag) {
        case 'B': obj = new intrinsicBoolean(v[1]); break;
        case 'N': obj = new intrinsicNumber(decodeNumber(v[1])); break;
        case 'Bi': obj = intrinsicObject(NativeBigInt(v[1])); break;
        case 'S': obj = new intrinsicString(v[1]); break;
        case 'D': obj = new intrinsicDate(decodeNumber(v[1])); break;
        case 'R': obj = new intrinsicRegExp(v[1], v[2]); break;
        case 'AB': {
          obj = new intrinsicArrayBuffer(v[1].length);
          const bytes = new intrinsicUint8Array(obj);
          for (let i = 0; i < v[1].length; i++) bytes[i] = v[1][i];
          break;
        }
        case 'T': {
          const buffer = decode(v[2]);
          obj = new cloneTypedArrayCtors[v[1]](buffer, v[3], v[4]);
          break;
        }
        case 'DV': {
          const buffer = decode(v[1]);
          obj = new NativeDataView(buffer, v[2], v[3]);
          break;
        }
        case 'E': {
          const message = v[2];
          obj = typeof message === 'string' ? new errorCtors[v[1]](message) : new errorCtors[v[1]]();
          break;
        }
        case 'M': {
          obj = new NativeMap();
          memory[index] = obj;
          for (let i = 0; i < v[1].length; i++) mapSet(obj, decode(v[1][i][0]), decode(v[1][i][1]));
          return obj;
        }
        case 'St': {
          obj = new NativeSet();
          memory[index] = obj;
          for (let i = 0; i < v[1].length; i++) setAdd(obj, decode(v[1][i]));
          return obj;
        }
        case 'A': {
          obj = new intrinsicArray(v[1]);
          memory[index] = obj;
          for (let i = 0; i < v[2].length; i++) defineData(obj, v[2][i][0], decode(v[2][i][1]));
          return obj;
        }
        case 'O': {
          obj = {};
          memory[index] = obj;
          for (let i = 0; i < v[1].length; i++) defineData(obj, v[1][i][0], decode(v[1][i][1]));
          return obj;
        }
        default:
          throw new DOMException('无法反序列化的消息', 'DataCloneError');
      }
      memory[index] = obj;
      return obj;
    };
    return decode(jsonParse(text));
  }

  function sendMessage(realm, message, targetOrigin, transfer) {
    let origin = targetOrigin;
    let list = transfer;
    // postMessage(message, options)：options.targetOrigin 缺省为 "/"。
    if (origin === undefined || origin === null || typeof origin === 'object') {
      const opts = origin;
      origin = opts !== undefined && opts !== null && opts.targetOrigin !== undefined ? opts.targetOrigin : '/';
      list = opts !== undefined && opts !== null ? opts.transfer : undefined;
    }
    origin = intrinsicString(origin);
    if (list !== undefined && list !== null && list.length > 0) {
      // 引擎没有 MessagePort / 可转移对象。
      throw new DOMException("Failed to execute 'postMessage' on 'Window': 引擎不支持转移列表。", 'DataCloneError');
    }
    native.postMessage(realm, serializeMessage(message), origin);
  }

  class MessageEvent extends Event {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.data = o.data === undefined ? null : o.data;
      this.origin = o.origin === undefined ? '' : intrinsicString(o.origin);
      this.lastEventId = o.lastEventId === undefined ? '' : intrinsicString(o.lastEventId);
      this.source = o.source === undefined ? null : o.source;
      this.ports = [];
    }
  }

  class ErrorEvent extends Event {
    constructor(type, init) {
      super(type, init);
      const o = init || {};
      this.message = o.message === undefined ? '' : intrinsicString(o.message);
      this.filename = o.filename === undefined ? '' : intrinsicString(o.filename);
      this.lineno = o.lineno === undefined ? 0 : o.lineno >>> 0;
      this.colno = o.colno === undefined ? 0 : o.colno >>> 0;
      this.error = o.error;
    }
  }

  // ---------- 事件处理器（HTML §8.1.8） ----------
  //
  // 每个（目标, 处理器名）一条记录：`raw` 是未编译的 content attribute（属性值与所在元素），`value` 是
  // IDL 属性设置的值或编译结果。处理器第一次变为非 null 时在监听器表里登记一个监听器，之后位置不变；
  // 解析器（以及 innerHTML / cloneNode）带来的属性在元素创建时就已存在，第一次派发到该目标时补登记，
  // 排在该类型全部监听器之前。编译按「内部原始未编译处理器」：函数体先单独按 FunctionBody 校验，作用域链
  // 从内到外依次是元素、表单所有者、文档、全局；编译失败上报错误并把处理器置为 null。返回值处理：window
  // 的 onerror 收到 ErrorEvent 且返回 true 时取消，其余处理器返回 false 时取消。

  const GLOBAL_HANDLERS = [
    'onabort', 'onanimationcancel', 'onanimationend', 'onanimationiteration', 'onanimationstart',
    'onauxclick', 'onbeforeinput', 'onbeforematch', 'onbeforetoggle', 'onblur', 'oncancel', 'oncanplay',
    'oncanplaythrough', 'onchange', 'onclick', 'onclose', 'oncommand', 'oncontextlost', 'oncontextmenu',
    'oncontextrestored', 'oncopy', 'oncuechange', 'oncut', 'ondblclick', 'ondrag', 'ondragend',
    'ondragenter', 'ondragleave', 'ondragover', 'ondragstart', 'ondrop', 'ondurationchange', 'onemptied',
    'onended', 'onerror', 'onfocus', 'onformdata', 'ongotpointercapture', 'oninput', 'oninvalid',
    'onkeydown', 'onkeypress', 'onkeyup', 'onload', 'onloadeddata', 'onloadedmetadata', 'onloadstart',
    'onlostpointercapture', 'onmousedown', 'onmouseenter', 'onmouseleave', 'onmousemove', 'onmouseout',
    'onmouseover', 'onmouseup', 'onpaste', 'onpause', 'onplay', 'onplaying', 'onpointercancel',
    'onpointerdown', 'onpointerenter', 'onpointerleave', 'onpointermove', 'onpointerout', 'onpointerover',
    'onpointerrawupdate', 'onpointerup', 'onprogress', 'onratechange', 'onreset', 'onresize', 'onscroll',
    'onscrollend', 'onsecuritypolicyviolation', 'onseeked', 'onseeking', 'onselect', 'onselectionchange',
    'onselectstart', 'onslotchange', 'onstalled', 'onsubmit', 'onsuspend', 'ontimeupdate', 'ontoggle',
    'ontransitioncancel', 'ontransitionend', 'ontransitionrun', 'ontransitionstart', 'onvolumechange',
    'onwaiting', 'onwebkitanimationend', 'onwebkitanimationiteration', 'onwebkitanimationstart',
    'onwebkittransitionend', 'onwheel',
  ];
  const WINDOW_HANDLERS = [
    'onafterprint', 'onbeforeprint', 'onbeforeunload', 'onhashchange', 'onlanguagechange', 'onmessage',
    'onmessageerror', 'onoffline', 'ononline', 'onpagehide', 'onpagereveal', 'onpageshow', 'onpageswap',
    'onpopstate', 'onrejectionhandled', 'onstorage', 'onunhandledrejection', 'onunload',
  ];
  // body 元素上这些处理器属于 window（「Window-reflecting body element event handler set」）。
  const WINDOW_REFLECTING_BODY = ['onblur', 'onerror', 'onfocus', 'onload', 'onresize', 'onscroll'];
  const DOCUMENT_HANDLERS = ['onreadystatechange', 'onvisibilitychange'];

  // 名称 → 位标记：1 元素，2 window，4 body 元素上转给 window，8 文档。
  const HANDLER_ELEMENT = 1;
  const HANDLER_WINDOW = 2;
  const HANDLER_BODY_WINDOW = 4;
  const HANDLER_DOCUMENT = 8;
  const handlerKinds = new NativeMap();
  function markHandlers(list, bits) {
    for (let i = 0; i < list.length; i++) {
      mapSet(handlerKinds, list[i], (mapGet(handlerKinds, list[i]) || 0) | bits);
    }
  }
  markHandlers(GLOBAL_HANDLERS, HANDLER_ELEMENT | HANDLER_WINDOW | HANDLER_DOCUMENT);
  markHandlers(WINDOW_HANDLERS, HANDLER_WINDOW | HANDLER_BODY_WINDOW);
  markHandlers(WINDOW_REFLECTING_BODY, HANDLER_BODY_WINDOW);
  markHandlers(DOCUMENT_HANDLERS, HANDLER_DOCUMENT);

  function handlerKind(name) {
    return mapGet(handlerKinds, name) || 0;
  }

  function bodyHandle() {
    return native.getSpecialNode(documentHandle, 'body');
  }

  // 元素上的处理器名实际属于哪个目标：body 上转给 window 的属于 window，其余属于元素自身；
  // 不是元素的处理器名时为 null。
  function elementHandlerTarget(element, id, name) {
    const kind = handlerKind(name);
    if ((kind & HANDLER_BODY_WINDOW) !== 0 && id === bodyHandle()) return windowEvents;
    return (kind & HANDLER_ELEMENT) !== 0 ? element : null;
  }

  function targetAccepts(target, name) {
    const kind = handlerKind(name);
    if (target === windowEvents) return (kind & HANDLER_WINDOW) !== 0;
    if (target === documentNode) return (kind & HANDLER_DOCUMENT) !== 0;
    return (kind & HANDLER_ELEMENT) !== 0;
  }

  // 目标上处理器名对应的 content attribute：window 读 body 元素，元素读自身，文档没有。
  function contentAttribute(target, name) {
    // HTML「获取事件处理器的当前值」：文档禁用脚本时，content attribute 不产生处理器。
    if (!scriptingEnabled) return null;
    let element;
    if (target === windowEvents) {
      if ((handlerKind(name) & HANDLER_BODY_WINDOW) === 0) return null;
      element = bodyHandle();
      if (element < 0) return null;
    } else {
      if (target === documentNode) return null;
      element = weakMapGet(wrapperIds, target);
      if (element === undefined) return null;
      if (jsonParse(native.getNodeInfoJson(element)).nodeType !== 1) return null;
      if (elementHandlerTarget(target, element, name) !== target) return null;
    }
    const body = native.getAttr(element, name);
    return body === null ? null : { __proto__: null, body, element };
  }

  function handlerRecord(target, name) {
    let map = mapGet(handlerRecords, target);
    if (!map) {
      map = new NativeMap();
      mapSet(handlerRecords, target, map);
    }
    let rec = mapGet(map, name);
    if (rec === undefined) {
      rec = { __proto__: null, target, name, raw: null, value: null, attached: false };
      mapSet(map, name, rec);
      const raw = contentAttribute(target, name);
      if (raw !== null) {
        rec.raw = raw;
        attachHandler(rec, true);
      }
    }
    return rec;
  }

  // 把处理器的监听器登记进目标的监听器表（front：属性在元素创建时就已存在，排在最前）。
  function attachHandler(rec, front) {
    rec.attached = true;
    const target = rec.target;
    const type = stringSlice(rec.name, 2);
    const entry = {
      __proto__: null,
      fn: function (event) {
        runHandler(rec, event);
      },
      capture: false,
      once: false,
    };
    let map = mapGet(listenerMap, target);
    if (!map) {
      map = new NativeMap();
      mapSet(listenerMap, target, map);
    }
    const list = mapGet(map, type);
    if (!list) {
      const created = newList();
      listPush(created, entry);
      mapSet(map, type, created);
      return;
    }
    if (!front) {
      listPush(list, entry);
      return;
    }
    const merged = newList();
    listPush(merged, entry);
    for (let i = 0; i < list.length; i++) listPush(merged, list[i]);
    mapSet(map, type, merged);
  }

  function prepareEventHandler(target, type) {
    if (typeof type !== 'string') return;
    const name = 'on' + type;
    if (handlerKind(name) === 0 || !targetAccepts(target, name)) return;
    if (target !== windowEvents && target !== documentNode && weakMapGet(wrapperIds, target) === undefined) return;
    handlerRecord(target, name);
  }

  // setAttribute / removeAttribute 改的是处理器属性时返回它的记录（先登记，再改属性）。
  function handlerRecordForAttribute(element, id, name) {
    if (handlerKind(name) === 0) return null;
    if (jsonParse(native.getNodeInfoJson(id)).nodeType !== 1) return null;
    const target = elementHandlerTarget(element, id, name);
    return target === null ? null : handlerRecord(target, name);
  }

  function setRawHandler(rec, body, element) {
    if (!scriptingEnabled) {
      clearHandler(rec);
      return;
    }
    rec.raw = { __proto__: null, body, element };
    rec.value = null;
    if (!rec.attached) attachHandler(rec, false);
  }

  function clearHandler(rec) {
    rec.raw = null;
    rec.value = null;
  }

  function formOwner(id) {
    let cur = native.getParent(id);
    while (cur >= 0) {
      if (native.matches(cur, 'form')) return wrapNode(cur);
      cur = native.getParent(cur);
    }
    return null;
  }

  // 编译未编译的处理器（HTML「获取事件处理器的当前值」）；失败上报并置为 null。
  function compileHandler(rec) {
    const raw = rec.raw;
    rec.raw = null;
    const params =
      rec.name === 'onerror' && rec.target === windowEvents ? 'event, source, lineno, colno, error' : 'event';
    try {
      // 属性值必须单独构成合法的 FunctionBody（防止拼进外层包装后越界）。
      new intrinsicFunction(params, raw.body);
      const element = wrapNode(raw.element);
      const form = formOwner(raw.element);
      const factory = new intrinsicFunction(
        'with (arguments[0]) with (arguments[1]) with (arguments[2]) return function ' +
          rec.name + '(' + params + ') {\n' + raw.body + '\n};',
      );
      rec.value = factory(documentNode, form === null ? { __proto__: null } : form, element);
    } catch (err) {
      rec.value = null;
      reportError(err);
    }
    return rec.value;
  }

  function currentHandler(rec) {
    return rec.raw !== null ? compileHandler(rec) : rec.value;
  }

  function runHandler(rec, event) {
    const fn = currentHandler(rec);
    if (fn === null) return;
    const self = rec.target === windowEvents ? global : rec.target;
    if (typeof fn !== 'function') {
      throw new intrinsicTypeError('The provided event handler is not callable.');
    }
    if (rec.name === 'onerror' && rec.target === windowEvents && event instanceof ErrorEvent) {
      const ret = reflectApply(fn, self, [event.message, event.filename, event.lineno, event.colno, event.error]);
      if (ret === true) event.preventDefault();
      return;
    }
    const ret = reflectApply(fn, self, [event]);
    if (ret === false) event.preventDefault();
  }

  // IDL 属性：读取时编译 content attribute；赋值时函数 / 对象原样保存，其它值视为 null。
  function handlerAccessor(resolveTarget, name) {
    return {
      __proto__: null,
      get() {
        const target = resolveTarget(this);
        if (target === null) return null;
        return currentHandler(handlerRecord(target, name));
      },
      set(v) {
        const target = resolveTarget(this);
        if (target === null) return;
        const rec = handlerRecord(target, name);
        rec.raw = null;
        rec.value = v !== null && (typeof v === 'object' || typeof v === 'function') ? v : null;
        if (rec.value !== null && !rec.attached) attachHandler(rec, false);
      },
      enumerable: true,
      configurable: true,
    };
  }

  function installEventHandlerAttributes() {
    const elementProto = HTMLElement.prototype;
    const documentProto = Document.prototype;
    const names = newList();
    mapForEach(handlerKinds, (_kind, name) => listPush(names, name));
    for (let i = 0; i < names.length; i++) {
      const name = names[i];
      const kind = handlerKind(name);
      if ((kind & (HANDLER_ELEMENT | HANDLER_BODY_WINDOW)) !== 0) {
        objectDefineProperty(
          elementProto,
          name,
          handlerAccessor((self) => {
            const id = thisId(self);
            if ((kind & HANDLER_BODY_WINDOW) !== 0 && id === bodyHandle()) return windowEvents;
            return (kind & HANDLER_ELEMENT) !== 0 ? self : null;
          }, name),
        );
      }
      if ((kind & HANDLER_DOCUMENT) !== 0) {
        objectDefineProperty(
          documentProto,
          name,
          handlerAccessor((self) => {
            thisId(self);
            return documentNode;
          }, name),
        );
      }
      if ((kind & HANDLER_WINDOW) !== 0) {
        objectDefineProperty(global, name, handlerAccessor(() => windowEvents, name));
      }
    }
    global.MessageEvent = MessageEvent;
    global.ErrorEvent = ErrorEvent;
  }

  // 节点交给脚本的唯一入口。句柄只来自原生桥的返回值（不经过任何脚本可改写的内建）；
  // getNodeInfoJson 同时校验句柄（已回收 / 代际不符抛 InvalidStateError）并把节点标为已暴露。
  // ---------- <form> 的命名属性（HTML §4.10.3 HTMLFormElement） ----------
  //
  // 支持的属性名：表单所有者是这个 form 的列出元素（button / fieldset / input / object / output /
  // select / textarea，不含 type=image 的 input）的 id 与 name，其次是表单所有者是它的 img 的
  // id 与 name。接口带 [LegacyOverrideBuiltIns]：命名属性先于原型上的同名成员；带
  // [LegacyUnenumerableNamedProperties]：不出现在属性枚举里。事件处理器内容属性的作用域链
  // （document → 表单所有者 → 元素，HTML §8.1.8.1）靠它解析控件名。form 的包装对象因此是一个
  // Proxy；陷阱里只用原生桥，不经可改写的包装属性，避免递归与脚本篡改。
  // 多个候选时返回活的 RadioNodeList（见下），只有一个候选时记进表单的「过去名称映射」。
  const LISTED_SELECTOR = 'button, fieldset, input, object, output, select, textarea';
  const reflectHasOwn = intrinsicReflect.has;

  function nearestFormAncestor(id) {
    let cur = native.getParent(id);
    while (cur >= 0) {
      if (native.matches(cur, 'form')) return cur;
      cur = native.getParent(cur);
    }
    return -1;
  }

  // 节点所在树的根（连入文档时是文档节点）。
  function treeRoot(id) {
    let cur = id;
    for (let p = native.getParent(cur); p >= 0; p = native.getParent(cur)) cur = p;
    return cur;
  }

  // root 及其后代里匹配 selector 的元素，树序（queryAll 不含 root 自身）。
  function treeQuery(root, selector) {
    const found = jsonParse(native.queryAllJson(root, selector));
    if (!native.matches(root, selector)) return found;
    const out = newList();
    listPush(out, root);
    for (let i = 0; i < found.length; i++) listPush(out, found[i]);
    return out;
  }

  // 列出元素的表单所有者（HTML §4.10.17.3「重置表单所有者」）：有 form 内容属性且连入文档时取
  // 文档中第一个该 id 的元素（必须是 form，否则没有所有者）；其余情况取最近的 form 祖先。
  function listedFormOwner(id) {
    const ref = native.getAttr(id, 'form');
    if (ref === null || !native.isConnected(id)) return nearestFormAncestor(id);
    if (ref === '') return -1;
    const forms = jsonParse(native.queryAllJson(documentHandle, 'form, [id]'));
    for (let i = 0; i < forms.length; i++) {
      if (native.getAttr(forms[i], 'id') === ref) return native.matches(forms[i], 'form') ? forms[i] : -1;
    }
    return -1;
  }

  function isImageInput(id) {
    return native.matches(id, 'input') && stringToLowerCase(native.getAttr(id, 'type') || '') === 'image';
  }

  // 表单 elements 集合（列出元素，不含 type=image 的 input；表单所有者是 formId，表单根树里按树序）
  // 中 id 或 name 等于 name 的元素。
  function formListedNamed(formId, name) {
    const hits = newList();
    const listed = treeQuery(treeRoot(formId), LISTED_SELECTOR);
    for (let i = 0; i < listed.length; i++) {
      const id = listed[i];
      if (isImageInput(id)) continue;
      if ((native.getAttr(id, 'id') === name || native.getAttr(id, 'name') === name) &&
        listedFormOwner(id) === formId) listPush(hits, id);
    }
    return hits;
  }

  // 表单所有者是 formId 的 img 里 id 或 name 等于 name 的，按树序。
  function formImagesNamed(formId, name) {
    const hits = newList();
    const imgs = jsonParse(native.queryAllJson(formId, 'img'));
    for (let i = 0; i < imgs.length; i++) {
      const id = imgs[i];
      if ((native.getAttr(id, 'id') === name || native.getAttr(id, 'name') === name) &&
        nearestFormAncestor(id) === formId) listPush(hits, id);
    }
    return hits;
  }

  // 单选按钮组（HTML §4.10.5.1.15）：与 id 同在一棵树里、type=radio、name 非空且与它相同（区分大小写）、
  // 表单所有者相同（或都没有）的 input，树序，含自身；id 不是单选按钮或没有 name 时只有自身。
  // 表单所有者按 listedFormOwner 求，form 属性关联的外部单选按钮因此与表单内的同组。
  function radioGroupOf(id) {
    const group = newList();
    const name = native.getAttr(id, 'name');
    if (!isRadio(id) || name === null || name === '') {
      listPush(group, id);
      return group;
    }
    const owner = listedFormOwner(id);
    const inputs = treeQuery(treeRoot(id), 'input');
    for (let i = 0; i < inputs.length; i++) {
      const r = inputs[i];
      if (r === id || (isRadio(r) && native.getAttr(r, 'name') === name && listedFormOwner(r) === owner)) {
        listPush(group, r);
      }
    }
    return group;
  }

  // ---------- 过去名称映射（HTML §4.10.3 named getter 第 4 步与「改变表单所有者」） ----------
  // 命名属性只有一个候选时记下 名字 → 元素（覆盖旧项）；之后按这个名字找不到候选时返回记下的元素
  // （控件改名、改 id 之后旧名仍可用）。元素的表单所有者一旦改变（含被移出表单根树时短暂失去所有者，
  // 再插回原表单也一样）就从映射里删掉它的全部项。所有者的变化只发生在树变更与属性变更时：
  // web_shim.js 包装的原生变更调用在摘下节点之前调 pastNamesDetaching，变更之后调 pastNamesRecheck。
  // 实测（CfT 158）：改名后旧名仍返回元素、`in` 为真；移到表单内别处、移出表单、form 属性指向别的
  // 表单都会删项；连同表单一起移出文档、innerHTML 改写别处、改 type=image 不删项。
  const pastNames = new NativeMap();
  let pastNameCount = 0;

  function pastNameOwner(formId, el) {
    return native.matches(el, 'img') ? nearestFormAncestor(el) : listedFormOwner(el);
  }

  function pastNameSet(formId, name, el) {
    let names = mapGet(pastNames, formId);
    if (names === undefined) {
      names = new NativeMap();
      mapSet(pastNames, formId, names);
    }
    if (mapGet(names, name) === undefined) pastNameCount++;
    mapSet(names, name, el);
  }

  // 删掉满足 drop(表单, 元素) 的全部项。
  function pastNamesDrop(drop) {
    const doomed = newList();
    mapForEach(pastNames, (names, formId) => {
      mapForEach(names, (el, name) => {
        if (drop(formId, el)) listPush(doomed, { __proto__: null, formId, name });
      });
    });
    for (let i = 0; i < doomed.length; i++) {
      const names = mapGet(pastNames, doomed[i].formId);
      mapDelete(names, doomed[i].name);
      pastNameCount--;
    }
  }

  // 节点即将从父节点摘下：子树里的元素与表单不再同根时失去表单所有者（Blink
  // `ListedElement::RemovedFrom`：元素与表单的最高祖先不同即重置所有者）。
  function pastNamesDetaching(nodeId) {
    if (pastNameCount === 0 || native.getParent(nodeId) < 0) return;
    pastNamesDrop((formId, el) =>
      (el === nodeId || native.contains(nodeId, el)) &&
      !(formId === nodeId || native.contains(nodeId, formId)));
  }

  // 即将替换 parentId 的全部子节点（textContent / innerHTML 写入）。
  function pastNamesDetachingChildren(parentId) {
    if (pastNameCount === 0) return;
    const kids = jsonParse(native.getChildNodesJson(parentId));
    for (let i = 0; i < kids.length; i++) pastNamesDetaching(kids[i]);
  }

  // 树或属性变更之后：所有者已经变了的元素删项（form 属性、id 变化、插入到别的表单里）。
  function pastNamesRecheck() {
    if (pastNameCount === 0) return;
    pastNamesDrop((formId, el) => pastNameOwner(formId, el) !== formId);
  }

  // ---------- NodeList / RadioNodeList（DOM §4.2.10.1、HTML §2.7.4 / §4.10.3） ----------
  // 只有表单命名属性产生 RadioNodeList（其余节点列表仍是普通数组）。列表是活的：长度、下标与
  // item() 每次按当前 DOM 求值；同一 (表单, 名字, 种类) 返回同一个对象（实测 f.r === f.r）。
  // 候选来自 img 时（Blink `HTMLFormElement::GetRadioNodeList(name, only_match_img)`）列表只含
  // img，否则只含 elements 集合里的元素。下标属性是只读、可枚举的命名空间外属性（Proxy 提供），
  // 不能写入、定义或删除。
  const nodeListToken = {};
  const radioListState = new NativeWeakMap();
  const radioLists = new NativeMap();
  const arrayValues = uncurry(intrinsicArray.prototype.values);
  const arrayKeys = uncurry(intrinsicArray.prototype.keys);
  const arrayEntries = uncurry(intrinsicArray.prototype.entries);
  const reflectOwnKeys = intrinsicReflect.ownKeys;

  function radioListOf(self) {
    const st = self !== null && typeof self === 'object' ? weakMapGet(radioListState, self) : undefined;
    if (st === undefined) throw new intrinsicTypeError('Illegal invocation');
    return st;
  }

  function radioMembers(st) {
    return st.img ? formImagesNamed(st.formId, st.name) : formListedNamed(st.formId, st.name);
  }

  // 规范的数组下标（"0"、"17"，不含前导零，小于 2^32 − 1）→ 数值；不是时为 -1。
  function arrayIndexOf(key) {
    if (typeof key !== 'string' || key.length === 0 || key.length > 10) return -1;
    if (key.length > 1 && stringCharCodeAt(key, 0) === 48) return -1;
    let n = 0;
    for (let i = 0; i < key.length; i++) {
      const c = stringCharCodeAt(key, i);
      if (c < 48 || c > 57) return -1;
      n = n * 10 + (c - 48);
    }
    return n < 4294967295 ? n : -1;
  }

  // 单选按钮的 value（HTML「default/on」模式）：value 属性，缺省 "on"。
  function radioValue(id) {
    const v = native.getAttr(id, 'value');
    return v === null ? 'on' : v;
  }

  function isRadio(id) {
    return native.matches(id, 'input') && stringToLowerCase(native.getAttr(id, 'type') || '') === 'radio';
  }

  class NodeList {
    constructor(token) {
      if (token !== nodeListToken) throw new intrinsicTypeError('Illegal constructor');
    }
    get length() {
      return radioMembers(radioListOf(this)).length;
    }
    item(index) {
      const members = radioMembers(radioListOf(this));
      const i = intrinsicNumber(index) >>> 0;
      return i < members.length ? wrapNode(members[i]) : null;
    }
    forEach(callback, thisArg) {
      const st = radioListOf(this);
      if (typeof callback !== 'function') {
        throw new intrinsicTypeError("Failed to execute 'forEach' on 'NodeList': The callback provided as parameter 1 is not a function.");
      }
      for (let i = 0; ; i++) {
        const members = radioMembers(st);
        if (i >= members.length) break;
        reflectApply(callback, thisArg, [wrapNode(members[i]), i, this]);
      }
    }
    keys() {
      return arrayKeys(toScriptArray(radioMembers(radioListOf(this))));
    }
    values() {
      const members = radioMembers(radioListOf(this));
      const out = new intrinsicArray(members.length);
      for (let i = 0; i < members.length; i++) out[i] = wrapNode(members[i]);
      return arrayValues(out);
    }
    entries() {
      const members = radioMembers(radioListOf(this));
      const out = new intrinsicArray(members.length);
      for (let i = 0; i < members.length; i++) out[i] = [i, wrapNode(members[i])];
      return arrayEntries(out);
    }
  }
  objectDefineProperty(NodeList.prototype, intrinsicSymbol.iterator, {
    __proto__: null, value: NodeList.prototype.values, writable: true, enumerable: false, configurable: true,
  });
  objectDefineProperty(NodeList.prototype, intrinsicSymbol.toStringTag, {
    __proto__: null, value: 'NodeList', writable: false, enumerable: false, configurable: true,
  });

  class RadioNodeList extends NodeList {
    constructor(token) {
      super(token);
    }
    // 第一个处于选中状态的单选按钮的 value；没有时为空串。
    get value() {
      const members = radioMembers(radioListOf(this));
      for (let i = 0; i < members.length; i++) {
        if (isRadio(members[i]) && native.hasAttr(members[i], 'checked')) return radioValue(members[i]);
      }
      return '';
    }
    // 选中第一个 value 等于新值的单选按钮（同组其它单选按钮随之取消）；没有匹配时不变。
    set value(v) {
      const want = intrinsicString(v);
      const members = radioMembers(radioListOf(this));
      for (let i = 0; i < members.length; i++) {
        if (isRadio(members[i]) && radioValue(members[i]) === want) {
          webHooks.setCheckedness(wrapNode(members[i]), true);
          return;
        }
      }
    }
  }
  objectDefineProperty(RadioNodeList.prototype, intrinsicSymbol.toStringTag, {
    __proto__: null, value: 'RadioNodeList', writable: false, enumerable: false, configurable: true,
  });
  for (const ctor of [NodeList, RadioNodeList]) {
    objectDefineProperty(global, ctor.name, {
      __proto__: null, value: ctor, writable: true, enumerable: false, configurable: true,
    });
  }

  function radioNodeList(formId, name, img) {
    const key = intrinsicString(formId) + (img ? '\u0000img\u0000' : '\u0000') + name;
    const cached = mapGet(radioLists, key);
    if (cached !== undefined) return cached;
    const st = { __proto__: null, formId, name, img };
    const proxy = new NativeProxy(new RadioNodeList(nodeListToken), {
      __proto__: null,
      get(target, key, receiver) {
        const i = arrayIndexOf(key);
        if (i < 0) return reflectGet(target, key, receiver);
        const members = radioMembers(st);
        return i < members.length ? wrapNode(members[i]) : undefined;
      },
      has(target, key) {
        const i = arrayIndexOf(key);
        return i < 0 ? reflectHasOwn(target, key) : i < radioMembers(st).length;
      },
      getOwnPropertyDescriptor(target, key) {
        const i = arrayIndexOf(key);
        if (i < 0) return objectGetOwnPropertyDescriptor(target, key);
        const members = radioMembers(st);
        if (i >= members.length) return undefined;
        return { __proto__: null, value: wrapNode(members[i]), writable: false, enumerable: true, configurable: true };
      },
      ownKeys(target) {
        const members = radioMembers(st);
        const own = reflectOwnKeys(target);
        const out = new intrinsicArray(members.length + own.length);
        for (let i = 0; i < members.length; i++) out[i] = intrinsicString(i);
        for (let i = 0; i < own.length; i++) out[members.length + i] = own[i];
        return out;
      },
      set(target, key, value, receiver) {
        return arrayIndexOf(key) < 0 ? reflectSet(target, key, value, receiver) : false;
      },
      defineProperty(target, key, desc) {
        return arrayIndexOf(key) < 0 ? reflectDefineProperty(target, key, desc) : false;
      },
      deleteProperty(target, key) {
        const i = arrayIndexOf(key);
        return i < 0 ? reflectDeleteProperty(target, key) : i >= radioMembers(st).length;
      },
    });
    weakMapSet(radioListState, proxy, st);
    mapSet(radioLists, key, proxy);
    return proxy;
  }

  // ---------- HTMLCollection / HTMLFormControlsCollection（DOM §4.2.10.2、HTML §2.7.3） ----------
  // form.elements 是活的 HTMLFormControlsCollection：成员是表单所有者为该表单的列出元素（不含
  // type=image 的 input），在表单根树里按树序（含 form 属性关联的外部控件）；fieldset.elements 是
  // 活的 HTMLCollection，成员是 fieldset 的列出元素后代（含 type=image）。同一个表单 / fieldset
  // 返回同一个对象。length、下标、item()、namedItem() 与命名属性每次按当前 DOM 求值。
  // namedItem：HTMLCollection 取第一个 id 或 name 等于该名的成员；HTMLFormControlsCollection
  // 恰好一个时返回它，多个时返回表单的 RadioNodeList（与表单命名属性同一个对象，
  // Blink `HTMLFormElement::GetRadioNodeList`），不查过去名称映射。
  // 命名属性（CfT 158 实测）：支持的名字按成员顺序先 id 后 name、去重；原型链上已有的名字
  // （item、length 等）与自有属性优先；命名属性与下标属性都只读、可枚举、可配置，不能写入、
  // 定义或删除。
  const collectionState = new NativeWeakMap();
  const controlCollections = new NativeMap();

  function collectionOf(self) {
    const st = self !== null && typeof self === 'object' ? weakMapGet(collectionState, self) : undefined;
    if (st === undefined) throw new intrinsicTypeError('Illegal invocation');
    return st;
  }

  function requireArgs(count, method, iface) {
    if (count < 1) {
      throw new intrinsicTypeError(
        "Failed to execute '" + method + "' on '" + iface + "': 1 argument required, but only 0 present.");
    }
  }

  // 集合的成员（节点 id，树序）。
  function collectionMembers(st) {
    const out = newList();
    if (st.fieldset) {
      const found = jsonParse(native.queryAllJson(st.ownerId, LISTED_SELECTOR));
      for (let i = 0; i < found.length; i++) listPush(out, found[i]);
      return out;
    }
    const listed = treeQuery(treeRoot(st.ownerId), LISTED_SELECTOR);
    for (let i = 0; i < listed.length; i++) {
      if (!isImageInput(listed[i]) && listedFormOwner(listed[i]) === st.ownerId) listPush(out, listed[i]);
    }
    return out;
  }

  // 成员里 id 或 name 等于 name 的，树序。
  function collectionNamed(members, name) {
    const hits = newList();
    for (let i = 0; i < members.length; i++) {
      const id = members[i];
      if (native.getAttr(id, 'id') === name || native.getAttr(id, 'name') === name) listPush(hits, id);
    }
    return hits;
  }

  // 支持的属性名（DOM §4.2.10.2）：按成员顺序先 id 后 name，跳过空串与重复。
  function collectionNames(members) {
    const names = newList();
    const seen = new NativeMap();
    for (let i = 0; i < members.length; i++) {
      const pair = [native.getAttr(members[i], 'id'), native.getAttr(members[i], 'name')];
      for (let j = 0; j < 2; j++) {
        const n = pair[j];
        if (n === null || n === '' || mapGet(seen, n) !== undefined) continue;
        mapSet(seen, n, true);
        listPush(names, n);
      }
    }
    return names;
  }

  // 命名属性的取值：没有成员时为 undefined。
  function collectionNamedValue(st, name) {
    if (name === '') return undefined;
    const hits = collectionNamed(collectionMembers(st), name);
    if (hits.length === 0) return undefined;
    if (hits.length > 1 && !st.fieldset) return radioNodeList(st.ownerId, name, false);
    return wrapNode(hits[0]);
  }

  class HTMLCollection {
    constructor(token) {
      if (token !== nodeListToken) throw new intrinsicTypeError('Illegal constructor');
    }
    get length() {
      return collectionMembers(collectionOf(this)).length;
    }
    item(index) {
      const st = collectionOf(this);
      requireArgs(arguments.length, 'item', 'HTMLCollection');
      const members = collectionMembers(st);
      const i = intrinsicNumber(index) >>> 0;
      return i < members.length ? wrapNode(members[i]) : null;
    }
    namedItem(name) {
      const st = collectionOf(this);
      requireArgs(arguments.length, 'namedItem', 'HTMLCollection');
      const v = collectionNamedValue(st, intrinsicString(name));
      return v === undefined ? null : v;
    }
  }
  class HTMLFormControlsCollection extends HTMLCollection {
    constructor(token) {
      super(token);
    }
    namedItem(name) {
      const st = collectionOf(this);
      requireArgs(arguments.length, 'namedItem', 'HTMLFormControlsCollection');
      const v = collectionNamedValue(st, intrinsicString(name));
      return v === undefined ? null : v;
    }
  }
  // 遗留可迭代：迭代器就是 Array.prototype.values（按 length 与下标逐个读，活的）。
  objectDefineProperty(HTMLCollection.prototype, intrinsicSymbol.iterator, {
    __proto__: null, value: intrinsicArray.prototype.values, writable: true, enumerable: false, configurable: true,
  });
  for (const ctor of [HTMLCollection, HTMLFormControlsCollection]) {
    objectDefineProperty(ctor.prototype, intrinsicSymbol.toStringTag, {
      __proto__: null, value: ctor.name, writable: false, enumerable: false, configurable: true,
    });
    objectDefineProperty(global, ctor.name, {
      __proto__: null, value: ctor, writable: true, enumerable: false, configurable: true,
    });
  }

  // ownerId 的 elements 集合（fieldset 为 true 时是 fieldset.elements）。
  function controlCollection(ownerId, fieldset) {
    const cached = mapGet(controlCollections, ownerId);
    if (cached !== undefined) return cached;
    const st = { __proto__: null, ownerId, fieldset };
    const inst = fieldset ? new HTMLCollection(nodeListToken) : new HTMLFormControlsCollection(nodeListToken);
    // 命名属性可见：是支持的名字，且对象自身与原型链上都没有这个属性（WebIDL「命名属性可见性」）。
    const namedVisible = (target, key) =>
      typeof key === 'string' && key !== '' && !reflectHasOwn(target, key) &&
      collectionNamed(collectionMembers(st), key).length > 0;
    const supported = (key) =>
      typeof key === 'string' && key !== '' && collectionNamed(collectionMembers(st), key).length > 0;
    const proxy = new NativeProxy(inst, {
      __proto__: null,
      get(target, key, receiver) {
        const i = arrayIndexOf(key);
        if (i >= 0) {
          const members = collectionMembers(st);
          return i < members.length ? wrapNode(members[i]) : undefined;
        }
        if (namedVisible(target, key)) return collectionNamedValue(st, key);
        return reflectGet(target, key, receiver);
      },
      has(target, key) {
        const i = arrayIndexOf(key);
        if (i >= 0) return i < collectionMembers(st).length;
        return reflectHasOwn(target, key) || supported(key);
      },
      getOwnPropertyDescriptor(target, key) {
        const i = arrayIndexOf(key);
        if (i >= 0) {
          const members = collectionMembers(st);
          if (i >= members.length) return undefined;
          return { __proto__: null, value: wrapNode(members[i]), writable: false, enumerable: true, configurable: true };
        }
        const own = objectGetOwnPropertyDescriptor(target, key);
        if (own !== undefined) return own;
        if (!namedVisible(target, key)) return undefined;
        return { __proto__: null, value: collectionNamedValue(st, key), writable: false, enumerable: true, configurable: true };
      },
      ownKeys(target) {
        const members = collectionMembers(st);
        const names = collectionNames(members);
        const own = reflectOwnKeys(target);
        const out = newList();
        for (let i = 0; i < members.length; i++) listPush(out, intrinsicString(i));
        for (let i = 0; i < names.length; i++) {
          if (namedVisible(target, names[i])) listPush(out, names[i]);
        }
        for (let i = 0; i < own.length; i++) listPush(out, own[i]);
        return toScriptArray(out);
      },
      set(target, key, value, receiver) {
        if (arrayIndexOf(key) >= 0 || namedVisible(target, key)) return false;
        return reflectSet(target, key, value, receiver);
      },
      defineProperty(target, key, desc) {
        if (arrayIndexOf(key) >= 0) return false;
        if (supported(key) && !objectHasOwn(target, key)) return false;
        return reflectDefineProperty(target, key, desc);
      },
      deleteProperty(target, key) {
        const i = arrayIndexOf(key);
        if (i >= 0) return i >= collectionMembers(st).length;
        if (namedVisible(target, key)) return false;
        return reflectDeleteProperty(target, key);
      },
    });
    weakMapSet(collectionState, proxy, st);
    mapSet(controlCollections, ownerId, proxy);
    return proxy;
  }

  // HTML §4.10.3 HTMLFormElement 的 named getter：候选先取 elements 集合里的同名元素，没有时取 img；
  // 没有候选时查过去名称映射；多个候选返回 RadioNodeList；恰好一个时记进过去名称映射再返回它。
  function formNamedItem(formId, name) {
    if (name === '') return undefined;
    let hits = formListedNamed(formId, name);
    let img = false;
    if (hits.length === 0) {
      hits = formImagesNamed(formId, name);
      img = true;
    }
    if (hits.length === 0) {
      const names = mapGet(pastNames, formId);
      const past = names === undefined ? undefined : mapGet(names, name);
      return past === undefined ? undefined : wrapNode(past);
    }
    if (hits.length > 1) return radioNodeList(formId, name, img);
    pastNameSet(formId, name, hits[0]);
    return wrapNode(hits[0]);
  }

  function formWrapper(id, inst) {
    const lookup = (key) => (typeof key === 'string' ? formNamedItem(id, key) : undefined);
    return new NativeProxy(inst, {
      __proto__: null,
      get(target, key, receiver) {
        // 包装对象自身的内部数据属性（不可配置）保持原值，满足 Proxy 不变式。
        if (objectHasOwn(target, key)) return reflectGet(target, key, receiver);
        const v = lookup(key);
        return v !== undefined ? v : reflectGet(target, key, receiver);
      },
      has(target, key) {
        return lookup(key) !== undefined || reflectHasOwn(target, key);
      },
      getOwnPropertyDescriptor(target, key) {
        const own = intrinsicReflect.getOwnPropertyDescriptor(target, key);
        if (own !== undefined) return own;
        const v = lookup(key);
        if (v === undefined) return undefined;
        return { __proto__: null, value: v, writable: false, enumerable: false, configurable: true };
      },
    });
  }

  function wrapNode(id) {
    const cached = mapGet(nodeCache, id);
    if (cached !== undefined) return cached;
    const info = jsonParse(native.getNodeInfoJson(id));
    let inst;
    if (info.nodeType === 9) {
      inst = new Document(id);
    } else if (info.nodeType === 1) {
      inst = new HTMLElement(id, info.tag);
      /* HOST_MEDIA_WRAPPER */
      if (info.tag === 'form') {
        weakMapSet(wrapperIds, inst, id);
        inst = formWrapper(id, inst);
      }
    } else if (info.nodeType === 3) {
      inst = new Text(id);
    } else if (info.nodeType === 8) {
      inst = new Comment(id);
    } else {
      inst = new DocumentFragment(id);
    }
    mapSet(nodeCache, id, inst);
    weakMapSet(wrapperIds, inst, id);
    return inst;
  }

  // 挂载 Window / EventTarget 能力与虚拟时钟定时器（零真实睡眠、确定性结算动画）。
  const windowEvents = new EventTarget();
  global.addEventListener = windowEvents.addEventListener.bind(windowEvents);
  global.removeEventListener = windowEvents.removeEventListener.bind(windowEvents);
  global.dispatchEvent = windowEvents.dispatchEvent.bind(windowEvents);

  global.window = global;
  global.self = global;
  installFrameTree();
  global.innerWidth = 360;
  global.innerHeight = 640;
  global.pageXOffset = 0;
  global.pageYOffset = 0;
  global.scrollTo = function () {};
  global.navigator = { userAgent: 'fushi-layout', language: 'en-US', languages: ['en-US'] };
  global.location = {
    _href: 'about:blank',
    get href() {
      return this._href;
    },
    set href(val) {
      // 仅在宿主驱动的用户点击期间生效（Rust 侧判定协议与用户激活），否则静默忽略。
      native.navigate(intrinsicString(val));
    },
    protocol: 'about:',
    hostname: '',
    pathname: 'blank',
    search: '',
    hash: '',
  };

  global.EventTarget = EventTarget;
  global.Node = Node;
  global.Element = Element;
  global.HTMLElement = HTMLElement;
  global.Document = Document;
  global.DocumentFragment = DocumentFragment;
  global.Text = Text;
  global.Comment = Comment;
  global.DOMTokenList = DOMTokenList;
  global.DOMException = DOMException;
  global.Event = Event;
  global.CustomEvent = CustomEvent;

  const documentNode = wrapNode(documentHandle);
  global.document = documentNode;
  installEventHandlerAttributes();

  global.getComputedStyle = function (el) {
    const raw = jsonParse(native.getComputedStyleJson(idOf(el, 'elt')));
    return createComputedStyleProxy(raw);
  };

  // 确定性 Date：QuickJS 没有宿主时钟 / 时区钩子，这里把全局 Date 包成「虚拟时钟 + 固定 UTC」：
  // 当前时间取 Rust 侧虚拟时钟（native.now），按本地时间解释的构造 / 解析 / 读写 / 格式化
  // 一律改走 UTC，结果与宿主机时区无关（不调用任何读宿主时区的原生实现）。
  const NativeDate = intrinsicDate;
  const nativeDateProto = NativeDate.prototype;
  const nativeUTC = NativeDate.UTC;
  const nativeGetTime = nativeDateProto.getTime;
  const nativeSetTime = nativeDateProto.setTime;
  const nativeSetUTCFullYear = nativeDateProto.setUTCFullYear;
  const nativeSetUTCHours = nativeDateProto.setUTCHours;
  const reflectConstruct = intrinsicReflect.construct;
  const mathFloor = intrinsicMath.floor;
  const dayNames = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const monthNames = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

  // ---- 日期串解析：逐字移植 QuickJS-ng 0.11 的 `js_Date_parse`（MIT，Copyright (c) 2017-2024 Fabrice Bellard、
  // Charlie Gordon 等，全文见 third_party/rquickjs-sys/quickjs/LICENSE，登记在仓库根 THIRD_PARTY_NOTICES；ISO 格式与 toString /
  // toUTCString 等其他格式、时区缩写表与字段范围检查都相同），唯一区别是「不带时区」的串按 UTC
  // 解释，而原生实现按宿主本地时间解释（Windows 上还不认 TZ 环境变量）。不再先按本地解析再扣
  // 宿主偏移，因此时区缩写（PST、EST 等）、夏令时边界都与宿主无关。
  const tzAbbreviations = [
    ['GMT', 0], ['UTC', 0], ['UT', 0], ['Z', 0],
    ['EDT', -4 * 60], ['EST', -5 * 60], ['CDT', -5 * 60], ['CST', -6 * 60],
    ['MDT', -6 * 60], ['MST', -7 * 60], ['PDT', -7 * 60], ['PST', -8 * 60],
    ['WET', 0], ['WEST', 60], ['CET', 60], ['CEST', 120], ['EET', 120], ['EEST', 180],
  ];
  const monthAbbr = 'JANFEBMARAPRMAYJUNJULAUGSEPOCTNOVDEC';

  function upperAscii(c) {
    return c >= 97 && c <= 122 ? c - 32 : c;
  }

  function isDigitCode(c) {
    return c >= 48 && c <= 57;
  }

  function inStopList(c, list) {
    if (c === 0) return true;
    for (let i = 0; i < list.length; i++) {
      if (list.charCodeAt(i) === c) return true;
    }
    return false;
  }

  // 以下 `sp` 是 0 结尾的字节码数组，`st.p` 是读位置，对应 C 的 `sp` / `*pp`。
  function dpDigits(sp, st, minDigits, maxDigits) {
    let v = 0;
    let p = st.p;
    const start = p;
    while (isDigitCode(sp[p])) {
      if (v >= 100000000) return null;
      v = v * 10 + sp[p] - 48;
      p++;
      if (p - start === maxDigits) break;
    }
    if (p - start < minDigits) return null;
    st.p = p;
    return v;
  }

  function dpSkipChar(sp, st, c) {
    if (sp[st.p] === c) {
      st.p++;
      return true;
    }
    return false;
  }

  function dpMilliseconds(sp, st, fields) {
    let mul = 100;
    let ms = 0;
    let p = st.p;
    const c = sp[p];
    if (c === 46 || c === 44) {
      p++;
      const start = p;
      while (isDigitCode(sp[p])) {
        ms += (sp[p] - 48) * mul;
        mul = (mul / 10) | 0;
        p++;
        if (p - start === 9) break;
      }
      if (p > start) {
        fields[6] = ms;
        st.p = p;
      }
    }
  }

  function dpTzOffset(sp, st, strict) {
    let p = st.p;
    const sgn = sp[p++];
    let tz = 0;
    if (sgn === 43 || sgn === 45) {
      const digits = { p };
      let hh = dpDigits(sp, digits, 1, 0);
      if (hh === null) return null;
      let n = digits.p - p;
      p = digits.p;
      if (strict && n !== 2 && n !== 4) return null;
      while (n > 4) {
        n -= 2;
        hh = (hh / 100) | 0;
      }
      let mm = 0;
      if (n > 2) {
        mm = hh % 100;
        hh = (hh / 100) | 0;
      } else if (sp[p] === 58) {
        const minutes = { p: p + 1 };
        const m = dpDigits(sp, minutes, 2, 2);
        if (m === null) return null;
        mm = m;
        p = minutes.p;
      }
      if (hh > 23 || mm > 59) return null;
      tz = hh * 60 + mm;
      if (sgn !== 43) tz = -tz;
    } else if (sgn !== 90) {
      return null;
    }
    st.p = p;
    return tz;
  }

  function dpMatch(sp, st, word) {
    let p = st.p;
    for (let i = 0; i < word.length; i++) {
      if (upperAscii(sp[p]) !== upperAscii(word.charCodeAt(i))) return false;
      p++;
    }
    st.p = p;
    return true;
  }

  function dpMonth(sp, st) {
    for (let n = 0; n < 12; n++) {
      let i = 0;
      while (upperAscii(sp[st.p + i]) === monthAbbr.charCodeAt(n * 3 + i)) {
        if (i === 2) {
          st.p += 3;
          return n + 1;
        }
        i++;
      }
    }
    return null;
  }

  function dpTzAbbr(sp, st) {
    for (let i = 0; i < tzAbbreviations.length; i++) {
      const entry = tzAbbreviations[i];
      if (dpMatch(sp, st, entry[0])) return entry[1];
    }
    return null;
  }

  function dpSkipUntil(sp, st, stopList) {
    while (!inStopList(sp[st.p], stopList)) st.p++;
  }

  function dpParseIso(sp) {
    const fields = [0, 0, 1, 0, 0, 0, 0, 0, 0];
    let isLocal = false;
    const st = { p: 0 };
    const sgn = sp[0];
    if (sgn === 45 || sgn === 43) {
      st.p++;
      const y = dpDigits(sp, st, 6, 6);
      if (y === null) return null;
      if (sgn === 45) {
        if (y === 0) return null;
        fields[0] = -y;
      } else {
        fields[0] = y;
      }
    } else {
      const y = dpDigits(sp, st, 4, 4);
      if (y === null) return null;
      fields[0] = y;
    }
    if (dpSkipChar(sp, st, 45)) {
      const mon = dpDigits(sp, st, 2, 2);
      if (mon === null || mon < 1) return null;
      fields[1] = mon - 1;
      if (dpSkipChar(sp, st, 45)) {
        const day = dpDigits(sp, st, 2, 2);
        if (day === null || day < 1) return null;
        fields[2] = day;
      }
    }
    if (dpSkipChar(sp, st, 84)) {
      isLocal = true;
      const hour = dpDigits(sp, st, 2, 2);
      const minute = hour === null || !dpSkipChar(sp, st, 58) ? null : dpDigits(sp, st, 2, 2);
      if (minute === null) {
        fields[3] = 100; // 与原生一致：时间部分不完整时必然判为无效
        return { fields, isLocal };
      }
      fields[3] = hour;
      fields[4] = minute;
      if (dpSkipChar(sp, st, 58)) {
        const second = dpDigits(sp, st, 2, 2);
        if (second === null) return null;
        fields[5] = second;
        dpMilliseconds(sp, st, fields);
      }
    }
    if (sp[st.p]) {
      isLocal = false;
      const tz = dpTzOffset(sp, st, true);
      if (tz === null) return null;
      fields[8] = tz;
    }
    return sp[st.p] === 0 ? { fields, isLocal } : null;
  }

  function dpParseOther(sp) {
    const fields = [2001, 1, 1, 0, 0, 0, 0, 0, 0];
    let isLocal = true;
    let hasYear = false;
    let hasMon = false;
    let hasTime = false;
    const num = [0, 0, 0];
    let numIndex = 0;
    const st = { p: 0 };
    for (;;) {
      while (sp[st.p] === 32) st.p++;
      if (sp[st.p] === 0) break;
      const pStart = st.p;
      const c = sp[st.p];
      if (c === 43 || c === 45) {
        const tz = hasTime ? dpTzOffset(sp, st, false) : null;
        if (tz !== null) {
          fields[8] = tz;
          isLocal = false;
        } else {
          st.p++;
          const v = dpDigits(sp, st, 1, 0);
          if (v !== null) {
            if (c === 45) {
              if (v === 0) return null;
              fields[0] = -v;
            } else {
              fields[0] = v;
            }
            hasYear = true;
          }
        }
      } else {
        const v = dpDigits(sp, st, 1, 0);
        let mon;
        let tz;
        if (v !== null) {
          if (dpSkipChar(sp, st, 58)) {
            fields[3] = v;
            const minute = dpDigits(sp, st, 1, 2);
            if (minute === null) return null;
            fields[4] = minute;
            if (dpSkipChar(sp, st, 58)) {
              const second = dpDigits(sp, st, 1, 2);
              if (second === null) return null;
              fields[5] = second;
              dpMilliseconds(sp, st, fields);
            } else if (sp[st.p] !== 0 && sp[st.p] !== 32) {
              return null;
            }
            hasTime = true;
          } else if (st.p - pStart > 2) {
            fields[0] = v;
            hasYear = true;
          } else if (v < 1 || v > 31) {
            fields[0] = v + (v < 100) * 1900 + (v < 50) * 100;
            hasYear = true;
          } else {
            if (numIndex === 3) return null;
            num[numIndex++] = v;
          }
        } else if ((mon = dpMonth(sp, st)) !== null) {
          fields[1] = mon;
          hasMon = true;
          dpSkipUntil(sp, st, '0123456789 -/(');
        } else if (hasTime && dpMatch(sp, st, 'PM')) {
          if (fields[3] !== 12) fields[3] += 12;
          continue;
        } else if (hasTime && dpMatch(sp, st, 'AM')) {
          if (fields[3] > 12) return null;
          if (fields[3] === 12) fields[3] -= 12;
          continue;
        } else if ((tz = dpTzAbbr(sp, st)) !== null) {
          fields[8] = tz;
          isLocal = false;
          continue;
        } else if (c === 40) {
          let level = 0;
          let ch;
          while ((ch = sp[st.p]) !== 0) {
            st.p++;
            level += ch === 40;
            level -= ch === 41;
            if (!level) break;
          }
          if (level > 0) return null;
        } else if (c === 41) {
          return null;
        } else {
          if (hasYear + hasMon + hasTime + numIndex) return null;
          dpSkipUntil(sp, st, ' -/(');
        }
      }
      let s;
      while ((s = sp[st.p]) === 45 || s === 47 || s === 46 || s === 44) st.p++;
    }
    if (numIndex + hasYear + hasMon > 3) return null;
    switch (numIndex) {
      case 0:
        if (!hasYear) return null;
        break;
      case 1:
        if (hasMon) fields[2] = num[0];
        else fields[1] = num[0];
        break;
      case 2:
        if (hasYear) {
          fields[1] = num[0];
          fields[2] = num[1];
        } else if (hasMon) {
          fields[0] = num[1] + (num[1] < 100) * 1900 + (num[1] < 50) * 100;
          fields[2] = num[0];
        } else {
          fields[1] = num[0];
          fields[2] = num[1];
        }
        break;
      case 3:
        fields[0] = num[2] + (num[2] < 100) * 1900 + (num[2] < 50) * 100;
        fields[1] = num[0];
        fields[2] = num[1];
        break;
      default:
        return null;
    }
    if (fields[1] < 1 || fields[2] < 1) return null;
    fields[1] -= 1;
    return { fields, isLocal };
  }

  // 年月日时分秒毫秒（月份 0 起，日可溢出）→ UTC 时间值；对应 C 的 `set_date_fields(…, 0)`。
  function utcFromFields(f) {
    const year = f[0] + mathFloor(f[1] / 12);
    let month = f[1] % 12;
    if (month < 0) month += 12;
    if (year < -271821 || year > 275760) return NaN;
    const d = reflectConstruct(NativeDate, [0]);
    reflectApply(nativeSetUTCFullYear, d, [year, month, f[2]]);
    return reflectApply(nativeSetUTCHours, d, [f[3], f[4], f[5], f[6]]);
  }

  function parseAsUtc(value) {
    const str = intrinsicString(value);
    const n = str.length < 127 ? str.length : 127;
    const sp = new intrinsicArray(n + 1);
    for (let i = 0; i < n; i++) {
      let c = str.charCodeAt(i);
      if (c > 255) c = c === 0x2212 ? 45 : 120;
      sp[i] = c;
    }
    sp[n] = 0;
    const parsed = dpParseIso(sp) || dpParseOther(sp);
    if (parsed === null) return NaN;
    const f = parsed.fields;
    const fieldMax = [0, 11, 31, 24, 59, 59];
    for (let i = 1; i < 6; i++) {
      if (f[i] > fieldMax[i]) return NaN;
    }
    if (f[3] === 24 && (f[4] | f[5] | f[6])) return NaN;
    // 不带时区（isLocal）按 UTC：偏移为 0。
    return utcFromFields(f) - (parsed.isLocal ? 0 : f[8]) * 60000;
  }

  function pad(n, width) {
    return stringPadStart(intrinsicString(n), width, '0');
  }

  function timeValue(d) {
    return reflectApply(nativeGetTime, d, []);
  }

  function datePart(d) {
    const y = d.getUTCFullYear();
    const year = y < 0 ? '-' + pad(-y, 6) : pad(y, 4);
    return dayNames[d.getUTCDay()] + ' ' + monthNames[d.getUTCMonth()] + ' ' +
      pad(d.getUTCDate(), 2) + ' ' + year;
  }

  function timePart(d) {
    return pad(d.getUTCHours(), 2) + ':' + pad(d.getUTCMinutes(), 2) + ':' +
      pad(d.getUTCSeconds(), 2) + ' GMT+0000 (Coordinated Universal Time)';
  }

  function localeDate(d) {
    return (d.getUTCMonth() + 1) + '/' + d.getUTCDate() + '/' + d.getUTCFullYear();
  }

  function localeTime(d) {
    const h = d.getUTCHours();
    return ((h % 12) || 12) + ':' + pad(d.getUTCMinutes(), 2) + ':' + pad(d.getUTCSeconds(), 2) +
      (h < 12 ? ' AM' : ' PM');
  }

  function formatter(fn) {
    return function () {
      const t = timeValue(this);
      return t !== t ? 'Invalid Date' : fn(this);
    };
  }

  function FlDate(...args) {
    if (new.target === undefined) {
      return datePart(reflectConstruct(NativeDate, [native.now()])) + ' ' +
        timePart(reflectConstruct(NativeDate, [native.now()]));
    }
    let t;
    if (args.length === 0) {
      t = native.now();
    } else if (args.length === 1) {
      const v = args[0];
      if (v instanceof NativeDate) t = timeValue(v);
      else t = typeof v === 'string' ? parseAsUtc(v) : intrinsicNumber(v);
    } else {
      t = reflectApply(nativeUTC, NativeDate, args);
    }
    return reflectConstruct(NativeDate, [t], new.target);
  }

  function defineHidden(obj, name, value) {
    objectDefineProperty(obj, name, {
      __proto__: null,
      value,
      writable: true,
      configurable: true,
      enumerable: false,
    });
  }

  intrinsicObject.defineProperty(FlDate, 'length', { value: 7, configurable: true });
  intrinsicObject.defineProperty(FlDate, 'prototype', { value: nativeDateProto, writable: false });
  defineHidden(nativeDateProto, 'constructor', FlDate);
  defineHidden(FlDate, 'UTC', nativeUTC);
  defineHidden(FlDate, 'parse', function parse(s) {
    return parseAsUtc(s);
  });
  defineHidden(FlDate, 'now', function now() {
    return native.now();
  });
  for (const unit of ['FullYear', 'Month', 'Date', 'Day', 'Hours', 'Minutes', 'Seconds', 'Milliseconds']) {
    defineHidden(nativeDateProto, 'get' + unit, nativeDateProto['getUTC' + unit]);
    if (unit !== 'Day') defineHidden(nativeDateProto, 'set' + unit, nativeDateProto['setUTC' + unit]);
  }
  defineHidden(nativeDateProto, 'getTimezoneOffset', function getTimezoneOffset() {
    const t = timeValue(this);
    return t !== t ? NaN : 0;
  });
  if (typeof nativeDateProto.getYear === 'function') {
    defineHidden(nativeDateProto, 'getYear', function getYear() {
      return this.getUTCFullYear() - 1900;
    });
  }
  // Annex B `setYear`：原生实现按宿主本地时间改年份，这里按 UTC（与其余本地时间方法一致）。
  if (typeof nativeDateProto.setYear === 'function') {
    defineHidden(nativeDateProto, 'setYear', function setYear(year) {
      let t = timeValue(this);
      if (t !== t) t = 0;
      const y = +year;
      if (y !== y) {
        reflectApply(nativeSetTime, this, [NaN]);
        return NaN;
      }
      const yi = y < 0 ? -mathFloor(-y) : mathFloor(y);
      const fullYear = yi >= 0 && yi <= 99 ? 1900 + yi : y;
      const d = reflectConstruct(NativeDate, [t]);
      reflectApply(nativeSetUTCFullYear, d, [fullYear]);
      return reflectApply(nativeSetTime, this, [timeValue(d)]);
    });
  }
  defineHidden(nativeDateProto, 'toString', formatter((d) => datePart(d) + ' ' + timePart(d)));
  defineHidden(nativeDateProto, 'toDateString', formatter(datePart));
  defineHidden(nativeDateProto, 'toTimeString', formatter(timePart));
  defineHidden(nativeDateProto, 'toLocaleString', formatter((d) => localeDate(d) + ', ' + localeTime(d)));
  defineHidden(nativeDateProto, 'toLocaleDateString', formatter(localeDate));
  defineHidden(nativeDateProto, 'toLocaleTimeString', formatter(localeTime));
  global.Date = FlDate;

  // Math.random 是虚拟时钟里固定种子的 mulberry32（种子来自 ScriptConfig::random_seed）。序列放在 Rust 侧
  // 的时钟里，同一页面里共用时钟的同源框架取同一个序列（与参考端 script_clock.mjs 一致）。
  const nativeRandom = native.random;
  intrinsicMath.random = function random() {
    return nativeRandom();
  };

  // frame 为真时（requestAnimationFrame）回调参数是触发时的 performance.now()；其余按注册时的附加参数调用。
  function scheduleCallback(fn, delayMs, repeat, extraArgs, frame) {
    if (typeof fn !== 'function') return 0;
    const delay = mathMax(0, intrinsicNumber(delayMs) || 0);
    const id = native.scheduleTimer(delay, intrinsicBoolean(repeat));
    mapSet(timerCallbacks, id, {
      __proto__: null, fn, repeat: intrinsicBoolean(repeat), args: extraArgs, frame: frame === true,
    });
    return id;
  }

  global.setTimeout = function (fn, delayMs, ...args) {
    return scheduleCallback(fn, delayMs, false, args);
  };
  global.clearTimeout = function (id) {
    mapDelete(timerCallbacks, intrinsicNumber(id));
    native.cancelTimer(intrinsicNumber(id));
  };
  global.setInterval = function (fn, delayMs, ...args) {
    const interval = mathMax(16, intrinsicNumber(delayMs) || 16);
    return scheduleCallback(fn, interval, true, args);
  };
  global.clearInterval = function (id) {
    mapDelete(timerCallbacks, intrinsicNumber(id));
    native.cancelTimer(intrinsicNumber(id));
  };
  // 与浏览器一致：requestAnimationFrame / requestIdleCallback 的回调必须是函数，否则抛 TypeError
  // （setTimeout / setInterval 才接受字符串代码；这里对它们不排队、返回 0，见 scheduleCallback）。
  function requireCallback(fn, method) {
    if (typeof fn !== 'function') {
      throw new intrinsicTypeError(
        "Failed to execute '" + method + "' on 'Window': parameter 1 is not of type 'Function'.",
      );
    }
  }
  global.requestAnimationFrame = function (fn) {
    requireCallback(fn, 'requestAnimationFrame');
    return scheduleCallback(fn, 16, false, [], true);
  };
  global.cancelAnimationFrame = function (id) {
    mapDelete(timerCallbacks, intrinsicNumber(id));
    native.cancelTimer(intrinsicNumber(id));
  };
  // 空闲回调：虚拟时钟上没有「忙」的概念，按 0 ms 定时器排队（排在同一时刻已注册的定时器之后）；
  // 截止对象的 timeRemaining() 恒为规范上限 50 ms，didTimeout 恒为 false。
  global.requestIdleCallback = function (fn) {
    requireCallback(fn, 'requestIdleCallback');
    const deadline = { didTimeout: false, timeRemaining: () => 50 };
    return scheduleCallback(fn, 0, false, [deadline]);
  };
  global.cancelIdleCallback = function (id) {
    mapDelete(timerCallbacks, intrinsicNumber(id));
    native.cancelTimer(intrinsicNumber(id));
  };
  // 只暴露确定性的部分：now() 取虚拟时钟，timeOrigin 为虚拟起点。
  global.performance = {
    now() {
      return perfNow();
    },
    timeOrigin: virtualEpoch,
  };

  // ---------- Web API 补全（web_shim.js）----------
  // 在任何词典脚本运行前安装：包装会改树的原生调用（布局代、MutationObserver）、覆盖几何 /
  // 计算样式 / style / dataset / classList，补事件子类、存储、DOMParser、TextEncoder、Intl 等。
  webHooks = installWebApis({
    __proto__: null,
    global, native, wrapNode, wrapNullable, wrapIdList, idOf, thisId, tokenListId, domResult,
    listenerMap, removeListener, newList, listPush, splitTokens, DOMException, Event, CustomEvent, ErrorEvent,
    EventTarget, Node, Element, HTMLElement, Document, DocumentFragment, Text, Comment,
    DOMTokenList, documentNode, windowEvents, reportError, scheduleCallback, setOpen,
    nowMs: () => native.now(),
    devicePixelRatio,
    pastNamesDetaching,
    pastNamesDetachingChildren,
    pastNamesRecheck,
    controlCollection,
    radioGroupOf,
  });

  // ---------- 调用栈不暴露垫片函数 ----------
  // QuickJS-ng 支持 V8 风格的 `Error.prepareStackTrace`：设置后，构造错误时会把每一帧做成 CallSite
  // 对象交给它，`CallSite.getFunction()` 能拿到帧上的函数本身——包括垫片内部函数（fireLoad、
  // invokeTimer、invokeTargetListeners 等），脚本借此就能自行触发宿主入口。这个访问器是设置
  // CallSite 回调的唯一途径（引擎读的是上下文内部字段，不是属性），在任何词典脚本运行前删掉它；
  // 之后给 `Error.prepareStackTrace` 赋值只会建一个普通属性，引擎不再理会。
  // `Error.captureStackTrace` 保留：没有 prepareStackTrace 时它只写入字符串形式的 `stack`。
  delete intrinsicError.prepareStackTrace;

  // ---------- C 内建长循环防护 ----------
  // QuickJS 的中断回调只在 JS 轮询点被调用。下面这些 C 内建的循环不经过轮询点，而循环次数由脚本
  // 控制（已逐个核对 QuickJS-ng 0.11 源码）：
  // - 数组方法按 `length` 循环，空洞（不存在的下标）不触发任何调用：indexOf / lastIndexOf /
  //   includes / join / toLocaleString / reverse / copyWithin / fill / shift / unshift / slice /
  //   splice / sort / every / some / forEach / map / filter / reduce / reduceRight / concat（含参数）/
  //   flat / flatMap（含嵌套的子数组）；`{length: 2 ** 53 - 1}` 或 `a.length = 2 ** 32 - 1` 的
  //   稀疏数组能让它们空转到天荒地老；
  // - 无比较器的 sort / toSorted 每次比较都在 C 里做字符串（类型化数组为数值）比较；
  // - 字符串 indexOf / lastIndexOf / includes / split / replace / replaceAll 用朴素子串搜索，
  //   最坏 O(n·m)（几十 MB 的串上等于不返回）。
  // find / findIndex / findLast / findLastIndex 每个下标都调用回调（回调经过轮询点）；at / push /
  // pop 是 O(1)；with / toReversed / toSpliced 每次调用分配与长度成正比的新数组（单次受 JS 堆上限
  // 约束，但循环调用时旧数组被回收，并不会撞上上限），其复制循环由内置 QuickJS 补丁按长度计费
  // （third_party/rquickjs-sys/PATCHES.md P7），这里不处理；Array.from 调用前过检查点（见下）。
  //
  // 处理方式：
  // - 真数组（native.arrayLength 判定：Array.isArray 且不是 Proxy）且长度不超过 ARRAY_NATIVE_LIMIT
  //   时直接用 C 实现（单次调用的循环次数有界）；
  // - 否则把接收者包进一个「转发 Proxy」再交给同一个 C 实现：每次元素访问都调用一次 JS trap，
  //   C 循环因此逐元素经过中断轮询点，语义不变（只是回调第三个参数是这个 Proxy）；
  // - concat 的参数、flat / flatMap 的嵌套子数组不经过接收者，改用 JS 实现（循环可中断）；
  // - 普通数组无比较器排序：估算的 C 比较代价超过 SORT_NATIVE_COST（或含对象元素）时换成等价的
  //   JS 比较器；
  // - 字符串搜索的最坏代价（剩余长度 × 模式长度）超过 STRING_SEARCH_NATIVE_COST 时改用线性的 KMP；
  // - 其他单次耗时与数据量成正比、但数据量受 JS 堆上限约束的内建（字符串转换、类型化数组、JSON
  //   等）在调用前过一次检查点（native.checkpoint），超时后不必再等 QuickJS 的一个中断间隔（1000 个轮询点）。
  const NativeObject = intrinsicObject;
  const NativeArray = intrinsicArray;
  const NativeInt32Array = intrinsicInt32Array;
  const NativeString = intrinsicString;
  const ArrayProto = intrinsicArray.prototype;
  const nativeArrayJoin = ArrayProto.join;
  const arrayIsArray = intrinsicArray.isArray;
  const objectGetPrototypeOf = intrinsicObject.getPrototypeOf;
  const reflectHas = intrinsicReflect.has;
  const reflectDeleteProperty = intrinsicReflect.deleteProperty;
  const reflectDefineProperty = intrinsicReflect.defineProperty;
  const reflectGetOwnPropertyDescriptor = intrinsicReflect.getOwnPropertyDescriptor;
  const symbolSpecies = intrinsicSymbol.species;
  const symbolSpreadable = intrinsicSymbol.isConcatSpreadable;
  const symbolSplit = intrinsicSymbol.split;
  const symbolReplace = intrinsicSymbol.replace;
  const symbolMatch = intrinsicSymbol.match;
  const ARRAY_NATIVE_LIMIT = 1 << 20;
  const SORT_NATIVE_COST = 1 << 27;
  const STRING_SEARCH_NATIVE_COST = 1 << 24;
  const MAX_SAFE_LENGTH = 9007199254740991;

  // 转发 Proxy 的 trap（无原型，脚本改写 Object.prototype 也加不进别的 trap）。
  const forwardingHandler = {
    __proto__: null,
    get(target, key) {
      return reflectGet(target, key, target);
    },
    set(target, key, value) {
      return reflectSet(target, key, value, target);
    },
    has(target, key) {
      return reflectHas(target, key);
    },
    deleteProperty(target, key) {
      return reflectDeleteProperty(target, key);
    },
    defineProperty(target, key, desc) {
      return reflectDefineProperty(target, key, desc);
    },
  };

  function installWrapper(target, name, original, wrapped) {
    objectDefineProperty(wrapped, 'length', {
      __proto__: null,
      value: original.length,
      configurable: true,
    });
    defineHidden(target, name, wrapped);
  }

  function isSmallArray(value) {
    const len = native.arrayLength(value);
    return len >= 0 && len <= ARRAY_NATIVE_LIMIT;
  }

  function toIntegerOrInfinity(value) {
    const n = +value;
    if (n !== n || n === 0) return 0;
    if (n === Infinity || n === -Infinity) return n;
    return n < 0 ? -mathFloor(-n) : mathFloor(n);
  }

  function toLength(value) {
    const n = toIntegerOrInfinity(value);
    if (n <= 0) return 0;
    return n < MAX_SAFE_LENGTH ? n : MAX_SAFE_LENGTH;
  }

  function requireObjectCoercible(value, method) {
    if (value === null || value === undefined) {
      throw new intrinsicTypeError(method + ' called on null or undefined');
    }
  }

  function createDataPropertyOrThrow(target, key, value) {
    const desc = { __proto__: null, value, writable: true, enumerable: true, configurable: true };
    if (!reflectDefineProperty(target, key, desc)) {
      throw new intrinsicTypeError('Cannot define property ' + NativeString(key));
    }
  }

  function arraySpeciesCreate(original, length) {
    if (!arrayIsArray(original)) return new NativeArray(length);
    let C = original.constructor;
    if (C !== null && (typeof C === 'object' || typeof C === 'function')) {
      C = C[symbolSpecies];
      if (C === null) C = undefined;
    }
    if (C === undefined) return new NativeArray(length);
    if (typeof C !== 'function') throw new intrinsicTypeError('species is not a constructor');
    return reflectConstruct(C, [length]);
  }

  // 接收者走 C 实现；不是「长度有界的真数组」时经转发 Proxy，让 C 循环逐元素经过轮询点。
  // `substitute(len, args)` 可改写参数（例如补上 JS 比较器）。
  function guardArrayMethod(name, substitute) {
    const original = ArrayProto[name];
    if (typeof original !== 'function') return;
    const wrapped = {
      [name](...args) {
        if (this === null || this === undefined) return reflectApply(original, this, args);
        const len = native.arrayLength(this);
        const callArgs = substitute ? substitute(len, args, this) : args;
        if (len >= 0 && len <= ARRAY_NATIVE_LIMIT) return reflectApply(original, this, callArgs);
        const target = NativeObject(this);
        const view = new NativeProxy(target, forwardingHandler);
        const result = reflectApply(original, view, callArgs);
        return result === view ? target : result;
      },
    }[name];
    installWrapper(ArrayProto, name, original, wrapped);
  }

  // 无比较器时 C 侧每次比较都把元素转成字符串；长数组换成等价的 JS 比较器（每次比较经过轮询点）。
  // undefined 与空洞由排序算法本身排到最后，不会传给比较器（规范 SortCompare）。
  function defaultSortCompare(x, y) {
    const a = `${x}`;
    const b = `${y}`;
    return a < b ? -1 : a > b ? 1 : 0;
  }

  // 无比较器时估算 C 排序的总代价（比较次数 × 最长元素串长）：元素都是原始值且代价不超过
  // SORT_NATIVE_COST 才交给 C 实现，否则（含对象元素、或长串很多）换成 JS 比较器。
  function withSortComparator(len, args, receiver) {
    if (args.length > 0 && args[0] !== undefined) return args;
    if (len < 0) return [defaultSortCompare];
    let maxChars = 1;
    for (let i = 0; i < len; i++) {
      const v = receiver[i];
      const t = typeof v;
      if (t === 'string') {
        if (v.length > maxChars) maxChars = v.length;
      } else if (t === 'number' || t === 'boolean') {
        if (maxChars < 24) maxChars = 24;
      } else if (v !== undefined && v !== null) {
        return [defaultSortCompare];
      }
    }
    let log = 1;
    while ((1 << log) < len && log < 31) log++;
    return len * log * maxChars <= SORT_NATIVE_COST ? args : [defaultSortCompare];
  }

  for (const name of [
    'indexOf', 'lastIndexOf', 'includes', 'join', 'toLocaleString', 'reverse', 'copyWithin',
    'fill', 'shift', 'unshift', 'slice', 'splice', 'every', 'some', 'forEach', 'map', 'filter',
    'reduce', 'reduceRight',
  ]) {
    guardArrayMethod(name);
  }
  guardArrayMethod('sort', withSortComparator);
  guardArrayMethod('toSorted', withSortComparator);

  function isConcatSpreadable(value) {
    if (value === null || (typeof value !== 'object' && typeof value !== 'function')) return false;
    const spreadable = value[symbolSpreadable];
    if (spreadable !== undefined) return intrinsicBoolean(spreadable);
    return arrayIsArray(value);
  }

  {
    const original = ArrayProto.concat;
    const wrapped = {
      concat(...items) {
        requireObjectCoercible(this, 'Array.prototype.concat');
        let small = isSmallArray(this);
        for (let i = 0; small && i < items.length; i++) {
          const item = items[i];
          if (item !== null && (typeof item === 'object' || typeof item === 'function')) {
            small = isSmallArray(item);
          }
        }
        if (small) return reflectApply(original, this, items);
        // 规范 Array.prototype.concat 的 JS 实现（循环经过轮询点）。
        const O = NativeObject(this);
        const A = arraySpeciesCreate(O, 0);
        let n = 0;
        for (let i = -1; i < items.length; i++) {
          const E = i < 0 ? O : items[i];
          if (isConcatSpreadable(E)) {
            const len = toLength(E.length);
            if (n + len > MAX_SAFE_LENGTH) throw new intrinsicTypeError('Array too long');
            for (let k = 0; k < len; k++, n++) {
              if (reflectHas(E, k)) createDataPropertyOrThrow(A, n, E[k]);
            }
          } else {
            if (n >= MAX_SAFE_LENGTH) throw new intrinsicTypeError('Array too long');
            createDataPropertyOrThrow(A, n, E);
            n++;
          }
        }
        if (!reflectSet(A, 'length', n)) throw new intrinsicTypeError('Cannot set length');
        return A;
      },
    }.concat;
    installWrapper(ArrayProto, 'concat', original, wrapped);
  }

  // flat / flatMap：嵌套子数组不经过接收者，改用规范 FlattenIntoArray 的 JS 实现。
  function flattenIntoArray(target, source, sourceLen, start, depth, mapper, thisArg) {
    let targetIndex = start;
    for (let i = 0; i < sourceLen; i++) {
      if (!reflectHas(source, i)) continue;
      let element = source[i];
      if (mapper !== undefined) element = reflectApply(mapper, thisArg, [element, i, source]);
      if (depth > 0 && arrayIsArray(element)) {
        targetIndex = flattenIntoArray(
          target, element, toLength(element.length), targetIndex, depth - 1, undefined, undefined
        );
      } else {
        if (targetIndex >= MAX_SAFE_LENGTH) throw new intrinsicTypeError('Array too long');
        createDataPropertyOrThrow(target, targetIndex, element);
        targetIndex++;
      }
    }
    return targetIndex;
  }

  if (typeof ArrayProto.flat === 'function') {
    const original = ArrayProto.flat;
    const wrapped = {
      flat(depth) {
        requireObjectCoercible(this, 'Array.prototype.flat');
        const O = NativeObject(this);
        const sourceLen = toLength(O.length);
        let depthNum = 1;
        if (depth !== undefined) {
          depthNum = toIntegerOrInfinity(depth);
          if (depthNum < 0) depthNum = 0;
        }
        const A = arraySpeciesCreate(O, 0);
        flattenIntoArray(A, O, sourceLen, 0, depthNum, undefined, undefined);
        return A;
      },
    }.flat;
    installWrapper(ArrayProto, 'flat', original, wrapped);
  }

  if (typeof ArrayProto.flatMap === 'function') {
    const original = ArrayProto.flatMap;
    const wrapped = {
      flatMap(mapper, thisArg) {
        requireObjectCoercible(this, 'Array.prototype.flatMap');
        const O = NativeObject(this);
        const sourceLen = toLength(O.length);
        if (typeof mapper !== 'function') throw new intrinsicTypeError('flatMap mapper is not a function');
        const A = arraySpeciesCreate(O, 0);
        flattenIntoArray(A, O, sourceLen, 0, 1, mapper, thisArg);
        return A;
      },
    }.flatMap;
    installWrapper(ArrayProto, 'flatMap', original, wrapped);
  }

  // 类型化数组：长度受 JS 堆上限约束（sort / toSorted 等在下面统一过检查点：单次调用的 C 循环
  // 不超过 O(n log n)，n 受堆上限约束）；join 每个元素都要转字符串，长数组改成 JS 循环。
  const TypedArrayProto = objectGetPrototypeOf(intrinsicUint8Array.prototype);
  const typedArrayLength = reflectGetOwnPropertyDescriptor(TypedArrayProto, 'length').get;

  {
    const original = TypedArrayProto.join;
    const wrapped = {
      join(separator) {
        native.checkpoint();
        const len = reflectApply(typedArrayLength, this, []);
        if (len <= ARRAY_NATIVE_LIMIT) return reflectApply(original, this, [separator]);
        const sep = separator === undefined ? ',' : `${separator}`;
        const parts = new NativeArray(len);
        for (let i = 0; i < len; i++) {
          const v = this[i];
          parts[i] = v === undefined || v === null ? '' : `${v}`;
        }
        return reflectApply(nativeArrayJoin, parts, [sep]);
      },
    }.join;
    installWrapper(TypedArrayProto, 'join', original, wrapped);
  }

  // ---- 字符串搜索 ----
  const stringProto = intrinsicString.prototype;
  const regExpSourceGetter = reflectGetOwnPropertyDescriptor(intrinsicRegExp.prototype, 'source').get;
  const RegExpProto = intrinsicRegExp.prototype;

  function kmpTable(pat, reversed) {
    const m = pat.length;
    const at = reversed ? (i) => pat.charCodeAt(m - 1 - i) : (i) => pat.charCodeAt(i);
    const table = new NativeInt32Array(m);
    let k = 0;
    for (let i = 1; i < m; i++) {
      const c = at(i);
      while (k > 0 && at(k) !== c) k = table[k - 1];
      if (at(k) === c) k++;
      table[i] = k;
    }
    return table;
  }

  // 从 `from` 起第一个匹配位置（KMP，线性，循环经过轮询点）。
  function kmpIndexOf(s, pat, from, table) {
    const n = s.length;
    const m = pat.length;
    let k = 0;
    for (let i = from; i < n; i++) {
      const c = s.charCodeAt(i);
      while (k > 0 && pat.charCodeAt(k) !== c) k = table[k - 1];
      if (pat.charCodeAt(k) === c) k++;
      if (k === m) return i - m + 1;
    }
    return -1;
  }

  // 起点不大于 `start` 的最后一个匹配位置（对反转的模式做 KMP，从后往前扫）。
  function kmpLastIndexOf(s, pat, start) {
    const n = s.length;
    const m = pat.length;
    const table = kmpTable(pat, true);
    let k = 0;
    for (let i = start + m - 1 < n - 1 ? start + m - 1 : n - 1; i >= 0; i--) {
      const c = s.charCodeAt(i);
      while (k > 0 && pat.charCodeAt(m - 1 - k) !== c) k = table[k - 1];
      if (pat.charCodeAt(m - 1 - k) === c) k++;
      if (k === m) return i;
    }
    return -1;
  }

  function searchIsCheap(remaining, patLength) {
    return patLength <= 1 || remaining * patLength <= STRING_SEARCH_NATIVE_COST;
  }

  const nativeStringIndexOf = stringProto.indexOf;
  const nativeStringLastIndexOf = stringProto.lastIndexOf;
  const nativeStringIncludes = stringProto.includes;
  const nativeStringSplit = stringProto.split;
  const nativeStringReplace = stringProto.replace;
  const nativeStringReplaceAll = stringProto.replaceAll;
  const nativeStringSlice = stringProto.slice;

  // 与原生 `String.prototype.indexOf(search, position)` 相同的结果（参数已转好）。
  function safeIndexOf(s, pat, start) {
    if (searchIsCheap(s.length - start, pat.length)) {
      return reflectApply(nativeStringIndexOf, s, [pat, start]);
    }
    return kmpIndexOf(s, pat, start, kmpTable(pat, false));
  }

  function isRegExpValue(value) {
    if (value === null || (typeof value !== 'object' && typeof value !== 'function')) return false;
    const matcher = value[symbolMatch];
    if (matcher !== undefined) return intrinsicBoolean(matcher);
    if (value === RegExpProto) return false;
    try {
      reflectApply(regExpSourceGetter, value, []);
      return true;
    } catch (_) {
      return false;
    }
  }

  function clampPosition(position, len) {
    const pos = toIntegerOrInfinity(position);
    return pos < 0 ? 0 : pos > len ? len : pos;
  }

  {
    const wrapped = {
      indexOf(searchString, position) {
        requireObjectCoercible(this, 'String.prototype.indexOf');
        const S = `${this}`;
        const search = `${searchString}`;
        const start = clampPosition(position, S.length);
        return safeIndexOf(S, search, start);
      },
    }.indexOf;
    installWrapper(stringProto, 'indexOf', nativeStringIndexOf, wrapped);
  }

  {
    const wrapped = {
      includes(searchString, position) {
        requireObjectCoercible(this, 'String.prototype.includes');
        const S = `${this}`;
        if (isRegExpValue(searchString)) {
          throw new intrinsicTypeError('First argument to String.prototype.includes must not be a regular expression');
        }
        const search = `${searchString}`;
        const start = clampPosition(position, S.length);
        if (searchIsCheap(S.length - start, search.length)) {
          return reflectApply(nativeStringIncludes, S, [search, start]);
        }
        return kmpIndexOf(S, search, start, kmpTable(search, false)) !== -1;
      },
    }.includes;
    installWrapper(stringProto, 'includes', nativeStringIncludes, wrapped);
  }

  {
    const wrapped = {
      lastIndexOf(searchString, position) {
        requireObjectCoercible(this, 'String.prototype.lastIndexOf');
        const S = `${this}`;
        const search = `${searchString}`;
        const numPos = +position;
        const len = S.length;
        const pos = numPos !== numPos ? Infinity : toIntegerOrInfinity(numPos);
        const start = pos < 0 ? 0 : pos > len ? len : pos;
        if (searchIsCheap(start + 1, search.length)) {
          return reflectApply(nativeStringLastIndexOf, S, [search, start]);
        }
        if (search.length > len) return -1;
        return kmpLastIndexOf(S, search, start < len - search.length ? start : len - search.length);
      },
    }.lastIndexOf;
    installWrapper(stringProto, 'lastIndexOf', nativeStringLastIndexOf, wrapped);
  }

  // 规范 GetSubstitution（字符串模式没有捕获组：`$1`、`$<name>` 原样保留）。
  function getSubstitution(matched, str, position, replacement) {
    let result = '';
    const m = matched.length;
    const tailPos = position + m;
    for (let i = 0; i < replacement.length; i++) {
      const c = replacement.charCodeAt(i);
      if (c !== 36 || i + 1 >= replacement.length) {
        result += replacement[i];
        continue;
      }
      const next = replacement.charCodeAt(i + 1);
      if (next === 36) {
        result += '$';
        i++;
      } else if (next === 38) {
        result += matched;
        i++;
      } else if (next === 96) {
        result += reflectApply(nativeStringSlice, str, [0, position]);
        i++;
      } else if (next === 39) {
        if (tailPos < str.length) result += reflectApply(nativeStringSlice, str, [tailPos]);
        i++;
      } else {
        result += '$';
      }
    }
    return result;
  }

  // 找出所有不重叠的匹配位置（replaceAll / split 的规范循环：下一次从 上次位置 + max(1, m) 开始）。
  function allMatches(s, pat, limit) {
    const out = [];
    const m = pat.length;
    const advance = m > 0 ? m : 1;
    const table = m > 0 && !searchIsCheap(s.length, m) ? kmpTable(pat, false) : null;
    let pos = 0;
    while (out.length < limit) {
      let found;
      if (m === 0) found = pos <= s.length ? pos : -1;
      else if (table === null) found = reflectApply(nativeStringIndexOf, s, [pat, pos]);
      else found = kmpIndexOf(s, pat, pos, table);
      if (found < 0) break;
      out[out.length] = found;
      pos = found + advance;
    }
    return out;
  }

  {
    const wrapped = {
      replace(searchValue, replaceValue) {
        requireObjectCoercible(this, 'String.prototype.replace');
        if (searchValue !== null && searchValue !== undefined) {
          const replacer = searchValue[symbolReplace];
          if (replacer !== undefined && replacer !== null) {
            return reflectApply(replacer, searchValue, [this, replaceValue]);
          }
        }
        const string = `${this}`;
        const searchString = `${searchValue}`;
        const functional = typeof replaceValue === 'function';
        const replacement = functional ? replaceValue : `${replaceValue}`;
        if (searchIsCheap(string.length, searchString.length)) {
          return reflectApply(nativeStringReplace, string, [searchString, replacement]);
        }
        const position = kmpIndexOf(string, searchString, 0, kmpTable(searchString, false));
        if (position < 0) return string;
        const preceding = reflectApply(nativeStringSlice, string, [0, position]);
        const following = reflectApply(nativeStringSlice, string, [position + searchString.length]);
        const text = functional
          ? `${reflectApply(replacement, undefined, [searchString, position, string])}`
          : getSubstitution(searchString, string, position, replacement);
        return preceding + text + following;
      },
    }.replace;
    installWrapper(stringProto, 'replace', nativeStringReplace, wrapped);
  }

  if (typeof nativeStringReplaceAll === 'function') {
    const wrapped = {
      replaceAll(searchValue, replaceValue) {
        requireObjectCoercible(this, 'String.prototype.replaceAll');
        if (searchValue !== null && searchValue !== undefined) {
          if (isRegExpValue(searchValue)) {
            const flags = searchValue.flags;
            requireObjectCoercible(flags, 'String.prototype.replaceAll');
            if (!reflectApply(nativeStringIncludes, `${flags}`, ['g'])) {
              throw new intrinsicTypeError('replaceAll must be called with a global RegExp');
            }
          }
          const replacer = searchValue[symbolReplace];
          if (replacer !== undefined && replacer !== null) {
            return reflectApply(replacer, searchValue, [this, replaceValue]);
          }
        }
        const string = `${this}`;
        const searchString = `${searchValue}`;
        const functional = typeof replaceValue === 'function';
        const replacement = functional ? replaceValue : `${replaceValue}`;
        if (searchIsCheap(string.length, searchString.length)) {
          return reflectApply(nativeStringReplaceAll, string, [searchString, replacement]);
        }
        const positions = allMatches(string, searchString, Infinity);
        let endOfLastMatch = 0;
        const parts = [];
        for (let i = 0; i < positions.length; i++) {
          const p = positions[i];
          parts[parts.length] = reflectApply(nativeStringSlice, string, [endOfLastMatch, p]);
          parts[parts.length] = functional
            ? `${reflectApply(replacement, undefined, [searchString, p, string])}`
            : getSubstitution(searchString, string, p, replacement);
          endOfLastMatch = p + searchString.length;
        }
        if (endOfLastMatch < string.length) {
          parts[parts.length] = reflectApply(nativeStringSlice, string, [endOfLastMatch]);
        }
        return reflectApply(nativeArrayJoin, parts, ['']);
      },
    }.replaceAll;
    installWrapper(stringProto, 'replaceAll', nativeStringReplaceAll, wrapped);
  }

  {
    const wrapped = {
      split(separator, limit) {
        requireObjectCoercible(this, 'String.prototype.split');
        if (separator !== null && separator !== undefined) {
          const splitter = separator[symbolSplit];
          if (splitter !== undefined && splitter !== null) {
            return reflectApply(splitter, separator, [this, limit]);
          }
        }
        const S = `${this}`;
        const lim = limit === undefined ? 4294967295 : (+limit) >>> 0;
        const R = `${separator}`;
        if (separator === undefined || searchIsCheap(S.length, R.length)) {
          return reflectApply(nativeStringSplit, S, [separator === undefined ? undefined : R, lim]);
        }
        const out = [];
        if (lim === 0) return out;
        if (S.length === 0) {
          out[0] = S;
          return out;
        }
        const positions = allMatches(S, R, lim);
        let p = 0;
        for (let i = 0; i < positions.length && out.length < lim; i++) {
          const e = positions[i];
          out[out.length] = reflectApply(nativeStringSlice, S, [p, e]);
          p = e + R.length;
        }
        if (out.length < lim) out[out.length] = reflectApply(nativeStringSlice, S, [p]);
        return out;
      },
    }.split;
    installWrapper(stringProto, 'split', nativeStringSplit, wrapped);
  }

  // 单次耗时与数据量成正比（数据量受 JS 堆上限约束）的内建：调用前过检查点。
  function checkpointed(target, name) {
    const original = target[name];
    if (typeof original !== 'function') return;
    const wrapped = {
      [name](...args) {
        native.checkpoint();
        return reflectApply(original, this, args);
      },
    }[name];
    installWrapper(target, name, original, wrapped);
  }

  for (const name of [
    'startsWith', 'endsWith', 'slice', 'substring', 'substr', 'concat', 'repeat', 'padStart',
    'padEnd', 'trim', 'trimStart', 'trimEnd', 'toLowerCase', 'toUpperCase', 'toLocaleLowerCase',
    'toLocaleUpperCase', 'normalize', 'localeCompare', 'isWellFormed', 'toWellFormed', 'match',
    'matchAll', 'search',
  ]) {
    checkpointed(stringProto, name);
  }
  for (const name of [
    'sort', 'toSorted', 'indexOf', 'lastIndexOf', 'includes', 'fill', 'set', 'slice', 'copyWithin', 'reverse',
    'toReversed', 'with', 'every', 'some', 'forEach', 'map', 'filter', 'reduce', 'reduceRight',
    'find', 'findIndex', 'findLast', 'findLastIndex', 'toLocaleString',
  ]) {
    checkpointed(TypedArrayProto, name);
  }
  checkpointed(intrinsicJSON, 'parse');
  checkpointed(intrinsicJSON, 'stringify');
  checkpointed(intrinsicArray, 'from');
  for (const name of ['keys', 'values', 'entries', 'assign', 'getOwnPropertyNames', 'fromEntries']) {
    checkpointed(NativeObject, name);
  }
  if (typeof intrinsicArrayBuffer.prototype.slice === 'function') checkpointed(intrinsicArrayBuffer.prototype, 'slice');

  // 宿主入口：作为返回值交给 Rust 持有，不挂到全局。函数体只用初始化时捕获的原始实现，
  // 词典脚本改写 EventTarget.prototype 等只会影响它自己的监听器，不影响宿主点击的匹配结果
  // （选择器匹配在 Rust 侧完成）。
  const originalDispatch = EventTarget.prototype.dispatchEvent;
  return {
    /* HOST_ANCHOR_ENTRY */
    /* HOST_VIEWPORT_ENTRY */
    fireDomContentLoaded() {
      readyStateValue = 'interactive';
      reflectApply(originalDispatch, documentNode, [
        new Event('DOMContentLoaded', { bubbles: true }),
      ]);
    },
    fireLoad() {
      readyStateValue = 'complete';
      reflectApply(originalDispatch, windowEvents, [new Event('load', { bubbles: false })]);
    },
    // 动态外链脚本执行后在元素上派发 load（取到源码）/ error（取不到），不冒泡。
    dispatchScriptEvent(id, loaded) {
      const ev = new Event(loaded ? 'load' : 'error', { bubbles: false });
      reflectApply(originalDispatch, wrapNode(id), [ev]);
    },
    dispatchClick(id) {
      // 与参考端一样经 click()：禁用控件不派发，复选框 / <summary> / <label> 执行激活行为。
      webHooks.clickElement(wrapNode(id));
    },
    dispatchFocus(id) {
      focusElement(wrapNode(id));
    },
    dispatchDetails(id) {
      setOpen(id, !native.hasAttr(id, 'open'));
    },
    dispatchValue(id, value) {
      const target = wrapNode(id);
      webHooks.setControlValue(target, intrinsicString(value));
      emit(target, 'input', true);
      emit(target, 'change', true);
    },
    invokeTimer(id) {
      const entry = mapGet(timerCallbacks, id);
      if (!entry) return;
      if (!entry.repeat) mapDelete(timerCallbacks, id);
      // 与浏览器一致：setTimeout / setInterval 只收注册时的附加参数，requestAnimationFrame 收时间戳。
      const args = entry.frame ? [perfNow()] : entry.args;
      // HTML「更新渲染」：本帧的 scroll 事件先于 requestAnimationFrame 回调派发（web_shim.js）。
      if (entry.frame && webHooks !== null) webHooks.runScrollSteps();
      try {
        reflectApply(entry.fn, global, args);
      } catch (err) {
        reportError(err);
      }
    },
    reportError,
    // postMessage 排队的消息到期：在本 realm 里反序列化，向 window 派发 message（失败派发 messageerror）。
    deliverMessage(sourceRealm, data, origin) {
      const source = windowFor(sourceRealm);
      let value;
      try {
        value = deserializeMessage(data);
      } catch (_) {
        const err = new MessageEvent('messageerror', { origin, source });
        reflectApply(originalDispatch, windowEvents, [err]);
        return;
      }
      const ev = new MessageEvent('message', { data: value, origin, lastEventId: '', source });
      reflectApply(originalDispatch, windowEvents, [ev]);
    },
    // 宿主取本 realm 的节点对象（其它 realm 的 frameElement）。
    wrapNode(id) {
      return wrapNode(id);
    },
    // anim_shim.js（Web Animations / CSS 动画与过渡）用的内部构件，只交给 Rust 转手，不挂到全局。
    animationHooks: {
      __proto__: null,
      Event,
      EventTarget,
      Element,
      Document,
      DOMException,
      AnimationEvent: webHooks.AnimationEvent,
      TransitionEvent: webHooks.TransitionEvent,
      documentNode,
      wrapNode,
      idOf,
      perfNow,
      reportError,
      dispatch: originalDispatch,
      camelToKebab,
      // 脚本同步布局带上的动画状态（web_shim.js 的 animationState）。
      setLayoutAnimations: webHooks.setLayoutAnimations,
    },
    // 原生桥遇到无效节点句柄（伪造、越界、已回收或代际不符）时经它抛 DOMException。
    invalidNodeError(message) {
      return new DOMException(message, 'InvalidStateError');
    },
  };
}
