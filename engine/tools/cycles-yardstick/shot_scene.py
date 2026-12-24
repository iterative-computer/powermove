"""TEST ONLY. Rebuild a frame dumped by pm-studio3d-engine's `yardstick` feature
in headless Blender and render it with Cycles:

  Blender -b --factory-startup --python shot_scene.py -- <dump> --samples 1024 --denoise

The dump holds exactly what Studio traced. Geometry, texels, lamps and the
camera are copied without resampling, in Studio's own units and Y-up frame.
"""
import json
import math
import pathlib
import sys
import time

import bpy
import numpy as np
from mathutils import Matrix, Vector

IDENTITY = ([1, 0, 0], [0, 1, 0])
SLOTS = dict(base=0, emission=1, rough=2, metal=3, normal=4, ao=5, coat=6, coat_rough=7, coat_normal=8,
             transmission=9, thickness=10, specular=11, specular_color=12, sheen_color=13, sheen_rough=14,
             film=15, film_thickness=16, anisotropy=17)


class Nodes:
    def __init__(self, tree):
        self.tree = tree
        self.new = tree.nodes.new
        self.link = tree.links.new

    def feed(self, socket, value):
        if hasattr(value, 'is_output'):
            self.link(value, socket)
        elif hasattr(value, '__len__') and len(value) == 3 and len(getattr(socket, 'default_value', value)) == 4:
            socket.default_value = (*value, 1)
        else:
            socket.default_value = value

    def math(self, op, *args):
        node = self.new('ShaderNodeMath')
        node.operation = op
        for socket, value in zip(node.inputs, args):
            self.feed(socket, value)
        return node.outputs[0]

    def vector(self, op, *args):
        node = self.new('ShaderNodeVectorMath')
        node.operation = op
        for socket, value in zip(node.inputs, args):
            self.feed(socket, value)
        return node.outputs['Value' if op == 'DOT_PRODUCT' else 'Vector']

    def split(self, vector):
        node = self.new('ShaderNodeSeparateXYZ')
        self.feed(node.inputs[0], vector)
        return node.outputs

    def mix(self, factor, a, b):
        node = self.new('ShaderNodeMixShader')
        self.feed(node.inputs[0], factor)
        self.link(a, node.inputs[1])
        self.link(b, node.inputs[2])
        return node.outputs[0]


class Shot:
    def __init__(self, root):
        self.root = root
        self.data = json.loads((root/'shot.json').read_text())
        self.notes = []
        self.images = {}

    def note(self, text):
        if text not in self.notes:
            self.notes.append(text)

    def image(self, layer, color):
        key = (layer, color)
        if key not in self.images:
            maps = self.data['maps']
            w, h = maps['width'], maps['height']
            path = self.root/f'map-{layer}.png'
            if not path.exists():
                # A byte buffer keeps the texels exact. Row zero is v = 0 on both sides.
                rgba = np.fromfile(self.root/f'map-{layer}.rgba', np.uint8).astype(np.float32)/255
                image = bpy.data.images.new(path.stem, w, h, alpha=True)
                image.alpha_mode = 'CHANNEL_PACKED'
                image.colorspace_settings.name = 'Non-Color'
                image.pixels.foreach_set(rgba)
                image.filepath_raw = str(path)
                image.file_format = 'PNG'
                image.save()
                bpy.data.images.remove(image)
            image = bpy.data.images.load(str(path), check_existing=False)
            image.alpha_mode = 'CHANNEL_PACKED'
            image.colorspace_settings.name = 'sRGB' if color else 'Non-Color'
            self.images[key] = image
        return self.images[key]

    def texture(self, n, layer, color, uv_set=0, wrap=(0, 0), u=IDENTITY[0], v=IDENTITY[1], flip=False):
        uv = n.new('ShaderNodeUVMap')
        uv.uv_map = 'UV2' if uv_set > .5 else 'UV'
        at = uv.outputs[0]
        if flip:
            u, v = [1, 0, 0], [0, -1, 1]
        if [*u[:3], *v[:3]] != [1, 0, 0, 0, 1, 0]:
            homogeneous = n.vector('ADD', at, (0, 0, 1))
            joined = n.new('ShaderNodeCombineXYZ')
            n.link(n.vector('DOT_PRODUCT', homogeneous, u[:3]), joined.inputs[0])
            n.link(n.vector('DOT_PRODUCT', homogeneous, v[:3]), joined.inputs[1])
            at = joined.outputs[0]
        node = n.new('ShaderNodeTexImage')
        node.image = self.image(int(layer), color)
        node.interpolation = 'Linear'
        node.extension = {0: 'REPEAT', 1: 'EXTEND', 2: 'MIRROR'}[int(wrap[0])]
        if wrap[0] != wrap[1]:
            self.note('mixed wrap modes use the U mode')
        n.link(at, node.inputs[0])
        return node

    def material(self, index, m, force_tint=False):
        mat = bpy.data.materials.new(f'material-{index}')
        mat.use_nodes = True
        n = Nodes(mat.node_tree)
        mat.node_tree.nodes.clear()
        out = n.new('ShaderNodeOutputMaterial')
        flags = int(m['policy'][1]) | (16 if force_tint else 0)
        imported = m['imported'][5][3] > .5
        has = lambda name: imported and m['physical_maps'][SLOTS[name]]['info'][0] >= 0

        def tap(name, color=False):
            slot = SLOTS[name]
            if imported:
                t = m['physical_maps'][slot]
                if t['info'][0] < 0:
                    return None
                return self.texture(n, t['info'][0], color, t['info'][1], t['info'][2:4], t['u'], t['v'])
            orm = m['maps'][2] if m['maps2'][0] < 0 and m['maps2'][1] < 0 else -1
            layer = dict(base=m['maps'][0], emission=m['maps'][1], normal=m['maps'][3],
                         rough=m['maps2'][0] if m['maps2'][0] >= 0 else orm,
                         metal=m['maps2'][1] if m['maps2'][1] >= 0 else orm).get(name, -1)
            return None if layer < 0 else self.texture(n, layer, color, flip=bool(flags & 128))

        def scaled(value, name, channel):
            t = tap(name)
            if t is None or value == 0:
                return value
            source = t.outputs['Alpha'] if channel == 'a' else n.split(t.outputs['Color'])['rgb'.index(channel)]
            return n.math('MULTIPLY', source, value)

        def tinted(value, name):
            t = tap(name, True)
            return (value, None) if t is None else (n.vector('MULTIPLY', t.outputs['Color'], value), t.outputs['Alpha'])

        base, alpha_map = tinted(m['base'][:3], 'base')
        emission, _ = tinted(m['emit'][:3], 'emission') if any(m['emit'][:3]) else (None, None)
        alpha = m['extra'][2]
        if alpha_map is not None and self.uses_alpha(m, imported):
            alpha = n.math('MULTIPLY', alpha_map, alpha)
        if flags & 16:
            tint = n.new('ShaderNodeVertexColor')
            tint.layer_name = 'Tint'
            base = n.vector('MULTIPLY', tint.outputs[0], base)
            alpha = n.math('MULTIPLY', tint.outputs[1], alpha)
            if flags & 8 and emission is not None:
                emission = n.vector('MULTIPLY', tint.outputs[0], emission)
        if flags & 8:
            emit = n.new('ShaderNodeEmission')
            n.feed(emit.inputs[0], emission if emission is not None else (0, 0, 0))
            surface = emit.outputs[0]
        else:
            if m['policy'][3] == 7:
                hair = n.new('ShaderNodeBsdfHairPrincipled')
                hair.model = 'CHIANG'
                hair.parametrization = 'COLOR'
                n.feed(hair.inputs['Color'], base)
                n.feed(hair.inputs['Roughness'], m['spec'][0])
                n.feed(hair.inputs['Radial Roughness'], m['spec'][2] if m['spec'][1] > 0 else m['spec'][0])
                if 'Coat' in hair.inputs:
                    n.feed(hair.inputs['Coat'], 0.0)
                n.feed(hair.inputs['IOR'], m['extra'][0])
                if 'Offset' in hair.inputs:
                    n.feed(hair.inputs['Offset'], math.radians(2.0))
                surface = hair.outputs[0]
            else:
                p = n.new('ShaderNodeBsdfPrincipled')
                put = lambda name, value: n.feed(p.inputs[name], value)
                put('Base Color', base)
                put('Metallic', scaled(m['base'][3], 'metal', 'b'))
                rough = scaled(m['spec'][0], 'rough', 'g')
                aniso_k = abs(m['extra'][3])
                if aniso_k > 0 and not has('rough'):
                    aniso_r = m['spec'][0] * ((1 - aniso_k * aniso_k) ** 0.25)
                    aniso_w = min(2 * aniso_k / (0.9 * (1 + aniso_k)), 1.0)
                    put('Roughness', aniso_r)
                    put('Anisotropic', aniso_w)
                    tangent = n.new('ShaderNodeTangent')
                    tangent.direction_type = 'UV_MAP'
                    tangent.uv_map = 'UV'
                    n.link(tangent.outputs['Tangent'], p.inputs['Tangent'])
                    rot = (0.25 if m['extra'][3] < 0 else 0.0) + (m['imported'][3][1] / (2 * math.pi) if imported else 0.0)
                    put('Anisotropic Rotation', rot % 1.0)
                else:
                    put('Roughness', rough)
                put('IOR', m['extra'][0])
                put('Specular IOR Level', n.math('MULTIPLY', scaled(m['extra'][1], 'specular', 'a'), .5)
                    if has('specular') else m['extra'][1]*.5)
                if imported:
                    put('Specular Tint', tinted(m['imported'][0][:3], 'specular_color')[0])
                put('Coat Weight', scaled(m['spec'][1], 'coat', 'r'))
                put('Coat Roughness', scaled(m['spec'][2], 'coat_rough', 'g'))
                put('Coat IOR', 1.5)
                transmission = scaled(m['spec'][3], 'transmission', 'r')
                put('Transmission Weight', transmission)
                if m['spec'][3] > 0:
                    if imported and m['imported'][3][0] <= 0:
                        self.note(f'material {index}: thin-walled transmission is refracted as a solid')
                    # Principled tints each interface by sqrt(Base Color); Studio by the whole color.
                    if m['spec'][3] > .999 and m['base'][3] == 0:
                        put('Base Color', n.vector('MULTIPLY', base, base) if hasattr(base, 'is_output') else [c*c for c in base])
                if imported:
                    sheen_tint = tinted(m['imported'][1][:3], 'sheen_color')[0]
                    sheen_rough = scaled(m['imported'][0][3], 'sheen_rough', 'a') if has('sheen_rough') else m['imported'][0][3]
                    put('Sheen Weight', m['layers'][0])
                    put('Sheen Roughness', sheen_rough)
                    put('Sheen Tint', sheen_tint)
                else:
                    put('Sheen Weight', m['layers'][0])
                    put('Sheen Roughness', m['spec'][0])
                    put('Sheen Tint', (1, 1, 1))
                film_nm = m['layers'][1]
                film_ior = m['imported'][3][2] if imported and m['imported'][3][2] > 0 else 1.38
                if film_nm > 0 and 'Thin Film Thickness' in p.inputs:
                    put('Thin Film Thickness', film_nm)
                    put('Thin Film IOR', film_ior)
                if m['emit'][3] > 0:
                    put('Subsurface Weight', 1.0)
                    put('Subsurface Scale', m['emit'][3])
                    put('Subsurface Radius', (1, 1, 1))
                if m['layers'][2] or m['layers'][3] or (m['policy'][3] and m['policy'][3] != 7):
                    self.note(f'material {index}: dispersion, droplets or procedural detail is not mapped')
                if emission is not None:
                    put('Emission Color', emission)
                    put('Emission Strength', 1)
                    mat.cycles.emission_sampling = 'AUTO'
                bump = tap('normal')
                if bump is not None:
                    sx, sy = m['maps2'][3], m['imported'][5][0] if imported else m['maps2'][3]
                    color = bump.outputs['Color']
                    if (sx, sy) != (1, 1):
                        scale = n.vector('MULTIPLY', color, (sx, sy, 1))
                        color = n.vector('ADD', scale, (.5-.5*sx, .5-.5*sy, 0))
                    node = n.new('ShaderNodeNormalMap')
                    node.uv_map = 'UV2' if imported and m['physical_maps'][4]['info'][1] > .5 else 'UV'
                    n.link(color, node.inputs['Color'])
                    put('Normal', node.outputs[0])
                    if m['spec'][1] > 0 and not has('coat_normal'):
                        geometry = n.new('ShaderNodeNewGeometry')
                        put('Coat Normal', geometry.outputs['Normal'])
                coat_bump = tap('coat_normal') if m['spec'][1] > 0 else None
                if coat_bump is not None:
                    cnode = n.new('ShaderNodeNormalMap')
                    cnode.uv_map = 'UV2' if m['physical_maps'][8]['info'][1] > .5 else 'UV'
                    n.link(coat_bump.outputs['Color'], cnode.inputs['Color'])
                    put('Coat Normal', cnode.outputs[0])
                surface = p.outputs[0]
            ambient = self.data['view']['ambient']
            ambient = [ambient[k] for k in 'xyz'] if isinstance(ambient, dict) else ambient
            if any(ambient):
                fill = n.new('ShaderNodeEmission')
                share = (1-m['base'][3])*(1-m['spec'][3])*m['policy'][0]
                n.feed(fill.inputs[0], n.vector('MULTIPLY', base, [a*share for a in ambient]))
                add = n.new('ShaderNodeAddShader')
                n.link(surface, add.inputs[0])
                n.link(fill.outputs[0], add.inputs[1])
                surface = add.outputs[0]
                mat.cycles.emission_sampling = 'NONE' if emission is None else 'AUTO'
        # Coverage, culled back faces and ray-visibility flags all pass light straight on.
        path = None
        open_ = None
        if hasattr(alpha, 'is_output') or alpha < .999:
            if m['policy'][2] > 0:
                keep = n.math('SUBTRACT', 1, n.math('LESS_THAN', alpha, m['policy'][2]))
                alpha = n.math('MULTIPLY', alpha, keep)
            open_ = n.math('SUBTRACT', 1, alpha)
        through = []
        if not flags & 4:
            geometry = n.new('ShaderNodeNewGeometry')
            path = n.new('ShaderNodeLightPath')
            through.append(n.math('MULTIPLY', geometry.outputs['Backfacing'],
                                  n.math('SUBTRACT', 1, path.outputs['Is Shadow Ray'])))
        if not flags & 1:
            path = path or n.new('ShaderNodeLightPath')
            through.append(path.outputs['Is Shadow Ray'])
        if flags & 32:
            path = path or n.new('ShaderNodeLightPath')
            through.append(n.math('SUBTRACT', 1, path.outputs['Is Camera Ray']))
        for value in through:
            open_ = value if open_ is None else n.math('MAXIMUM', open_, value)
        if open_ is not None:
            surface = n.mix(open_, surface, n.new('ShaderNodeBsdfTransparent').outputs[0])
        if not flags & 2:
            self.note(f'material {index}: does not receive shadows in Studio')
        n.link(surface, out.inputs['Surface'])
        return mat

    def uses_alpha(self, m, imported):
        layer = int(m['physical_maps'][0]['info'][0] if imported else m['maps'][0])
        if not hasattr(self, '_alpha'):
            self._alpha = {}
        if layer not in self._alpha:
            rgba_path = self.root/f'map-{layer}.rgba'
            if rgba_path.exists():
                texels = np.fromfile(rgba_path, np.uint8)[3::4]
                self._alpha[layer] = bool((texels < 255).any())
            else:
                img = bpy.data.images.load(str(self.root/f'map-{layer}.png'), check_existing=True)
                px = np.empty(len(img.pixels), np.float32)
                img.pixels.foreach_get(px)
                self._alpha[layer] = bool((px[3::4] < 0.999).any())
        return self._alpha[layer]

    def mesh(self, index, info):
        raw = np.fromfile(self.root/f'mesh-{index}.bin', np.uint8)
        at = 0

        def take(count, width, kind=np.float32):
            nonlocal at
            size = count*width*4
            part = raw[at:at+size].view(kind).reshape(count, width)
            at += size
            return part
        v, f = info['vertices'], info['triangles']
        positions, normals, uv, uv2, tint = (take(v, w) for w in (3, 3, 2, 2, 4))
        faces = take(f, 3, np.uint32).astype(np.int32)
        materials = take(f, 1, np.uint32).ravel().astype(np.int32) if info['face_materials'] else None
        mesh = bpy.data.meshes.new(f'mesh-{index}')
        mesh.vertices.add(v)
        mesh.vertices.foreach_set('co', positions.ravel())
        mesh.loops.add(3*f)
        mesh.loops.foreach_set('vertex_index', faces.ravel())
        mesh.polygons.add(f)
        mesh.polygons.foreach_set('loop_start', np.arange(0, 3*f, 3, dtype=np.int32))
        corners = faces.ravel()
        for name, values in (('UV', uv), ('UV2', uv2)):
            mesh.uv_layers.new(name=name).data.foreach_set('uv', values[corners].ravel())
        mesh.color_attributes.new('Tint', 'FLOAT_COLOR', 'POINT').data.foreach_set('color', tint.ravel())
        mesh.update(calc_edges=True)
        if not info['flat']:
            p = positions[faces]
            face = np.cross(p[:, 1]-p[:, 0], p[:, 2]-p[:, 0])
            length = np.linalg.norm(face, axis=1, keepdims=True)
            face = face/np.maximum(length, 1e-30)
            corner = normals[faces].astype(np.float32).copy()
            missing = np.linalg.norm(corner, axis=2) < .5
            corner[missing] = np.repeat(face[:, None], 3, 1)[missing]
            # Studio turns a normal that disagrees with the winding to the winding's side.
            flipped = np.einsum('fcx,fx->fc', corner, face) < 0
            corner[flipped] *= -1
            # Keep flat polygons (where all 3 corner normals already match the face
            # normal) unsmoothed so Blender 5.2's INT16_2D split-normal encoder
            # cannot corrupt skinny fan hubs into tilted normals.
            corner_unit = corner / np.maximum(np.linalg.norm(corner, axis=2, keepdims=True), 1e-30)
            flat_poly = (np.einsum('fcx,fx->fc', corner_unit, face) > 0.9999).all(axis=1)
            mesh.polygons.foreach_set('use_smooth', (~flat_poly).tolist())
            if not missing.any() and not flipped.any() and not flat_poly.any():
                v_unit = normals.astype(np.float32) / np.maximum(np.linalg.norm(normals, axis=1, keepdims=True), 1e-30)
                mesh.normals_split_custom_set_from_vertices(v_unit)
            else:
                mesh.normals_split_custom_set(corner_unit.reshape(-1, 3))
        return mesh, materials

    def lamp(self, index, light):
        pos, u, v, radiance = (light[k] for k in ('pos', 'u', 'v', 'radiance'))
        kind = int(pos[3])
        if kind == 3:
            sun = bpy.data.lights.new(f'sun-{index}', 'SUN')
            peak = max(radiance[:3])
            sun.angle = 2*math.acos(u[0])
            sun.color = [c/max(peak, 1e-12) for c in radiance[:3]]
            sun.energy = peak*math.pi*(1-u[0]*u[0])
            obj = bpy.data.objects.new(f'sun-{index}', sun)
            bpy.context.scene.collection.objects.link(obj)
            obj.rotation_euler = (-Vector(pos[:3])).to_track_quat('-Z', 'Y').to_euler()
            return obj
        if u[3] < 0:
            self.note(f'light {index}: casts no shadows in Studio')
        mat = bpy.data.materials.new(f'lamp-{index}')
        mat.use_nodes = True
        mat.node_tree.nodes.clear()
        n = Nodes(mat.node_tree)
        out = n.new('ShaderNodeOutputMaterial')
        emit = n.new('ShaderNodeEmission')
        n.feed(emit.inputs[0], radiance[:3])
        geometry = n.new('ShaderNodeNewGeometry')
        mesh = bpy.data.meshes.new(f'lamp-{index}')
        if kind == 0:
            c, a, b = Vector(pos[:3]), Vector(u[:3]), Vector(v[:3])
            mesh.from_pydata([c-a-b, c+a-b, c+a+b, c-a+b], [], [(0, 1, 2, 3)])
            mesh.uv_layers.new(name='UV').data.foreach_set('uv', [0, 0, 1, 0, 1, 1, 0, 1])
            uv = n.new('ShaderNodeUVMap')
            uv.uv_map = 'UV'
            x, y = n.split(uv.outputs[0])[0], n.split(uv.outputs[0])[1]
            edge = n.math('MAXIMUM', *(n.math('ABSOLUTE', n.math('MULTIPLY_ADD', q, 2, -1)) for q in (x, y)))
            fall = n.new('ShaderNodeMapRange')
            fall.interpolation_type = 'SMOOTHSTEP'
            for name, value in (('From Min', .82), ('From Max', 1), ('To Min', 1), ('To Max', 0)):
                fall.inputs[name].default_value = value
            n.link(edge, fall.inputs[0])
            n.link(n.math('MULTIPLY', fall.outputs[0], n.math('SUBTRACT', 1, geometry.outputs['Backfacing'])), emit.inputs[1])
            mat.cycles.emission_sampling = 'FRONT'
        else:
            import bmesh
            ball = bmesh.new()
            r = max(float(u[0]), 1e-6)
            bmesh.ops.create_uvsphere(ball, u_segments=64, v_segments=32, radius=r)
            poly_area = sum(f.calc_area() for f in ball.faces)
            target_area = 4.0 * math.pi * r * r
            if poly_area > 0:
                s = math.sqrt(target_area / poly_area)
                bmesh.ops.scale(ball, vec=(s, s, s), verts=ball.verts)
            bmesh.ops.translate(ball, vec=pos[:3], verts=ball.verts)
            ball.to_mesh(mesh)
            ball.free()
            mesh.polygons.foreach_set('use_smooth', [True] * len(mesh.polygons))
            if u[1] > 0 or u[2] != 2:
                self.note(f'light {index}: range or decay is not mapped')
            front = n.math('SUBTRACT', 1, geometry.outputs['Backfacing'])
            if kind == 2:
                cosine = n.vector('DOT_PRODUCT', geometry.outputs['Incoming'], [-c for c in v[:3]])
                cone = n.new('ShaderNodeMapRange')
                cone.interpolation_type = 'SMOOTHSTEP'
                cone.inputs['From Min'].default_value = v[3]
                cone.inputs['From Max'].default_value = radiance[3]
                n.link(cosine, cone.inputs[0])
                n.link(n.math('MULTIPLY', cone.outputs[0], front), emit.inputs[1])
            else:
                n.link(front, emit.inputs[1])
            mat.cycles.emission_sampling = 'FRONT'
        n.link(emit.outputs[0], out.inputs['Surface'])
        mesh.materials.append(mat)
        obj = bpy.data.objects.new(f'lamp-{index}', mesh)
        bpy.context.scene.collection.objects.link(obj)
        # Reflections and bounces see Studio's lamps. The camera and shadow rays do not.
        # Mark lamps as shadow catchers when the analytic floor catcher is active so
        # Cycles includes them in both the occluded and unoccluded catcher passes.
        obj.is_shadow_catcher = bool(self.data['scene'].get('shadow_catcher'))
        obj.visible_camera = False
        obj.visible_shadow = False
        return obj

    def world(self, scene):
        world = bpy.data.worlds.new('world')
        world.use_nodes = True
        scene.world = world
        world.node_tree.nodes.clear()
        n = Nodes(world.node_tree)
        out = n.new('ShaderNodeOutputWorld')
        background = n.new('ShaderNodeBackground')
        info = self.data['environment']
        direction = n.new('ShaderNodeTexCoord').outputs['Generated']
        if info:
            w, h = info['width'], info['height']
            pixels = np.fromfile(self.root/'world.f32', np.float32).reshape(h, w, 3)
            image = bpy.data.images.new('world', w, h, float_buffer=True)
            image.colorspace_settings.name = 'Non-Color'
            image.pixels.foreach_set(np.concatenate([pixels[::-1], np.ones((h, w, 1), np.float32)], 2).ravel())
            image.filepath_raw = str(self.root/'world.exr')
            image.file_format = 'OPEN_EXR'
            image.save()
            texture = n.new('ShaderNodeTexEnvironment')
            texture.image = bpy.data.images.load(image.filepath_raw)
            texture.image.colorspace_settings.name = 'Non-Color'
            # Studio longitude = atan2(x, z) - rotation with u = 0 at +z.
            turn = n.new('ShaderNodeVectorRotate')
            turn.rotation_type = 'AXIS_ANGLE'
            turn.inputs['Axis'].default_value = (0, 1, 0)
            turn.inputs['Angle'].default_value = -math.radians(info['rotation'])
            n.link(direction, turn.inputs['Vector'])
            x, y, z = (n.split(turn.outputs[0])[i] for i in range(3))
            joined = n.new('ShaderNodeCombineXYZ')
            n.link(n.math('MULTIPLY', z, -1), joined.inputs[0])
            n.link(x, joined.inputs[1])
            n.link(y, joined.inputs[2])
            n.link(joined.outputs[0], texture.inputs[0])
            n.link(texture.outputs[0], background.inputs[0])
            background.inputs[1].default_value = info['intensity']
            scene.render.film_transparent = not info['visible']
        else:
            zenith, horizon = ([c[k] for k in 'xyz'] for c in self.data['scene']['environment'])
            ground = self.data['view']['ground']
            ground = [ground[k] for k in 'xyz'] if ground else horizon
            y = n.split(direction)[1]
            def ramp(a, b, factor):
                d = [q-p for p, q in zip(a, b)]
                return n.vector('ADD', n.vector('MULTIPLY', d, joined3(factor)), a)
            def joined3(value):
                node = n.new('ShaderNodeCombineXYZ')
                for socket in node.inputs:
                    n.link(value, socket)
                return node.outputs[0]
            up = ramp(horizon, zenith, n.math('MAXIMUM', y, 0))
            down = ramp(horizon, ground, n.math('MINIMUM', n.math('MULTIPLY', n.math('MAXIMUM', n.math('MULTIPLY', y, -1), 0), 4), 1))
            n.link(n.vector('SUBTRACT', n.vector('ADD', up, down), horizon), background.inputs[0])
            scene.render.film_transparent = True
        n.link(background.outputs[0], out.inputs['Surface'])

    def _bake_studio_volume_vdb(self, path, center, size, shape, density, edge_soft, n_scale, n_amp, res=128):
        import openvdb

        def pcg(v):
            s = (v * np.uint32(747796405) + np.uint32(2891336453)).astype(np.uint32)
            shift = ((s >> np.uint32(28)) + np.uint32(4)).astype(np.uint32)
            w = (((s >> shift) ^ s) * np.uint32(277803737)).astype(np.uint32)
            return ((w >> np.uint32(22)) ^ w).astype(np.uint32)

        def nature_hash(ix, iy, iz):
            ux = ix.astype(np.int32).view(np.uint32)
            uy = iy.astype(np.int32).view(np.uint32)
            uz = iz.astype(np.int32).view(np.uint32)
            h = (ux * np.uint32(1597334677)) ^ (uy * np.uint32(3812015801)) ^ (uz * np.uint32(2798796415))
            return pcg(h).astype(np.float32) * np.float32(1.0 / 4294967296.0)

        def nature_noise(px, py, pz):
            ix = np.floor(px).astype(np.int32)
            iy = np.floor(py).astype(np.int32)
            iz = np.floor(pz).astype(np.int32)
            fx = px - ix
            fy = py - iy
            fz = pz - iz
            ux = fx * fx * (3.0 - 2.0 * fx)
            uy = fy * fy * (3.0 - 2.0 * fy)
            uz = fz * fz * (3.0 - 2.0 * fz)
            c000 = nature_hash(ix, iy, iz)
            c100 = nature_hash(ix + 1, iy, iz)
            c010 = nature_hash(ix, iy + 1, iz)
            c110 = nature_hash(ix + 1, iy + 1, iz)
            c001 = nature_hash(ix, iy, iz + 1)
            c101 = nature_hash(ix + 1, iy, iz + 1)
            c011 = nature_hash(ix, iy + 1, iz + 1)
            c111 = nature_hash(ix + 1, iy + 1, iz + 1)
            x00 = c000 + (c100 - c000) * ux
            x10 = c010 + (c110 - c010) * ux
            x01 = c001 + (c101 - c001) * ux
            x11 = c011 + (c111 - c011) * ux
            y0 = x00 + (x10 - x00) * uy
            y1 = x01 + (x11 - x01) * uy
            return y0 + (y1 - y0) * uz

        def smoothstep(e0, e1, x):
            t = np.clip((x - e0) / max(e1 - e0, 1e-12), 0.0, 1.0)
            return t * t * (3.0 - 2.0 * t)

        ext = np.array([size.x, size.x, size.x] if shape == 'sphere' else [size.x, size.y, size.z], dtype=np.float32)
        c = np.array([center.x, center.y, center.z], dtype=np.float32)
        pad = 2.0 * ext / max(res - 2, 1)
        lo = c - ext - pad
        hi = c + ext + pad
        step = (hi - lo) / (res - 1)
        xs = lo[0] + np.arange(res, dtype=np.float32) * step[0]
        ys = lo[1] + np.arange(res, dtype=np.float32) * step[1]
        zs = lo[2] + np.arange(res, dtype=np.float32) * step[2]
        px, py, pz = np.meshgrid(xs, ys, zs, indexing='ij')
        qx, qy, qz = px - c[0], py - c[1], pz - c[2]
        if shape == 'sphere':
            dist_norm = np.sqrt(qx * qx + qy * qy + qz * qz) / max(float(size.x), 1e-6)
        else:
            dist_norm = np.maximum(np.maximum(np.abs(qx) / max(float(size.x), 1e-6),
                                              np.abs(qy) / max(float(size.y), 1e-6)),
                                   np.abs(qz) / max(float(size.z), 1e-6))
        inside = dist_norm <= 1.0
        factor = np.where(inside, np.float32(1.0), np.float32(0.0))
        if edge_soft > 0.0:
            factor *= 1.0 - smoothstep(max(1.0 - edge_soft, 0.0), 1.0, dist_norm)
        if n_scale > 0.0 and n_amp > 0.0:
            sx, sy, sz = px * n_scale, py * n_scale, pz * n_scale
            f = (nature_noise(sx, sy, sz) * np.float32(0.5714)
                 + nature_noise(sx * np.float32(2.03) + np.float32(17.1),
                                sy * np.float32(2.03) + np.float32(31.7),
                                sz * np.float32(2.03) + np.float32(11.3)) * np.float32(0.2857)
                 + nature_noise(sx * np.float32(4.07) + np.float32(53.3),
                                sy * np.float32(4.07) + np.float32(19.9),
                                sz * np.float32(4.07) + np.float32(41.2)) * np.float32(0.1429))
            mod = 1.0 + (smoothstep(0.18, 0.85, f) - 1.0) * n_amp
            factor *= mod
        arr = (np.float32(density) * factor).astype(np.float32)
        arr[0, :, :] = arr[-1, :, :] = 0.0
        arr[:, 0, :] = arr[:, -1, :] = 0.0
        arr[:, :, 0] = arr[:, :, -1] = 0.0
        grid = openvdb.FloatGrid()
        grid.name = 'density'
        grid.copyFromArray(arr)
        m = np.eye(4, dtype=np.float64)
        m[0, 0], m[1, 1], m[2, 2] = float(step[0]), float(step[1]), float(step[2])
        m[3, 0], m[3, 1], m[3, 2] = float(lo[0]), float(lo[1]), float(lo[2])
        grid.transform = openvdb.createLinearTransform(m.tolist())
        openvdb.write(str(path), grids=[grid])

    def fog(self, scene):
        import bmesh
        world = self.data['scene']['world']
        air = world['atmosphere']
        noises = world.get('volume_noise') or []
        vol_objs = []
        for vi, vol in enumerate(world.get('volumes') or []):
            if vol['density'] <= 0:
                continue
            center = Vector([vol['center'][k] for k in 'xyz'])
            size = Vector([vol['size'][k] for k in 'xyz'])
            vcolor = [vol['color'][k] for k in 'xyz']
            vdens = vol['density']
            vn_cfg = noises[vi] if vi < len(noises) else {}
            edge_soft = float(vn_cfg.get('edge_softness', 0) or 0)
            n_scale = float(vn_cfg.get('noise_scale', 0) or 0)
            n_amp = float(vn_cfg.get('noise_amp', 0) or 0)
            hetero = edge_soft > 0 or (n_scale > 0 and n_amp > 0)
            vmat = bpy.data.materials.new(f'vol-{vi}')
            vmat.use_nodes = True
            vmat.node_tree.nodes.clear()
            vn = Nodes(vmat.node_tree)
            vout = vn.new('ShaderNodeOutputMaterial')
            if hetero:
                vdb_path = self.root / f'vol-{vi}.vdb'
                self._bake_studio_volume_vdb(vdb_path, center, size, vol['shape'], vdens, edge_soft, n_scale, n_amp)
                vdata = bpy.data.volumes.new(f'vol-{vi}')
                vdata.filepath = str(vdb_path)
                vdata.grids.load()
                vdata.materials.append(vmat)
                vobj = bpy.data.objects.new(f'vol-{vi}', vdata)
                vinfo = vn.new('ShaderNodeVolumeInfo')
                vdens = vinfo.outputs['Density']
                scene.cycles.volume_step_rate = min(scene.cycles.volume_step_rate, 0.25)
                scene.cycles.volume_max_steps = max(scene.cycles.volume_max_steps, 1024)
            else:
                vmesh = bpy.data.meshes.new(f'vol-{vi}')
                bm = bmesh.new()
                if vol['shape'] == 'sphere':
                    bmesh.ops.create_icosphere(bm, subdivisions=4, radius=size.x, matrix=Matrix.Translation(center))
                else:
                    mat_box = Matrix.Translation(center) @ Matrix.Diagonal((size.x * 2, size.y * 2, size.z * 2, 1))
                    bmesh.ops.create_cube(bm, size=1.0, matrix=mat_box)
                bm.to_mesh(vmesh)
                bm.free()
                vmesh.materials.append(vmat)
                vobj = bpy.data.objects.new(f'vol-{vi}', vmesh)
            vscatter = vn.new('ShaderNodeVolumeScatter')
            vabsorb = vn.new('ShaderNodeVolumeAbsorption')
            vn.feed(vscatter.inputs['Color'], vcolor)
            vn.feed(vabsorb.inputs['Color'], vcolor)
            vscatter.inputs['Anisotropy'].default_value = vol['anisotropy']
            for vnode in (vscatter, vabsorb):
                vn.feed(vnode.inputs['Density'], vdens)
            vadd = vn.new('ShaderNodeAddShader')
            vn.link(vscatter.outputs[0], vadd.inputs[0])
            vn.link(vabsorb.outputs[0], vadd.inputs[1])
            vol_out = vadd.outputs[0]
            if vn_cfg.get('emission', 0) > 0:
                vemit = vn.new('ShaderNodeEmission')
                vn.feed(vemit.inputs['Color'], vcolor)
                vn.feed(vemit.inputs['Strength'], vn.math('MULTIPLY', vdens, vn_cfg['emission']) if hasattr(vdens, 'is_output') else vn_cfg['emission'] * vdens)
                vadd2 = vn.new('ShaderNodeAddShader')
                vn.link(vol_out, vadd2.inputs[0])
                vn.link(vemit.outputs[0], vadd2.inputs[1])
                vol_out = vadd2.outputs[0]
            vn.link(vol_out, vout.inputs['Volume'])
            scene.collection.objects.link(vobj)
            vol_objs.append(vobj)
        if air['density'] <= 0:
            return vol_objs
        radius = air['distance']
        mesh = bpy.data.meshes.new('air')
        ball = bmesh.new()
        eye = [self.data['scene']['camera']['position'][k] for k in 'xyz']
        bmesh.ops.create_icosphere(ball, subdivisions=5, radius=radius, matrix=Matrix.Translation(eye))
        ball.to_mesh(mesh)
        ball.free()
        mat = bpy.data.materials.new('air')
        mat.use_nodes = True
        mat.node_tree.nodes.clear()
        n = Nodes(mat.node_tree)
        out = n.new('ShaderNodeOutputMaterial')
        color = [air['color'][k] for k in 'xyz']
        density = air['density']
        if air['height_falloff'] > 0:
            geometry = n.new('ShaderNodeNewGeometry')
            height = n.math('MAXIMUM', n.math('SUBTRACT', n.split(geometry.outputs['Position'])[1], air['base_height']), 0)
            density = n.math('MULTIPLY', n.math('EXPONENT', n.math('MULTIPLY', height, -air['height_falloff'])), density)
        scatter = n.new('ShaderNodeVolumeScatter')
        absorb = n.new('ShaderNodeVolumeAbsorption')
        n.feed(scatter.inputs['Color'], color)
        n.feed(absorb.inputs['Color'], color)
        scatter.inputs['Anisotropy'].default_value = air['anisotropy']
        for node in (scatter, absorb):
            n.feed(node.inputs['Density'], density)
        add = n.new('ShaderNodeAddShader')
        n.link(scatter.outputs[0], add.inputs[0])
        n.link(absorb.outputs[0], add.inputs[1])
        n.link(add.outputs[0], out.inputs['Volume'])
        mesh.materials.append(mat)
        obj = bpy.data.objects.new('air', mesh)
        scene.collection.objects.link(obj)
        vol_objs.append(obj)
        return vol_objs

    def camera(self, scene):
        c, view = self.data['scene']['camera'], self.data['view']
        eye = Vector([c['position'][k] for k in 'xyz'])
        if view['basis']:
            forward, right, up = (Vector([b[k] for k in 'xyz']) for b in view['basis'])
        else:
            forward = (Vector([c['target'][k] for k in 'xyz'])-eye).normalized()
            right = forward.cross(Vector((0, 1, 0))).normalized()
            up = right.cross(forward)
        camera = bpy.data.cameras.new('camera')
        camera.sensor_fit = 'VERTICAL'
        if view['orthographic_span']:
            camera.type = 'ORTHO'
            camera.ortho_scale = 2*view['orthographic_span']
        else:
            camera.angle_y = math.radians(c['fov'])
        near, far = view['clip_planes'] or (1e-4, 1e7)
        camera.clip_start, camera.clip_end = max(near, 1e-4), far
        if c['f_stop'] > 0:
            unit = self.data['scene']['meters_per_unit']
            radius = c['focal_mm']*.001/(2*c['f_stop']*unit)
            camera.dof.use_dof = True
            camera.dof.aperture_fstop = camera.lens*.001/(2*radius)
            focus = c['focus'] or c['target']
            camera.dof.focus_distance = (Vector([focus[k] for k in 'xyz'])-eye).dot(forward)
        obj = bpy.data.objects.new('camera', camera)
        scene.collection.objects.link(obj)
        obj.matrix_world = Matrix(((right.x, up.x, -forward.x, eye.x), (right.y, up.y, -forward.y, eye.y),
                                   (right.z, up.z, -forward.z, eye.z), (0, 0, 0, 1)))
        scene.camera = obj


def build(root, options):
    shot = Shot(root)
    data = shot.data
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.engine = 'CYCLES'
    prefs = bpy.context.preferences.addons['cycles'].preferences
    prefs.compute_device_type = 'METAL'
    prefs.get_devices()
    for device in prefs.devices:
        device.use = device.type == 'METAL'
    if not any(d.use for d in prefs.devices):
        raise RuntimeError('Cycles Metal GPU unavailable; no silent CPU fallback')
    c = scene.cycles
    c.device = 'GPU'
    c.samples = options['samples']
    c.seed = options['seed']
    c.use_adaptive_sampling = False
    c.use_denoising = options['denoise']
    if options['denoise']:
        c.denoiser = 'OPENIMAGEDENOISE'
        c.denoising_input_passes = 'RGB_ALBEDO_NORMAL'
        c.denoising_prefilter = 'ACCURATE'
        c.denoising_quality = 'HIGH'
    c.max_bounces = c.diffuse_bounces = c.glossy_bounces = c.transmission_bounces = options['bounces']
    c.volume_bounces = options['bounces']
    c.transparent_max_bounces = 64
    c.blur_glossy = 0
    c.caustics_reflective = c.caustics_refractive = True
    c.sample_clamp_direct = 0
    c.sample_clamp_indirect = options['clamp']
    link_masks = data['scene']['world'].get('light_link_masks') or []
    has_light_links = any((int(m) & 0x00ffffff) != 0 for m in link_masks)
    # Blender 5.2 Cycles' light tree mis-weights unlinked mesh emitters when
    # mixed with light-linked mesh emitters (violating linear superposition).
    # Disable the light tree when light linking is active so Cycles stays unbiased.
    c.use_light_tree = not has_light_links
    c.pixel_filter_type = 'BLACKMAN_HARRIS'
    scene.render.filter_size = 1.5
    width = options['width'] or data['width']
    scene.render.resolution_x = width
    scene.render.resolution_y = round(width*data['height']/data['width'])
    scene.render.resolution_percentage = 100
    scene.view_settings.view_transform = 'Standard'
    scene.view_settings.look = 'None'
    if data['scene']['shadow_catcher'] and not (data['environment'] or {}).get('visible'):
        floor_y = float(data['view'].get('floor_y') or 0.0)
        bpy.ops.mesh.primitive_plane_add(size=2000.0, location=(0.0, floor_y, 0.0))
        floor = bpy.context.object
        floor.name = 'display shadow catcher'
        floor.rotation_euler.x = -math.pi / 2.0
        floor.is_shadow_catcher = True
        fmat = bpy.data.materials.new('secondary diffuse floor')
        fmat.use_nodes = True
        fnodes = fmat.node_tree.nodes
        fnodes.clear()
        fdiff = fnodes.new('ShaderNodeBsdfDiffuse')
        fdiff.inputs['Color'].default_value = (0.82, 0.82, 0.82, 1.0)
        fout = fnodes.new('ShaderNodeOutputMaterial')
        fmat.node_tree.links.new(fdiff.outputs[0], fout.inputs['Surface'])
        floor.data.materials.append(fmat)

    tinted_materials = set()
    for inst in data['instances']:
        mi = inst['mesh']
        info = data['meshes'][mi]
        v = info['vertices']
        raw = np.fromfile(root/f'mesh-{mi}.bin', np.uint8)
        off = v * (12 + 12 + 8 + 8)
        tint = raw[off:off + v * 16].view(np.float32).reshape(v, 4)
        if (tint < 0.999).any() or (tint > 1.001).any():
            if inst['palette'] is not None:
                tinted_materials.update(inst['palette'])
            else:
                tinted_materials.add(inst['material'])
    materials = {}
    def material(index):
        if index not in materials:
            materials[index] = shot.material(index, data['materials'][index], force_tint=(index in tinted_materials))
        return materials[index]
    base_meshes = {}
    variant_meshes = {}
    part_objs = []
    for i, inst in enumerate(data['instances']):
        index = inst['mesh']
        if index not in base_meshes:
            base_meshes[index] = shot.mesh(index, data['meshes'][index])
        base_mesh, raw_faces = base_meshes[index]
        if raw_faces is None:
            slots = [inst['material']]
            variant_key = (index, 'single', 1)
            remapped_faces = None
        elif inst['palette'] is not None:
            slots = inst['palette']
            variant_key = (index, 'palette', len(slots))
            remapped_faces = raw_faces
        else:
            used = sorted(set(raw_faces.tolist()))
            slots = used
            variant_key = (index, 'used', tuple(used))
            remapped_faces = np.searchsorted(used, raw_faces).astype(np.int32)
        if variant_key not in variant_meshes:
            # Never mutate a shared mesh's polygon material_index across instances
            # that use different palette remappings.
            if any(k[0] == index for k in variant_meshes):
                mesh = base_mesh.copy()
            else:
                mesh = base_mesh
            while len(mesh.materials) < len(slots):
                mesh.materials.append(None)
            if remapped_faces is not None:
                mesh.polygons.foreach_set('material_index', remapped_faces)
            variant_meshes[variant_key] = mesh
        mesh = variant_meshes[variant_key]
        hair_curve_obj = None
        if len(slots) == 1 and data['materials'][slots[0]]['policy'][3] == 7:
            verts_local = np.array([v.co[:] for v in mesh.vertices], np.float64)
            if len(verts_local) >= 6:
                cx = 0.5 * (verts_local[:, 0].min() + verts_local[:, 0].max())
                cz = 0.5 * (verts_local[:, 2].min() + verts_local[:, 2].max())
                radii = np.hypot(verts_local[:, 0] - cx, verts_local[:, 2] - cz)
                r_mean = float(radii.mean())
                y0, y1 = float(verts_local[:, 1].min()), float(verts_local[:, 1].max())
                if r_mean > 1e-5 and (y1 - y0) > 2.0 * r_mean and float(np.max(np.abs(radii - r_mean))) < 1e-3 * r_mean:
                    scene.render.hair_type = 'CYLINDER'
                    cu = bpy.data.hair_curves.new(f'hair-curve-{i}')
                    cu.add_curves([2])
                    cu.points[0].position = (cx, y0, cz)
                    cu.points[1].position = (cx, y1, cz)
                    cu.points[0].radius = r_mean
                    cu.points[1].radius = r_mean
                    hair_curve_obj = bpy.data.objects.new(f'part-{i}', cu)
                    scene.collection.objects.link(hair_curve_obj)
                    hair_curve_obj.data.materials.append(material(slots[0]))
                    hair_curve_obj.matrix_world = Matrix(np.array(inst['world']).reshape(4, 4).T.tolist())
                    hair_curve_obj.visible_camera = inst['primary_visible']
                    part_objs.append((hair_curve_obj, slots))
        if hair_curve_obj is not None:
            continue
        obj = bpy.data.objects.new(f'part-{i}', mesh)
        scene.collection.objects.link(obj)
        for slot, m in zip(obj.material_slots, slots):
            slot.link = 'OBJECT'
            slot.material = material(m)
        obj.matrix_world = Matrix(np.array(inst['world']).reshape(4, 4).T.tolist())
        obj.visible_camera = inst['primary_visible']
        obj.shadow_terminator_geometry_offset = 0.0
        part_objs.append((obj, slots))
    vol_objs = shot.fog(scene) or []
    link_masks = data['scene']['world'].get('light_link_masks') or []
    mat_groups = data['scene']['world'].get('material_light_groups') or []
    for i, light in enumerate(data['lights']):
        lobj = shot.lamp(i, light)
        mask = int(link_masks[i]) & 0x00ffffff if i < len(link_masks) else 0
        if lobj is not None and mask != 0:
            col = bpy.data.collections.new(f'light-link-{i}')
            for pobj, pslots in part_objs:
                groups = {int(mat_groups[s]) if s < len(mat_groups) else 0 for s in pslots}
                if len(groups) > 1:
                    shot.note(f'object {pobj.name} mixes multiple light groups; matching any slot')
                if any((mask & g) != 0 for g in groups):
                    col.objects.link(pobj)
            for vobj in vol_objs:
                col.objects.link(vobj)
            if len(col.objects) == 0:
                lobj.visible_diffuse = False
                lobj.visible_glossy = False
                lobj.visible_transmission = False
                lobj.visible_volume_scatter = False
            else:
                lobj.light_linking.receiver_collection = col
    shot.world(scene)
    shot.camera(scene)
    scene.render.image_settings.file_format = 'OPEN_EXR'
    scene.render.image_settings.color_mode = 'RGBA'
    scene.render.image_settings.color_depth = '32'
    name = options['name']
    scene.render.filepath = str(root/f'{name}.exr')
    start = time.perf_counter()
    bpy.ops.render.render(write_still=True)
    seconds = time.perf_counter()-start
    image = bpy.data.images.load(str(root/f'{name}.exr'))
    w, h = image.size
    pixels = np.empty(w*h*4, np.float32)
    image.pixels.foreach_get(pixels)
    arr = pixels.reshape(h, w, 4)[::-1].copy()
    exposure = float(data['scene'].get('exposure', 1.0) or 1.0)
    if exposure != 1.0:
        arr[..., :3] *= exposure
    np.save(root/f'{name}.npy', arr)
    meta = dict(options, blender=bpy.app.version_string, seconds=seconds, size=[w, h], notes=shot.notes,
                triangles=sum(data['meshes'][i['mesh']]['triangles'] for i in data['instances']),
                light_tree=bool(c.use_light_tree), clamp_direct=0, filter='Blackman-Harris 1.5 px', filter_glossy=0)
    (root/f'{name}.json').write_text(json.dumps(meta, indent=2))
    print('YARDSTICK_SHOT', json.dumps(meta))


if __name__ == '__main__':
    args = sys.argv[sys.argv.index('--')+1:]
    pick = lambda flag, default: type(default)(args[args.index(flag)+1]) if flag in args else default
    build(pathlib.Path(args[0]), dict(
        name=pick('--name', 'cycles'), samples=pick('--samples', 512), seed=pick('--seed', 17), width=pick('--width', 0),
        bounces=pick('--bounces', 8), clamp=pick('--clamp', 0.), denoise='--denoise' in args))
