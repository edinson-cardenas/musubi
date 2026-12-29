// Páginas sintéticas para el recorrido, en grises y sin dependencias. Los
// globos y las viñetas están donde los anota `e2e.mjs`.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { crc32, deflateSync } from "node:zlib";

const WIDTH = 1500;
const HEIGHT = 2140;
const PANELS = [
  [90, 90, 1320, 630],
  [800, 760, 610, 630],
  [90, 760, 670, 630],
  [90, 1430, 1320, 620],
];
const BALLOONS = [
  [1150, 130, 220, 340],
  [130, 150, 220, 280],
  [840, 800, 220, 260],
  [160, 1060, 270, 280],
  [1120, 1480, 250, 380],
];
const CAPTIONS = [[130, 1470, 200, 290]];

/** PNG en grises de 8 bits. `pixel(x, y)` da el tono, de 0 a 255. */
export function png(width, height, pixel) {
  // Cada fila empieza por su filtro: 0, ninguno.
  const rows = Buffer.alloc((width + 1) * height);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) rows[y * (width + 1) + 1 + x] = pixel(x, y);
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function chunk(type, data) {
  const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
  const result = Buffer.alloc(body.length + 8);
  result.writeUInt32BE(data.length, 0);
  body.copy(result, 4);
  result.writeUInt32BE(crc32(body), body.length + 4);
  return result;
}

function tone(x, y) {
  for (const [left, top, width, height] of CAPTIONS) {
    const edge = Math.min(x - left, y - top, left + width - x, top + height - y);
    if (edge >= 0) return edge < 4 ? 0 : 255;
  }
  for (const [left, top, width, height] of BALLOONS) {
    const [dx, dy] = [(x - left) / (width / 2) - 1, (y - top) / (height / 2) - 1];
    const radius = Math.hypot(dx, dy);
    if (radius <= 1) return radius > 1 - 8 / width ? 0 : 255;
  }
  for (const [index, [left, top, width, height]] of PANELS.entries()) {
    const edge = Math.min(x - left, y - top, left + width - x, top + height - y);
    if (edge < 0) continue;
    if (edge < 7) return 0;
    // Una trama de puntos que crece hacia abajo, distinta en cada viñeta.
    const step = 12 + index * 2;
    const [px, py] = [(x % step) - step / 2, (y % step) - step / 2];
    return Math.hypot(px, py) < 1.5 + (4 * (y - top)) / height ? 70 : 235;
  }
  return 255;
}

/** Dos páginas válidas y una cortada, que Musubi no puede importar. */
export function writePages(folder) {
  mkdirSync(folder, { recursive: true });
  const page = png(WIDTH, HEIGHT, tone);
  writeFileSync(join(folder, "001.png"), page);
  writeFileSync(join(folder, "002.png"), png(WIDTH, HEIGHT, (x, y) => tone(WIDTH - x, y)));
  writeFileSync(join(folder, "003.png"), page.subarray(0, page.length / 2));
}
