# Horizon on a RunPod pod

These scripts are the job steps of Horizon on a rented RunPod pod. The shared
RunPod tool of the company (`pod.py` in the `runpod-renting` skill) rents the
pod, connects to it and deletes it. The rules of that skill apply. This folder
does not rent or delete a pod.

The tool reads `runpod.toml`: the data centre, the image, the disk size and
the network volume. This file is not in the repository, because it names a
network volume of one account. Copy `runpod.toml.example` to a folder above
the task worktrees, for example `../horizon-wt/runpod.toml`, and write the id
of the network volume in it. The tool finds the file from the worktree upward.

Keep `standing_approval = false` unless the user gave a standing approval for
that workstation. With `false`, get the approval of the user before each rent,
then pass `--user-approved`.

## What the scripts do

| Script | Where it runs | Function |
|---|---|---|
| `lane.sh` | workstation | Copies the source to the pod, starts a job and waits for its result. |
| `pod-setup.sh` | pod | Installs the build tools and restores the build cache. |
| `pod-gates.sh` | pod | Runs the blocking and strict tiers of the full local matrix, with the doctests. |
| `pod-snapshot.sh` | pod | Writes the build cache to the network volume. |

## Procedure

1. Rent a pod with the shared tool. Use 32 vCPU for the full matrix.

   CAUTION: THIS STEP RENTS COMPUTE. MAKE SURE THAT THE USER APPROVED IT.

   ```bash
   POD=~/.agents/company/skills/runpod-renting/pod.py
   "$POD" rent <lease folder> <purpose> --minutes 120 --cpu --cores 32 --memory-gb 64
   ```

2. Make sure that the worktree has the Git LFS files (`git lfs pull`).
3. Prepare the pod from the task worktree:

   ```bash
   scripts/runpod/lane.sh prepare <lease folder> .
   ```

4. Run the matrix. Start the command as a background command of the agent.
   The command stops when the job stops, and its exit code is the exit code
   of the job. Thus the agent gets the result without a poll.

   ```bash
   scripts/runpod/lane.sh gates <lease folder> .
   ```

   Add `--write-cache` only when the worktree holds trusted source, for
   example `main` or a branch of the maintainer. Refer to
   [Trusted source only](#trusted-source-only).

5. To run one command, give it a job name:

   ```bash
   scripts/runpod/lane.sh run <lease folder> focus "cargo nextest run -p horizon-core sync"
   ```

6. Delete the pod with the shared tool when the work is done.

   CAUTION: THIS STEP DELETES THE POD AND ITS LOCAL DISK. COPY RESULTS FIRST.

   ```bash
   "$POD" finish <lease folder>
   ```

## Results of a job

- Each job runs in a tmux session with the name of the job on the pod.
- `/root/jobs/<job>.out` holds the output and `/root/jobs/<job>.rc` holds the
  exit code.
- `pod-gates.sh` writes one log for each step in `/root/jobs/gates/`. It
  continues after a step fails, and its last line is `GATES_FAIL=<count>`.
- Exit code 3 from `lane.sh` means that the pod did not answer. Examine the
  pod with the shared tool.
- `pod-gates.sh` does not run the advisory pedantic tier. The UI smoke needs
  the isolated desktop fixture and is not part of these scripts.

## Build cache

- The source is always in `/root/horizon` on the pod. A cached `target`
  folder is valid only for that path. Use one pod for one worktree.
- The `target` folder stays on the local disk of the pod. A build with the
  `target` folder on the network volume is too slow.
- The network volume holds one archive for each compiler version:
  `/workspace/horizon-build/cache-<key>.tar.zst`. The archive contains the
  `target` folder and the cargo registry.
- `pod-setup.sh` restores the archive when the pod has no `target` folder.
- `lane.sh gates --write-cache` writes the archive after a full run without
  a failure, if the archive is absent or `Cargo.lock` changed. It replaces an
  archive of another `Cargo.lock` only when that archive is older than
  6 hours. Without `--write-cache`, a run does not write the archive.
- The network volume is optional. Without an archive, the build starts from
  an empty cache.
- Many pods can read the archive at the same time. A pod writes a temporary
  file and then renames it, so a reader gets the old archive or the new
  archive. If two pods write at the same time, the last one stays.
- `pod-snapshot.sh` deletes archives of other compiler versions after 14 days
  and does not write when the cache folder would exceed 200 GB.
- To start from an empty cache, delete the archive on the volume.

## Trusted source only

The boundary is in
[the RunPod build cache boundary](../../docs/review/trust-boundaries/runpod-build-cache.md).

- A pod that has the network volume can write to it. Each later pod restores
  the archive and runs its content: build script outputs, compiled
  dependencies and registry sources. Cargo does not examine them again.
- Do not run the code of an external contributor on a pod that has the
  network volume. Use a pod without a network volume for that code, with the
  isolation rules in `AGENTS.md`.
- Use `--write-cache` only for trusted source.

## Measured times

Measured on 2026-12-12 on a pod with 32 vCPU and 64 GB of memory.

| Step | Empty pod | With the archive |
|---|---|---|
| `lane.sh prepare` | 13 s | 48 s to 60 s |
| `lane.sh gates` without the doctests | 366 s | 54 s to 72 s |
| `lane.sh gates` with the doctests | not measured | 105 s, then 73 s |
| `lane.sh gates` after a change in `horizon-core`, without the doctests | | 88 s |

The doctests step takes 44 s in the first run after a restore and 3 s in the
next run. A write of the archive takes about 50 s (about 10 GB).

## Limits

- Do not put a credential on a pod. The scripts copy the worktree without
  its `.git` folder and need no token.
- A network volume belongs to one data centre. A pod in another data centre
  has no archive and builds from an empty cache.
