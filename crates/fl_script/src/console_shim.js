  // WHATWG Console。沙箱 Printer 只向宿主交付各级消息次数、组深度和耗时，不转交正文、标签、
  // 对象或调用栈。计数表与计时表属于当前窗口，受同一个 QuickJS 堆配额约束。
  (function installConsole() {
    const parseInteger = NativeNumber.parseInt;
    const parseDecimal = NativeNumber.parseFloat;
    const counters = new NativeMap();
    const timers = new NativeMap();
    let depth = 0;

    function record(level, elapsed = 0) {
      native.consoleMessage(level, depth, elapsed);
    }
    function labelOf(value) {
      if (typeof value === 'symbol') throw new NativeTypeError('Invalid console label');
      return str(value);
    }

    // Formatter 的可观察转换在脚本预算内发生。普通对象和未消费的参数不做序列化；
    // %o / %O / %c 交给非图形 Printer 时也不需要读取对象的任何属性。
    function format(data) {
      if (data.length < 2 || typeof data[0] !== 'string') return;
      const formatString = data[0];
      let at = 1;
      for (let i = 0; i < formatString.length && at < data.length; i++) {
        if (formatString[i] !== '%') continue;
        if (++i === formatString.length) break;
        const spec = formatString[i];
        const value = data[at];
        switch (spec) {
          case 's': str(value); break;
          case 'd':
          case 'i':
            if (typeof value !== 'symbol') parseInteger(value, 10);
            break;
          case 'f':
            if (typeof value !== 'symbol') parseDecimal(value);
            break;
          case 'o':
          case 'O':
          case 'c': break;
          default: continue;
        }
        at++;
      }
    }
    function print(level, data) {
      if (!data.length) return;
      format(data);
      record(level);
    }
    function openGroup(level, data) {
      format(data);
      depth++;
      record(level);
    }
    function readTimer(key, end) {
      if (!mapHas(timers, key)) {
        record('warn');
        return;
      }
      const duration = nowMs() - mapGet(timers, key);
      if (end) mapDelete(timers, key);
      record(end ? 'timeEnd' : 'timeLog', duration);
    }
    const console = {
      assert(condition = false, ...data) {
        if (condition) return;
        format(data);
        record('assert');
      },
      clear() {
        depth = 0;
        record('clear');
      },
      debug(...data) { print('debug', data); },
      error(...data) { print('error', data); },
      info(...data) { print('info', data); },
      log(...data) { print('log', data); },
      table(data = undefined) {
        if (data !== undefined) record('table');
      },
      trace(...data) {
        format(data);
        record('trace');
      },
      warn(...data) { print('warn', data); },
      dir(item = undefined) { record('dir'); },
      dirxml(...data) { print('dirxml', data); },
      count(label = 'default') {
        const key = labelOf(label);
        mapSet(counters, key, (mapGet(counters, key) || 0) + 1);
        record('count');
      },
      countReset(label = 'default') {
        const key = labelOf(label);
        if (mapHas(counters, key)) mapSet(counters, key, 0);
        else record('countReset');
      },
      group(...data) { openGroup('group', data); },
      groupCollapsed(...data) { openGroup('groupCollapsed', data); },
      groupEnd() { if (depth > 0) depth--; },
      time(label = 'default') {
        const key = labelOf(label);
        if (mapHas(timers, key)) record('warn');
        else mapSet(timers, key, nowMs());
      },
      timeLog(label = 'default') { readTimer(labelOf(label), false); },
      timeEnd(label = 'default') { readTimer(labelOf(label), true); },
    };
    // Console 命名空间额外一层空原型，方法可被覆盖，脱离接收者也能调用。
    objectSetProto(console, {});
    objectDefineProperty(console, symbolToStringTag, {
      __proto__: null, value: 'console', configurable: true,
    });
    defineGlobal('console', console);
  })();
