use std::env;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let vendor = manifest.join("vendor");

    println!("cargo:rerun-if-changed=build.rs");

    match target_os.as_str() {
        "macos" => {
            let dir = vendor.join("ghostty-vt.xcframework/macos-arm64_x86_64");
            link(&dir, "ghostty-vt", false);
            println!("cargo:rustc-link-lib=c++");
        }
        "linux" => {
            let dir = vendor.join("libghostty-vt-linux");
            link(&dir, "ghostty-vt", false);
            println!("cargo:rustc-link-lib=m");
            println!("cargo:rustc-link-lib=pthread");
        }
        "windows" => {
            let dir = vendor.join("libghostty-vt-windows/lib");
            link(&dir, "ghostty-vt-static", true);
            println!("cargo:rustc-link-lib=ws2_32");
        }
        other => panic!("unsupported target OS for libghostty-vt: {other}"),
    }
}

fn link(dir: &Path, name: &str, windows: bool) {
    let expected = if windows {
        dir.join(format!("{name}.lib"))
    } else {
        dir.join(format!("lib{name}.a"))
    };
    if !expected.exists() {
        panic!(
            "libghostty-vt for this target is missing at {}. Download the official libghostty-vt \
             binary for the target (https://lib.ghostty.org/vt/) and unpack it there.",
            expected.display()
        );
    }
    println!("cargo:rerun-if-changed={}", expected.display());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static={name}");
}
