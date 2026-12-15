// A clicked button keeps the keyboard, so Space would press it again. A click
// lets go of it: Space then reaches the player. Tab still moves between
// controls, and Space still presses the one it reached.
const held = "button, a, summary, input[type=range]";
let pointer = false;
export function releaseClicks() {
  addEventListener("pointerdown", () => (pointer = true), true);
  addEventListener("keydown", () => (pointer = false), true);
  // On the window, after the click's own handlers have moved focus.
  addEventListener("click", (e: MouseEvent) => {
    const on = document.activeElement as HTMLElement | null;
    if (e.detail && on?.matches(held) && !on.closest('[role="menu"]')) on.blur();
  });
  addEventListener("change", (e) => {
    const on = e.target as HTMLElement;
    if (pointer && on.matches("select")) on.blur();
  });
}
