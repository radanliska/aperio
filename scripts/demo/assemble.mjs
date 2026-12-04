// Assembles the PNG frames written by capture.mjs into a looping GIF.
// Usage: node assemble.mjs <frames-dir> <out.gif> <node_modules-dir-with-gifenc-and-pngjs>
// One global palette for all frames; pixels unchanged from the previous frame are written as
// transparent, and identical consecutive frames are merged, which keeps the file small.
import { createRequire } from 'node:module';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

const [dir, outFile, modules] = process.argv.slice(2).map((p) => resolve(p));
const req = createRequire(resolve(modules, 'x.js'));
const { GIFEncoder, quantize, applyPalette } = req('gifenc');
const { PNG } = req('pngjs');

const times = JSON.parse(readFileSync(`${dir}/frames.json`, 'utf8'));
const load = (i) => PNG.sync.read(readFileSync(`${dir}/f${String(i).padStart(4, '0')}.png`));
const first = load(0);
const { width, height } = first;

// Palette from a sample of frames (every 5th), 255 colors; index 255 is the transparent slot.
const sampleIdx = times.map((_, i) => i).filter((i) => i % 5 === 0);
const px = width * height;
const sample = new Uint8Array(px * 4 * sampleIdx.length);
sampleIdx.forEach((fi, k) => sample.set(load(fi).data, k * px * 4));
const palette = quantize(sample, 255, { format: 'rgb565' });
while (palette.length < 256) palette.push([0, 0, 0]);

const gif = GIFEncoder();
let prev = null;
let pending = null; // { index, delay }
const flush = () => {
  if (!pending) return;
  gif.writeFrame(pending.index, width, height, {
    palette: pending.first ? palette : undefined,
    delay: pending.delay,
    transparent: !pending.first,
    transparentIndex: 255,
    repeat: 0,
    dispose: 1,
  });
};
let first_ = true;
for (let i = 0; i < times.length; i++) {
  const idx = applyPalette(load(i).data, palette, 'rgb565');
  const delay = Math.min(300, Math.max(20, (times[i + 1] ?? times[i] + 400) - times[i])); // gaps (paused recording) collapse
  if (prev && idx.every((v, k) => v === prev[k])) { pending.delay += delay; continue; }
  flush();
  const delta = prev ? idx.map((v, k) => (v === prev[k] ? 255 : v)) : idx;
  pending = { index: delta, delay, first: first_ };
  first_ = false;
  prev = idx;
}
flush();
gif.finish();
writeFileSync(outFile, gif.bytes());
const total = times.reduce((s, t, i) => s + Math.min(300, Math.max(20, (times[i + 1] ?? t + 400) - t)), 0);
console.log(`${outFile}: ${(gif.bytes().length / 1048576).toFixed(2)} MB, ${width}x${height}, ${(total / 1000).toFixed(1)} s`);
