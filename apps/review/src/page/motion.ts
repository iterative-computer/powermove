/* One spring, that can be sent somewhere else at any moment and goes on from the speed it has. */
export const still = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

export type Stiff = { stiffness: number; damping: number };
/** Settles in about a third of a second, a hair past where it goes. */
export const SHEET: Stiff = { stiffness: 420, damping: 34 };

/** The same for what CSS draws: a spring's way from 0 to 1 over the time it takes to come to rest. */
export function springs(stiffness: number, damping: number) {
  const w = Math.sqrt(stiffness), z = damping / (2 * w), d = w * Math.sqrt(1 - z * z), rest = Math.log(150) / (z * w);
  return { duration: rest * 1000, at: (t: number) => (t <= 0 ? 0 : t >= 1 ? 1 : 1 - Math.exp(-z * w * rest * t) * (Math.cos(d * rest * t) + ((z * w) / d) * Math.sin(d * rest * t))) };
}

/** The app's own two: how things take their places, and a small thing that confirms (crates/design/src/motion.rs). */
export const LAYOUT = springs(420, 31), POP = springs(600, 24);

export class Spring {
  value: number;
  private speed = 0;
  private goal: number;
  private frame = 0;
  private last = 0;
  constructor(value: number, private readonly draws: (value: number) => void, private readonly stiff: Stiff = SHEET, private readonly rests?: () => void) { this.value = this.goal = value; }
  snap(value: number) { cancelAnimationFrame(this.frame); this.frame = 0; this.speed = 0; this.value = this.goal = value; this.draws(value); }
  to(goal: number) {
    this.goal = goal;
    if (still()) { this.snap(goal); return void this.rests?.(); }
    if (this.frame) return;
    this.last = performance.now();
    this.frame = requestAnimationFrame(this.step);
  }
  private step = (now: number) => {
    // A slow frame is caught up with, never jumped over.
    let left = Math.min(now - this.last, 64) / 1000;
    this.last = now;
    for (; left > 0; left -= 1 / 480) {
      const dt = Math.min(left, 1 / 480);
      this.speed += ((this.goal - this.value) * this.stiff.stiffness - this.speed * this.stiff.damping) * dt;
      this.value += this.speed * dt;
    }
    const done = Math.abs(this.goal - this.value) < 0.0015 && Math.abs(this.speed) < 0.01;
    if (done) { this.value = this.goal; this.speed = 0; this.frame = 0; }
    this.draws(this.value);
    if (done) this.rests?.(); else this.frame = requestAnimationFrame(this.step);
  };
  stop() { cancelAnimationFrame(this.frame); this.frame = 0; }
}
