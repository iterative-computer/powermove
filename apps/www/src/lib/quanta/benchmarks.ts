/* Seconds for one 1280×720 video frame, and the seconds Cycles takes to reach
   the same error. Every number and sentence on /quanta that comes from the
   speed test lives here. */

export type Time = { seconds: number; over?: boolean };
export type Pair = { quanta: Time; cycles: Time };
export type Benchmark = { scene: string; fast: Pair; high?: Pair };

const pair = (quanta: number, cycles: number, over = false): Pair => ({ quanta: { seconds: quanta }, cycles: { seconds: cycles, over } });

export const BENCHMARKS: Benchmark[] = [
  { scene: 'Thin neon tubes', fast: pair(0.7, 11.9), high: pair(2.9, 27.7) },
  { scene: 'Tablet, hero shot', fast: pair(0.7, 12.3), high: pair(3.3, 42, true) },
  { scene: 'LED wall', fast: pair(0.8, 3.4), high: pair(10.1, 8.6) },
  { scene: 'Sheen chair', fast: pair(0.6, 2.3), high: pair(3.7, 24.1) },
  { scene: 'Corridor with light strips', fast: pair(1.2, 4) },
  { scene: 'Sixty coloured lamps', fast: pair(0.7, 1.2), high: pair(8.7, 19.7) },
  { scene: 'Chrome, glass and plastic', fast: pair(2.1, 2.8), high: pair(19.2, 23.1) },
  { scene: 'Velvet sofa', fast: pair(1.1, 1.1), high: pair(7.2, 23, true) },
];

export const SPEED_CLAIM = 'Up to 15× faster';
export const MEDIAN_CLAIM = 'Fast was over 3× faster than Cycles';
export const EXCEPTIONS = 'Cycles was faster than High on the LED wall. High was not measured in the corridor.';
export const DIFFERENCE = 'In six of eight scenes, the average difference was about 0.4 to 0.6 brightness levels out of 255.';

const SETUP = 'against Blender 5.2 Cycles at equal measured error, 1280×720, MacBook Pro M5 (10-core GPU).';
export const FAST_NOTE = `Fast video ${SETUP} Best results from our test scenes; speed varies by scene, and Cycles is faster in some.`;
export const HIGH_NOTE = `High video ${SETUP} Speed varies by scene, and Cycles is faster in some.`;
export const BOTH_NOTE = `Fast and High video ${SETUP} Speed varies by scene, and Cycles is faster in some.`;
export const METHOD = [
  'January 1, 2027. Same scenes, Mac and GPU. Cycles used denoising and adaptive sampling.',
  'We measured average error against two independent, long Cycles renders, then timed Cycles at each mode’s error level.',
  'A ninth scene, material samples, is left out until we time it again: two of its materials did not match between the renderers.',
];

export const SOFA_CREDIT = 'GlamVelvetSofa by Eric Chadwick / Wayfair, CC BY 4.0';

/** Within a tenth of each other counts as even. */
export function faster({ quanta, cycles }: Pair): 'quanta' | 'cycles' | undefined {
  if (cycles.seconds > quanta.seconds * 1.1) return 'quanta';
  if (quanta.seconds > cycles.seconds * 1.1 && !cycles.over) return 'cycles';
}

const digits = ({ seconds, over }: Time) => (over ? String(seconds) : seconds.toFixed(1));
export const short = (time: Time) => `${time.over ? 'over ' : ''}${digits(time)} s`;
export const long = (time: Time) => `${time.over ? 'over ' : ''}${digits(time)} seconds`;

export const highOf = (scene: string): Pair => {
  const high = BENCHMARKS.find((b) => b.scene === scene)?.high;
  if (!high) throw new Error(`No High timing for ${scene}`);
  return high;
};
