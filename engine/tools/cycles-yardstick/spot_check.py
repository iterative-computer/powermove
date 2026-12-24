"""Independent Cycles checks for spotlight and many-light transport."""
import math
import tempfile
from pathlib import Path

import bpy
import numpy as np


def setup():
    if not bpy.app.background or bpy.data.filepath:
        raise RuntimeError("Run in background mode with factory startup and no project")
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    scene.cycles.device = "CPU"
    scene.cycles.samples = 256
    scene.cycles.use_denoising = False
    scene.cycles.use_adaptive_sampling = False
    scene.cycles.max_bounces = 2
    scene.cycles.sample_clamp_direct = scene.cycles.sample_clamp_indirect = 0
    scene.render.resolution_x = scene.render.resolution_y = 24
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "OPEN_EXR"
    scene.render.image_settings.color_depth = "32"
    scene.world = bpy.data.worlds.new("Black")
    if scene.world.node_tree is None:
        scene.world.use_nodes = True
    scene.world.node_tree.nodes.get("Background").inputs["Strength"].default_value = 0

    bpy.ops.mesh.primitive_plane_add(size=8)
    mat = bpy.data.materials.new("Diffuse receiver")
    if mat.node_tree is None:
        mat.use_nodes = True
    tree = mat.node_tree
    tree.nodes.clear()
    diffuse = tree.nodes.new("ShaderNodeBsdfDiffuse")
    diffuse.inputs["Color"].default_value = (0.7, 0.7, 0.7, 1)
    diffuse.inputs["Roughness"].default_value = 0
    tree.links.new(diffuse.outputs[0], tree.nodes.new("ShaderNodeOutputMaterial").inputs[0])
    bpy.context.object.data.materials.append(mat)

    bpy.ops.object.camera_add()
    scene.camera = bpy.context.object
    scene.camera.data.sensor_fit = "VERTICAL"
    scene.camera.data.sensor_height = 24
    scene.camera.data.clip_start = 0.001
    bpy.ops.object.light_add(type="SPOT", location=(0, 0, 3))
    lamp = bpy.context.object
    # Cycles uses a disk for Soft Falloff. Studio lights are spheres.
    lamp.data.use_soft_falloff = False
    if hasattr(lamp.data, "normalize"):
        lamp.data.normalize = True
    return scene, lamp


def check(scene, lamp, x, radius, outer, inner, radiance, expected):
    scene.camera.location.z = 0.5 if radius == 1.5 else 0.05
    scene.camera.data.lens = 45 if radius == 1.5 else 2400
    lamp.location.x = x
    lamp.data.shadow_soft_size = radius
    lamp.data.spot_size = math.radians(2 * outer)
    a, b = (math.cos(math.radians(angle)) for angle in (outer, inner))
    lamp.data.spot_blend = (b - a) / (1 - a)
    # Cycles normalizes emitted power by the sphere area times pi.
    lamp.data.energy = radiance * 4 * math.pi**2 * radius**2
    mean = render_linear(scene).mean()
    print(f"Cycles {bpy.app.version_string}  x={x}  radius={radius}  mean={mean:.7f}  expected={expected:.7f}")
    if not math.isclose(mean, expected, rel_tol=0.01, abs_tol=1e-5):
        raise RuntimeError("Mean linear radiance outside the analytical tolerance")


def render_linear(scene):
    with tempfile.TemporaryDirectory() as tmp:
        scene.render.filepath = str(Path(tmp) / "lighting.exr")
        bpy.ops.render.render(write_still=True)
        image = bpy.data.images.load(scene.render.filepath, check_existing=False)
        pixels = np.asarray(image.pixels[:]).reshape(image.size[1], image.size[0], 4)[:, :, :3]
        bpy.data.images.remove(image)
    return pixels


def check_light_tree(scene, lamp):
    # Same receiver, camera and 16 alternating directions as the Rust
    # light_tree_strata test. Only eight illuminate the upper face.
    lamp.hide_render = True
    scene.camera.location = (0, -3, 0.5)
    scene.camera.rotation_euler = (-scene.camera.location).to_track_quat("-Z", "Y").to_euler()
    scene.camera.data.lens = 70
    for i in range(16):
        sun = bpy.data.lights.new(f"Sun {i}", "SUN")
        sun.angle = 2 * 0.00465
        sun.energy = 1 / 8
        obj = bpy.data.objects.new(sun.name, sun)
        scene.collection.objects.link(obj)
        obj.rotation_euler.x = math.pi if i % 2 else 0

    pixels = render_linear(scene)[8:16, 8:16]
    expected = 0.7 / math.pi
    mean = pixels.mean()
    print(f"Cycles {bpy.app.version_string}  16 lights  mean={mean:.7f}  expected={expected:.7f}")
    if not math.isclose(mean, expected, rel_tol=0.01):
        raise RuntimeError("Light selection changed the diffuse receiver energy")


if __name__ == "__main__":
    scene, lamp = setup()
    # Integrals for the full beam, complete miss and clipped beam respectively.
    check(scene, lamp, 0, 1.5, 4, 3.8, 100, 0.324035)
    check(scene, lamp, 2.5, 1.5, 4, 3.8, 100, 0)
    check(scene, lamp, 2.5, 2.5, 35, 31, 1, 0.088704)
    check_light_tree(scene, lamp)
