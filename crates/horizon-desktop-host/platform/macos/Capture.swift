import CoreGraphics
import ScreenCaptureKit

final class Capture: NSObject, CaptureDriver, SCStreamDelegate, SCStreamOutput {
    private let filter: SCContentFilter
    private let display: CGDirectDisplayID
    private let geometry: Geometry
    private var stream: SCStream?
    private let stop: () -> Void
    private lazy var frames = Frames(size: geometry, video: video, delivered: { [weak self] in
        self?.session.delivered()
    }, failed: stop)
    private let primaryOnly: Bool
    private let control: Bool
    private let video: Bool
    private(set) lazy var session = Session(driver: self, controls: control
        ? Controls(geometry: geometry, send: Events().send) : nil)

    init?(selection: SCContentFilter, control: Bool, video: Bool, primaryOnly: Bool, stop: @escaping () -> Void) {
        guard selection.style == .display, selection.includedDisplays.count == 1,
              let id = selection.includedDisplays.first?.displayID,
              let geometry = Geometry(bounds: CGDisplayBounds(id), scale: CGFloat(selection.pointPixelScale), video: video)
        else { return nil }
        self.primaryOnly = primaryOnly
        self.display = id
        self.geometry = geometry
        self.filter = selection
        self.stop = stop
        self.control = control
        self.video = video
    }

    var valid: Bool {
        (!primaryOnly || (display == CGMainDisplayID() && CGDisplayIsInMirrorSet(display) == 0))
            && CGDisplayIsActive(display) != 0 && CGDisplayBounds(display) == geometry.bounds
    }

    func ready() {
        frames.ready(control: control)
    }

    func setJPEGOnly(_ enabled: Bool) {
        frames.jpegOnly = enabled
    }

    func paused(_ count: Int) {
        frames.paused(count)
    }

    func setRate(_ rate: Int, completion: @escaping () -> Void) {
        let finished: (Error?) -> Void = { error in
            DispatchQueue.main.async {
                if error != nil { self.stop() } else { completion() }
            }
        }
        if rate == 0 {
            let previous = stream
            stream = nil
            previous?.stopCapture(completionHandler: finished)
            return
        }
        let config = SCStreamConfiguration()
        config.width = geometry.width
        config.height = geometry.height
        config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(rate))
        config.pixelFormat = kCVPixelFormatType_32BGRA
        config.showsCursor = true
        config.capturesAudio = false
        config.queueDepth = 5
        if let stream {
            stream.updateConfiguration(config, completionHandler: finished)
        } else {
            let next = SCStream(filter: filter, configuration: config, delegate: self)
            do {
                try next.addStreamOutput(self, type: .screen, sampleHandlerQueue: .main)
                stream = next
                next.startCapture(completionHandler: finished)
            } catch {
                stop()
            }
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        DispatchQueue.main.async { self.stop() }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer,
                of type: SCStreamOutputType) {
        guard type == .screen, stream === self.stream, session.wantsFrame else { return }
        if primaryOnly && !valid { return stop() }
        guard let attachments = CMSampleBufferGetSampleAttachmentsArray(
            sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let value = attachments.first?[.status] as? Int,
              let status = SCFrameStatus(rawValue: value) else { return stop() }
        switch status {
        case .idle, .started: return
        case .complete:
            guard let image = sample.imageBuffer else { return stop() }
            frames.offer(image)
        default:
            stop()
        }
    }
}
