//! Looks into files: for a text, or for files that are the same.

use std::collections::HashMap;
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dig {
    Text,
    Same,
    /// The files with a label of this colour.
    Label(u8),
}

/// A file, and the line the text is in or the number of the group it belongs to.
pub enum Found {
    Line(PathBuf, String),
    Same(PathBuf, u32),
}

/// More can't be looked through by a person anyway.
pub const MOST: usize = 1000;
const LONGEST: u64 = 64 << 20;

fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)
}

/// Calls `look` for every file in `root` and below, on several threads.
fn walk(root: &Path, hidden: bool, stop: &(dyn Fn() -> bool + Sync), look: &(dyn Fn(PathBuf, u64) + Sync)) {
    // Folders to list, and files with their size.
    let work = Mutex::new(vec![(root.to_owned(), None)]);
    // Counts what is in `work` or being worked on, so an empty list alone doesn't end it.
    let left = AtomicUsize::new(1);
    std::thread::scope(|s| for _ in 0..threads() {
        s.spawn(|| while left.load(Ordering::Acquire) > 0 && !stop() {
            let next = work.lock().unwrap().pop();
            match next {
                None => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Some((file, Some(size))) => look(file, size),
                Some((dir, None)) => {
                    let inside = list(&dir, hidden);
                    left.fetch_add(inside.len(), Ordering::AcqRel);
                    work.lock().unwrap().extend(inside);
                }
            }
            left.fetch_sub(1, Ordering::AcqRel);
        });
    });
}

fn list(dir: &Path, hidden: bool) -> Vec<(PathBuf, Option<u64>)> {
    // Files that are only online would be downloaded by reading them.
    const ONLINE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
    let Ok(items) = fs::read_dir(dir) else { return vec![] };
    items.flatten().filter_map(|item| {
        let meta = item.metadata().ok()?;
        let bits = meta.file_attributes();
        // Links can lead in circles, or to files seen elsewhere.
        if meta.is_symlink() || (!hidden && bits & 0x2 != 0) || (!meta.is_dir() && bits & ONLINE != 0) {
            return None;
        }
        Some((item.path(), (!meta.is_dir()).then(|| meta.len())))
    }).collect()
}

/// Hands on what was found so far a few times a second, until `work` is done.
fn tell_along(tell: &(dyn Fn(Vec<Found>) + Sync), work: impl FnOnce(&Mutex<Vec<Found>>) + Send) {
    let (found, done) = (Mutex::new(vec![]), AtomicBool::new(false));
    std::thread::scope(|s| {
        s.spawn(|| {
            work(&found);
            done.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            for _ in 0..20 {
                if !done.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            let some = std::mem::take(&mut *found.lock().unwrap());
            if !some.is_empty() {
                tell(some);
            }
        }
    });
    let rest = found.into_inner().unwrap();
    if !rest.is_empty() {
        tell(rest);
    }
}

/// Files with `text` in them. Capital letters don't matter.
/// shortcut: plain text only, up to 64 MB; add readers for Word and PDF if people miss them
pub fn text(root: &Path, text: &str, hidden: bool, stop: &(dyn Fn() -> bool + Sync), tell: &(dyn Fn(Vec<Found>) + Sync)) {
    let text = text.to_lowercase();
    let count = AtomicUsize::new(0);
    let stop = || stop() || count.load(Ordering::Relaxed) >= MOST;
    tell_along(tell, |found| walk(root, hidden, &stop, &|path, size| {
        if size > 0 && size <= LONGEST
            && let Ok(Some(bytes)) = read(&path, size)
            && let Some(line) = line_with(&bytes, &text)
            && count.fetch_add(1, Ordering::Relaxed) < MOST
        {
            found.lock().unwrap().push(Found::Line(path, line));
        }
    }));
}

/// The whole file. None if its start shows that it isn't text, which saves reading the rest.
fn read(path: &Path, size: u64) -> io::Result<Option<Vec<u8>>> {
    let (mut file, mut bytes) = (File::open(path)?, Vec::with_capacity(size as usize + 1));
    file.by_ref().take(8000).read_to_end(&mut bytes)?;
    if bytes.contains(&0) && !bytes.starts_with(&[0xFF, 0xFE]) {
        return Ok(None);
    }
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// The first line that has `text`, which is in small letters.
fn line_with(bytes: &[u8], text: &str) -> Option<String> {
    let wide: String;
    let bytes = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        wide = String::from_utf16_lossy(&units);
        wide.as_bytes()
    } else {
        bytes
    };
    // Only this keeps every letter in its place, so the line can be shown as it was written.
    let (small, shown) = if text.is_ascii() {
        (bytes.to_ascii_lowercase(), None)
    } else {
        let small = String::from_utf8_lossy(bytes).to_lowercase().into_bytes();
        (small.clone(), Some(small))
    };
    let shown = shown.as_deref().unwrap_or(bytes);
    let at = memchr::memmem::find(&small, text.as_bytes())?;
    let start = memchr::memrchr(b'\n', &shown[..at]).map_or(0, |i| i + 1).max(at.saturating_sub(60));
    let end = memchr::memchr(b'\n', &shown[at..]).map_or(shown.len(), |i| at + i).min(at + text.len() + 140);
    Some(String::from_utf8_lossy(&shown[start..end]).replace(['\r', '\t'], " ").trim_matches([' ', '\u{FFFD}']).to_owned())
}

/// Files that have the same content, biggest first. Empty files don't count.
pub fn same(root: &Path, hidden: bool, stop: &(dyn Fn() -> bool + Sync), tell: &(dyn Fn(Vec<Found>) + Sync)) {
    let sizes = Mutex::new(HashMap::<u64, Vec<PathBuf>>::new());
    walk(root, hidden, stop, &|path, size| if size > 0 {
        sizes.lock().unwrap().entry(size).or_default().push(path);
    });
    let mut sizes: Vec<_> = sizes.into_inner().unwrap().into_iter().filter(|s| s.1.len() > 1).collect();
    sizes.sort_by_key(|s| s.0);
    let (work, keys) = (Mutex::new(sizes), [RandomState::new(), RandomState::new()]);
    let (count, groups) = (AtomicUsize::new(0), AtomicUsize::new(0));
    tell_along(tell, |found| std::thread::scope(|s| for _ in 0..threads() {
        s.spawn(|| while !stop() && count.load(Ordering::Relaxed) < MOST {
            let Some((size, paths)) = work.lock().unwrap().pop() else { return };
            // Most files of one size differ early on, so few are read whole.
            const START: u64 = 64 << 10;
            for some in split(paths, |p| print(p, START, &keys, stop)) {
                let groups_of = if size <= START { vec![some] } else { split(some, |p| print(p, u64::MAX, &keys, stop)) };
                for group in groups_of {
                    let number = groups.fetch_add(1, Ordering::Relaxed) as u32;
                    count.fetch_add(group.len(), Ordering::Relaxed);
                    // In one go, so a group is never told of in two parts.
                    found.lock().unwrap().extend(group.into_iter().map(|p| Found::Same(p, number)));
                }
            }
        });
    }));
}

type Print = (u64, u64);

/// Groups of two or more with the same print. Names of one and the same file count once.
fn split(paths: Vec<PathBuf>, print: impl Fn(&Path) -> io::Result<(Print, (u32, u64))>) -> Vec<Vec<PathBuf>> {
    let mut groups = HashMap::<Print, Vec<((u32, u64), PathBuf)>>::new();
    for path in paths {
        if let Ok((print, file)) = print(&path) {
            let group = groups.entry(print).or_default();
            if group.iter().all(|g| g.0 != file) {
                group.push((file, path));
            }
        }
    }
    groups.into_values().filter(|g| g.len() > 1).map(|g| g.into_iter().map(|f| f.1).collect()).collect()
}

/// 128 bits that differ when the first `most` bytes do, and which file on which drive it is.
fn print(path: &Path, most: u64, keys: &[RandomState; 2], stop: &(dyn Fn() -> bool + Sync)) -> io::Result<(Print, (u32, u64))> {
    let file = File::open(path)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let (mut a, mut b) = (keys[0].build_hasher(), keys[1].build_hasher());
    let (mut file, mut part) = (file.take(most), vec![0; 256 << 10]);
    loop {
        // Filled up, as the hash depends on where the parts end.
        let mut full = 0;
        while full < part.len() {
            match file.read(&mut part[full..])? {
                0 => break,
                n => full += n,
            }
        }
        a.write(&part[..full]);
        b.write(&part[..full]);
        if full < part.len() {
            break;
        }
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
    }
    Ok(((a.finish(), b.finish()), (info.dwVolumeSerialNumber, (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fm-dig-{name}-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub/deep")).unwrap();
        dir
    }

    #[test]
    fn finds_text_in_files() {
        let dir = dir("text");
        fs::write(dir.join("a.txt"), "first\r\n\tThe Needle is here\r\nlast").unwrap();
        fs::write(dir.join("sub/deep/b.md"), "x ÄPFEL needles").unwrap();
        fs::write(dir.join("sub/c.bin"), b"\0\0needle").unwrap();
        fs::write(dir.join("d.txt"), [&[0xFF, 0xFE][..], &"wide needle".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()].concat()).unwrap();
        fs::write(dir.join("e.txt"), "nothing").unwrap();
        let look = |what: &str, stop: bool| {
            let out = Mutex::new(vec![]);
            text(&dir, what, false, &|| stop, &|f| out.lock().unwrap().extend(f));
            let mut out: Vec<_> = out.into_inner().unwrap().into_iter().map(|f| match f {
                Found::Line(p, line) => (p.file_name().unwrap().to_str().unwrap().to_owned(), line),
                _ => panic!(),
            }).collect();
            out.sort();
            out
        };
        let is = |n: &str, l: &str| (n.to_owned(), l.to_owned());
        assert_eq!(look("nEEdle", false), [is("a.txt", "The Needle is here"), is("b.md", "x ÄPFEL needles"), is("d.txt", "wide needle")]);
        assert_eq!(look("äpfel", false), [is("b.md", "x äpfel needles")]);
        assert_eq!(look("needle", true), []);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finds_files_that_are_the_same() {
        let dir = dir("same");
        let mut big = vec![7u8; 700_000];
        fs::write(dir.join("one"), &big).unwrap();
        fs::write(dir.join("sub/two"), &big).unwrap();
        fs::hard_link(dir.join("one"), dir.join("same file, other name")).unwrap();
        // Same size and start, other end.
        *big.last_mut().unwrap() = 8;
        fs::write(dir.join("three"), &big).unwrap();
        for f in ["s1", "sub/deep/s2", "sub/s3"] {
            fs::write(dir.join(f), "small").unwrap();
        }
        fs::write(dir.join("s4"), "smalL").unwrap();
        fs::write(dir.join("empty1"), "").unwrap();
        fs::write(dir.join("empty2"), "").unwrap();
        let out = Mutex::new(HashMap::<u32, usize>::new());
        same(&dir, false, &|| false, &|f| for f in f {
            let Found::Same(_, group) = f else { panic!() };
            *out.lock().unwrap().entry(group).or_default() += 1;
        });
        let mut groups: Vec<_> = out.into_inner().unwrap().into_values().collect();
        groups.sort();
        assert_eq!(groups, [2, 3]);
        fs::remove_dir_all(dir).unwrap();
    }
}
