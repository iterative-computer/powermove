// Run as one run_script body in an empty 10 second, 16:9 composition.
const g = pm.geometry;
const { PI, sin, cos, pow, min, max } = Math;
const tau = 2 * PI;
const times = g.array(81, (i) => i / 8);
const animate = (f: (t: number) => number) => g.track(times, f);
const rise = (t: number, a: number, b: number) => {
  const u = min(1, max(0, (t - a) / (b - a)));
  return u * u * (3 - 2 * u);
};
const golden = { p: { color: "#FFBF60", metalness: 0.92, roughness: 0.21, clearcoat: 0.28 } };
const brass = { p: { color: "#E98335", metalness: 0.86, roughness: 0.29 } };
const ivory = { p: { color: "#FFF2CE", roughness: 0.25, metalness: 0.18, clearcoat: 0.65 } };
const lacquer = { p: { color: "#03565D", metalness: 0.55, roughness: 0.25, clearcoat: 0.8 } };
const light = { p: { color: "#FFCF75", emissive: "#FFA435", emissiveIntensity: 2.2, roughness: 0.25 } };
const part = (name: string, source: JsonObject, material: JsonObject, p: pm.geometry.Pose = {}) =>
  pm.scene3d.edit({ operation: "add_object", name, object: { source, material, p } });
const ring = (name: string, radius: number, tube: number, y: number, material = golden) =>
  part(name, { primitive: "torus", parameters: { radius, tube, segments: 96 } }, material, { rx: 90, y });
const ball = (radius: number) => ({ primitive: "sphere", parameters: { radius, segments: 48 } });
const opening = (t: number) => rise(t, 0.6, 4.8);
const lift = (t: number) => rise(t, 2.4, 6.4);
const clock = (t: number) => 16 * t + 66 * rise(t, 3, 7.8);
const heart = (t: number) => 0.53 + 1.17 * lift(t) + 0.11 * sin(2 * t) * lift(t);

// The moving camera starts at petal height, passes overhead and settles low.
const az = (t: number) => -0.52 + 1.9 * rise(t, 0, 10);
const elevation = (t: number) => 0.33 + 1.09 * rise(t, 0.6, 5.4) - 1.03 * rise(t, 5.4, 10);
const distance = (t: number) =>
  5.8 + 4.9 * rise(t, 0.4, 4.9) - 1.25 * rise(t, 5.2, 8.7) + 0.5 * rise(t, 8.7, 10);
const aim = (t: number) => 1.1 - 0.94 * rise(t, 0, 4.6) + 0.64 * rise(t, 5, 9.8);
await pm.scene3d.edit({
  operation: "add_camera",
  id: "lens",
  name: "Solar arc",
  camera: {
    autoOrient: "target",
    p: {
      x: animate((t) => distance(t) * sin(az(t)) * cos(elevation(t))),
      y: animate((t) => aim(t) + distance(t) * sin(elevation(t))),
      z: animate((t) => distance(t) * cos(az(t)) * cos(elevation(t))),
      targetY: animate(aim),
      fov: 36,
    },
  },
});
await pm.scene3d.edit({
  operation: "set_environment",
  target: "lens",
  patch: { background: "#061315", p: { ambient: 0.24, ambientColor: "#C0DBE1", exposure: 1.04 } },
});
for (const [name, x, y, z, width, height, intensity, color] of [
  ["Dawn", -4, 6, 3, 5, 4, 7.6, "#FFE4CC"],
  ["Sky", 4, 4, -3, 2, 6, 8, "#BCF9FF"],
  ["Edge", -3, 1, -4, 4, 1, 10, "#FF9F47"],
  ["Silk", 3, 2, 5, 3, 4, 2.8, "#FFF7D8"],
] as const)
  await pm.scene3d.edit({
    operation: "add_light",
    name,
    light: { type: "area", p: { x, y, z, width, height, intensity, color } },
  });

// A layered enamel and brass movement. The large disk catches the moving shadows.
const disk = (radius: number, height: number) => ({
  primitive: "cylinder",
  parameters: { radiusTop: radius, radiusBottom: radius, height, segments: 96 },
});
await part(
  "Night stage",
  disk(450, 0.2),
  { p: { color: "#032632", metalness: 0.32, roughness: 0.55 } },
  { y: -0.83 },
);
await part("Obsidian foot", disk(1.55, 0.29), lacquer, { y: -0.565 });
await part("Spindle", disk(0.88, 0.39), brass, { y: -0.265 });
await ring("Lower lip", 1.53, 0.042, -0.45);
await ring("Inlay", 1.25, 0.018, -0.414);
await ring("Dial", 2.81, 0.011, -0.71);
await ring("Dial inner", 2.74, 0.006, -0.71);
await ring("Dial outer", 3.6, 0.01, -0.71);
await part("Sapphire bezel", disk(1.17, 0.19), lacquer, { y: -0.19 });
await ring("Bezel rim", 1.17, 0.033, -0.1);
await ring("Mainspring", 0.91, 0.032, 0.017);

// Minute divisions share one mesh so the dial rotates as a single part.
const ticks: pm.geometry.Mesh = { positions: [], indices: [] };
for (const [i, a] of g.radial(120, 3.18).entries()) {
  const h = i % 10 === 0 ? 0.33 : i % 5 === 0 ? 0.19 : 0.074,
    w = i % 10 === 0 ? 0.048 : 0.019;
  const j = ticks.positions.length / 3;
  for (const [u, v] of [
    [-1, -1],
    [-1, 1],
    [1, 1],
    [1, -1],
  ]) {
    const r = 3.24 + (v * h) / 2;
    ticks.positions.push((a.x * r + (a.z * u * w) / 2) / 3.18, 0, (a.z * r - (a.x * u * w) / 2) / 3.18);
  }
  ticks.indices.push(j, j + 1, j + 2, j, j + 2, j + 3);
}
await g.create(g.normals(ticks), {
  name: "Minute index",
  material: golden,
  p: { y: -0.718, ry: animate((t) => -clock(t) / 5) },
});
await ring("Minute track", 3.09, 0.009, -0.709);
await ring("Minute track outer", 3.41, 0.009, -0.709);

// Walnut veneer with a turned profile and vertical grain.
const veneer = g.loft(
  g.array(10, (i) =>
    g.array(96, (_, u): pm.geometry.Vec => {
      const r = 1.556 + 0.024 * sin((PI * i) / 9);
      return [r * sin(tau * u), i * 0.022, r * cos(tau * u)];
    }),
  ),
  { caps: false },
);
await g.create(
  g.pattern(veneer, "wood", { scale: 1.3, low: [0.07, 0.012, 0.01], high: [0.67, 0.25, 0.065] }),
  {
    name: "Walnut undercut",
    material: { p: { color: "#FFE4B4", roughness: 0.32, clearcoat: 0.5 } },
    p: { y: -0.686 },
  },
);

// Each leaf is a tapered, curved, twisted loft. Local Y points toward its tip.
function leaf(length: number, width: number, turn: number) {
  const rings = g.array(13, (i) => {
    const u = i / 12;
    const w = 0.024 + width * pow(sin(PI * u), 0.78) * (0.68 + 0.7 * u);
    return g.array(10, (_, v): pm.geometry.Vec => {
      const x = w * cos(tau * v);
      return [x, length * u, (0.024 + 0.055 * sin(PI * u)) * sin(tau * v) + 0.54 * x * x];
    });
  });
  const blade = g.loft(rings);
  const shaped = g.bend(g.twist(g.taper(blade, -0.055), turn), 0.045);
  return g.deform(shaped, ([x, y, z]) => [x, y, z + (length > 2 ? 0.79 : 0.5) - 0.092 * y * y]);
}
const outer = g.paint(leaf(2.34, 0.39, 0.27), ([x, y, z], i) => [
  1,
  0.022 + 0.4 * pow(y / 2.5, 2) + (i % 5 === 0 ? 0.21 : 0),
  0.018 + 0.11 * pow(y / 2.5, 3),
]);
const inner = g.pattern(leaf(1.72, 0.305, -0.35), "fabric", {
  scale: 0.6,
  low: [0.72, 0.48, 0.22],
  high: [1, 1, 0.95],
});
const bloom = (offset: number, second: boolean) => (i: number, u: number) => {
  const phase = tau * u;
  return {
    name: (second ? "Silk " : "Flame ") + (i + 1),
    material: second ? ivory : { p: { color: "#FFF3DC", metalness: 0.35, roughness: 0.26, clearcoat: 0.6 } },
    p: {
      y: second ? 0.32 : 0.25,
      ry: animate((t) => 360 * u + offset + (second ? -0.42 : 0.36) * clock(t)),
      rx: animate(
        (t) =>
          (second ? 7 : 9) +
          (second ? 50 : 63) * rise(t, (second ? 1.9 : 0.56) + u * 0.85, (second ? 5.2 : 3.74) + u * 0.85) +
          5 * sin(t * 2.1 + phase) * opening(t) -
          13 * rise(t, 8.5, 10),
      ),
    },
  };
};
await g.instances(outer, 10, bloom(0, false));
await g.instances(inner, 9, bloom(15, true));

// Arching wire stamens with luminous terminals.
const wirePath = g.curve(
  [
    [0, 0, 0.35],
    [0.1, 0.54, 0.36],
    [0.18, 1.14, 0.39],
    [0, 1.62, 0.43],
    [-0.17, 1.84, 0.49],
  ],
  5,
);
const wire = g.sweep(wirePath, (u) => 0.023 - 0.012 * u, 8);
const anchor = g.radial(8, 0);
for (const [i, a] of anchor.entries()) {
  const p = {
    ry: animate((t) => a.ry + 0.55 * clock(t)),
    rx: animate((t) => 1 + 36 * rise(t, 2.7, 5.9) + 5 * sin(2 * t + i)),
    y: 0.21,
  };
  await g.create(wire, { name: "Filament " + (i + 1), p, material: golden });
  const [x, y, z] = wirePath[wirePath.length - 1];
  const tip = (j: number) => {
    const b = (p.rx.kf[j].v * PI) / 180,
      h = (p.ry.kf[j].v * PI) / 180,
      q = y * sin(b) + z * cos(b);
    return [x * cos(h) + q * sin(h), 0.21 + y * cos(b) - z * sin(b), q * cos(h) - x * sin(h)];
  };
  const axis = (a: number) => g.track(times, (_, j) => tip(j)[a]);
  await part("Spark " + (i + 1), ball(0.063), light, { x: axis(0), y: axis(1), z: axis(2) });
}

// A drilled, filleted rotor. Solid operations stay local until meshing.
const rim = g.bevel(g.cylinder(0.78, 0.108), 0.033);
const boss = g.intersect(g.sphere(0.43), g.cylinder(0.36, 0.36), 0.04);
let rotor = g.union(rim, boss, 0.047);
for (const { x, z } of g.radial(10, 0.592))
  rotor = g.subtract(rotor, g.translate(g.cylinder(0.099, 0.6), [x, 0, z]), 0.02);
const metal = g.pattern(g.surface(rotor, [1.72, 0.48, 1.72], [48, 14, 48]), "metal", {
  scale: 6,
  low: [0.43, 0.25, 0.1],
});
await g.create(metal, {
  name: "Pierced escapement",
  material: golden,
  p: { y: 0.146, ry: animate((t) => -clock(t)) },
});

// Marble sun, carved along the surface normals. Nested gimbals counterrotate.
const globe = g.subdivide(g.surface(g.sphere(0.49), [1.13, 1.13, 1.13], 14), 1, 0.54);
const carved = g.displace(globe, ([x, y, z]) => 0.013 * g.noise(8 * x, 8 * y, 8 * z, 15));
const stone = g.pattern(carved, "marble", {
  scale: 2.1,
  seed: 8,
  low: [0.01, 0.024, 0.047],
  high: [0.08, 0.94, 0.88],
});
const expand = animate((t) => 0.32 + 0.68 * lift(t));
await g.create(stone, {
  name: "Malachite",
  material: ivory,
  p: {
    ry: animate((t) => t * 48),
    rx: animate((t) => t * 18),
    y: animate(heart),
    sx: expand,
    sy: expand,
    sz: expand,
  },
});
for (let i = 0; i < 3; i++) {
  const r = 0.645 + i * 0.164;
  const ry = animate((t) => (i === 1 ? -1 : 1) * (clock(t) * 1.6 + 60 * i));
  const rx = animate((t) => 90 + (i - 1) * 53 * lift(t) + 32 * sin(t * 1.9 + i) * lift(t));
  const scale = animate((t) => 0.34 + 0.66 * lift(t));
  const p = { y: animate(heart), ry, rx, sx: scale, sy: scale, sz: scale };
  await part(
    "Gimbal " + (i + 1),
    { primitive: "torus", parameters: { radius: r, tube: i === 0 ? 0.027 : 0.015, segments: 80 } },
    i === 1 ? ivory : golden,
    p,
  );
  const coord = (k: number) =>
    g.track(times, (t, j) => {
      const a = (ry.kf[j].v * PI) / 180,
        b = (rx.kf[j].v * PI) / 180,
        c = 3.1 * t + (i * tau) / 3;
      const l = r * scale.kf[j].v;
      return [
        l * (cos(c) * cos(a) + sin(c) * sin(b) * sin(a)),
        heart(t) + l * sin(c) * cos(b),
        l * (sin(c) * sin(b) * cos(a) - cos(c) * sin(a)),
      ][k];
    });
  await part("Satellite " + (i + 1), ball(0.077 + i * 0.014), i === 1 ? light : brass, {
    x: coord(0),
    y: coord(1),
    z: coord(2),
  });
}
return { title: "Heliotrope", layers: (await pm.layers.list()).length };
