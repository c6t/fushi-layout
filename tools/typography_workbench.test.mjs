// 阶段 5 C 泳道排版美学并排对比工作台（typography_workbench.mjs）单元测试。
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import {
  analyzeLayoutDump,
  escapeHtml,
  parseCliArgs,
  renderWorkbenchHtml,
  runCli,
} from './typography_workbench.mjs';

function makeCluster(offset, text, x, y, width, height = 20) {
  return { offset, text, rects: [{ x, y, width, height }] };
}

/** 构造模拟归档基线 fl-tree/2 转储：含 <ruby> 撑裂行距与松散字距河流。 */
function createBaselineDump() {
  return {
    schema: 'fl-tree/2',
    meta: {
      engine: 'webview-baseline/freetype',
      case_id: 'v2/novel-sample.html',
      variant: 'w320-h480-dpr2-f20-lh1.4-hor-light-s1',
      viewport: { width: 320, height: 240 },
      device_pixel_ratio: 2,
    },
    root: {
      path: '',
      tag: 'html',
      rect: { x: 0, y: 0, width: 320, height: 240 },
      children: [
        { path: '0', tag: 'head', rect: { x: 0, y: 0, width: 0, height: 0 } },
        {
          path: '1',
          tag: 'body',
          rect: { x: 0, y: 0, width: 320, height: 240 },
          children: [
            {
              path: '1/0',
              tag: 'p',
              rect: { x: 20, y: 10, width: 240, height: 150 },
              texts: [
                {
                  node_index: 0,
                  clusters: [
                    // 第 1 行（y=10）：松散词间河流（space=18px -> overstretched, space=10px -> loose）
                    makeCluster(0, 'A', 20, 10, 20, 20),
                    makeCluster(1, ' ', 40, 10, 18, 20),
                    makeCluster(2, 'B', 58, 10, 20, 20),
                    makeCluster(3, ' ', 78, 10, 10, 20),
                    makeCluster(4, 'C', 88, 10, 20, 20),
                    // 第 2 行（y=44，因 <ruby> 撑裂导致步长 34px）
                    makeCluster(5, 'る', 90, 44, 20, 20),
                    // 第 3 行（y=72，普通行步长 28px，且含正常空格 5px 与偏松字间空隙 5px）
                    makeCluster(6, 'あ', 20, 72, 20, 20),
                    makeCluster(7, ' ', 40, 72, 5, 20),
                    makeCluster(8, 'い', 45, 72, 20, 20),
                    makeCluster(9, 'う', 70, 72, 20, 20),
                    // 第 4 行（y=106，再遇 <ruby> 步长 34px）
                    makeCluster(10, '完', 20, 106, 20, 20),
                  ],
                },
              ],
              children: [
                {
                  // 归档模式 ruby-overhang: none，ruby 盒宽与 rt 盒宽齐平，零探出。
                  path: '1/0/0',
                  tag: 'ruby',
                  rect: { x: 20, y: 44, width: 70, height: 20 },
                  texts: [
                    {
                      node_index: 0,
                      clusters: [makeCluster(0, '承', 45, 44, 20, 20)],
                    },
                  ],
                  children: [
                    {
                      path: '1/0/0/0',
                      tag: 'rt',
                      rect: { x: 20, y: 32, width: 70, height: 10 },
                      texts: [
                        {
                          node_index: 0,
                          clusters: [makeCluster(0, 'うけたまわ', 20, 32, 70, 10)],
                        },
                      ],
                    },
                  ],
                },
              ],
            },
          ],
        },
      ],
    },
  };
}

/** 构造模拟出版级 fl-tree/2 转储：行网格严格等步（36px）、含 Ruby 探出与行首/行尾悬挂标点。 */
function createPublicationDump() {
  return {
    schema: 'fl-tree/2',
    meta: {
      engine: 'fushi-layout/0.1.0-exact',
      case_id: 'v2/novel-sample.html',
      variant: 'w320-h480-dpr2-f20-lh1.8-hor-light-s1',
      viewport: { width: 320, height: 240 },
      device_pixel_ratio: 2,
    },
    root: {
      path: '',
      tag: 'html',
      rect: { x: 0, y: 0, width: 320, height: 240 },
      children: [
        { path: '0', tag: 'head', rect: { x: 0, y: 0, width: 0, height: 0 } },
        {
          path: '1',
          tag: 'body',
          rect: { x: 0, y: 0, width: 320, height: 240 },
          children: [
            {
              path: '1/0',
              tag: 'p',
              rect: { x: 20, y: 10, width: 240, height: 144 },
              texts: [
                {
                  node_index: 0,
                  clusters: [
                    // 第 1 行（y=10）：行首开括弧「悬挂至左外侧（x=0 < 20），正文填满 20..260，句点。悬挂至右外侧（260..280）
                    makeCluster(0, '「', 0, 10, 20, 20),
                    makeCluster(1, '春', 20, 10, 20, 20),
                    makeCluster(2, ' ', 40, 10, 5, 20),
                    makeCluster(3, '風', 45, 10, 215, 20),
                    makeCluster(4, '。', 260, 10, 20, 20),
                    // 第 2 行（y=46，步长精确 36px）：含 <ruby> 探出后的后续假名「る」
                    makeCluster(5, 'あ', 20, 46, 20, 20),
                    makeCluster(6, 'る', 100, 46, 160, 20),
                    // 第 3 行（y=82，步长精确 36px）
                    makeCluster(7, '秋', 20, 82, 240, 20),
                    // 第 4 行（y=118，步长精确 36px）
                    makeCluster(8, '冬', 20, 118, 120, 20),
                  ],
                },
              ],
              children: [
                {
                  // 出版级 ruby-overhang: auto：ruby 盒占 40..100（宽 60），rt 探出左右各 5px（35..105，宽 70）。
                  path: '1/0/0',
                  tag: 'ruby',
                  rect: { x: 40, y: 46, width: 60, height: 20 },
                  texts: [
                    {
                      node_index: 0,
                      clusters: [makeCluster(0, '承', 60, 46, 20, 20)],
                    },
                  ],
                  children: [
                    {
                      path: '1/0/0/0',
                      tag: 'rt',
                      rect: { x: 35, y: 34, width: 70, height: 10 },
                      texts: [
                        {
                          node_index: 0,
                          clusters: [makeCluster(0, 'うけたまわ', 35, 34, 70, 10)],
                        },
                      ],
                    },
                  ],
                },
              ],
            },
          ],
        },
      ],
    },
  };
}

/** 构造模拟 fl-display/2 Frame JSON，校验基线精确对齐提取逻辑。 */
function createPublicationFrame() {
  return {
    schema: 'fl-display/2',
    viewport: [320, 240],
    dpr: 2,
    fonts: [],
    images: [],
    commands: [
      { op: 'glyph_run', font: 0, font_size: 20, font_weight: 400, color: [0, 0, 0, 255], linear: [1, 0, 0, 1], glyphs: [{ glyph_id: 1, x: 20, y: 26.5, x_advance: 20, y_advance: 0 }] },
      { op: 'glyph_run', font: 0, font_size: 20, font_weight: 400, color: [0, 0, 0, 255], linear: [1, 0, 0, 1], glyphs: [{ glyph_id: 2, x: 20, y: 62.5, x_advance: 20, y_advance: 0 }] },
      { op: 'glyph_run', font: 0, font_size: 10, font_weight: 400, color: [0, 0, 0, 255], linear: [1, 0, 0, 1], glyphs: [{ glyph_id: 9, x: 35, y: 42.5, x_advance: 10, y_advance: 0 }] },
      { op: 'glyph_run', font: 0, font_size: 20, font_weight: 400, color: [0, 0, 0, 255], linear: [1, 0, 0, 1], glyphs: [{ glyph_id: 3, x: 20, y: 98.5, x_advance: 20, y_advance: 0 }] },
      { op: 'glyph_run', font: 0, font_size: 20, font_weight: 400, color: [0, 0, 0, 255], linear: [1, 0, 0, 1], glyphs: [{ glyph_id: 4, x: 20, y: 134.5, x_advance: 20, y_advance: 0 }] },
    ],
  };
}

test('analyzeLayoutDump 精确区分归档基线行距抖动与出版级零方差行网格，并识别探出框、悬挂框与字距热力', () => {
  const base = analyzeLayoutDump(createBaselineDump());
  const pub = analyzeLayoutDump(createPublicationDump(), createPublicationFrame());

  // 1. 行距均匀度标准差：出版级精确为 0，归档基线显著 > 0。
  assert.equal(base.lines.length, 4);
  assert.deepEqual(base.lineSteps, [34, 28, 34]);
  assert.ok(base.lineStepStdDev > 2.5, `基线标准差应 > 2.5，实得 ${base.lineStepStdDev}`);

  assert.equal(pub.lines.length, 4);
  assert.deepEqual(pub.baselineYs, [26.5, 62.5, 98.5, 134.5]);
  assert.deepEqual(pub.lineSteps, [36, 36, 36]);
  assert.equal(pub.lineStepStdDev, 0);
  assert.equal(pub.metrics.lineStepStdDev, 0);

  // 2. 字距拉伸热力分级：基线检出 overstretched 与 loose 河流，出版级全为 normal。
  assert.equal(base.metrics.spacingCounts.overstretched, 1);
  assert.equal(base.metrics.spacingCounts.loose, 2);
  assert.equal(base.metrics.spacingCounts.normal, 1);
  assert.equal(base.metrics.maxStretchPx, 18);

  assert.equal(pub.metrics.spacingCounts.overstretched, 0);
  assert.equal(pub.metrics.spacingCounts.loose, 0);
  assert.equal(pub.metrics.spacingCounts.normal, 1);
  assert.ok(pub.metrics.maxStretchPx < base.metrics.maxStretchPx);
  assert.ok(pub.metrics.avgFillRatio > base.metrics.avgFillRatio);

  // 3. Ruby 探出区间：基线为 0，出版级检出左右各 5px 探出框。
  assert.equal(base.overhangSpans.length, 0);
  assert.equal(pub.rubyBoxes.length, 1);
  assert.equal(pub.overhangSpans.length, 2);
  assert.equal(pub.overhangSpans[0].side, 'start');
  assert.equal(pub.overhangSpans[0].overhangPx, 5);
  assert.equal(pub.overhangSpans[1].side, 'end');
  assert.equal(pub.overhangSpans[1].overhangPx, 5);

  // 4. 悬挂标点区间：基线为 0，出版级检出行首「与行尾。各 20px 悬挂框。
  assert.equal(base.hangingBoxes.length, 0);
  assert.equal(pub.hangingBoxes.length, 2);
  assert.deepEqual(
    pub.hangingBoxes.map((b) => ({ char: b.char, side: b.side, overhangPx: b.overhangPx })),
    [
      { char: '「', side: 'start', overhangPx: 20 },
      { char: '。', side: 'end', overhangPx: 20 },
    ],
  );
});

test('analyzeLayoutDump 兼容旧版 DisplayList 基线输入并识别 <rtc> 副注音探出框', () => {
  const dump = createPublicationDump();
  // 在已有 <ruby> 下补充一个更宽的 <rtc> 副注音盒（左探出 8px、右探出 10px）。
  const ruby = dump.root.children[1].children[0].children[0];
  ruby.children.push({
    path: '1/0/0/1',
    tag: 'rtc',
    rect: { x: 32, y: 68, width: 78, height: 10 },
    texts: [{ node_index: 0, clusters: [makeCluster(0, 'Annotation', 32, 68, 78, 10)] }],
  });

  const legacyDisplayList = {
    width: 320,
    height: 240,
    items: [
      { op: 'glyph_run', font_family: 'JP', font_size: 20, font_weight: 400, color: [0, 0, 0, 255], baseline_y: 26, glyphs: [] },
      { op: 'glyph_run', font_family: 'JP', font_size: 20, font_weight: 400, color: [0, 0, 0, 255], baseline_y: 62, glyphs: [] },
      { op: 'glyph_run', font_family: 'JP', font_size: 10, font_weight: 400, color: [0, 0, 0, 255], baseline_y: 42, glyphs: [] },
      { op: 'glyph_run', font_family: 'JP', font_size: 20, font_weight: 400, color: [0, 0, 0, 255], baseline_y: 98, glyphs: [] },
      { op: 'glyph_run', font_family: 'JP', font_size: 20, font_weight: 400, color: [0, 0, 0, 255], baseline_y: 134, glyphs: [] },
    ],
  };

  const res = analyzeLayoutDump(dump, legacyDisplayList);
  assert.deepEqual(res.baselineYs, [26, 62, 98, 134]);
  assert.equal(res.lineStepStdDev, 0);
  const rtcOverhangs = res.overhangSpans.filter((s) => s.annotationTag === 'rtc');
  assert.equal(rtcOverhangs.length, 2);
  assert.equal(rtcOverhangs[0].overhangPx, 8);
  assert.equal(rtcOverhangs[1].overhangPx, 10);
});

test('analyzeLayoutDump 拒绝旧版 schema 或缺失 root 的转储', () => {
  assert.throws(() => analyzeLayoutDump(null), /缺少 root/);
  assert.throws(() => analyzeLayoutDump({ schema: 'fl-tree/1', root: {} }), /fl-tree\/2/);
});

test('renderWorkbenchHtml 生成自包含交互式 SVG 叠加层报告并严格防 XSS 转义', () => {
  const baseDump = createBaselineDump();
  baseDump.meta.engine = 'legacy<script>alert(1)</script>';
  const pubDump = createPublicationDump();

  const html = renderWorkbenchHtml({
    title: 'V2 对比台 <script>alert("title")</script> & "quotes"',
    cases: [
      {
        name: '日文小说 <img src=x onerror=alert(2)>',
        description: '验证 & <b>转义</b>',
        baseline: {
          label: '归档基线 <bad>',
          dump: baseDump,
          pngBase64: 'iVBORw0KGgo=',
        },
        publication: {
          label: 'fushi-layout 出版级',
          dump: pubDump,
          frame: createPublicationFrame(),
          pngPath: 'pub.png',
        },
      },
    ],
  });

  // 必备可视化叠加层、开关与指标对比表。
  assert.ok(html.includes('data-toggle="grid"'));
  assert.ok(html.includes('data-toggle="heatmap"'));
  assert.ok(html.includes('data-toggle="annotations"'));
  assert.ok(html.includes('class="layer-grid"'));
  assert.ok(html.includes('class="layer-heatmap"'));
  assert.ok(html.includes('class="layer-annotations"'));
  assert.ok(html.includes('class="metrics-table"'));
  assert.ok(html.includes('grid-baseline'));
  assert.ok(html.includes('heat-overstretched'));
  assert.ok(html.includes('overhang-box'));
  assert.ok(html.includes('hanging-box'));
  assert.ok(html.includes('Δ36.0px'));
  assert.ok(html.includes('data:image/png;base64,iVBORw0KGgo='));
  assert.ok(html.includes('src="pub.png"'));

  // 严格防 XSS：任意注入标签均已被转义，绝不出现未转义攻击载荷。
  assert.ok(!html.includes('<script>alert('));
  assert.ok(!html.includes('<img src=x onerror='));
  assert.ok(!html.includes('<bad>'));
  assert.ok(html.includes('&lt;script&gt;alert(&quot;title&quot;)&lt;/script&gt;'));
  assert.ok(html.includes(escapeHtml('日文小说 <img src=x onerror=alert(2)>')));
});

test('parseCliArgs 与离线 runCli 端到端生成报告并在结束时清理临时目录', () => {
  assert.throws(() => parseCliArgs([]), /--out/);
  assert.throws(() => parseCliArgs(['--out', 'a.html', '--unknown']), /未知参数/);
  assert.throws(
    () => parseCliArgs(['--baseline-json', 'a.json', '--run-fl-engine', 'bin', '--out', 'r.html']),
    /不能同时混用/,
  );

  const runnerOpts = parseCliArgs([
    '--run-fl-engine', 'target/debug/fl-engine',
    '--case', 'demo.html',
    '--lang', 'ja',
    '--out', 'report.html',
  ]);
  assert.equal(runnerOpts.runFlEngine, 'target/debug/fl-engine');
  assert.equal(runnerOpts.lang, 'ja');

  // 使用 os.tmpdir()（由环境固定在 D:\fushi gemini\.tmp）验证离线 CLI 完整产出并清理。
  const workDir = mkdtempSync(join(tmpdir(), 'fl-wb-test-'));
  try {
    const basePath = join(workDir, 'base.json');
    const pubPath = join(workDir, 'pub.json');
    const framePath = join(workDir, 'pub.frame.json');
    const outPath = join(workDir, 'report.html');

    writeFileSync(basePath, JSON.stringify(createBaselineDump()), 'utf8');
    writeFileSync(pubPath, JSON.stringify(createPublicationDump()), 'utf8');
    writeFileSync(framePath, JSON.stringify(createPublicationFrame()), 'utf8');

    const written = runCli([
      '--baseline-json', basePath,
      '--publication-json', pubPath,
      '--publication-frame', framePath,
      '--case-name', '日文小说对比',
      '--out', outPath,
    ]);
    assert.equal(written, outPath);

    const report = readFileSync(outPath, 'utf8');
    assert.ok(report.startsWith('<!doctype html>'));
    assert.ok(report.includes('日文小说对比'));
    assert.ok(report.includes('0.000 px'));
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
});
