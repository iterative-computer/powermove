"""TEST ONLY. Run by run.py inside headless Blender; never imported by Powermove."""
import json
import math
import pathlib
import sys
import time

import bpy
import numpy as np
from mathutils import Matrix, Vector

# The concrete replay script lives beside its render. Copy these pure helpers
# inline when run.py writes it, so replay never depends on a checkout path.
# BEGIN MAPPING HELPERS
# END MAPPING HELPERS


def vector(p):
    return Vector((p['x'], p['y'], p['z']))


def scalar(nodes, op, a=None, b=None):
    n = nodes.new('ShaderNodeMath')
    n.operation = op
    if a is not None:
        n.inputs[0].default_value = a
    if b is not None:
        n.inputs[1].default_value = b
    return n


def build(out, samples, denoise=False, seed=17, batch=1):
    data = json.loads((out / 'scene.json').read_text())
    meta = json.loads((out / 'manifest.json').read_text())
    scale = data['meters_per_unit']
    bpy.ops.object.select_all(action='SELECT')
    bpy.ops.object.delete(use_global=False)
    scene = bpy.context.scene
    scene.render.engine = 'CYCLES'
    prefs = bpy.context.preferences.addons['cycles'].preferences
    prefs.compute_device_type = 'METAL'
    prefs.get_devices()
    devices = [d for d in prefs.devices if d.type == 'METAL']
    if not devices:
        raise RuntimeError('Cycles Metal GPU unavailable; no silent CPU fallback')
    for device in prefs.devices:
        device.use = device.type == 'METAL'
    scene.cycles.device = 'GPU'
    scene.cycles.samples = samples
    scene.cycles.seed = seed
    scene.cycles.use_adaptive_sampling = False
    scene.cycles.use_denoising = denoise
    if denoise:
        scene.cycles.denoiser = 'OPENIMAGEDENOISE'
        scene.cycles.denoising_input_passes = 'RGB_ALBEDO_NORMAL'
    scene.cycles.max_bounces = 8
    scene.cycles.diffuse_bounces = 8
    scene.cycles.glossy_bounces = 8
    scene.cycles.transmission_bounces = 8
    scene.cycles.volume_bounces = 8
    scene.cycles.transparent_max_bounces = 8
    # Factory startup enables Filter Glossy=1. It changes indirect roughness,
    # especially caustics; an offline transport yardstick must be explicit.
    scene.cycles.blur_glossy = 0
    scene.cycles.caustics_reflective = True
    scene.cycles.caustics_refractive = True
    scene.cycles.sample_clamp_direct = 0
    scene.cycles.sample_clamp_indirect = 0
    scene.render.threads_mode = 'FIXED'
    scene.render.threads = 2
    scene.render.resolution_x, scene.render.resolution_y = meta['size']
    scene.render.resolution_percentage = 100
    # Match Studio's linear-HDR reconstruction footprint, including silhouettes.
    scene.cycles.pixel_filter_type = 'BLACKMAN_HARRIS'
    scene.render.filter_size = 1.5
    scene.render.film_transparent = data['shadow_catcher'] or not meta['map']['visible']
    scene.view_settings.view_transform = 'Standard'
    scene.view_settings.look = 'None'
    scene.view_settings.exposure = 0
    scene.view_settings.gamma = 1
    warnings = []
    if meta['scene'] == 'caustics':
        warnings.append('Caustics use ordinary unfiltered paths with mesh emitters; MNEE is not configured. Use the physical-floor Mitsuba check for focused energy/shape.')
    screen = bpy.data.images.load(str(out / 'screen.png'))
    colored_materials = {index for obj in data['objects'] if obj['mesh'].get('colors')
                         for index in [obj['material'], *obj['mesh'].get('triangle_materials', [])]}
    materials = []
    dispersive = []
    for i, m in enumerate(data['materials']):
        mat = bpy.data.materials.new(f'material-{i}')
        mat.use_nodes = True
        n = mat.node_tree.nodes.get('Principled BSDF')
        n.inputs['Base Color'].default_value = (*vector(m['base']), 1)
        for source, dest in [('metallic', 'Metallic'), ('roughness', 'Roughness'),
                             ('ior', 'IOR'), ('coat', 'Coat Weight'),
                             ('coat_roughness', 'Coat Roughness'),
                             ('transmission', 'Transmission Weight'), ('sheen', 'Sheen Weight')]:
            n.inputs[dest].default_value = m[source]
        n.inputs['Specular IOR Level'].default_value = m['specular'] * 0.5
        n.inputs['Coat IOR'].default_value = 1.5
        n.inputs['Sheen Roughness'].default_value = m['roughness']
        n.inputs['Sheen Tint'].default_value = (1, 1, 1, 1)
        # Studio stores GGX alpha_x=r²(1+k), alpha_y=r²(1-k).
        # Principled preserves their product instead. Convert the widths and
        # explicitly use the UV tangent (an unconnected input can be isotropic).
        k = abs(m['anisotropy'])
        if k:
            roughness, anisotropic = anisotropic_widths(m['roughness'],m['anisotropy'])
            n.inputs['Roughness'].default_value = roughness
            requested_anisotropic = 2*k / (0.9*(1+k))
            if requested_anisotropic > 1:
                warnings.append(f'material {i}: Principled anisotropy caps width ratio at 10; Studio requests {(1+k)/(1-k):.3f}')
            n.inputs['Anisotropic'].default_value = min(anisotropic, 1)
            tangent = mat.node_tree.nodes.new('ShaderNodeTangent')
            tangent.direction_type = 'UV_MAP'
            tangent.uv_map = 'UVMap'
            mat.node_tree.links.new(tangent.outputs['Tangent'], n.inputs['Tangent'])
        n.inputs['Anisotropic Rotation'].default_value = 0.25 if m['anisotropy'] < 0 else 0
        if m['film_nm']:
            if 'Thin Film Thickness' in n.inputs:
                n.inputs['Thin Film Thickness'].default_value = m['film_nm']
                n.inputs['Thin Film IOR'].default_value = 1.38
            if m['metallic'] == 1 and m['coat'] == 0 and m['anisotropy'] == 0:
                metal = mat.node_tree.nodes.new('ShaderNodeBsdfMetallic')
                metal.fresnel_type = 'PHYSICAL_CONDUCTOR'
                metal.distribution = 'GGX'
                optical = [conductor_ior(c) for c in vector(m['base'])]
                metal.inputs['IOR'].default_value = [q[0] for q in optical]
                metal.inputs['Extinction'].default_value = [q[1] for q in optical]
                metal.inputs['Roughness'].default_value = m['roughness']
                metal.inputs['Thin Film Thickness'].default_value = m['film_nm']
                metal.inputs['Thin Film IOR'].default_value = 1.38
                mat.node_tree.links.new(metal.outputs[0],mat.node_tree.nodes.get('Material Output').inputs['Surface'])
                warnings.append(f'material {i}: physical conductor uses Studio F0/F82-derived complex IOR; spectral integration/Fresnel approximations remain')
            else:
                warnings.append(f'material {i}: layered/anisotropic film remains a Principled approximation')
        if m['transmission'] > 0.999 and m['metallic'] == 0:
            # Principled applies sqrt(Base Color) at each glass interface.
            n.inputs['Base Color'].default_value = (*(c*c for c in vector(m['base'])), 1)
        if m['dispersion']:
            dispersive.append((n,m))
            warnings.append(f'material {i}: three full RGB-channel IOR renders reproduce Studio dispersion; not a spectral Abbe model')
        if m['droplets']:
            warnings.append(f'material {i}: procedural Studio droplet normals unsupported by Principled mapping')
        if m['subsurface']:
            n.inputs['Subsurface Weight'].default_value = 1
            n.inputs['Subsurface Scale'].default_value = m['subsurface'] * scale
            n.inputs['Subsurface Radius'].default_value = (1, 1, 1)
            warnings.append(f'material {i}: isotropic Studio random walk differs from Cycles subsurface')
        n.inputs['Emission Color'].default_value = (*vector(m['emission']), 1)
        n.inputs['Emission Strength'].default_value = 1
        if m['screen']:
            tex = mat.node_tree.nodes.new('ShaderNodeTexImage')
            tex.image = screen
            tex.interpolation = 'Linear'
            # A screen's picture ends at its edge: do not mix in the far one.
            tex.extension = 'EXTEND'
            mul = mat.node_tree.nodes.new('ShaderNodeVectorMath')
            mul.operation = 'MULTIPLY'
            mul.inputs[1].default_value = vector(m['emission'])
            mat.node_tree.links.new(tex.outputs['Color'], mul.inputs[0])
            mat.node_tree.links.new(mul.outputs['Vector'], n.inputs['Emission Color'])
        if i in colored_materials:
            tint = mat.node_tree.nodes.new('ShaderNodeVertexColor')
            tint.layer_name = 'StudioTint'
            color = mat.node_tree.nodes.new('ShaderNodeMixRGB')
            color.blend_type = 'MULTIPLY'
            color.inputs[0].default_value = 1
            color.inputs[1].default_value = (*vector(m['base']), 1)
            mat.node_tree.links.new(tint.outputs['Color'], color.inputs[2])
            mat.node_tree.links.new(color.outputs[0], n.inputs['Base Color'])
            if m.get('procedural') in (4, 5):
                # The same energy-conserving thin diffuse sheet as Studio:
                # 65% reflection and 35% transmission, with no glass interior.
                diffuse = mat.node_tree.nodes.new('ShaderNodeBsdfDiffuse')
                translucent = mat.node_tree.nodes.new('ShaderNodeBsdfTranslucent')
                mix = mat.node_tree.nodes.new('ShaderNodeMixShader')
                mix.inputs[0].default_value = .35
                for node in (diffuse, translucent):
                    mat.node_tree.links.new(color.outputs[0], node.inputs['Color'])
                mat.node_tree.links.new(diffuse.outputs[0], mix.inputs[1])
                mat.node_tree.links.new(translucent.outputs[0], mix.inputs[2])
                mat.node_tree.links.new(mix.outputs[0], mat.node_tree.nodes.get('Material Output').inputs['Surface'])
            if m.get('procedural'):
                warnings.append(f'material {i}: shared vertex tint and thin leaves; Studio procedural grain/bark/vein detail is not baked into the reference')
        if m.get('procedural') == 7:
            # Studio's strands use the same model (Chiang 2016).
            hair = mat.node_tree.nodes.new('ShaderNodeBsdfHairPrincipled')
            hair.model = 'CHIANG'
            hair.parametrization = 'COLOR'
            hair.inputs['Color'].default_value = (*vector(m['base']), 1)
            hair.inputs['Roughness'].default_value = m['roughness']
            hair.inputs['Radial Roughness'].default_value = m['roughness']
            hair.inputs['Coat'].default_value = 0
            hair.inputs['IOR'].default_value = m['ior']
            hair.inputs['Offset'].default_value = math.radians(2)
            hair.inputs['Random Roughness'].default_value = 0
            mat.node_tree.links.new(hair.outputs[0], mat.node_tree.nodes.get('Material Output').inputs['Surface'])
        materials.append(mat)

    meshes = []
    for i, obj in enumerate(data['objects']):
        m = obj['mesh']
        # The poles of a sphere hold faces of no size. Nothing can hit them, but
        # Blender gives them a normal of zero and lets it into those beside them.
        corners = np.array([vector(p) for p in m['positions']])[np.array(m['indices'])]
        size = np.linalg.norm(np.cross(corners[:, 1] - corners[:, 0], corners[:, 2] - corners[:, 0]), axis=1)
        m['indices'] = [face for face, area in zip(m['indices'], size) if area > 1e-9 * size.max()]
        mesh = bpy.data.meshes.new(f'mesh-{i}')
        mesh.from_pydata([vector(p) * scale for p in m['positions']], [], m['indices'])
        mesh.update()
        mesh.polygons.foreach_set('use_smooth', [True] * len(mesh.polygons))
        normals = [vector(p) for p in m['normals']]
        # Studio aligns the shading normal with geometric winding before its
        # two-sided face-forward step. Preserve that order for inward-wound
        # source meshes too (the product stylus is one such mesh).
        loop_normals = []
        for polygon in mesh.polygons:
            # It does so with the blend across the face. Turned one by one, normals
            # that lie in the face's own plane would point either way by rounding.
            corners = [normals[vertex] for vertex in polygon.vertices]
            side = -1 if sum(n.dot(polygon.normal) for n in corners) < 0 else 1
            loop_normals += [n * side for n in corners]
        mesh.normals_split_custom_set(loop_normals)
        uv = mesh.uv_layers.new(name='UVMap')
        # Studio's first texture row is UV v=0; Blender's images start at the bottom.
        uv.data.foreach_set('uv', [c for face in m['indices'] for idx in face
                                  for c in (m['uvs'][idx][0], 1 - m['uvs'][idx][1])])
        if m.get('colors'):
            tint = mesh.color_attributes.new(name='StudioTint', type='FLOAT_COLOR', domain='POINT')
            tint.data.foreach_set('color', [c for color in m['colors'] for c in (*vector(color), 1)])
        if m.get('triangle_materials'):
            for material in materials:
                mesh.materials.append(material)
            mesh.polygons.foreach_set('material_index', m['triangle_materials'])
        else:
            mesh.materials.append(materials[obj['material']])
        if data['materials'][obj['material']].get('procedural') == 7:
            # Cycles draws hair as curves: each ring of a strand's tube (its
            # second UV runs around, its first along) becomes one round point.
            uv = np.array(m['uvs']); pos = np.array([vector(p) for p in m['positions']]) * scale
            sides = int(np.argmax(uv[:, 1] >= .999)) + 1
            rings = pos.reshape(-1, sides, 3)[:, :-1]
            centre = rings.mean(1); radius = np.linalg.norm(rings - centre[:, None], axis=2).mean(1)
            starts = np.flatnonzero(uv[::sides, 0] <= 0); sizes = np.diff([*starts, len(centre)])
            mesh = bpy.data.hair_curves.new(f'hair-{i}')
            mesh.add_curves([int(q) for q in sizes])
            mesh.set_types(type='POLY')
            mesh.position_data.foreach_set('vector', centre.astype(np.float32).ravel())
            mesh.points.foreach_set('radius', radius.astype(np.float32))
            mesh.materials.append(materials[obj['material']])
            scene.render.hair_type = 'CYLINDER'
        meshes.append(mesh)

    instances = data.get('instances') or [dict(object=i) for i in range(len(meshes))]
    for i, inst in enumerate(instances):
        obj = bpy.data.objects.new(f'object-{i}', meshes[inst['object']])
        scene.collection.objects.link(obj)
        obj.location = vector(inst.get('position', dict(x=0, y=0, z=0))) * scale
        obj.rotation_euler = tuple(math.radians(v) for v in vector(inst.get('rotation', dict(x=0, y=0, z=0))))
        obj.scale = vector(inst.get('scale', dict(x=1, y=1, z=1)))

    world = bpy.data.worlds.new('Studio world')
    world.use_nodes = True
    scene.world = world
    nodes, links = world.node_tree.nodes, world.node_tree.links
    nodes.clear()
    output = nodes.new('ShaderNodeOutputWorld')
    background = nodes.new('ShaderNodeBackground')
    background.inputs['Strength'].default_value = meta['map']['intensity']
    texture = nodes.new('ShaderNodeTexEnvironment')
    texture.image = bpy.data.images.load(str(out / 'world.exr'))
    texture.interpolation = 'Linear'
    coords = nodes.new('ShaderNodeTexCoord')
    rotate = nodes.new('ShaderNodeVectorRotate')
    rotate.rotation_type = 'AXIS_ANGLE'
    rotate.inputs['Axis'].default_value = (0, 1, 0)
    rotate.inputs['Angle'].default_value = -math.radians(meta['map']['rotation'])
    links.new(coords.outputs['Generated'], rotate.inputs['Vector'])
    separate = nodes.new('ShaderNodeSeparateXYZ')
    combine = nodes.new('ShaderNodeCombineXYZ')
    negate = scalar(nodes, 'MULTIPLY', b=-1)
    links.new(rotate.outputs['Vector'], separate.inputs[0])
    links.new(separate.outputs['Z'], negate.inputs[0])
    links.new(negate.outputs[0], combine.inputs['X'])
    links.new(separate.outputs['X'], combine.inputs['Y'])
    links.new(separate.outputs['Y'], combine.inputs['Z'])
    links.new(combine.outputs[0], texture.inputs['Vector'])
    links.new(texture.outputs['Color'], background.inputs['Color'])
    links.new(background.outputs[0], output.inputs['Surface'])
    if not data['world'].get('hdri') and not data['world'].get('sky'):
        # The lamps cast no shadow, and Cycles aims rays at the world past them,
        # as if they were not there, but its bounces do stop at them. Studio only
        # finds a plain gradient by bouncing. Do the same, or the light behind
        # every softbox counts in part and a studio shot is several percent lighter.
        world.cycles.sampling_method = 'NONE'

    def emitter(label, mesh, radiance, rim=False, spot=None):
        mat = bpy.data.materials.new(label)
        mat.use_nodes = True
        nodes, links = mat.node_tree.nodes, mat.node_tree.links
        nodes.clear()
        output = nodes.new('ShaderNodeOutputMaterial')
        emit = nodes.new('ShaderNodeEmission')
        emit.inputs['Color'].default_value = (*radiance, 1)
        geometry = nodes.new('ShaderNodeNewGeometry')
        if rim:
            uv = nodes.new('ShaderNodeTexCoord')
            sep = nodes.new('ShaderNodeSeparateXYZ')
            links.new(uv.outputs['UV'], sep.inputs[0])
            axes = []
            for axis in ['X', 'Y']:
                remap = scalar(nodes, 'MULTIPLY_ADD', b=2)
                remap.inputs[2].default_value = -1
                links.new(sep.outputs[axis], remap.inputs[0])
                absolute = scalar(nodes, 'ABSOLUTE')
                links.new(remap.outputs[0], absolute.inputs[0])
                axes.append(absolute)
            maximum = scalar(nodes, 'MAXIMUM')
            for k, a in enumerate(axes):
                links.new(a.outputs[0], maximum.inputs[k])
            smooth = nodes.new('ShaderNodeMapRange')
            smooth.interpolation_type = 'SMOOTHSTEP'
            smooth.inputs['From Min'].default_value = 0.82
            smooth.inputs['From Max'].default_value = 1
            smooth.inputs['To Min'].default_value = 1
            smooth.inputs['To Max'].default_value = 0
            links.new(maximum.outputs[0], smooth.inputs[0])
            links.new(smooth.outputs[0], emit.inputs['Strength'])
        elif spot:
            dot = nodes.new('ShaderNodeVectorMath')
            dot.operation = 'DOT_PRODUCT'
            dot.inputs[1].default_value = -Vector(spot['v'][:3])
            # Cycles Incoming points back to the viewer; Studio stores the
            # opposite (the ray travelling toward the light).
            links.new(geometry.outputs['Incoming'], dot.inputs[0])
            smooth = nodes.new('ShaderNodeMapRange')
            smooth.interpolation_type = 'SMOOTHSTEP'
            smooth.inputs['From Min'].default_value = spot['v'][3]
            smooth.inputs['From Max'].default_value = spot['radiance'][3]
            links.new(dot.outputs['Value'], smooth.inputs[0])
            links.new(smooth.outputs[0], emit.inputs['Strength'])
        if rim:
            # Studio panels emit only toward u cross v.
            mix = nodes.new('ShaderNodeMixShader')
            black = nodes.new('ShaderNodeEmission')
            black.inputs['Color'].default_value = (0, 0, 0, 1)
            links.new(geometry.outputs['Backfacing'], mix.inputs[0])
            links.new(emit.outputs[0], mix.inputs[1])
            links.new(black.outputs[0], mix.inputs[2])
            links.new(mix.outputs[0], output.inputs['Surface'])
        else:
            links.new(emit.outputs[0], output.inputs['Surface'])
        mesh.materials.append(mat)
        obj = bpy.data.objects.new(label, mesh)
        scene.collection.objects.link(obj)
        # Cycles removes non-catcher meshes from its unoccluded lighting
        # pass. Keep mesh emitters in BOTH passes or the shadow ratio loses
        # the actual light source and the floor shadows disappear.
        obj.is_shadow_catcher = data['shadow_catcher']
        obj.visible_camera = False
        obj.visible_shadow = False  # Studio's visibility traversal excludes explicit lights.
        return obj

    for i, light in enumerate(data['lights']):
        c, u, v = (vector(light[k]) * scale for k in ['center', 'u', 'v'])
        mesh = bpy.data.meshes.new(f'softbox-{i}')
        mesh.from_pydata([c-u-v, c+u-v, c+u+v, c-u+v], [], [(0, 1, 2, 3)])
        mesh.uv_layers.new().data.foreach_set('uv', [0, 0, 1, 0, 1, 1, 0, 1])
        emitter(f'softbox-{i}', mesh, vector(light['radiance']), rim=True)

    lights = data['extra_lights'] + ([meta['sun']] if meta['sun'] else [])
    for i, light in enumerate(lights):
        kind = int(light['pos'][3])
        radiance = Vector(light['radiance'][:3])
        if kind == 3:
            sun = bpy.data.lights.new(f'sun-{i}', 'SUN')
            cosine = light['u'][0]
            sun.angle = 2 * math.acos(cosine)
            peak = max(radiance)
            sun.color = radiance / max(peak, 1e-12)
            sun.energy = peak * math.pi * (1 - cosine*cosine)
            obj = bpy.data.objects.new(f'sun-{i}', sun)
            scene.collection.objects.link(obj)
            obj.rotation_euler = (-Vector(light['pos'][:3])).to_track_quat('-Z', 'Y').to_euler()
        else:
            bpy.ops.mesh.primitive_uv_sphere_add(segments=24, ring_count=12, radius=light['u'][0]*scale)
            temp = bpy.context.object
            mesh = temp.data
            bpy.data.objects.remove(temp, do_unlink=True)
            obj = emitter(f'practical-{i}', mesh, radiance, spot=light if kind == 2 else None)
            obj.location = Vector(light['pos'][:3]) * scale
            if light['u'][1] or light['u'][2] != 2:
                warnings.append(f'light {i}: nonphysical range/decay unsupported')

    def fog_material(label, density, color, g, height=None):
        mat = bpy.data.materials.new(label)
        mat.use_nodes = True
        nodes, links = mat.node_tree.nodes, mat.node_tree.links
        nodes.clear()
        output = nodes.new('ShaderNodeOutputMaterial')
        scatter = nodes.new('ShaderNodeVolumeScatter')
        scatter.inputs['Color'].default_value = (*vector(color), 1)
        scatter.inputs['Density'].default_value = density / scale
        scatter.inputs['Anisotropy'].default_value = g
        absorb = nodes.new('ShaderNodeVolumeAbsorption')
        # Volume Absorption uses (1-color)*density, complementing scatter's color*density.
        absorb.inputs['Color'].default_value = (*vector(color), 1)
        absorb.inputs['Density'].default_value = density / scale
        if height and height['height_falloff']:
            geom = nodes.new('ShaderNodeNewGeometry')
            sep = nodes.new('ShaderNodeSeparateXYZ')
            links.new(geom.outputs['Position'], sep.inputs[0])
            sub = scalar(nodes, 'SUBTRACT', b=height['base_height']*scale)
            links.new(sep.outputs['Y'], sub.inputs[0])
            maximum = scalar(nodes, 'MAXIMUM', b=0)
            links.new(sub.outputs[0], maximum.inputs[0])
            mul = scalar(nodes, 'MULTIPLY', b=-height['height_falloff']/scale)
            links.new(maximum.outputs[0], mul.inputs[0])
            exp = scalar(nodes, 'EXPONENT')
            links.new(mul.outputs[0], exp.inputs[0])
            dens = scalar(nodes, 'MULTIPLY', b=density/scale)
            links.new(exp.outputs[0], dens.inputs[0])
            links.new(dens.outputs[0], scatter.inputs['Density'])
            links.new(dens.outputs[0], absorb.inputs['Density'])
        add = nodes.new('ShaderNodeAddShader')
        links.new(scatter.outputs[0], add.inputs[0])
        links.new(absorb.outputs[0], add.inputs[1])
        links.new(add.outputs[0], output.inputs['Volume'])
        return mat

    atmosphere = None
    fog = data['world']['atmosphere']
    if fog['density']:
        bpy.ops.mesh.primitive_uv_sphere_add(segments=48, ring_count=24, radius=fog['distance']*scale,
                                           location=vector(data['camera']['position'])*scale)
        obj = bpy.context.object
        atmosphere = obj
        obj.name = 'finite camera-centered atmosphere'
        obj.data.materials.append(fog_material('atmosphere', fog['density'], fog['color'], fog['anisotropy'], fog))
        warnings.append('Global fog: shared camera-centered sphere; Cycles tessellation approximates the analytic boundary')
    for i, volume in enumerate(data['world']['volumes']):
        if volume['shape'] == 'box':
            bpy.ops.mesh.primitive_cube_add(size=2, location=vector(volume['center'])*scale)
            obj = bpy.context.object
            obj.scale = vector(volume['size']) * scale
        else:
            bpy.ops.mesh.primitive_uv_sphere_add(segments=48, ring_count=24,
                                               radius=volume['size']['x']*scale,
                                               location=vector(volume['center'])*scale)
            obj = bpy.context.object
        obj.data.materials.append(fog_material(f'volume-{i}', volume['density'], volume['color'], volume['anisotropy']))

    if data['shadow_catcher']:
        # Studio's floor has no end. A small one lifts the horizon in glass.
        bpy.ops.mesh.primitive_plane_add(size=60000*scale)
        floor = bpy.context.object
        floor.name = 'display shadow catcher'
        floor.rotation_euler.x = -math.pi/2
        floor.is_shadow_catcher = True
        mat = bpy.data.materials.new('secondary diffuse floor')
        mat.use_nodes = True
        nodes = mat.node_tree.nodes
        nodes.clear()
        diffuse = nodes.new('ShaderNodeBsdfDiffuse')
        diffuse.inputs['Color'].default_value = (0.82, 0.82, 0.82, 1)
        output = nodes.new('ShaderNodeOutputMaterial')
        mat.node_tree.links.new(diffuse.outputs[0], output.inputs['Surface'])
        floor.data.materials.append(mat)
        warnings.append('Display-only catcher: physical metrics exclude the void; display shadow ratios use Cycles catcher alpha')

    camera = bpy.data.cameras.new('camera')
    obj = bpy.data.objects.new('camera', camera)
    scene.collection.objects.link(obj)
    root = out
    if batch > 1:
        scene.render.use_persistent_data = True
    for index in range(batch):
        if batch > 1:
            out = root.parent / f'{index:03}'
        if index:
            # Batch mode is only used with the camera-only yardstick sweep.
            # Reuse requires exactly the same world, materials and geometry.
            next_meta = json.loads((out / 'manifest.json').read_text())
            for key in ('size','map','sun','scene','variant'):
                if next_meta[key] != meta[key]:
                    raise ValueError(f'inconsistent camera sweep: {key}')
            current = json.loads((out / 'scene.json').read_text())
            if current.keys() != data.keys() or any(current[k] != data[k] for k in data if k != 'camera'):
                raise ValueError('only the camera may change during a sweep')
            c = current['camera']
            del current
        else:
            c = data['camera']
        if atmosphere is not None:
            atmosphere.location = vector(c['position']) * scale
        obj.location = vector(c['position']) * scale
        forward = (vector(c['target']) - vector(c['position'])).normalized()
        right = forward.cross(Vector((0, 1, 0)))
        right = right.normalized() if right.length > 1e-6 else Vector((1, 0, 0))
        up = right.cross(forward)
        obj.rotation_euler = Matrix((right, up, -forward)).transposed().to_euler()
        camera.sensor_fit = 'VERTICAL'
        camera.sensor_height = 24
        camera.lens = 12 / math.tan(math.radians(c['fov'])/2)
        camera.clip_start = 0.00001
        camera.clip_end = 100000
        camera.dof.use_dof = c['f_stop'] > 0
        if camera.dof.use_dof:
            camera.dof.aperture_fstop = c['f_stop']
            focus = vector(c['focus'] or c['target']) - vector(c['position'])
            camera.dof.focus_distance = focus.dot(forward) * scale
        scene.camera = obj
        scene.render.image_settings.file_format = 'OPEN_EXR'
        scene.render.image_settings.color_mode = 'RGBA'
        scene.render.image_settings.color_depth = '32'
        scene.render.filepath = str(out / 'cycles.exr')
        start = time.perf_counter()
        if dispersive:
            # Wavelength channels do not exchange energy in this RGB contract.
            # Render each at its own IOR, then retain that channel. Adding three
            # colored BSDF closures would inject unnecessary channel-selection noise.
            rgba = np.zeros((meta['size'][1],meta['size'][0],4),dtype=np.float32)
            scene.render.use_persistent_data = True
            for band in range(3):
                for node,material in dispersive:
                    node.inputs['IOR'].default_value = material['ior'] + material['dispersion']*.04*(band-1)
                path = out / f'cycles-band-{band}.exr'
                scene.render.filepath = str(path)
                bpy.ops.render.render(write_still=True)
                image = bpy.data.images.load(str(path),check_existing=False)
                part = np.asarray(image.pixels[:],dtype=np.float32).reshape(meta['size'][1],meta['size'][0],4)[::-1]
                rgba[...,band] = part[...,band]
                rgba[...,3] += part[...,3]/3
                bpy.data.images.remove(image)
            image = bpy.data.images.new('Combined RGB reference',width=meta['size'][0],height=meta['size'][1],alpha=True,float_buffer=True)
            image.pixels.foreach_set(rgba[::-1].ravel())
            image.filepath_raw = str(out / 'cycles.exr')
            image.file_format = 'OPEN_EXR'
            image.save()
        else:
            bpy.ops.render.render(write_still=True)
            image = bpy.data.images.load(str(out / 'cycles.exr'), check_existing=False)
            rgba = np.asarray(image.pixels[:], dtype=np.float32).reshape(meta['size'][1], meta['size'][0], 4)[::-1]
        np.save(out / 'cycles.npy', rgba)
        result = dict(seed=seed, denoised=denoise, blender=bpy.app.version_string, device=[d.name for d in devices], samples=samples, channel_renders=3 if dispersive else 1,
                      seconds=time.perf_counter()-start, warnings=warnings,
                      filter_glossy=scene.cycles.blur_glossy,
                      reflective_caustics=scene.cycles.caustics_reflective,
                      refractive_caustics=scene.cycles.caustics_refractive,
                      mnee_configured=False,
                      sky_reference='Studio-baked map; tests transport, not independent sky accuracy')
        (out / 'cycles-meta.json').write_text(json.dumps(result, indent=2))
        print('YARDSTICK_RENDER', json.dumps(result))
        bpy.data.images.remove(image)


if __name__ == '__main__':
    args = sys.argv[sys.argv.index('--')+1:]
    build(pathlib.Path(args[0]), int(args[1]), '--denoise' in args,
          int(args[args.index('--seed')+1]) if '--seed' in args else 17,
          int(args[args.index('--batch')+1]) if '--batch' in args else 1)
