import Accelerate
import CoreVideo
import Foundation

func rgba(_ buffer: CVPixelBuffer, for size: Geometry) -> Data? {
    guard CVPixelBufferGetWidth(buffer) == size.width, CVPixelBufferGetHeight(buffer) == size.height,
          CVPixelBufferGetPixelFormatType(buffer) == kCVPixelFormatType_32BGRA,
          CVPixelBufferLockBaseAddress(buffer, .readOnly) == kCVReturnSuccess else { return nil }
    defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
    guard let base = CVPixelBufferGetBaseAddress(buffer) else { return nil }
    let stride = size.width * 4
    var source = vImage_Buffer(data: base, height: UInt(size.height), width: UInt(size.width),
                               rowBytes: CVPixelBufferGetBytesPerRow(buffer))
    var bytes = Data(count: size.height * stride)
    let status = bytes.withUnsafeMutableBytes { destination in
        var output = vImage_Buffer(data: destination.baseAddress, height: source.height,
                                   width: source.width, rowBytes: stride)
        return vImagePermuteChannels_ARGB8888(&source, &output, [2, 1, 0, 3], 0)
    }
    return status == kvImageNoError ? bytes : nil
}

struct FramePacket {
    let header: String
    let bytes: Data

    init?(_ image: CVPixelBuffer, size: Geometry, codec: VideoEncoder?) {
        let dimensions = "\(size.width) \(size.height)"
        if let video = codec?.encode(image) {
            header = "H264 \(dimensions) \(video.count)\n"
            bytes = video
        } else {
            guard let pixels = rgba(image, for: size) else { return nil }
            header = "FRAME \(dimensions)\n"
            bytes = pixels
        }
    }
}

// Schedule the conversion and the pipe write together. Slow subscribers can
// retain one pending surface. The main queue stays available for local stop.
final class Frames {
    private let queue = DispatchQueue(label: "horizon.desktop.frames")
    private var writing = false
    private var pending: CVPixelBuffer?
    private var generation: UInt64 = 0
    private let size: Geometry
    private let encoder: VideoEncoder?
    var jpegOnly = false
    private let delivered: () -> Void
    private let failed: () -> Void

    init(size: Geometry, video: Bool = false, delivered: @escaping () -> Void, failed: @escaping () -> Void) {
        self.size = size
        self.encoder = video ? VideoEncoder() : nil
        self.delivered = delivered
        self.failed = failed
    }

    func ready(control: Bool) {
        line(control ? "READY control\n" : "READY view\n")
    }

    func paused(_ count: Int) {
        generation &+= 1
        pending = nil
        if let encoder { queue.async { encoder.reset() } }
        line(String(repeating: "PAUSED\n", count: count))
    }

    private func line(_ value: String) {
        queue.async {
            do {
                try FileHandle.standardOutput.write(contentsOf: Data(value.utf8))
            } catch {
                DispatchQueue.main.async { self.failed() }
            }
        }
    }

    func offer(_ image: CVPixelBuffer) {
        guard !writing else {
            pending = image
            return
        }
        guard CVPixelBufferGetWidth(image) == size.width, CVPixelBufferGetHeight(image) == size.height,
              CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_32BGRA else { return failed() }
        writing = true
        let current = generation
        let codec = jpegOnly ? nil : encoder
        queue.async {
            guard let packet = FramePacket(image, size: self.size, codec: codec) else {
                DispatchQueue.main.async { self.failed() }
                return
            }
            do {
                try FileHandle.standardOutput.write(contentsOf: Data(packet.header.utf8))
                try FileHandle.standardOutput.write(contentsOf: packet.bytes)
                DispatchQueue.main.async {
                    self.writing = false
                    if self.generation == current { self.delivered() }
                    if let image = self.pending {
                        self.pending = nil
                        self.offer(image)
                    }
                }
            } catch {
                DispatchQueue.main.async { self.failed() }
            }
        }
    }
}
