{
  description = "A browser-based terminal manager with a tmux-inspired UI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    bun2nix = {
      url = "github:nix-community/bun2nix/2.1.2";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      bun2nix,
    }:
    let
      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.callPackage ./nix/package.nix { };
          desktop = pkgs.callPackage ./nix/desktop-package.nix { };
          # Built from this checkout, for running unreleased commits.
          source = pkgs.callPackage ./nix/source-package.nix {
            bun2nix = bun2nix.packages.${system}.default;
            rev = self.shortRev or self.dirtyShortRev or null;
          };
        }
      );

      homeManagerModules = {
        btmux = ./nix/home-manager.nix;
        default = ./nix/home-manager.nix;
      };
    };
}
