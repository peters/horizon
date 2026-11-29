//! Preserve opaque legacy cloud metadata in persisted session state so
//! cloud-member panels stay inert on restore instead of running remote
//! commands locally.

pub type CloudGroupsState = Vec<serde_json::Value>;

pub(crate) fn managed_member(groups: &CloudGroupsState, panel: &str) -> bool {
    groups.iter().any(|group| {
        group.get("remote").is_some_and(|remote| !remote.is_null())
            && group
                .get("panels")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|panels| panels.iter().any(|id| id.as_str() == Some(panel)))
    })
}

pub(crate) fn contains_panel(groups: &CloudGroupsState, panel: &str) -> bool {
    groups.iter().any(|group| {
        group
            .get("panels")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|panels| panels.iter().any(|id| id.as_str() == Some(panel)))
    })
}

pub(crate) fn contains_workspace(groups: &CloudGroupsState, workspace: &str) -> bool {
    workspace_ids(groups).any(|id| id == workspace)
}

pub(crate) fn workspace_ids(groups: &CloudGroupsState) -> impl Iterator<Item = &str> {
    groups
        .iter()
        .filter_map(|group| group.get("workspace").and_then(serde_json::Value::as_str))
}

#[cfg(test)]
mod tests;
