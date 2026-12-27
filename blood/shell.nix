{ pkgs ? import <nixpkgs> { }, cross ? false, corpus ? false }:
let
  sysroot = pkgs.runCommand "blood-musl-sysroot" { } ''
    mkdir -p $out/usr/lib
    ln -s ${pkgs.musl.out}/lib $out/usr/lib/x86_64-linux-musl
    ln -s ${pkgs.pkgsCross.aarch64-multiplatform-musl.musl.out}/lib $out/usr/lib/aarch64-linux-musl
  '';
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
      mkdir -p $out/share/blood
      cp LICENSE THIRD-PARTY-NOTICES.md UNICODE-LICENSE.txt $out/share/blood/
      cp -r blood blood-dev std-store $out/bin/
      for binary in $out/bin/blood{,-dev}; do
        patchelf --set-interpreter "$(cat $NIX_CC/nix-support/dynamic-linker)" "$binary"
      done
    '';
  };
in
pkgs.mkShell {
  packages = [ blood pkgs.clang pkgs.git pkgs.jq pkgs.python3 pkgs.time ]
    ++ pkgs.lib.optionals cross [ pkgs.zig pkgs.qemu-user ];
  BLOOD_MUSL_SYSROOT = if cross then sysroot else "";
  BLOOD_NOTICES = "${blood}/share/blood";
  MUSL_COPYRIGHT = if cross then "${pkgs.zig}/lib/zig/libc/musl/COPYRIGHT" else "";
  BLOOD_CC = "${pkgs.clang}/bin/clang";
  CALDIR_ICAL_FIXTURES = if corpus then pkgs.fetchFromGitHub {
    owner = "collective";
    repo = "icalendar";
    tag = "v6.3.2";
    hash = "sha256-EnG6zPaKKTgLw2DxWOyBkxlFuqtURpBlxy1aoZjX/TQ=";
  } else "";
  CALDIR_REC_FIXTURES = if corpus then pkgs.fetchFromGitHub {
    owner = "niccokunzmann";
    repo = "python-recurring-ical-events";
    tag = "v3.9.0";
    hash = "sha256-hBZg1u6JtWGC+l1D1M18al6OQ298Z76tkiqYrBQYIzQ=";
  } else "";
}
