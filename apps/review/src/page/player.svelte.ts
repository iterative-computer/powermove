import type { PageVideo } from '@powermove/registry/wire';
import { fullscreenFeature, pipFeature, playbackFeature, playbackRateFeature, timeFeature, volumeFeature } from '@videojs/core/dom';
import { combine, createStore, type InferSliceState, type Store } from '@videojs/store';
import { mine } from './keep';

/* The film as the page speaks of it: in frames. Video.js plays it; what is here is which frame is on the screen, going to
   one exactly, and what the keys and the pointer mean. */

const slice = combine(playbackFeature, timeFeature, volumeFeature, playbackRateFeature, fullscreenFeature, pipFeature);
type Playing = Store<{ media: HTMLVideoElement; container: HTMLElement }, InferSliceState<typeof slice>>;
export type Hint = { kind: 'fast' | 'volume' | 'skip'; amount: number };

/** Presses closer together than this add up. */
const BURST = 700;
/** Held longer than this it runs fast. */
const HOLD = 320;
/** Controls over the picture go after this. */
const IDLE = 2200;

export class Player {
  film = $state.raw<PageVideo | null>(null);
  playing = $state(false);
  /** The frame on the screen. */
  private shown = $state(0);
  /** The one it was sent to, until that is on the screen. */
  private wanted = $state<number | null>(null);
  volume = $state(1);
  muted = $state(false);
  full = $state(false);
  loud = $state(true);
  /** The film has a picture of its own by now, and no poster is needed. */
  ready = $state(false);
  failed = $state(false);
  /** What is on the screen is the film, not its poster. Safari's film gives black until then. */
  shows = $state(false);
  /** Whether the one before it did, whose last picture bridges the change. */
  had = false;
  waiting = $state(false);
  awake = $state(true);
  scrubbing = $state(false);
  hint = $state.raw<Hint | null>(null);
  /** Told when it starts, and which frames it passes. */
  onplay?: () => void;
  onrest?: (frame: number) => void;

  readonly frame = $derived(this.wanted ?? this.shown);
  /** Sent somewhere, and not there yet. */
  readonly going = $derived(this.wanted !== null);
  readonly rate = $derived(this.film ? this.film.frameRate.num / this.film.frameRate.den : 25);
  readonly frames = $derived(this.film?.frames ?? 1);
  readonly second = $derived(Math.floor(this.frame / this.rate + 0.001));
  readonly length = $derived(this.frames / this.rate);
  readonly part = $derived(this.frames > 1 ? this.frame / (this.frames - 1) : 0);

  private store = createStore<{ media: HTMLVideoElement; container: HTMLElement }>()(slice as never) as unknown as Playing;
  private video!: HTMLVideoElement;
  /** When the film's first frame stands, which isn't 0 in every file and browser. */
  private first: number | null = null;

  attach(video: HTMLVideoElement, container: HTMLElement) {
    this.video = video;
    // Video.js's own types name every sort of media; this is always a `<video>`.
    const off = this.store.attach({ media: video, container } as never), stop = this.store.subscribe(this.sync);
    this.store.setVolume(mine.volume);
    this.sync();
    let watch = 0;
    const each = (_: number, told: VideoFrameCallbackMetadata) => {
      watch = video.requestVideoFrameCallback(each);
      this.told = told;
      this.saw(told.mediaTime);
    };
    const counts = 'requestVideoFrameCallback' in video;
    if (counts) watch = video.requestVideoFrameCallback(each);
    let guess = 0;
    const roughly = () => { guess = requestAnimationFrame(roughly); if (!video.seeking && video.readyState > 1) this.show(Math.floor((video.currentTime - (this.first ?? 0)) * this.rate + 0.01)); };
    if (!counts) roughly();
    const events: [string, () => void][] = [['seeked', this.landed], ['loadedmetadata', this.nudge], ['loadeddata', this.loaded], ['error', () => (this.failed = !!video.getAttribute('src'))], ['ended', () => this.onrest?.(0)]];
    for (const [name, does] of events) video.addEventListener(name, does);
    return () => {
      for (const [name, does] of events) video.removeEventListener(name, does);
      if (counts) video.cancelVideoFrameCallback(watch); else cancelAnimationFrame(guess);
      stop(); off(); this.normal();
    };
  }

  private goOn = false;
  /** Another film, at `frame` of it. */
  load(film: PageVideo | null, frame = 0) {
    if (film?.id === this.film?.id && film?.src === this.film?.src) return void (this.film = film);
    this.goOn = this.playing;
    this.normal(); this.stopShuttle();
    this.had = this.shows;
    this.film = film; this.first = this.told = null; this.wanted = null; this.shown = 0; this.touched = this.shows = false; this.ready = this.failed = false;
    if (film && frame > 0) this.wanted = Math.min(frame, film.frames - 1);
  }
  /** There is a picture. Its first one says where the film begins, and only then a frame's time is known; a browser that
      doesn't tell is waited for no longer than a moment. */
  private loaded = () => {
    this.ready = true;
    const film = this.film;
    setTimeout(() => { if (this.film === film) this.begin(0); }, 250);
  };
  private begin(first: number) {
    if (this.first !== null) return;
    this.first = first;
    if (this.touched) this.wanted ??= 0;
    this.go();
    if (this.goOn) { this.goOn = false; this.play(); }
  }
  /** Somebody wants the film itself, not its poster. */
  private touched = false;
  real() {
    if (this.touched || !this.film) return;
    this.touched = true;
    if (this.first !== null) { this.wanted ??= this.shown; this.go(); } else this.nudge();
  }
  /** iPhones load no picture before somebody plays, unless they are sent to one. */
  private nudge = () => { if ((this.touched || this.wanted !== null) && this.video.readyState < 2 && !this.playing) this.video.currentTime = 0.001; };

  private saw(at: number) {
    if (this.first === null) {
      // Before it was sent anywhere, so this is the first, or the one the clock says if it plays already. Safari tells of
      // none until then, and there a film has to begin at 0, as ours do.
      const passed = this.playing ? Math.floor(this.video.currentTime * this.rate + 0.01) : 0, first = at - passed / this.rate;
      this.begin(passed < 2 && first > 0.5 / this.rate ? first : 0);
    }
    if (this.touched || this.playing) this.shows = true;
    // Some say when the frame begins, and some, after a seek, the time they were sent to: the middle of it.
    this.show(Math.floor((at - (this.first ?? 0)) * this.rate + 0.25));
  }
  private told: VideoFrameCallbackMetadata | null = null;
  /** The frame on the screen this very moment. `frame` is the last one the page was told of, and a busy page is told late
      while the film runs on. Chrome can be asked for the picture that stands there. The others can't, and their clocks are
      late too, but the film has gone on for as long as the page heard nothing. */
  now() {
    const { told, video } = this;
    if (!told || !this.playing || this.wanted !== null || video.readyState < 3) return this.frame;
    let at = 0;
    try { const picture = new VideoFrame(video); at = picture.timestamp / 1e6; picture.close(); } catch { /* not every browser has it */ }
    // Never older than the one it told of: a browser that says so (Firefox does, now and then) doesn't know.
    if (!at || at < told.mediaTime - 0.5 / this.rate) {
      // Up to the page's own last beat it would have told, so a film that stood still until then isn't counted on.
      const heard = Math.max(told.expectedDisplayTime, this.beaten);
      at = told.mediaTime + (Math.max(0, performance.now() - heard) / 1000) * video.playbackRate;
    }
    return Math.min(Math.max(Math.floor((at - (this.first ?? 0)) * this.rate + 0.25), 0), this.frames - 1);
  }
  private beaten = 0;
  private beat = () => { this.beaten = performance.now(); if (this.playing) requestAnimationFrame(this.beat); };
  private show(frame: number) {
    this.shown = Math.min(Math.max(frame, 0), this.frames - 1);
    if (this.wanted !== null && !this.video.seeking && this.sent === this.wanted) this.wanted = this.sent = null;
  }

  /* ---- going somewhere ---- */
  /** Only one seek is under way. What is asked for meanwhile takes the next. */
  private sent: number | null = null;
  seek(frame: number) {
    this.wanted = Math.min(Math.max(Math.round(frame), 0), this.frames - 1);
    this.touched = true;
    if (this.first === null) this.nudge(); else if (!this.video.seeking) this.go();
  }
  private go() {
    if (this.wanted === null) return;
    this.sent = this.wanted; this.told = null;
    // The middle of the frame, where no rounding reaches the ones beside it.
    void this.store.seek((this.first ?? 0) + (this.wanted + 0.5) / this.rate);
  }
  private settle = 0;
  private landed = () => {
    if (this.wanted === null) return;
    if (this.sent !== this.wanted) return this.go();
    // The picture follows; where it was there already, nothing says so.
    clearTimeout(this.settle);
    const to = this.wanted;
    if (this.shown === to) this.wanted = this.sent = null;
    else this.settle = window.setTimeout(() => { if (this.wanted === to && !this.video.seeking) { this.shown = to; this.wanted = this.sent = null; } }, 180);
  };
  step(by: number) { this.stopShuttle(); this.pause(); this.seek(this.frame + by); }

  /* ---- playing ---- */
  play = () => { void this.store.play()?.catch(() => {}); };
  pause = () => { this.stopShuttle(); if (this.store.target) this.store.pause(); };
  toggle = () => (this.playing || this.back ? this.pause() : this.play());

  private spin = 0;
  private sync = () => {
    const { store } = this, was = this.playing;
    this.playing = !store.paused;
    this.volume = store.volume; this.muted = store.muted || store.volume === 0; this.full = store.isFullscreen;
    this.loud = store.volumeAvailability !== 'unsupported';
    // A spinner that comes at once makes a quick film look slow.
    if (store.waiting && !store.paused) this.spin ||= window.setTimeout(() => (this.waiting = true), 300);
    else { clearTimeout(this.spin); this.spin = 0; this.waiting = false; }
    // How long it is since it told means nothing where the film stood meanwhile.
    if (was !== this.playing || store.waiting) this.told = null;
    if (was === this.playing) return;
    if (this.playing) { this.onplay?.(); this.wake(); this.beat(); return; }
    // The picture may be one ahead of what was told of it: it is put on the frame that counts.
    setTimeout(() => { if (!this.playing && this.wanted === null && this.first !== null && !this.video.ended) this.seek(this.shown); }, 60);
    this.onrest?.(this.frame);
  };

  /** J, K and L: back, stop, on; again is twice as fast. Browsers don't play backwards, so that goes from frame to frame. */
  private back = 0;
  private reel = 0;
  shuttle(way: -1 | 1) {
    if (way > 0) {
      this.stopShuttle();
      const next = this.playing ? Math.min(4, this.store.playbackRate * 2) : 1;
      this.store.setPlaybackRate(next); this.play();
      if (next > 1) this.say({ kind: 'fast', amount: next });
      return;
    }
    const faster = Math.min(4, this.back * 2 || 1);
    this.pause(); this.back = faster;
    if (faster > 1) this.say({ kind: 'fast', amount: -faster });
    let last = performance.now(), at = this.frame;
    const turn = (now: number) => {
      at -= ((now - last) / 1000) * this.rate * this.back; last = now;
      this.seek(at); this.wake();
      if (at <= 0) return this.stopShuttle();
      this.reel = requestAnimationFrame(turn);
    };
    this.reel = requestAnimationFrame(turn);
  }
  private stopShuttle() { cancelAnimationFrame(this.reel); this.back = 0; if (this.store.target && !this.fast) this.store.setPlaybackRate(1); }

  /* ---- what shows for a moment ---- */
  private hintEnds = 0;
  say(hint: Hint | null, ms = BURST) { clearTimeout(this.hintEnds); this.hint = hint; if (ms) this.hintEnds = window.setTimeout(() => (this.hint = null), ms); }
  private sleeps = 0;
  wake = () => { this.awake = true; clearTimeout(this.sleeps); this.sleeps = window.setTimeout(() => (this.awake = false), IDLE); };
  rest = () => { clearTimeout(this.sleeps); this.awake = false; };

  private burst = 0;
  private burstAt = 0;
  /** Quick presses add up to `most`; then a new count begins. */
  skip(by: number, most: number, at: number) {
    const on = at - this.burstAt < BURST && Math.sign(this.burst) === Math.sign(by) && Math.abs(this.burst) < most;
    this.burst = on ? this.burst + by : by; this.burstAt = at;
    this.seek(this.frame + by * this.rate);
    this.say({ kind: 'skip', amount: this.burst });
  }
  bursting = (way: number, at: number) => Math.sign(this.burst) === way && at - this.burstAt < BURST;

  sound(to: number, says = true) {
    const level = this.store.setVolume(Math.round(Math.min(Math.max(to, 0), 1) * 100) / 100);
    this.store.setMuted(level === 0); mine.volume = level;
    if (says) this.say({ kind: 'volume', amount: level });
  }
  louder(by: number) { this.sound((this.muted ? 0 : this.volume) + by); }
  mute = (says = false) => { this.store.setMuted(!this.store.muted); if (says) this.say({ kind: 'volume', amount: this.store.muted ? 0 : this.store.volume }); };

  /* Holding is 2×, and letting go carries on as it was, whatever paused it meanwhile. A busy computer tells of a release late,
     so the events' own times decide between a tap and a hold. */
  private fast = false;
  private was = false;
  private pressed = 0;
  private holds = 0;
  hold(e: Event) { this.was = this.playing; this.pressed = e.timeStamp; clearTimeout(this.holds); this.holds = window.setTimeout(this.speed, HOLD); }
  private speed = () => {
    if (this.fast) return;
    this.stopShuttle(); this.fast = true;
    this.store.setPlaybackRate(2); this.play(); this.say({ kind: 'fast', amount: 2 }, 0);
  };
  /** Ends a hold. False when it was only a tap. */
  normal(e?: Event) {
    clearTimeout(this.holds);
    if (!this.fast) return false;
    this.fast = false;
    if (this.store.target) { this.store.setPlaybackRate(1); if (this.was) this.play(); else this.store.pause(); }
    this.say(null, 0);
    return !e || e.timeStamp - this.pressed >= HOLD;
  }
  tap() { if (this.was || this.back) this.pause(); else this.play(); }

  /** Whether it is there at all: not on every phone. */
  get floats() { return this.store.pictureInPictureAvailability !== 'unsupported'; }
  fullscreen = () => {
    const go = () => { (document.fullscreenElement || this.store.isFullscreen ? this.store.exitFullscreen() : this.store.requestFullscreen())?.catch?.(() => {}); };
    // An iPhone's own full screen takes a film only once it plays.
    if (document.fullscreenEnabled || this.shows) return go();
    this.video.addEventListener('playing', go, { once: true }); this.play();
  };
  float = () => { (this.store.isPictureInPicture ? this.store.exitPictureInPicture() : this.store.requestPictureInPicture())?.catch?.(() => {}); };
}
