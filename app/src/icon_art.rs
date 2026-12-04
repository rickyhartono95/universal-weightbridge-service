// The icon, drawn as pixels.
//
// One drawing, three places: the window, the tray, and — through `build.rs`, which `include!`s this
// file and turns it into an `.ico` — the `.exe` file itself. Keeping the artwork as code rather
// than a checked-in bitmap means the shell icon, the taskbar icon and the tray icon cannot drift
// apart, and there is no binary blob in the repository to keep in sync.
//
// No `//!` module docs here on purpose: `include!` pastes this text into the middle of `build.rs`,
// where an inner attribute is not allowed. Nothing here may depend on egui, tray-icon or any other
// crate — the build script does not have them.

/// Draw the icon at `size` × `size` and return straight RGBA bytes, top-down.
pub fn rgba(size: u32) -> (Vec<u8>, u32, u32) {
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let bg = [0x25, 0x63, 0xeb, 0xff];
    let fg = [0xff, 0xff, 0xff, 0xff];
    let radius = size as f32 * 0.22;

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Rounded square: distance to the nearest corner arc centre. Points outside the radius
            // (the corners) stay transparent — a plain box test would fill them and the icon would
            // read as a solid tile.
            let cx = fx.clamp(radius, size as f32 - radius);
            let cy = fy.clamp(radius, size as f32 - radius);
            let dx = fx - cx;
            let dy = fy - cy;
            if dx * dx + dy * dy <= radius * radius {
                put(&mut pixels, size, x, y, bg);
            }
        }
    }

    // A balance: top bar, centre post, two pans with their hangers, and the base.
    fill_rect(&mut pixels, size, 0.18, 0.30, 0.82, 0.38, fg);
    fill_rect(&mut pixels, size, 0.46, 0.30, 0.54, 0.79, fg);
    fill_rect(&mut pixels, size, 0.22, 0.52, 0.40, 0.58, fg);
    fill_rect(&mut pixels, size, 0.60, 0.52, 0.78, 0.58, fg);
    fill_rect(&mut pixels, size, 0.24, 0.58, 0.38, 0.66, fg);
    fill_rect(&mut pixels, size, 0.62, 0.58, 0.76, 0.66, fg);
    fill_rect(&mut pixels, size, 0.30, 0.38, 0.32, 0.52, fg);
    fill_rect(&mut pixels, size, 0.68, 0.38, 0.70, 0.52, fg);
    fill_rect(&mut pixels, size, 0.34, 0.72, 0.66, 0.79, fg);

    (pixels, size, size)
}

fn put(pixels: &mut [u8], size: u32, x: u32, y: u32, color: [u8; 4]) {
    if x >= size || y >= size {
        return;
    }
    let index = ((y * size + x) * 4) as usize;
    pixels[index..index + 4].copy_from_slice(&color);
}

/// Fill a box given in relative coordinates (0.0–1.0) of the icon size.
fn fill_rect(pixels: &mut [u8], size: u32, x0: f32, y0: f32, x1: f32, y1: f32, color: [u8; 4]) {
    let (px0, py0) = ((x0 * size as f32) as u32, (y0 * size as f32) as u32);
    let (px1, py1) = ((x1 * size as f32) as u32, (y1 * size as f32) as u32);
    for y in py0..py1.min(size) {
        for x in px0..px1.min(size) {
            put(pixels, size, x, y, color);
        }
    }
}
