// Extracted from v1.2.0 apps/desktop/src/renderer/src/legacy/core/easing.ts.
export function install(PM) {
  /** Newton + bisect cubic-bezier solver, cached per curve. */
  const cache = new Map();
  function bezier(x1, y1, x2, y2) {
    const key = x1 + "," + y1 + "," + x2 + "," + y2;
    let f = cache.get(key);
    if (f) return f;
    if (x1 === y1 && x2 === y2) {
      f = (t) => t;
      cache.set(key, f);
      return f;
    }
    const cx = 3 * x1,
      bx = 3 * (x2 - x1) - cx,
      ax = 1 - cx - bx;
    const cy = 3 * y1,
      by = 3 * (y2 - y1) - cy,
      ay = 1 - cy - by;
    const sx = (t) => ((ax * t + bx) * t + cx) * t;
    const sy = (t) => ((ay * t + by) * t + cy) * t;
    const dx = (t) => (3 * ax * t + 2 * bx) * t + cx;
    f = (x) => {
      if (x <= 0) return 0;
      if (x >= 1) return 1;
      let t = x;
      for (let i = 0; i < 6; i++) {
        const d = sx(t) - x;
        if (Math.abs(d) < 1e-6) return sy(t);
        const g = dx(t);
        if (Math.abs(g) < 1e-6) break;
        t -= d / g;
      }
      let lo = 0,
        hi = 1;
      t = x;
      for (let i = 0; i < 24; i++) {
        const d = sx(t) - x;
        if (Math.abs(d) < 1e-6) break;
        d > 0 ? (hi = t) : (lo = t);
        t = (lo + hi) / 2;
      }
      return sy(t);
    };
    cache.set(key, f);
    return f;
  }
  /* Presets are stored as bezier handle pairs so the graph editor can show them. */
  const PRESETS = {
    linear: [0, 0, 1, 1],
    ease: [0.25, 0.1, 0.25, 1],
    easeIn: [0.42, 0, 1, 1],
    easeOut: [0, 0, 0.58, 1],
    easeInOut: [0.42, 0, 0.58, 1],
    quadIn: [0.11, 0, 0.5, 0],
    quadOut: [0.5, 1, 0.89, 1],
    quadInOut: [0.45, 0, 0.55, 1],
    cubicIn: [0.32, 0, 0.67, 0],
    cubicOut: [0.33, 1, 0.68, 1],
    cubicInOut: [0.65, 0, 0.35, 1],
    quartIn: [0.5, 0, 0.75, 0],
    quartOut: [0.25, 1, 0.5, 1],
    quartInOut: [0.76, 0, 0.24, 1],
    expoIn: [0.7, 0, 0.84, 0],
    expoOut: [0.16, 1, 0.3, 1],
    expoInOut: [0.87, 0, 0.13, 1],
    circIn: [0.55, 0, 1, 0.45],
    circOut: [0, 0.55, 0.45, 1],
    circInOut: [0.85, 0, 0.15, 1],
    backIn: [0.36, 0, 0.66, -0.56],
    backOut: [0.34, 1.56, 0.64, 1],
    backInOut: [0.68, -0.6, 0.32, 1.6],
    /* Powermove house curve — decisive entry, long settle. */
    power: [0.62, 0.05, 0, 1],
    swish: [0.8, 0, 0.2, 1],
    snap: [0.9, 0, 0.1, 1],
    glide: [0.16, 0.84, 0.24, 1],
  };
  const Ease = {
    bezier,
    PRESETS,
    names: Object.keys(PRESETS),
    fn(name) {
      const p = PRESETS[name] || PRESETS.linear;
      return bezier(p[0], p[1], p[2], p[3]);
    },
    /** Match a handle pair to the closest preset name (for UI display). */
    nameOf(eo, ei) {
      for (const k in PRESETS) {
        const p = PRESETS[k];
        if (
          Math.abs(p[0] - eo[0]) < 0.02 &&
          Math.abs(p[1] - eo[1]) < 0.02 &&
          Math.abs(p[2] - ei[0]) < 0.02 &&
          Math.abs(p[3] - ei[1]) < 0.02
        )
          return k;
      }
      return "custom";
    },
    handles(name) {
      const p = PRESETS[name] || PRESETS.linear;
      return { eo: [p[0], p[1]], ei: [p[2], p[3]] };
    },
  };
  /* Springs simulate at a fixed internal timestep so the trajectory is identical at any fps. */
  const SDT = 1 / 480;
  const springCache = new Map();
  Ease.spring = (t, { damping = 18, stiffness = 180, mass = 1 } = {}) => {
    if (t <= 0) return 0;
    const key = damping + "|" + stiffness + "|" + mass;
    let tbl = springCache.get(key);
    if (!tbl) {
      tbl = new Float32Array(Math.ceil(6 / SDT));
      let x = 0,
        v = 0;
      for (let i = 0; i < tbl.length; i++) {
        const a = (-stiffness * (x - 1) - damping * v) / mass;
        v += a * SDT;
        x += v * SDT;
        tbl[i] = x;
      }
      springCache.set(key, tbl);
    }
    const i = Math.min(tbl.length - 1, Math.floor(t / SDT));
    return tbl[i];
  };
  Ease.springDuration = (cfg) => {
    const { damping = 18, stiffness = 180, mass = 1 } = cfg || {};
    let x = 0,
      v = 0;
    for (let i = 1; i < 10 / SDT; i++) {
      const a = (-stiffness * (x - 1) - damping * v) / mass;
      v += a * SDT;
      x += v * SDT;
      if (Math.abs(x - 1) < 0.002 && Math.abs(v) < 0.002) return i * SDT;
    }
    return 10;
  };
  PM.Ease = Ease;
}
