# SPDX-License-Identifier: GPL-3.0-only
{ pkgs }:
let
  inherit (pkgs) lib;
  hardwareVulkanDrivers = import ./hardware-vulkan-drivers.nix { inherit pkgs; };
  name = "lavashell-gpu-tests";
in
{
  inherit name;
  script =
    { suites, crates }:
    assert crates != [ ];
    ''
      usage() {
        printf 'usage: %s [crate...] [-- test-argument...]\ncrates with GPU tests: %s\n' ${name} ${lib.escapeShellArg (lib.concatStringsSep " " crates)}
      }
      selected=()
      while (($#)); do
        case "$1" in
          --)
            shift
            break
            ;;
          -h | --help)
            usage
            exit 0
            ;;
          ${lib.concatMapStringsSep " | " lib.escapeShellArg crates})
            selected+=("$1")
            shift
            ;;
          -*)
            printf '%s: %s is not an option, test arguments follow --\n' ${name} "$1" >&2
            usage >&2
            exit 2
            ;;
          *)
            printf '%s: %s has no GPU tests\n' ${name} "$1" >&2
            usage >&2
            exit 2
            ;;
        esac
      done
      if ((''${#selected[@]} == 0)); then
        selected=(${lib.escapeShellArgs crates})
      fi
      ${hardwareVulkanDrivers.selectionScript}
      scratch=$(mktemp -d)
      trap 'rm -rf "$scratch"' EXIT
      if [ -z "''${MESA_SHADER_CACHE_DIR-}" ]; then
        MESA_SHADER_CACHE_DIR="$scratch/mesa-shader-cache"
        mkdir "$MESA_SHADER_CACHE_DIR"
        export MESA_SHADER_CACHE_DIR
      fi
      failed=()
      for crate in "''${selected[@]}"; do
        for suite in ${lib.escapeShellArg suites}/"$crate"/*; do
          directory=$(mktemp -d -p "$scratch")
          mkdir "$directory/cache"
          printf '\n%s: %s\n' "$crate" "''${suite##*/}"
          if ! (cd "$directory" && XDG_CACHE_HOME="$directory/cache" "$suite" "$@"); then
            failed+=("$crate: ''${suite##*/}")
          fi
        done
      done
      if ((''${#failed[@]})); then
        printf '\n%s: failed test binaries:\n' ${name} >&2
        printf '  %s\n' "''${failed[@]}" >&2
        exit 1
      fi
    '';
}
