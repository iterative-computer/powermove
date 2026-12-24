"""Generate the ANISO_LOSS block in trace.wgsl using NumPy.

Run this script and replace the marked block with stdout. Integrate the
height-correlated Smith GGX model in the same stretched coordinates as the
visible-normal sampler. Both azimuth and elevation are much smoother here,
even when one slope width reaches the 0.002 floor. One 64-byte fit per
material grid point serves both incident and outgoing directions.
"""
import numpy as np


def samples(count=65536):
    # Centered Hammersley points for the spherical-cap VNDF sampler.
    indices = np.arange(count, dtype=np.uint32)
    phi = (indices + 0.5) * (2 * np.pi / count)
    reverse = np.zeros_like(indices)
    for _ in range(count.bit_length() - 1):
        reverse = (reverse << 1) | (indices & 1)
        indices >>= 1
    return np.cos(phi), np.sin(phi), (reverse + 0.5) / count


def loss(a, b, c, u, points):
    """One minus directional albedo, Fresnel=1. c and u are stretched
    cos(theta) and cos²(phi), with the broader axis along x.
    """
    if c == 0:
        return 0.0
    x = np.sqrt((1 - c*c) * u)
    y = np.sqrt((1 - c*c) * (1 - u))
    cos_phi, sin_phi, v = points
    z = (1 - v) * (1 + c) - c
    length = np.sqrt(1 - z*z)
    hx, hy, hz = (x + length*cos_phi)*a, (y + length*sin_phi)*b, z + c
    # Reflection and Smith G2/G1 are invariant to the length of the
    # unstretched view (x/a, y/b, c). Its stretched length is exactly one.
    scale = 2 * (hx*x/a + hy*y/b + hz*c) / (hx*hx + hy*hy + hz*hz)
    lx, ly, lz = hx*scale*a - x, hy*scale*b - y, np.maximum(hz*scale - c, 0)
    norm = np.sqrt(lx*lx + ly*ly + lz*lz)
    return 1 - np.mean((1 + c) * lz / (lz + c*norm))


def basis(c):
    # Positive fixed denominator resolves sharp changes near the endpoints
    # without fitting poles. The residual vanishes at grazing and normal.
    return c * (1 - c) / ((c + .005) * (c + .06) * (c + .35) * (1.15 - c))


def fit(rough, k, points):
    a, b = np.maximum(.002, rough**2 * np.array([1 + k, 1 - k]))
    t = np.linspace(0, 1, 33)
    c = t*t / (t*t + (1 - t)**2)
    samples = np.array([[loss(a, b, z, u, points) for u in (0, .5, 1)] for z in c])
    if a == b:
        samples[:] = samples.mean(axis=1, keepdims=True)
    across, middle, along = samples.T
    pole = across[-1]
    # Interpolate in u through both axes and the stretched diagonal.
    design = np.vander(c, 4, increasing=True) * basis(c)[:, None]
    constant, linear = np.linalg.lstsq(
        design, np.stack((across - pole*c, along - across), axis=1), rcond=None
    )[0].T
    curve = np.linalg.lstsq(
        design[:, :2], 4*middle - 2*(across + along), rcond=None
    )[0]
    # Integrate in the projected unit disk, in strips of fixed narrow-axis
    # component y. The area element is d(x) d(y) / pi. Sine substitutions
    # concentrate quadrature near the grazing edge of a strip.
    nodes, weights = np.polynomial.legendre.leggauss(256)
    theta = nodes * (np.pi/2)
    phi = (nodes + 1) * (np.pi/4)
    y = np.sin(theta)
    x = np.cos(theta[:, None]) * np.sin(phi)
    mu = np.cos(theta[:, None]) * np.cos(phi)
    px, py = (a*x)**2, (b*y[:, None])**2
    u = px / (px + py)
    c = mu / np.sqrt(mu*mu + px + py)
    poly = np.polynomial.polynomial.polyval
    numerator = poly(c, constant) + u*poly(c, linear) + u*(1 - u)*poly(c, curve)
    fitted = np.clip(c*pole + basis(c)*numerator, 0, 1)
    mass = np.sum(weights * fitted * mu, axis=1) * weights * np.cos(theta) * (np.pi/4)
    mean = mass.sum()

    # Scratches preserve part of the tangential direction along the grooves.
    # Use a positive, reciprocal Poisson kernel with a finite limiting width.
    # Normalize for this actual loss distribution, not a uniform disk. Solve
    # S(v) * integral K(v,l) S(l) dm(l) = 1 by symmetric matrix scaling.
    t = np.clip((rough - .05)/.2, 0, 1)
    rho = .95 * t*t*(3 - 2*t) * k
    h = 1 - rho*rho
    v = y[:, None]
    kernel = h / (h*h + (2*rho*(v + y))**2 + 4*rho*(1 - rho)**2*v*y)
    scale = np.ones_like(y)
    for _ in range(12):
        scale = np.sqrt(scale / np.sum(kernel * (scale*mass/mean), axis=1))
    even = np.stack([np.ones_like(y), y*y, y**4, y**8], axis=1)
    normalize = np.linalg.lstsq(even, scale, rcond=None)[0]

    # Interpolate the mean relative to normal incidence per squared slope
    # width. Otherwise the tiny mean loss of smooth metals is overestimated.
    return [*constant, *linear, *curve, pole, (mean - pole)/(a*a + b*b), *normalize]


def text():
    points = samples()
    rows = ["// BEGIN ANISO LOSS (generate_aniso_energy.py, 65536 samples/direction)",
            "const ANISO_LOSS = array<mat4x4f,66>("]
    for rough in np.linspace(0, 1, 11):
        for k in np.linspace(0, 1, 6):
            coeff = np.round(fit(rough, k, points), 8) + 0.0
            rows.append("  mat4x4f(" + ", ".join(f"{x:.8f}" for x in coeff) + "),")
    return "\n".join([*rows, ");", "// END ANISO LOSS"])


if __name__ == "__main__":
    print(text())
