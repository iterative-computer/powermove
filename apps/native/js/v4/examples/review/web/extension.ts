// The same preview controls drive the rendered samples and View source.
function markerPositions(bpm: number, mode: string) {
  if (mode === "Drop") return [4.4, 11];
  const period = ((mode === "Bar" ? 4 : 1) * 60) / bpm;
  return Array.from(
    { length: Math.floor(15 / period) },
    (_, i) => (i + 1) * period,
  );
}

function chromeGradient(angle: number, viscosity: number, tint: string) {
  const shift = (viscosity - 0.35) * 16;
  return `linear-gradient(${angle + 63}deg in oklab,#fff 8%,color-mix(in srgb,${tint},#000 10%) 30%,#5e6773 ${48 - shift}%,#f3d3c2 ${62 + shift}%,#fff 78%,#8a939e 95%)`;
}

export function extensionPage(app: HTMLElement, effect: boolean, name: string) {
  document.title = name + " · Powermove";
  document.body.className = "extension-page";
  app.innerHTML = `<div class="ext-head">
    <img src="/wordmark.svg" class="review-wordmark" alt="Powermove"><span class="grow"></span>
    <strong>${name}</strong><code>${effect ? "Effect · v2.1" : "Panel · v1.3"}</code>
    <button class="pill" data-act="install">Open in Powermove</button>
    </div>
    <div class="ext-body">
    <section class="ext-demo ${effect ? "" : "panel-demo"}">${
      effect
        ? `<div class="chrome"><b id="effectText" contenteditable="plaintext-only" role="textbox" aria-label="Preview text" spellcheck="false">Flow</b><span hidden aria-label="Powermove logo"></span></div>
      <div class="ext-modes">${["Text", "Logo", "Footage"].map((k) => `<button>${k}</button>`).join("")}</div>`
        : `<div class="beat-panel">
        <div class="row spread"><strong>Beat Markers</strong><code id="bpm">118 BPM</code></div>
        <div id="beats" aria-label="Audio waveform"></div>
        <div class="ext-fields">
        <label>Song<select id="song"><option>Northwind_temp.wav</option><option>Launch_Film.wav</option></select></label>
        <div>Mark every<span class="ext-modes">${["Beat", "Bar", "Drop"].map((k) => `<button>${k}</button>`).join("")}</span></div>
        <div>Found<div class="ext-found"><span><code id="total">29</code>beats</span><span><code>2</code>drops</span></div></div>
        </div>
        <div class="row spread"><strong>Drops</strong><code>2</code></div>
        <div class="drop"><i></i>Chorus hits<code>0:04:12</code></div>
        <div class="drop"><i></i>Final drop<code>0:11:00</code></div>
        <button class="pill" data-act="markers">Drop 29 markers</button>
      </div>`
    }</section>
    <section class="ext-info">
    ${
      effect
        ? `<p>Molten, reflective metal for text and shapes.</p>
      <div class="ext-fields">
        <label>Light angle<span><input id="angle" type="number" min="0" max="360" value="112">°</span></label>
        <label>Viscosity<span><input id="viscosity" type="number" step=".05" min="0" max="1" value="0.35"></span></label>
        <label>Tint<span><input id="tint" type="color" value="#d9e2ec"><output>#D9E2EC</output></span></label>
        <label>Mix<span><input id="mix" type="number" min="0" max="100" value="100">%</span></label>
      </div>`
        : `<p>Finds the beats in your music and drops markers on them.</p>
      <div class="permissions"><small>Permissions</small>
      <div>Read audio on your timeline</div>
      <div>Add markers, undoable in one step</div>
      <div>No internet or files outside the project</div></div>`
    }
    <div class="row"><button id="source">View source</button><button data-act="copy-tool">Copy link</button></div>
    <small>Made in Powermove</small></section>
    </div>
    <dialog><strong>${name} · Preview source</strong><pre></pre><form method="dialog"><button>Close</button></form></dialog>`;
  const get = (q: string) => app.querySelector<HTMLElement>(q)!;
  const source = app.querySelector("dialog")!;
  get("#source").onclick = () => {
    get("pre").textContent = (
      effect ? chromeGradient : markerPositions
    ).toString();
    source.showModal();
  };
  const modes = Array.from(
    app.querySelectorAll<HTMLButtonElement>(".ext-modes button"),
  );
  let active = 0,
    placed = false;
  const input = (q: string) => app.querySelector<HTMLInputElement>(q)!;
  const update = () => {
    modes.forEach((b, i) =>
      b.setAttribute("aria-pressed", String(active === i)),
    );
    if (effect) {
      const preview = get(".chrome");
      const tint = input("#tint").value;
      const val = (q: string) =>
        Math.max(0, Math.min(+input(q).max, +input(q).value));
      get("output").textContent = tint.toUpperCase();
      preview.style.setProperty(
        "--metal",
        chromeGradient(val("#angle"), val("#viscosity"), tint),
      );
      preview.style.setProperty("--mix", String(val("#mix") / 100));
      preview.dataset.mode = modes[active].textContent!;
      get(".chrome span").hidden = active !== 1;
      get(".chrome b").hidden = active === 1;
      return;
    }
    const bpm = input("#song").value.startsWith("Launch") ? 96 : 118;
    const points = markerPositions(bpm, modes[active].textContent!);
    get("#bpm").textContent = bpm + " BPM";
    get("#total").textContent = String(Math.floor(bpm / 4));
    get("#beats").innerHTML =
      Array.from(
        { length: 29 },
        (_, i) =>
          `<i style="height:${8 + 36 * Math.abs(Math.sin(i * bpm) * Math.cos(i * 0.54))}px"></i>`,
      ).join("") +
      points
        .map((sec, i) =>
          placed || i % 4 === 1 || active
            ? `<u style="left:calc(50% + ${(sec / 15 - 0.5) * 199}px)"></u>`
            : "",
        )
        .join("") +
      (placed ? `<small role="status">${points.length} markers</small>` : "");
    get('[data-act="markers"]').textContent = placed
      ? "Undo markers"
      : `Drop ${points.length} markers`;
  };
  modes.forEach(
    (b, i) =>
      (b.onclick = () => {
        active = i;
        placed = false;
        update();
      }),
  );
  if (effect) get(".ext-fields").oninput = update;
  else {
    get("#song").onchange = () => {
      placed = false;
      update();
    };
    get('[data-act="markers"]').onclick = (e) => {
      e.stopPropagation();
      placed = !placed;
      update();
    };
  }
  update();
}
