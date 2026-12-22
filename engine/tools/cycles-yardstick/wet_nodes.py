"""Optional Cycles control for the planar wet test, inlined into its replay script."""
import numpy as np


def bead_table(amount):
    """Studio's float-bit PCG cell centers and radii, with a border for neighbor queries."""
    if not 0 < amount <= 1:
        raise ValueError('expected droplet amount in (0, 1]')

    def pcg(v):
        s = v * np.uint32(747796405) + np.uint32(2891336453)
        word = ((s >> ((s >> 28) + 4)) ^ s) * np.uint32(277803737)
        return (word >> 22) ^ word

    def jitter(x, y):
        x, y = x.view(np.uint32), y.view(np.uint32)
        h = pcg(x * np.uint32(1597334677) ^ pcg(y)), pcg(y * np.uint32(3812015801) ^ x)
        return np.stack(h, axis=-1).astype(np.float32) * np.float32(2 ** -32)

    # Include the 3x3 neighborhood even for UVs just outside [0,1] at seams.
    cells = np.arange(-2, 38, dtype=np.float32)
    x, y = np.meshgrid(cells, cells)
    h = jitter(x, y)
    table = np.ones((*x.shape, 4), dtype=np.float32)
    table[..., :2] = np.stack((x, y), axis=-1) + .2 + .6 * jitter(x + 17, y + 17)
    table[..., 2] = np.where(h[..., 0] <= amount, .18 + .32 * h[..., 1] * amount, 0.)
    return table


def validate_wet_plane(data, index):
    if data.get('instances'):
        raise ValueError('wet control requires untransformed planes')
    for obj in data['objects']:
        mesh = obj['mesh']
        if index not in (mesh.get('triangle_materials') or [obj['material']]):
            continue
        if not all(n == dict(x=0, y=1, z=0) for n in mesh['normals']):
            raise ValueError('wet control requires +Y normals')
        if any(not -1e-5 <= value <= 1.00001 for uv in mesh['uvs'] for value in uv):
            raise ValueError('wet control requires unit UVs')


def apply_beads(bpy, mat, bsdf, amount):
    """Look up cells only. Compute the cap normal at the actual ray hit in Cycles."""
    nodes, links = mat.node_tree.nodes, mat.node_tree.links

    def connect(socket, value):
        if isinstance(value, (tuple, int, float)):
            socket.default_value = value
        else:
            links.new(value, socket)

    def op(kind, operation, *values):
        node = nodes.new(kind)
        node.operation = operation
        for socket, value in zip(node.inputs, values):
            connect(socket, value)
        return node.outputs['Value' if operation in ('DISTANCE', 'DOT_PRODUCT') else 0]

    def scalar(operation, *args):
        return op('ShaderNodeMath', operation, *args)

    def vec(operation, *args):
        return op('ShaderNodeVectorMath', operation, *args)

    def components(v):
        node = nodes.new('ShaderNodeSeparateXYZ')
        connect(node.inputs[0], v)
        return node.outputs

    def choose(factor, a, b):
        mix = nodes.new('ShaderNodeMixRGB')
        for i, value in enumerate((factor, a, b)):
            connect(mix.inputs[i], value)
        return mix.outputs[0]

    table = bead_table(amount)
    size = len(table)
    tex = bpy.data.images.new('Droplet cells', width=size, height=size, float_buffer=True)
    tex.colorspace_settings.name = 'Non-Color'
    tex.pixels.foreach_set(table.ravel())
    uv = nodes.new('ShaderNodeTexCoord').outputs['UV']
    # Undo the exporter's flipped V. Each cell stores (center.x, center.y, radius).
    q = vec('MULTIPLY_ADD', uv, (36., -36., 0.), (0., 36., 0.))
    cell = vec('FLOOR', q)
    # Squared distances inside a cap are at most 0.25.
    best = 2.
    offset = (0., 0., 0., 1.)
    for j in (-1, 0, 1):
        for i in (-1, 0, 1):
            sampler = nodes.new('ShaderNodeTexImage')
            sampler.image = tex
            sampler.interpolation = 'Closest'
            coord = vec('ADD', cell, (i + 2.5, j + 2.5, 0.))
            connect(sampler.inputs['Vector'], vec('MULTIPLY', coord, (1/size, 1/size, 0.)))
            sample = sampler.outputs['Color']
            radius = components(sample)['Z']
            delta = vec('MULTIPLY', vec('SUBTRACT', q, sample), (1., 1., 0.))
            distance2 = vec('DOT_PRODUCT', delta, delta)
            limit = scalar('MINIMUM', best, scalar('MULTIPLY', radius, radius))
            closer = scalar('LESS_THAN', distance2, limit)
            offset = choose(closer, offset, vec('DIVIDE', delta, scalar('MAXIMUM', radius, .001)))
            best = scalar('ADD', best, scalar('MULTIPLY', closer, scalar('SUBTRACT', distance2, best)))

    # The wet screen faces +Y. Studio's basis at +Y is (+X, -Z, +Y).
    x, y, _ = components(offset)
    height = scalar('SQRT', scalar('MAXIMUM', .02, scalar('SUBTRACT', 1., vec('DOT_PRODUCT', offset, offset))))
    combine = nodes.new('ShaderNodeCombineXYZ')
    for socket, value in zip(combine.inputs, (scalar('MULTIPLY', .9, x), height, scalar('MULTIPLY', -.9, y))):
        connect(socket, value)
    tilted = vec('NORMALIZE', combine.outputs[0])
    geometry = nodes.new('ShaderNodeNewGeometry').outputs
    sign = scalar('SUBTRACT', 1., scalar('MULTIPLY', 2., geometry['Backfacing']))
    tilted = vec('MULTIPLY', tilted, sign)
    visible = scalar('GREATER_THAN', vec('DOT_PRODUCT', tilted, geometry['Incoming']), 0.)
    normal = choose(visible, geometry['Normal'], tilted)
    for name in ('Normal', 'Coat Normal'):
        connect(bsdf.inputs[name], normal)
