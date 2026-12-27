{ pkgs ? import <nixpkgs> { } }:
let
  blood = pkgs.stdenv.mkDerivation rec {
    pname = "blood";
    version = "0.0.24";
    src = pkgs.fetchurl {
      url = "https://github.com/anomalyco/blood/releases/download/v${version}/blood-${version}-linux-x86_64.tar.gz";
      sha256 = "e17a873659d8efbc8b772a50fdfda5d4caa34918f03d69b7bbc519028aceda94";
    };
    sourceRoot = ".";
    dontStrip = true;
    installPhase = ''
      mkdir -p $out/bin
      cp -r blood blood-dev std-store $out/bin/
      for binary in $out/bin/blood{,-dev}; do
        patchelf --set-interpreter "$(cat $NIX_CC/nix-support/dynamic-linker)" "$binary"
      done
    '';
  };
in
pkgs.mkShell {
  packages = [ blood pkgs.clang ];
  BLOOD_CC = "${pkgs.clang}/bin/clang";
}
