//! The application version has exactly one source: the `VERSION` file at the repository root.
//!
//! `CARGO_PKG_VERSION` cannot carry it, because Cargo insists on a full `x.y.z` semver while the
//! shipped label is `1.0`. That mismatch is precisely how the GUI footer and `GET /api/status`
//! came to announce two different versions for the same binary. Reading the file here keeps the
//! footer, the HTTP payload, and the `.exe` filename in step — and `rerun-if-changed` makes a
//! version bump rebuild the crates that embed it, so the label cannot go stale after an edit.

use std::path::Path;

fn main() {
    let path = Path::new("../VERSION");
    println!("cargo:rerun-if-changed={}", path.display());

    let raw = std::fs::read_to_string(path).unwrap_or_else(|e| {
        panic!(
            "cannot read the VERSION file at {} ({e}); it lives at the repository root and is \
             shared with build-windows.sh and build-windows.ps1",
            path.display()
        )
    });

    let version = raw.trim();

    assert!(
        !version.is_empty(),
        "the VERSION file at {} is empty",
        path.display()
    );

    println!("cargo:rustc-env=WB_VERSION={version}");
}
