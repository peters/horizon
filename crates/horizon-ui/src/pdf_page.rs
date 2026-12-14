//! A bounded PDF page request. Only the worker sees the child process and its
//! pipes. A closed preview drops the receiver and cancels outstanding work.

mod render;

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use egui::{Color32, ColorImage, Context};
use horizon_core::sync::{FetchedPanelFile, MAX_PANEL_FILE_BYTES};
use horizon_core::{BackgroundWork, WorkSource};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{Semaphore, oneshot};

const MODE: &str = "--internal-pdf-page";
const MAX_SIDE: u16 = 2560;
const TIME_LIMIT: Duration = Duration::from_secs(8);

// Pick once per page. Keeping the same texture through a resize avoids repeated decodes.
fn texture_side(window_pixels: f32, limit: usize) -> Option<u16> {
    let desired = if window_pixels <= 1600.0 { 2048 } else { MAX_SIDE };
    u16::try_from(limit.min(usize::from(desired)))
        .ok()
        .filter(|&side| side > 0)
}

pub(crate) fn run_if_requested() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == MODE) && args.next().is_none() {
        render::run();
    }
}

pub(crate) struct Page {
    pub count: u32,
    pub size: [u32; 2],
    pub image: ColorImage,
}

pub(crate) type PendingPage = oneshot::Receiver<Option<Page>>;

#[derive(Default)]
pub(crate) struct Renderer {
    work: BackgroundWork,
}

impl Renderer {
    pub(crate) fn request(
        &self,
        file: Arc<FetchedPanelFile>,
        index: u32,
        ctx: &Context,
        viewport: egui::ViewportId,
    ) -> Option<PendingPage> {
        let side = ctx.input_for(viewport, |i| {
            let pixels = i.content_rect().size().max_elem() * i.pixels_per_point();
            texture_side(pixels, i.max_texture_side)
        })?;
        if file.bytes.len() as u64 > MAX_PANEL_FILE_BYTES {
            return None;
        }
        let (mut send, receive) = oneshot::channel();
        let wake = ctx.clone();
        self.work
            .spawn(WorkSource::Sync, "pdf-page", move |ticket| {
                let page = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()
                    .and_then(|runtime| runtime.block_on(request(&file.bytes, index, side, &mut send)));
                ticket.finish(
                    || send.send(page).is_ok(),
                    || {
                        wake.request_repaint_of(viewport);
                        if viewport != egui::ViewportId::ROOT {
                            wake.request_repaint_of(egui::ViewportId::ROOT);
                        }
                    },
                );
            })
            .ok()?;
        Some(receive)
    }
}

async fn request(bytes: &[u8], index: u32, side: u16, send: &mut oneshot::Sender<Option<Page>>) -> Option<Page> {
    // Limit the whole process to one decoder even if another window opens as a preview closes.
    static SLOT: Semaphore = Semaphore::const_new(1);
    let _slot = tokio::select! {
        biased;
        () = send.closed() => return None,
        permit = SLOT.acquire() => permit.ok()?,
    };
    let mut child = Command::new(std::env::current_exe().ok()?)
        .arg(MODE)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let result = tokio::select! {
        () = send.closed() => None,
        page = tokio::time::timeout(TIME_LIMIT, exchange(&mut child, bytes, index, side)) => page.ok().flatten(),
    };
    if result.is_none() {
        let _ = child.kill().await;
    }
    result
}

async fn exchange(child: &mut Child, bytes: &[u8], index: u32, side: u16) -> Option<Page> {
    let mut input = child.stdin.take()?;
    input.write_u32_le(index).await.ok()?;
    input.write_u16_le(side).await.ok()?;
    input.write_all(bytes).await.ok()?;
    drop(input);
    let page = read_page(child.stdout.take()?, index, side).await?;
    child.wait().await.ok()?.success().then_some(page)
}

async fn read_page(mut pipe: impl AsyncRead + Unpin, index: u32, side: u16) -> Option<Page> {
    let count = pipe.read_u32_le().await.ok()?;
    let width = pipe.read_u16_le().await.ok()?;
    let height = pipe.read_u16_le().await.ok()?;
    if index >= count || width.min(height) == 0 || width.max(height) > side {
        return None;
    }
    let resolution = [width, height].map(usize::from);
    let mut pixels = vec![Color32::TRANSPARENT; resolution[0] * resolution[1]];
    pipe.read_exact(bytemuck::cast_slice_mut(&mut pixels)).await.ok()?;
    if pipe.read(&mut [0]).await.ok()? != 0 {
        return None;
    }
    Some(Page {
        count,
        size: [width, height].map(u32::from),
        image: ColorImage::new(resolution, pixels),
    })
}

#[cfg(test)]
mod tests {
    use super::{MAX_SIDE, read_page, texture_side};

    #[test]
    fn sync_pdf_page_limits_the_raster_to_the_display_and_device() {
        assert_eq!(texture_side(1360.0, 4096), Some(2048));
        assert_eq!(texture_side(2720.0, 4096), Some(MAX_SIDE));
        assert_eq!(texture_side(2720.0, 1024), Some(1024));
        assert_eq!(texture_side(2720.0, 0), None);
    }

    fn frame(count: u32, w: u16, h: u16, bytes: &[u8]) -> Vec<u8> {
        [
            count.to_le_bytes().as_slice(),
            &w.to_le_bytes(),
            &h.to_le_bytes(),
            bytes,
        ]
        .concat()
    }

    #[tokio::test]
    async fn sync_pdf_page_checks_the_header_and_exact_pixel_count_before_display() {
        let rgba = [12, 34, 56, 255, 78, 90, 12, 255];
        let good = frame(3, 1, 2, &rgba);
        let page = read_page(&good[..], 2, 2).await.expect("third page");
        assert_eq!(page.image.resolution(), [1, 2]);
        assert_eq!(page.image.pixels()[0].to_array(), [12, 34, 56, 255]);
        assert_eq!(page.count, 3);
        assert!(read_page(&good[..], 3, 2).await.is_none());
        assert!(read_page(&good[..], 0, 1).await.is_none());
        for malformed in [
            frame(0, 1, 2, &rgba),
            frame(1, 0, 1, &[]),
            frame(1, 1, 2, &rgba[..5]),
            frame(1, 1, 1, &rgba),
            frame(1, MAX_SIDE + 1, 1, &[]),
            vec![0, 0],
        ] {
            assert!(read_page(&malformed[..], 0, MAX_SIDE).await.is_none());
        }
    }
}
