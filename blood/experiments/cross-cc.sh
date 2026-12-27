#!/usr/bin/env bash
set -eu

# Clang compiles Blood's IR. Zig supplies the cross-linker and target libc.
if [[ $1 != @* && $1 != -static ]]; then
    exec "$BLOOD_CLANG" "$@"
fi
args=()
for flag in "$@"; do
    case "$flag" in
        --target=arm64-apple-*) args+=(-target aarch64-macos.15.0) ;;
        --target=x86_64-apple-*) args+=(-target x86_64-macos.15.0) ;;
        --target=x86_64-*-linux-musl) args+=(-target x86_64-linux-musl -static) ;;
        --target=aarch64-*-linux-musl) args+=(-target aarch64-linux-musl -static) ;;
        -Wl,--push-state|-Wl,--pop-state|-Wl,-z,nopack-relative-relocs|-static|-B*linux-musl/*|-L*linux-musl|--sysroot=*|--gcc-toolchain=*|-F/System/Library/Frameworks|-F/Library/Frameworks) ;;
        *) args+=("$flag") ;;
    esac
done
exec zig cc "${args[@]}"
