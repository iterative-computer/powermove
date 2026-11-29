// make <out.mov> <al|al2> <prores|hevc>: a 64x32 two-frame movie of 18 % grey in Apple Log (Y' 492 of 10-bit video range,
// Apple Log's code 0.4883), tagged as AVFoundation documents Apple Log (BT.2020 primaries, the Apple Log identifier) or
// Apple Log 2 (no primaries or transfer, the Apple Log 2 identifier), matrix BT.2020. The identifier lands in the sample
// description's `logs` atom.
import AVFoundation

let a = CommandLine.arguments
let url = URL(fileURLWithPath: a[1]), al2 = a[2] == "al2", hevc = a[3] == "hevc"
try? FileManager.default.removeItem(at: url)
let w = 64, h = 32
var colour: [String: Any] = [
  AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_2020,
  AVVideoLogTransferFunctionKey: al2 ? AVVideoLogTransferFunction_AppleLog2 : AVVideoLogTransferFunction_AppleLog,
]
if !al2 { colour[AVVideoColorPrimariesKey] = AVVideoColorPrimaries_ITU_R_2020 }
let writer = try! AVAssetWriter(outputURL: url, fileType: .mov)
let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
  AVVideoCodecKey: hevc ? AVVideoCodecType.hevc : AVVideoCodecType.proRes422HQ,
  AVVideoWidthKey: w, AVVideoHeightKey: h, AVVideoColorPropertiesKey: colour,
])
let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: nil)
writer.add(input)
writer.startWriting()
writer.startSession(atSourceTime: .zero)
var pb: CVPixelBuffer?
CVPixelBufferCreate(nil, w, h, kCVPixelFormatType_422YpCbCr10BiPlanarVideoRange,
                    [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &pb)
CVPixelBufferLockBaseAddress(pb!, [])
for (plane, value) in [(0, UInt16(492)), (1, UInt16(512))] {
  let base = CVPixelBufferGetBaseAddressOfPlane(pb!, plane)!, bpr = CVPixelBufferGetBytesPerRowOfPlane(pb!, plane)
  for y in 0..<CVPixelBufferGetHeightOfPlane(pb!, plane) {
    let row = (base + y * bpr).assumingMemoryBound(to: UInt16.self)
    for x in 0..<(bpr / 2) { row[x] = value << 6 }
  }
}
CVPixelBufferUnlockBaseAddress(pb!, [])
if !al2 { CVBufferSetAttachment(pb!, kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_2020, .shouldPropagate) }
CVBufferSetAttachment(pb!, kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_2020, .shouldPropagate)
CVBufferSetAttachment(pb!, kCVImageBufferLogTransferFunctionKey,
                      al2 ? kCVImageBufferLogTransferFunction_AppleLog2 : kCVImageBufferLogTransferFunction_AppleLog, .shouldPropagate)
for i in 0..<2 {
  while !input.isReadyForMoreMediaData { usleep(1000) }
  adaptor.append(pb!, withPresentationTime: CMTime(value: CMTimeValue(i), timescale: 30))
}
input.markAsFinished()
let done = DispatchSemaphore(value: 0)
writer.finishWriting { done.signal() }
done.wait()
guard writer.status == .completed else { print("failed", writer.error as Any); exit(1) }
