/* A look at a video before a client's browser gets it: H.264 in an MP4 whose index comes before its pictures, of the size and
   length that were said. Only the index is read, in pieces, and of the long tables in it only where they are. */

export interface Look { width: number; height: number; frames: number; /** Seconds. */ duration: number; /** Seconds from the shortest to the longest a frame is shown, but for the last. */ steady: number; tick: number; audio: boolean }
/** Reads a stretch of the file. */
export type Reader = (offset: number, length: number) => Promise<Uint8Array>;
class Bad extends Error {}
const PIECE = 256 * 1024;
/** Boxes looked at, and entries of the table of durations: a file that needs more isn't one the app made. */
const BOXES = 2000, ENTRIES = 1_000_000;

interface Box { type: string; at: number; end: number }

/** What the file is, or null when it isn't such a one. */
export async function lookAt(read: Reader, size: number): Promise<Look | null> {
  let start = 0, held: Uint8Array = new Uint8Array(0), seen = 0;
  const view = async (at: number, length: number): Promise<DataView> => {
    if (at < 0 || length < 0 || at + length > size || length > PIECE) throw new Bad();
    if (at < start || at + length > start + held.length) { held = await read(at, Math.min(PIECE, size - at)); start = at; if (held.length < length) throw new Bad(); }
    return new DataView(held.buffer, held.byteOffset + at - start, length);
  };
  const name = (from: DataView, at: number) => String.fromCharCode(from.getUint8(at), from.getUint8(at + 1), from.getUint8(at + 2), from.getUint8(at + 3));
  /** The boxes from `at` to `end`. */
  async function* boxes(at: number, end: number): AsyncGenerator<Box> {
    while (at + 8 <= end) {
      if (++seen > BOXES) throw new Bad();
      const head = await view(at, 8), type = name(head, 4);
      let length = head.getUint32(0), inside = at + 8;
      if (length === 1) { const long = await view(at + 8, 8); length = long.getUint32(0) * 2 ** 32 + long.getUint32(4); inside += 8; } else if (length === 0) length = end - at;
      if (length < inside - at || at + length > end) throw new Bad();
      yield { type, at: inside, end: at + length };
      at += length;
    }
  }
  const find = async (within: Box, ...path: string[]): Promise<Box | null> => {
    let box: Box | null = within;
    for (const type of path) { let next: Box | null = null; for await (const one of boxes(box.at, box.end)) if (one.type === type) { next = one; break; } if (!next) return null; box = next; }
    return box;
  };
  const need = async (within: Box, ...path: string[]): Promise<Box> => { const box = await find(within, ...path); if (!box) throw new Bad(); return box; };

  try {
    let moov: Box | null = null, first = true;
    for await (const box of boxes(0, size)) {
      if (first && box.type !== 'ftyp') return null;
      first = false;
      if (box.type === 'moov') { moov = box; break; }
      // Its pictures first: a browser would have to load the end before it can start.
      if (box.type === 'mdat' || box.type === 'moof') return null;
    }
    if (!moov || await find(moov, 'mvex')) return null;
    let film: Omit<Look, 'audio'> | null = null, audio = false;
    for await (const trak of boxes(moov.at, moov.end)) {
      if (trak.type !== 'trak') continue;
      const media = await need(trak, 'mdia'), handler = name(await view((await need(media, 'hdlr')).at + 8, 4), 0);
      if (handler !== 'vide' && handler !== 'soun') continue;
      const table = await need(media, 'minf', 'stbl'), described = await need(table, 'stsd');
      if ((await view(described.at + 4, 4)).getUint32(0) !== 1) return null;
      const [entry] = [(await boxes(described.at + 8, described.end).next()).value as Box | undefined];
      if (handler === 'soun') { if (audio || entry?.type !== 'mp4a') return null; audio = true; continue; }
      // `avc3` keeps what a decoder needs among the pictures, where a browser may not look for it.
      if (film || entry?.type !== 'avc1' || !await find({ ...entry, at: entry.at + 78 }, 'avcC')) return null;
      const shape = await view(entry.at + 24, 4), header = await need(media, 'mdhd'), long = (await view(header.at, 1)).getUint8(0) === 1;
      const scale = (await view(header.at + (long ? 20 : 12), 4)).getUint32(0);
      const place = await need(trak, 'tkhd'), matrix = await view(place.at + ((await view(place.at, 1)).getUint8(0) === 1 ? 52 : 40), 36);
      // Turned or mirrored, it would be another size than it says.
      if (![0x10000, 0, 0, 0, 0x10000].every((value, i) => matrix.getInt32([0, 4, 8, 12, 16][i]!) === value) || !scale) return null;
      const times = await need(table, 'stts'), entries = (await view(times.at + 4, 4)).getUint32(0);
      if (!entries || entries > ENTRIES) return null;
      let frames = 0, ticks = 0, least = Infinity, most = 0;
      for (let i = 0; i < entries; i++) {
        const row = await view(times.at + 8 + i * 8, 8), count = row.getUint32(0), delta = row.getUint32(4);
        frames += count; ticks += count * delta;
        if (count > (i === entries - 1 ? 1 : 0)) { least = Math.min(least, delta); most = Math.max(most, delta); }
      }
      const sizes = await need(table, 'stsz');
      if ((await view(sizes.at + 8, 4)).getUint32(0) !== frames) return null;
      film = { width: shape.getUint16(0), height: shape.getUint16(2), frames, duration: ticks / scale, steady: most ? (most - least) / scale : 0, tick: 1 / scale };
    }
    return film && { ...film, audio };
  } catch (error) { if (error instanceof Bad) return null; throw error; }
}

/** Whether a file is the one that was announced. */
export function isAs(look: Look, said: { width: number; height: number; frames: number; rateNum: number; rateDen: number; audio: boolean }): boolean {
  const frame = said.rateDen / said.rateNum;
  // Each frame a tick longer or shorter is how a clock that doesn't divide by the rate keeps to it.
  return look.width === said.width && look.height === said.height && look.frames === said.frames && look.audio === said.audio && look.steady <= look.tick * 1.5 && Math.abs(look.duration - said.frames * frame) <= frame;
}
