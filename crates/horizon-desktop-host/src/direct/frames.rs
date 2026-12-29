//! Wake the socket thread on capture. A blocked viewer can retain at most one
//! waiting access unit. The native source discards superseded *raw* pictures.
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, SyncSender};

use crate::bridge::{Output, Picture};

pub(super) enum Frame {
    Ready,
    Paused,
    Image {
        video: bool,
        width: usize,
        height: usize,
        bytes: Vec<u8>,
    },
}

pub(super) struct Producer {
    wake: UnixStream,
    queue: SyncSender<Frame>,
}

pub(super) struct Frames {
    pub wake: UnixStream,
    queue: Receiver<Frame>,
}

pub(super) fn channel() -> io::Result<(Producer, Frames)> {
    let (a, b) = UnixStream::pair()?;
    let (tx, rx) = mpsc::sync_channel(1);
    Ok((Producer { wake: a, queue: tx }, Frames { wake: b, queue: rx }))
}

impl Producer {
    fn send(&self, msg: Frame, queued: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        self.queue.send(msg).map_err(|_| io::ErrorKind::BrokenPipe)?;
        // The viewer can acknowledge a picture as soon as the reader wakes.
        // Commit delivery after the queue accepts it and before that wake.
        queued()?;
        (&self.wake).write_all(&[1])
    }
}

impl Output for Producer {
    fn ready(&self, _: &[u8], _: &AtomicBool) -> io::Result<()> {
        self.send(Frame::Ready, || Ok(()))
    }
    fn paused(&self, _: &AtomicBool) -> io::Result<()> {
        self.send(Frame::Paused, || Ok(()))
    }
    fn picture(&self, pic: Picture<'_>, _: &AtomicBool, queued: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        self.send(
            Frame::Image {
                video: pic.video,
                width: pic.width,
                height: pic.height,
                bytes: pic.data.to_vec(),
            },
            queued,
        )
    }
}

impl Frames {
    pub fn next(&mut self) -> io::Result<Frame> {
        self.wake.read_exact(&mut [0])?;
        self.queue.try_recv().map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picture_is_committed_before_a_viewer_can_acknowledge_it() {
        for video in [false, true] {
            let (sender, mut receiver) = channel().unwrap();
            receiver.wake.set_nonblocking(true).unwrap();
            let stopped = AtomicBool::new(false);
            let pic = Picture {
                width: 2,
                height: 2,
                video,
                data: b"fixture",
            };
            let mut committed = false;
            sender
                .picture(pic, &stopped, || {
                    assert_eq!(
                        receiver.wake.read(&mut [0]).unwrap_err().kind(),
                        io::ErrorKind::WouldBlock
                    );
                    committed = true;
                    Ok(())
                })
                .unwrap();
            assert!(committed);
            assert!(matches!(receiver.next().unwrap(),Frame::Image{video: kind,..} if kind==video));
        }
    }
}
