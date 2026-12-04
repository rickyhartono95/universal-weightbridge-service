//! Puts the icon and the version stamp into the `.exe` file.
//!
//! The window and the tray already draw the icon from `src/icon_art.rs`, but Windows Explorer, the
//! taskbar pin and the file's Properties dialog read a *resource* inside the PE file — which a Rust
//! binary does not have unless something links it in. So this script takes the same artwork, turns
//! it into a `.ico`, writes a resource script, and lets `windres` compile it.
//!
//! Same artwork, one source: `src/icon_art.rs` is `include!`d here rather than copied, so the shell
//! icon cannot end up looking different from the icon in the window. The version comes from the
//! `VERSION` file at the repository root, the same file `core/build.rs` injects into the HTTP
//! payload — bumping one file moves the footer, the API and the file's Properties together.
//!
//! Only runs for Windows targets; a Linux or macOS build has no PE resource to link.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

include!("src/icon_art.rs");

/// Every size Windows asks for: 16 for the tree view, 24/32/48 for Explorer and the taskbar,
/// 128/256 for the large tile and Alt-Tab.
const SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-changed=../VERSION");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let version = read_version();

    let ico_path = out_dir.join("weightbridge.ico");
    fs::write(&ico_path, build_ico(&SIZES)).expect("menulis .ico ke OUT_DIR");

    let rc_path = out_dir.join("weightbridge.rc");
    let script = resource_script(&ico_path, &version, &four_part(&version));
    fs::write(&rc_path, script).expect("menulis .rc ke OUT_DIR");

    let windres = find_windres();
    let obj_path = out_dir.join("weightbridge_res.o");
    let output = Command::new(&windres)
        .arg(&rc_path)
        .args(["-O", "coff"])
        .arg("-o")
        .arg(&obj_path)
        .output()
        .unwrap_or_else(|e| {
            panic!(
                "cannot run {} ({e}); install mingw-w64 so the .exe can carry its icon:\n  \
                 sudo apt install binutils-mingw-w64-x86-64",
                windres.display()
            )
        });

    if !output.status.success() {
        panic!(
            "{} failed on {}:\n{}{}",
            windres.display(),
            rc_path.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Bins only: there is no library in this crate that wants a resource section.
    println!("cargo:rustc-link-arg-bins={}", obj_path.display());
}

/// `VERSION` at the repository root, the single place a version bump happens.
fn read_version() -> String {
    let path = PathBuf::from("../VERSION");
    let raw = fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "cannot read the VERSION file at {} ({e}); it sits at the repository root",
            path.display()
        )
    });
    let version = raw.trim().to_string();
    assert!(!version.is_empty(), "the VERSION file is empty");
    version
}

/// Windows resource version fields are four numbers, while `VERSION` holds `1.0`.
fn four_part(version: &str) -> [u16; 4] {
    let mut parts = [0u16; 4];
    for (slot, chunk) in parts.iter_mut().zip(version.split('.')) {
        *slot = chunk.trim().parse().unwrap_or_else(|_| {
            panic!("the VERSION file should look like 1.0 or 1.2.3, got {version:?}")
        });
    }
    parts
}

fn find_windres() -> PathBuf {
    // The gnu target ships its tools under a prefix; fall back to a bare `windres` for a host
    // toolchain, which is what mingw installations on Windows often provide.
    let candidates: [&str; 3] = [
        "x86_64-w64-mingw32-windres",
        "windres",
        "llvm-windres",
    ];

    for name in candidates {
        if Command::new(name).arg("--version").output().is_ok() {
            return PathBuf::from(name);
        }
    }

    panic!(
        "no windres found (tried {}); the .exe cannot be given an icon without it.\n\
         Install it with: sudo apt install binutils-mingw-w64-x86-64",
        candidates.join(", ")
    );
}

/// A multi-resolution `.ico` built from the same pixels the window uses.
///
/// Entries are plain 32-bit DIBs rather than PNGs: every Windows version reads them, including the
/// 16×16 tree view that some shell extensions still ask for.
fn build_ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|size| dib(*size)).collect();

    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // 1 = icon
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());

    // Directory entries point past the header and every entry that follows it.
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, image) in sizes.iter().zip(&images) {
        // 256 is encoded as 0 in the single-byte width/height fields.
        out.push(if *size >= 256 { 0 } else { *size as u8 });
        out.push(if *size >= 256 { 0 } else { *size as u8 });
        out.push(0); // palette colours
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }

    for image in images {
        out.extend_from_slice(&image);
    }

    out
}

/// One image: a `BITMAPINFOHEADER`, the pixels bottom-up in BGRA, then the 1-bit AND mask.
fn dib(size: u32) -> Vec<u8> {
    let (rgba, width, height) = rgba(size);
    let mask_row = ((width + 31) / 32 * 4) as usize; // 1bpp rows pad to 4 bytes
    let pixel_bytes = (width * height * 4) as usize;

    let mut out = Vec::with_capacity(40 + pixel_bytes + mask_row * height as usize);

    // biHeight counts both the colour data and the AND mask.
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&((height * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // resolution and palette fields, unused for 32bpp

    // DIBs run bottom-up, and the channels are BGRA — not the RGBA the artwork hands back.
    for y in (0..height).rev() {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }

    // The AND mask is all zeros: transparency is carried by the alpha channel above.
    out.extend(std::iter::repeat(0u8).take(mask_row * height as usize));

    out
}

fn resource_script(ico: &PathBuf, version: &str, four: &[u16; 4]) -> String {
    let comma = |v: &[u16; 4]| format!("{},{},{},{}", v[0], v[1], v[2], v[3]);
    // Resource id 1 for the icon: Explorer insists the lowest id is the application icon.
    format!(
        r#"1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {v}
PRODUCTVERSION {v}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Mestindo"
      VALUE "FileDescription", "Universal Weightbridge Service"
      VALUE "FileVersion", "{label}"
      VALUE "InternalName", "WeightbridgeBridge"
      VALUE "OriginalFilename", "universal-weightbridge-service_{label}.exe"
      VALUE "ProductName", "Universal Weightbridge Service"
      VALUE "ProductVersion", "{label}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = ico.display(),
        v = comma(four),
        label = version
    )
}
