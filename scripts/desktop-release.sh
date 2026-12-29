#!/usr/bin/env bash
set -euo pipefail

# The release workflow overlays scripts/ on the selected tag. A recovery
# build of a tag that predates the host must keep its single-file layout.
desktop_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
desktop_system="$(uname -s)"
case "$desktop_system" in
  Linux|Darwin) ;;
  *) printf 'Unsupported desktop platform: %s\n' "$desktop_system" >&2; exit 1 ;;
esac
desktop_packages=(-p horizon-ui)
desktop_programs=(horizon)
desktop_has_host=false
if [[ -d "$desktop_root/crates/horizon-desktop-host" ]]; then
  desktop_has_host=true
  desktop_packages+=(-p horizon-desktop-host)
  desktop_programs+=(horizon-desktop-host)
  if [[ "$desktop_system" == Darwin ]]; then
    desktop_programs+=(horizon-desktop-macos)
  fi
fi

copy_desktop_programs() {
  local source_dir="$1" destination="$2" name architecture
  if [[ "$desktop_system" == Darwin ]]; then
    architecture="$(uname -m)" || return 1
  fi
  for name in "${desktop_programs[@]}"; do
    if [[ ! -f "$source_dir/$name" || ! -x "$source_dir/$name" || -L "$source_dir/$name" ]]; then
      printf 'Expected a regular executable at %s/%s\n' "$source_dir" "$name" >&2
      return 1
    fi
    if [[ "$desktop_system" == Darwin ]] && ! lipo "$source_dir/$name" -verify_arch "$architecture"; then
      printf 'Missing %s executable code in %s/%s\n' "$architecture" "$source_dir" "$name" >&2
      return 1
    fi
    install -m 0755 "$source_dir/$name" "$destination/$name" || return 1
  done
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  cd "$desktop_root"
  cargo build --release --target-dir target "${desktop_packages[@]}" "$@"
  if [[ "$desktop_has_host" == true && "$desktop_system" == Darwin ]]; then
    bash crates/horizon-desktop-host/platform/macos/build.sh target/release
  fi
fi
