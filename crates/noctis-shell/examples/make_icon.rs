//! Writes assets/noctis.ico from the mark drawn in `theme::logo_rgba`:
//! `cargo run -p noctis-shell --example make_icon`
use std::io::Write;

fn main() -> std::io::Result<()> {
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 128, 256];
    let images: Vec<Vec<u8>> = sizes.iter().map(|s| dib(*s)).collect();
    let mut f = std::fs::File::create("assets/noctis.ico")?;
    f.write_all(&[0, 0, 1, 0])?;
    f.write_all(&(sizes.len() as u16).to_le_bytes())?;
    let mut at = 6 + 16 * sizes.len() as u32;
    for (s, d) in sizes.iter().zip(&images) {
        f.write_all(&[*s as u8, *s as u8, 0, 0, 1, 0, 32, 0])?; // 256 is written as 0
        f.write_all(&(d.len() as u32).to_le_bytes())?;
        f.write_all(&at.to_le_bytes())?;
        at += d.len() as u32;
    }
    images.iter().try_for_each(|d| f.write_all(d))
}

/// A bitmap as icons hold it: bottom row first, BGRA, then an unused mask.
fn dib(s: u32) -> Vec<u8> {
    let px = noctis_shell::theme::logo_rgba(s);
    let mut d = vec![];
    for v in [40, s, s * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        d.extend(v.to_le_bytes());
    }
    for row in px.chunks_exact(s as usize * 4).rev() {
        d.extend(row.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]));
    }
    d.resize(d.len() + (s.div_ceil(32) * 4 * s) as usize, 0);
    d
}
