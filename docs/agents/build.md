# Build and run Horizon

Read this page before you install, build or run Horizon from a new checkout. The routing table in [`AGENTS.md`](../../AGENTS.md#read-before-you-start) links to it.

## Quick Start

An AI agent given these instructions should be able to go from zero to a running Horizon binary.

**Repository:** `https://github.com/peters/horizon.git`

## Option A — Download a release binary (fastest)

Pre-built binaries are attached to GitHub releases. Prefer the latest **non-prerelease** tag. Use `gh release download --repo peters/horizon` or download from `https://github.com/peters/horizon/releases/latest`.

| Platform | Asset | Contents |
|----------|-------|----------|
| Linux x64 | `horizon-linux-x64.tar.gz` | `horizon`, `horizon-desktop-host` |
| macOS arm64 | `horizon-osx-arm64.tar.gz` | `horizon`, `horizon-desktop-host`, `horizon-desktop-macos` |
| macOS x64 | `horizon-osx-x64.tar.gz` | `horizon`, `horizon-desktop-host`, `horizon-desktop-macos` |

The table describes archives from the current source. Older releases, including v0.2.7, contain only `horizon`.
[Check the archive](../first-steps.md#install-a-release-binary-on-linux-or-macos) before use.
Keep the executables together in a new directory for each version.

No Rust toolchain or system headers are needed for this path. Many functions work on Linux only; read [the platform support](../platform-support.md) before you promise a function to a user. [First steps](../first-steps.md) is the user guide for the first start.

## Option B — Build from source

### Prerequisites

- **Rust stable ≥ 1.95** (edition 2024). Install via [rustup](https://rustup.rs) if not present.
- **Git LFS** for the bundled fonts and assets. The build stops if a font is still an LFS pointer.
- **Linux only:** the eframe/wgpu rendering stack needs system headers. Install them before `cargo build`:
  - Debian/Ubuntu: `sudo apt install -y build-essential pkg-config libxkbcommon-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libvulkan-dev libgl-dev cmake nasm`
  - Fedora: `sudo dnf install -y gcc pkg-config wayland-devel libxkbcommon-devel vulkan-loader-devel mesa-libGL-devel cmake nasm`
  - Arch: `sudo pacman -S --needed base-devel wayland libxkbcommon vulkan-icd-loader cmake nasm`
- **macOS:** Xcode Command Line Tools (`xcode-select --install`) and CMake (`brew install cmake`). Metal ships with the OS.
- **Assembler on x86_64:** NASM ≥ 2.15 must be on `PATH` for every x86_64 build (it builds the SIMD kernels of libjpeg-turbo for mirrored frames and of rav1e for AV1 recording). The Linux commands above include `cmake` and `nasm`; on Intel macOS use `brew install nasm`. ARM64 uses the assembler of the C compiler.

### Build & Run

```bash
git clone https://github.com/peters/horizon.git
cd horizon
git lfs install
git lfs pull
cargo run --release
```

### Build the desktop package contents

Run this command from the repository root for the native platform.
On macOS, use a Swift toolchain with the macOS 15.2 SDK or later.

```bash
bash scripts/desktop-release.sh --locked
```

The command puts the executables in `target/release`.
On macOS, run `bash packaging/macos/make_app_bundle.sh` to create
`target/Horizon.app` from that set. A build of the UI alone does
not supply the native worker.

### Verify

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --all-targets --features trace-profiling -- -D warnings
```

If any step fails, read the error, fix the prerequisite, and retry. On Linux, missing system headers are the most common issue — look for `pkg-config` or linker errors and install the corresponding `-dev` package.
