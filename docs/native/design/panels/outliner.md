# Outliner

Dockable panel `outliner`, title `Outliner`. Files: `js/v4/panels/outliner/`,
`crates/builtins/src/properties/outliner.rs`. Everything in the open
composition's 3D scene as one tree. It reads and selects; the selected thing's
values are Properties' ([inspector.md](inspector.md)).

```
┌ Outliner ────────────────────────────────┐ header
│ [⌕ Search scene                    ] [⋮≡]│ search, original hierarchy
│  ⌄ ⬡ iPad Pro                            │ model
│    ⌄ ▢ Screen                            │ folder of parts
│        ● Display Glass                 ◉ │ part, its material's colour
│    › ▢ Enclosure                         │
│    ♢ Key Light                           │ light parented to the model
│    ⌸ Camera                              │
└──────────────────────────────────────────┘
```

## When it shows

It comes with the first 3D object, light or camera of the open composition and
goes when a composition without one opens. The first time it stands under
Project, 240 pt tall, so Properties keeps its height (above Properties where
there is no Project column); after that, where the person left it. Closing it
is remembered with the workspace until they open it again (Window ▸ Panels). A
workspace with neither keeps to its own panels. Coming and going is no edit:
nothing is saved and there is nothing to undo.

## Rows

| Part | Spec |
|---|---|
| Order | The timeline's, each layer under what carries it: its parent, else its group. A 2D layer has no row, unless it carries a 3D one |
| Row | `m.row` high, `m.tree_indent` a level, `m.inner_radius`. Selected `c.selected_fill`, hovered `c.hover` |
| Mark | The timeline's kind symbols (`cube`, `lightbulb`, `camera`…), `c.secondary`. A part has its material's colour as a dot, a folder `folder` |
| Parts | Under their model, in the folders Properties names, or as the file nests them with `Show Original Hierarchy`. Shut until asked for, unless one is selected, the model carries layers or it is the only model |
| Changed | A `c.accent` dot on a part that was moved or animated |
| Eye | On hover; always while the row is hidden, whose name is `c.muted` as is everything it carries |
| Locked | `lock.fill`; its eye and name take no edits |

## Behaviour

- A click selects the layer, or the part in its model. ⌘ adds or takes one
  layer, ⇧ takes the span.
- A row under the pointer outlines its object, or part, in the viewer.
- A double-click on a layer's name renames it.
- What is picked in the viewer or the timeline opens its way and scrolls into
  view.
- Search finds layer names, and parts by their name, the file's own name, their
  material or their folder. What carries a match stays.
- A model's hidden parts and names are one Undo step each.
- Thousands of parts scroll as a window of rows.

Empty: `Empty Scene` · `3D objects, lights and cameras in this composition
appear here.`
