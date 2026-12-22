// node --test apps/native/crates/mcp/tests/geometry.test.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../src/script/geometry.js", import.meta.url), "utf8");
const makeGeometry = vm.runInNewContext(source + "\nmakeGeometry");
const g = makeGeometry();

test("signed fields combine, drill and round solids", () => {
  const a = g.sphere(1),
    b = g.translate(a, [1, 0, 0]);
  assert.ok(g.union(a, b)(1.5, 0, 0) < 0);
  assert.ok(g.intersect(a, b)(1.5, 0, 0) > 0);
  assert.ok(g.intersect(a, b)(0.5, 0, 0) < 0);
  const ring = g.subtract(g.bevel(g.cylinder(1, 1), 0.2), g.cylinder(0.3, 2), 0.05);
  assert.ok(ring(0, 0, 0) > 0 && ring(1.1, 0, 0) < 0 && ring(1.18, 0.68, 0) > 0);
  assert.throws(() => g.surface(a, [2, 2, 2]), /bounds/);
  assert.throws(() => g.surface(a, [3, 3, 3], 129), /integer/);
});

test("surface nets give a closed, outward-oriented sphere with shared edges", () => {
  const { positions, indices, normals } = g.surface(g.sphere(1), [3, 3, 3], [18, 20, 22]);
  const edges = new Map();
  for (let i = 0; i < indices.length; i += 3)
    for (let k = 0; k < 3; k++) {
      const a = indices[i + k],
        b = indices[i + ((k + 1) % 3)];
      const key = [Math.min(a, b), Math.max(a, b)].join("/");
      edges.set(key, (edges.get(key) ?? 0) + 1);
    }
  for (const count of edges.values()) assert.equal(count, 2);
  assert.equal(positions.length / 3 - edges.size + indices.length / 3, 2);
  for (let i = 0; i < positions.length; i += 3) {
    const n = normals.slice(i, i + 3),
      p = positions.slice(i, i + 3);
    assert.ok(Math.abs(Math.hypot(...n) - 1) < 1e-6);
    assert.ok(p.reduce((s, x, k) => s + x * n[k], 0) > 0.94);
  }
});

test("loft and sweep connect sections and preserve hard cap normals", () => {
  const points = [
    [0, 0, 0],
    [0, 1, 0],
    [0, 2, 0],
  ];
  const path = g.curve(points, 5);
  assert.equal(path.length, 11);
  const m = g.sweep(path, (u) => 1 + u, 8);
  assert.equal(m.indices.length / 3, 2 * 10 * 8 + 12);
  assert.equal(m.normals.at(-2), 1);
  assert.equal(m.normals.at(-26), -1);
  assert.throws(() => g.loft([points, points.slice(1)]), /ring sizes/);
  const loop = g.sweep(
    g.array(16, (_, u) => [Math.cos(u * 2 * Math.PI), 0, Math.sin(u * 2 * Math.PI)]),
    0.1,
    6,
    { closed: true },
  );
  assert.equal(loop.indices.length, 16 * 6 * 6);
});

test("subdivision interpolates attributes and displacement follows the normal", () => {
  const quad = {
    positions: [0, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0],
    indices: [0, 1, 2, 0, 2, 3],
    uvs: [0, 0, 1, 0, 1, 1, 0, 1],
  };
  const m = g.subdivide(g.paint(quad, ([x, y]) => [x, y, 1]));
  assert.equal(m.positions.length, 9 * 3);
  assert.equal(m.indices.length, 8 * 3);
  const moved = g.displace(m, ([x, y]) => x * y);
  for (let i = 0; i < 9; i++) {
    const [x, y, z] = moved.positions.slice(i * 3, i * 3 + 3);
    assert.equal(z, x * y);
    assert.equal(m.colors[i * 3], m.uvs[i * 2]);
  }
  assert.equal(quad.positions.length, 12);
  assert.throws(() => g.subdivide(m, 7), /exceeds/);
});

test("procedural tints are bounded and repeatable, and tracks reject duplicate times", () => {
  const m = g.surface(g.box([1, 1, 1], 0.1), [2, 2, 2], 10);
  for (const kind of ["wood", "metal", "marble", "fabric"]) {
    const colors = g.pattern(m, kind).colors;
    assert.deepEqual(colors, g.pattern(m, kind).colors);
    assert.ok(new Set(colors).size > 8);
    assert.ok(colors.every((c) => c >= 0 && c <= 1));
  }
  assert.notEqual(g.noise(1, 2, 3, 4), g.noise(1, 2, 3, 5));
  assert.throws(() => g.track([0, 0], (t) => t), /increase/);
  assert.throws(() => g.paint(m, () => [0, 0, NaN]), /finite/);
});

test("a shape may end in a point", () => {
  const cone = g.loft([
    g.array(8, (_, u) => [Math.cos(u * 2 * Math.PI), 0, Math.sin(u * 2 * Math.PI)]),
    g.array(8, () => [0, 1, 0]),
  ]);
  for (let i = 0; i < cone.normals.length; i += 3)
    assert.ok(Math.abs(Math.hypot(...cone.normals.slice(i, i + 3)) - 1) < 1e-9);
  assert.throws(() => g.normals({ positions: [0, 0, 0, 1, 0, 0, 2, 0, 0], indices: [0, 1, 2] }), /degenerate/);
});

test("a closed sweep that leaves its plane meets itself without a pinch", () => {
  const n = 120,
    sides = 8;
  const knot = g.array(n, (_, u) => {
    const t = u * 2 * Math.PI;
    return [Math.sin(t) + 2 * Math.sin(2 * t), Math.cos(t) - 2 * Math.cos(2 * t), -Math.sin(3 * t)];
  });
  const { positions } = g.sweep(knot, 0.2, sides, { closed: true });
  // How far the spoke to one side turns between neighbouring rings.
  const spoke = (ring, side) =>
    positions.slice((ring * sides + side) * 3).slice(0, 3).map((x, k) => x - knot[ring][k]);
  for (let i = 0; i < n; i++) {
    const a = spoke(i, 0),
      b = spoke((i + 1) % n, 0);
    assert.ok(Math.hypot(...a.map((x, k) => x - b[k])) < 0.05, `ring ${i}`);
  }
});
