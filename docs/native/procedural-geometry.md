# Agent modeling in 3D Studio

Use `run_script` with `types: ["geometry", "scene3d"]` to inspect the installed signatures. The script runs inside Powermove's TypeScript sandbox. Mesh construction is local to that script. Only `create`, `instances` and `replace` call the scoped Studio editor. Normal permissions, revision checks and undo apply.

## Build a rotating slotted wheel

Run the following script in an empty composition at least four seconds long.

```ts
const g = pm.geometry;
let wheel = g.bevel(g.cylinder(1, 0.2), 0.04);
for (const { x, z } of g.radial(8, 0.7)) {
  wheel = g.subtract(wheel, g.translate(g.cylinder(0.14, 1), [x, 0, z]), 0.025);
}
const mesh = g.surface(wheel, [2.3, 0.5, 2.3], [52, 16, 52]);
const id = await g.create(g.pattern(mesh, "metal", { seed: 12 }), {
  name: "Rotor",
  material: { p: { color: "#D4A457", metalness: 0.85, roughness: 0.3 } },
  p: { rx: 50, ry: g.track([0, 4], t => 90 * t) },
});
await pm.scene3d.edit({ operation: "auto_studio" });
return id;
```

## Choose a construction method

- **Solid modeling.** Fields return negative distances inside the solid. Combine them with `union`, `subtract` and `intersect`. An optional third argument rounds the joint. `bevel` expands a field outwards. `box(size, radius)` rounds edges within fixed dimensions. These operations work on fields before meshing. Imported triangle meshes are outside their scope.
- **Meshing.** `surface` samples an origin-centered volume using surface nets. Leave empty space on every side. Use 3–128 cells per axis, with several cells across the smallest feature. Undersampling can miss narrow holes. For an existing indexed triangle mesh supply flat XYZ positions and zero-based triangle indices to the mesh functions.
- **Curves and lofts.** `curve` interpolates control points. `sweep` takes a path and a radius or radius function. `loft` connects rings with equal vertex counts. Keep the winding consistent and cap only convex ends. Closed paths omit the repeated endpoint.
- **Deformation.** Subdivide before bending or painting fine detail. Subdivision splits triangle edges, with optional smoothing. Twist and bend use radians per unit of local Y. Layer rotations use degrees. Displacement follows vertex normals.
- **Material.** `paint` and the wood, marble, fabric and metal patterns bake linear RGB vertex colors. Studio multiplies these by the layer's base color. Use a white base for unmodified tints. Roughness, metalness and other physical properties stay on the material.
- **Animation.** `track` generates editable linear keys from strictly increasing local seconds. Use `instances` for separate layers with individual transforms. Identical sources share the renderer's mesh cache. Each layer stores its own mesh and uses one edit. Use Studio scatter for large populations.

Each mesh supports up to 100,000 vertices and 100,000 triangles. A track supports up to 2,400 samples. The script's memory, time and call limits also apply. Save the script to regenerate shapes. The project stores the resulting geometry and keys. Call `replace` with an existing layer ID to regenerate only its mesh.

## Heliotrope

[The example](../../apps/native/examples/heliotrope.ts) runs as one script body in a blank 10-second 16:9 composition at 24 fps. The ten outer petals and nine inner petals use deformed lofts. The glowing wires use variable-radius sweeps. The perforated rotor combines three solid operations and rounded edges. The carved globe uses subdivision, seeded displacement and marble coloring. The lower trim, inner petals and rotor demonstrate wood, fabric and metal. The camera, gimbals, satellites and individual petals use sampled animation tracks.
