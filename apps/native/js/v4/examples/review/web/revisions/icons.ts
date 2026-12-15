const shapes = {
  repeat:
    "M4 11V9A4 4 0 0 1 8 5H20M17 2L20 5L17 8M20 13V15A4 4 0 0 1 16 19H4M7 16L4 19L7 22",
  lock: "M6 10H18Q20 10 20 12V19Q20 21 18 21H6Q4 21 4 19V12Q4 10 6 10M7 10V7A5 5 0 0 1 17 7V10M12 14V17",
  check: "M4 12L9 17L20 6",
  back: "M9 4L3 10L9 16M3 10H14C23 10 23 20 14 20H12",
  layers: "M2 7L12 2L22 7L12 12ZM2 12L12 17L22 12M2 17L12 22L22 17",
  chevron: "M6 9L12 15L18 9",
  plus: "M4 12H20M12 4V20",
  pen: "M4 16L15.7 4.3Q17.5 2.5 19.3 4.3L19.7 4.7Q21.5 6.5 19.7 8.3L8 20L3 21ZM14 6L18 10M4 16L8 20",
  photo:
    "M5 4H19Q21 4 21 6V18Q21 20 19 20H5Q3 20 3 18V6Q3 4 5 4ZM3 16L8 11L12 15L16 12L21 17M16 8A1 1 0 1 0 14 8A1 1 0 1 0 16 8",
  play: "M7 4L20 12L7 20Z",
  pause: "M7 5H10V19H7ZM14 5H17V19H14Z",
  speaker: "M3 9H7L12 5V19L7 15H3ZM16 9Q19 12 16 15M19 6Q25 12 19 18",
  mute: "M3 9H7L12 5V19L7 15H3ZM16 9L22 15M16 15L22 9",
  expand: "M9 4H4V9M15 4H20V9M9 20H4V15M15 20H20V15",
  minimize: "M4 9H9V4M20 9H15V4M4 15H9V20M20 15H15V20",
  comment: "M6 4H18Q21 4 21 7V15Q21 18 18 18H10L5 21V18Q3 18 3 15V7Q3 4 6 4Z",
  share:
    "M7 8V16M8 12C8 9 17 13 17 8M7 8A2.5 2.5 0 1 0 7 3A2.5 2.5 0 1 0 7 8M17 8A2.5 2.5 0 1 0 17 3A2.5 2.5 0 1 0 17 8M7 21A2.5 2.5 0 1 0 7 16A2.5 2.5 0 1 0 7 21",
  download: "M12 3V16M7 11L12 16L17 11M4 20H20",
  send: "M12 19V5M6 11L12 5L18 11",
  spark: "M10 4Q10 13 2 13Q10 13 10 22Q10 13 18 13Q10 13 10 4ZM18 2V8M15 5H21",
  erase: "M4 6H20M9 6V3H15V6M6 6L7 21H17L18 6M10 10V17M14 10V17",
  x: "M6 6L18 18M6 18L18 6",
};
export const icons = Object.fromEntries(
  Object.entries(shapes).map(([k, d]) => [
    k,
    '<svg viewBox="0 0 24 24" aria-hidden="true" fill="' +
      (["pause", "play"].includes(k) ? "currentColor" : "none") +
      '" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="' +
      d +
      '"/></svg>',
  ]),
);
