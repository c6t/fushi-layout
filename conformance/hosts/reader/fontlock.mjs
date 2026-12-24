// 字体锁定变换：让参考端与引擎用同一批确定的字体文件排版。
//
// 阅读器真实环境里正文字体链是平台字体（Windows 的 Yu Mincho / Android 的 Noto Serif CJK 等）
// 加上通用族（serif / sans-serif），书里的样式表也常写平台字体名。这些在不同机器上解析成
// 不同文件，引擎也拿不到——L1 对照没有意义。所以在宿主还原之后、渲染之前，对**所有**
// `font-family` / `font` 声明（书的样式表、章节内 <style> 与 style 属性、Fushi 注入的
// <style id="fushi-reader-style">）做同一个改写：
//   - 书自带的 @font-face 字体（src 指向书内文件）原样保留；
//   - 其余族名（平台字体、通用族、Fushi 指向 fushi.local 的竖排标点子集、local() 别名）全部去掉；
//   - 末尾补上按章节和段内语种选的锁定字体栈（conformance/fonts 的 Noto 系列）。
// 锁定字体的 @font-face 追加在 Fushi 注入的 <style id="fushi-reader-style"> 末尾，不新增元素，
// 不改变正文元素路径。参考与引擎使用同一份锁定后的输入。
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';

// 字体与字重只登记在公共字体清单及其样式表。Ahem 仅用于 WPT。
const registry = JSON.parse(readFileSync(new URL('../../fonts/fonts.json', import.meta.url), 'utf8')).files;
/** @type {Record<string, string>} */
const sheets = Object.fromEntries(
  ['fonts.css', 'supplemental.css'].map((file) => [file, readFileSync(new URL('../../fonts/' + file, import.meta.url), 'utf8')]),
);
/**
 * 宿主附加字体栈：以 supplemental.css 的 `--fl-font-supplemental` 为准（含 @font-face 写在 fonts.css 里的 emoji 族），
 * 不按 fonts.json 的 stylesheet 字段筛，次序即回退次序。
 * @type {string[]}
 */
export const supplementalFamilies = (() => {
  const m = sheets['supplemental.css'].match(/--fl-font-supplemental\s*:\s*([^;}]+)/);
  if (!m) throw new Error('supplemental.css 缺 --fl-font-supplemental');
  return [...m[1].matchAll(/"([^"]+)"|'([^']+)'/g)].map((q) => q[1] ?? q[2]);
})();
// 两份样式表的 @font-face 都要读到：emoji 族在 fonts.css，数学 / 符号 / 遍黑体在 supplemental.css。
const rules = Object.values(sheets).flatMap((css) =>
  [...css.matchAll(/@font-face\s*\{[^}]+\}/gi)].map((m) => m[0]).filter((rule) => !rule.includes('FL Ahem')),
);

/** 锁定字体在解包目录里的子目录名。 */
export const LOCK_DIR = '__fl_fonts';

// 前缀和优先级取公共样式表。未被主字体覆盖的码点也必须走登记字体，不能落到系统字体。
const stacks = new Map([...sheets['fonts.css'].matchAll(/--fl-font-([a-z-]+)\s*:\s*([^;}]+)/g)]
  .filter(([, key]) => key !== 'ahem')
  .map(([, key, value]) => [key, splitFamilies(value).map(unquote)]));
const otherFamilies = [...stacks.values()].flat();
const scripts = new Map(Object.entries({
  Arab: 'arabic', Armn: 'armenian', Beng: 'bengali', Deva: 'devanagari', Ethi: 'ethiopic',
  Geor: 'georgian', Gujr: 'gujarati', Hans: 'han-simplified', Hant: 'han-traditional',
  Hang: 'hangul', Hebr: 'hebrew', Jpan: 'japanese', Kana: 'japanese', Hira: 'japanese',
  Khmr: 'khmer', Kore: 'hangul', Laoo: 'lao', Mong: 'mongolian', Mymr: 'myanmar',
  Sinh: 'sinhala', Taml: 'tamil', Telu: 'telugu', Thai: 'thai', Tibt: 'tibetan',
}));

/**
 * 先采用显式文字子标签，再按地区推断；未标注或未知的书保留西文与日文回退。
 * @param {string | null | undefined} language
 * @returns {string[]}
 */
export function lockStack(language) {
  if (language) {
    try {
      const locale = new Intl.Locale(language);
      const script = locale.maximize().script;
      const key = script === 'Arab' && ['fa', 'ur'].includes(locale.language)
        ? 'persian-urdu' : scripts.get(script ?? '');
      const stack = key && stacks.get(key);
      if (stack) return stack.slice();
    } catch (e) {
      if (!(e instanceof RangeError)) throw e;
    }
  }
  return ['FL Noto Serif', 'FL Noto Sans JP'];
}

/** @param {string | null | undefined} language @returns {string[]} */
export function completeLockStack(language) {
  return [...new Set([...lockStack(language), ...supplementalFamilies, ...otherFamilies])];
}

/**
 * 只从净化后真正带 lang 的元素收集语言。相同回退链共用规则，保留作者直接指定的书内字体。
 * @param {readonly string[]} tags
 * @returns {string}
 */
export function languageRules(tags) {
  /** @type {Map<string, string[]>} */
  const groups = new Map();
  for (const tag of new Set(tags)) {
    if (!/^[a-z0-9]+(?:-[a-z0-9]+)*$/i.test(tag)) continue;
    const value = completeLockStack(tag).map(family => '"' + family + '"').join(', ');
    const selectors = groups.get(value) ?? [];
    selectors.push('[lang="' + tag + '"]');
    groups.set(value, selectors);
  }
  return [...groups].map(([value, selectors]) =>
    ':where(' + selectors.join(', ') + ') { font-family: ' + value + '; }').join('\n');
}

/**
 * 把锁定字体复制进解包目录，返回相对 [fromDir] 的 @font-face 规则文本。
 * @param {string} fontsDir conformance/fonts/files
 * @param {string} extractDir
 * @param {string} fromDir 引用这些规则的文档所在目录
 * @returns {string}
 */
export function lockedFontFaces(fontsDir, extractDir, fromDir) {
  const dest = join(extractDir, LOCK_DIR);
  mkdirSync(dest, { recursive: true });
  return rules.join('\n').replace(/url\("files\/([^"]+)"\)/g, (_, file) => {
    if (!registry.some((f) => f.file === file)) throw new Error('锁定字体登记不完整');
    const target = join(dest, file);
    if (!existsSync(target)) copyFileSync(join(fontsDir, file), target);
    return 'url("' + relative(fromDir, target).split(sep).join('/') + '")';
  });
}

/**
 * 按逗号切分 font-family 列表（尊重引号）。
 * @param {string} list
 * @returns {string[]}
 */
function splitFamilies(list) {
  /** @type {string[]} */
  const out = [];
  let cur = '';
  /** @type {string | null} */
  let quote = null;
  for (const ch of list) {
    if (quote) {
      cur += ch;
      if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      cur += ch;
    } else if (ch === ',') {
      out.push(cur.trim());
      cur = '';
    } else {
      cur += ch;
    }
  }
  if (cur.trim()) out.push(cur.trim());
  return out;
}

/** @param {string} f @returns {string} */
function unquote(f) {
  const t = f.trim();
  if ((t.startsWith('"') && t.endsWith('"')) || (t.startsWith("'") && t.endsWith("'"))) {
    return t.slice(1, -1);
  }
  return t.replace(/\s+/g, ' ');
}

/**
 * 从 CSS 文本收集「书自带字体」族名：@font-face 的 src 含指向本地文件的 url()（非 http(s)）。
 * @param {string} css
 * @returns {Set<string>} 小写族名
 */
export function embeddedFamilies(css) {
  const out = new Set();
  for (const m of css.matchAll(/@font-face\s*{([^}]*)}/gi)) {
    const body = m[1];
    const fam = body.match(/font-family\s*:\s*([^;]+)/i);
    const src = body.match(/src\s*:\s*([^;]+)/i);
    if (!fam || !src) continue;
    const urls = [...src[1].matchAll(/url\(\s*(['"]?)([^'")]+)\1\s*\)/gi)].map((u) => u[2]);
    if (urls.some((u) => !/^(https?:|\/\/)/i.test(u))) out.add(unquote(fam[1]).toLowerCase());
  }
  return out;
}

/**
 * 改写一个 family 列表：保留书自带字体，其余去掉，末尾补锁定栈。
 * @param {string} value 声明值（可带 !important）
 * @param {Set<string>} embedded
 * @param {readonly string[]} stack
 * @param {string} quote 给锁定族名加的引号（style 属性里要避开属性自己的引号）
 * @returns {string}
 */
function rewriteFamilyList(value, embedded, stack, quote) {
  const important = /!\s*important\s*$/i.test(value);
  const bare = value.replace(/!\s*important\s*$/i, '').trim();
  if (/^(inherit|initial|unset|revert|revert-layer|var\()/i.test(bare)) return value;
  const kept = splitFamilies(bare).filter((f) => embedded.has(unquote(f).toLowerCase()));
  const lockedNames = stack.map((s) => `${quote}${s}${quote}`);
  const merged = [...kept, ...lockedNames.filter((n) => !kept.includes(n))];
  return `${merged.join(', ')}${important ? ' !important' : ''}`;
}

/**
 * 改写一段 CSS 文本里的所有 font-family 与 font 简写（@font-face 块内部不动）。
 * @param {string} css
 * @param {Set<string>} embedded
 * @param {readonly string[]} stack
 * @param {string} [quote]
 * @returns {string}
 */
export function lockCss(css, embedded, stack, quote = '"') {
  // @font-face 块原样保留（不改它们的 font-family 描述符），只改写块与块之间的文本。
  let out = '';
  let last = 0;
  for (const m of css.matchAll(/@font-face\s*{[^}]*}/gi)) {
    out += lockDeclarations(css.slice(last, m.index), embedded, stack, quote) + m[0];
    last = m.index + m[0].length;
  }
  return out + lockDeclarations(css.slice(last), embedded, stack, quote);
}

/**
 * 改写一段不含 @font-face 的 CSS 文本里的 font-family 与 font 简写。
 * @param {string} css
 * @param {Set<string>} embedded
 * @param {readonly string[]} stack
 * @param {string} quote
 * @returns {string}
 */
function lockDeclarations(css, embedded, stack, quote) {
  const out = css.replace(
    /(^|[;{\s])(font-family\s*:\s*)([^;{}]+)/gi,
    (_m, pre, head, value) => `${pre}${head}${rewriteFamilyList(value, embedded, stack, quote)}`,
  );
  // font 简写：<…> <size>[/<line-height>] <family-list>
  return out.replace(
    /(^|[;{\s])(font\s*:\s*)([^;{}]*?(?:\d|\))(?:[a-z%]*)(?:\s*\/\s*[^\s;{}]+)?\s+)([^;{}]+)/gi,
    (_m, pre, head, lead, value) => `${pre}${head}${lead}${rewriteFamilyList(value, embedded, stack, quote)}`,
  );
}

/**
 * 改写 HTML 文本里的 <style> 块与 style 属性；在 Fushi 的 reader style 末尾追加锁定 @font-face。
 * @param {string} html
 * @param {Set<string>} embedded
 * @param {readonly string[]} stack
 * @param {string} faces 锁定字体 @font-face 文本
 * @returns {string}
 */
export function lockHtml(html, embedded, stack, faces) {
  let out = html.replace(
    /(<style\b[^>]*>)([\s\S]*?)(<\/style>)/gi,
    (_m, open, body, close) => `${open}${lockCss(body, embedded, stack)}${close}`,
  );
  out = out.replace(/(\sstyle\s*=\s*)(["'])([\s\S]*?)\2/gi, (_m, head, q, body) => {
    return `${head}${q}${lockCss(body, embedded, stack, q === '"' ? "'" : '"')}${q}`;
  });
  // 阅读器下发章节时 HTTP 头声明 UTF-8（原生 sanitize 输出恒为 UTF-8），优先于文档内声明；
  // file:// 没有响应头，把文档内的编码声明改成 utf-8 等效还原（只动 <head> 里不可见的属性）。
  out = out
    .replace(/(<\?xml[^>]*?encoding\s*=\s*)(["'])[^"']*\2/i, '$1$2UTF-8$2')
    .replace(/(<meta\b[^>]*?\bcharset\s*=\s*)(["']?)[^"'\s/>;]+/gi, '$1$2utf-8');
  const marker = /(<style id="fushi-reader-style">[\s\S]*?)(<\/style>)/;
  if (!marker.test(out)) throw new Error('served 章节里找不到 <style id="fushi-reader-style">');
  return out.replace(marker, (_m, body, close) => `${body}\n${faces}\n${close}`);
}

/**
 * 对整个解包目录的 .css 做锁定改写（就地），返回全书书自带字体族名集合。
 * @param {string[]} cssFiles
 * @param {readonly string[]} stack
 * @param {Set<string>} embedded
 * @returns {void}
 */
export function lockCssFiles(cssFiles, stack, embedded) {
  for (const f of cssFiles) {
    writeFileSync(f, lockCss(readFileSync(f, 'utf8'), embedded, stack));
  }
}

/**
 * 收集全书（样式表 + 章节 <style>）的书自带字体族名。
 * @param {string[]} cssFiles
 * @param {string[]} htmlFiles
 * @returns {Set<string>}
 */
export function collectEmbedded(cssFiles, htmlFiles) {
  const out = new Set();
  for (const f of cssFiles) for (const n of embeddedFamilies(readFileSync(f, 'utf8'))) out.add(n);
  for (const f of htmlFiles) {
    const html = readFileSync(f, 'utf8');
    for (const m of html.matchAll(/<style\b[^>]*>([\s\S]*?)<\/style>/gi)) {
      for (const n of embeddedFamilies(m[1])) out.add(n);
    }
  }
  return out;
}

/** @param {string} p @returns {string} */
export function dirOf(p) {
  return dirname(resolve(p));
}

/**
 * 诊断用预检。只在全部候选都明确不可用时去掉声明。
 * 这里不解码字体，实际成败仍看引擎与参考端的原样渲染。
 * @param {string} block
 * @param {string} cssDir
 * @param {string} [bookRoot]
 * @returns {null | 'remote' | 'missing' | 'format'}
 */
export function engineFontFaceProblem(block, cssDir, bookRoot = cssDir) {
  let error = null;
  for (const m of block.matchAll(/url\(\s*(['"]?)([^'")]+)\1\s*\)/gi)) {
    const href = m[2].trim();
    if (/^data:/i.test(href)) return null;
    if (/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(href)) {
      error = 'remote';
      continue;
    }
    let file;
    try {
      file = resolve(cssDir, decodeURIComponent(href.split(/[?#]/)[0]));
    } catch {
      error = 'format';
      continue;
    }
    const rel = relative(bookRoot, file);
    if (!rel || isAbsolute(rel) || rel === '..' || rel.startsWith('..' + sep) || !existsSync(file)) {
      error = 'missing';
      continue;
    }
    const head = readFileSync(file).subarray(0, 4).toString('hex');
    if (['00010000', '4f54544f', '74727565', '74746366', '774f4646', '774f4632'].includes(head)) return null;
    error = 'format';
  }
  return error;
}

/**
 * 去掉 fl-engine 加载不了的 @font-face 块（诊断用：浏览器对加载失败的字体只是回退，
 * 这些规则在字体锁定后也不再被任何元素引用）。返回改写后的文本与各原因计数。
 * @param {string} css
 * @param {string} cssDir
 * @returns {{ css: string, problems: Record<string, number> }}
 */
export function stripEngineUnloadableFontFaces(css, cssDir, bookRoot = cssDir) {
  /** @type {Record<string, number>} */
  const problems = {};
  const out = css.replace(/@font-face\s*{[^}]*}/gi, (block) => {
    const p = engineFontFaceProblem(block, cssDir, bookRoot);
    if (!p) return block;
    problems[p] = (problems[p] ?? 0) + 1;
    return '';
  });
  return { css: out, problems };
}
