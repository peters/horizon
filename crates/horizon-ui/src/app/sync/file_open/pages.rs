//! Page selection for one opened PDF. The previous page stays visible until
//! its replacement is available. The file actions always use the original.

use std::sync::Arc;

use egui::Context;
use tokio::sync::oneshot::error::TryRecvError;

use super::{FileKind, PictureView, ReadyFile};
use crate::pdf_page::{PendingPage, Renderer};

#[derive(Default)]
pub(super) struct Pages {
    pub(super) index: u32,
    pub(super) count: u32,
    pub(super) label: String,
    pending: Option<(u32, PendingPage)>,
}

impl Pages {
    pub(super) fn loading(&self) -> bool {
        self.pending.is_some()
    }

    fn wait_for(&mut self, index: u32, result: PendingPage) {
        self.label = format!("Loading {}…", index + 1);
        self.pending = Some((index, result));
    }
}

impl ReadyFile {
    pub(super) fn request_page(&mut self, index: u32, renderer: &Renderer, ctx: &Context, viewport: egui::ViewportId) {
        if self.kind != FileKind::Pdf || self.pages.loading() || index >= self.pages.count.max(1) {
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        if let Some(result) = renderer.request(Arc::clone(file), index, ctx, viewport) {
            self.pages.wait_for(index, result);
        } else {
            self.set_page(index, None);
        }
    }

    pub(super) fn poll_page(&mut self) {
        let Some((index, pending)) = &mut self.pages.pending else {
            return;
        };
        let page = match pending.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => None,
            Ok(page) => page,
        };
        let index = *index;
        self.pages.pending = None;
        self.set_page(index, page);
    }

    fn set_page(&mut self, index: u32, page: Option<crate::pdf_page::Page>) {
        self.texture = None;
        self.view = PictureView::default();
        self.pages.index = index;
        self.picture_size = page.as_ref().map(|page| page.size);
        self.picture = page.map(|page| {
            self.pages.count = page.count;
            page.image
        });
        self.pages.label = format!("{} / {}", index + 1, self.pages.count);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use egui::{Color32, ColorImage, Context, Event, Key, RawInput, TextureOptions, ViewportId};
    use horizon_core::PanelId;
    use horizon_core::sync::{FetchedPanelFile, SyncDeviceRole};
    use tokio::sync::oneshot;

    use super::super::window::{self, Action};
    use super::super::{Preview, PreviewOrigin, PreviewState, prepare};
    use super::ReadyFile;
    use crate::app::sync::file_upload::tests::{mirror_agent_panel, stub_subscriber};
    use crate::app::test_support::test_app;
    use crate::pdf_page::Page;
    use crate::screenshot::PrivatePngStore;
    use crate::test_egui::DiscardTextures;

    fn page([width, height]: [u16; 2]) -> Page {
        Page {
            count: 3,
            size: [width, height].map(u32::from),
            image: ColorImage::filled([width, height].map(usize::from), Color32::WHITE),
        }
    }

    fn document(store: &PrivatePngStore) -> ReadyFile {
        let file = FetchedPanelFile {
            node_id: "home".into(),
            panel_id: "panel".into(),
            path: "/tmp/guide.pdf".into(),
            media_type: "application/pdf".into(),
            bytes: b"%PDF-1.6\nsynthetic".to_vec(),
        };
        ReadyFile::new(prepare(store, file, "guide.pdf", 1024).expect("private file"))
    }

    fn preview(file: ReadyFile, panel_id: PanelId) -> Preview {
        let now = Instant::now();
        Preview {
            origin: PreviewOrigin::HomeFile,
            panel_id,
            name: "guide.pdf".into(),
            home_path: "/tmp/guide.pdf".into(),
            state: PreviewState::Ready(Box::new(file)),
            copied: false,
            viewport: ViewportId::ROOT,
            opened: now,
            drawn: now,
        }
    }

    fn key_action(file: ReadyFile, key: Key) -> Option<Action> {
        let mut preview = preview(file, PanelId(1));
        let mut action = None;
        let mut input = RawInput::default();
        input.events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = Context::default()
            .run_ui(input, |ui| {
                action = window::show(ui.ctx(), &mut preview).or(action);
            })
            .discard_textures();
        action
    }

    #[test]
    fn sync_pdf_page_keys_stop_at_edges_wait_for_the_decoder_and_recover_after_a_failure() {
        let store = PrivatePngStore::new("pdf-page-keys-", 1);
        let at = |index| {
            let mut file = document(&store);
            file.set_page(index, Some(page([8, 6])));
            file
        };
        assert_eq!(key_action(at(0), Key::PageUp), None);
        assert_eq!(key_action(at(0), Key::PageDown), Some(Action::Page(1)));
        assert_eq!(key_action(at(2), Key::PageDown), None);
        let mut failed = at(1);
        failed.set_page(2, None);
        assert_eq!(key_action(failed, Key::PageUp), Some(Action::Page(1)));
        let mut loading = at(1);
        let (_send, receive) = oneshot::channel();
        loading.pages.wait_for(2, receive);
        assert_eq!(key_action(loading, Key::PageUp), None);
    }

    #[test]
    fn sync_pdf_page_keeps_the_document_and_page_turns_when_the_source_panel_closes() {
        let (tmp, mut app) = test_app();
        let ctx = Context::default();
        app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
        let panel = mirror_agent_panel(&mut app, "studio");
        let file = document(&app.sync.file_opens.files);
        app.sync.file_opens.preview = Some(preview(file, panel));

        for index in 0..2 {
            let (send, receive) = oneshot::channel();
            let preview = app.sync.file_opens.preview.as_mut().expect("open preview");
            let PreviewState::Ready(ready) = &mut preview.state else {
                panic!("expected a local PDF");
            };
            ready.pages.wait_for(index, receive);
            if index == 0 {
                app.board.close_panel(panel);
            }
            assert!(app.board.panel(panel).is_none());
            app.advance_mirror_file_opens(&ctx);
            assert!(send.send(Some(page([8, 6]))).is_ok());
            let _ = ctx
                .run_ui(RawInput::default(), |ui| app.render_home_file_preview(ui.ctx()))
                .discard_textures();
            let preview = app.sync.file_opens.preview.as_ref().expect("still open");
            let PreviewState::Ready(ready) = &preview.state else {
                panic!("expected a local PDF");
            };
            assert_eq!((ready.pages.index, ready.pages.count), (index, 3));
            assert_eq!(std::fs::read(&ready.local).expect("original"), b"%PDF-1.6\nsynthetic");
        }
    }

    #[test]
    fn sync_pdf_page_keeps_one_page_until_replaced_and_cancels_on_close() {
        let store = PrivatePngStore::new("pdf-page-test-", 1);
        let mut ready = document(&store);
        let ctx = Context::default();
        ready.set_page(0, Some(page([3, 5])));
        let texture = ctx.load_texture(
            "page",
            ready.picture.take().expect("first page"),
            TextureOptions::LINEAR,
        );
        let id = texture.id();
        ready.texture = Some(texture);
        let (send, receive) = oneshot::channel();
        ready.pages.wait_for(1, receive);
        ready.poll_page();
        assert_eq!(ready.pages.label, "Loading 2…");
        assert!(ready.pages.loading());
        assert_eq!(ready.texture.as_ref().map(egui::TextureHandle::id), Some(id));
        assert_eq!(ready.picture_size, Some([3, 5]));
        assert!(send.send(Some(page([5, 3]))).is_ok());
        ready.poll_page();
        assert_eq!((ready.pages.index, ready.pages.count), (1, 3));
        assert!(!ready.pages.loading());
        assert_eq!(ready.pages.label, "2 / 3");
        assert!(ready.texture.is_none());
        assert_eq!(ready.picture_size, Some([5, 3]));
        assert!(ready.picture.is_some());

        let (send, receive) = oneshot::channel();
        ready.pages.wait_for(2, receive);
        drop(send);
        ready.poll_page();
        assert_eq!((ready.pages.index, ready.pages.count), (2, 3));
        assert!(ready.picture.is_none() && ready.picture_size.is_none());
        assert_eq!(
            std::fs::read(&ready.local).expect("original file"),
            b"%PDF-1.6\nsynthetic"
        );

        let (send, receive) = oneshot::channel();
        ready.pages.wait_for(1, receive);
        drop(ready);
        assert!(send.is_closed());
    }
}
