//! Icons and thumbnails from Windows, loaded on worker threads.

use crate::listing::Entry;
use crate::win::{Com, wide};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::*;
use windows::core::PCWSTR;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    /// One icon for every file of a type.
    Ext(String, u16),
    /// Programs and shortcuts carry their own icon.
    Icon(PathBuf, u16),
    /// The picture itself; the time makes an edited file load again.
    Thumb(PathBuf, u64, u16),
}

struct Job {
    key: Key,
    path: PathBuf,
}
#[derive(Default)]
struct Queue {
    jobs: Mutex<Vec<Job>>,
    ready: Condvar,
}

pub struct Icons {
    queue: Arc<Queue>,
    done: mpsc::Receiver<(Key, Option<ColorImage>)>,
    /// `None` while loading or when Windows has nothing; with the frame last used.
    cache: HashMap<Key, (Option<TextureHandle>, u64)>,
    frame: u64,
}

const OWN_ICON: [&str; 7] = ["exe", "lnk", "ico", "url", "cur", "msc", "appref-ms"];
const PICTURES: [&str; 26] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff", "heic", "avif", "ico", "svg", "cr2",
    "nef", "dng", "arw", "mp4", "mkv", "mov", "avi", "webm", "wmv", "m4v", "pdf", "psd", "jxl",
];
pub fn is_picture(ext: &str) -> bool {
    PICTURES.contains(&ext)
}

impl Icons {
    pub fn new(ctx: &egui::Context) -> Self {
        let queue = Arc::new(Queue::default());
        let (tx, done) = mpsc::channel();
        for _ in 0..3 {
            let (queue, tx, ctx) = (queue.clone(), tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _com = Com::new();
                loop {
                    let job = {
                        let mut q = queue.jobs.lock().unwrap();
                        loop {
                            // Newest first: what is on screen now matters most.
                            if let Some(j) = q.pop() {
                                break j;
                            }
                            q = queue.ready.wait(q).unwrap();
                        }
                    };
                    let img = load(&job);
                    if tx.send((job.key, img)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self { queue, done, cache: HashMap::new(), frame: 0 }
    }

    /// Once per frame: takes finished images in and drops ones long unseen.
    pub fn update(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        for (key, img) in self.done.try_iter() {
            let tex = img.map(|i| ctx.load_texture("icon", i, TextureOptions::LINEAR));
            self.cache.insert(key, (tex, self.frame));
        }
        if self.cache.len() > 1500 {
            let mut ages: Vec<u64> = self.cache.values().map(|v| v.1).collect();
            ages.sort_unstable();
            let cut = ages[ages.len() - 1000].min(self.frame.saturating_sub(2));
            self.cache.retain(|_, v| v.1 >= cut);
        }
        // Scrolled past before it was loaded: forget it, it is asked for again.
        let mut q = self.queue.jobs.lock().unwrap();
        if q.len() > 300 {
            let n = q.len() - 200;
            for j in q.drain(..n) {
                self.cache.remove(&j.key);
            }
        }
    }

    fn get(&mut self, key: Key, path: PathBuf) -> Option<TextureHandle> {
        if let Some(v) = self.cache.get_mut(&key) {
            v.1 = self.frame;
            return v.0.clone();
        }
        self.cache.insert(key.clone(), (None, self.frame));
        self.queue.jobs.lock().unwrap().push(Job { key, path });
        self.queue.ready.notify_one();
        None
    }

    pub fn icon(&mut self, e: &Entry, px: u16) -> Option<TextureHandle> {
        if OWN_ICON.contains(&e.ext.as_str()) && !e.online_only() {
            self.get(Key::Icon(e.path.clone(), px), e.path.clone())
        } else {
            self.ext_icon(&e.ext, px)
        }
    }
    pub fn ext_icon(&mut self, ext: &str, px: u16) -> Option<TextureHandle> {
        self.get(Key::Ext(ext.to_owned(), px), PathBuf::new())
    }

    /// The icon of a program, or of a place in the shell.
    pub fn place(&mut self, path: &std::path::Path, px: u16) -> Option<TextureHandle> {
        self.get(Key::Icon(path.to_owned(), px), path.to_owned())
    }

    /// The picture when there is one, the icon until then.
    pub fn thumb(&mut self, e: &Entry, px: u16) -> Option<TextureHandle> {
        if is_picture(&e.ext) && !e.online_only() {
            let t = self.get(Key::Thumb(e.path.clone(), e.modified, px), e.path.clone());
            if t.is_some() {
                return t;
            }
        }
        self.icon(e, px.min(96))
    }
}

fn load(job: &Job) -> Option<ColorImage> {
    match &job.key {
        Key::Ext(ext, px) => {
            // Windows needs a real file for this, so the type is asked by name.
            let name = wide(if ext.is_empty() { "file".into() } else { format!("x.{ext}") });
            // SAFETY: strings are NUL-terminated; every handle is freed below.
            unsafe {
                let data = windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW {
                    dwFileAttributes: 0x80, // a normal file
                    ..Default::default()
                };
                let bind = windows::Win32::System::Com::CreateBindCtx(0).ok()?;
                let fake: IFileSystemBindData = FakeFile(data).into();
                bind.RegisterObjectParam(windows::core::w!("File System Bind Data"), &fake).ok()?;
                let dir = std::env::temp_dir();
                let full = wide(dir.join(crate::win::from_wide(&name)));
                let item: IShellItemImageFactory =
                    SHCreateItemFromParsingName(PCWSTR(full.as_ptr()), &bind).ok()?;
                image(&item, *px, SIIGBF_ICONONLY)
            }
        }
        Key::Icon(_, px) | Key::Thumb(_, _, px) => {
            let w = wide(&job.path);
            let flag =
                if matches!(job.key, Key::Icon(..)) { SIIGBF_ICONONLY } else { SIIGBF_THUMBNAILONLY };
            // SAFETY: as above.
            unsafe {
                let item: IShellItemImageFactory =
                    SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
                image(&item, *px, flag)
            }
        }
    }
}

/// Lets the shell answer for a file that doesn't exist, from its name alone.
#[windows::core::implement(IFileSystemBindData)]
struct FakeFile(windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW);
#[allow(non_snake_case)]
impl IFileSystemBindData_Impl for FakeFile_Impl {
    fn SetFindData(
        &self,
        _: *const windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn GetFindData(
        &self,
        out: *mut windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW,
    ) -> windows::core::Result<()> {
        // SAFETY: the shell passes a valid place to write to.
        unsafe { *out = self.0 };
        Ok(())
    }
}

unsafe fn image(item: &IShellItemImageFactory, px: u16, flag: SIIGBF) -> Option<ColorImage> {
    unsafe {
        let size = SIZE { cx: px as i32, cy: px as i32 };
        let bmp = item.GetImage(size, flag | SIIGBF_BIGGERSIZEOK).ok()?;
        let img = pixels(bmp);
        let _ = DeleteObject(bmp.into());
        img
    }
}

unsafe fn pixels(bmp: HBITMAP) -> Option<ColorImage> {
    unsafe {
        let mut b = BITMAP::default();
        if GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as *mut _)) == 0 {
            return None;
        }
        let (w, h) = (b.bmWidth, b.bmHeight.abs());
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
            return None;
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top row first
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let got = GetDIBits(dc, bmp, 0, h as u32, Some(buf.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if got == 0 {
            return None;
        }
        // Pictures without transparency come with alpha 0 everywhere.
        let opaque = buf.chunks_exact(4).all(|p| p[3] == 0);
        let px = buf
            .chunks_exact(4)
            .map(|p| {
                let a = if opaque { 255 } else { p[3] };
                egui::Color32::from_rgba_premultiplied(p[2].min(a), p[1].min(a), p[0].min(a), a)
            })
            .collect();
        Some(ColorImage::new([w as usize, h as usize], px))
    }
}
