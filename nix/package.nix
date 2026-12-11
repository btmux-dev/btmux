{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  zlib,
}:

let
  version = "0.0.246";

  targets = {
    "aarch64-darwin" = "aarch64-apple-darwin";
    "aarch64-linux" = "aarch64-unknown-linux-gnu";
    "x86_64-linux" = "x86_64-unknown-linux-gnu";
  };

  hashes = {
    "aarch64-darwin" = "sha256-aaRGjZ8sHDyQRHrb4fFVImGV1IxaA16ztgzv8lMlScE=";
    "aarch64-linux" = "sha256-OJgV2BDa8STgWhx85Nt7rkfZPUwOX0uU0+HTuf3Ca6I=";
    "x86_64-linux" = "sha256-MPm4Ss3/0UDZN4LLY2pYOKMIVyGPLmaTkoNrno5J0Ds=";
  };

  system = stdenv.hostPlatform.system;
  target = lib.attrByPath [ system ] (throw "oodi is not available on ${system}") targets;
  hash = lib.attrByPath [ system ] (throw "no oodi hash for ${system}") hashes;
in
stdenv.mkDerivation {
  pname = "oodi";
  inherit version;

  src = fetchurl {
    url = "https://github.com/oodi-dev/oodi/releases/download/v${version}/oodi-${target}";
    inherit hash;
  };

  dontUnpack = true;
  dontConfigure = true;
  dontBuild = true;
  dontCheck = true;

  nativeBuildInputs = lib.optional stdenv.hostPlatform.isLinux autoPatchelfHook;
  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
    stdenv.cc.cc.lib
    zlib
  ];

  installPhase = ''
    install -Dm755 "$src" "$out/bin/oodi"
  '';

  meta = {
    description = "Browser-based terminal manager";
    homepage = "https://github.com/oodi-dev/oodi";
    license = lib.licenses.mit;
    mainProgram = "oodi";
    platforms = lib.attrNames targets;
  };
}
