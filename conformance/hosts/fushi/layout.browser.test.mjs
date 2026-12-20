// 宿主问题的原创最小样本，只依赖公开 Ahem 字体与仓库构建，不读取词典或宿主数据。
// CHROME 和 FL_ENGINE 指向本机可执行文件，fl-conformance 默认从引擎同目录取得。
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { layoutCases } from './layout_cases.mjs';
import { MATRIX_DEFAULTS, formatVariantId } from '../../reference/matrix_inject.mjs';
import { resolveGlyphMetrics } from '../../../crates/fl_engine/scripts/glyph_metrics.mjs';

const cases = {
  "align-all": "<!doctype html><html><head><meta charset=\"utf-8\"><link rel=\"stylesheet\" href=\"__FONT_CSS__\"><style>body{margin:0;font-family:\"FL Ahem\";font-size:10px}div{width:30px;white-space:nowrap}</style></head><body><div style=\"direction:ltr;text-align:center\">ABCD</div><div style=\"direction:ltr;text-align:right\">ABCD</div><div style=\"direction:ltr;text-align:left\">ABCD</div><div style=\"direction:ltr;text-align:end\">ABCD</div><div style=\"direction:ltr;text-align:start\">ABCD</div><div style=\"direction:rtl;text-align:center\">ABCD</div><div style=\"direction:rtl;text-align:right\">ABCD</div><div style=\"direction:rtl;text-align:left\">ABCD</div><div style=\"direction:rtl;text-align:end\">ABCD</div><div style=\"direction:rtl;text-align:start\">ABCD</div></body></html>",
  "center-overflow": "<!doctype html><html><head><meta charset=\"UTF-8\"><link rel=\"stylesheet\" href=\"__FONT_CSS__\"><style>body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}p{width:30px;white-space:nowrap;text-align:center;line-height:10px;font-size:10px;margin:0}.abs{position:absolute;top:40px}rt{display:inline}</style></head><body><p>ABCD</p><p><span>ABCD</span></p><p><rt><span>ABCD</span></rt></p><p class=\"abs\"><rt><span>ABCD</span></rt></p></body></html>",
  "flex-text": "<!doctype html><html><head><meta charset=\"UTF-8\"><link rel=\"stylesheet\" href=\"__FONT_CSS__\"><style>body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}.outer{display:flex;flex-direction:column;align-items:flex-start}.row{display:flex;gap:8px}.pill{display:flex;border:1px solid #000;white-space:nowrap}.cell{display:flex;align-items:center;padding:0 8px;font-size:12px;line-height:12px}</style></head><body><div class=\"outer\"><div><div class=\"row\"><div class=\"pill\"><span class=\"cell\">ab</span><span class=\"cell\">def</span></div></div></div></div></body></html>",
  "inline-block-flow": "<!doctype html><html><head><meta charset=\"UTF-8\"><link rel=\"stylesheet\" href=\"__FONT_CSS__\"><style>body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}body{width:165px} span {font-size:12px;line-height:18px}</style></head><body><span><span>AB<span style=\"margin-right:7px\"></span>C</span><div><div>DE</div></div></span></body></html>",
  "inline-empty": "<!doctype html><html><head><meta charset=\"UTF-8\"><link rel=\"stylesheet\" href=\"__FONT_CSS__\"><style>body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}body{width:165px} span{font-size:12px;line-height:18px}</style></head><body><span>AB<span style=\"margin-right:7px\"></span>C</span></body></html>",
  "mixed-flex": "<!doctype html><html><head><meta charset=\"UTF-8\"><link rel=\"stylesheet\" href=\"__FONT_CSS__\"><style>body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}article{display:inline-flex;gap:8px}span{display:block} .box{display:contents}</style></head><body><article>XX <!-- both -->YY <span>ZZ</span>    <span class=\"box\">MMM</span></article></body></html>"
};
Object.assign(cases, layoutCases());
const chrome = process.env.CHROME ?? '';
const engine = process.env.FL_ENGINE ?? '';
const differ = join(dirname(engine), process.platform === 'win32' ? 'fl-conformance.exe' : 'fl-conformance');
const fonts = new URL('../../fonts/fonts.css', import.meta.url).href;
const extractor = fileURLToPath(new URL('../../reference/extract.mjs', import.meta.url));
// 参考答案由本机 Chrome 当场生成，引擎按本机平台的字体后端对齐。
const glyphMetrics = resolveGlyphMetrics({ env: process.env.FL_GLYPH_METRICS, referencePlatform: process.platform });

/** @param {string} command @param {string[]} args */
function run(command, args) {
  const r = spawnSync(command, args, { encoding: 'utf8' });
  // 仅 diff 的退出码 1 表示已完成比较且几何不同，工具错误仍须阻断。
  if (process.env.FL_BROWSER_DIAGNOSTIC === '1' && command === differ && args[0] === 'diff' && r.status === 1) {
    console.warn('归档几何差异', args[2], r.stderr);
    return;
  }
  assert.equal(r.status, 0, r.error?.message || r.stderr || r.stdout);
}

test('原创宿主几何对照（行内断行、选择器、列表、表格和对齐）', {
  skip: (!existsSync(chrome) || !existsSync(engine)) && '需要 CHROME 与 FL_ENGINE',
}, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-host-layout-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const input = join(dir, 'cases');
  const ref = join(dir, 'ref');
  mkdirSync(input);
  for (const [name, html] of Object.entries(cases)) {
    writeFileSync(join(input, name + '.html'), html.replace('__FONT_CSS__', fonts));
  }
  run(process.execPath, [extractor, '--chrome', chrome, '--case-root', input, '--out', ref, '--concurrency', '1', input]);
  const [vw, vh] = MATRIX_DEFAULTS.viewport.split('x').map(Number);
  const variant = formatVariantId({ ...MATRIX_DEFAULTS, vw, vh });
  for (const name of Object.keys(cases)) {
    await t.test(name, () => {
      const file = name + '.html';
      const act = join(dir, name + '.json');
      run(engine, [join(input, file), '--case-id', file, '--glyph-metrics', glyphMetrics, '--out', act]);
      run(differ, ['diff', join(ref, name, variant + '.json'), act]);
    });
  }
});
