// Reading and writing the few kinds of PNG the thumbnails need, with node:zlib only.
import { deflateSync, inflateSync } from 'node:zlib';

const SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

const CRC = Uint32Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const body = Buffer.concat([Buffer.from(type, 'latin1'), data]);
  const out = Buffer.alloc(body.length + 8);
  out.writeUInt32BE(data.length, 0);
  body.copy(out, 4);
  out.writeUInt32BE(crc32(body), body.length + 4);
  return out;
}

/** A square picture of palette indices (`palette`: up to 256 colours of r, g, b, a), eight bits a pixel. */
export function encodeIndexed({ palette, index }, size) {
  // See-through colours first: only they need an entry in tRNS.
  const order = palette.map((_, i) => i).sort((a, b) => palette[a][3] - palette[b][3] || a - b);
  const place = new Uint8Array(palette.length);
  order.forEach((from, to) => { place[from] = to; });
  const head = Buffer.alloc(13);
  head.writeUInt32BE(size, 0);
  head.writeUInt32BE(size, 4);
  head.set([8, 3, 0, 0, 0], 8);
  const rows = Buffer.alloc(size * (size + 1));
  for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) rows[y * (size + 1) + 1 + x] = place[index[y * size + x]];
  const alphas = order.map(i => palette[i][3]).filter(a => a < 255);
  return Buffer.concat([
    SIGNATURE, chunk('IHDR', head), chunk('PLTE', Buffer.from(order.flatMap(i => palette[i].slice(0, 3)))),
    ...(alphas.length ? [chunk('tRNS', Buffer.from(alphas))] : []),
    chunk('IDAT', deflateSync(rows, { level: 9, memLevel: 9 })), chunk('IEND', Buffer.alloc(0)),
  ]);
}

/** Width, height and straight r, g, b, a of an eight-bit PNG that is not interlaced (palette, RGB or RGBA). */
export function decodePng(buf) {
  if (!buf.subarray(0, 8).equals(SIGNATURE)) throw new Error('not a PNG');
  let [width, height, kind, palette, alphas] = [0, 0, 0, null, Buffer.alloc(0)];
  const data = [];
  for (let at = 8; at < buf.length;) {
    const length = buf.readUInt32BE(at);
    const type = buf.toString('latin1', at + 4, at + 8);
    const body = buf.subarray(at + 8, at + 8 + length);
    if (type === 'IHDR') {
      [width, height, kind] = [body.readUInt32BE(0), body.readUInt32BE(4), body[9]];
      if (body[8] !== 8 || body[12] !== 0 || ![2, 3, 6].includes(kind)) throw new Error('a kind of PNG this does not read');
    } else if (type === 'PLTE') palette = body;
    else if (type === 'tRNS') alphas = body;
    else if (type === 'IDAT') data.push(body);
    at += length + 12;
  }
  const step = { 2: 3, 3: 1, 6: 4 }[kind];
  const raw = inflateSync(Buffer.concat(data));
  const line = width * step;
  const px = Buffer.alloc(line * height);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (line + 1)];
    for (let x = 0; x < line; x++) {
      const left = x >= step ? px[y * line + x - step] : 0;
      const up = y ? px[(y - 1) * line + x] : 0;
      const corner = y && x >= step ? px[(y - 1) * line + x - step] : 0;
      const p = left + up - corner;
      const [a, b, c] = [Math.abs(p - left), Math.abs(p - up), Math.abs(p - corner)];
      const guess = [0, left, up, (left + up) >> 1, a <= b && a <= c ? left : b <= c ? up : corner][filter];
      px[y * line + x] = raw[y * (line + 1) + 1 + x] + guess;
    }
  }
  const rgba = new Uint8Array(width * height * 4);
  for (let i = 0; i < width * height; i++) {
    if (kind === 3) rgba.set([...palette.subarray(px[i] * 3, px[i] * 3 + 3), alphas[px[i]] ?? 255], i * 4);
    else rgba.set([...px.subarray(i * step, i * step + 3), kind === 6 ? px[i * 4 + 3] : 255], i * 4);
  }
  return { width, height, rgba };
}
