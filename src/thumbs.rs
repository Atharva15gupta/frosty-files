//! Pictures of files and the start of text files, made in the background and kept for a while.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::{Duration, Instant};

use eframe::egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::PropertiesSystem::{PDFF_DEFAULT, PSFormatForDisplayAlloc, PSGetPropertyKeyFromName};
use windows::Win32::UI::Shell::{IShellItem2, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::{archive, ops};

/// File, when it was changed, and the size in pixels, or 0 for its text, or `FACTS`.
type Key = (PathBuf, u64, u32);

#[derive(Clone)]
pub enum Made {
    /// And since when it is there.
    Image(TextureHandle, Instant),
    Text(Arc<str>),
    Nothing,
}

#[derive(Default)]
struct State {
    /// Latest last, and done first: that is what is on screen now.
    queue: Vec<Key>,
    busy: HashSet<Key>,
    ready: HashMap<Key, (Made, Instant)>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
pub struct Thumbs {
    shared: Arc<Shared>,
    started: Once,
}

const KEEP: usize = 400;
const FACTS: u32 = u32::MAX;

impl Thumbs {
    pub fn image(&self, ctx: &Context, path: &Path, modified: u64, pixels: u32) -> Option<Made> {
        self.get(ctx, (path.to_owned(), modified, pixels.max(1)))
    }

    pub fn text(&self, ctx: &Context, path: &Path, modified: u64) -> Option<Made> {
        self.get(ctx, (path.to_owned(), modified, 0))
    }

    /// What Windows knows about it, a line each.
    pub fn facts(&self, ctx: &Context, path: &Path, modified: u64) -> Option<Made> {
        self.get(ctx, (path.to_owned(), modified, FACTS))
    }

    /// None while it is being made; the window redraws when it is there.
    fn get(&self, ctx: &Context, key: Key) -> Option<Made> {
        self.started.call_once(|| {
            for _ in 0..3 {
                let (shared, ctx) = (Arc::downgrade(&self.shared), ctx.clone());
                ops::in_background(move || {
                    while let Some(shared) = shared.upgrade() {
                        shared.work(&ctx);
                    }
                });
            }
        });
        let mut s = self.shared.state.lock().unwrap();
        if let Some((made, used)) = s.ready.get_mut(&key) {
            *used = Instant::now();
            return Some(made.clone());
        }
        if !s.busy.contains(&key) && !s.queue.contains(&key) {
            s.queue.push(key);
            // Scrolled past long ago; asked for again if it comes back.
            let old = s.queue.len().saturating_sub(200);
            s.queue.drain(..old);
            self.shared.wake.notify_one();
        }
        None
    }
}

impl Shared {
    /// Makes one thing, or returns after a while so that the thread can see the app is gone.
    fn work(&self, ctx: &Context) {
        let mut s = self.state.lock().unwrap();
        if s.queue.is_empty() {
            s = self.wake.wait_timeout(s, Duration::from_secs(1)).unwrap().0;
        }
        let Some(key) = s.queue.pop() else { return };
        s.busy.insert(key.clone());
        drop(s);
        let make = |path: &Path| match key.2 {
            0 => text(path).map(|t| Made::Text(t.into())),
            FACTS => facts(path).map(|t| Made::Text(t.into())),
            px => image(path, px).ok().map(|i| Made::Image(ctx.load_texture("thumb", i, TextureOptions::LINEAR), Instant::now())),
        };
        let made = if key.0.exists() { make(&key.0) } else { archive::peek(&key.0, make) }.unwrap_or(Made::Nothing);
        let mut s = self.state.lock().unwrap();
        s.busy.remove(&key);
        if s.ready.len() > KEEP {
            s.ready.retain(|_, (_, used)| used.elapsed() < Duration::from_secs(3));
        }
        s.ready.insert(key, (made, Instant::now()));
        drop(s);
        ctx.request_repaint();
    }
}

/// What Explorer would show: a preview, or else the icon.
fn image(path: &Path, pixels: u32) -> Result<ColorImage> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        && let Some(page) = first_page(path, pixels)
    {
        return Ok(page);
    }
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        let bitmap = item.GetImage(SIZE { cx: pixels as i32, cy: pixels as i32 }, SIIGBF_RESIZETOFIT)?;
        let image = read(bitmap);
        let _ = DeleteObject(bitmap.into());
        image.ok_or_else(windows::core::Error::from_thread)
    }
}

fn first_page(path: &Path, pixels: u32) -> Option<ColorImage> {
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode};
    use windows::Storage::{StorageFile, Streams::InMemoryRandomAccessStream};
    if elsewhere(path)? {
        return None;
    }
    let path = HSTRING::from(path.as_os_str());
    // Waiting would block on this thread, which has a window's COM.
    std::thread::spawn(move || -> Result<ColorImage> {
        let file = StorageFile::GetFileFromPathAsync(&path)?.join()?;
        let page = PdfDocument::LoadFromFileAsync(&file)?.join()?.GetPage(0)?;
        let (size, options, out) = (page.Size()?, PdfPageRenderOptions::new()?, InMemoryRandomAccessStream::new()?);
        let scale = pixels as f32 / size.Width.max(size.Height).max(1.0);
        options.SetDestinationWidth(((size.Width * scale) as u32).max(1))?;
        options.SetDestinationHeight(((size.Height * scale) as u32).max(1))?;
        page.RenderWithOptionsToStreamAsync(&out, &options)?.join()?;
        let image = BitmapDecoder::CreateAsync(&out)?.join()?;
        let (w, h) = (image.PixelWidth()?, image.PixelHeight()?);
        let bytes = image.GetPixelDataTransformedAsync(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Premultiplied, &BitmapTransform::new()?, ExifOrientationMode::IgnoreExifOrientation, ColorManagementMode::DoNotColorManage)?.join()?.DetachPixelData()?;
        Ok(ColorImage::from_rgba_premultiplied([w as usize, h as usize], &bytes))
    }).join().ok()?.ok()
}

fn facts(path: &Path) -> Option<String> {
    const ASKED: [(&str, PCWSTR); 12] = [
        ("Picture", w!("System.Image.Dimensions")), ("Taken", w!("System.Photo.DateTaken")), ("Camera", w!("System.Photo.CameraModel")),
        ("Length", w!("System.Media.Duration")), ("Width", w!("System.Video.FrameWidth")), ("Height", w!("System.Video.FrameHeight")),
        ("Artist", w!("System.Music.Artist")), ("Album", w!("System.Music.AlbumTitle")), ("Title", w!("System.Title")),
        ("Author", w!("System.Author")), ("Pages", w!("System.Document.PageCount")), ("Version", w!("System.FileVersion")),
    ];
    if elsewhere(path)? {
        return None;
    }
    let item: IShellItem2 = unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None) }.ok()?;
    let lines: Vec<_> = ASKED.iter().filter_map(|(label, name)| unsafe {
        let mut key = Default::default();
        PSGetPropertyKeyFromName(*name, &mut key).ok()?;
        let value = item.GetProperty(&key).ok()?;
        let shown = PSFormatForDisplayAlloc(&key, &value, PDFF_DEFAULT).ok()?;
        let text = shown.to_string();
        CoTaskMemFree(Some(shown.0 as _));
        let text = text.ok()?;
        (!text.trim().is_empty()).then(|| format!("{label}\t{}", text.trim()))
    }).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Files that are only in the cloud would be downloaded by reading them.
fn elsewhere(path: &Path) -> Option<bool> {
    Some(std::fs::metadata(path).ok()?.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0)
}

unsafe fn read(bitmap: HBITMAP) -> Option<ColorImage> {
    let mut b = BITMAP::default();
    unsafe { GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some(&raw mut b as _)) };
    let (w, h) = (b.bmWidth, b.bmHeight.abs());
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        // Negative means the top row comes first.
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut pixels = vec![[0u8; 4]; (w * h) as usize];
    let lines = unsafe {
        let dc = GetDC(None);
        let lines = GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr() as _), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        lines
    };
    if lines == 0 {
        return None;
    }
    // Pictures without transparency leave that byte empty.
    let solid = pixels.iter().all(|p| p[3] == 0);
    let color = |[b, g, r, a]: [u8; 4]| Color32::from_rgba_premultiplied(r, g, b, if solid { 255 } else { a });
    Some(ColorImage::new([w as usize, h as usize], pixels.into_iter().map(color).collect()))
}

const LINES: usize = 600;

fn text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || elsewhere(path)? {
        return None;
    }
    if archive::is_archive(&path.to_string_lossy().to_lowercase()) {
        let mut all = ops::list(path).ok()?;
        ops::sort(&mut all, ops::SortBy::Name, false);
        return Some(all.iter().take(LINES).map(|e| if e.is_dir { format!("{}\\", e.label) } else { e.label.clone() }).collect::<Vec<_>>().join("\n"));
    }
    let mut bytes = vec![];
    std::fs::File::open(path).ok()?.take(32 << 10).read_to_end(&mut bytes).ok()?;
    let text = match &bytes[..] {
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        b if b.contains(&0) || b.starts_with(b"%PDF") => return None,
        b => String::from_utf8_lossy(b).trim_start_matches('\u{FEFF}').to_owned(),
    };
    Some(text.lines().take(LINES).map(|l| l.replace('\t', "    ")).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_pictures_and_text() {
        let dir = std::env::temp_dir().join(format!("fm-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A 40 x 20 bitmap, all red.
        let mut bmp = b"BM".to_vec();
        for n in [54 + 2400u32, 0, 54, 40, 40, 20, 1 | 24 << 16, 0, 2400, 0, 0, 0, 0] {
            bmp.extend(n.to_le_bytes());
        }
        bmp.extend([0u8, 0, 255].repeat(800));
        for (name, bytes) in [("red.bmp", &bmp[..]), ("a.txt", b"\xEF\xBB\xBFone\ttwo\r\nthree"), ("b.txt", b"\xFF\xFEh\0i\0"), ("c.bin", b"a\0b")] {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        assert_eq!(text(&dir.join("a.txt")).unwrap(), "one    two\nthree");
        assert_eq!(text(&dir.join("b.txt")).unwrap(), "hi");
        assert!(text(&dir.join("c.bin")).is_none() && text(&dir).is_none());

        let (ctx, thumbs) = (Context::default(), Thumbs::default());
        let wait = |name: &str| {
            (0..500).find_map(|_| {
                std::thread::sleep(Duration::from_millis(10));
                thumbs.image(&ctx, &dir.join(name), 1, 32)
            })
        };
        let Some(Made::Image(red, _)) = wait("red.bmp") else { panic!("no picture") };
        assert_eq!(red.resolution()[0], red.resolution()[1] * 2);
        assert!(matches!(wait("missing"), Some(Made::Nothing)));
        std::thread::spawn({
            let file = dir.join("red.bmp");
            move || {
                let red = image(&file, 32).unwrap();
                assert!(red.pixels().iter().all(|p| p.r() > 240 && p.g() < 15 && p.a() == 255));
            }
        }).join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
