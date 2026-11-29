//! Proof placement helpers for a repository setup run.
use super::Run;
use crate::app::cloud_panel::production::repository_setup::proof;

/// Where a proof runs now: on a Docker host, or on this computer with `None`; or not
/// yet, while it waits for the rented builder.
pub(in crate::app::cloud_panel::production::repository_setup) enum ProofPlace {
    Ready(Option<horizon_core::cloud_runtime::docker_host::Host>),
    Waiting,
}

impl Run {
    /// Where a proof the agent asks for runs now: a saved host, the rented builder once
    /// it answers (`rented`), or this computer; [`ProofPlace::Waiting`] until then,
    /// and the run then says why (`waiting`).
    pub(in crate::app::cloud_panel::production::repository_setup) fn proof_place(
        &mut self,
        (rented, waiting): (
            Option<horizon_core::cloud_runtime::docker_host::Host>,
            Option<(String, bool)>,
        ),
    ) -> ProofPlace {
        self.builder_wait = None;
        match &self.build_on {
            Some(super::super::build_on::Target::Host(host)) => ProofPlace::Ready(Some(host.clone())),
            Some(super::super::build_on::Target::Rented) if rented.is_some() => ProofPlace::Ready(rented),
            Some(super::super::build_on::Target::Rented) => {
                if self.proof_wanted().is_some() {
                    self.builder_wait = waiting;
                }
                ProofPlace::Waiting
            }
            None => ProofPlace::Ready(None),
        }
    }

    /// The run builds on the rented builder and still needs it: its setup is not ready,
    /// a proof runs, or its desktop preview starts or runs. A preview that failed or was
    /// skipped, as one that needs `/dev/kvm`, does not keep the builder.
    pub(in crate::app::cloud_panel::production::repository_setup) fn wants_rented_builder(&self) -> bool {
        self.build_on == Some(super::super::build_on::Target::Rented)
            && !self.stopped
            && (!self.finished()
                || self.proof.as_ref().is_some_and(proof::Proof::running)
                || self
                    .preview
                    .as_ref()
                    .is_some_and(super::super::preview::Preview::uses_engine))
    }
}
