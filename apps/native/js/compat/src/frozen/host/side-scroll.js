// Extracted from v1.2.0 apps/desktop/src/renderer/src/layout/side-scroll.ts.
/* Wheel routing for the side columns. A side column and the panels inside it
   both scroll, and the browser latches a wheel gesture to the scroller it
   started on: once a panel's list hits its end, the rest of that swipe went
   nowhere, and the column only moved when the pointer sat on a header or a
   gap. Route each wheel event instead: the innermost element that can still
   move in that direction takes it, and otherwise the column does. */
export const SIDE_DOCKS = new Set(["left", "right"]);
