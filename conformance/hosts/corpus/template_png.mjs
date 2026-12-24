// 两端应交付非交错 RGB8 或 RGBA8 的整帧。逐块查长度、CRC 和滤波，
// 验证实际有可见像素变化。这里不指定浏览器的字形轮廓、颜色或舍入误差。
import { crc32, inflateSync } from 'node:zlib';

function valid(ok) {
  if (!ok) throw new Error('PNG 结构、尺寸或成帧内容无效');
}

function inflateImage(bytes, width, height) {
  valid(bytes.length <= 12 * 1024 * 1024 && bytes.length >= 67 &&
    bytes.readBigUInt64BE(0) === 0x89504e470d0a1a0an && bytes.readUInt32BE(8) === 13 &&
    bytes.toString('ascii', 12, 16) === 'IHDR' && bytes.readUInt32BE(16) === width &&
    bytes.readUInt32BE(20) === height && bytes[24] === 8 && [2, 6].includes(bytes[25]) &&
    bytes[26] === 0 && bytes[27] === 0 && bytes[28] === 0);
  const channels = bytes[25] === 2 ? 3 : 4;
  const parts = [];
  let ended = false;
  for (let pos = 8; pos < bytes.length;) {
    const count = bytes.readUInt32BE(pos);
    const type = bytes.toString('latin1', pos + 4, pos + 8);
    const end = pos + 8 + count;
    valid(end + 4 <= bytes.length && crc32(bytes.subarray(pos + 4, end)) === bytes.readUInt32BE(end));
    if (type === 'IDAT') parts.push(bytes.subarray(pos + 8, end));
    else if (type === 'IEND') {
      valid(!count && end + 4 === bytes.length);
      ended = true;
    } else if (type === 'IHDR') valid(pos === 8);
    else valid(type === 'PLTE' || /^[a-z][A-Za-z]{3}$/.test(type));
    pos = end + 4;
  }
  valid(ended && parts.length);
  const size = (width * channels + 1) * height;
  const pixels = inflateSync(Buffer.concat(parts), { maxOutputLength:size });
  valid(pixels.length === size);
  return { channels, pixels };
}

function prior(filter, left, up, diagonal) {
  if (filter === 0) return 0;
  if (filter === 1) return left;
  if (filter === 2) return up;
  if (filter === 3) return (left + up) >>> 1;
  const da = Math.abs(up - diagonal);
  const db = Math.abs(left - diagonal);
  const dc = Math.abs(left + up - 2 * diagonal);
  if (da <= db && da <= dc) return left;
  return db <= dc ? up : diagonal;
}

function reverseFilter(pixels, row, stride, channels) {
  const filter = pixels[row];
  valid(filter <= 4);
  for (let i = row + 1; i < row + stride; i++) {
    const hasLeft = i > row + channels;
    const left = hasLeft ? pixels[i - channels] : 0;
    const up = row ? pixels[i - stride] : 0;
    const diagonal = row && hasLeft ? pixels[i - stride - channels] : 0;
    pixels[i] += prior(filter, left, up, diagonal);
  }
}

function inspectRow(pixels, row, stride, channels, sample) {
  for (let i = row + 1; i < row + stride; i += channels) {
    const alpha = channels === 4 ? pixels[i+3] : 255;
    const color = alpha ? pixels.readUIntBE(i, channels) : 0;
    if (alpha) sample.drawn++;
    sample.first ??= color;
    if (color !== sample.first) sample.changes++;
  }
}

export function verifyPng(encoded, view) {
  const bytes = Buffer.from(encoded, 'base64');
  valid(bytes.toString('base64') === encoded);
  const width = view.width * view.dpr;
  const height = view.height * view.dpr;
  const { pixels, channels } = inflateImage(bytes, width, height);
  const stride = width * channels + 1;
  const sample = { drawn:0, changes:0 };
  for (let row = 0; row < pixels.length; row += stride) {
    reverseFilter(pixels, row, stride, channels);
    inspectRow(pixels, row, stride, channels, sample);
  }
  valid(sample.drawn > 0 && sample.changes > 0);
}
