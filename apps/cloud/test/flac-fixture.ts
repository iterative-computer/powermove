/* A valid FLAC file of silence-ish audio for tests: STREAMINFO, then fixed-size frames whose one subframe is
   VERBATIM (every sample as is), each frame with its CRC-8 header and CRC-16 footer. Not small, but exact. */

const BLOCK = 4096;

function crc8(bytes: number[]): number {
  let crc = 0;
  for (const byte of bytes) { crc ^= byte; for (let bit = 0; bit < 8; bit++) crc = crc & 0x80 ? ((crc << 1) ^ 0x07) & 0xff : (crc << 1) & 0xff; }
  return crc;
}
function crc16(bytes: number[]): number {
  let crc = 0;
  for (const byte of bytes) { crc ^= byte << 8; for (let bit = 0; bit < 8; bit++) crc = crc & 0x8000 ? ((crc << 1) ^ 0x8005) & 0xffff : (crc << 1) & 0xffff; }
  return crc;
}
function utf8Number(n: number): number[] {
  if (n < 0x80) return [n];
  if (n < 0x800) return [0xc0 | (n >> 6), 0x80 | (n & 0x3f)];
  if (n < 0x10000) return [0xe0 | (n >> 12), 0x80 | ((n >> 6) & 0x3f), 0x80 | (n & 0x3f)];
  return [0xf0 | (n >> 18), 0x80 | ((n >> 12) & 0x3f), 0x80 | ((n >> 6) & 0x3f), 0x80 | (n & 0x3f)];
}

/** `seconds` of 16-bit audio at `rate` with `channels` channels (only mono gets frames; others are header only).
    `declare` overrides STREAMINFO's sample count (a file that lies about its length). */
export function flac(seconds: number, options: { rate?: number; channels?: number; declare?: number } = {}): Uint8Array {
  const rate = options.rate ?? 16_000, channels = options.channels ?? 1;
  const total = Math.round(seconds * rate);
  const declared = options.declare ?? total;
  const out: number[] = [0x66, 0x4c, 0x61, 0x43, 0x80, 0x00, 0x00, 34];
  const info = new Array(34).fill(0);
  info[0] = BLOCK >> 8; info[1] = BLOCK & 0xff; info[2] = BLOCK >> 8; info[3] = BLOCK & 0xff;
  info[10] = (rate >> 12) & 0xff; info[11] = (rate >> 4) & 0xff;
  info[12] = ((rate & 0x0f) << 4) | ((channels - 1) << 1) | ((16 - 1) >> 4);
  info[13] = (((16 - 1) & 0x0f) << 4) | Math.floor(declared / 2 ** 32) & 0x0f;
  info[14] = (declared >>> 24) & 0xff; info[15] = (declared >>> 16) & 0xff; info[16] = (declared >>> 8) & 0xff; info[17] = declared & 0xff;
  out.push(...info);
  if (channels !== 1 || rate !== 16_000) return new Uint8Array(out);
  for (let frame = 0, first = 0; first < total; frame++, first += BLOCK) {
    const samples = Math.min(BLOCK, total - first);
    // Sync, fixed blocksize; block size code 7 (16-bit size follows), 16 kHz from STREAMINFO (code 0); mono, 16-bit.
    const header = [0xff, 0xf8, 0x70, 0x08, ...utf8Number(frame), (samples - 1) >> 8, (samples - 1) & 0xff];
    header.push(crc8(header));
    const body = [...header, 0x02]; // subframe: VERBATIM, no wasted bits
    for (let i = 0; i < samples; i++) { const v = Math.round(Math.sin((first + i) / 20) * 800) & 0xffff; body.push(v >> 8, v & 0xff); }
    const crc = crc16(body);
    out.push(...body, crc >> 8, crc & 0xff);
  }
  return new Uint8Array(out);
}
