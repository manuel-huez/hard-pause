//! Tauri needs the web UI and the sidecar programs before it can build. A release build
//! must have the real ones (see README.md). Debug builds, such as `cargo check` and
//! `cargo test` in a clean checkout, get empty placeholders so they still compile.

use std::path::Path;

const SIDECARS: [&str; 2] = ["hard-pause-service", "hard-pause"];

fn main() {
    println!("cargo:rerun-if-env-changed=HARD_PAUSE_UPDATE_PUBKEY");
    let release = std::env::var("PROFILE").is_ok_and(|profile| profile == "release");
    let target = std::env::var("TARGET").expect("cargo sets TARGET");
    let extension = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    for name in SIDECARS {
        let path = format!("binaries/{name}-{target}{extension}");
        println!("cargo:rerun-if-changed={path}");
        if !release {
            placeholder(&path, b"");
        } else if std::fs::metadata(&path).map_or(true, |metadata| metadata.len() == 0) {
            panic!("{path} is missing or a placeholder; build and copy the real program first");
        }
    }
    if !release {
        placeholder(
            "../ui/dist/index.html",
            b"<!doctype html><title>Hard Pause</title><p>Run npm run build in desktop/app/ui.</p>\n",
        );
    }
    tauri_build::build();
}

fn placeholder(path: &str, contents: &[u8]) {
    let path = Path::new(path);
    if path.exists() {
        return;
    }
    println!("cargo:warning=using a placeholder for {}", path.display());
    std::fs::create_dir_all(path.parent().expect("a relative file path"))
        .and_then(|()| std::fs::write(path, contents))
        .expect("the placeholder can be written");
}
