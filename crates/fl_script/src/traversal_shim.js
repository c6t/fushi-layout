  // DOM §6。每次移动都沿当前原生树取边。过滤器能改树，也能覆盖节点的 JS 属性。
  const prepareTraversalRemoval = (function installTraversal() {
    const ACCEPT = 1;
    const REJECT = 2;
    const SKIP = 3;
    const SHOW_ALL = 0xffffffff;
    const constants = {
      FILTER_ACCEPT: ACCEPT, FILTER_REJECT: REJECT, FILTER_SKIP: SKIP,
      SHOW_ALL, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8,
      SHOW_ENTITY_REFERENCE: 16, SHOW_ENTITY: 32, SHOW_PROCESSING_INSTRUCTION: 64,
      SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512,
      SHOW_DOCUMENT_FRAGMENT: 1024, SHOW_NOTATION: 2048,
    };
    const NodeFilter = {};
    for (const key of NativeObject.keys(constants)) {
      objectDefineProperty(NodeFilter, key, { __proto__: null, enumerable: true, value: constants[key] });
    }
    objectDefineProperty(NodeFilter, NativeSymbol.toStringTag, {
      __proto__: null, value: 'NodeFilter', configurable: true,
    });
    defineGlobal('NodeFilter', NodeFilter);

    const walkers = new NativeWeakMap();
    const iterators = new NativeWeakMap();
    const token = { __proto__: null };
    function state(map, instance) {
      const value = weakMapGet(map, instance);
      if (!value) throw new NativeTypeError('Illegal invocation');
      return value;
    }
    function options(doc, root, whatToShow, filter) {
      if (typeOfNode(doc) !== 9) throw new NativeTypeError('Illegal invocation');
      idOf(root, 'root');
      const mask = whatToShow >>> 0;
      if (filter !== null && typeof filter !== 'object' && typeof filter !== 'function') {
        throw new NativeTypeError('Invalid NodeFilter');
      }
      return { __proto__: null, root, mask, filter, active: false };
    }
    function typeOfNode(node) {
      return jsonParse(native.getNodeInfoJson(thisId(node))).nodeType;
    }
    function accept(st, node) {
      if (st.active) throw new DOMException('Recursive filter', 'InvalidStateError');
      if (!(st.mask & (1 << (typeOfNode(node) - 1)))) return SKIP;
      const callback = st.filter;
      if (callback === null) return ACCEPT;
      st.active = true;
      try {
        const callable = typeof callback === 'function';
        return reflectApply(callable ? callback : callback.acceptNode,
          callable ? undefined : callback, [node]) & 0xffff;
      } finally {
        st.active = false;
      }
    }

    function parent(node) {
      return wrapNullable(native.getParent(thisId(node)));
    }
    function child(node, step, omit = null) {
      const ids = childHandles(thisId(node));
      let at = step > 0 ? 0 : ids.length - 1;
      if (omit && ids.length && ids[at] === thisId(omit)) at += step;
      return at >= 0 && at < ids.length ? wrapNode(ids[at]) : null;
    }
    function sibling(node, step, omit = null) {
      let other = wrapNullable(native.getSibling(thisId(node), step, false));
      if (other && other === omit) other = wrapNullable(native.getSibling(thisId(other), step, false));
      return other;
    }
    // 该子树之后的第一个节点。跳过被前一步取出的节点，供 replaceChild 的预移除使用。
    function following(node, boundary, omit = null) {
      while (node && node !== boundary) {
        const next = sibling(node, 1, omit);
        if (next) return next;
        node = parent(node);
      }
      return null;
    }
    function preceding(node, root, omit = null) {
      if (node === root) return null;
      let prev = sibling(node, -1, omit);
      if (!prev) return parent(node);
      while (true) {
        const last = child(prev, -1, omit);
        if (!last) return prev;
        prev = last;
      }
    }
    function move(st, node) {
      st.current = node;
      return node;
    }
    function walkChildren(st, step) {
      let node = child(st.current, step);
      while (node) {
        const result = accept(st, node);
        if (result === ACCEPT) return move(st, node);
        let next = result === SKIP ? child(node, step) : null;
        while (!next) {
          next = sibling(node, step);
          if (next) break;
          node = parent(node);
          if (!node || node === st.root || node === st.current) return null;
        }
        node = next;
      }
      return null;
    }
    function walkSiblings(st, step) {
      let node = st.current;
      if (node === st.root) return null;
      while (true) {
        let next = sibling(node, step);
        while (next) {
          node = next;
          const result = accept(st, node);
          if (result === ACCEPT) return move(st, node);
          next = result === REJECT ? null : child(node, step);
          if (!next) next = sibling(node, step);
        }
        node = parent(node);
        if (!node || node === st.root || accept(st, node) === ACCEPT) return null;
      }
    }
    function walkBack(st) {
      let node = st.current;
      while (node !== st.root) {
        let prev = sibling(node, -1);
        while (prev) {
          node = prev;
          let result = accept(st, node);
          while (result !== REJECT) {
            const last = child(node, -1);
            if (!last) break;
            node = last;
            result = accept(st, node);
          }
          if (result === ACCEPT) return move(st, node);
          prev = sibling(node, -1);
        }
        if (node === st.root) return null;
        node = parent(node);
        if (!node) return null;
        if (accept(st, node) === ACCEPT) return move(st, node);
      }
      return null;
    }
    function walkForward(st) {
      let node = st.current;
      let result = ACCEPT;
      while (true) {
        const first = result === REJECT ? null : child(node, 1);
        node = first || following(node, st.root);
        if (!node) return null;
        result = accept(st, node);
        if (result === ACCEPT) return move(st, node);
      }
    }

    class TreeWalker {
      constructor(key) {
        if (key !== token) throw new NativeTypeError('Illegal constructor');
      }
      get root() { return state(walkers, this).root; }
      get whatToShow() { return state(walkers, this).mask; }
      get filter() { return state(walkers, this).filter; }
      get currentNode() { return state(walkers, this).current; }
      set currentNode(node) {
        const st = state(walkers, this);
        idOf(node, 'currentNode');
        st.current = node;
      }
      parentNode() {
        const st = state(walkers, this);
        let node = st.current;
        while (node !== st.root) {
          node = parent(node);
          if (!node) break;
          if (accept(st, node) === ACCEPT) return move(st, node);
        }
        return null;
      }
      firstChild() { return walkChildren(state(walkers, this), 1); }
      lastChild() { return walkChildren(state(walkers, this), -1); }
      previousSibling() { return walkSiblings(state(walkers, this), -1); }
      nextSibling() { return walkSiblings(state(walkers, this), 1); }
      previousNode() { return walkBack(state(walkers, this)); }
      nextNode() { return walkForward(state(walkers, this)); }
    }
    defineMethod(documentProto, 'createTreeWalker', function createTreeWalker(root, mask = SHOW_ALL, filter = null) {
      const st = options(this, root, mask, filter);
      st.current = root;
      const instance = new TreeWalker(token);
      weakMapSet(walkers, instance, st);
      return instance;
    });

    function pointer(node, before) {
      return { __proto__: null, node, before };
    }
    // DOM §6.1。遍历期间，过滤器若删除正在考察的节点，返回的仍是该节点，
    // 但后续移动从已校正的候选位置继续。抛出异常不提交候选位置。
    function iterate(st, forward) {
      if (st.active) throw new DOMException('Recursive filter', 'InvalidStateError');
      st.candidate = st.reference;
      try {
        while (true) {
          let node = st.candidate.node;
          if (st.candidate.before !== forward) {
            node = forward ? child(node, 1) || following(node, st.root) : preceding(node, st.root);
            if (!node) return null;
          }
          st.candidate = pointer(node, !forward);
          if (accept(st, node) === ACCEPT) {
            st.reference = st.candidate;
            return node;
          }
        }
      } finally {
        st.candidate = null;
      }
    }

    class NodeIterator {
      constructor(key) {
        if (key !== token) throw new NativeTypeError('Illegal constructor');
      }
      get root() { return state(iterators, this).root; }
      get whatToShow() { return state(iterators, this).mask; }
      get filter() { return state(iterators, this).filter; }
      get referenceNode() { return state(iterators, this).reference.node; }
      get pointerBeforeReferenceNode() { return state(iterators, this).reference.before; }
      nextNode() { return iterate(state(iterators, this), true); }
      previousNode() { return iterate(state(iterators, this), false); }
      detach() { state(iterators, this); } // DOM §6.1 的兼容方法没有副作用。
    }
    for (const ctor of [TreeWalker, NodeIterator]) {
      objectDefineProperty(ctor.prototype, NativeSymbol.toStringTag, {
        __proto__: null, value: ctor.name, configurable: true,
      });
      defineGlobal(ctor.name, ctor);
    }

    // 只登记弱引用，避免临时遍历器保活整个节点树和过滤器。链表遍历不调用页面属性。
    const Weak = global.WeakRef;
    const deref = uncurry(Weak.prototype.deref);
    let registry = null;
    let registered = 0;
    let sweepAt = 32;
    function visitIterators(visit) {
      let previous = null;
      let item = registry;
      while (item) {
        const instance = deref(item.ref);
        if (instance) {
          if (visit) visit(state(iterators, instance));
          previous = item;
        } else {
          if (previous) previous.next = item.next;
          else registry = item.next;
          registered--;
        }
        item = item.next;
      }
      sweepAt = mathMax(32, registered * 2);
    }
    defineMethod(documentProto, 'createNodeIterator', function createNodeIterator(root, mask = SHOW_ALL, filter = null) {
      const st = options(this, root, mask, filter);
      st.reference = pointer(root, true);
      st.candidate = null;
      const instance = new NodeIterator(token);
      weakMapSet(iterators, instance, st);
      if (registered >= sweepAt) visitIterators(null);
      registry = { __proto__: null, ref: new Weak(instance), next: registry };
      registered++;
      return instance;
    });

    function containsNode(container, node) {
      return reflectApply(raw.contains, native, [thisId(container), thisId(node)]);
    }
    function adjust(pos, root, removed, omit) {
      if (!pos || !removed || !containsNode(removed, pos.node) || containsNode(removed, root)) {
        return pos;
      }
      if (pos.before) {
        const next = following(removed, root, omit);
        if (next) return pointer(next, true);
      }
      return pointer(preceding(removed, root, omit), false);
    }
    // 取走片段全部子节点或整体替换子节点后，仍在根内的游标归到父节点之后。
    function emptyChildren(pos, root, target) {
      if (pos && pos.node !== target && containsNode(root, target) && containsNode(target, pos.node)) {
        return pointer(target, false);
      }
      return pos;
    }
    function plan(st, pos, emptied, moved, removed) {
      if (emptied) pos = emptyChildren(pos, st.root, emptied);
      pos = adjust(pos, st.root, moved, null);
      return adjust(pos, st.root, removed, moved);
    }
    // 变更前计算，原生操作成功后才提交。失败的插入和替换不移动游标。
    return function prepare(emptiedId, movedId, removedId) {
      if (!registry) return null;
      let emptied = wrapNullable(emptiedId);
      let moved = wrapNullable(movedId);
      if (moved && typeOfNode(moved) === 11) {
        emptied = moved;
        moved = null;
      } else if (moved && !parent(moved)) {
        moved = null;
      }
      const removed = wrapNullable(removedId);
      if (!emptied && !moved && !removed) return null;
      let changes = null;
      visitIterators(st => {
        const reference = plan(st, st.reference, emptied, moved, removed);
        const candidate = plan(st, st.candidate, emptied, moved, removed);
        if (reference !== st.reference || candidate !== st.candidate) {
          changes = { __proto__: null, st, reference, candidate, next: changes };
        }
      });
      return function commit() {
        while (changes) {
          changes.st.reference = changes.reference;
          changes.st.candidate = changes.candidate;
          changes = changes.next;
        }
      };
    };
  })();
