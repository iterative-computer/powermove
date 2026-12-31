// The same questions as table.comp, asked of this Mac's card.
//   swift mac.swift INPUTS OUTDIR
// Writes OUTDIR/fast (how effects are compiled here) and OUTDIR/safe (how 3D is).
import Foundation
import Metal

let source = """
#include <metal_stdlib>
using namespace metal;
float noise_of(float2 p) { return fract(sin(dot(p, float2(127.1, 311.7))) * 43758.5453); }
kernel void ask(device const float *x [[buffer(0)]], device float *y [[buffer(1)]],
                constant uint &which [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    float2 p = float2(float(int(i % 1024u) - 512), float(int(i / 1024u) - 512));
    if (which == 0) y[i] = sin(x[i]);
    else if (which == 1) y[i] = dot(p, float2(127.1, 311.7));
    else if (which == 2) y[i] = noise_of(p);
    else y[i] = fract(sin(fma(p.y, 311.7, p.x * 127.1)) * 43758.5453);
}
"""

let count = 1 << 20
let arguments = CommandLine.arguments
guard arguments.count == 3, let input = FileManager.default.contents(atPath: arguments[1]), input.count == count * 4 else {
    fatalError("swift mac.swift INPUTS OUTDIR")
}
let device = MTLCreateSystemDefaultDevice()!
let queue = device.makeCommandQueue()!
let x = input.withUnsafeBytes { device.makeBuffer(bytes: $0.baseAddress!, length: count * 4)! }
let y = device.makeBuffer(length: count * 4)!
for mode in ["fast", "safe"] {
    let folder = URL(fileURLWithPath: arguments[2]).appendingPathComponent(mode)
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    let library = try device.makeLibrary(source: "#pragma METAL fp math_mode(\(mode))\n" + source, options: nil)
    let pipeline = try device.makeComputePipelineState(function: library.makeFunction(name: "ask")!)
    for (which, name) in ["sin", "dot", "hash", "fused"].enumerated() {
        var which = UInt32(which)
        let commands = queue.makeCommandBuffer()!
        let encoder = commands.makeComputeCommandEncoder()!
        encoder.setComputePipelineState(pipeline)
        encoder.setBuffer(x, offset: 0, index: 0)
        encoder.setBuffer(y, offset: 0, index: 1)
        encoder.setBytes(&which, length: 4, index: 2)
        encoder.dispatchThreads(MTLSize(width: count, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
        encoder.endEncoding()
        commands.commit()
        commands.waitUntilCompleted()
        if let error = commands.error { throw error }
        try Data(bytes: y.contents(), count: count * 4).write(to: folder.appendingPathComponent(name + ".f32"))
    }
}
print("{\"name\":\"\(device.name)\"}")
