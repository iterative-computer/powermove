# Store redesign

Status: approved direction (design owner review). Applies to the native Store window
(`apps/native/crates/app/src/store_window.rs`) and the publish flow
(`publish.rs`, the publish sheet). Follow `language.md` and `tokens.md`; reuse `pm-design`
tokens and existing components. The frames referenced below are reference images, not
pixel specs: match their structure, hierarchy and copy; take colours, type sizes, radii and
spacing from tokens.

## Principles

1. **A list, not a storefront.** The Store has a handful of extensions. One list with kind
   filters reads as complete; shelves of cards read as empty. (A shelf/grid Discover can come
   back once there are dozens; keep the data path, drop the UI.)
2. **Show what it does.** Every listing gets a 16:9 preview tile. Until listings carry preview
   media, the tile is the listing icon centred on a field tinted from the icon (or the existing
   per-listing generated gradient). The tile is where future preview video plays.
3. **Publishing is one page, not a stack of sheets.** Form on the left, live preview of the
   listing on the right, safety checks in a footer that run on their own.
4. **Quiet chrome.** No explanatory sub-lines under page titles. Secondary explanations live
   behind an ⓘ hover.
5. **One accent moment.** The accent colour is only for the primary action on a page
   (Get, Publish). Success uses the existing positive/ok token and only means "check passed".

## Window structure

Sidebar (fixed width, existing sidebar material) + content.

Sidebar, top to bottom:
- Search field ("Search extensions", ⌘K hint if the shortcut exists). Searching filters the
  Extensions list in place.
- **Extensions** (the list page).
- Section label **Your library**: **Installed** (count), **Updates** (accent count badge when
  > 0, hidden at 0), **Made by you** (count).
- Spacer.
- **Publish an Extension** button (secondary style; opens Made by you / publish start).
- Account row when signed in (avatar initial, handle, "N published · N installs" if known).

Remove: the Discover | Library segmented control, per-kind sidebar rows, the header
Publish pull-down.

## 1 · Extensions (list) — frame `1-extensions-list.png`

- Page title "Extensions". No sub-line.
- Filter chips: **All N**, then one chip per kind *that has at least one listing*, each with its
  count. Selected chip is filled. Right side: "Sort: Most installed ⌄" (Most installed / Newest /
  Name) using the system pop-up/menu.
- Rows (full content width, row hover = subtle filled background, no dividers):
  - 160×90 preview tile (radius per tokens).
  - Name (row title); tagline; meta line "Kind · maker" + verified seal.
  - Installs column, right-aligned, fixed width ("2.4k installs").
  - Action slot, fixed width, right-aligned: **Get** (secondary pill; the hovered row's Get uses
    the accent), "✓ Installed", **Update**, **Turn On**, or a progress label while busy
    (existing `detail_action` states).
  - Click anywhere else on the row opens the extension page.
- Loading: skeleton rows. Empty filter: one line + "Show all". Offline: existing load error copy.

## 2 · Extension page — frames `2-extension-page.png`, `2b-sandbox-info-hover.png`

- Breadcrumb in the content toolbar: "Extensions / <name>" (back returns to the list keeping
  filter + scroll).
- Header: 88 pt icon, name (large title), tagline, meta line "maker ✓ · Kind · N installs ·
  N forks". Right: primary **Get** (accent) or the current action state.
- Body, two columns:
  - Left (wide): large 16:9 preview tile; then **About** (only when it says more than the
    tagline).
  - Right: trust line, What's new, Details.
- **Trust line**: shield badge + "Runs in the sandbox" + ⓘ. Hovering ⓘ shows a popover/tooltip
  with the permission sentences (`permission_lines`) and "Checked on every version before it
  went live." When the extension needs full access: warning badge + "Needs full access" + ⓘ
  with the same structure. No permission text inline.
- **What's new**: heading, version + date in mono at the right, release notes, "Version
  history" link (existing history view).
- **Details** rows (label left, value right, hairline between rows): Adds (includes_text),
  Works with (compatibility), Licence, Source → "Read N files" (existing source viewer),
  Forked from (when set). Setup values, if any, stay as today with their "Set Up…" action.
- Owner of the listing (published from this Mac): see §7.

## 3 · Updates — frame `3-updates.png`

- Title "Updates". Right: "Check Now" (secondary). No sub-line.
- Section label "WAITING FOR YOU · N":
  - Update cards: icon, name, "1.3 → 1.4" (mono). If the update declares permissions the
    installed version did not have, the card says so in one sentence ("This update asks for
    something new. It wants to use the internet, only to reach api.example.com.") with
    **Allow and Update** (accent) / **Stay on 1.3**. Otherwise the card shows the release note
    line and **Update**.
  - "No longer on the Store" items: "Its maker took it off the store. It keeps working in your
    projects but won't get updates." with **Keep** / **Remove**.
- When there are several plain updates: "Update All" next to Check Now.
- Empty: "Everything is up to date."
- Not in this pass (needs backend): automatic updates and "Go back to <version>".

## 4 · Installed

Same row component as the list (tile, name, tagline/kind, version in mono in the installs
column), corner = the existing NSSwitch, "…" menu as today. Group "Needs attention" first if
any (broken, needs trust, removed from store).

## 5 · Made by you / Publish start — frame `4-publish-choose.png`

- Title "Publish an extension". No sub-line.
- Section label "MADE BY YOU". Rows: icon, name, meta ("Effect · used in 3 projects" when
  known, else kind + size), status pill (Never published = accent tint; Update ready = neutral;
  Up to date = plain text; Can't load = warning with the reason on hover) and an action
  (**Publish…** accent / **Update…** / "View listing").
- Below: a dashed drop zone "Drop an extension folder here — or choose one from your Mac"
  (folder picker), wired to the existing import/publish-from-folder path if there is one; if
  not, it imports the folder into Made by you first.
- Three short steps: "1 Check the listing / 2 Checks run on their own / 3 Live in seconds"
  with one line each.
- No "New Extension…" or "Ask Agent" button here.

## 6 · Publish page — frames `5-publish-page.png`, `6-publish-check-failed.png`

Replaces the publish sheet(s) and the separate preparing/sandbox sheets. Opens inside the
Store window as a focused page (sidebar hidden, title "Publish <name>" + "Draft saved",
**Close** at the right). Esc / Close returns to Made by you; the draft is kept.

Left column (form, scrolls):
- Icon well (84 pt) with "Change" → the existing icon crop/upload.
- Name, Tagline (character counter "38 / 160" using the server limit).
- Kind (pop-up) and Version (mono, pre-filled with the suggested next version, "Last
  published x" as placeholder/help on hover).
- About (first publish) or What's new (update) multi-line field.
- Fields the server cannot change on an update are shown read-only with an ⓘ explaining why.
- No visibility field (always public), no preview-media field yet.

Footer (pinned at the bottom of the left column):
- Check rows: **Runs in the sandbox**, **Access**, **Secrets** — each with status icon
  (spinner while checking, ok) and one plain-language line when passing.
- When one or more checks fail, they unify into one concise error card listing each issue
  with its mono code location (`file:line`) when available, a primary **Fix with Agent**
  button, optional one-click **Declare it** for undeclared permissions, and **Check again**.
  Possible secret waivers keep their "Why it's safe" input inside the card.
- Clicking **Fix with Agent** animates in a dismissible right-hand Agent sidebar hosting the
  editor's Agent panel and composer (with model, reasoning effort, and access pickers),
  pre-filled with a concise prompt fixing the issue(s) without sending automatically.
- Licence line ("Shared under the MIT licence, so anyone can install and fork it. You can edit
  the listing or take it down later.") and the primary button **Publish 1.0** (accent).
  While blocked: disabled, label "Fix N thing(s) to publish", and the licence line becomes
  "Everything else is ready. Your draft is saved, so you can close this and come back."
- Publishing shows progress in the button area ("Uploading 3 of 9 files…", "Publishing…");
  the human check (first publish) and native confirmation stay as the platform requires.

Right column (preview, darker field):
- Segmented control: Your page | In the list.
- Your page: the extension page header + preview tile as it will look, bound live to the form
  fields; trust line reflects the check state (problem → "Sandbox check needs a fix. Nobody
  sees this page until it passes.").
- In the list: the list row as it will look.

## 7 · Published / owner view — frame `7-published.png`

After a successful publish, and whenever the owner opens their own listing:
- Banner (positive tint) "<name> is live" + "It's in the list and in search." + **Copy Link**.
  The banner shows only right after publishing.
- Header: icon, name, status dot "Live for everyone · <version> · Published <relative time>".
  Actions: **Edit Listing** (if the server supports listing edits; otherwise omit),
  **Publish Update…** when this Mac has changes, else a disabled "No changes to publish",
  "…" menu (Withdraw version / Show in Finder).
- Stats row (large light numerals, hairline dividers): Installs, Forks (+ "See what they
  changed" when forks exist). Only metrics the server provides.
- Versions list (version mono, notes, date, **Withdraw** per version, with the existing
  "People who have it keep it; nobody new gets it." confirmation).

## Out of scope (needs backend first)

Preview media capture/upload, "Try on my project", automatic updates + rollback, usage
("used in N projects") metrics, agent-drafted About/notes, listing edits after first publish
(unless the server already supports them).
