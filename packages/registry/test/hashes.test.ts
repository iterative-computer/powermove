import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { Sha1 } from '../src/git/sha1';
import { Sha256 } from '../src/sha256';

const bytes = (length: number) => Uint8Array.from({ length }, (_, i) => (i * 31 + (i >> 8) * 7) & 255);
/** The first 320 bytes of the two files of https://shattered.io, which have one SHA-1. The second is the first with these bytes changed. */
const FIRST = Uint8Array.from(atob(
  'JVBERi0xLjMKJeLjz9MKCgoxIDAgb2JqCjw8L1dpZHRoIDIgMCBSL0hlaWdodCAzIDAgUi9UeXBlIDQgMCBSL1N1YnR5cGUgNSAwIFIvRmlsdGVyIDYg' +
  'MCBSL0NvbG9yU3BhY2UgNyAwIFIvTGVuZ3RoIDggMCBSL0JpdHNQZXJDb21wb25lbnQgOD4+CnN0cmVhbQr/2P/+ACRTSEEtMSBpcyBkZWFkISEhISGF' +
  'L+wJIzl1nDmxocY8TJfh//4Bc0bckWa2fhGPApq2IbJWD/nKZ8yox/hbqEx5AwwrPeIY+G2zqQkB1d9FwU8m/t+z3DjpasIv571yjw5FvOBG0jxXD+sU' +
  'E5i7VS71oKgr4zH+pIA3uLXXHw4zLt+TrDUA603cDezBqGR5DHgsdiFWYN0wl5HQa9CvP5jNpLxGKbE=',
), (c) => c.charCodeAt(0));
const SECOND = FIRST.slice();
for (const [at, value] of [[192, 127], [195, 147], [196, 166], [199, 1], [200, 59], [203, 170], [204, 29], [207, 11], [208, 69], [211, 214], [212, 136], [215, 75], [216, 140], [219, 31], [220, 224], [223, 246], [224, 20], [227, 177], [228, 105], [231, 197], [232, 107], [235, 83], [236, 10], [239, 183], [240, 96], [243, 114], [244, 114], [247, 173], [251, 73], [252, 4], [255, 194], [256, 48], [259, 233], [260, 212], [263, 171], [264, 225], [267, 188], [268, 148], [271, 53], [272, 66], [275, 45], [276, 152], [279, 15], [280, 42], [283, 195], [284, 127], [287, 20], [288, 231], [291, 15], [292, 44], [295, 116], [296, 205], [299, 48], [300, 90], [303, 100], [304, 97], [307, 137], [308, 96], [311, 191], [315, 168], [316, 4], [319, 161]] as const) SECOND[at] = value;

test('both hashes agree with the system, however the bytes arrive', () => {
  for (const length of [0, 1, 55, 56, 63, 64, 65, 119, 128, 1000, 70_001]) {
    const data = bytes(length), sha1 = new Sha1(), sha256 = new Sha256();
    for (let at = 0, step = 1; at < length; at += step, step = step * 3 % 257 + 1) { sha1.update(data.subarray(at, at + step)); sha256.update(data.subarray(at, at + step)); }
    expect(sha1.digest()).toBe(createHash('sha1').update(data).digest('hex'));
    expect(sha1.collision).toBe(false);
    expect(sha256.digest()).toBe(createHash('sha256').update(data).digest('hex'));
  }
});

test('SHA-256 goes on from a saved state', () => {
  const data = bytes(10_000), first = new Sha256().update(data.subarray(0, 6400));
  expect(new Sha256(first.state(), 6400).update(data.subarray(6400)).digest()).toBe(createHash('sha256').update(data).digest('hex'));
  expect(() => new Sha256().update(data.subarray(0, 65)).state()).toThrow();
});

test('each half of a SHA-1 collision is noticed, and ordinary bytes never are', () => {
  for (const half of [FIRST, SECOND]) {
    const sha1 = new Sha1().update(half);
    expect(sha1.digest()).toBe('f92d74e3874587aaf443d1db961d4e26dde13e9c');
    expect(sha1.collision).toBe(true);
  }
  expect(new Sha256().update(FIRST).digest()).not.toBe(new Sha256().update(SECOND).digest());
  const plain = new Sha1().update(bytes(1 << 20));
  plain.digest();
  expect(plain.collision).toBe(false);
});
