import type { Ink } from '@powermove/registry/wire';
type Stroke = Ink[number];
/** A stroke as a smooth line, in a picture 1000 wide. One point is a tap, and a dot. */
export const line = (stroke: Stroke, ratio: number) => {
  const p = stroke.map(([x, y]) => [x * 1000, (y * 1000) / ratio] as const), f = (n: number) => n.toFixed(1), first = p[0];
  if (!first) return '';
  let d = `M${f(first[0])} ${f(first[1])}`;
  if (p.length === 1) return `${d}l.01 0`;
  for (let i = 1; i < p.length - 1; i++) { const [x, y] = p[i]!, [nx, ny] = p[i + 1]!; d += `Q${f(x)} ${f(y)} ${f((x + nx) / 2)} ${f((y + ny) / 2)}`; }
  const [x, y] = p[p.length - 1]!;
  return `${d}L${f(x)} ${f(y)}`;
};
