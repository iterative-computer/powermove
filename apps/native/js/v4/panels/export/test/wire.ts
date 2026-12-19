/** Test only: the export sheet's commits through the native surface validator. */
import type { Commit } from "../../../src";
import { accessibility, replay as validate } from "../../../eval/native-wire";

const DARK = {
  light: false,
  contrast: false,
  motion: false,
  transparency: false,
};
export function replay(
  commits: Commit[],
  appearance: Partial<typeof DARK> = {},
  focus?: number,
) {
  return validate(
    commits.map((commit) => ({
      commit,
      appearance: { ...DARK, ...appearance },
      glass: true,
      focus,
    })),
  ).map((row) => ({
    ...row,
    ax: accessibility(
      row,
      "id",
      "role",
      "label",
      "value",
      "numericValue",
      "toggled",
    ),
  }));
}
