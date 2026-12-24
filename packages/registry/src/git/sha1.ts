/* SHA-1 that notices a collision attack, for bytes named by a Git id in a store everyone shares.

   A port of sha1collisiondetection (https://github.com/cr-marcstevens/sha1collisiondetection), which Git itself uses:
   Copyright (c) 2017 Marc Stevens (Cryptology Group, Centrum Wiskunde & Informatica) and Dan Shumow (Microsoft
   Research); the conditions below as tabulated by the `sha1dc` crate, Copyright (c) 2026 Sam Reis. MIT License.

   Every practical attack makes two messages whose difference follows one of 32 known disturbance vectors. For each
   block, and each vector whose conditions the block meets (few do), the other message of the pair is worked out; if it
   leads to the same hash, the block is half of a collision. The digest itself is ordinary SHA-1. */

/** The vectors, as [type, K, b]: the first 11 and the 17th to 23rd are tested from step 58, the others from 65. */
const VECTORS = [
  [1, 43, 0], [1, 44, 0], [1, 45, 0], [1, 46, 0], [1, 46, 2], [1, 47, 0], [1, 47, 2], [1, 48, 0], [1, 48, 2], [1, 49, 0], [1, 49, 2],
  [1, 50, 0], [1, 50, 2], [1, 51, 0], [1, 51, 2], [1, 52, 0], [2, 45, 0], [2, 46, 0], [2, 46, 2], [2, 47, 0], [2, 48, 0], [2, 49, 0], [2, 49, 2],
  [2, 50, 0], [2, 50, 2], [2, 51, 0], [2, 51, 2], [2, 52, 0], [2, 53, 0], [2, 54, 0], [2, 55, 0], [2, 56, 0],
] as const;
/** What a block must meet to belong to a vector's attack, as hex `a,b,x,vectors`: bit a xor bit b of the expanded block is
    x (bit n is bit n%32 of word n/32), for the vectors in that mask. The ones that rule out most come first. */
const CONDITIONS = Int32Array.from((
  '4a4,51d,0,50020021 4c4,51d,0,80080082 484,51d,0,110208 544,5dd,0,22028000 4e1,506,1,401010 524,57d,0,812020 ' +
  '501,526,1,1004040 521,546,1,4040100 504,59d,0,8200800 4c4,53d,0,80080082 4e4,53d,0,100204 524,5bd,0,10812000 ' +
  '504,55d,0,200808 461,486,1,410 481,4a6,1,41040 544,59d,0,2028080 4a4,4e4,1,50000001 4e4,55d,0,100204 4a1,4c6,1,4100 ' +
  '5a4,5fd,0,20202000 564,5fd,0,48080000 4c4,57d,1,80008002 524,59d,0,812020 4e1,521,1,401000 501,541,1,1004000 ' +
  '521,561,1,4040000 504,57d,0,200808 544,5bd,0,2028080 564,5bd,0,8080200 4c1,4e6,1,400 4a4,55d,1,40002001 ' +
  '464,4fd,0,80084 7a2,7c7,1,40010 484,53d,1,20000800 581,5a6,1,404000 584,61d,0,90100000 4a4,53d,0,220020 501,566,1,40 ' +
  '521,586,1,100 4e4,57d,0,2100200 4c1,501,1,400 5c4,61d,0,40808000 4a0,4c5,1,1000000 4c0,4e5,1,4000000 ' +
  '484,4c4,1,28000000 4c4,504,1,80000002 780,7a5,1,10004 4a4,524,0,40000001 7a0,7c5,1,20008 584,5dd,0,10100800 ' +
  '4e1,546,1,10 501,5a6,1,40 4c4,55d,0,880080 521,5c6,1,100 541,566,1,400 561,586,1,1000 5a4,61d,0,20202000 ' +
  '5e4,63d,0,82010000 480,4a5,1,400000 4a0,55e,1,1000000 4c0,57e,1,4000000 564,5dd,0,8080200 4c4,544,0,80000002 ' +
  '7e1,806,1,10004 584,5fd,0,10100800 5c4,63d,0,40808000 7c0,7e5,1,80020 4a4,564,1,1 504,544,1,8 4e1,586,1,10 ' +
  '501,5e6,1,40 521,606,1,100 541,5a6,1,400 561,5c6,1,1000 465,4fe,0,4000 5e1,606,1,40000 480,53e,1,400000 ' +
  '5a1,5c6,1,1000000 5c1,5e6,1,4000000 5e4,65d,0,82010000 604,65d,0,8020000 5a4,63d,0,20200000 4a4,59d,0,1 4c4,584,1,2 ' +
  '4e4,524,1,4 504,584,0,8 4e1,5c6,1,10 524,564,1,20 501,601,1,40 521,621,1,100 541,5e6,1,400 561,606,1,1000 ' +
  '4a1,4a6,0,4000 5e1,646,1,40000 581,5c1,1,400000 5a1,5e1,1,1000000 5c1,601,1,4000000 7e0,805,1,100080 ' +
  '604,67d,0,8020000 5c4,65d,0,40800000 463,4fc,0,82000 644,69d,0,20100000 5e4,67d,0,82000000 624,67d,0,10080000 ' +
  '4a4,5dd,1,1 4c4,5bd,0,2 4e4,564,0,4 504,5bd,1,8 4e1,5e1,1,10 524,5a4,0,20 7c2,7e7,1,40 7e2,807,1,100 564,5a4,1,200 ' +
  '541,626,1,400 484,4a4,1,800 561,646,1,1000 581,5e6,1,4000 4c4,4e4,1,8000 5e1,661,1,40000 641,666,1,400000 ' +
  '661,686,1,1000000 681,6a6,1,4000000 664,6bd,0,40200000 644,6bd,0,20100000 684,6dd,0,80800000 624,69d,0,10080000 ' +
  '4a4,5fd,1,1 4c4,5fd,1,2 4e4,59d,1,4 504,5c4,1,8 524,5dd,1,20 544,584,1,80 564,5e4,0,200 541,641,1,400 584,5c4,1,800 ' +
  '561,661,1,1000 4a4,4c4,1,2000 581,626,1,4000 5c4,604,1,8000 641,6a6,1,400000 661,6c6,1,1000000 4de,4e3,1,2000000 ' +
  '681,6e6,1,4000000 4fe,503,1,8000000 664,6dd,0,40200000 684,6fd,0,80800000 740,765,1,1 4c4,61d,1,2 4e4,5a4,1,4 ' +
  '504,5fd,0,8 524,5e4,1,20 544,5c4,0,80 564,61d,1,200 584,604,0,800 5a4,5e4,1,2000 581,666,1,4000 5c4,644,0,8000 ' +
  '5e4,624,1,10000 604,644,1,20000 641,6c1,1,400000 661,6e1,1,1000000 4de,57c,1,2000000 681,701,1,4000000 ' +
  '4fe,59c,1,8000000 523,5bc,0,10000000 484,504,0,20000000 740,7fe,1,1 760,785,1,2 4e4,5dd,0,4 504,63d,1,8 524,61d,0,20 ' +
  '544,5fd,1,80 564,624,1,200 584,63d,1,800 5a4,624,0,2000 581,681,1,4000 5c4,67d,1,8000 5e4,69d,1,10000 ' +
  '604,6bd,1,20000 49e,4a3,1,200000 4be,4c3,1,800000 6a4,6e4,1,2000000 604,69d,0,8000000 624,6bd,0,10000000 ' +
  '543,5dc,0,20000000 7a1,7c6,1,1 760,81e,1,2 4e4,61d,1,4 504,65d,1,8 524,65d,1,20 544,604,1,80 564,65d,0,200 ' +
  '584,644,1,800 5a4,65d,1,2000 5c4,684,1,8000 5e4,6bd,1,10000 604,6dd,1,20000 47e,483,1,100000 49e,53c,1,200000 ' +
  '4be,55c,1,800000 6a4,6fd,0,2000000 6c4,704,1,8000000 6e4,724,1,10000000 644,6dd,0,20000000 563,5fc,0,40000000 ' +
  '7c1,7e6,1,2 4e4,63d,1,4 524,67d,1,20 544,63d,0,80 564,69d,1,200 584,67d,0,800 5a4,664,1,2000 5c4,6bd,0,8000 ' +
  '624,664,1,80000 47e,51c,1,100000 664,6a4,1,200000 684,6c4,1,800000 6a4,71d,0,2000000 6c4,71d,0,8000000 ' +
  '6e4,73d,0,10000000 704,75d,0,20000000 664,6fd,0,40000000 583,61c,0,80000000 544,67d,1,80 564,6bd,1,200 584,6bd,1,800 ' +
  '5a4,69d,0,2000 5c4,6fd,1,8000 624,6dd,1,80000 644,684,1,100000 664,71d,1,200000 684,73d,1,800000 6a4,75d,1,2000000 ' +
  '6c4,73d,0,8000000 6e4,75d,0,10000000 704,77d,0,20000000 724,77d,0,40000000 684,71d,0,80000000 544,69d,1,80 ' +
  '584,6dd,1,800 5a4,6dd,1,2000 5c4,71d,1,8000 624,6fd,1,80000 644,6fd,1,100000 664,73d,1,200000 684,75d,1,800000 ' +
  '6a4,77d,1,2000000 6c4,77d,1,8000000 6e4,7bd,1,10000000 744,7dd,0,20000000 764,7fd,0,40000000 784,81d,0,80000000 ' +
  '5a4,6fd,1,2000 644,71d,1,100000 6c4,79d,1,8000000'
).split(' ').flatMap((text) => {
  const [a, b, x, vectors] = text.split(',').map((part) => parseInt(part, 16)) as [number, number, number, number];
  return [a >> 5, a & 31, b >> 5, b & 31, x, vectors];
}));

const rotl = (x: number, n: number) => (x << n) | (x >>> (32 - n));

/** What the two messages of a pair differ by, word for word, under one vector. */
export function messageDifference([type, k, b]: readonly [number, number, number]): Int32Array {
  // The vector is a message expansion, known from the 16 words that end at step K+15.
  const dv = new Int32Array(85), at = (t: number) => t + 5;
  if (type === 2) { dv[at(k + 1)] = 1 << (31 + b) % 32; dv[at(k + 3)] = 1 << (31 + b) % 32; }
  dv[at(k + 15)] = 1 << b;
  for (let t = k - 1; t >= -5; t--) dv[at(t)] = rotl(dv[at(t + 16)]!, 31) ^ dv[at(t + 13)]! ^ dv[at(t + 8)]! ^ dv[at(t + 2)]!;
  for (let t = k + 16; t < 80; t++) dv[at(t)] = rotl(dv[at(t - 3)]! ^ dv[at(t - 8)]! ^ dv[at(t - 14)]! ^ dv[at(t - 16)]!, 1);
  // A disturbance and the five corrections that cancel it.
  return Int32Array.from({ length: 80 }, (_, t) =>
    dv[at(t)]! ^ rotl(dv[at(t - 1)]!, 5) ^ dv[at(t - 2)]! ^ rotl(dv[at(t - 3)]!, 30) ^ rotl(dv[at(t - 4)]!, 30) ^ rotl(dv[at(t - 5)]!, 30));
}
const DIFFERENCES = VECTORS.map(messageDifference);

const constant = (t: number) => t < 20 ? 0x5a827999 : t < 40 ? 0x6ed9eba1 : t < 60 ? 0x8f1bbcdc : 0xca62c1d6;
const mix = (t: number, b: number, c: number, d: number) => t < 20 ? (b & c) | (~b & d) : t >= 40 && t < 60 ? (b & c) | (b & d) | (c & d) : b ^ c ^ d;

export class Sha1 {
  /** True once a block was half of a collision. */
  collision = false;
  private readonly h = Int32Array.of(0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0);
  private readonly w = new Int32Array(80);
  private readonly at58 = new Int32Array(5);
  private readonly at65 = new Int32Array(5);
  private readonly tail = new Uint8Array(64);
  private length = 0;

  update(bytes: Uint8Array): this {
    let at = 0;
    const held = this.length % 64;
    this.length += bytes.length;
    if (held) {
      at = Math.min(64 - held, bytes.length);
      this.tail.set(bytes.subarray(0, at), held);
      if (held + at < 64) return this;
      this.block(this.tail, 0);
    }
    for (; at + 64 <= bytes.length; at += 64) this.block(bytes, at);
    this.tail.set(bytes.subarray(at));
    return this;
  }

  /** The digest in hex. The hasher is spent. */
  digest(): string {
    const bits = this.length * 8, pad = new Uint8Array((this.length % 64 < 56 ? 64 : 128) - this.length % 64);
    pad[0] = 0x80;
    const view = new DataView(pad.buffer);
    view.setUint32(pad.length - 8, Math.floor(bits / 2 ** 32));
    view.setUint32(pad.length - 4, bits >>> 0);
    this.update(pad);
    return Array.from(this.h, (word) => (word >>> 0).toString(16).padStart(8, '0')).join('');
  }

  private block(bytes: Uint8Array, at: number): void {
    const { w, h } = this;
    let a = h[0]!, b = h[1]!, c = h[2]!, d = h[3]!, e = h[4]!, x = 0, t = 0;
    for (; t < 16; t++, at += 4) w[t] = bytes[at]! << 24 | bytes[at + 1]! << 16 | bytes[at + 2]! << 8 | bytes[at + 3]!;
    for (; t < 80; t++) { x = w[t - 3]! ^ w[t - 8]! ^ w[t - 14]! ^ w[t - 16]!; w[t] = x << 1 | x >>> 31; }
    // Kept to 32-bit integers at every sum: this is the loop a large upload spends its time in.
    for (t = 0; t < 20; t++) { x = ((((a << 5 | a >>> 27) + (d ^ (b & (c ^ d))) | 0) + e | 0) + 0x5a827999 | 0) + w[t]! | 0; e = d; d = c; c = b << 30 | b >>> 2; b = a; a = x; }
    for (; t < 40; t++) { x = ((((a << 5 | a >>> 27) + (b ^ c ^ d) | 0) + e | 0) + 0x6ed9eba1 | 0) + w[t]! | 0; e = d; d = c; c = b << 30 | b >>> 2; b = a; a = x; }
    for (; t < 60; t++) {
      if (t === 58) { const s = this.at58; s[0] = a; s[1] = b; s[2] = c; s[3] = d; s[4] = e; }
      x = ((((a << 5 | a >>> 27) + ((b & c) | (d & (b | c))) | 0) + e | 0) - 0x70e44324 | 0) + w[t]! | 0; e = d; d = c; c = b << 30 | b >>> 2; b = a; a = x;
    }
    for (; t < 80; t++) {
      if (t === 65) { const s = this.at65; s[0] = a; s[1] = b; s[2] = c; s[3] = d; s[4] = e; }
      x = ((((a << 5 | a >>> 27) + (b ^ c ^ d) | 0) + e | 0) - 0x359d3e2a | 0) + w[t]! | 0; e = d; d = c; c = b << 30 | b >>> 2; b = a; a = x;
    }
    h[0]! += a; h[1]! += b; h[2]! += c; h[3]! += d; h[4]! += e;
    const vectors = this.vectors();
    for (let v = 0; v < 32; v++) if (vectors >>> v & 1 && this.pairs(v)) this.collision = true;
  }

  /** The vectors whose conditions the block meets, as a mask: none for nineteen blocks in twenty. */
  private vectors(): number {
    const { w } = this;
    let left = -1;
    for (let i = 0; i < CONDITIONS.length; i += 6) {
      const vectors = CONDITIONS[i + 5]!;
      if (left & vectors && ((w[CONDITIONS[i]!]! >>> CONDITIONS[i + 1]! ^ w[CONDITIONS[i + 2]!]! >>> CONDITIONS[i + 3]!) & 1) !== CONDITIONS[i + 4]!) {
        left &= ~vectors;
        if (!left) return 0;
      }
    }
    return left;
  }

  /** Runs the block's other message, from a step where both have the same state, out to both ends: true when it takes
      some chaining value to the hash this block just gave. */
  private pairs(v: number): boolean {
    const difference = DIFFERENCES[v]!, from = VECTORS[v]![1] >= 50 ? 65 : 58, start = from === 58 ? this.at58 : this.at65;
    const word = (t: number) => this.w[t]! ^ difference[t]!;
    let [a, b, c, d, e] = start as unknown as [number, number, number, number, number];
    for (let t = from - 1; t >= 0; t--) {
      const before = rotl(c, 2);
      const was = a - (rotl(b, 5) + mix(t, before, d, e) + constant(t) + word(t) | 0) | 0;
      a = b; b = before; c = d; d = e; e = was;
    }
    const entry = [a, b, c, d, e];
    [a, b, c, d, e] = start as unknown as [number, number, number, number, number];
    for (let t = from; t < 80; t++) {
      const next = rotl(a, 5) + mix(t, b, c, d) + e + constant(t) + word(t) | 0;
      e = d; d = c; c = rotl(b, 30); b = a; a = next;
    }
    return [a, b, c, d, e].every((value, i) => (value + entry[i]! | 0) === this.h[i]);
  }
}
