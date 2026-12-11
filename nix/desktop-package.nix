{
  lib,
  stdenv,
  fetchurl,
  unzip,
  dpkg,
  autoPatchelfHook,
  wrapGAppsHook3,
  makeWrapper,
  webkitgtk_4_1,
  glib-networking,
  openssl,
  libayatana-appindicator,
  xdotool,
}:

let
  version = "0.0.245";

  targets = {
    "aarch64-darwin" = "aarch64-apple-darwin";
    "aarch64-linux" = "aarch64-unknown-linux-gnu";
    "x86_64-linux" = "x86_64-unknown-linux-gnu";
  };

  hashes = {
    "aarch64-darwin" = "sha256-tLSwwyEHh+pthlxcQ1XvvSmA98mw7AxVMr5UUDPMWtc=";
    "aarch64-linux" = "sha256-Mt0tCFG/potsE4xa9uk8MOsFuB6g3mNlA/zmaISJfvg=";
    "x86_64-linux" = "sha256-fCotMx1I8UDojhOeIdn1YFIKRIAoo2FuMAqqOwLGad0=";
  };

  system = stdenv.hostPlatform.system;
  target = targets.${system} or (throw "oodi desktop is not available on ${system}");
  extension = if stdenv.hostPlatform.isDarwin then "zip" else "deb";
in
stdenv.mkDerivation {
  pname = "oodi-desktop";
  inherit version;

  src = fetchurl {
    url = "https://github.com/oodi-dev/oodi/releases/download/v${version}/oodi-desktop-${target}.${extension}";
    hash = hashes.${system};
  };

  nativeBuildInputs = [
    makeWrapper
  ]
  ++ lib.optionals stdenv.hostPlatform.isDarwin [ unzip ]
  ++ lib.optionals stdenv.hostPlatform.isLinux [
    dpkg
    autoPatchelfHook
    wrapGAppsHook3
  ];

  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
    stdenv.cc.cc.lib
    webkitgtk_4_1
    glib-networking
    openssl
    libayatana-appindicator
    xdotool
  ];

  runtimeDependencies = lib.optionals stdenv.hostPlatform.isLinux [
    (lib.getLib libayatana-appindicator)
  ];

  sourceRoot = ".";
  unpackPhase = ''
    runHook preUnpack
    ${if stdenv.hostPlatform.isDarwin then ''unzip -q "$src"'' else ''dpkg-deb -x "$src" .''}
    runHook postUnpack
  '';
  dontConfigure = true;
  dontBuild = true;
  dontWrapGApps = true;
  dontStrip = stdenv.hostPlatform.isDarwin;

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/bin"
  ''
  + (
    if stdenv.hostPlatform.isDarwin then
      ''
        mkdir -p "$out/Applications"
        cp -R oodi.app "$out/Applications/"
        makeWrapper "$out/Applications/oodi.app/Contents/MacOS/oodi-desktop" "$out/bin/oodi-desktop"
      ''
    else
      ''
        mkdir -p "$out/libexec/oodi-desktop"
        cp usr/bin/oodi usr/bin/oodi-desktop "$out/libexec/oodi-desktop/"
        cp -R usr/share "$out/share"
        substituteInPlace "$out/share/applications/oodi.desktop" \
          --replace-fail 'Exec=oodi-desktop' "Exec=$out/bin/oodi-desktop"
      ''
  )
  + ''
    runHook postInstall
  '';

  preFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
    makeWrapper "$out/libexec/oodi-desktop/oodi-desktop" "$out/bin/oodi-desktop" "''${gappsWrapperArgs[@]}"
  '';

  meta = {
    description = "Desktop client for oodi with a bundled server";
    homepage = "https://github.com/oodi-dev/oodi";
    license = lib.licenses.mit;
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    mainProgram = "oodi-desktop";
    platforms = lib.attrNames targets;
  };
}
