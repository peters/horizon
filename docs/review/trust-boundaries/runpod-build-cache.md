---
applyTo: "scripts/runpod/**"
---

# RunPod build cache boundary

Read `scripts/runpod/README.md` for the procedure and the cache rules.

- Treat the archive on the network volume as executable input: each pod that restores it
  runs its build script outputs, compiled dependencies and registry sources, and Cargo
  does not examine them again.
- A pod that has the network volume can write to it. The scripts guarantee only that a
  run does not write the archive unless the operator gives `--write-cache`. They do not
  stop other code on that pod from a write to the volume.
- The code of an external contributor must not run on a pod that has the network volume,
  and `--write-cache` is for trusted source only. Keep both rules in the README and in
  `AGENTS.md`.
- The scripts must put no credential on a pod and must copy the worktree without its
  `.git` folder.
- The scripts do not rent or delete a pod, and they do not examine the content of an
  archive before they restore it.
- Update this page in the same change when a guarantee or limit changes.
