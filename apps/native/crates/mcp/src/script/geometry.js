// Pure geometry runs in the same bounded script isolate as the calling agent.
// The only host capability is the composition-scoped, undoable edit_3d call.
function makeGeometry(edit) {
  const { abs, atan2, cos, sin, min, max, hypot, PI } = Math;
  const check = (condition, message) => {
    if (!condition) throw new Error("pm.geometry: " + message);
  };
  const finite = (x) => {
    check(Number.isFinite(x), "expected a finite number");
    return x;
  };
  const integer = (x, lo, hi) => {
    check(Number.isInteger(x) && x >= lo && x <= hi, "expected an integer in " + lo + "…" + hi);
    return x;
  };
  const vec = (p) => {
    check(p?.length === 3 && p.every(Number.isFinite), "expected a finite xyz triple");
    return p;
  };
  const add = (a, b) => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
  const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
  const mul = (a, s) => [a[0] * s, a[1] * s, a[2] * s];
  const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  const cross = ([a, b, c], [x, y, z]) => [b * z - c * y, c * x - a * z, a * y - b * x];
  const unit = (a) => {
    const d = hypot(...a);
    check(d > 1e-12, "zero direction or degenerate geometry");
    return mul(a, 1 / d);
  };
  const point = (m, i) => m.positions.slice(i * 3, i * 3 + 3);
  const empty = () => ({ positions: [], indices: [] });
  const budget = (points, faces) =>
    check(points <= 100000 && faces <= 100000, "mesh exceeds 100k vertices or triangles");
  function validate(m) {
    const n = m.positions.length / 3,
      f = m.indices.length / 3;
    integer(n, 3, 100000);
    integer(f, 1, 100000);
    check(
      m.positions.every((x) => Number.isFinite(x) && abs(x) <= 100000),
      "invalid vertex",
    );
    check(
      m.indices.every((i) => Number.isInteger(i) && i >= 0 && i < n),
      "invalid face",
    );
    for (const [key, width, lo, hi] of [
      ["colors", 3, 0, 1],
      ["normals", 3, -1, 1],
      ["uvs", 2, -100000, 100000],
    ]) {
      const a = m[key];
      if (a !== undefined)
        check(
          a.length === n * width && a.every((x) => x >= lo && x <= hi && Number.isFinite(x)),
          "invalid " + key,
        );
    }
    return m;
  }
  function normals(m) {
    validate(m);
    const sums = Array.from({ length: m.positions.length / 3 }, () => [0, 0, 0]);
    for (let t = 0; t < m.indices.length; t += 3) {
      const [a, b, c] = m.indices.slice(t, t + 3),
        p = point(m, a);
      const v = cross(sub(point(m, b), p), sub(point(m, c), p));
      for (const i of [a, b, c]) sums[i] = add(sums[i], v);
    }
    check(
      sums.some((v) => hypot(...v) > 1e-12),
      "degenerate geometry",
    );
    // A cone's tip or an unused vertex spans no area. Any unit normal does.
    return {
      ...m,
      normals: sums.flatMap((v) =>
        hypot(...v) > 1e-12 ? unit(v).map((x) => max(-1, min(1, x))) : [0, 1, 0],
      ),
    };
  }

  // Negative inside. A rounded union blends distances only within the fillet.
  function sphere(radius) {
    check(finite(radius) > 0, "positive radius required");
    return (x, y, z) => hypot(x, y, z) - radius;
  }
  function box(size, r = 0) {
    const [a, b, c] = vec(size).map((x) => x / 2);
    check(finite(r) >= 0 && min(a, b, c) > r, "invalid box dimensions or bevel");
    return (x, y, z) => {
      x = abs(x) - a + r;
      y = abs(y) - b + r;
      z = abs(z) - c + r;
      return hypot(max(0, x), max(0, y), max(0, z)) + min(0, max(x, y, z)) - r;
    };
  }
  function cylinder(radius, height) {
    check(finite(radius) > 0 && finite(height) > 0, "invalid cylinder dimensions");
    return (x, y, z) => {
      const a = hypot(x, z) - radius,
        b = abs(y) - height / 2;
      return min(0, max(a, b)) + hypot(max(0, a), max(0, b));
    };
  }
  function translate(field, offset) {
    const [a, b, c] = vec(offset);
    return (x, y, z) => field(x - a, y - b, z - c);
  }
  function union(a, b, round = 0) {
    check(finite(round) >= 0, "negative fillet");
    return (x, y, z) => {
      const l = a(x, y, z),
        r = b(x, y, z);
      return min(l, r) - (round ? max(0, round - abs(l - r)) ** 2 / (4 * round) : 0);
    };
  }
  const invert = (a) => (x, y, z) => -a(x, y, z);
  const intersect = (a, b, r) => invert(union(invert(a), invert(b), r));
  const subtract = (a, b, r) => intersect(a, invert(b), r);
  function bevel(field, radius) {
    check(finite(radius) > 0, "positive bevel required");
    return (x, y, z) => field(x, y, z) - radius;
  }

  // Surface nets. Each crossing cell owns one vertex. Each crossing lattice
  // edge owns one quad joining the four incident cells in cyclic axis order.
  function surface(field, size, resolution = 32) {
    const step = vec(size).map((s, i) => {
      check(s > 0, "positive bounds required");
      return s / integer(Array.isArray(resolution) ? resolution[i] : resolution, 3, 128);
    });
    const [nx, ny, nz] = size.map((s, i) => Math.round(s / step[i]) + 1);
    const stride = [1, nx, nx * ny],
      length = nx * ny * nz;
    const samples = new Float64Array(length),
      ids = new Int32Array(length).fill(-1);
    const mesh = empty();
    const offsets = Array.from({ length: 8 }, (_, c) => (c & 1) + ((c >> 1) & 1) * nx + (c >> 2) * nx * ny);
    for (let z = 0; z < nz; z++)
      for (let y = 0; y < ny; y++)
        for (let x = 0; x < nx; x++) {
          const i = x + nx * (y + ny * z);
          const d = finite(
            field(x * step[0] - size[0] / 2, y * step[1] - size[1] / 2, z * step[2] - size[2] / 2),
          );
          if (!x || !y || !z || x === nx - 1 || y === ny - 1 || z === nz - 1)
            check(d > 0, "increase surface bounds to enclose field");
          samples[i] = d === 0 ? 1e-9 : d;
        }
    for (let z = 0; z < nz - 1; z++)
      for (let y = 0; y < ny - 1; y++)
        for (let x = 0; x < nx - 1; x++) {
          const i = x + nx * (y + ny * z);
          let mask = 0;
          for (let c = 0; c < 8; c++) if (samples[i + offsets[c]] < 0) mask |= 1 << c;
          if (mask === 0 || mask === 255) continue;
          const sum = [0, 0, 0];
          let hits = 0;
          for (let c = 0; c < 8; c++)
            for (let a = 0; a < 3; a++) {
              if (c & (1 << a)) continue;
              const j = i + offsets[c],
                u = samples[j],
                v = samples[j + stride[a]];
              if (u < 0 === v < 0) continue;
              hits++;
              sum[0] += c & 1;
              sum[1] += (c >> 1) & 1;
              sum[2] += c >> 2;
              sum[a] += u / (u - v);
            }
          ids[i] = mesh.positions.length / 3;
          mesh.positions.push(...[x, y, z].map((k, a) => (k + sum[a] / hits) * step[a] - size[a] / 2));
          for (let a = 0; a < 3; a++) {
            if (samples[i] < 0 === samples[i + stride[a]] < 0) continue;
            const u = stride[(a + 1) % 3],
              v = stride[(a + 2) % 3];
            const quad = [ids[i], ids[i - u], ids[i - u - v], ids[i - v]];
            if (samples[i] > 0) quad.reverse();
            const [p, q, r, s] = quad;
            mesh.indices.push(p, q, r, p, r, s);
          }
          budget(ids[i] + 1, mesh.indices.length / 3);
        }
    check(mesh.indices.length, "empty surface, check field or increase resolution");
    return normals(mesh);
  }

  // Catmull-Rom with interpolated endpoints.
  function curve(points, steps = 8) {
    integer(steps, 1, 1024);
    integer(points.length, 2, 10000);
    check((points.length - 1) * steps < 100000, "curve too long");
    points.forEach(vec);
    const path = [];
    for (let i = 0; i < points.length - 1; i++) {
      const a = points[max(0, i - 1)],
        b = points[i],
        c = points[i + 1],
        d = points[min(points.length - 1, i + 2)];
      for (let k = 0; k < steps; k++) {
        const t = k / steps;
        path.push(
          b.map(
            (x, j) =>
              x +
              0.5 *
                t *
                (c[j] -
                  a[j] +
                  t * (2 * a[j] - 5 * x + 4 * c[j] - d[j] + t * (3 * x - 3 * c[j] + d[j] - a[j]))),
          ),
        );
      }
    }
    return path.concat([points.at(-1)]);
  }
  function loft(rings, { caps = true, closed = false } = {}) {
    const rows = integer(rings.length, closed ? 3 : 2, 50000),
      cols = integer(rings[0].length, 3, 50000);
    const cap = caps && !closed,
      spans = closed ? rows : rows - 1;
    budget(rows * cols + (cap ? 2 * cols : 0), 2 * cols * spans + (cap ? 2 * (cols - 2) : 0));
    const m = empty();
    for (const ring of rings) {
      check(ring.length === cols, "loft ring sizes differ");
      for (const p of ring) m.positions.push(...vec(p));
    }
    for (let j = 0; j < spans; j++)
      for (let k = 0; k < cols; k++) {
        const a = j * cols,
          b = ((j + 1) % rows) * cols,
          l = (k + 1) % cols;
        m.indices.push(a + k, a + l, b + l, a + k, b + l, b + k);
      }
    if (cap)
      for (const end of [false, true]) {
        const offset = m.positions.length / 3;
        for (const p of rings[end ? rows - 1 : 0]) m.positions.push(...p);
        for (let i = 1; i < cols - 1; i++)
          m.indices.push(offset, offset + i + (end ? 0 : 1), offset + i + (end ? 1 : 0));
      }
    return normals(m);
  }
  function sweep(path, radius, sides = 12, options = {}) {
    integer(sides, 3, 512);
    integer(path.length, 2, 50000);
    budget(path.length * sides, 2 * (path.length - 1) * sides);
    path.forEach(vec);
    const closed = !!options.closed,
      n = path.length;
    let u;
    const frames = path.map((_, i) => {
      const t = unit(
        sub(path[closed ? (i + 1) % n : min(n - 1, i + 1)], path[closed ? (i + n - 1) % n : max(0, i - 1)]),
      );
      if (!u || abs(dot(u, t)) > 0.99999) u = abs(t[1]) < 0.9 ? [0, 1, 0] : [1, 0, 0];
      u = unit(sub(u, mul(t, dot(t, u))));
      return { u, v: cross(t, u) };
    });
    // Carried once around a loop that leaves its plane, the frame comes back
    // rotated. Spread that turn along the loop so its ends meet.
    const last = frames[n - 1].u;
    const turn = closed ? atan2(dot(last, frames[0].v), dot(last, frames[0].u)) / n : 0;
    const rings = path.map((p, i) => {
      const { u, v } = frames[i];
      const r = finite(typeof radius === "function" ? radius(i / (n - 1), i) : radius);
      check(r > 0, "positive sweep radius required");
      return Array.from({ length: sides }, (_, j) => {
        const a = (2 * PI * j) / sides - i * turn;
        return add(p, add(mul(u, r * cos(a)), mul(v, r * sin(a))));
      });
    });
    return loft(rings, options);
  }
  // Split shared edges once, keeping attribute seams and boundary vertices.
  function subdivide(mesh, levels = 1, smooth = 0) {
    integer(levels, 0, 7);
    check(finite(smooth) >= 0 && smooth <= 1, "smooth must be in 0…1");
    let m = validate(mesh);
    for (let pass = 0; pass < levels; pass++) {
      budget(m.positions.length / 3, (m.indices.length * 4) / 3);
      const next = empty(),
        edges = new Map(),
        neighbours = new Map();
      const attrs = [
        ["positions", 3],
        ["uvs", 2],
        ["colors", 3],
      ].filter(([k]) => m[k]);
      for (const [k] of attrs) next[k] = m[k].slice();
      function edge(a, b) {
        const key = min(a, b) * 100000 + max(a, b),
          prior = edges.get(key);
        if (prior) {
          prior.count++;
          return prior.id;
        }
        const id = next.positions.length / 3;
        budget(id + 1, 0);
        edges.set(key, { id, count: 1, a, b });
        for (const [k, size] of attrs)
          for (let j = 0; j < size; j++) next[k].push((m[k][a * size + j] + m[k][b * size + j]) / 2);
        return id;
      }
      for (let i = 0; i < m.indices.length; i += 3) {
        const [a, b, c] = m.indices.slice(i, i + 3),
          ab = edge(a, b),
          bc = edge(b, c),
          ca = edge(c, a);
        next.indices.push(a, ab, ca, b, bc, ab, c, ca, bc, ab, bc, ca);
      }
      if (smooth) {
        const boundary = new Set();
        for (const { a, b, id, count } of edges.values())
          if (count !== 2) for (const v of [a, b, id]) boundary.add(v);
        for (let t = 0; t < next.indices.length; t += 3)
          for (let k = 0; k < 3; k++) {
            const a = next.indices[t + k],
              b = next.indices[t + ((k + 1) % 3)];
            if (!neighbours.has(a)) neighbours.set(a, []);
            neighbours.get(a).push(b);
          }
        const positions = next.positions.slice();
        for (const [i, adj] of neighbours)
          if (!boundary.has(i)) {
            const mean = mul(
              adj.reduce((s, j) => add(s, point(next, j)), [0, 0, 0]),
              1 / adj.length,
            );
            const p = add(mul(point(next, i), 1 - smooth), mul(mean, smooth));
            for (let k = 0; k < 3; k++) positions[3 * i + k] = p[k];
          }
        next.positions = positions;
      }
      m = normals(next);
    }
    return m;
  }
  function deform(m, fn) {
    validate(m);
    const positions = [];
    for (let i = 0; i < m.positions.length / 3; i++) positions.push(...vec(fn(point(m, i), i)));
    return normals({ ...m, positions });
  }
  // Local Y is the longitudinal axis. Rates are radians per scene unit.
  const twist = (m, rate) =>
    deform(m, ([x, y, z]) => [
      x * cos(rate * y) + z * sin(rate * y),
      y,
      z * cos(rate * y) - x * sin(rate * y),
    ]);
  const taper = (m, rate) => deform(m, ([x, y, z]) => [x * (1 + rate * y), y, z * (1 + rate * y)]);
  const bend = (m, rate) =>
    deform(m, ([x, y, z]) =>
      !rate
        ? [x, y, z]
        : [x * cos(rate * y) + (2 * sin((rate * y) / 2) ** 2) / rate, (1 / rate - x) * sin(rate * y), z],
    );

  // Seeded, continuous value noise with cubic interpolation.
  function noise(x, y, z, seed = 0) {
    function hash(i, j, k) {
      let h = Math.imul(i, 0x1f123bb5) ^ Math.imul(j, 0x05491333) ^ Math.imul(k, 0x6c8e9cf5) ^ seed;
      h = Math.imul(h ^ (h >>> 16), 0x7feb352d);
      h = Math.imul(h ^ (h >>> 15), 0x846ca68b);
      return ((h ^ (h >>> 16)) >>> 0) / 2147483648 - 1;
    }
    const i = Math.floor(x),
      j = Math.floor(y),
      k = Math.floor(z);
    const fade = (t) => t * t * (3 - 2 * t),
      mix = (a, b, t) => a + t * (b - a);
    const u = fade(x - i),
      v = fade(y - j),
      w = fade(z - k);
    const row = (b, c) => mix(hash(i, b, c), hash(i + 1, b, c), u);
    const plane = (c) => mix(row(j, c), row(j + 1, c), v);
    return mix(plane(k), plane(k + 1), w);
  }
  function displace(mesh, height) {
    const m = mesh.normals ? validate(mesh) : normals(mesh);
    return deform(m, (p, i) => add(p, mul(m.normals.slice(3 * i, 3 * i + 3), finite(height(p, i)))));
  }
  function paint(m, fn) {
    validate(m);
    const colors = [];
    for (let i = 0; i < m.positions.length / 3; i++) colors.push(...vec(fn(point(m, i), i)));
    return validate({ ...m, colors });
  }
  function pattern(mesh, kind, { scale = 1, seed = 1, low = [0.08, 0.08, 0.08], high = [1, 1, 1] } = {}) {
    vec(low);
    vec(high);
    check(finite(scale) > 0, "positive pattern scale required");
    const patterns = {
      wood: (x, y, z, n) => 0.5 + 0.5 * sin(24 * hypot(x, z) + 5 * n + sin(y)),
      marble: (x, y, z, n) => 1 - abs(sin(4 * x + 3 * z + 6 * n)) ** 10,
      fabric: (x, y, z) => 0.5 + 0.25 * (cos(23 * x + 5 * y) + cos(23 * z - 15 * y)),
      metal: (x, y, z, n) => max(0, min(1, 0.55 + n + noise(x * 4, y * 24, z * 4, seed) * 0.18)),
    };
    check(Object.hasOwn(patterns, kind), "unknown pattern");
    return paint(mesh, (p) => {
      const [x, y, z] = mul(p, scale);
      const n = noise(x, y, z, seed) + 0.35 * noise(x * 3, y * 3, z * 3, seed + 1);
      const t = patterns[kind](x, y, z, n);
      return low.map((a, i) => a * (1 - t) + high[i] * t);
    });
  }

  function array(count, fn) {
    return Array.from({ length: integer(count, 1, 100000) }, (_, i) => fn(i, i / count));
  }
  function radial(count, radius) {
    return array(count, (_, u) => ({
      x: radius * sin(2 * PI * u),
      z: radius * cos(2 * PI * u),
      ry: 360 * u,
    }));
  }
  function track(times, fn) {
    integer(times.length, 1, 2400);
    const kf = times.map((t, i) => {
      check(i === 0 || t > times[i - 1], "time samples must increase");
      return { t: finite(t), v: finite(fn(t, i)), ease: "linear" };
    });
    return { v: kf[0].v, kf, expr: null };
  }
  async function create(mesh, { name, id, p, material } = {}) {
    validate(mesh);
    const result = await edit({
      operation: "add_object",
      id,
      name,
      object: { source: { mesh }, p, material },
    });
    return result.result.id;
  }
  async function instances(mesh, count, options) {
    integer(count, 1, 1000);
    const ids = [];
    for (let i = 0; i < count; i++) ids.push(await create(mesh, options(i, i / count)));
    return ids;
  }
  async function replace(target, mesh) {
    await edit({ operation: "update_object", target, patch: { source: { mesh: validate(mesh) } } });
  }
  return {
    sphere,
    box,
    cylinder,
    translate,
    union,
    intersect,
    subtract,
    bevel,
    surface,
    curve,
    loft,
    sweep,
    normals,
    subdivide,
    deform,
    twist,
    taper,
    bend,
    noise,
    displace,
    paint,
    pattern,
    array,
    radial,
    track,
    create,
    instances,
    replace,
  };
}
