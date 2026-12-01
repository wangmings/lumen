# libghostty-vt

This directory vendors the official standalone Ghostty VT engine used by Lumen's
terminal core.

- Version: 1.0.3
- Source: https://github.com/ghostty-org/ghostty/releases/tag/tip
- Artifact: `ghostty-vt.xcframework.zip`
- License: MIT (see `ghostty-vt.LICENSE`)

The macOS artifact is a universal (`arm64` + `x86_64`) static library with the
public C headers. It was unpacked from the official release asset; no upstream
source tree is vendored.

## Re-download / update

```bash
curl -L -o ghostty-vt.xcframework.zip \
  https://github.com/ghostty-org/ghostty/releases/download/tip/ghostty-vt.xcframework.zip
unzip -q ghostty-vt.xcframework.zip -d vendor/
```

## Other platforms

`build.rs` looks for:

- Linux: `vendor/libghostty-vt-linux/libghostty-vt.a`
- Windows: `vendor/libghostty-vt-windows/lib/ghostty-vt-static.lib`

Place the matching official binary there (see https://lib.ghostty.org/vt/), or
build libghostty-vt from its published source tarball for that target.
