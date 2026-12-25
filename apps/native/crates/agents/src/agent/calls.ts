// Times are composition seconds. Ids are the strings the outline shows, and what add() returns. x/y are pixels from the top left.
await pm.project.outline(); // the first read: playhead, selection, and each layer's id, times, content, keys, effects (id) and changed values
(await pm.layers.find("title"))?.id; // by name; pm.layers.list({ type, at }); pm.layers.get(id) is everything (long)
await pm.text.set(id, { text: "Hi", color: "#ff3b30", size: 96, weight: 700, font: "Inter", align: "center" }); // a text layer's words and style
await pm.layers.set(id, { name: "Intro", start: 1, duration: 3, visible: true, locked: false, blend: "screen", parent: null });
await pm.properties.set(id, "position.x", 640); // position.y, scale.x, scale.y (100 = full), rotation, opacity (0-100); on solids and shapes c.color, c.w, c.h, c.radius
await pm.keyframes.set(id, "opacity", [{ time: 0, value: 0, ease: "easeOut" }, { time: 0.5, value: 100 }]);
for (const p of ["scale.x", "scale.y"] as const) await pm.keyframes.set(id, p, [{ time: 0, value: 80, ease: [0.16, 1, 0.3, 1] }, { time: 0.5, value: 100 }]); // a key's ease shapes the way to the next one: a name ("linear", "easeIn", "easeInOut") or a curve; hold: true jumps
await pm.text.add("Hello", { name: "Hello", x: 640, y: 360, size: 80, color: "#ffffff", start: 0, duration: 3 });
await pm.text.title("Chapter Two", { kind: "center", subtitle: "The harbour", at: 2, duration: 4, from: "bottom", group: true }); // or "top", "lowerThird": finished, fading in and out; from slides it in from a side, group makes its Agent Group
const plate = await pm.layers.add("solid", { name: "Plate", start: 0, duration: 3, index: 1, properties: { "c.color": "#101820", "c.w": 1280, "c.h": 720 } }); // or "shape", "adjustment", "null"; index 0 is the top, 999 the bottom; solids sit by their top left, shapes by their centre
const dot = await pm.layers.add("shape", { name: "Dot", start: 0, duration: 3, color: "#ff3b30", content: { shape: "ellipse" }, properties: { "c.w": 160, "c.h": 160, "position.x": 640, "position.y": 360 } }); // "rect" (radius), "polygon" and "star" (points), "line"; stroke, strokeColor
const art = await pm.shapes.svg('<svg viewBox="0 0 400 400">…</svg>', { at: 0, duration: 4 }); await pm.shapes.draw(art.group); // any logo or icon as live layers: art.layers.<svg id>; also shapes.morph, .animate
const rig = await pm.layers.add("null", { name: "Rig" }); await pm.layers.set([dot, plate], { parent: rig }); // they turn, scale and move with it, around its position; after that their own position is measured from it
await pm.layers.agentGroup([plate], "Background", [{ layer: plate, path: "c.color", label: "Colour" }]); // what you create goes in one
await pm.layers.remove([id]); // leaves the gap
const fx = await pm.effects.add(id, "glow", { threshold: 40 }); await fx.set({ threshold: 30 }); await fx.animate("threshold", [{ time: 2, value: 100 }, { time: 4, value: 30 }]); // on blur, repeatEdgePixels: true keeps a full-frame layer's edges solid
await pm.masks.add(id, { shape: "ellipse", box: [0.2, 0.1, 0.8, 0.9] }); // shows part of a layer (an adjustment too); box is left, top, right, bottom of its picture, 0-1; or "rect"
await pm.layers.set(id, { threeD: true }); await pm.properties.set(id, "rotation.x", 35); // and rotation.y, position.z
await pm.scene3d.extrude(id, { finish: "gold" }); // text or a shape as solid 3D letters with bevel and lights: satin (its own colour), gold, roseGold, silver, steel, copper; then keyframe rotation.y
for (const e of await pm.effects.on(id)) await pm.effects.remove(e); // to change one already on: (await pm.effects.get(id, "glow"))[0].set({ threshold: 50 })
await pm.color.grade([clip], { look: "warm", strength: 0.6 }); // natural, cinematic, warm, cool, punchy, muted, blackAndWhite; or exact: { wheels: { temperature: 20, tint: 3, exposure: 0.2, contrast: 8, saturation: 110, liftMaster: 0.04, gammaMaster: 0.02, gainMaster: 1 } } (lift is the shadows)
await pm.transitions.set(clip, "out", "wipe", { duration: 1, with: next }); // the earlier clip of a cut, with the later one; also slide, zoom, and crossfade for full-frame clips (text and see-through layers: overlap them and key opacity)
await pm.timeline.cut([{ start: 2, end: 4, kind: "other", reason: "off topic" }], { exact: true }); // removes these ranges and closes the gaps; without exact, edges move onto quiet in speech
await pm.timeline.trim(clip, { end: 5 }, { ripple: true }); await pm.timeline.split(clip, 2); await pm.timeline.speed(clip, 2);
await pm.timeline.sequence([clip, next], { at: 0 }); // end to end in this order; pm.timeline.move(clip, { at: 3 })
await pm.compositions.set({ duration: 8, background: "#101820" });
const tall = await pm.compositions.variant({ name: "Vertical", width: 1080, height: 1920 }); await pm.compositions.with(tall, async (pm) => { await pm.layers.list(); }); await pm.compositions.open(tall); // a copy in another shape, work inside it, and show it
await pm.audio.set(clip, { gain: 0.5, fadeIn: 0.2, fadeOut: 1 });
await pm.workspace.applyPreset("davinci-resolve"); // the interface: also pm.keymap.setPreset(id), pm.chrome (toolbar, statusBar, home: get and set), pm.theme, pm.layout
// 3D: one pm.make3d call makes any model, effect or simulation, its camera and its lights; no reading first. It returns the size and any mistake's line.
await pm.make3d("Fox", `len = 0.3
b = solid(p => smin(length(p) - 1, length(p - [0, .9, .5]) - .55, .3))
fur(b, { len, color: #a5521f, tip: #f0c090, wind: .3 })`, { cam: [30, 12, 1], light: "studio", bg: "#101018" }); // cam: [around°, up°, 1 = fits it] or { from, to, fov }, or a list of { t, angle, from, to } to move; light: studio dark night noon sunset overcast dusk; also at, start, duration
await pm.make3d("Fox", [["len = 0.3", "len = 0.6"]]); // edits; pm.read3d(name) reads
// Maths of t (seconds), JS-like, no loops over time: write where things are at t. A person is ~1.8 high; +y up; radians.
// Values: numbers, [x,y,z] with + - * / and .x .xz, #hex, {fields}. for(i of 0..n), if, ?:, helpers (a)=>…
// Every shape made is drawn. name=5 or name=#f80 at the top is a slider (path code.name).
// Shapes: box(w,h,d,{r}) sphere(r) cyl(r,h,{top}) cone(r,h) torus(R,r) capsule(r,h) plane(w,d) (2000 wide = ground to the horizon) lathe([[r,y]…]) prism([[x,y]…],depth) layer("Name") = another 3D layer
//  text("HI",{size,depth,bevel,font,weight,spacing}) solid letters: size = capital height, centred, on y 0; i in looks = which letter
//  surf((u,v)=>[x,y,z],{n:[200,200]}) any sheet
//  solid(p=>distance,{n:96}) any blob, inside < 0. smin(a,b,k) melts; sdBox(p,[w,h,d],r) sdTorus sdCapsule(p,a,b,r)
//  lines((s,i)=>[x,y,z],{n,seg,r}) n strands, s 0..1 along; r may be (s,i)=>
//  copies(shape,i=>({at,rot,dir,size,color,glow}),{n}) thousands
//  volume(p=>density,{box:[lo,hi],color,glow}) (also p=>) smoke, cloud, fire, god rays
//  warp(shape,(p,n,uv,i)=>p) bends anything
//  sim(n,i=>({p,v}),(me,i,all,dt)=>({p,v}),{dt:1/60}) steps, then copies(ball,i=>s(i).p); all(j) reads others, sum(n,j=>…) adds over j
//  on(shape,i) → {p,n,uv} an even spot on it, inside lines/copies
//  sky(d=>color) paints and lights the world by direction; sky(skies({top,low,sun:[around°,up°],power,warm,cover:0..1,cloud,shade,stars,speed})) clouds, storms, sunsets, nights
// Options on any shape: at rot size hide; color rough metal glass ior coat sheen glow soft film wet hair opacity bump (0..1 relief, grain its size, flow:t*.2 drifts it: ripples, rock, leather, snow), each a value or (p,n,uv,i)=>value, sharp on any mesh; mat:"gold|chrome|steel|copper|glass|frosted|water|ice|rubber|plastic|lacquer|ceramic|wax|skin|velvet|pearl|matte". shade:s=>color draws the surface your way (cartoon, sketch, x-ray) from s.light 0..1 s.color s.tint s.n s.eye s.to (the light) s.p s.uv s.i. No look = the layer's own material. A flat metal face mirrors one spot of the sky, so bevel deep and film it at an angle.
// Maths: sin…, mix clamp smoothstep(a,b,x) noise(p) and fbm(p) -1..1, curl(p) cell(p) 0..1, rnd(i,k) 0..1, rnd3(i,k) rotX/Y/Z(p,a) length normalize dot cross hsv(h,s,v)
// Ready, all options optional: fur(shape,{n,len,color,tip,curl,droop,wind}) grass({n,w,d,len,wind}) pine({h,n,color}) tree({h,n,color}) = one tree, n twigs/leaves (500 to copy into a forest); sea({w,d,height,len,speed,foam}) swell(x,z,{same}) = its point, to float things; rain({n,w,h,d,wind}) splashes({w,d}) snow({n,w,h,d,size,wind}) fall around the origin to y 0; smoke({at,h,r,density,color,wind}) fire({at,h,r}) cloud({at,size,density}) bolt(a,b,{seed}) cloth({w,h,wind,color}) hangs from its left edge at x 0
await pm.properties.set(id, "m.color", "#0a84ff"); // 3D layers: m.roughness, m.metalness, position.x/y/z (scene units), scale.x/y/z (%), rotation.y, camera.fov, light.intensity
return await pm.exports.video(); // MP4; { path }
