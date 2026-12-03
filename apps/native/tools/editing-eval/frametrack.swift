// The picture of a talking clip, frame by frame, for the scorer's `natural` section: its faces (Vision's face
// rectangles, fractions of the upright frame from the top left, largest first) and a 24×24 luma thumbnail (0–255; its
// 3×3 blocks make the 8×8 grid the app's `sample_media_frames` compare uses). Run once per clip; the scorer reads it
// with --frames.
//
//     swift frametrack.swift <video> <out.json> [--every N]
import AVFoundation
import CoreImage
import Foundation
import Vision

let args = CommandLine.arguments
guard args.count >= 3 else {
    FileHandle.standardError.write("usage: frametrack.swift <video> <out.json> [--every N]\n".data(using: .utf8)!)
    exit(2)
}
let every = args.firstIndex(of: "--every").flatMap { Int(args[$0 + 1]) } ?? 1
let asset = AVURLAsset(url: URL(fileURLWithPath: args[1]))
let sem = DispatchSemaphore(value: 0)
var track: AVAssetTrack?
var transform = CGAffineTransform.identity
var fps: Float = 30
Task {
    track = try? await asset.loadTracks(withMediaType: .video).first
    if let t = track {
        transform = (try? await t.load(.preferredTransform)) ?? .identity
        fps = (try? await t.load(.nominalFrameRate)) ?? 30
    }
    sem.signal()
}
sem.wait()
guard let track else { fatalError("no video track") }
let reader = try AVAssetReader(asset: asset)
let output = AVAssetReaderTrackOutput(track: track, outputSettings: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA])
reader.add(output)
reader.startReading()
let context = CIContext(options: [.workingColorSpace: NSNull()])
var rows: [String] = []
var index = 0
while let sample = output.copyNextSampleBuffer() {
    defer { index += 1 }
    guard index % every == 0, let buffer = CMSampleBufferGetImageBuffer(sample) else { continue }
    let t = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample))
    var image = CIImage(cvPixelBuffer: buffer).transformed(by: transform)
    image = image.transformed(by: CGAffineTransform(translationX: -image.extent.minX, y: -image.extent.minY))
    let (w, h) = (image.extent.width, image.extent.height)
    let small = image.transformed(by: CGAffineTransform(scaleX: 480 / max(w, h), y: 480 / max(w, h)))
    let request = VNDetectFaceRectanglesRequest()
    var faces: [String] = []
    if (try? VNImageRequestHandler(ciImage: small, options: [:]).perform([request])) != nil {
        let found = (request.results ?? []).sorted { $0.boundingBox.width * $0.boundingBox.height > $1.boundingBox.width * $1.boundingBox.height }
        // Vision's origin is the bottom left.
        faces = found.prefix(4).map { f in
            let b = f.boundingBox
            return String(format: "[%.4f,%.4f,%.4f,%.4f]", b.minX, 1 - b.maxY, b.maxX, 1 - b.minY)
        }
    }
    // 24×24 luma, each pixel the mean of its cell (drawn from 96×96).
    let grid = image.transformed(by: CGAffineTransform(scaleX: 96 / w, y: 96 / h))
    var px = [UInt8](repeating: 0, count: 96 * 96 * 4)
    context.render(grid, toBitmap: &px, rowBytes: 96 * 4, bounds: CGRect(x: 0, y: 0, width: 96, height: 96), format: .RGBA8, colorSpace: nil)
    var cells = [Double](repeating: 0, count: 576)
    for y in 0..<96 {
        for x in 0..<96 {
            let p = (y * 96 + x) * 4
            // Core Image's bitmap rows run bottom up: row 0 here is the top.
            cells[((95 - y) / 4) * 24 + x / 4] += 0.2126 * Double(px[p]) + 0.7152 * Double(px[p + 1]) + 0.0722 * Double(px[p + 2])
        }
    }
    let g = cells.map { String(Int(($0 / 16).rounded())) }.joined(separator: ",")
    rows.append(String(format: "[%.4f,[%@],[%@]]", t, faces.joined(separator: ","), g))
}
let name = URL(fileURLWithPath: args[1]).lastPathComponent
let json = "{\"media\":\"\(name)\",\"fps\":\(fps),\"frames\":[\n" + rows.joined(separator: ",\n") + "\n]}\n"
try json.write(toFile: args[2], atomically: true, encoding: .utf8)
print("\(rows.count) frames → \(args[2])")
