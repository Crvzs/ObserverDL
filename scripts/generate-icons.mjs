#!/usr/bin/env node
// Deterministic ObserverDL brand mark generator (single source of truth).
//
// Usage:
//   node scripts/generate-icons.mjs
//
// Renders the Observer OS mark with 8x/16x supersampling (no jagged edges) and
// writes every icon artifact from the same geometry and palette:
//   - assets/logo/observerdl.svg (vector source rendered from these constants)
//   - crates/app/assets/observerdl.ico (PNG frames: 16,24,32,48,64,128,256)
//   - crates/app/assets/observerdl-256.png (runtime egui window/tray icon)
//   - extension/shared/icons/icon{16,32,48,128}.png + chromium/ + firefox/ copies
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

const DESIGN = 256;

// Observer OS palette (Audio-Music-Converter family).
const COLORS = {
  tile: "#111110",
  border: "#3A3831",
  sodium: "#E59A3C",
  bone: "#ECE8DE",
  rainbow: [
    "#B7FF3C", // lime
    "#FFE45C", // yellow
    "#E59A3C", // sodium
    "#D46A5E", // blood
    "#FF5BD1", // pink
    "#5B7CFF", // cobalt
    "#57E8E8", // cyan
    "#6F8F7C", // verdigris
  ],
};

// Geometry in the 256x256 design space.
const BORDER_WIDTH = 14;
const STRIP = { x: 22, y: 212, width: 212, height: 18 };
const RING = { cx: 128, cy: 102, radius: 63, stroke: 24 };
const ARROW_STROKE = 22;
const ARROW_SEGMENTS = [
  { ax: 128, ay: 70, bx: 128, by: 132 }, // shaft
  { ax: 94, ay: 104, bx: 128, by: 138 }, // left chevron
  { ax: 162, ay: 104, bx: 128, by: 138 }, // right chevron
];

const ICO_SIZES = [16, 24, 32, 48, 64, 128, 256];
const EXTENSION_SIZES = [16, 32, 48, 128];

function hexToRgb(hex) {
  const value = hex.replace("#", "");
  return [
    parseInt(value.slice(0, 2), 16),
    parseInt(value.slice(2, 4), 16),
    parseInt(value.slice(4, 6), 16),
  ];
}

const RGB = {
  tile: hexToRgb(COLORS.tile),
  border: hexToRgb(COLORS.border),
  sodium: hexToRgb(COLORS.sodium),
  bone: hexToRgb(COLORS.bone),
  rainbow: COLORS.rainbow.map(hexToRgb),
};

function inRoundedSegment(dx, dy, seg, halfWidth) {
  const vx = seg.bx - seg.ax;
  const vy = seg.by - seg.ay;
  const lengthSq = vx * vx + vy * vy;
  const t =
    lengthSq === 0
      ? 0
      : Math.max(0, Math.min(1, ((dx - seg.ax) * vx + (dy - seg.ay) * vy) / lengthSq));
  const px = dx - (seg.ax + t * vx);
  const py = dy - (seg.ay + t * vy);
  return px * px + py * py <= halfWidth * halfWidth;
}

// Samples the mark at a point in 256x256 design coordinates.
function sampleColor(dx, dy) {
  // Square tile with crisp warm-stone border inset from the outer edge.
  const border = dx < BORDER_WIDTH || dy < BORDER_WIDTH ||
    dx > DESIGN - BORDER_WIDTH || dy > DESIGN - BORDER_WIDTH;
  if (border) return RGB.border;

  // 8-band rainbow strip cleanly inset along the bottom edge.
  if (
    dx >= STRIP.x && dx < STRIP.x + STRIP.width &&
    dy >= STRIP.y && dy < STRIP.y + STRIP.height
  ) {
    const bandWidth = STRIP.width / COLORS.rainbow.length;
    const band = Math.max(
      0,
      Math.min(COLORS.rainbow.length - 1, Math.floor((dx - STRIP.x) / bandWidth)),
    );
    return RGB.rainbow[band];
  }

  // Bold Sodium "O" ring.
  const ringDistance = Math.hypot(dx - RING.cx, dy - RING.cy);
  if (Math.abs(ringDistance - RING.radius) <= RING.stroke / 2) return RGB.sodium;

  // Crisp Bone downward download arrow enclosed by the ring.
  const halfArrow = ARROW_STROKE / 2;
  for (const seg of ARROW_SEGMENTS) {
    if (inRoundedSegment(dx, dy, seg, halfArrow)) return RGB.bone;
  }

  return RGB.tile;
}

function renderRgba(size) {
  const supersample = size <= 48 ? 16 : 8;
  const big = size * supersample;
  const samples = supersample * supersample;
  const rgba = Buffer.alloc(size * size * 4);

  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      let sumR = 0;
      let sumG = 0;
      let sumB = 0;
      for (let sy = 0; sy < supersample; sy++) {
        const dy = ((y * supersample + sy + 0.5) / big) * DESIGN;
        for (let sx = 0; sx < supersample; sx++) {
          const dx = ((x * supersample + sx + 0.5) / big) * DESIGN;
          const rgb = sampleColor(dx, dy);
          sumR += rgb[0];
          sumG += rgb[1];
          sumB += rgb[2];
        }
      }
      const index = (y * size + x) * 4;
      rgba[index] = Math.round(sumR / samples);
      rgba[index + 1] = Math.round(sumG / samples);
      rgba[index + 2] = Math.round(sumB / samples);
      rgba[index + 3] = 255;
    }
  }
  return rgba;
}

// ---------------------------------------------------------------------------
// Minimal deterministic PNG encoder (RGBA8, filter 0) using Node's zlib.
// ---------------------------------------------------------------------------

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) {
    crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length, 0);
  const typeBytes = Buffer.from(type, "ascii");
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([typeBytes, data])), 0);
  return Buffer.concat([length, typeBytes, data, crc]);
}

function encodePng(size, rgba) {
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const stride = size * 4;
  const raw = Buffer.alloc((stride + 1) * size);
  for (let y = 0; y < size; y++) {
    const rowStart = y * (stride + 1);
    raw[rowStart] = 0; // filter: none
    rgba.copy(raw, rowStart + 1, y * stride, (y + 1) * stride);
  }
  const idat = zlib.deflateSync(raw, { level: 9 });
  return Buffer.concat([
    signature,
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", idat),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

function encodeIco(frames) {
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2); // icon
  header.writeUInt16LE(frames.length, 4);

  const directory = Buffer.alloc(16 * frames.length);
  let offset = 6 + directory.length;
  frames.forEach((frame, index) => {
    const entry = index * 16;
    directory[entry] = frame.size >= 256 ? 0 : frame.size;
    directory[entry + 1] = frame.size >= 256 ? 0 : frame.size;
    directory[entry + 2] = 0; // palette count
    directory[entry + 3] = 0; // reserved
    directory.writeUInt16LE(1, entry + 4); // color planes
    directory.writeUInt16LE(32, entry + 6); // bits per pixel
    directory.writeUInt32LE(frame.png.length, entry + 8);
    directory.writeUInt32LE(offset, entry + 12);
    offset += frame.png.length;
  });

  return Buffer.concat([header, directory, ...frames.map((frame) => frame.png)]);
}

// ---------------------------------------------------------------------------
// Vector SVG rendered from the exact same geometry constants.
// ---------------------------------------------------------------------------

function buildSvg() {
  const bandWidth = STRIP.width / COLORS.rainbow.length;
  const bands = COLORS.rainbow
    .map((color, index) => {
      const x = STRIP.x + index * bandWidth;
      const formattedX = Number.isInteger(x) ? x : x.toFixed(2).replace(/0+$/, "").replace(/\.$/, "");
      return `    <rect x="${formattedX}" y="${STRIP.y}" width="${bandWidth}" height="${STRIP.height}" fill="${color}" />`;
    })
    .join("\n");
  const [shaft, leftChevron, rightChevron] = ARROW_SEGMENTS;
  const borderOffset = BORDER_WIDTH / 2;
  const borderSize = DESIGN - BORDER_WIDTH;
  return `<?xml version="1.0" encoding="UTF-8"?>
<!-- Generated by scripts/generate-icons.mjs — the single source of truth for ObserverDL icons. -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${DESIGN} ${DESIGN}" width="256" height="256" role="img" aria-label="ObserverDL">
  <title>ObserverDL</title>
  <rect width="${DESIGN}" height="${DESIGN}" fill="${COLORS.tile}" />
  <rect x="${borderOffset}" y="${borderOffset}" width="${borderSize}" height="${borderSize}" fill="none" stroke="${COLORS.border}" stroke-width="${BORDER_WIDTH}" />
  <g id="observer-rainbow">
${bands}
  </g>
  <circle cx="${RING.cx}" cy="${RING.cy}" r="${RING.radius}" fill="none" stroke="${COLORS.sodium}" stroke-width="${RING.stroke}" />
  <path d="M${shaft.ax} ${shaft.ay} V${shaft.by} M${leftChevron.ax} ${leftChevron.ay} L${leftChevron.bx} ${leftChevron.by} L${rightChevron.ax} ${rightChevron.ay}" fill="none" stroke="${COLORS.bone}" stroke-width="${ARROW_STROKE}" stroke-linecap="round" stroke-linejoin="round" />
</svg>
`;
}

function writeFile(relativePath, buffer) {
  const target = path.join(ROOT, relativePath);
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.writeFileSync(target, buffer);
  console.log(`wrote ${relativePath} (${buffer.length} bytes)`);
}

function main() {
  writeFile("assets/logo/observerdl.svg", Buffer.from(buildSvg(), "utf8"));

  const rendered = new Map();
  for (const size of ICO_SIZES) {
    const rgba = renderRgba(size);
    rendered.set(size, encodePng(size, rgba));
  }

  writeFile(
    "crates/app/assets/observerdl.ico",
    encodeIco(ICO_SIZES.map((size) => ({ size, png: rendered.get(size) }))),
  );
  writeFile("crates/app/assets/observerdl-256.png", rendered.get(256));

  for (const size of EXTENSION_SIZES) {
    const png = rendered.get(size);
    const name = `icon${size}.png`;
    for (const target of ["shared", "chromium", "firefox"]) {
      writeFile(`extension/${target}/icons/${name}`, png);
    }
  }
}

main();
