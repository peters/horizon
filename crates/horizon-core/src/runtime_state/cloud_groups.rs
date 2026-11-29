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

pub(crate) fn remove_workspace(groups: &mut CloudGroupsState, workspace: &str) {
    groups.retain(|group| group.get("workspace").and_then(serde_json::Value::as_str) != Some(workspace));
}

pub(crate) fn remove_panel(groups: &mut CloudGroupsState, panel: &str) {
    groups.retain_mut(|group| {
        let Some(panels) = group.get_mut("panels").and_then(serde_json::Value::as_array_mut) else {
            return true;
        };
        let before = panels.len();
        panels.retain(|id| id.as_str() != Some(panel));
        let removed_any = panels.len() < before;
        !(removed_any && panels.is_empty())
    });
}

#[cfg(test)]
mod tests;
