// The text burned into a rendered video at given times, for the scorer's captions-in-the-file check: Vision's text
// recognition on the exact frame at each time. Each line found: its text, its box (fractions of the upright frame from
// the top left) and its confidence. With no times, only the video's size and duration.
//
//     swift captionread.swift <video> <out.json> <times.json>      (times.json: [seconds, ...])
import AVFoundation
import CoreImage
import Foundation
import Vision

let args = CommandLine.arguments
guard args.count >= 4 else {
    FileHandle.standardError.write("usage: captionread.swift <video> <out.json> <times.json>\n".data(using: .utf8)!)
    exit(2)
}
let times = (try JSONSerialization.jsonObject(with: Data(contentsOf: URL(fileURLWithPath: args[3]))) as? [Double]) ?? []
let asset = AVURLAsset(url: URL(fileURLWithPath: args[1]))
let generator = AVAssetImageGenerator(asset: asset)
generator.appliesPreferredTrackTransform = true
generator.requestedTimeToleranceBefore = .zero
generator.requestedTimeToleranceAfter = .zero
var size = CGSize.zero
var duration = 0.0
let loaded = DispatchSemaphore(value: 0)
Task {
    duration = (try? await asset.load(.duration)).map(CMTimeGetSeconds) ?? 0
    if let track = try? await asset.loadTracks(withMediaType: .video).first,
       let natural = try? await track.load(.naturalSize), let t = try? await track.load(.preferredTransform) {
        let r = CGRect(origin: .zero, size: natural).applying(t)
        size = CGSize(width: abs(r.width), height: abs(r.height))
    }
    loaded.signal()
}
loaded.wait()
var rows: [String] = []
func quoted(_ s: String) -> String {
    let data = try! JSONSerialization.data(withJSONObject: [s])
    let text = String(data: data, encoding: .utf8)!
    return String(text.dropFirst().dropLast())
}
for t in times {
    let sem = DispatchSemaphore(value: 0)
    var image: CGImage?
    generator.generateCGImageAsynchronously(for: CMTime(seconds: t, preferredTimescale: 60000)) { cg, _, _ in
        image = cg
        sem.signal()
    }
    sem.wait()
    guard let image else {
        rows.append(String(format: "[%.4f,null]", t))
        continue
    }
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.usesLanguageCorrection = false
    var lines: [String] = []
    if (try? VNImageRequestHandler(cgImage: image, options: [:]).perform([request])) != nil {
        for o in request.results ?? [] {
            guard let best = o.topCandidates(1).first else { continue }
            // Vision's origin is the bottom left.
            let b = o.boundingBox
            lines.append(String(format: "[%@,%.4f,%.4f,%.4f,%.4f,%.3f]", quoted(best.string), b.minX, 1 - b.maxY, b.maxX, 1 - b.minY, best.confidence))
        }
    }
    rows.append(String(format: "[%.4f,[%@]]", t, lines.joined(separator: ",")))
}
let name = URL(fileURLWithPath: args[1]).lastPathComponent
let json = "{\"media\":\(quoted(name)),\"w\":\(Int(size.width)),\"h\":\(Int(size.height)),\"duration\":\(duration),\"frames\":[\n" + rows.joined(separator: ",\n") + "\n]}\n"
try json.write(toFile: args[2], atomically: true, encoding: .utf8)
print("\(rows.count) frames → \(args[2])")
