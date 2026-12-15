// Decides where the words in the prompt go: "ask" starts a change with
// Powermove, "comment" leaves a note for the team. It reads the sentence shape,
// so it is instant and works offline. Anything uncertain is a comment. The
// editor's Agent panel and the web revision preview share these rules.
const verbs =
  "make|change|move|shift|set|turn|shrink|enlarge|grow|increase|decrease|reduce|add|remove|delete|hide|show|swap|replace|try|use|align|center|centre|sync|land|slow|speed|fade|delay|start|end|extend|shorten|trim|cut|bring|put|push|pull|lower|raise|brighten|darken|lighten|scale|resize|recolor|recolour|animate|undo|redo|revert|give|tighten|loosen|rename|rewrite|drop|flip|rotate|crop|blur|match|fix|nudge|zoom|pan|hold|split|insert|apply|create|generate";
const polite =
  /^(?:(?:hey|hi|ok|okay|please|pls|now|also|just|then|and|let['’]s)[\s,]+|(?:can|could|would|will) you[\s,]+|i(?:['’]d| would) like you to\s+|i (?:want|need) you to\s+)+/;
const command = new RegExp("^(?:" + verbs + ")\\b");
// "Cut feels early" and "Start is slow" describe; they don't instruct.
const describes = new RegExp(
  "^(?:" +
    verbs +
    ")s?\\s+(?:here\\s+|there\\s+)?(?:is|are|was|were|isn['’]?t|feels?|looks?|seems?|sounds?|works?|lands?|reads?|comes?)\\b",
);
const fragment =
  /^(?:(?:a )?(?:little|bit|touch|lot)|slightly|much|way)?\s*(?:bigger|larger|smaller|brighter|darker|lighter|faster|slower|earlier|later|higher|lower|bolder)\b(?:[.!]|\s+(?:title|headline|date|orb|background|logo|text)\b|$)/;

export type Route = "ask" | "comment";
export function intent(text: string, people: string[] = []): Route {
  const all = text.trim().toLowerCase();
  if (!all) return "comment";
  if (/^(?:hey\s+|@)?powermove\b/.test(all)) return "ask";
  // A named teammate is who the words are for.
  const first = all.match(/^(?:hey\s+|hi\s+)?@?([\p{L}'’-]+)/u)?.[1];
  if (all.startsWith("@") || people.some((p) => p.toLowerCase() === first))
    return "comment";
  for (const part of all.split(/[.!?;\n]+\s*/)) {
    // "Looks great, make it blue": the instruction can follow a comma.
    for (const clause of [
      part,
      ...part.split(/,\s*(?=(?:(?:but|so|now|please|can you|could you)\s+)?(?:make|change|move|remove|add|set)\b)/).slice(1),
    ]) {
      const words = clause.trim().replace(/^(?:but|so)\s+/, "").replace(polite, "");
      if (fragment.test(words)) return "ask";
      if (command.test(words) && !describes.test(words)) return "ask";
    }
  }
  return "comment";
}
