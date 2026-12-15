import { expect, test } from "bun:test";
import { intent } from "./intent";
// @ts-expect-error The web preview is plain JavaScript.
import { presets } from "../../examples/review/web/revisions/revisions.js";

test("instructions go to Powermove", () => {
  for (const s of [
    ...presets,
    "can you make the title bigger?",
    "Please move the date down a bit",
    "Love this. Make the title blue.",
    "Looks great, make it blue",
    "a little bigger",
    "Smaller date",
    "Hey Powermove, the title is too big",
    "cut the intro",
    "Undo that",
  ])
    expect([s, intent(s, ["Dana", "Rui"])]).toEqual([s, "ask"]);
});

test("feedback and questions stay comments", () => {
  for (const s of [
    "Love it. Can the orb land on the snare instead?",
    "The title could hold a beat longer here, then cut on the snare",
    "Keep this shot <please>",
    "Cut feels early",
    "Start is slow",
    "Is this the final logo?",
    "@Dana make the call on this one",
    "Dana, move this to Friday?",
    "Don't change the date",
    "Could we move the title up to give the runner more room?",
    "Nice",
    "Let’s talk about this Monday",
  ])
    expect([s, intent(s, ["Dana", "Rui"])]).toEqual([s, "comment"]);
});
