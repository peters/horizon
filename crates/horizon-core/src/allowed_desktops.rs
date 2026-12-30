//! The computers that the operator of this home allowed for managed desktops, with their reach on the private network.
use crate::device::{AllowedTarget, allowed_targets};
use crate::remote_hosts::{TailscaleNode, discover_tailscale_nodes};
use crate::{HorizonHome, ManagedTargetId, RemoteHost, RemoteHostStatus};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedDesktop {
    pub id: ManagedTargetId,
    /// The host of the route. Do not send it to a device.
    pub host: String,
    pub status: RemoteHostStatus,
    /// Unix seconds. Only for an offline computer.
    pub last_seen_secs: Option<i64>,
}

impl AllowedDesktop {
    /// Whether this permission is for the computer that `host` names.
    #[must_use]
    pub fn is_for(&self, host: &RemoteHost) -> bool {
        self.host.eq_ignore_ascii_case(host.target()) || host.ips.contains(&self.host)
    }
}

/// Reads the allowed computers and asks the private network for their state. It reads files and can start a process,
/// so call it from a worker. A home without an allowed computer starts no process.
#[must_use]
pub fn allowed_desktops(home: &HorizonHome) -> Vec<AllowedDesktop> {
    let targets = allowed_targets(home);
    if targets.is_empty() {
        return Vec::new();
    }
    let nodes = discover_tailscale_nodes().unwrap_or_else(|error| {
        tracing::debug!(%error, "the state of the allowed desktops is unknown");
        Vec::new()
    });
    with_reach(targets, &nodes)
}

fn with_reach(targets: Vec<AllowedTarget>, nodes: &[TailscaleNode]) -> Vec<AllowedDesktop> {
    targets
        .into_iter()
        .map(|AllowedTarget { id, host }| {
            let node = nodes.iter().find(|node| node.answers_to(&host));
            let status = node.map_or(RemoteHostStatus::Unknown, |node| node.status);
            AllowedDesktop {
                id,
                host,
                status,
                last_seen_secs: node
                    .filter(|_| status == RemoteHostStatus::Offline)
                    .and_then(|node| node.last_seen_secs),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reach_comes_from_the_node_with_the_same_name_or_address() {
        let node = |target_host: &str, ip: &str, status, last_seen_secs| TailscaleNode {
            target_host: target_host.into(),
            status,
            last_seen_secs,
            ips: vec![ip.into()],
            ..TailscaleNode::default()
        };
        let nodes = [
            node(
                "workshop.example.ts.net",
                "100.64.0.8",
                RemoteHostStatus::Online,
                Some(10),
            ),
            node(
                "office.example.ts.net",
                "100.64.0.9",
                RemoteHostStatus::Offline,
                Some(20),
            ),
        ];
        let targets = [
            ("workshop", "workshop.example.ts.net"),
            ("office", "100.64.0.9"),
            ("elsewhere", "workshop"),
        ]
        .map(|(id, host)| AllowedTarget {
            id: ManagedTargetId::parse(id).expect("id"),
            host: host.into(),
        });
        let states: Vec<_> = with_reach(targets.into(), &nodes)
            .into_iter()
            .map(|desktop| (desktop.status, desktop.last_seen_secs))
            .collect();
        assert_eq!(
            states,
            [
                (RemoteHostStatus::Online, None),
                (RemoteHostStatus::Offline, Some(20)),
                (RemoteHostStatus::Unknown, None),
            ]
        );
    }
}
