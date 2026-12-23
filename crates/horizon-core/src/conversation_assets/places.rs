//! Pictures in the places that the home already serves for a panel file preview.
//!
//! An agent often works in another folder than the launch folder of its panel. The place rule is the
//! rule of the panel file preview (`panel_file_place`), so both routes agree about each place. This
//! source adds only limits: a picture name, no `..`, the confined walk and the owner of the file.

use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path};
use std::sync::Arc;

use horizon_conversation::{EmbedKind, embed_kind_for_path};

use super::dir_identity::PrivateUploadTrees;
use super::resolve::walk_confined_in_dir;
use super::{AssetResolveError, ConversationAssetRoots, OpenedAsset};
use crate::sync::PanelFilePolicy;
use crate::sync::panel_file::{PanelFilePlace, panel_file_place};

#[derive(Debug, PartialEq, Eq)]
struct PanelPlaceScopeData {
    policy: PanelFilePolicy,
    node_id: String,
    panel_id: String,
}

/// The panel file preview policy of one panel, as a source of its conversation pictures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelPlaceScope(Arc<PanelPlaceScopeData>);

impl PanelPlaceScope {
    /// Give the panel `(node_id, panel_id)` the places that `policy` serves for a file preview.
    #[must_use]
    pub fn new(policy: PanelFilePolicy, node_id: impl Into<String>, panel_id: impl Into<String>) -> Self {
        Self(Arc::new(PanelPlaceScopeData {
            policy,
            node_id: node_id.into(),
            panel_id: panel_id.into(),
        }))
    }

    pub(crate) fn matches(&self, policy: &PanelFilePolicy, node_id: &str, panel_id: &str) -> bool {
        self.0.policy == *policy && self.0.node_id == node_id && self.0.panel_id == panel_id
    }
}

/// Open `raw` as a picture in a served place, or `None` when this source does not apply to it.
pub(super) fn try_open_place_picture(
    raw: &str,
    roots: &ConversationAssetRoots,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Option<Result<OpenedAsset, AssetResolveError>> {
    let scope = &roots.places.as_ref()?.0;
    if !is_picture_name(raw) || raw.ends_with(['/', '\\']) || Path::new(raw).components().any(is_parent_dir) {
        return None;
    }
    let place = panel_file_place(
        &scope.policy,
        roots.panel_cwd.as_deref(),
        &scope.node_id,
        &scope.panel_id,
        raw,
    );
    let (root, rel) = match place {
        PanelFilePlace::Served { root, rel } => (root, rel),
        PanelFilePlace::Missing => return Some(Err(AssetResolveError::Missing)),
        PanelFilePlace::Refused => return Some(Err(AssetResolveError::OutsideAllowedRoots)),
    };
    // A symlink can give a picture name to another kind of file.
    if !rel.to_str().is_some_and(is_picture_name) {
        return Some(Err(AssetResolveError::OutsideAllowedRoots));
    }
    let opened = walk_confined_in_dir(&root, &rel, false, roots.max_bytes, private_trees, before_final_open);
    Some(opened.and_then(|opened| {
        // The rule judged a path without symlinks. Refuse a file that a new symlink led to.
        let same_path = opened.resolved.canonical_path == root.join(&rel);
        let owned = opened
            .file
            .metadata()
            .is_ok_and(|meta| meta.uid() == scope.policy.expected_uid);
        if same_path && owned {
            Ok(opened)
        } else {
            Err(AssetResolveError::OutsideAllowedRoots)
        }
    }))
}

fn is_picture_name(path: &str) -> bool {
    embed_kind_for_path(path) == EmbedKind::Image
}

fn is_parent_dir(component: Component<'_>) -> bool {
    component == Component::ParentDir
}
