/* What a FLAC upload says about itself, read without decoding it: the stream's format and length from its
   STREAMINFO block (the first 42 bytes), and the last frame's sample range from a frame header near the end. */

export interface StreamInfo { sampleRate: number; channels: number; bitsPerSample: number; totalSamples: number; minBlock: number; maxBlock: number }

/** The bytes STREAMINFO needs: `fLaC`, a 4-byte block header and the 34-byte block. */
export const STREAMINFO_BYTES = 42;

/** STREAMINFO from the first bytes of a FLAC stream, or null when they aren't one. */
export function streamInfo(head: Uint8Array): StreamInfo | null {
  if (head.length < STREAMINFO_BYTES) return null;
  if (head[0] !== 0x66 || head[1] !== 0x4c || head[2] !== 0x61 || head[3] !== 0x43) return null; // fLaC
  // The first metadata block must be STREAMINFO (type 0), 34 bytes long.
  if ((head[4]! & 0x7f) !== 0 || ((head[5]! << 16) | (head[6]! << 8) | head[7]!) !== 34) return null;
  const b = head.subarray(8, 42);
  const minBlock = (b[0]! << 8) | b[1]!;
  const maxBlock = (b[2]! << 8) | b[3]!;
  const sampleRate = (b[10]! << 12) | (b[11]! << 4) | (b[12]! >> 4);
  const channels = ((b[12]! >> 1) & 0x07) + 1;
  const bitsPerSample = (((b[12]! & 0x01) << 4) | (b[13]! >> 4)) + 1;
  // 36 bits: the low 4 bits of byte 13, then bytes 14–17.
  const totalSamples = (b[13]! & 0x0f) * 2 ** 32 + ((b[14]! << 24) >>> 0) + (b[15]! << 16) + (b[16]! << 8) + b[17]!;
  if (sampleRate === 0 || minBlock < 16 || maxBlock < minBlock) return null;
  return { sampleRate, channels, bitsPerSample, totalSamples, minBlock, maxBlock };
}

function crc8(bytes: Uint8Array, from: number, to: number): number {
  let crc = 0;
  for (let i = from; i < to; i++) {
    crc ^= bytes[i]!;
    for (let bit = 0; bit < 8; bit++) crc = crc & 0x80 ? ((crc << 1) ^ 0x07) & 0xff : (crc << 1) & 0xff;
  }
  return crc;
}

/** The sample range of the frame whose header starts at `at`, or null when no valid header (its CRC-8 checked)
    starts there. Fixed-blocksize streams number frames; variable ones number samples. */
function frameAt(bytes: Uint8Array, at: number, info: StreamInfo): { first: number; samples: number } | null {
  if (bytes[at] !== 0xff || (bytes[at + 1]! & 0xfe) !== 0xf8) return null;
  const variable = (bytes[at + 1]! & 0x01) === 1;
  const blockCode = bytes[at + 2]! >> 4, rateCode = bytes[at + 2]! & 0x0f;
  if (blockCode === 0 || rateCode === 15 || (bytes[at + 3]! & 0x01) !== 0 || (bytes[at + 3]! >> 4) > 10) return null;
  let i = at + 4;
  // The frame or sample number, UTF-8 coded (up to 7 bytes, 36 bits).
  const lead = bytes[i];
  if (lead === undefined) return null;
  let extra = 0, number = lead;
  if (lead >= 0x80) {
    if ((lead & 0xe0) === 0xc0) { extra = 1; number = lead & 0x1f; }
    else if ((lead & 0xf0) === 0xe0) { extra = 2; number = lead & 0x0f; }
    else if ((lead & 0xf8) === 0xf0) { extra = 3; number = lead & 0x07; }
    else if ((lead & 0xfc) === 0xf8) { extra = 4; number = lead & 0x03; }
    else if ((lead & 0xfe) === 0xfc) { extra = 5; number = lead & 0x01; }
    else if (lead === 0xfe) { extra = 6; number = 0; }
    else return null;
  }
  i++;
  for (let k = 0; k < extra; k++, i++) {
    const next = bytes[i];
    if (next === undefined || (next & 0xc0) !== 0x80) return null;
    number = number * 64 + (next & 0x3f);
  }
  let samples: number;
  if (blockCode === 1) samples = 192;
  else if (blockCode <= 5) samples = 576 * 2 ** (blockCode - 2);
  else if (blockCode === 6) { if (bytes[i] === undefined) return null; samples = bytes[i]! + 1; i++; }
  else if (blockCode === 7) { if (bytes[i + 1] === undefined) return null; samples = ((bytes[i]! << 8) | bytes[i + 1]!) + 1; i += 2; }
  else samples = 256 * 2 ** (blockCode - 8);
  if (rateCode === 12) i += 1; else if (rateCode === 13 || rateCode === 14) i += 2;
  if (bytes[i] === undefined || crc8(bytes, at, i) !== bytes[i]) return null;
  if (samples > info.maxBlock) return null;
  return { first: variable ? number : number * info.maxBlock, samples };
}

/** Where the stream's audio ends by the frame headers in its last bytes (`tail`): the furthest sample a valid header
    there covers, or null when none is found. */
export function framesEnd(tail: Uint8Array, info: StreamInfo): number | null {
  let end: number | null = null;
  for (let at = tail.length - 6; at >= 0; at--) {
    const frame = frameAt(tail, at, info);
    if (frame) end = Math.max(end ?? 0, frame.first + frame.samples);
  }
  return end;
}
