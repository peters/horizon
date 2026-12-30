"""Optional GStreamer encoders for an approved desktop. Embedded before host.py."""

MAX_ACCESS_UNIT = 512 * 1024
# The encoder divides its bit rate by the frame rate in the caps. A lower rate must not
# give larger pictures: a slow route would then get slower at each reduction.
BUDGET_RATE = 30
# Limit the GOP to 30 pictures. Do not buffer lookahead or B frames.
VIDEO_ENCODERS = (
    ("nvh264enc", "NV12", "bitrate=4000 vbv-buffer-size=600 rc-mode=cbr gop-size=30 "
     "bframes=0 rc-lookahead=0 zerolatency=true"),
    ("vah264enc", "NV12", "bitrate=4000 rate-control=cbr key-int-max=30 b-frames=0"),
    ("vah264lpenc", "NV12", "bitrate=4000 rate-control=cbr key-int-max=30 b-frames=0"),
    ("openh264enc", "I420", "bitrate=4000000 max-bitrate=5000000 rate-control=bitrate "
     "gop-size=30 usage-type=screen complexity=low enable-frame-skip=false"),
)


def complete_picture(data, first):
    # A reset decoder needs both parameter sets before the IDR slices.
    if not data.startswith((b"\0\0\1", b"\0\0\0\1")):
        return False
    sps = pps = False
    for nal in re.finditer(rb"\x00\x00\x01(.)", data, re.DOTALL):
        kind = nal[1][0] & 31
        if kind == 7:
            sps = True
        elif kind == 8:
            pps = sps
        elif kind == 5:
            return pps
        elif kind == 1:
            return not first
    return False


class VideoEncoder:
    """Pass one raw sample at a time. Only the upstream raw appsink may drop frames."""

    def __init__(self):
        self.pipeline = self.source = self.sink = None
        self.size = None
        self.rate = 0
        self.candidates = iter(VIDEO_ENCODERS)

    def close(self):
        if self.pipeline is not None:
            self.pipeline.set_state(Gst.State.NULL)
            self.pipeline = self.source = self.sink = None

    def start(self, factory, layout, settings):
        w, h = self.size
        self.pipeline = Gst.parse_launch(
            "appsrc name=raw format=time is-live=true max-buffers=1 ! "
            f"videoconvert ! video/x-raw,format={layout} ! {factory} {settings} ! "
            "h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! "
            "appsink name=encoded sync=false async=false max-buffers=1 drop=false enable-last-sample=false")
        self.source = self.pipeline.get_by_name("raw")
        self.source.set_property("caps", Gst.Caps.from_string(
            f"video/x-raw,format=RGBA,width={w},height={h},framerate={self.rate}/1,pixel-aspect-ratio=1/1"))
        self.sink = self.pipeline.get_by_name("encoded")
        require(self.pipeline.set_state(Gst.State.PLAYING) != Gst.StateChangeReturn.FAILURE)

    def encode(self, buffer, size, rate, active):
        # Keep the picture budget and the reference chain at each lower rate. Only a
        # higher rate than the caps needs a new encoder.
        rate = max(rate, BUDGET_RATE)
        if self.size != size or rate > self.rate:
            self.close()
            self.size, self.rate = size, rate
            self.candidates = iter(VIDEO_ENCODERS)
        while active():
            first = self.pipeline is None
            try:
                if first:
                    choice = next(self.candidates, None)
                    if choice is None:
                        return None
                    if not Gst.ElementFactory.find(choice[0]):
                        continue
                    self.start(*choice)
                require(self.source.push_buffer(buffer) == Gst.FlowReturn.OK)
                deadline = time.monotonic() + (1 if first else .25)
                while active():
                    sample = self.sink.try_pull_sample(20 * Gst.MSECOND)
                    if sample is not None:
                        encoded = sample.get_buffer()
                        length = encoded.get_size()
                        require(0 < length <= MAX_ACCESS_UNIT)
                        data = encoded.extract_dup(0, length)
                        require(len(data) == length and complete_picture(data, first))
                        return data
                    require(time.monotonic() < deadline and self.pipeline.get_bus().pop_filtered(
                        Gst.MessageType.ERROR | Gst.MessageType.EOS) is None)
            except (GLib.Error, ValueError, TypeError, RuntimeError):
                # Discard this codec's reference chain. Retry the same approved sample
                # with a new encoder or let the caller send it as a raw FRAME.
                self.close()
        return None
