// 阶段 5 C 泳道：多语种排版美学并排视觉与量化对比工作台（零外部依赖，仅使用 Node 标准库）。
//
// 核心纯函数模块导出：
// - `analyzeLayoutDump(dump, displayListOrFrame)`：解析 `fl-tree/2` 布局转储（及可选显示列表 / fl-display 帧），
//   提取行基线节奏、行距均匀度标准差（`lineStepStdDev`）、行填满率、字距拉伸热力分级、Ruby 探出与悬挂标点区间；
// - `renderWorkbenchHtml({ title, cases })`：生成单文件自包含交互式并排对比 HTML 报告（含 SVG 叠加层开关与 V2 指标表）；
// - `parseCliArgs(argv)` / `runCli(argv)`：命令行入口支持离线 JSON/PNG 对比与直接驱动 `fl-engine` 双模式渲染。

import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const BLOCK_TAGS = new Set([
  'article', 'aside', 'blockquote', 'body', 'dd', 'div', 'dt',
  'figcaption', 'footer', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6',
  'header', 'li', 'main', 'nav', 'p', 'pre', 'section', 'td', 'th',
]);

const ANNOTATION_TAGS = new Set(['rt', 'rtc', 'rp']);

// 行首允许悬挂的开括弧 / 引号（JLREQ cl-01 / CSS Text 4 hanging-punctuation: first）。
const HANGING_OPEN_CHARS = new Set([
  '「', '『', '（', '【', '《', '〈', '〔', '［', '｛', '“', '‘', '(', '[', '"', "'", '«', '‹',
]);

// 行尾 / 段末允许悬挂的句读、闭括弧与连字符（JLREQ cl-02/cl-06/cl-07 / CSS Text 4）。
const HANGING_END_CHARS = new Set([
  '。', '、', '．', '，', '！', '？', '：', '；',
  '」', '』', '）', '】', '》', '〉', '〕', '］', '｝', '”', '’',
  '.', ',', ';', ':', '!', '?', '-', '‐', '—', ')', ']', '"', "'", '»', '›',
]);

const NOISE_EPS = 1e-12;

/** 严格转义 HTML 文本与属性值，防止报告中注入任意标签或脚本。 */
export function escapeHtml(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function isFiniteRect(rect) {
  return Boolean(
    rect &&
    typeof rect === 'object' &&
    Number.isFinite(rect.x) &&
    Number.isFinite(rect.y) &&
    Number.isFinite(rect.width) &&
    Number.isFinite(rect.height),
  );
}

function cleanZero(value) {
  return Math.abs(value) < NOISE_EPS ? 0 : value;
}

function median(values) {
  if (!values.length) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function dedupSorted(values, tol = 1e-3) {
  const sorted = [...values].filter(Number.isFinite).sort((a, b) => a - b);
  const out = [];
  for (const v of sorted) {
    if (!out.length || Math.abs(v - out[out.length - 1]) > tol) {
      out.push(v);
    }
  }
  return out;
}

/** 从可选的旧版 `DisplayList` 或 `fl-display/2` `Frame` JSON 中提取字形基线列表。 */
function extractGlyphBaselines(displayListOrFrame) {
  if (!displayListOrFrame || typeof displayListOrFrame !== 'object') {
    return [];
  }
  const runs = [];
  const items = Array.isArray(displayListOrFrame.items)
    ? displayListOrFrame.items
    : Array.isArray(displayListOrFrame.commands)
      ? displayListOrFrame.commands
      : [];

  for (const item of items) {
    if (!item || item.op !== 'glyph_run') continue;
    const fontSize = Number.isFinite(item.font_size) ? item.font_size : 0;
    if (Number.isFinite(item.baseline_y)) {
      runs.push({ baselineY: item.baseline_y, fontSize });
    } else if (Array.isArray(item.glyphs) && item.glyphs.length > 0) {
      // fl-display/2 的横向 glyph_run 每个字形原点 y 即行基线坐标。
      const ys = item.glyphs.map((g) => g?.y).filter(Number.isFinite);
      if (ys.length > 0) {
        runs.push({ baselineY: median(ys), fontSize });
      }
    }
  }
  return runs;
}

/** 根据像素间距与参考字宽判定字距拉伸热力等级（`normal` / `loose` / `overstretched`）。 */
function classifyStretchLevel(kind, gapPx, emSize, nominalSpace) {
  if (kind === 'space') {
    const ratio = nominalSpace > 0 ? gapPx / nominalSpace : 1;
    if (ratio >= 2.4 || gapPx >= emSize * 0.72) {
      return { level: 'overstretched', stretchRatio: ratio };
    }
    if (ratio >= 1.5 || gapPx >= emSize * 0.45) {
      return { level: 'loose', stretchRatio: ratio };
    }
    return { level: 'normal', stretchRatio: ratio };
  }
  const ratio = emSize > 0 ? gapPx / emSize : 0;
  if (ratio >= 0.45) {
    return { level: 'overstretched', stretchRatio: ratio };
  }
  if (ratio >= 0.2) {
    return { level: 'loose', stretchRatio: ratio };
  }
  return { level: 'normal', stretchRatio: ratio };
}

/**
 * 解析 `fl-tree/2` 布局转储 JSON（及可选 `DisplayList` / `fl-display/2` 帧 JSON），
 * 返回结构化的排版美学诊断数据。
 */
export function analyzeLayoutDump(dump, displayListOrFrame = null) {
  if (!dump || typeof dump !== 'object' || !dump.root || typeof dump.root !== 'object') {
    throw new Error('无效的 fl-tree/2 布局转储：缺少 root 节点');
  }
  if (dump.schema !== undefined && dump.schema !== 'fl-tree/2') {
    throw new Error(`不支持的布局转储版本：${dump.schema}（预期 fl-tree/2）`);
  }

  const rootRect = isFiniteRect(dump.root.rect)
    ? dump.root.rect
    : { x: 0, y: 0, width: 480, height: 640 };
  const viewport = {
    width: Number.isFinite(dump.meta?.viewport?.width) ? dump.meta.viewport.width : rootRect.width,
    height: Number.isFinite(dump.meta?.viewport?.height) ? dump.meta.viewport.height : rootRect.height,
  };
  const meta = {
    engine: String(dump.meta?.engine ?? 'unknown'),
    caseId: String(dump.meta?.case_id ?? ''),
    variant: String(dump.meta?.variant ?? ''),
    viewport,
  };

  const glyphRuns = extractGlyphBaselines(displayListOrFrame);

  /** 按块容器路径归集正文可见字素簇。 */
  const containerBuckets = new Map();
  const rubyBoxes = [];
  const overhangSpans = [];
  const hangingBoxes = [];
  const blockRects = [];

  function ensureBucket(containerPath, containerRect) {
    if (!containerBuckets.has(containerPath)) {
      containerBuckets.set(containerPath, {
        path: containerPath,
        rect: containerRect,
        clusters: [],
      });
    }
    return containerBuckets.get(containerPath);
  }

  function collectRubyDetails(rubyNode) {
    const baseRect = isFiniteRect(rubyNode.rect) ? rubyNode.rect : null;
    const rtRects = [];
    const rtcRects = [];

    function scanRubyChildren(node) {
      for (const child of node.children ?? []) {
        const tag = String(child.tag ?? '').toLowerCase();
        if (tag === 'rt' && isFiniteRect(child.rect) && child.rect.width > 0) {
          rtRects.push(child.rect);
        } else if (tag === 'rtc' && isFiniteRect(child.rect) && child.rect.width > 0) {
          rtcRects.push(child.rect);
        }
        scanRubyChildren(child);
      }
    }
    scanRubyChildren(rubyNode);

    if (baseRect) {
      rubyBoxes.push({
        path: String(rubyNode.path ?? ''),
        baseRect,
        rtRects,
        rtcRects,
      });

      const baseLeft = baseRect.x;
      const baseRight = baseRect.x + baseRect.width;
      for (const [annTag, list] of [['rt', rtRects], ['rtc', rtcRects]]) {
        for (const annRect of list) {
          const annLeft = annRect.x;
          const annRight = annRect.x + annRect.width;
          if (annLeft < baseLeft - 0.5) {
            const overhangPx = baseLeft - annLeft;
            overhangSpans.push({
              side: 'start',
              rect: { x: annLeft, y: annRect.y, width: overhangPx, height: annRect.height },
              overhangPx,
              rubyRect: baseRect,
              annotationRect: annRect,
              annotationTag: annTag,
            });
          }
          if (annRight > baseRight + 0.5) {
            const overhangPx = annRight - baseRight;
            overhangSpans.push({
              side: 'end',
              rect: { x: baseRight, y: annRect.y, width: overhangPx, height: annRect.height },
              overhangPx,
              rubyRect: baseRect,
              annotationRect: annRect,
              annotationTag: annTag,
            });
          }
        }
      }
    }
  }

  function walk(node, containerPath, containerRect, inAnnotation, activeRuby) {
    if (!node || typeof node !== 'object') return;
    const tag = String(node.tag ?? '').toLowerCase();
    const path = String(node.path ?? '');
    const rect = isFiniteRect(node.rect) ? node.rect : containerRect;

    const nextInAnnotation = inAnnotation || ANNOTATION_TAGS.has(tag);
    let activePath = containerPath;
    let activeRect = containerRect;
    if (!nextInAnnotation && BLOCK_TAGS.has(tag) && rect && rect.width > 0) {
      activePath = path || tag;
      activeRect = rect;
      if (tag !== 'body' && tag !== 'html') {
        blockRects.push({ path: activePath, tag, rect });
      }
    }

    let nextRuby = activeRuby;
    if (tag === 'ruby' && !inAnnotation) {
      collectRubyDetails(node);
      if (isFiniteRect(node.rect)) {
        nextRuby = { path, rect: node.rect };
      }
    }

    if (!nextInAnnotation && Array.isArray(node.texts) && node.texts.length > 0 && activeRect) {
      const bucket = ensureBucket(activePath, activeRect);
      for (const run of node.texts) {
        for (const cluster of run?.clusters ?? []) {
          const text = String(cluster?.text ?? '');
          const rects = Array.isArray(cluster?.rects) ? cluster.rects : [];
          for (const r of rects) {
            if (!isFiniteRect(r) || r.width <= 0 || r.height <= 0) continue;
            const isSpace = text.trim().length === 0;
            bucket.clusters.push({ text, rect: r, isSpace, tag, ruby: nextRuby });
          }
        }
      }
    }

    for (const child of node.children ?? []) {
      walk(child, activePath, activeRect, nextInAnnotation, nextRuby);
    }
  }

  walk(dump.root, 'root', rootRect, false, null);

  const lines = [];
  const spacingGaps = [];
  const rhythmSteps = [];

  for (const bucket of containerBuckets.values()) {
    if (!bucket.clusters.length) continue;
    const sorted = [...bucket.clusters].sort((a, b) => a.rect.y - b.rect.y || a.rect.x - b.rect.x);

    // 按 y 坐标（容差 2px）将同一容器内字素簇聚类成视觉行。
    const rawLines = [];
    for (const item of sorted) {
      const last = rawLines[rawLines.length - 1];
      if (last && Math.abs(item.rect.y - last.anchorY) <= 2.0) {
        last.items.push(item);
      } else {
        rawLines.push({ anchorY: item.rect.y, items: [item] });
      }
    }

    const containerLeft = bucket.rect.x;
    const containerRight = bucket.rect.x + bucket.rect.width;
    const containerLines = [];

    for (const raw of rawLines) {
      raw.items.sort((a, b) => a.rect.x - b.rect.x);
      const topY = Math.min(...raw.items.map((it) => it.rect.y));
      const bottomY = Math.max(...raw.items.map((it) => it.rect.y + it.rect.height));

      // 优先匹配显示列表 / Frame 中落在该行纵向区间内、字号最大的正文基线。
      let baselineY = null;
      let bestFontSize = -1;
      for (const run of glyphRuns) {
        if (run.baselineY >= topY - 2.0 && run.baselineY <= bottomY + 2.0 && run.fontSize >= bestFontSize) {
          bestFontSize = run.fontSize;
          baselineY = run.baselineY;
        }
      }
      if (baselineY === null) {
        baselineY = topY + (bottomY - topY) * 0.8;
      }

      // 识别行首 / 行尾悬挂标点。
      const nonSpaceItems = raw.items.filter((it) => !it.isSpace);
      const hangingSet = new Set();
      if (nonSpaceItems.length > 0) {
        const first = nonSpaceItems[0];
        if (HANGING_OPEN_CHARS.has(first.text) && first.rect.x < containerLeft - 0.5) {
          hangingSet.add(first);
          hangingBoxes.push({
            char: first.text,
            side: 'start',
            rect: first.rect,
            containerRect: bucket.rect,
            overhangPx: containerLeft - first.rect.x,
            containerPath: bucket.path,
          });
        }
        const last = nonSpaceItems[nonSpaceItems.length - 1];
        const lastRight = last.rect.x + last.rect.width;
        if (
          last !== first &&
          HANGING_END_CHARS.has(last.text) &&
          lastRight > containerRight + 0.5
        ) {
          hangingSet.add(last);
          hangingBoxes.push({
            char: last.text,
            side: 'end',
            rect: last.rect,
            containerRect: bucket.rect,
            overhangPx: lastRight - containerRight,
            containerPath: bucket.path,
          });
        }
      }

      // `<ruby>` 柱内的基文均分留白（`space-around` / `center`）按整柱外框计边，
      // 既准确反映行内占用边缘，也不误判为字距拉伸。
      const slotLeft = (it) => (it.ruby ? Math.min(it.rect.x, it.ruby.rect.x) : it.rect.x);
      const slotRight = (it) => (it.ruby
        ? Math.max(it.rect.x + it.rect.width, it.ruby.rect.x + it.ruby.rect.width)
        : it.rect.x + it.rect.width);

      const bodyItems = nonSpaceItems.filter((it) => !hangingSet.has(it));
      const measureItems = bodyItems.length > 0 ? bodyItems : raw.items;
      const startX = Math.min(...measureItems.map(slotLeft));
      const endX = Math.max(...measureItems.map(slotRight));
      const inkStartX = Math.min(...raw.items.map(slotLeft));
      const inkEndX = Math.max(...raw.items.map(slotRight));
      const contentWidth = Math.max(0, endX - startX);
      const availableWidth = Math.max(0, bucket.rect.width);
      const fillRatio = availableWidth > 0 ? Math.min(1, contentWidth / availableWidth) : 0;

      const lineIndex = lines.length;
      const lineObj = {
        index: lineIndex,
        containerPath: bucket.path,
        topY,
        bottomY,
        baselineY,
        startX,
        endX,
        inkStartX,
        inkEndX,
        contentWidth,
        availableWidth,
        fillRatio,
        clusterCount: raw.items.length,
      };
      lines.push(lineObj);
      containerLines.push(lineObj);

      // 估算本行 1em 参考尺寸，用于字距拉伸热力分级。
      const charSizes = nonSpaceItems.map((it) => Math.max(it.rect.width, it.rect.height * 0.8));
      const emSize = charSizes.length > 0 ? median(charSizes) : 16;
      const nominalSpace = Math.max(2, emSize * 0.3);

      // 1) 词间空格簇宽度（两端对齐拉伸空格或河流效应）。
      for (let i = 0; i < raw.items.length; i++) {
        const cur = raw.items[i];
        if (!cur.isSpace) continue;
        const hasLeft = i > 0;
        const hasRight = i + 1 < raw.items.length;
        if (!hasLeft || !hasRight) continue;
        const { level, stretchRatio } = classifyStretchLevel('space', cur.rect.width, emSize, nominalSpace);
        spacingGaps.push({
          lineIndex,
          kind: 'space',
          x: cur.rect.x,
          y: cur.rect.y,
          width: cur.rect.width,
          height: cur.rect.height,
          gapPx: cur.rect.width,
          stretchRatio,
          level,
        });
      }

      // 2) 相邻字素簇之间的显式空隙（如 CJK 字距拉伸或词间视觉空白）。
      for (let i = 0; i + 1 < raw.items.length; i++) {
        const left = raw.items[i];
        const right = raw.items[i + 1];
        if (left.isSpace || right.isSpace) continue;
        if (left.ruby && right.ruby && left.ruby.path === right.ruby.path) continue;
        const leftEdge = slotRight(left);
        const rightEdge = slotLeft(right);
        const gap = rightEdge - leftEdge;
        if (gap <= 0.25) continue;
        const { level, stretchRatio } = classifyStretchLevel('inter-cluster', gap, emSize, nominalSpace);
        spacingGaps.push({
          lineIndex,
          kind: 'inter-cluster',
          x: leftEdge,
          y: Math.min(left.rect.y, right.rect.y),
          width: gap,
          height: Math.max(left.rect.height, right.rect.height),
          gapPx: gap,
          stretchRatio,
          level,
        });
      }
    }

    if (containerLines.length >= 2) {
      for (let i = 0; i + 1 < containerLines.length; i++) {
        rhythmSteps.push(containerLines[i + 1].baselineY - containerLines[i].baselineY);
      }
    }
  }

  lines.sort((a, b) => a.baselineY - b.baselineY || a.startX - b.startX);
  const baselineYs = lines.map((l) => l.baselineY);
  const topYs = lines.map((l) => l.topY);

  // 若每个块容器仅含单行（例如逐行独立 `<p>`），退回全局基线序列计算相邻行步长。
  let lineSteps = rhythmSteps;
  if (lineSteps.length === 0) {
    const uniqueBaselines = dedupSorted(baselineYs, 1e-3);
    lineSteps = [];
    for (let i = 0; i + 1 < uniqueBaselines.length; i++) {
      lineSteps.push(uniqueBaselines[i + 1] - uniqueBaselines[i]);
    }
  }

  const meanLineStep = lineSteps.length > 0
    ? lineSteps.reduce((acc, s) => acc + s, 0) / lineSteps.length
    : 0;
  const rawVariance = lineSteps.length > 1
    ? lineSteps.reduce((acc, s) => acc + (s - meanLineStep) ** 2, 0) / lineSteps.length
    : 0;
  const lineStepVariance = cleanZero(rawVariance);
  const lineStepStdDev = cleanZero(Math.sqrt(lineStepVariance));

  // 非末行平均行填充率（单行段落时退回全体行）。
  const nonLastLines = lines.length > 1 ? lines.slice(0, -1) : lines;
  const avgFillRatio = nonLastLines.length > 0
    ? nonLastLines.reduce((acc, l) => acc + l.fillRatio, 0) / nonLastLines.length
    : 0;

  const spacingCounts = { normal: 0, loose: 0, overstretched: 0 };
  let maxStretchPx = 0;
  let maxStretchRatio = 0;
  for (const gap of spacingGaps) {
    spacingCounts[gap.level] += 1;
    if (gap.gapPx > maxStretchPx) maxStretchPx = gap.gapPx;
    if (gap.stretchRatio > maxStretchRatio) maxStretchRatio = gap.stretchRatio;
  }

  return {
    meta,
    blockRects,
    lines,
    baselineYs,
    topYs,
    lineSteps,
    lineStepVariance,
    lineStepStdDev,
    spacingGaps,
    rubyBoxes,
    overhangSpans,
    hangingBoxes,
    metrics: {
      lineCount: lines.length,
      meanLineStep: cleanZero(meanLineStep),
      lineStepVariance,
      lineStepStdDev,
      avgFillRatio: cleanZero(avgFillRatio),
      maxStretchPx: cleanZero(maxStretchPx),
      maxStretchRatio: cleanZero(maxStretchRatio),
      spacingCounts,
      rubyCount: rubyBoxes.length,
      overhangCount: overhangSpans.length,
      hangingCount: hangingBoxes.length,
    },
  };
}

function resolveSideAnalysis(side) {
  if (!side || typeof side !== 'object') {
    throw new Error('对比用例缺少 baseline 或 publication 数据');
  }
  if (side.analysis) return side.analysis;
  if (side.dump) return analyzeLayoutDump(side.dump, side.frame ?? null);
  throw new Error('对比侧必须提供 analysis 或 dump');
}

function resolveImageSrc(side) {
  if (side.pngDataUrl) return side.pngDataUrl;
  if (side.pngBase64) return `data:image/png;base64,${side.pngBase64}`;
  if (side.pngPath) return side.pngPath;
  return null;
}

function fmtNum(n, digits = 2) {
  return Number.isFinite(n) ? n.toFixed(digits) : '—';
}

function fmtPct(ratio) {
  return Number.isFinite(ratio) ? `${(ratio * 100).toFixed(1)}%` : '—';
}

function deltaBadge(baseVal, pubVal, lowerIsBetter) {
  const diff = pubVal - baseVal;
  if (Math.abs(diff) < 1e-6) {
    return '<span class="badge neutral">持平</span>';
  }
  const improved = lowerIsBetter ? diff < 0 : diff > 0;
  const sign = diff > 0 ? '+' : '';
  const cls = improved ? 'good' : 'warn';
  const label = improved ? '优于基线' : '需关注';
  return `<span class="badge ${cls}">${label} (${sign}${fmtNum(diff, 2)})</span>`;
}

function renderOverlaySvg(analysis, hasBackdropPng) {
  const vw = Math.max(1, analysis.meta?.viewport?.width ?? 480);
  const vh = Math.max(1, analysis.meta?.viewport?.height ?? 640);

  // 无 PNG 截图时绘制轻量结构底图，保证纯 JSON 诊断模式也有直观画面。
  const backdropParts = [];
  if (!hasBackdropPng) {
    for (const blk of analysis.blockRects ?? []) {
      const r = blk.rect;
      backdropParts.push(
        `<rect x="${fmtNum(r.x)}" y="${fmtNum(r.y)}" width="${fmtNum(r.width)}" height="${fmtNum(r.height)}" class="wire-block" />`,
      );
    }
    for (const line of analysis.lines ?? []) {
      backdropParts.push(
        `<rect x="${fmtNum(line.startX)}" y="${fmtNum(line.topY)}" width="${fmtNum(line.contentWidth)}" height="${fmtNum(Math.max(1, line.bottomY - line.topY))}" class="wire-line" />`,
      );
    }
  }

  // 图层 1：行网格基线辅助线 + 相邻步长标注。
  const gridParts = [];
  for (let i = 0; i < (analysis.lines?.length ?? 0); i++) {
    const line = analysis.lines[i];
    const y = fmtNum(line.baselineY);
    gridParts.push(
      `<line x1="0" y1="${y}" x2="${fmtNum(vw)}" y2="${y}" class="grid-baseline" />`,
    );
    if (i > 0) {
      const step = line.baselineY - analysis.lines[i - 1].baselineY;
      const midY = fmtNum((line.baselineY + analysis.lines[i - 1].baselineY) * 0.5);
      gridParts.push(
        `<text x="${fmtNum(Math.max(4, vw - 58))}" y="${midY}" class="grid-step-label">Δ${fmtNum(step, 1)}px</text>`,
      );
    }
  }

  // 图层 2：字距拉伸热力色块（normal / loose / overstretched）。
  const heatParts = [];
  for (const gap of analysis.spacingGaps ?? []) {
    const cls = `heat-${gap.level}`;
    const title = escapeHtml(
      `行 ${gap.lineIndex + 1} · ${gap.kind === 'space' ? '词间空白' : '字间空隙'} ${fmtNum(gap.gapPx, 1)}px (${fmtNum(gap.stretchRatio, 2)}x, ${gap.level})`,
    );
    heatParts.push(
      `<rect x="${fmtNum(gap.x)}" y="${fmtNum(gap.y)}" width="${fmtNum(Math.max(1, gap.width))}" height="${fmtNum(Math.max(2, gap.height))}" class="heat-cell ${cls}"><title>${title}</title></rect>`,
    );
  }

  // 图层 3：Ruby 基文/注音盒、探出区间与悬挂标点边界框。
  const annParts = [];
  for (const ruby of analysis.rubyBoxes ?? []) {
    const br = ruby.baseRect;
    annParts.push(
      `<rect x="${fmtNum(br.x)}" y="${fmtNum(br.y)}" width="${fmtNum(br.width)}" height="${fmtNum(br.height)}" class="ruby-base-box" />`,
    );
    for (const rt of [...(ruby.rtRects ?? []), ...(ruby.rtcRects ?? [])]) {
      annParts.push(
        `<rect x="${fmtNum(rt.x)}" y="${fmtNum(rt.y)}" width="${fmtNum(rt.width)}" height="${fmtNum(rt.height)}" class="ruby-rt-box" />`,
      );
    }
  }
  for (const span of analysis.overhangSpans ?? []) {
    const r = span.rect;
    const title = escapeHtml(`Ruby ${span.annotationTag} ${span.side} 探出 ${fmtNum(span.overhangPx, 2)}px`);
    annParts.push(
      `<rect x="${fmtNum(r.x)}" y="${fmtNum(r.y)}" width="${fmtNum(r.width)}" height="${fmtNum(r.height)}" class="overhang-box"><title>${title}</title></rect>`,
    );
  }
  for (const hang of analysis.hangingBoxes ?? []) {
    const r = hang.rect;
    const title = escapeHtml(`悬挂标点「${hang.char}」(${hang.side}) 探出 ${fmtNum(hang.overhangPx, 2)}px`);
    annParts.push(
      `<rect x="${fmtNum(r.x)}" y="${fmtNum(r.y)}" width="${fmtNum(r.width)}" height="${fmtNum(r.height)}" class="hanging-box"><title>${title}</title></rect>`,
    );
  }

  return `<svg class="overlay-svg" viewBox="0 0 ${fmtNum(vw, 0)} ${fmtNum(vh, 0)}" preserveAspectRatio="xMinYMin meet" role="img" aria-label="排版诊断叠加层">
    ${backdropParts.length ? `<g class="layer-backdrop">${backdropParts.join('')}</g>` : ''}
    <g class="layer-grid" data-layer="grid">${gridParts.join('')}</g>
    <g class="layer-heatmap" data-layer="heatmap">${heatParts.join('')}</g>
    <g class="layer-annotations" data-layer="annotations">${annParts.join('')}</g>
  </svg>`;
}

function renderPanel(side, analysis, defaultLabel) {
  const label = escapeHtml(side.label ?? defaultLabel);
  const engine = escapeHtml(analysis.meta?.engine ?? 'unknown');
  const imgSrc = resolveImageSrc(side);
  const vw = Math.max(1, analysis.meta?.viewport?.width ?? 480);
  const vh = Math.max(1, analysis.meta?.viewport?.height ?? 640);
  const imgHtml = imgSrc
    ? `<img class="stage-img" src="${escapeHtml(imgSrc)}" width="${fmtNum(vw, 0)}" height="${fmtNum(vh, 0)}" alt="${label}" />`
    : '';
  return `<div class="panel">
    <div class="panel-head">
      <strong>${label}</strong>
      <span class="meta-tag">${engine}</span>
    </div>
    <div class="stage" style="aspect-ratio: ${fmtNum(vw, 0)} / ${fmtNum(vh, 0)};">
      ${imgHtml}
      ${renderOverlaySvg(analysis, Boolean(imgSrc))}
    </div>
  </div>`;
}

/**
 * 将多组「归档基线 vs `fushi-layout` 出版级模式」对比用例渲染为单文件自包含交互式 HTML 报告。
 */
export function renderWorkbenchHtml({ title = 'fushi-layout 排版美学并排对比台', cases = [] } = {}) {
  if (!Array.isArray(cases)) {
    throw new Error('renderWorkbenchHtml: cases 必须是数组');
  }
  const safeTitle = escapeHtml(title);

  const sections = cases.map((item, idx) => {
    const caseName = escapeHtml(item?.name ?? item?.id ?? `用例 ${idx + 1}`);
    const description = item?.description
      ? `<p class="case-desc">${escapeHtml(item.description)}</p>`
      : '';
    const baseAnalysis = resolveSideAnalysis(item.baseline);
    const pubAnalysis = resolveSideAnalysis(item.publication);
    const bm = baseAnalysis.metrics;
    const pm = pubAnalysis.metrics;

    return `<section class="case-card" data-case-index="${idx}">
      <header class="case-header">
        <h2>${caseName}</h2>
        ${description}
      </header>
      <table class="metrics-table" aria-label="V2 排版量化指标对比表">
        <thead>
          <tr>
            <th>V2 量化指标</th>
            <th>归档基线</th>
            <th>fushi-layout 出版级</th>
            <th>对比判定</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td>行距均匀度标准差（lineStepStdDev，越低越稳）</td>
            <td>${fmtNum(bm.lineStepStdDev, 3)} px</td>
            <td>${fmtNum(pm.lineStepStdDev, 3)} px</td>
            <td>${deltaBadge(bm.lineStepStdDev, pm.lineStepStdDev, true)}</td>
          </tr>
          <tr>
            <td>非末行平均行填充率（avgFillRatio，越高越饱满）</td>
            <td>${fmtPct(bm.avgFillRatio)}</td>
            <td>${fmtPct(pm.avgFillRatio)}</td>
            <td>${deltaBadge(bm.avgFillRatio * 100, pm.avgFillRatio * 100, false)}</td>
          </tr>
          <tr>
            <td>最大字距拉伸（maxStretchPx / 拉伸倍率）</td>
            <td>${fmtNum(bm.maxStretchPx, 2)} px (${fmtNum(bm.maxStretchRatio, 2)}x · 过松 ${bm.spacingCounts.overstretched} / 偏松 ${bm.spacingCounts.loose})</td>
            <td>${fmtNum(pm.maxStretchPx, 2)} px (${fmtNum(pm.maxStretchRatio, 2)}x · 过松 ${pm.spacingCounts.overstretched} / 偏松 ${pm.spacingCounts.loose})</td>
            <td>${deltaBadge(bm.maxStretchPx, pm.maxStretchPx, true)}</td>
          </tr>
          <tr>
            <td>Ruby 探出区间 / 悬挂标点（overhang / hanging）</td>
            <td>${bm.overhangCount} 处探出 / ${bm.hangingCount} 处悬挂</td>
            <td>${pm.overhangCount} 处探出 / ${pm.hangingCount} 处悬挂</td>
            <td><span class="badge neutral">行数 ${bm.lineCount} → ${pm.lineCount}</span></td>
          </tr>
        </tbody>
      </table>
      <div class="compare-grid">
        ${renderPanel(item.baseline, baseAnalysis, '归档 WebView / 贪心基线')}
        ${renderPanel(item.publication, pubAnalysis, 'fushi-layout 出版级模式')}
      </div>
    </section>`;
  });

  return `<!doctype html>
<html lang="zh-Hans">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>${safeTitle}</title>
<style>
  :root {
    --bg: #f6f7f9;
    --card: #ffffff;
    --ink: #17202a;
    --muted: #5b6673;
    --border: #dde2e8;
    --accent: #1d5fd0;
  }
  * { box-sizing: border-box; }
  body {
    margin: 0;
    padding: 24px;
    background: var(--bg);
    color: var(--ink);
    font-family: system-ui, -apple-system, "Segoe UI", sans-serif;
    line-height: 1.5;
  }
  .topbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 16px 20px;
    margin-bottom: 20px;
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 10px;
  }
  .topbar h1 { margin: 0; font-size: 20px; }
  .controls { display: flex; flex-wrap: wrap; gap: 16px; align-items: center; font-size: 14px; }
  .controls label { display: inline-flex; align-items: center; gap: 6px; cursor: pointer; user-select: none; }
  .legend { display: flex; flex-wrap: wrap; gap: 12px; font-size: 12px; color: var(--muted); margin-top: 8px; }
  .swatch { display: inline-block; width: 10px; height: 10px; border-radius: 2px; vertical-align: middle; margin-right: 4px; }
  .case-card {
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 20px;
    margin-bottom: 24px;
  }
  .case-header h2 { margin: 0 0 6px; font-size: 17px; }
  .case-desc { margin: 0 0 12px; color: var(--muted); font-size: 13px; }
  .metrics-table {
    width: 100%;
    border-collapse: collapse;
    font-size: 13px;
    margin-bottom: 16px;
  }
  .metrics-table th, .metrics-table td {
    text-align: left;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
  }
  .metrics-table th { background: #f1f4f8; font-weight: 600; }
  .badge {
    display: inline-block;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 600;
  }
  .badge.good { background: #e3f6ea; color: #116b36; }
  .badge.warn { background: #fdecea; color: #9c221b; }
  .badge.neutral { background: #edf1f6; color: #465463; }
  .compare-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(320px, 1fr));
    gap: 16px;
  }
  .panel {
    border: 1px solid var(--border);
    border-radius: 8px;
    overflow: hidden;
    background: #fcfcfd;
  }
  .panel-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 8px 12px;
    background: #f1f4f8;
    border-bottom: 1px solid var(--border);
    font-size: 13px;
  }
  .meta-tag { font-family: ui-monospace, Consolas, monospace; font-size: 12px; color: var(--muted); }
  .stage {
    position: relative;
    width: 100%;
    background: #ffffff;
  }
  .stage-img, .overlay-svg {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    display: block;
  }
  .stage-img { object-fit: contain; object-position: top left; }
  .wire-block { fill: #f9fafb; stroke: #d6dde6; stroke-width: 1; }
  .wire-line { fill: rgba(29, 95, 208, 0.08); stroke: rgba(29, 95, 208, 0.25); stroke-width: 0.75; }
  .grid-baseline { stroke: rgba(29, 95, 208, 0.55); stroke-width: 1; stroke-dasharray: 4 3; }
  .grid-step-label { fill: #1d5fd0; font-size: 9px; font-family: ui-monospace, Consolas, monospace; }
  .heat-normal { fill: rgba(34, 165, 89, 0.24); }
  .heat-loose { fill: rgba(235, 152, 0, 0.42); }
  .heat-overstretched { fill: rgba(217, 45, 32, 0.52); }
  .ruby-base-box { fill: none; stroke: rgba(124, 58, 237, 0.75); stroke-width: 1; }
  .ruby-rt-box { fill: rgba(124, 58, 237, 0.14); stroke: rgba(124, 58, 237, 0.85); stroke-width: 0.8; }
  .overhang-box { fill: rgba(192, 38, 211, 0.35); stroke: #a21caf; stroke-width: 1.2; }
  .hanging-box { fill: rgba(8, 145, 178, 0.28); stroke: #0e7490; stroke-width: 1.2; stroke-dasharray: 2 2; }
  body.hide-grid [data-layer="grid"] { display: none; }
  body.hide-heatmap [data-layer="heatmap"] { display: none; }
  body.hide-annotations [data-layer="annotations"] { display: none; }
</style>
</head>
<body>
  <div class="topbar">
    <div>
      <h1>${safeTitle}</h1>
      <div class="legend">
        <span><i class="swatch" style="background:#1d5fd0"></i>行网格基线</span>
        <span><i class="swatch" style="background:#22a559"></i>正常字距</span>
        <span><i class="swatch" style="background:#eb9800"></i>偏松字距 (loose)</span>
        <span><i class="swatch" style="background:#d92d20"></i>过松字距 (overstretched)</span>
        <span><i class="swatch" style="background:#a21caf"></i>Ruby 探出区间</span>
        <span><i class="swatch" style="background:#0e7490"></i>悬挂标点框</span>
      </div>
    </div>
    <div class="controls" role="group" aria-label="可视化图层开关">
      <label><input type="checkbox" checked data-toggle="grid" /> 行网格基线辅助线</label>
      <label><input type="checkbox" checked data-toggle="heatmap" /> 字距拉伸热力图</label>
      <label><input type="checkbox" checked data-toggle="annotations" /> Ruby 探出与悬挂标点边界框</label>
    </div>
  </div>
  <main>
    ${sections.join('\n')}
  </main>
  <script>
    (function () {
      const inputs = document.querySelectorAll('input[data-toggle]');
      for (const input of inputs) {
        input.addEventListener('change', () => {
          const layer = input.getAttribute('data-toggle');
          document.body.classList.toggle('hide-' + layer, !input.checked);
        });
      }
    })();
  </script>
</body>
</html>
`;
}

const USAGE = `用法：
  模式 A（离线对比已导出的 fl-tree/2 JSON 与可选 PNG / Frame）：
    node tools/typography_workbench.mjs --baseline-json <a.json> --publication-json <b.json> \\
      [--baseline-frame <a.frame.json>] [--publication-frame <b.frame.json>] \\
      [--baseline-png <a.png>] [--publication-png <b.png>] \\
      [--title <报告标题>] [--case-name <用例名>] --out <report.html>

  模式 B（直接调用 fl-engine 双模式渲染并生成报告）：
    node tools/typography_workbench.mjs --run-fl-engine <fl-engine可执行文件> --case <用例.html> \\
      [--viewport 480x640] [--dpr 2] [--font-size 16] [--lang <bcp47>] \\
      [--title <报告标题>] [--case-name <用例名>] --out <report.html>`;

/** 解析命令行参数，返回结构化选项对象。 */
export function parseCliArgs(argv) {
  const opts = {
    baselineJson: null,
    publicationJson: null,
    baselineFrame: null,
    publicationFrame: null,
    baselinePng: null,
    publicationPng: null,
    runFlEngine: null,
    caseFile: null,
    out: null,
    title: 'fushi-layout 多语种出版级排版并排对比台',
    caseName: null,
    viewport: '480x640',
    dpr: '2',
    fontSize: '16',
    lang: null,
  };

  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`${flag} 缺少参数`);
      i += 1;
      return argv[i];
    };
    switch (flag) {
      case '--baseline-json': opts.baselineJson = next(); break;
      case '--publication-json': opts.publicationJson = next(); break;
      case '--baseline-frame': opts.baselineFrame = next(); break;
      case '--publication-frame': opts.publicationFrame = next(); break;
      case '--baseline-png': opts.baselinePng = next(); break;
      case '--publication-png': opts.publicationPng = next(); break;
      case '--run-fl-engine': opts.runFlEngine = next(); break;
      case '--case': opts.caseFile = next(); break;
      case '--out': opts.out = next(); break;
      case '--title': opts.title = next(); break;
      case '--case-name': opts.caseName = next(); break;
      case '--viewport': opts.viewport = next(); break;
      case '--dpr': opts.dpr = next(); break;
      case '--font-size': opts.fontSize = next(); break;
      case '--lang': opts.lang = next(); break;
      case '-h':
      case '--help':
        throw new Error(USAGE);
      default:
        throw new Error(`未知参数：${flag}\n${USAGE}`);
    }
  }

  if (!opts.out) {
    throw new Error(`缺少必需参数 --out\n${USAGE}`);
  }
  const hasOffline = Boolean(opts.baselineJson || opts.publicationJson);
  const hasRunner = Boolean(opts.runFlEngine || opts.caseFile);
  if (hasOffline && hasRunner) {
    throw new Error('不能同时混用 --baseline-json/--publication-json 与 --run-fl-engine/--case');
  }
  if (hasRunner) {
    if (!opts.runFlEngine || !opts.caseFile) {
      throw new Error('--run-fl-engine 与 --case 必须成对提供');
    }
  } else if (!opts.baselineJson || !opts.publicationJson) {
    throw new Error(`必须提供 --baseline-json 与 --publication-json，或 --run-fl-engine 与 --case\n${USAGE}`);
  }
  return opts;
}

function readOptionalJson(filePath) {
  return filePath ? JSON.parse(readFileSync(filePath, 'utf8')) : null;
}

function readOptionalPngBase64(filePath) {
  return filePath ? readFileSync(filePath).toString('base64') : null;
}

/** 执行 CLI 工作流并写出单文件自包含 HTML 报告。 */
export function runCli(argv) {
  const opts = parseCliArgs(argv);
  let caseItem;

  if (opts.runFlEngine) {
    const workDir = mkdtempSync(join(tmpdir(), 'fl-workbench-'));
    try {
      const baseJson = join(workDir, 'baseline.json');
      const baseFrame = join(workDir, 'baseline.frame.json');
      const basePng = join(workDir, 'baseline.png');
      const pubJson = join(workDir, 'publication.json');
      const pubFrame = join(workDir, 'publication.frame.json');
      const pubPng = join(workDir, 'publication.png');

      const commonArgs = [
        resolve(opts.caseFile),
        '--viewport', opts.viewport,
        '--dpr', opts.dpr,
        '--font-size', opts.fontSize,
      ];
      if (opts.lang) {
        commonArgs.push('--lang', opts.lang);
      }

      execFileSync(opts.runFlEngine, [
        ...commonArgs,
        '--glyph-metrics', 'freetype',
        '--out', baseJson,
        '--frame-out', baseFrame,
        '--png-out', basePng,
      ], { stdio: 'inherit' });

      execFileSync(opts.runFlEngine, [
        ...commonArgs,
        '--glyph-metrics', 'exact',
        '--out', pubJson,
        '--frame-out', pubFrame,
        '--png-out', pubPng,
      ], { stdio: 'inherit' });

      caseItem = {
        name: opts.caseName ?? basename(opts.caseFile),
        baseline: {
          label: '归档基线（FreeType）',
          dump: readOptionalJson(baseJson),
          frame: readOptionalJson(baseFrame),
          pngBase64: readOptionalPngBase64(basePng),
        },
        publication: {
          label: 'fushi-layout 出版级（Exact）',
          dump: readOptionalJson(pubJson),
          frame: readOptionalJson(pubFrame),
          pngBase64: readOptionalPngBase64(pubPng),
        },
      };
    } finally {
      rmSync(workDir, { recursive: true, force: true });
    }
  } else {
    caseItem = {
      name: opts.caseName ?? basename(opts.publicationJson),
      baseline: {
        label: '归档基线',
        dump: readOptionalJson(opts.baselineJson),
        frame: readOptionalJson(opts.baselineFrame),
        pngBase64: readOptionalPngBase64(opts.baselinePng),
      },
      publication: {
        label: 'fushi-layout 出版级',
        dump: readOptionalJson(opts.publicationJson),
        frame: readOptionalJson(opts.publicationFrame),
        pngBase64: readOptionalPngBase64(opts.publicationPng),
      },
    };
  }

  const html = renderWorkbenchHtml({ title: opts.title, cases: [caseItem] });
  const outPath = resolve(opts.out);
  mkdirSync(dirname(outPath), { recursive: true });
  writeFileSync(outPath, html, 'utf8');
  return outPath;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    runCli(process.argv.slice(2));
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exitCode = 2;
  }
}
