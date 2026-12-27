//! Shared memory owned by the capture worker. Only read it after the compositor signals Ready.
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_shm::Format, wl_shm::WlShm};

use super::{CaptureError, State};
use crate::{Frame, MAX_HEIGHT, MAX_WIDTH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    format: Format,
    width: u32,
    height: u32,
    stride: u32,
}

impl Layout {
    pub(super) fn new(format: Format, width: u32, height: u32, stride: u32) -> Result<Self, CaptureError> {
        if !matches!(
            format,
            Format::Argb8888 | Format::Xrgb8888 | Format::Abgr8888 | Format::Xbgr8888
        ) {
            return Err(CaptureError::UnsupportedFormat);
        }
        // Bound row padding too. The pool size and buffer dimensions must fit signed Wayland arguments.
        if !(1..=MAX_WIDTH).contains(&width)
            || !(1..=MAX_HEIGHT).contains(&height)
            || !(width * 4..=MAX_WIDTH * 4 + 4096).contains(&stride)
            || !stride.is_multiple_of(4)
        {
            return Err(CaptureError::InvalidLayout);
        }
        Ok(Self {
            format,
            width,
            height,
            stride,
        })
    }

    fn len(self) -> usize {
        self.stride as usize * self.height as usize
    }

    fn unpack(self, bytes: &mut Vec<u8>, inverted: bool) -> Result<(), CaptureError> {
        if bytes.len() != self.len() {
            return Err(CaptureError::InvalidLayout);
        }
        let row = self.width as usize * 4;
        let stride = self.stride as usize;
        if stride != row {
            for y in 1..self.height as usize {
                bytes.copy_within(y * stride..y * stride + row, y * row);
            }
            bytes.truncate(row * self.height as usize);
        }
        if inverted {
            let (top, bottom) = bytes.split_at_mut(self.height as usize / 2 * row);
            for (above, below) in top.chunks_exact_mut(row).zip(bottom.rchunks_exact_mut(row)) {
                above.swap_with_slice(below);
            }
        }
        if matches!(self.format, Format::Argb8888 | Format::Xrgb8888) {
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
        } else {
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
        }
        Ok(())
    }
}

pub(super) struct SharedBuffer {
    layout: Layout,
    file: File,
    buffer: WlBuffer,
}

impl SharedBuffer {
    pub(super) fn new(layout: Layout, shm: &WlShm, queue: &QueueHandle<State>) -> Result<Self, CaptureError> {
        let file = File::from(memfd_create("desktop-frame", MemfdFlags::CLOEXEC).map_err(io::Error::from)?);
        let size = i32::try_from(layout.len()).map_err(|_| CaptureError::InvalidLayout)?;
        let width = i32::try_from(layout.width).map_err(|_| CaptureError::InvalidLayout)?;
        let height = i32::try_from(layout.height).map_err(|_| CaptureError::InvalidLayout)?;
        let stride = i32::try_from(layout.stride).map_err(|_| CaptureError::InvalidLayout)?;
        file.set_len(layout.len() as u64)?;
        let pool = shm.create_pool(file.as_fd(), size, queue, ());
        let buffer = pool.create_buffer(0, width, height, stride, layout.format, queue, ());
        pool.destroy();
        Ok(Self { layout, file, buffer })
    }

    pub(super) fn matches(&self, layout: Layout) -> bool {
        self.layout == layout
    }

    pub(super) fn buffer(&self) -> &WlBuffer {
        &self.buffer
    }

    pub(super) fn read(&self, inverted: bool) -> Result<Frame, CaptureError> {
        let mut bytes = vec![0; self.layout.len()];
        self.file.read_exact_at(&mut bytes, 0)?;
        self.layout.unpack(&mut bytes, inverted)?;
        Frame::new(self.layout.width, self.layout.height, bytes).ok_or(CaptureError::InvalidLayout)
    }
}

impl Drop for SharedBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_inverted_bgrx_rows_produce_packed_opaque_rgba() -> Result<(), CaptureError> {
        let layout = Layout::new(Format::Xrgb8888, 1, 3, 8)?;
        let mut bytes = vec![1, 2, 3, 0, 0, 0, 0, 0, 4, 5, 6, 8, 0, 0, 0, 0, 7, 8, 9, 0, 0, 0, 0, 0];
        layout.unpack(&mut bytes, true)?;
        assert_eq!(bytes, [9, 8, 7, 255, 6, 5, 4, 255, 3, 2, 1, 255]);
        Ok(())
    }

    #[test]
    fn rgbx_preserves_color_order_and_sets_alpha() -> Result<(), CaptureError> {
        for format in [Format::Abgr8888, Format::Xbgr8888] {
            let mut bytes = vec![3, 5, 7, 11, 13, 17, 19, 23];
            Layout::new(format, 2, 1, 8)?.unpack(&mut bytes, false)?;
            assert_eq!(bytes, [3, 5, 7, 255, 13, 17, 19, 255]);
        }
        Ok(())
    }

    #[test]
    fn invalid_formats_and_sizes_are_rejected_before_copy() -> Result<(), CaptureError> {
        let format = Format::Argb8888;
        assert!(Layout::new(Format::Rgb565, 1, 1, 4).is_err());
        assert!(Layout::new(format, 0, 1, 4).is_err());
        assert!(Layout::new(format, u32::MAX, 1, 4).is_err());
        assert!(Layout::new(format, 2, 1, 4).is_err());
        assert!(Layout::new(format, 1, MAX_HEIGHT + 1, 4).is_err());
        assert!(Layout::new(format, 1, 1, u32::MAX - 3).is_err());
        assert!(Layout::new(format, 1, 1, 4)?.unpack(&mut vec![1], false).is_err());
        Ok(())
    }
}
