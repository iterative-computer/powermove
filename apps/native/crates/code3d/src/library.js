// Ready-made pieces, written in the same language. Copy one to change it.

fur = (shape, {n = 60000, len = 0.18, r = 0.0022, seg = 6, curl = 0.3, droop = 0.35, clump = 0.4, wind = 0, color = #7a4a26, tip = #d9a56a, comb = [0, 0, 0], hair = 0, rough = 0.85, sheen = 0.3}) => {
  warp(shape, (p, q) => p + q * 0.001, {color: color * (0.55 + 0.45 * dot(color, vec3(0.3, 0.6, 0.1))), rough: 1})
  f = 0.3 / len
  return lines((s, i) => {
    a = on(shape, i)
    l = len * (0.6 + 0.6 * rnd(i, 1)) * (1 + 0.35 * noise(a.p * 5))
    lean = curl * (rnd3(i, 2) - 0.5) * 1.6 + clump * vec3(noise(a.p * 14), noise(a.p * 14 + 7), noise(a.p * 14 + 19)) + comb
    band = 0.5 + 0.5 * sin(a.p.x * f * 2.4 + a.p.y * f * 0.7 + 3 * noise(a.p * f) - t * 4.5)
    gust = wind * vec3(0.12 + 1.3 * band * band, 0, 0.5 * noise(a.p * f + vec3(5, t * 1.2, 0)))
    d = normalize(a.n + lean * 0.7)
    return a.p + d * l * s + (vec3(0, -droop, 0) + gust) * l * s * s
  }, {n, seg, r, taper: 0.85, hair, rough, sheen, color: (p, q, uv, i) => min(mix(color, tip, uv.x * uv.x) * (0.9 + 0.5 * rnd(i, 5)), 1)})
}

grass = ({n = 40000, w = 8, d = 8, len = 0.45, r = 0.008, wind = 0.4, color = #1f4a12, tip = #86a044, ground = (x, z) => 0}) => lines((s, i) => {
  x = (rnd(i, 1) - 0.5) * w
  z = (rnd(i, 2) - 0.5) * d
  l = len * (0.5 + 0.8 * rnd(i, 3)) * (1 + 0.4 * noise([x, 3, z]))
  a = rnd(i, 4) * TAU
  gust = wind * (0.5 + noise([x * 0.5 - t * 1.6, z * 0.5, 1])) + 0.06 * wind * sin(t * 5 + i)
  bend = 0.35 * vec2(cos(a), sin(a)) + vec2(gust, gust * 0.3)
  return [x + bend.x * l * s * s, ground(x, z) + l * s * (1 - 0.25 * s * length(bend)), z + bend.y * l * s * s]
}, {n, seg: 5, r, taper: 0.95, rough: 0.6, apart: 2, color: (p, q, uv, i) => mix(color, tip, uv.x) * (0.7 + 0.6 * rnd(i, 6))})

// Trees: twigs and leaves are strands, so one is light enough to copy into a
// forest.
pine = ({h = 6, n = 900, color = #16301c, tip = #46663a, bark = #3d2c20, wind = 0.1}) => lines((s, i) => {
  k = floor((1 - sqrt(1 - rnd(i, 1))) * 20 + 0.5 * rnd(i, 2)) / 20
  a = floor(rnd(i, 3) * 9) * 0.7 + k * 41
  out = [cos(a), 0, sin(a)]
  side = [-sin(a), 0, cos(a)] * (rnd(i, 4) < 0.5 ? -1 : 1)
  reach = h * (0.24 * (1 - k) + 0.015) * (0.8 + 0.4 * rnd(k * 97 + floor(a * 10), 5))
  q = sqrt(rnd(i, 6))
  twig = reach * (0.55 - 0.25 * q)
  y = h * (0.1 + 0.88 * k) - reach * 0.3 * q * q
  sway = wind * h * 0.03 * k * k * [sin(t * 1.3 + k), 0, cos(t * 1.1)]
  p = [0, y, 0] + out * reach * q + (out * 0.8 + side * 0.7 + [0, -0.25 * s, 0]) * twig * s + sway
  return i < 1 ? [0, h * s, 0] + wind * h * 0.03 * s * s * [sin(t * 1.3 + s), 0, cos(t * 1.1)] : p
}, {n, seg: 2, sides: 3, r: (s, i) => i < 1 ? h * 0.018 * (1 - 0.95 * s) : h * 0.0075 * (1 - 0.8 * s), rough: 0.8, color: (p, q, uv, i) => i < 1 ? bark : mix(color, tip, uv.x * 0.7 * rnd(i, 7) + 0.3 * rnd(i, 8))})

// A trunk, limbs, then leaves in a clump around each limb's end.
tree = ({h = 5, n = 5000, color = #2c4f1d, tip = #7f9c3e, bark = #4a382a, wind = 0.1}) => lines((s, i) => {
  limb = i < 40
  b = limb ? i : floor(rnd(i, 1) * 40)
  a = b * 2.4
  up = 0.3 + 0.7 * (b + 0.5) / 40
  wide = h * 0.36 * sqrt(max(0.05, 1 - pow((up - 0.55) / 0.5, 2)))
  end = [cos(a) * wide * (0.5 + 0.5 * rnd(b, 2)), h * (0.28 + 0.68 * up), sin(a) * wide * (0.5 + 0.5 * rnd(b, 2))]
  start = [0, h * 0.62 * up, 0]
  sway = wind * h * 0.02 * [sin(t * 1.4 + b), 0.3 * sin(t * 2 + b), cos(t * 1.2 + b)]
  wood = mix(start, end + sway, s) + [0, h * 0.05 * sin(s * PI), 0]
  c = end + sway + (rnd3(i, 3) * 2 - 1) * h * 0.13 * [1, 0.7, 1]
  leaf = c + normalize(rnd3(i, 4) - 0.5 + [0, -0.3, 0]) * h * 0.035 * s + wind * h * 0.006 * sin(t * 6 + i) * [1, 1, 0]
  return i < 1 ? [0, h * 0.75 * s, 0] : limb ? wood : leaf
}, {n, seg: 2, sides: 3, r: (s, i) => i < 1 ? h * 0.028 * (1 - 0.8 * s) : i < 40 ? h * 0.01 * (1 - 0.8 * s) : h * 0.011 * (0.35 + sin(s * PI)), rough: 0.6, color: (p, q, uv, i) => i < 40 ? bark : mix(color, tip, rnd(i, 7))})

// Long crests with ever smaller ones across them, drawn to peaks but never
// so far that they fold over.
swell = (x, z, {height = 0.25, len = 3, speed = 1, chop = 0.9, wind = 0.4} = {}) => sum(24, i => {
  k = 6.2832 / (len * pow(0.82, i))
  a = wind + (rnd(i, 3) - 0.5) * (1 + i * 0.06)
  dx = cos(a)
  dz = sin(a)
  h = height * 0.3 * pow(0.76, i)
  f = k * (dx * x + dz * z) - sqrt(9.8 * k) * t * speed * 0.6 + rnd(i, 4) * TAU
  s = sin(f) * min(chop, 0.09 * len / max(height, 1e-6))
  return [-dx * h * s, h * cos(f), -dz * h * s]
}) + [x, 0, z]

// Lace: torn webs over the tops, streaks down their backs.
froth = (p, height, len, foam) => {
  q = p * [1, 0.3, 1] * 7 / len + vec3(0, t * 0.25, 0)
  bend = q + 0.6 * vec3(noise(q * 1.1), 0, noise(q * 1.1 + 5))
  web = smoothstep(0.24, 0.0, abs(noise(bend * 1.5))) + 0.7 * smoothstep(0.26, 0.0, abs(noise(bend * 3.1 + 3)))
  high = p.y / height + 0.35 * fbm(q * 0.6)
  return clamp(web * smoothstep(0.0, 0.8, high) * smoothstep(-0.5, 0.3, noise(q * 0.8 + 9)) * 0.8 + smoothstep(1.0 - 0.7 * foam, 1.5 - 0.7 * foam, high) * (0.35 + 0.45 * web + 0.6 * noise(bend * 4)))
}

// Fine where the waves are looked at, then ever wider cells to the horizon,
// where waves too small for them lie down.
sea = ({w = 16, d = 16, n = 640, height = 0.25, len = 3, speed = 1, chop = 0.9, wind = 0.4, color = #04202f, crest = #1c5c6b, foam = 0.5, rough = 0.06, reach = 40}) => {
  near = clamp(4 * len / max(w, d), 0.03, 0.3)
  far = a => near * a + (1 - near) * a * a * a + reach * pow(abs(a), 9) * sign(a)
  calm = a => 1 / (1 + pow((near + 3 * (1 - near) * a * a + 9 * reach * pow(abs(a), 8)) * 2 / n * max(w, d) * 0.5 / len, 2) * 6)
  return surf((u, v) => {
    a = u * 2.2 - 1.1
    b = v * 2.2 - 1.1
    x = far(a) * w / 2
    z = far(b) * d / 2
    p = swell(x, z, {height, len, speed, chop, wind})
    return mix([x, 0, z], p, calm(a) * calm(b))
  }, {
    n, apart: max(w, d), rough: p => mix(rough, 0.75, clamp(foam * 1.2 * froth(p, height, len, foam))), ior: 1.33, bump: 0.3, grain: len * 0.05, flow: t * speed * sqrt(len) * 0.12,
    color: p => mix(mix(color, crest, clamp(p.y / height * 0.45 + 0.1) * 0.7), #f2f8fa, clamp(foam * 1.5 * froth(p, height, len, foam)))})
}

rain = ({n = 14000, w = 24, h = 10, d = 24, speed = 9, len = 0.28, r = 0.004, wind = 0.1, color = #d5e4f0}) => lines((s, i) => {
  y = h * (1 - fract(rnd(i, 1) + t * speed / h * (0.85 + 0.3 * rnd(i, 2))))
  x = (rnd(i, 3) - 0.5) * w
  z = (rnd(i, 4) - 0.5) * d
  return [x + wind * (h * 0.5 - y - s * len), y + s * len, z]
}, {n, seg: 1, r, sides: 3, color, rough: 0.1, glow: 0.12, opacity: 0.55, apart: 1})

splashes = ({n = 900, w = 24, d = 24, size = 0.14, rate = 1.6, color = #d5e4f0, y = 0}) => copies(torus(1, 0.05, {n: 24}), i => {
  c = t * rate + rnd(i, 1)
  k = fract(c)
  m = floor(c)
  s = size * k * (0.5 + rnd(i, m + 2))
  return {at: [(rnd(i, m + 5) - 0.5) * w, y, (rnd(i, m + 9) - 0.5) * d], size: [s, s * (1 - k) * 0.8 + 0.00002, s]}
}, {n, color, rough: 0.05, glass: 1, ior: 1.33, apart: 1})

snow = ({n = 14000, w = 24, h = 10, d = 24, speed = 0.7, size = 0.022, drift = 0.5, wind = 0, color = #ffffff}) => copies(sphere(1, {n: 8}), i => {
  k = fract(rnd(i, 1) + t * speed / h * (0.7 + 0.6 * rnd(i, 2)))
  x = (rnd(i, 3) - 0.5) * w + wind * h * (k - 0.5) + drift * sin(t * (0.4 + rnd(i, 4)) + i)
  z = (rnd(i, 5) - 0.5) * d + drift * cos(t * (0.3 + rnd(i, 6)) + i * 2)
  return {at: [x, h * (1 - k), z], size: size * (0.4 + rnd(i, 7))}
}, {n, color, rough: 0.8, glow: 0.05, apart: 1})

smoke = ({at = [0, 0, 0], h = 3, r = 0.35, spread = 0.35, speed = 0.8, density = 7, color = #c9c9cc, wind = 0, detail = 1, n = 80, glow = 0}) => volume(p => {
  k = clamp((p.y - at.y) / h)
  q = vec3(p.x - at.x - wind * k * k * h, p.y - at.y, p.z - at.z)
  f = vec3(q.x, q.y - t * speed, q.z) * detail / (r * 1.6)
  e = vec3(noise(f * 0.6), 0, noise(f * 0.6 + 31)) * r * (0.4 + 2 * k)
  wide = r * 0.7 + spread * h * k * 0.5
  body = 1 - length((q + e).xz) / wide
  return density * clamp(body + 0.7 * fbm(f, 5) - 0.12) * smoothstep(0, 0.05, k) * pow(1 - k, 0.8)
}, {n, color, glow, scatter: 0.25, box: [at - vec3(r * 2 + spread * h * 0.7 + max(-wind * h, 0), 0, r * 2 + spread * h * 0.7), at + vec3(r * 2 + spread * h * 0.7 + max(wind * h, 0), h, r * 2 + spread * h * 0.7)]})

fire = ({at = [0, 0, 0], h = 1.6, r = 0.4, speed = 1.8, glow = 2.4, density = 5, hot = #ffc04a, color = #ff8a1c, n = 104}) => {
  heat = p => {
    q = p - at
    k = q.y / h
    f = vec3(q.x, q.y * 0.6 - t * speed, q.z) / (r * 0.8)
    e = vec3(noise(f * 0.8), 0, noise(f * 0.8 + 17)) * r * 0.9 * clamp(k * 1.5)
    return clamp(1 - length((q + e).xz) / (r * (1.05 - 0.85 * k)) - 0.35 * k + 0.55 * fbm(f * 1.4, 4)) * smoothstep(0, 0.06, k) * smoothstep(1, 0.75, k)
  }
  return volume(p => density * heat(p) * heat(p), {n, glow, color: p => mix(color * [0.8, 0.45, 0.3], hot, clamp(heat(p) * 1.2 - 0.15)), box: [at - vec3(r * 1.7, 0, r * 1.7), at + vec3(r * 1.7, h, r * 1.7)]})
}

cloud = ({at = [0, 0, 0], size = [4, 1.4, 2.5], density = 9, detail = 1, speed = 0.15, color = #ffffff, n = 96}) => volume(p => {
  q = (p - at) / size * 2
  f = (p - at) * detail * 1.1 + vec3(t * speed, 0, 0)
  low = smoothstep(-0.75, -0.35, q.y)
  return density * clamp((1 - length(q * vec3(1, 1, 1)) + 0.9 * fbm(f, 6) - 0.12) * 3) * low
}, {n, color, scatter: 0.4, box: [at - size * 0.55, at + size * 0.55]})

bolt = (a, b, {n = 7, r = 0.02, jag = 0.35, seed = 0, color = #bcd4ff, glow = 40, seg = 60}) => {
  path = (s, k) => a + (b - a) * s + vec3(noise([s * 5, k * 9 + seed, 1]), 0, noise([s * 5, k * 9 + seed, 7])) * jag * length(b - a) * 0.5 * sin(PI * min(s * 1.15, 1)) + vec3(noise([s * 22, k * 5 + seed, 3]), noise([s * 22, k * 5 + seed, 5]), noise([s * 22, k * 5 + seed, 9])) * jag * length(b - a) * 0.09
  return lines((s, i) => {
    from = (i < 1 ? 0 : 0.15 + 0.7 * rnd(i, seed + 3))
    len = (i < 1 ? 1 : 0.1 + 0.25 * rnd(i, seed + 4))
    base = path(min(from + s * len, 1), 0)
    off = (i < 1 ? 0 : s * len) * length(b - a) * 0.8
    return base + (rnd3(i, seed + 8) - 0.5) * [1, 0.2, 1] * off + vec3(noise([s * 9, i * 3 + seed, 2]), noise([s * 9, i * 3 + seed, 6]), 0) * off * 0.4
  }, {n, seg, r: (s, i) => r * (i < 1 ? 1 : 0.45 * (1 - s)), sides: 6, color, glow})
}

cloth = ({w = 2, h = 1.3, n = 120, wind = 1, speed = 1, color = #c8202c, pin = "left", rough = 0.7, sheen = 0.5}) => surf((u, v) => {
  k = (pin == "left" ? u : v)
  a = (u * 7 - t * 4 * speed + v * 1.5)
  z = (sin(a) * 0.12 + sin(a * 1.9 + v * 4) * 0.05 + 0.1 * noise([u * 3 - t * 1.5 * speed, v * 3, t * 0.4])) * wind * pow(k, 0.7) * w * 0.7
  y = (0.5 - v) * h - 0.06 * k * k * h
  return [(u - (pin == "left" ? 0 : 0.5)) * w * (pin == "left" ? 1 - 0.04 * wind : 1), y, z]
}, {n: [n, round(n * h / w)], color, rough, sheen})

// sky(skies({…})). Each direction d has its own colour; sun is [around, up] in degrees as for cam, power 0 hides it.
skies = ({top = #2a62a8, low = #c3d8e6, ground = #55544f, sun = [-40, 30], power = 1, warm = #fff0d0, cover = 0, cloud = #ffffff, shade = #66707f, scale = 1, speed = 1, stars = 0} = {}) => {
  a = sun.x * PI / 180
  b = sun.y * PI / 180
  s = vec3(sin(a) * cos(b), sin(b), cos(a) * cos(b))
  return d => {
    up = clamp(d.y)
    near = clamp(dot(d, s))
    air = mix(low, top, pow(up, 0.45)) + warm * (0.55 * pow(near, 6) + 0.6 * pow(near, 60)) * min(power, 1) * (1 - 0.6 * cover)
    q = vec3(d.x, 0, d.z) / (up + 0.13) * scale * 1.1 + vec3(t * 0.05 * speed, t * 0.012 * speed, 0)
    q = q + 0.25 * vec3(noise(q * 1.7), 0, noise(q * 1.7 + 9))
    f = fbm(q, 7)
    toward = fbm(q + vec3(s.x, 0, s.z) * 0.16, 4)
    edge = 0.62 - cover * 0.95
    thick = smoothstep(edge, edge + 0.42, f)
    seen = smoothstep(edge - 0.04, edge + 0.16, f) * smoothstep(0, 0.05, d.y)
    lit = clamp(0.55 + (f - toward) * 1.5 - 0.5 * thick) + 0.7 * pow(near, 12) * (1 - thick) * min(power, 1)
    // Fades over a few of the sky's texels, or its edge shows them as blocks.
    disc = 48 * power * exp((dot(d, s) - 1) * 10000) * (1 - seen)
    night = stars * smoothstep(0.13, 0.02, cell(d * 60)) * (0.3 + 0.9 * clamp(noise(d * 31) + 0.4)) * smoothstep(0, 0.15, d.y)
    return mix(mix(air + night, mix(shade, cloud, lit) * mix(1, low * 0.5 + 0.5, 0.5), seen), mix(air * 0.75, ground, smoothstep(0, -0.35, d.y)), smoothstep(0.004, -0.004, d.y)) + disc
  }
}
