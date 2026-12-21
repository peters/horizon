# Use the mold linker in Linux CI builds

Accepted on 2026-12-21.

## Context

The Linux CI test shards (`Tests (Linux x64 ui)` and `Tests (Linux x64 libs)`)
and the Linux release artifact check (`Artifacts / Linux x64`) link large Rust
binaries with heavy GUI, graphics, and async dependency graphs. With Ubuntu's
default GNU `ld.bfd`, linking the test binaries and release binary takes a
significant share of each warm CI run.

Configuring a faster linker in CI has two constraints:

- `localci` runs `.github/workflows/ci.yml` on developer machines, where it
  must neither invoke `apt-get` nor assume `mold` is installed.
- `Swatinem/rust-cache@v2` hashes `RUSTFLAGS` into its cache key. If
  `RUSTFLAGS` changes after `rust-cache` runs, `main` hits the previous cache
  generation and skips saving, leaving every later run to recompile crates
  whose `RUSTFLAGS` fingerprint no longer matches.

## Decision

Install `mold` and enable `-C link-arg=-fuse-ld=mold` on Ubuntu GitHub Actions
runners for the Linux test and release-artifact jobs:

- In `.github/workflows/ci.yml` (`rust-test`) and
  `.github/workflows/release-artifacts.yml` (`rust-artifacts`), install `mold`
  via `bash scripts/install-ci-ubuntu-dependencies.sh mold` and append
  `-C link-arg=-fuse-ld=mold` to `RUSTFLAGS` via `$GITHUB_ENV` when
  `!env.LOCALCI && matrix.os == 'ubuntu-latest'`.
- Place both steps before `Swatinem/rust-cache@v2` so the cache key reflects
  the active `RUSTFLAGS` and `main` saves a warm generation built with `mold`.
  Because `RUSTFLAGS` is part of the `rust-cache` environment hash (which sits
  inside the restore key that `scripts/prune-actions-caches.py` compares),
  enabling `mold` incurs one cold build per Linux lane (`linux-test`,
  `linux-test-libs`, and `linux-artifacts`) until `main` saves the new
  generations, and `cache-prune.yml` does not retire the pre-mold entries: they
  remain against the 10 GB cache budget until GitHub's 7-day idle eviction or
  manual deletion after `main` saves the new entries.
- Leave `Clippy` unchanged because `cargo clippy` emits metadata rather than
  linking final test or release binaries. Leave macOS jobs on their platform
  linker and leave `.github/workflows/release.yml` (published tag builds)
  unchanged.
- GCC on `ubuntu-latest` (Ubuntu 24.04) invokes `mold` directly for
  `-fuse-ld=mold` without a silent fallback, so a missing `mold` binary fails
  linking rather than silently reverting to `ld.bfd`.

## Verification

Run the workflow and Ubuntu installer regression suite on Linux or macOS with
Python 3.11 or later (no `sudo`, `apt`, or network required):

```bash
python3 -B scripts/test_install_ci_ubuntu_dependencies.py -v
```

| ID | Case and expected result | Regression test |
|---|---|---|
| MOLD-1 | Normal case: both `ci.yml` (`rust-test`) and `release-artifacts.yml` (`rust-artifacts`) install `mold` through `scripts/install-ci-ubuntu-dependencies.sh` with `!env.LOCALCI && matrix.os == 'ubuntu-latest'` and never call `apt-get` directly. | `test_ubuntu_dependency_sites_use_the_helper_with_expected_packages` |
| MOLD-2 | Cache-key and `localci` boundary: both jobs install `mold`, print `mold --version`, and append `-C link-arg=-fuse-ld=mold` to `RUSTFLAGS` before `Swatinem/rust-cache@v2`, guarded by `!env.LOCALCI && matrix.os == 'ubuntu-latest'`. | `test_linux_mold_linker_runs_before_rust_cache_and_skips_localci` |
| MOLD-3 | Failure/host boundary: running `scripts/install-ci-ubuntu-dependencies.sh` outside Linux GitHub Actions runners exits with status 2 before invoking `sudo` or `apt-get`. | `test_normal_cli_rejects_nonrunner_and_nonlinux_contexts` |

Live CI verification: on GitHub Actions `ubuntu-latest`, `Tests (Linux x64 ui)`
and `Tests (Linux x64 libs)` log `mold --version` and link and pass all tests
with `RUSTFLAGS="-D warnings -C link-arg=-fuse-ld=mold"`.
