// 引擎字形度量后端（`fl-engine --glyph-metrics`）的选择。
// 后端表示「对齐哪个平台的 Chromium 生成的参考答案」，与引擎的编译平台无关（见 src/glyph_metrics.rs）。
// 调用引擎的对照工具都经这里选后端，并显式传给引擎，不依赖引擎默认值。

/** 引擎接受的后端名（`exact` 为引擎默认规范后端；`directwrite` / `freetype` 为归档浏览器参考后端）。 */
export const GLYPH_METRICS_BACKENDS = Object.freeze(['exact', 'directwrite', 'freetype']);

/**
 * 参考端 Chromium 所在平台对应的后端。Linux / Android 经 Skia 的 FreeType 后端取前进宽度，
 * Windows 经 DirectWrite。macOS 的 CoreText 没有建模，沿用 DirectWrite 的单精度线性缩放作近似。
 * @param {string} platform Node 的 `process.platform` 取值
 * @returns {'directwrite' | 'freetype'}
 */
export function backendForPlatform(platform) {
  if (platform === 'linux' || platform === 'android') return 'freetype';
  if (platform === 'win32' || platform === 'darwin') return 'directwrite';
  throw new Error(`无法确定参考端平台 ${platform} 的字形度量后端，请显式指定 --glyph-metrics`);
}

/**
 * @param {string} name
 * @param {string} source 报错时说明取值来源
 * @returns {'exact' | 'directwrite' | 'freetype'}
 */
function validate(name, source) {
  if (!GLYPH_METRICS_BACKENDS.includes(name)) {
    throw new Error(`${source} 只接受 ${GLYPH_METRICS_BACKENDS.join(' / ')}：${name}`);
  }
  return /** @type {'exact' | 'directwrite' | 'freetype'} */ (name);
}

/**
 * 依次取显式参数、环境变量 `FL_GLYPH_METRICS`、参考端平台。参考端平台未知（例如复用别处生成的参考答案）
 * 且前两者都没给时报错，避免按运行平台静默选错后端。
 * @param {{ explicit?: string | null, env?: string | undefined, referencePlatform?: string | null }} opt
 * @returns {'directwrite' | 'freetype'}
 */
export function resolveGlyphMetrics({ explicit = null, env = undefined, referencePlatform = null }) {
  if (explicit != null) return validate(explicit, '--glyph-metrics');
  if (env != null && env !== '') return validate(env, 'FL_GLYPH_METRICS');
  if (referencePlatform != null) return backendForPlatform(referencePlatform);
  throw new Error('参考答案不是本轮在本机生成的，无法推断参考端平台：请用 --glyph-metrics directwrite|freetype 指明（Linux 参考为 freetype，Windows 参考为 directwrite）');
}
