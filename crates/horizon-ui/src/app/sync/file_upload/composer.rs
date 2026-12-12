//! Files in the composer tray of a mirrored panel. A tile there is a file of this device, and its path names
//! nothing on the home. Horizon sends each tile to the home with the panel file upload, and a Send writes the path
//! that the home saved. A path of this device never goes to a mirrored panel from the composer.

use std::collections::HashMap;
use std::path::PathBuf;

use horizon_conversation::{AssetRef, ComposerAction, ComposerError, DocumentLimits};
use horizon_core::PanelId;
use horizon_core::sync::PanelFileUploadError;

use super::{EndedDrop, MirrorFileUploads, NOTHING_SENT, UploadJob};
use crate::app::HorizonApp;

pub(super) const FILE_READY: &str = "The file is ready. Send the message to give it to the agent.";

/// The paths on the home of the composer tiles that the home saved.
#[derive(Default)]
pub(super) struct ComposerUploads {
    /// For each mirrored panel: the path of a tile on this device, and the path that the home saved for it.
    saved: HashMap<PanelId, HashMap<String, String>>,
}

impl ComposerUploads {
    fn home_path(&self, panel_id: PanelId, asset: &str) -> Option<&String> {
        self.saved.get(&panel_id)?.get(asset)
    }

    #[cfg(test)]
    pub(super) fn saved_count(&self) -> usize {
        self.saved.values().map(HashMap::len).sum()
    }
}

impl MirrorFileUploads {
    /// The progress of the upload job of one composer tile. `None` when no job sends that tile.
    fn composer_percent(&self, panel_id: PanelId, asset: &str) -> Option<u8> {
        let index = self
            .jobs
            .iter()
            .position(|job| job.panel_id == panel_id && job.composer_asset.as_deref() == Some(asset))?;
        let percent = if index == 0 {
            self.jobs.front().map_or(0, |job| job.progress().1)
        } else {
            0
        };
        Some(u8::try_from(percent.min(100)).unwrap_or(100))
    }
}

impl HorizonApp {
    /// Give each composer tile of a mirrored panel its state: a tile with a path on the home is ready, a tile with
    /// an upload job shows the progress, and a tile with neither starts its upload. A path on the home stays only
    /// while its tile is in the draft, so that a file that the person attaches again goes to the home again.
    pub(super) fn sync_mirror_composer_tiles(&mut self) {
        let mut starts: Vec<(PanelId, String)> = Vec::new();
        {
            let sync = &mut self.sync;
            let composers = &mut self.panel_render_caches.conversation_composers;
            sync.file_uploads.composer.saved.retain(|panel_id, paths| {
                let tiles = composers.get(panel_id).map(|composer| &composer.draft.attachments);
                paths.retain(|asset, _| {
                    tiles.is_some_and(|tiles| tiles.iter().any(|item| item.asset.as_str() == asset))
                });
                !paths.is_empty()
            });
            for (&panel_id, composer) in composers.iter_mut() {
                if composer.draft.attachments.is_empty() || !sync.is_mirror_panel(panel_id) {
                    continue;
                }
                for item in &mut composer.draft.attachments {
                    let asset = item.asset.as_str();
                    if sync.file_uploads.composer.home_path(panel_id, asset).is_some() {
                        item.upload_percent = None;
                        continue;
                    }
                    let percent = sync.file_uploads.composer_percent(panel_id, asset);
                    if percent.is_none() && !starts.iter().any(|(panel, path)| *panel == panel_id && path == asset) {
                        starts.push((panel_id, asset.to_owned()));
                    }
                    item.upload_percent = Some(percent.unwrap_or(0));
                }
            }
        }
        for (panel_id, asset) in starts {
            let queued =
                self.queue_mirror_file_upload(panel_id, vec![PathBuf::from(&asset)], false, None, Some(asset.clone()));
            if let Err(message) = queued {
                self.remove_composer_tiles(panel_id, &asset);
                self.sync.file_uploads.ended = Some(EndedDrop::failed(
                    panel_id,
                    NOTHING_SENT,
                    message.to_owned(),
                    Vec::new(),
                    Some(message.to_owned()),
                    None,
                ));
            }
        }
    }

    /// The home saved the file of a composer tile: keep its path for the Send. A path that the composer cannot
    /// send stops the tile, as a failed upload does. A tile that left the draft gets no path and no card.
    pub(super) fn finish_composer_upload(&mut self, job: UploadJob, asset: String) {
        let composers = &self.panel_render_caches.conversation_composers;
        let in_draft = composers.get(&job.panel_id).is_some_and(|composer| {
            composer
                .draft
                .attachments
                .iter()
                .any(|item| item.asset.as_str() == asset)
        });
        if !in_draft {
            // The person removed the tile while the file went to the home: there is nothing to make ready.
            return;
        }
        let home_path = job.saved.first().filter(|path| {
            !path.is_empty() && path.len() <= DocumentLimits::MAX_ASSET_REF_BYTES && !path.chars().any(char::is_control)
        });
        let Some(home_path) = home_path.cloned() else {
            self.remove_composer_tiles(job.panel_id, &asset);
            self.sync.file_uploads.ended = Some(EndedDrop::stopped(job, 0, &PanelFileUploadError::Unavailable));
            return;
        };
        let mut ended = EndedDrop::done(&job);
        ended.text = FILE_READY.into();
        let uploads = &mut self.sync.file_uploads;
        uploads
            .composer
            .saved
            .entry(job.panel_id)
            .or_default()
            .insert(asset, home_path);
        uploads.ended = Some(ended);
    }

    /// Remove the tiles of a file that did not go to the home, so that the draft holds no file without a path on
    /// the home.
    pub(super) fn remove_composer_tiles(&mut self, panel_id: PanelId, asset: &str) {
        let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) else {
            return;
        };
        let tiles = &composer.draft.attachments;
        let indexes: Vec<usize> = (0..tiles.len())
            .rev()
            .filter(|&index| tiles.get(index).is_some_and(|item| item.asset.as_str() == asset))
            .collect();
        for index in indexes {
            if composer.draft.remove_attachment(index).is_some() {
                self.composer_attachments.note_removed(panel_id, index);
            }
        }
    }

    /// The Send of a mirrored panel with each tile as the path that the home saved. `None` when the action needs
    /// no change: it is not a Send with files, or the panel is not a mirror. An error when a tile has no path on
    /// the home, so that the Send writes nothing.
    pub(in crate::app) fn mirror_submit_with_home_paths(
        &self,
        panel_id: PanelId,
        action: &ComposerAction,
    ) -> Option<Result<ComposerAction, ComposerError>> {
        let ComposerAction::Submit { text, attachments } = action else {
            return None;
        };
        if attachments.is_empty() || !self.sync.is_mirror_panel(panel_id) {
            return None;
        }
        let uploads = &self.sync.file_uploads.composer;
        let home_paths: Option<Vec<AssetRef>> = attachments
            .iter()
            .map(|asset| uploads.home_path(panel_id, asset.as_str()).cloned().map(AssetRef::new))
            .collect();
        Some(
            home_paths
                .map(|attachments| ComposerAction::Submit {
                    text: text.clone(),
                    attachments,
                })
                .ok_or(ComposerError::UploadInProgress),
        )
    }
}

#[cfg(test)]
mod tests;
