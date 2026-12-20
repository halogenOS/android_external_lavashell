# SPDX-License-Identifier: GPL-3.0-only
{
  pkgs,
  assets,
  rust,
}:
let
  inherit (pkgs) lib;
  runtime = import ./runtime.nix { inherit pkgs; };
  cargoRunner = import ./cargo-runner.nix { inherit pkgs; };
  hardwareVulkanDrivers = import ./hardware-vulkan-drivers.nix { inherit pkgs; };
  nativeTestTools = with pkgs; [
    sway
    dbus
  ];
  shell =
    { packages, environment }:
    pkgs.mkShell (
      assets.environment
      // assets.testEnvironment
      // assets.waylandEnvironment
      // environment
      // {
        packages = [
          rust
        ]
        ++ (with pkgs; [
          cargo-fuzz
          cargo-nextest
          pkg-config
          fontconfig
          wayland
          libxkbcommon
          vulkan-loader
          nixfmt
          nix-prefetch-git
          jq
          spirv-tools
        ])
        ++ packages;
        LD_LIBRARY_PATH = lib.makeLibraryPath runtime.libraries;
        LAVASHELL_NIXPKGS = pkgs.path;
        FONTCONFIG_FILE = "${pkgs.fontconfig.out}/etc/fonts/fonts.conf";
        ${cargoRunner.hostVariable} = lib.getExe hardwareVulkanDrivers.launcher;
      }
    );
in
{
  default = shell {
    packages = [ ];
    environment = { };
  };
  native = shell {
    packages = nativeTestTools;
    environment = { };
  };
  validation = shell {
    packages = nativeTestTools;
    environment.VK_LAYER_PATH = assets.vulkanLayerPath;
  };
}
