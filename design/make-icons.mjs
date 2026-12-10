// Builds every .ico from app/crates/clipper-app/ui/img/logo.svg, the export of logo.afdesign.
// Run after changing the logo:  npm i --no-save @resvg/resvg-js && node design/make-icons.mjs
import { Resvg } from '@resvg/resvg-js';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const crates = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'app', 'crates');
const logo = fs.readFileSync(path.join(crates, 'clipper-app/ui/img/logo.svg'), 'utf8');

const AMBER = '#e8b04a', FILL = '#3a352b', GRIP = '#775924';
const paths = [...logo.matchAll(/<path[^>]*>/g)].map((m) => m[0]);
const play = paths.at(-1); // The play triangle is the topmost shape.
const grips = paths.filter((p) => p.includes(GRIP));
const rails = paths.filter((p) => p.startsWith('<path d="M16.913 12.122')); // Body and both bars.
if (paths.length !== 8 || grips.length !== 2 || rails.length !== 3) {
  throw new Error('logo.svg has a different structure now; update make-icons.mjs');
}

// The tray swaps the triangle for the state.
const marks = {
  idle: play,
  recording: '<circle cx="32" cy="32" r="10" fill="#ff4d6e"/>',
  // Snapped to whole pixels: thin bars smear otherwise.
  paused: (px) => {
    const w = Math.round(6 / px) * px, top = Math.floor(22 / px) * px;
    const bar = (x) => `<rect x="${x}" y="${top}" width="${w}" height="${64 - 2 * top}" rx="${Math.min(w / 2, px > 2 ? px * 0.75 : 3)}" fill="${AMBER}"/>`;
    const gap = 2 * Math.round(4 / px / 2 + 0.25) * px;
    return bar(32 - gap / 2 - w) + bar(32 + gap / 2);
  },
};

function svg(size, mark) {
  const px = 64 / size;
  const m = marks[mark];
  let out = logo.replace(play, typeof m === 'function' ? m(px) : m);
  if (size > 24) return out;
  // Too small for detail: no grips, and bars exactly one pixel thick on the pixel grid.
  for (const p of [...grips, ...rails]) out = out.replace(p, '');
  const top = Math.round(12 / px) * px;
  const rect = (y, h, fill) => `<rect x="8" y="${y}" width="48" height="${h}" fill="${fill}"/>`;
  const body = rect(top, 64 - 2 * top, FILL) + rect(top, px, AMBER) + rect(64 - top - px, px, AMBER);
  return out.replace(/(<svg[^>]*>)/, `$1${body}`);
}

function ico(file, sizes, mark) {
  const pngs = sizes.map((n) => new Resvg(svg(n, mark), { fitTo: { mode: 'width', value: n } }).render().asPng());
  const head = Buffer.alloc(6 + 16 * sizes.length);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(sizes.length, 4);
  let offset = head.length;
  sizes.forEach((n, i) => {
    const at = 6 + 16 * i;
    head[at] = head[at + 1] = n % 256; // 0 means 256.
    head.writeUInt16LE(1, at + 4);
    head.writeUInt16LE(32, at + 6);
    head.writeUInt32LE(pngs[i].length, at + 8);
    head.writeUInt32LE(offset, at + 12);
    offset += pngs[i].length;
  });
  const to = path.join(crates, file);
  fs.mkdirSync(path.dirname(to), { recursive: true });
  fs.writeFileSync(to, Buffer.concat([head, ...pngs]));
}

// 32 first: Tauri uses the first entry until the window's own icons are set.
ico('clipper-app/icons/icon.ico', [32, 16, 20, 24, 40, 48, 64, 128, 256], 'idle');
const tray = [16, 20, 24, 28, 32, 40, 48, 64];
ico('clipper-recorder/icons/recording.ico', tray, 'recording');
ico('clipper-recorder/icons/paused.ico', tray, 'paused');
