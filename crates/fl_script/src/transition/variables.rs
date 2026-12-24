//! CSS Variables 1 §2.3、§3。变量在声明元素的环境中求值。依赖图包括备用分支，
//! 但只拼接选中的值。按需遍历且不递归，长引用链不消耗脚本线程栈。
use crate::interrupt::Poller;
use std::collections::BTreeMap;

pub(super) type Map = BTreeMap<String, String>;
type Key<'a> = (usize, &'a str);

#[derive(Default)]
pub(super) struct Environment(Vec<Map>);

impl Environment {
    pub(super) fn push(&mut self, declarations: &[crate::dom::Cascaded]) {
        let mut own = Map::new();
        for d in declarations {
            let (key, value) = (&d.name, &d.value);
            if key.starts_with("--") {
                own.insert(key.clone(), value.clone());
            }
        }
        own.retain(|_, v| {
            !matches!(
                v.to_ascii_lowercase().as_str(),
                "unset" | "inherit" | "revert" | "revert-layer"
            )
        });
        if !own.is_empty() {
            self.0.push(own);
        }
    }

    fn find(&self, scope: usize, name: &str) -> Option<Key<'_>> {
        self.0[..scope]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, vars)| {
                vars.get_key_value(name)
                    .map(|(key, _)| (i + 1, key.as_str()))
            })
    }

    pub(super) fn substitute(&self, raw: &str) -> Option<String> {
        let mut resolver = Resolver {
            env: self,
            cache: BTreeMap::new(),
            poll: Poller::new(),
            room: 16 * 1024 * 1024,
        };
        let value = Value::parse(raw)?;
        let scope = self.0.len();
        for slot in &value.variables {
            if let Some(key) = self.find(scope, &slot.name) {
                resolver.visit(key)?;
            }
        }
        resolver.expand(scope, &value)
    }
}

struct Reference {
    start: usize,
    args: usize,
    fallback: Option<usize>,
    end: usize,
    next: usize,
    name: String,
}

struct Value<'a> {
    raw: &'a str,
    variables: Vec<Reference>,
}

fn variable_at(raw: &str, open: usize) -> Option<usize> {
    let start = open.checked_sub(3)?;
    if !raw.get(start..open)?.eq_ignore_ascii_case("var") {
        return None;
    }
    let identifier = raw[..start].chars().next_back().is_some_and(|c| {
        c.is_ascii_alphanumeric() || !c.is_ascii() || matches!(c, '_' | '-' | '\\')
    });
    (!identifier).then_some(start)
}

impl<'a> Value<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        let mut value = Self {
            raw,
            variables: Vec::new(),
        };
        let mut stack = Vec::new();
        let mut quote = None;
        let mut chars = raw.char_indices();
        let mut poll = Poller::new();
        while let Some((i, c)) = chars.next() {
            if poll.tick() {
                return None;
            }
            if c == '\\' {
                chars.next()?;
                continue;
            }
            if let Some(q) = quote {
                if q == c {
                    quote = None;
                }
                continue;
            }
            match c {
                '\'' | '"' => quote = Some(c),
                '(' => stack.push(variable_at(raw, i).map(|start| value.open(start, i + 1))),
                ')' => {
                    if let Some(k) = stack.pop()? {
                        value.close(k, i)?;
                    }
                }
                ',' => {
                    if let Some(Some(k)) = stack.last() {
                        value.variables[*k].fallback.get_or_insert(i + 1);
                    }
                }
                '!' | ';' if stack.is_empty() => return None,
                _ => {}
            }
        }
        (stack.is_empty() && quote.is_none()).then_some(value)
    }

    fn open(&mut self, start: usize, args: usize) -> usize {
        let index = self.variables.len();
        self.variables.push(Reference {
            start,
            args,
            fallback: None,
            end: 0,
            next: 0,
            name: String::new(),
        });
        index
    }

    fn close(&mut self, index: usize, pos: usize) -> Option<()> {
        let next = self.variables.len();
        let slot = &mut self.variables[index];
        let end = slot.fallback.map_or(pos, |i| i - 1);
        let name = fl_selectors::parse_identifier(self.raw[slot.args..end].trim())?;
        if !name.starts_with("--") || name.len() <= 2 {
            return None;
        }
        slot.name = name;
        slot.end = pos + 1;
        slot.next = next;
        Some(())
    }
}

pub(super) fn valid(raw: &str) -> bool {
    Value::parse(raw).is_some_and(|v| !v.variables.is_empty())
}

struct Resolver<'a> {
    env: &'a Environment,
    cache: BTreeMap<Key<'a>, Option<String>>,
    poll: Poller,
    room: usize,
}

struct Frame<'a> {
    key: Key<'a>,
    value: Value<'a>,
    next: usize,
    low: usize,
    self_cycle: bool,
}

impl<'a> Resolver<'a> {
    fn frame(&self, key: Key<'a>, low: usize) -> Option<Frame<'a>> {
        let text = self.env.0[key.0 - 1].get(key.1)?;
        if text.eq_ignore_ascii_case("initial") {
            return None;
        }
        Some(Frame {
            key,
            value: Value::parse(text)?,
            next: 0,
            low,
            self_cycle: false,
        })
    }

    fn visit(&mut self, root: Key<'a>) -> Option<()> {
        if self.cache.contains_key(&root) {
            return Some(());
        }
        let Some(frame) = self.frame(root, 0) else {
            self.cache.insert(root, None);
            return Some(());
        };
        let mut stack = vec![frame];
        // Tarjan 的未定分量栈独立于求值调用栈。已遍历完的兄弟节点可能仍属于
        // 当前分量。直到根的所有依赖都已处理，再把整个环一起标记为无效。
        let mut unresolved = vec![root];
        let mut positions = BTreeMap::from([(root, 0usize)]);
        while let Some(frame) = stack.last_mut() {
            if self.poll.tick() {
                return None;
            }
            if let Some(slot) = frame.value.variables.get(frame.next) {
                frame.next += 1;
                let Some(dep) = self.env.find(frame.key.0, &slot.name) else {
                    continue;
                };
                if self.cache.contains_key(&dep) {
                    continue;
                }
                if let Some(&index) = positions.get(&dep) {
                    frame.low = frame.low.min(index);
                    frame.self_cycle |= frame.key == dep;
                } else if let Some(child) = self.frame(dep, unresolved.len()) {
                    positions.insert(dep, unresolved.len());
                    unresolved.push(dep);
                    stack.push(child);
                } else {
                    self.cache.insert(dep, None);
                }
                continue;
            }
            let frame = stack.pop()?;
            if frame.low != positions[&frame.key] {
                let parent = stack.last_mut()?;
                parent.low = parent.low.min(frame.low);
                continue;
            }
            let cyclic = frame.self_cycle || unresolved.len() > frame.low + 1;
            for key in unresolved.drain(frame.low..) {
                positions.remove(&key);
                let result = if cyclic {
                    None
                } else {
                    self.expand(key.0, &frame.value)
                };
                self.cache.insert(key, result);
            }
        }
        Some(())
    }
    fn expand(&mut self, scope: usize, value: &Value<'_>) -> Option<String> {
        // 同一值和一次代入的所有中间结果都有界；重复引用不重复搜索依赖。
        let mut out = String::new();
        let mut work = vec![(0, value.raw.len(), 0, value.variables.len())];
        while let Some((mut start, end, mut i, limit)) = work.pop() {
            while i < limit {
                if self.poll.tick() {
                    return None;
                }
                let slot = &value.variables[i];
                append(&mut out, &value.raw[start..slot.start], &mut self.room)?;
                // 在记号之间留空白，阻止 var(--number)s 被合并成一个 <time> 记号。
                append(&mut out, " ", &mut self.room)?;
                let replacement = self
                    .env
                    .find(scope, &slot.name)
                    .and_then(|k| self.cache.get(&k))
                    .and_then(Option::as_deref);
                if let Some(text) = replacement {
                    append(&mut out, text, &mut self.room)?;
                    append(&mut out, " ", &mut self.room)?;
                    start = slot.end;
                    i = slot.next;
                } else {
                    work.push((slot.end, end, slot.next, limit));
                    work.push((slot.fallback?, slot.end - 1, i + 1, slot.next));
                    start = end;
                    break;
                }
            }
            append(&mut out, &value.raw[start..end], &mut self.room)?;
            if !work.is_empty() {
                append(&mut out, " ", &mut self.room)?;
            }
        }
        Some(out)
    }
}

fn append(out: &mut String, text: &str, room: &mut usize) -> Option<()> {
    if text.len() > 1024 * 1024 - out.len() {
        return None;
    }
    *room = room.checked_sub(text.len())?;
    out.push_str(text);
    Some(())
}
