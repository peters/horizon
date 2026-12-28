import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

// One sample is in flight on the frame writer's serial queue. The main queue
// keeps accepting input and replaces any pending raw surface during the encode.
final class VideoEncoder {
    static let maxBytes = 512 * 1024
    private var session: VTCompressionSession?
    private var failed = false

    deinit { reset() }

    func reset() {
        if let session { VTCompressionSessionInvalidate(session) }
        session = nil
        failed = false
    }

    private func start(_ width: Int, _ height: Int) -> Bool {
        guard width >= 2, height >= 2, width <= 1920, height <= 1080,
              width.isMultiple(of: 2), height.isMultiple(of: 2) else { return false }
        let spec = [kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true,
                    kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true] as CFDictionary
        guard VTCompressionSessionCreate(
            allocator: nil, width: Int32(width), height: Int32(height), codecType: kCMVideoCodecType_H264,
            encoderSpecification: spec, imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &session) == noErr,
              let session else { return false }
        let properties: [CFString: Any] = [
            kVTCompressionPropertyKey_RealTime: true,
            kVTCompressionPropertyKey_AllowFrameReordering: false,
            kVTCompressionPropertyKey_AverageBitRate: 4_000_000,
            kVTCompressionPropertyKey_ExpectedFrameRate: 30,
            kVTCompressionPropertyKey_MaxKeyFrameInterval: 30,
            kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: 1.0,
        ]
        return VTSessionSetProperties(session, propertyDictionary: properties as CFDictionary) == noErr
            && VTCompressionSessionPrepareToEncodeFrames(session) == noErr
    }

    private final class Result {
        let done = DispatchSemaphore(value: 0)
        var bytes: Data?
    }

    func encode(_ image: CVPixelBuffer) -> Data? {
        guard !failed else { return nil }
        let first = session == nil
        if let data = submit(image, first: first) { return data }
        // Never send a delta after a lost frame. Use raw frames until the next watch.
        reset()
        failed = true
        return nil
    }

    private func submit(_ image: CVPixelBuffer, first: Bool) -> Data? {
        guard !first || start(CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image)),
              let session else { return nil }
        let result = Result()
        let properties = first ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        let status = VTCompressionSessionEncodeFrame(
            session, imageBuffer: image, presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()),
            duration: .invalid, frameProperties: properties, infoFlagsOut: nil
        ) { status, flags, sample in
            defer { result.done.signal() }
            guard status == noErr, !flags.contains(.frameDropped), let sample else { return }
            result.bytes = Self.accessUnit(sample, first: first)
        }
        guard status == noErr,
              result.done.wait(timeout: .now() + .milliseconds(first ? 1000 : 250)) == .success
        else { return nil }
        return result.bytes
    }

    private static func accessUnit(_ sample: CMSampleBuffer, first: Bool) -> Data? {
        guard CMSampleBufferGetNumSamples(sample) == 1, let format = sample.formatDescription,
              let block = sample.dataBuffer else { return nil }
        let size = CMBlockBufferGetDataLength(block)
        guard (5...maxBytes).contains(size) else { return nil }
        var packet = Data(count: size)
        let copied = packet.withUnsafeMutableBytes { bytes in
            CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: size, destination: bytes.baseAddress!)
        }
        guard copied == noErr, let idr = toAnnexB(&packet) else { return nil }
        guard idr else { return first ? nil : packet }
        var data = Data()
        for index in 0..<2 {
            var bytes: UnsafePointer<UInt8>?
            var length = 0
            var header: Int32 = 0
            guard CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format, parameterSetIndex: index, parameterSetPointerOut: &bytes,
                parameterSetSizeOut: &length, parameterSetCountOut: nil,
                nalUnitHeaderLengthOut: &header) == noErr,
                  header == 4, let bytes, length > 0, length <= maxBytes - size - data.count - 4,
                  bytes[0] & 31 == (index == 0 ? 7 : 8) else { return nil }
            data.append(contentsOf: [0, 0, 0, 1])
            data.append(bytes, count: length)
        }
        data.append(packet)
        return data
    }

    // VideoToolbox uses big-endian four-byte NAL lengths. Replace them in-place.
    static func toAnnexB(_ data: inout Data) -> Bool? {
        var offset = data.startIndex
        var idr: Bool?
        while offset < data.endIndex {
            guard data.endIndex - offset >= 5 else { return nil }
            let start = offset + 4
            let length = data[offset..<start].reduce(0) { ($0 << 8) | Int($1) }
            guard length > 0, length <= data.endIndex - start else { return nil }
            let kind = data[start] & 31
            if kind == 1 || kind == 5 {
                if let idr, idr != (kind == 5) { return nil }
                idr = kind == 5
            }
            data.replaceSubrange(offset..<start, with: [0, 0, 0, 1])
            offset = start + length
        }
        return idr
    }
}
