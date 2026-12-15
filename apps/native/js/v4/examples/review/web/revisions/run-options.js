// Which model answers and how far it may go on its own. Names match the
// app's: the models are Powermove's catalogue, the access modes its approvals.
export const models = [
  { id: "openai/gpt-6.2-sol", name: "GPT-6.2 Sol", group: "OpenAI" },
  { id: "openai/gpt-6.2-astra", name: "GPT-6.2 Astra", group: "OpenAI" },
  { id: "openai/gpt-6-luna", name: "GPT-6 Luna", group: "OpenAI" },
  { id: "anthropic/claude-opus-5-5", name: "Claude Opus 5.5", group: "Claude" },
  {
    id: "anthropic/claude-sonnet-5-5",
    name: "Claude Sonnet 5.5",
    group: "Claude",
  },
];
export const access = [
  {
    id: "editor",
    name: "Composition only",
    detail: "Edit the composition. No shell, files or web.",
  },
  {
    id: "supervised",
    name: "Supervised",
    detail: "Ask before anything outside the project sandbox.",
  },
  {
    id: "auto",
    name: "Auto",
    detail: "Approve routine actions and ask about the rest.",
  },
  {
    id: "full",
    name: "Full access",
    detail: "Run commands and edit files anywhere without prompts.",
  },
];
const saved = (key, list, fallback) => {
  let id = null;
  try {
    id = localStorage.getItem("pm-review-" + key);
  } catch {}
  return list.some((o) => o.id === id) ? id : fallback;
};
export const chosenRun = {
  model: saved("model", models, "openai/gpt-6.2-sol"),
  access: saved("access", access, "auto"),
};
const lists = { model: models, access };
export const runName = (kind) =>
  lists[kind].find((o) => o.id === chosenRun[kind]).name;

/** Two buttons sharing one menu, opened above the prompt box. */
export function runPickers({ menu, buttons, icons, opened, picked }) {
  let kind = null,
    from = null;
  const paint = () => {
    for (const [k, b] of Object.entries(buttons)) {
      b.querySelector("span").textContent = runName(k);
      b.setAttribute(
        "aria-label",
        (k === "model" ? "Model, " : "Permissions, ") + runName(k),
      );
      b.setAttribute("aria-expanded", String(kind === k));
    }
  };
  const close = (refocus) => {
    if (!kind) return;
    kind = null;
    menu.hidden = true;
    paint();
    if (refocus) from?.focus();
  };
  const open = (k) => {
    if (kind === k) return close();
    opened();
    kind = k;
    from = buttons[k];
    let group = "";
    menu.setAttribute("aria-label", k === "model" ? "Model" : "Permissions");
    menu.innerHTML = lists[k]
      .map((o) => {
        const heading =
          o.group && o.group !== group ? "<strong>" + o.group + "</strong>" : "";
        group = o.group;
        return (
          heading +
          '<button type="button" role="menuitemradio" data-run="' +
          o.id +
          '" aria-checked="' +
          (o.id === chosenRun[k]) +
          '"><span>' +
          o.name +
          (o.detail ? "<small>" + o.detail + "</small>" : "") +
          "</span>" +
          icons.check +
          "</button>"
        );
      })
      .join("");
    menu.hidden = false;
    const box = menu.parentNode.getBoundingClientRect(),
      at = from.getBoundingClientRect();
    menu.style.left =
      Math.max(0, Math.min(at.left - box.left, box.width - menu.offsetWidth)) +
      "px";
    paint();
    menu.querySelector('[aria-checked="true"]').focus();
  };
  for (const [k, b] of Object.entries(buttons)) b.onclick = () => open(k);
  menu.onclick = (e) => {
    const b = e.target.closest("[data-run]");
    if (!b) return;
    chosenRun[kind] = b.dataset.run;
    try {
      localStorage.setItem("pm-review-" + kind, b.dataset.run);
    } catch {}
    close();
    picked();
  };
  menu.onkeydown = (e) => {
    const rows = [...menu.querySelectorAll("[data-run]")],
      i = rows.indexOf(document.activeElement);
    const next = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: -1 }[e.key];
    if (e.key === "Escape" || e.key === "Tab") close(true);
    else if (next !== undefined) rows.at(next % rows.length).focus();
    else return;
    e.preventDefault();
    e.stopPropagation();
  };
  document.addEventListener("pointerdown", (e) => {
    if (!menu.contains(e.target) && !e.target.closest("#model,#access")) close();
  });
  paint();
  return close;
}
