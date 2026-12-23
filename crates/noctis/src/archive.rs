//! ZIP: pack a selection, unpack into a new folder.

use crate::fileops::free_name;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub fn compress(paths: &[PathBuf]) -> Result<PathBuf, String> {
    // Search results can hold a folder and something inside it: pack that once.
    let paths: Vec<PathBuf> = paths
        .iter()
        .filter(|p| !paths.iter().any(|o| o != *p && p.starts_with(o)))
        .cloned()
        .collect();
    let first = paths.first().ok_or("Nothing selected")?;
    let dir = first.parent().ok_or("A whole drive can't be compressed")?;
    // Names in the archive start below the folder that holds everything.
    let base = dir
        .ancestors()
        .find(|a| paths.iter().all(|p| p.parent().is_some_and(|d| d.starts_with(a))))
        .ok_or("Items on different drives can't go into one ZIP")?;
    let stem = if paths.len() == 1 { first.file_stem() } else { dir.file_name() };
    let stem = stem.map_or("Archive".into(), |s| s.to_string_lossy());
    let out = free_name(dir, &stem, "zip");
    let fail = |e| format!("Can't compress: {e}");
    let file = File::create_new(&out).map_err(fail)?;
    let r = pack(&paths, base, &out, file);
    if r.is_err() {
        let _ = fs::remove_file(&out); // ours, and only half written
    }
    r.map(|_| out).map_err(fail)
}

fn pack(paths: &[PathBuf], base: &Path, out: &Path, file: File) -> io::Result<()> {
    let mut z = ZipWriter::new(BufWriter::new(file));
    let mut todo: Vec<PathBuf> = paths.iter().rev().cloned().collect();
    while let Some(p) = todo.pop() {
        if p == out {
            continue; // never the archive itself
        }
        let name = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
        let meta = p.symlink_metadata()?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let opt = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(meta.len() > u32::MAX as u64 / 2);
        if meta.is_dir() {
            z.add_directory(name, opt).map_err(io::Error::other)?;
            for e in fs::read_dir(&p)? {
                todo.push(e?.path());
            }
        } else {
            z.start_file(name, opt).map_err(io::Error::other)?;
            io::copy(&mut BufReader::new(File::open(&p)?), &mut z)?;
        }
    }
    io::Write::flush(&mut z.finish().map_err(io::Error::other)?)
}

/// Unpacks into a new folder beside the archive, never over existing files.
pub fn extract(archive: &Path) -> Result<PathBuf, String> {
    let err = |e: &dyn std::fmt::Display| format!("Can't extract: {e}");
    let dir = archive.parent().ok_or("No folder to extract to")?;
    let stem = archive.file_stem().map_or("Archive".into(), |s| s.to_string_lossy());
    let file = File::open(archive).map_err(|e| err(&e))?;
    let mut z = ZipArchive::new(BufReader::new(file)).map_err(|e| err(&e))?;
    let out = free_name(dir, &stem, "");
    fs::create_dir(&out).map_err(|e| err(&e))?;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| err(&e))?;
        // `None` for names that would land outside the folder ("../../x").
        let Some(rel) = f.enclosed_name() else {
            return Err(format!("\"{}\" would be written outside the folder; stopped", String::from_utf8_lossy(f.name_raw())));
        };
        let to = out.join(rel);
        if f.is_dir() {
            fs::create_dir_all(&to).map_err(|e| err(&e))?;
            continue;
        }
        if let Some(p) = to.parent() {
            fs::create_dir_all(p).map_err(|e| err(&e))?;
        }
        let mut w = BufWriter::new(File::create(&to).map_err(|e| err(&e))?);
        io::copy(&mut f, &mut w).map_err(|e| err(&e))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let d = std::env::temp_dir().join(format!("noctis-zip-{}", std::process::id()));
        fs::create_dir_all(d.join("docs/empty")).unwrap();
        fs::write(d.join("docs/å.txt"), "hello").unwrap();
        let z = compress(&[d.join("docs")]).unwrap();
        assert_eq!(z, d.join("docs.zip"));
        let out = extract(&z).unwrap();
        assert_eq!(out, d.join("docs (2)"));
        assert_eq!(fs::read_to_string(out.join("docs/å.txt")).unwrap(), "hello");
        assert!(out.join("docs/empty").is_dir());
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn packs_nested_and_scattered_selections_once() {
        let d = std::env::temp_dir().join(format!("noctis-nest-{}", std::process::id()));
        fs::create_dir_all(d.join("x/sub")).unwrap();
        fs::create_dir_all(d.join("y/deep")).unwrap();
        fs::write(d.join("x/sub/a.txt"), "a").unwrap();
        fs::write(d.join("y/deep/b.txt"), "b").unwrap();
        // The inner one first: the archive used to land inside "x" and pack itself.
        let z = compress(&[d.join("x/sub"), d.join("x"), d.join("y/deep/b.txt")]).unwrap();
        assert_eq!(z.parent(), Some(d.as_path()));
        let mut z = ZipArchive::new(File::open(z).unwrap()).unwrap();
        let mut names: Vec<String> =
            (0..z.len()).map(|i| String::from_utf8(z.by_index(i).unwrap().name_raw().to_vec()).unwrap()).collect();
        names.sort();
        assert_eq!(names, ["x/", "x/sub/", "x/sub/a.txt", "y/deep/b.txt"]);
        assert!(compress(&[r"C:\a\b".into(), r"D:\c\d".into()]).unwrap_err().contains("different drives"));
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn refuses_paths_outside() {
        let d = std::env::temp_dir().join(format!("noctis-slip-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let p = d.join("bad.zip");
        let mut z = ZipWriter::new(File::create(&p).unwrap());
        z.start_file("../../evil.txt", SimpleFileOptions::default()).unwrap();
        z.finish().unwrap();
        assert!(extract(&p).is_err());
        assert!(!d.parent().unwrap().parent().unwrap().join("evil.txt").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
