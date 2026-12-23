/* What a FLAC upload says about itself, read without decoding it: the stream's format and declared length from its
   STREAMINFO block (the first 42 bytes), and the audio it carries, counted from the frame headers in the bytes
   after it as they stream past. */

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

const CRC8 = new Uint8Array(256);
for (let byte = 0; byte < 256; byte++) {
  let crc = byte;
  for (let bit = 0; bit < 8; bit++) crc = crc & 0x80 ? ((crc << 1) ^ 0x07) & 0xff : (crc << 1) & 0xff;
  CRC8[byte] = crc;
}

/** The longest frame header: the sync code and its flags (4 bytes), a 7-byte frame or sample number, a 2-byte block
    size, a 2-byte sample rate and the CRC-8. */
const HEADER_BYTES = 16;
/** The most samples one frame header can state. */
const LARGEST_BLOCK = 65_536;

/** The rates a rate code names, in Hz. Code 0 is STREAMINFO's own; 12 to 14 carry theirs in the header. */
const RATES = [0, 88_200, 176_400, 192_000, 8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000];
/** The sample sizes a size code names, in bits. Code 0 is STREAMINFO's own; 3 is reserved. */
const SAMPLE_BITS = [0, 8, 12, 0, 16, 20, 24, 32];

interface Frame { samples: number; rate: number; channels: number; bitsPerSample: number }

/** What the frame header that starts at `at` states (a rate or sample size of 0 is STREAMINFO's own), or null when no
    valid header (its CRC-8 checked) starts there or `bytes` ends inside it. */
function frameAt(bytes: Uint8Array, at: number): Frame | null {
  if (bytes[at] !== 0xff || (bytes[at + 1]! & 0xfe) !== 0xf8) return null;
  const blockCode = bytes[at + 2]! >> 4, rateCode = bytes[at + 2]! & 0x0f, layout = bytes[at + 3]! >> 4;
  if (blockCode === 0 || rateCode === 15 || (bytes[at + 3]! & 0x01) !== 0 || layout > 10) return null;
  // The frame or sample number, UTF-8 coded: its lead byte's leading 1 bits say how many bytes it takes (up to 7).
  let i = at + 4;
  const lead = bytes[i++];
  if (lead === undefined || lead === 0xff || (lead & 0xc0) === 0x80) return null;
  for (let more = lead < 0x80 ? 0 : Math.clz32(~lead << 24) - 1; more > 0; more--) if ((bytes[i++]! & 0xc0) !== 0x80) return null;
  let samples: number;
  if (blockCode === 1) samples = 192;
  else if (blockCode <= 5) samples = 576 << (blockCode - 2);
  else if (blockCode === 6) samples = bytes[i++]! + 1;
  else if (blockCode === 7) { samples = ((bytes[i]! << 8) | bytes[i + 1]!) + 1; i += 2; }
  else samples = 256 << (blockCode - 8);
  let rate = RATES[rateCode] ?? 0;
  if (rateCode === 12) rate = bytes[i++]! * 1000;
  else if (rateCode >= 13) { rate = ((bytes[i]! << 8) | bytes[i + 1]!) * (rateCode === 14 ? 10 : 1); i += 2; }
  if (i >= bytes.length) return null;
  let crc = 0;
  for (let k = at; k < i; k++) crc = CRC8[crc ^ bytes[k]!]!;
  if (crc !== bytes[i]) return null;
  return { samples, rate, channels: layout < 8 ? layout + 1 : 2, bitsPerSample: SAMPLE_BITS[(bytes[at + 3]! >> 1) & 0x07]! };
}

/** The audio a FLAC stream carries, counted as its bytes pass (everything after STREAMINFO, in the chunks they come
    in): every frame header, in one pass. A header counts by its CRC-8 and the block size its own bits state,
    wherever it starts: its frame's number and footer are not asked, so no frame a decoder would play is left out.

    Audio bytes read as a header now and then too, in some recordings far more than by chance: near-silence codes to
    long runs of ones, which look like sync codes. Hardly any of those state the stream's own rate, channels and
    sample size, as every frame an encoder writes does. So `samples` counts the frames in the stream's own form, and
    `foreign` keeps the others apart, each by how long it would play (in samples at the stream's rate). */
export class FrameCounter {
  samples = 0;
  foreign = 0;
  constructor(private readonly info: StreamInfo) {}
  /** The last bytes seen: a header may begin in them that the next chunk finishes. */
  private kept = new Uint8Array(0);

  push(chunk: Uint8Array) {
    let bytes = chunk;
    if (this.kept.length > 0) {
      const joined = new Uint8Array(this.kept.length + Math.min(chunk.length, HEADER_BYTES - 1));
      joined.set(this.kept);
      joined.set(chunk.subarray(0, joined.length - this.kept.length), this.kept.length);
      if (chunk.length < HEADER_BYTES) bytes = joined;
      else this.count(joined, this.kept.length);
    }
    const whole = Math.max(0, bytes.length - (HEADER_BYTES - 1));
    this.count(bytes, whole);
    this.kept = bytes.slice(whole);
  }

  /** The stream has ended: the headers that fit in its last bytes. */
  end() {
    this.count(this.kept, this.kept.length);
    this.kept = new Uint8Array(0);
  }

  /** Counts the headers that start before `starts`. */
  private count(bytes: Uint8Array, starts: number) {
    for (let at = 0; at < starts; at++) {
      const frame = bytes[at] === 0xff ? frameAt(bytes, at) : null;
      if (!frame) continue;
      const { sampleRate, channels, bitsPerSample } = this.info, rate = frame.rate || sampleRate;
      if (rate === sampleRate && frame.channels === channels && (frame.bitsPerSample || bitsPerSample) === bitsPerSample) this.samples += frame.samples;
      else this.foreign += frame.samples * sampleRate / rate;
    }
  }
}

/** How many samples past STREAMINFO's total a stream of `bytes` may measure in its own form before it is refused. In
    ordinary audio bytes read as some frame header by chance about once in 40 MB (the sync code, legal fields and a
    matching CRC-8), and one header states at most 65,536 samples: three of the largest plus a sample for every 64
    bytes keeps the odds of refusing an honest file under one in a billion at any size, even were chance headers ten
    times as common. The request's hold covers it (transcribe/meter.ts), so audio measured within it is paid for like
    the rest. */
export const slackSamples = (bytes: number) => 3 * LARGEST_BLOCK + Math.ceil(bytes / 64);
/** How much `foreign` audio such a stream may measure: a quarter of its declared length and the same slack. The
    worst near-silent recordings measured under a hundredth of theirs. */
export const foreignSamples = (totalSamples: number, bytes: number) => totalSamples / 4 + slackSamples(bytes);
