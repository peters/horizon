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

// Schedule the conversion and the pipe write together. Slow subscribers can
// retain one pending surface. The main queue stays available for local stop.
final class Frames {
    private let queue = DispatchQueue(label: "horizon.desktop.frames")
    private var writing = false
    private var pending: CVPixelBuffer?
    private var generation: UInt64 = 0
    private let size: Geometry
    private let delivered: () -> Void
    private let failed: () -> Void

    init(size: Geometry, delivered: @escaping () -> Void, failed: @escaping () -> Void) {
        self.size = size
        self.delivered = delivered
        self.failed = failed
    }

    func ready(control: Bool) {
        line(control ? "READY control\n" : "READY view\n")
    }

    func paused(_ count: Int) {
        generation &+= 1
        pending = nil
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
        writing = true
        let current = generation
        queue.async {
            guard let bytes = rgba(image, for: self.size) else {
                DispatchQueue.main.async { self.failed() }
                return
            }
            let header = "FRAME \(self.size.width) \(self.size.height)\n"
            do {
                try FileHandle.standardOutput.write(contentsOf: Data(header.utf8))
                try FileHandle.standardOutput.write(contentsOf: bytes)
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
