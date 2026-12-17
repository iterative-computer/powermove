# Procedural modeling in Studio

Use `run_script` with `types: ["model", "scene", "scene3d"]` for the installed signatures. A model recipe describes geometry in Y-up Studio units. Set the World's `metersPerUnit` when working to a physical scale. Rotation and smoothing angles use degrees.

## Build and inspect a two-part bottle

The first script checks the proposed assembly, shows a geometry preview, creates two editable layers and frames the shot. The order of parts has no effect on support placement.

```ts
const parts: pm.ModelPart[] = [
  {
    id: "body", floor: true,
    solid: {
      shape: pm.model.revolve([[0.43,0],[0.48,0.05],[0.48,1.1],[0.22,1.36],[0.2,1.52]]),
      smooth: 40
    },
    material: { preset: "ceramic", p: { color: "#246866" } }
  },
  {
    id: "cap", on: "body",
    solid: { shape: pm.model.cylinder(0.23,0.24), smooth: 35 },
    material: { preset: "gold" }
  }
]
const checks = { pairs: [["body","cap"]], strict: true } as const
const plan = await pm.scene.inspect(parts, checks)
pm.show(await pm.scene.preview(parts))
const { changed } = await pm.scene.build(parts, checks)
await pm.scene.studio()
return { changed, contacts: plan.contacts, shot: await pm.scene.measure(0) }
```

A later script can change the body height while preserving the cap, materials and layer IDs.

```ts
const body = (await pm.scene.parts()).find(p => p.id === "body")!
body.solid.shape = pm.model.revolve([[0.43,0],[0.48,0.05],[0.48,1.55],[0.22,1.81],[0.2,1.976]])
const report = await pm.scene.build([body])
await pm.scene.studio()
pm.show(...await pm.look.frames([0]))
return report.changed
```

## Check before animating

- `pm.scene.build` takes complete recipes for the IDs supplied. It recomputes supported parts recursively and leaves unrelated assemblies alone. The `on` relation centers the two bounding boxes in X and Z and places the bottom of the part at the top of its support. `at` adds a world-space offset. Use `floor: true` to align to Y = 0.
- Recipes live on the object beside the baked indexed mesh. Changing a source directly with `edit_3d` detaches its recipe. Setup relationships resolve on build. Timeline transforms and material edits live on the ordinary layers. Finish rebuilding before parenting, rotating, scaling or animating. Use layer parenting for subsequent coordinated motion.
- `inspect` and `preview` evaluate recipes without altering the project. Omit the parts argument to inspect saved recipes. Geometry previews omit the shot's lights and materials. Ask for `features: true` to measure symmetry, estimated wall thickness, planar regions and up to eight cylinders, or `section: y` to measure a horizontal cross-section.
- Contacts describe touching, near or intersecting pairs. Use explicit `pairs` for distances and closest points. Contact classification uses tolerances. Intentional overlaps are allowed unless `strict` is true. Mesh validity checks always run.
- `measure(seconds)` uses the active Studio models' evaluated world transforms and the shot camera. Projected bounding rectangles are conservative. They do not measure occlusion or pixel coverage. Inspect `pm.look.frames` for the final result. `pick(x,y)` identifies imported-model material slots at the playhead.
- `studio()` reframes the active camera and updates three tagged area lights. Hand-created lights and rigs predating the tags are left alone. Run it before custom lighting adjustments.

## Modeling limits and dependency

The script bridge accepts typed operations only. Each request supports up to 64 parts, 64 explicit pairs, 256 KiB of input and 24,000 triangles. Each part supports up to 24 modifiers and 8,192 triangles. Curves use up to 64 points, lofts up to 32 sections, and circular profiles 3–96 segments. The document's 8 MiB geometry budget still applies. Linear and radial patterns bake into one mesh. Use separate parts for individually animatable copies.

The pinned [Sculta core](https://github.com/wrong-nebula/sculta/tree/bdf85539a2b458ba50e2acd92ec8a15d3bbc048b/crates/sculta-core) dependency declares [GPL-3.0-or-later](https://github.com/wrong-nebula/sculta/blob/bdf85539a2b458ba50e2acd92ec8a15d3bbc048b/Cargo.toml). Its kernel runs during authoring and geometry preview. Studio continues to render ordinary mesh layers. The bridge exposes no external script evaluator, path or file loader.
