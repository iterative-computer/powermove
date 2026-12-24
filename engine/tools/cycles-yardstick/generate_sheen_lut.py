"""Directional reflectance of the Charlie distribution with soft visibility.

Integrate in cosine and azimuth. Sampling uniformly in projected area misses
the narrow grazing peak of the visibility term. The lookup grid puts more
resolution near the horizon and at low material roughness.
"""
from functools import lru_cache
import numpy as np


@lru_cache(maxsize=1)
def tables():
    nodes, weights = np.polynomial.legendre.leggauss(128)
    nl = (nodes[:, None] + 1) * .5
    cos_phi = np.cos((nodes[None, :] + 1) * (np.pi * .5))
    grid = np.linspace(0, 1, 16)
    widths = np.geomspace(.07, 1, 16)
    a, b = np.sqrt(.001), np.sqrt(1.001)
    roots = a + grid * (b - a)
    cosines = np.clip(roots**2 - .001, 0, 1)
    values = np.empty((16, 16))
    for i, nv in enumerate(cosines):
        lv = nl * nv + np.sqrt((1 - nl**2) * (1 - nv**2)) * cos_phi
        nh2 = (nl + nv)**2 / (2 * (1 + lv))
        # Azimuth symmetry, domain changes, Charlie's 1/(2π) and the
        # visibility factor 1/4 together give a quadrature weight of 1/16.
        weight = np.outer(weights, weights) * nl / (16 * (nl + nv - nl * nv))
        for j, roughness in enumerate(widths):
            inv = 1 / roughness
            values[j, i] = (2 + inv) * np.sum(weight * np.maximum(0, 1 - nh2)**(.5 * inv))

    # Integrate the shader's interpolant against 2μ dμ. With t = sqrt(μ+.001)
    # this becomes 4t(t²-.001) dt times a piecewise linear function of t.
    # Three Gauss points per interval integrate this quartic exactly.
    x, w = np.polynomial.legendre.leggauss(3)
    fraction = (x + 1) * .5
    step = (b - a) / 15
    t = roots[:-1, None] + step * fraction
    sample = values[:, :-1, None] * (1 - fraction) + values[:, 1:, None] * fraction
    average = np.sum(sample * (2 * step * t * (t**2 - .001) * w), axis=(1, 2))
    return values, average

def text():
    values,average = tables()
    return ('// BEGIN SHEEN ENERGY LUT (generate_sheen_lut.py, 128x128 Gauss-Legendre)\n'
            + 'const SHEEN_ENERGY = array<f32,256>(\n'
            + ''.join('  '+', '.join(f'{v:.8f}' for v in row)+',\n' for row in values)
            + ');\nconst SHEEN_ENERGY_AVG = array<f32,16>('
            + ', '.join(f'{v:.8f}' for v in average)+');\n'
            + 'const SHEEN_NORMALIZATION = array<f32,16>('
            + ', '.join(f'{v:.8f}' for v in np.maximum(1,values.max(axis=1)))+');\n// END SHEEN ENERGY LUT')


if __name__ == '__main__':
    print(text())
