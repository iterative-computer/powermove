// Motion for the review list, panel and popup. Every helper settles the DOM
// in its final state first and only animates what is already true, so a
// re-render or a reduced-motion setting never leaves the page half-changed.
const calm = matchMedia("(prefers-reduced-motion: reduce)");
export const ease = "cubic-bezier(0.2, 0.8, 0.2, 1)";
export const still = () => calm.matches;

// A reply area or card that just appeared grows from nothing.
export function grow(el, { duration = 240, delay = 0 } = {}) {
  if (still() || !el.isConnected) return null;
  const cs = getComputedStyle(el);
  const full = {
    height: cs.height,
    paddingTop: cs.paddingTop,
    paddingBottom: cs.paddingBottom,
    marginBottom: cs.marginBottom,
  };
  const closed = {
    height: "0px",
    paddingTop: "0px",
    paddingBottom: "0px",
    marginBottom: "0px",
  };
  el.style.overflow = "hidden";
  const a = el.animate(
    [
      { ...closed, opacity: 0, transform: "translateY(-4px)" },
      { ...full, opacity: 1, transform: "none" },
    ],
    { duration, delay, easing: ease, fill: "backwards" },
  );
  const done = () => (el.style.overflow = "");
  a.onfinish = a.oncancel = done;
  return a;
}

// Put back a node the last render removed (measured at height `h` before it
// went), then shrink it away where it used to be. The copy is inert and has no ids, so lookups, clicks
// and form posts only ever reach the live list.
export function ghost(old, parent, before, h) {
  if (still() || !parent?.isConnected || !h) return null;
  old.inert = true;
  old.setAttribute("aria-hidden", "true");
  for (const el of [old, ...old.querySelectorAll("[id],[data-id],[data-card]")]) {
    el.removeAttribute("id");
    delete el.dataset.id;
    delete el.dataset.card;
  }
  old.classList.add("leaving");
  parent.insertBefore(old, before ?? null);
  const cs = getComputedStyle(old);
  old.style.overflow = "hidden";
  old.style.pointerEvents = "none";
  const a = old.animate(
    [
      {
        height: h + "px",
        paddingTop: cs.paddingTop,
        paddingBottom: cs.paddingBottom,
        marginBottom: cs.marginBottom,
        opacity: 1,
      },
      {
        height: "0px",
        paddingTop: "0px",
        paddingBottom: "0px",
        marginBottom: "0px",
        opacity: 0,
      },
    ],
    { duration: 200, easing: ease },
  );
  a.onfinish = a.oncancel = () => old.remove();
  return a;
}

// New rows rise into place.
export function rise(el, delay = 0) {
  if (still() || !el.isConnected) return null;
  return el.animate(
    [
      { opacity: 0, transform: "translateY(6px)" },
      { opacity: 1, transform: "none" },
    ],
    { duration: 220, delay, easing: ease, fill: "backwards" },
  );
}

// The side panel slides between its tracks instead of jumping. `apply`
// switches the layout class; the grid is pinned in pixels while it moves.
// Reversing mid-slide starts from where the panel is now.
let sliding = null,
  fading = null;
export function slidePanel(main, aside, open, apply) {
  const narrow = matchMedia("(max-width: 800px)").matches;
  const prop = narrow ? "gridTemplateRows" : "gridTemplateColumns";
  const side = narrow ? "height" : "width";
  const from = sliding && getComputedStyle(main)[prop],
    fromFade = fading && getComputedStyle(aside);
  const fromLook = fromFade && {
    opacity: fromFade.opacity,
    transform: fromFade.transform,
  };
  sliding?.cancel();
  fading?.cancel();
  sliding = fading = null;
  const reset = () => {
    main.style[prop] = "";
    main.style.overflow = "";
    aside.style[side] = "";
    aside.style.justifySelf = aside.style.alignSelf = "";
  };
  reset();
  if (still()) return apply(open);
  // Measure the open layout, then animate toward the requested one.
  apply(true);
  const tracks = getComputedStyle(main)[prop].split(" ").map(parseFloat);
  if (tracks.length !== 2 || tracks.some(isNaN)) return apply(open);
  const [lead, size] = tracks;
  const shown = `${lead}px ${size}px`,
    hidden = `${lead + size}px 0px`;
  const start = from && from.split(" ").length === 2 ? from : open ? hidden : shown;
  const end = open ? shown : hidden;
  main.style.overflow = "hidden";
  aside.style[side] = size + "px";
  aside.style[narrow ? "alignSelf" : "justifySelf"] = "start";
  main.style[prop] = end;
  const away = {
    opacity: 0.2,
    transform: narrow ? "translateY(18px)" : "translateX(18px)",
  };
  const here = { opacity: 1, transform: "none" };
  const anim = (sliding = main.animate([{ [prop]: start }, { [prop]: end }], {
    duration: 280,
    easing: ease,
  }));
  fading = aside.animate([fromLook || (open ? away : here), open ? here : away], {
    duration: 280,
    easing: ease,
  });
  anim.onfinish = () => {
    if (sliding !== anim) return;
    sliding = fading = null;
    reset();
    apply(open);
  };
}
