# btmux built from this checkout rather than a release, to run unreleased
# commits. `package.nix` stays the default.
{
  lib,
  stdenv,
  rustPlatform,
  bun2nix,
  cmake,
  pkg-config,
  zlib,
  makeSetupHook,
  writeText,
  # The flake's Git revision, appended to the version.
  rev ? null,
}:

let
  fs = lib.fileset;
  cargoVersion = (lib.importTOML ../Cargo.toml).package.version;
  version = cargoVersion + lib.optionalString (rev != null) "-${rev}";

  # `bun run build` (tsc && vite build) with dependencies from
  # frontend-deps.nix, which `just nix-frontend-deps` regenerates.
  frontend = stdenv.mkDerivation {
    pname = "btmux-frontend";
    # Without the revision, so commits that don't change it reuse it.
    version = cargoVersion;

    src = fs.toSource {
      root = ../frontend;
      fileset = fs.unions [
        ../frontend/bun.lock
        ../frontend/index.html
        ../frontend/package.json
        ../frontend/public
        ../frontend/src
        ../frontend/tsconfig.json
        ../frontend/vite.config.ts
      ];
    };

    nativeBuildInputs = [ bun2nix.hook ];

    bunDeps = bun2nix.fetchBunDeps {
      bunNix = ./frontend-deps.nix;
      # Native tools (tsc, rolldown, lightningcss, Tailwind) need the store's loader.
      autoPatchElf = stdenv.hostPlatform.isLinux;
      # Every platform's binaries are fetched, but only the host's are installed;
      # others (Solaris, musl) need libraries Nix lacks.
      nativeBuildInputs = lib.optional stdenv.hostPlatform.isLinux (
        makeSetupHook { name = "ignore-missing-elf-deps"; } (
          writeText "ignore-missing-elf-deps.sh" ''autoPatchelfIgnoreMissingDeps=("*")''
        )
      );
    };

    buildPhase = ''
      runHook preBuild
      bun run build
      runHook postBuild
    '';

    installPhase = ''
      runHook preInstall
      cp -r dist "$out"
      runHook postInstall
    '';
    dontFixup = true;
  };
in
rustPlatform.buildRustPackage {
  pname = "btmux";
  inherit version;

  src = fs.toSource {
    root = ../.;
    fileset = fs.unions [
      ../Cargo.lock
      ../Cargo.toml
      ../build.rs
      ../docs/public/openapi.json
      ../extras
      ../skills
      ../src
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  # aws-lc-sys, libgit2-sys, and zstd-sys build C code.
  nativeBuildInputs = [
    cmake
    pkg-config
  ];
  buildInputs = [ zlib ];
  # Newer nixpkgs make build scripts link system libraries (zstd, aws-lc,
  # libgit2); build the vendored ones the lock pins instead.
  dontCargoUseSystemLibs = true;
  # cmake is for build scripts only.
  dontUseCmakeConfigure = true;

  env.BTMUX_PREBUILT_FRONTEND = "1";
  preBuild = ''
    mkdir -p frontend
    cp -r ${frontend} frontend/dist
  '';

  # CI runs the suite, much of which needs PTYs, shells, Git, and sockets.
  doCheck = false;

  passthru = { inherit frontend; };

  meta = {
    description = "Browser-based terminal manager, built from source";
    homepage = "https://github.com/btmux-dev/btmux";
    license = lib.licenses.mit;
    mainProgram = "btmux";
    platforms = [
      "aarch64-darwin"
      "aarch64-linux"
      "x86_64-linux"
    ];
  };
}
