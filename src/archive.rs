//! Makes zip files, and reads those and other archives, also as if they were folders.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::fs::MetadataExt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use std::{fs, io};

use zip::write::SimpleFileOptions;
use zip::{DateTime, ZipArchive, ZipWriter};

use crate::ops;

/// Can `unpack` read this kind of file?
pub fn is_archive(lower: &str) -> bool {
    [".zip", ".7z", ".rar", ".tar", ".tgz", ".gz", ".xz", ".bz2", ".zst"].iter().any(|e| lower.ends_with(e))
}

/// Makes a new zip or 7z of `paths`, which must share a folder, in that folder.
pub fn pack(paths: &[PathBuf], seven: bool) -> io::Result<PathBuf> {
    let Some(dir) = paths.first().and_then(|p| p.parent()) else { return Err(io::Error::other("Nothing to pack")) };
    if paths.iter().any(|p| p.parent() != Some(dir)) {
        return Err(io::Error::other("Files from different folders can't go into one archive"));
    }
    let stem = match paths {
        [one] if one.is_dir() => one.file_name(),
        [one] => one.file_stem(),
        _ => dir.file_name(),
    };
    let stem = stem.unwrap_or(OsStr::new("Archive")).to_string_lossy().into_owned();
    let file = Cell::new(None);
    let zip = ops::fresh(dir, &stem, if seven { ".7z" } else { ".zip" }, |p| fs::File::create_new(p).map(|f| file.set(Some(f))))?;
    let file = file.take().unwrap();
    let result = if seven {
        drop(file);
        lib::pack(&zip, dir, paths)
    } else {
        let mut out = ZipWriter::new(io::BufWriter::new(file));
        let all = paths.iter().try_for_each(|p| each(dir, p, &mut |name, meta, path| add(&mut out, name, meta, path)));
        all.and_then(|_| out.finish()?.into_inner().map(drop).map_err(Into::into))
    };
    if let Err(e) = result {
        // Ours, made a moment ago, and only half full.
        let _ = fs::remove_file(&zip);
        return Err(e);
    }
    Ok(zip)
}

/// Shows `visit` a file, or a folder and everything in it, with its name in the archive.
fn each(base: &Path, path: &Path, visit: &mut dyn FnMut(String, &fs::Metadata, &Path) -> io::Result<()>) -> io::Result<()> {
    let said = |e: io::Error| io::Error::other(format!("{}: {e}", path.display()));
    let meta = fs::metadata(path).map_err(said)?;
    visit(path.strip_prefix(base).unwrap_or(path).to_string_lossy().replace('\\', "/"), &meta, path).map_err(said)?;
    if !meta.is_dir() {
        return Ok(());
    }
    for item in fs::read_dir(path).map_err(said)? {
        let item = item?;
        // A link to a folder above would never end.
        if item.file_type()?.is_symlink() && item.path().is_dir() {
            continue;
        }
        each(base, &item.path(), visit)?;
    }
    Ok(())
}

fn add(out: &mut ZipWriter<io::BufWriter<fs::File>>, name: String, meta: &fs::Metadata, path: &Path) -> io::Result<()> {
    let mut options = SimpleFileOptions::default().large_file(meta.len() >= u32::MAX as u64);
    if let Some([year, month, day, hour, minute, second]) = ops::local_time(meta.last_write_time())
        && let Ok(time) = DateTime::from_date_and_time(year, month as u8, day as u8, hour as u8, minute as u8, second as u8)
    {
        options = options.last_modified_time(time);
    }
    if !meta.is_dir() {
        out.start_file(name, options)?;
        return fs::File::open(path).and_then(|mut f| io::copy(&mut f, out)).map(drop);
    }
    Ok(out.add_directory(name, options)?)
}

/// Unpacks into a new folder next to the archive, so nothing can be replaced.
pub fn unpack(archive: &Path) -> io::Result<PathBuf> {
    let (Some(dir), Some(stem)) = (archive.parent(), archive.file_stem()) else { return Err(io::Error::other("Not a file")) };
    let stem = stem.to_string_lossy();
    let stem = stem.strip_suffix(".tar").unwrap_or(&stem).trim_end_matches(['.', ' ']);
    let to = ops::fresh(dir, if stem.is_empty() { "Archive" } else { stem }, "", |p| fs::create_dir(p))?;
    let result = extract(archive, &|p| Some(to.join(p)));
    let marked = pass_mark(archive, &to);
    // Only goes if it is empty, so files that did come out stay.
    if result.is_err() {
        let _ = fs::remove_dir(&to);
    }
    result.and(marked).map(|_| to)
}

/// One thing in an archive. The path is safe to use below any folder.
#[derive(Clone)]
struct Item {
    path: PathBuf,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
    /// The other place in the archive that has the content.
    same_as: Option<PathBuf>,
}

/// Shows `visit` everything in an archive, with its content if `open`.
fn walk(archive: &Path, open: bool, visit: &mut dyn FnMut(&Item, &mut dyn Read) -> io::Result<()>) -> io::Result<()> {
    if archive.extension().is_none_or(|e| !e.eq_ignore_ascii_case("zip")) {
        return lib::walk(archive, visit);
    }
    let mut zip = ZipArchive::new(io::BufReader::new(fs::File::open(archive)?))?;
    for i in 0..zip.len() {
        // The names in a zip with a password can be read without it.
        let mut item = if open { zip.by_index(i)? } else { zip.by_index_raw(i)? };
        let Some(path) = item.name().ok().and_then(|n| safe(&n)) else { continue };
        let time = item.last_modified().map(|t| [t.year(), t.month().into(), t.day().into(), t.hour().into(), t.minute().into(), t.second().into()]);
        let of = Item { path, is_dir: item.is_dir(), size: item.size(), modified: time.and_then(ops::from_local_time), same_as: None };
        visit(&of, &mut item)?;
    }
    Ok(())
}

/// Writes what `place` gives a path for.
fn extract(archive: &Path, place: &dyn Fn(&Path) -> Option<PathBuf>) -> io::Result<()> {
    walk(archive, true, &mut |item, data| {
        let Some(path) = place(&item.path) else { return Ok(()) };
        if item.is_dir {
            return fs::create_dir_all(path);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Some(from) = &item.same_as {
            return match place(from) {
                Some(from) => fs::copy(from, path).map(|_| ()),
                None => Ok(()),
            };
        }
        let mut file = fs::File::create(&path)?;
        io::copy(data, &mut file)?;
        if let Some(time) = item.modified {
            let _ = file.set_modified(time);
        }
        Ok(())
    })
}

/// The archive a path leads into, and the rest of the path. None for normal paths.
pub fn split(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let archive = path.ancestors().find(|a| a.file_name().is_some_and(|n| is_archive(&n.to_string_lossy().to_lowercase())) && a.is_file())?;
    Some((archive.to_owned(), path.strip_prefix(archive).ok()?.to_owned()))
}

type Items = Arc<Vec<Item>>;

/// What is in an archive. The last one is kept, as people walk around in it.
fn items(archive: &Path) -> io::Result<Items> {
    static LAST: Mutex<Option<(PathBuf, u64, u64, Items)>> = Mutex::new(None);
    let meta = fs::metadata(archive)?;
    let (changed, size) = (meta.last_write_time(), meta.len());
    if let Some((path, c, s, items)) = &*LAST.lock().unwrap()
        && (&**path, *c, *s) == (archive, changed, size)
    {
        return Ok(items.clone());
    }
    let mut all = vec![];
    walk(archive, false, &mut |item, _| {
        all.push(item.clone());
        Ok(())
    })?;
    let all = Arc::new(all);
    *LAST.lock().unwrap() = Some((archive.to_owned(), changed, size, all.clone()));
    Ok(all)
}

/// The files and folders in one folder of an archive. Folders have the size of all in them.
pub fn list(archive: &Path, folder: &Path) -> io::Result<Vec<ops::Entry>> {
    let mut found = HashMap::<PathBuf, (bool, u64, Option<SystemTime>)>::new();
    let mut exists = folder.as_os_str().is_empty();
    for item in items(archive)?.iter() {
        let Ok(rest) = item.path.strip_prefix(folder) else { continue };
        exists = true;
        // Not every archive names its folders, only the files in them.
        let mut parts = rest.components();
        let Some(name) = parts.next() else { continue };
        let own = parts.next().is_none();
        let e = found.entry(PathBuf::from(name.as_os_str())).or_default();
        e.0 |= !own || item.is_dir;
        e.1 += item.size;
        if own || e.2 < item.modified {
            e.2 = item.modified;
        }
    }
    if !exists {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(found.into_iter().map(|(name, (is_dir, size, modified))| ops::packed(name.into_os_string(), is_dir, size, modified)).collect())
}

/// Where files from archives go to be opened or copied.
fn temp() -> PathBuf {
    std::env::temp_dir().join("Frosty Files")
}

/// Clears what was put there more than a day ago.
pub fn clear_temp() {
    for item in fs::read_dir(temp()).into_iter().flatten().flatten() {
        let old = item.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|t| t.as_secs() > 86_400) {
            let _ = fs::remove_dir_all(item.path());
        }
    }
}

/// Unpacks these files and folders of one archive to a new folder for a while.
/// The paths go through the archive, like those in the window.
pub fn take(paths: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    let inside: Vec<_> = paths.iter().filter_map(|p| split(p)).collect();
    let Some((archive, _)) = inside.first() else { return Err(io::ErrorKind::NotFound.into()) };
    fs::create_dir_all(temp())?;
    let to = ops::fresh(&temp(), &std::process::id().to_string(), "", |p| fs::create_dir(p))?;
    let place = |path: &Path| inside.iter().find_map(|(_, wanted)| {
        path.starts_with(wanted).then(|| to.join(path.strip_prefix(wanted.parent().unwrap_or(wanted)).unwrap_or(path)))
    });
    let result = extract(archive, &place).and_then(|_| pass_mark(archive, &to));
    let out: Vec<_> = inside.iter().filter_map(|(_, p)| Some(to.join(p.file_name()?))).filter(|p| p.exists()).collect();
    if let Err(e) = result.and(if out.is_empty() { Err(io::ErrorKind::NotFound.into()) } else { Ok(()) }) {
        // Ours, and nobody has been told of it.
        let _ = fs::remove_dir_all(&to);
        return Err(e);
    }
    Ok(out)
}

/// `take` for a look at one small file, which is gone again afterwards.
pub fn peek<T>(path: &Path, look: impl FnOnce(&Path) -> Option<T>) -> Option<T> {
    // To get at one file, all before it may have to be unpacked.
    const SMALL: u64 = 64 << 20;
    let (archive, inner) = split(path).filter(|s| !s.1.as_os_str().is_empty())?;
    let small = items(&archive).ok()?.iter().any(|i| i.path == inner && i.size <= SMALL);
    if !small || fs::metadata(&archive).ok()?.len() > SMALL {
        return None;
    }
    let file = take(&[path.to_owned()]).ok()?.pop()?;
    let seen = look(&file);
    let _ = fs::remove_dir_all(file.parent()?);
    seen
}

/// Windows marks downloads and warns before running them. What was inside must keep that.
fn pass_mark(archive: &Path, to: &Path) -> io::Result<()> {
    fs::read(stream(archive)).map_or(Ok(()), |mark| mark_all(to, &mark))
}

/// The path with letters that Windows doesn't allow replaced; a ":" would even write to a
/// hidden part of another file. None for one that leads out of the folder it is put in.
fn safe(name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in name.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            return None;
        }
        path.push(part.replace(|c: char| c < ' ' || r#"<>:"|?*"#.contains(c), "_"));
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

/// The reader for 7z, RAR, tar and others that Windows has for its own tar.exe.
mod lib {
    use std::ffi::{CStr, c_char, c_int, c_long, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;
    use std::time::{Duration, UNIX_EPOCH};

    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

    use super::*;

    type Ptr = *mut c_void;

    const OK: c_int = 0;
    const WARN: c_int = -20;
    const FILE: u16 = 0o100000;
    const FOLDER: u16 = 0o040000;

    macro_rules! functions {
        ($($name:ident: fn($($arg:ty),*) $(-> $out:ty)?;)*) => {
            #[allow(non_snake_case)]
            struct Lib { $($name: unsafe extern "C" fn($($arg),*) $(-> $out)?),* }

            fn load() -> Option<Lib> {
                unsafe {
                    let dll = LoadLibraryExW(windows_sys::w!("archiveint.dll"), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                    if dll.is_null() {
                        return None;
                    }
                    Some(Lib { $($name: std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress(dll, concat!(stringify!($name), "\0").as_ptr())?)),* })
                }
            }
        };
    }

    functions! {
        archive_read_new: fn() -> Ptr;
        archive_read_support_format_all: fn(Ptr) -> c_int;
        archive_read_support_format_raw: fn(Ptr) -> c_int;
        archive_read_support_filter_all: fn(Ptr) -> c_int;
        archive_read_set_format_option: fn(Ptr, *const c_char, *const c_char, *const c_char) -> c_int;
        archive_read_open_filename_w: fn(Ptr, *const u16, usize) -> c_int;
        archive_read_next_header: fn(Ptr, *mut Ptr) -> c_int;
        archive_read_data: fn(Ptr, *mut c_void, usize) -> isize;
        archive_read_free: fn(Ptr) -> c_int;
        archive_error_string: fn(Ptr) -> *const c_char;
        archive_entry_pathname_w: fn(Ptr) -> *const u16;
        archive_entry_hardlink_w: fn(Ptr) -> *const u16;
        archive_entry_filetype: fn(Ptr) -> u16;
        archive_entry_size: fn(Ptr) -> i64;
        archive_entry_mtime: fn(Ptr) -> i64;
        archive_write_new: fn() -> Ptr;
        archive_write_set_format_7zip: fn(Ptr) -> c_int;
        archive_write_open_filename_w: fn(Ptr, *const u16) -> c_int;
        archive_write_header: fn(Ptr, Ptr) -> c_int;
        archive_write_data: fn(Ptr, *const c_void, usize) -> isize;
        archive_write_close: fn(Ptr) -> c_int;
        archive_write_free: fn(Ptr) -> c_int;
        archive_entry_new: fn() -> Ptr;
        archive_entry_clear: fn(Ptr) -> Ptr;
        archive_entry_free: fn(Ptr);
        archive_entry_copy_pathname_w: fn(Ptr, *const u16);
        archive_entry_set_filetype: fn(Ptr, u32);
        archive_entry_set_perm: fn(Ptr, u16);
        archive_entry_set_size: fn(Ptr, i64);
        archive_entry_set_mtime: fn(Ptr, i64, c_long);
    }

    struct Open(&'static Lib, Ptr);

    impl Drop for Open {
        fn drop(&mut self) {
            unsafe { (self.0.archive_read_free)(self.1) };
        }
    }

    impl Open {
        fn error(&self) -> io::Error {
            said(self.0, self.1, "This archive can't be read")
        }
    }

    fn said(lib: &Lib, archive: Ptr, otherwise: &str) -> io::Error {
        let said = unsafe { (lib.archive_error_string)(archive) };
        io::Error::other(if said.is_null() { otherwise.into() } else { unsafe { CStr::from_ptr(said) }.to_string_lossy() })
    }

    fn lib() -> io::Result<&'static Lib> {
        static LIB: OnceLock<Option<Lib>> = OnceLock::new();
        LIB.get_or_init(load).as_ref().ok_or_else(|| io::Error::other("This Windows only knows zip files"))
    }

    /// An archive being made, and the entry used for each file.
    struct Making(&'static Lib, Ptr, Ptr);

    impl Drop for Making {
        fn drop(&mut self) {
            unsafe {
                (self.0.archive_entry_free)(self.2);
                (self.0.archive_write_free)(self.1);
            }
        }
    }

    impl Making {
        fn check(&self, code: c_int) -> io::Result<()> {
            if code == OK || code == WARN { Ok(()) } else { Err(said(self.0, self.1, "The archive can't be written")) }
        }
    }

    impl io::Write for &Making {
        fn write(&mut self, from: &[u8]) -> io::Result<usize> {
            let n = unsafe { (self.0.archive_write_data)(self.1, from.as_ptr() as _, from.len()) };
            usize::try_from(n).map_err(|_| said(self.0, self.1, "The archive can't be written"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub fn pack(to: &Path, base: &Path, paths: &[PathBuf]) -> io::Result<()> {
        let lib = lib()?;
        let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
        let out = unsafe { Making(lib, (lib.archive_write_new)(), (lib.archive_entry_new)()) };
        unsafe {
            out.check((lib.archive_write_set_format_7zip)(out.1))?;
            out.check((lib.archive_write_open_filename_w)(out.1, ops::wide_long(to).as_ptr()))?;
        }
        for path in paths {
            each(base, path, &mut |name, meta, path| {
                // Opened first, so one that is locked stops everything before it is half in.
                let file = if meta.is_dir() { None } else { Some(fs::File::open(path)?) };
                let time = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
                let (kind, rights) = if meta.is_dir() { (FOLDER, 0o755) } else { (FILE, 0o644) };
                let size = if meta.is_dir() { 0 } else { meta.len() };
                unsafe {
                    (lib.archive_entry_clear)(out.2);
                    (lib.archive_entry_copy_pathname_w)(out.2, wide(OsStr::new(&name)).as_ptr());
                    (lib.archive_entry_set_filetype)(out.2, kind.into());
                    (lib.archive_entry_set_perm)(out.2, rights);
                    (lib.archive_entry_set_size)(out.2, size as i64);
                    (lib.archive_entry_set_mtime)(out.2, time.as_secs() as i64, time.subsec_nanos() as c_long);
                    out.check((lib.archive_write_header)(out.1, out.2))?;
                }
                let Some(file) = file else { return Ok(()) };
                // The size is fixed by now, even if the file grows meanwhile.
                let done = io::copy(&mut file.take(size), &mut &out)?;
                if done == size { Ok(()) } else { Err(io::Error::other("This file changed while it was packed")) }
            })?;
        }
        out.check(unsafe { (lib.archive_write_close)(out.1) })
    }

    impl Read for Open {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            let n = unsafe { (self.0.archive_read_data)(self.1, to.as_mut_ptr() as _, to.len()) };
            usize::try_from(n).map_err(|_| self.error())
        }
    }

    unsafe fn text(from: *const u16) -> Option<String> {
        if from.is_null() {
            return None;
        }
        let long = (0..).take_while(|&i| unsafe { *from.add(i) } != 0).count();
        Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(from, long) }))
    }

    pub fn walk(archive: &Path, visit: &mut dyn FnMut(&Item, &mut dyn Read) -> io::Result<()>) -> io::Result<()> {
        const END: c_int = 1;
        const KIND: u16 = 0o170000;
        let lib = lib()?;
        let mut open = Open(lib, unsafe { (lib.archive_read_new)() });
        let name: Vec<u16> = archive.as_os_str().encode_wide().chain([0]).collect();
        // One packed file without a name of its own, as in notes.txt.gz.
        let stem = archive.file_stem().unwrap_or_default().to_string_lossy();
        let single = [".gz", ".xz", ".bz2", ".zst"].iter().any(|e| archive.to_string_lossy().to_lowercase().ends_with(e)) && !stem.to_lowercase().ends_with(".tar");
        let ok = unsafe {
            (lib.archive_read_support_filter_all)(open.1);
            (lib.archive_read_support_format_all)(open.1);
            if single {
                (lib.archive_read_support_format_raw)(open.1);
            }
            // Otherwise names from Linux come out wrong.
            (lib.archive_read_set_format_option)(open.1, c"tar".as_ptr(), c"hdrcharset".as_ptr(), c"UTF-8".as_ptr());
            (lib.archive_read_open_filename_w)(open.1, name.as_ptr(), 1 << 16)
        };
        if ok != OK {
            return Err(open.error());
        }
        loop {
            let mut entry = std::ptr::null_mut();
            match unsafe { (lib.archive_read_next_header)(open.1, &mut entry) } {
                OK | WARN => {}
                END => return Ok(()),
                _ => return Err(open.error()),
            }
            let (kind, size, time) = unsafe { ((lib.archive_entry_filetype)(entry) & KIND, (lib.archive_entry_size)(entry), (lib.archive_entry_mtime)(entry)) };
            let link = unsafe { text((lib.archive_entry_hardlink_w)(entry)) };
            // Links to a path could lead anywhere.
            if kind != FILE && kind != FOLDER && link.is_none() {
                continue;
            }
            let Some(mut path) = (unsafe { text((lib.archive_entry_pathname_w)(entry)) }) else { continue };
            if single && path == "data" {
                path = stem.to_string();
            }
            let Some(path) = safe(&path) else { continue };
            let modified = u64::try_from(time).ok().filter(|t| *t > 0).and_then(|t| UNIX_EPOCH.checked_add(Duration::from_secs(t)));
            let item = Item { path, is_dir: kind == FOLDER, size: size.max(0) as u64, modified, same_as: link.and_then(|l| safe(&l)) };
            visit(&item, &mut open)?;
        }
    }
}

fn stream(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(":Zone.Identifier");
    p.into()
}

fn mark_all(dir: &Path, mark: &[u8]) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        if kind.is_dir() {
            mark_all(&item.path(), mark)?;
        } else if kind.is_file() {
            let path = item.path();
            // Read-only files refuse the mark.
            let rights = fs::metadata(&path)?.permissions();
            if rights.readonly() {
                let mut open = rights.clone();
                #[allow(clippy::permissions_set_readonly_false)]
                open.set_readonly(false);
                fs::set_permissions(&path, open)?;
            }
            fs::write(stream(&path), mark)?;
            if rights.readonly() {
                fs::set_permissions(&path, rights)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn tar(dir: &Path, args: &[&str]) {
        assert!(Command::new("C:\\Windows\\System32\\tar.exe").args(args).current_dir(dir).status().unwrap().success());
    }

    /// A program that another test starts can hold on to our files until it ends.
    fn clean_up(dir: &Path) {
        for _ in 0..100 {
            if fs::remove_dir_all(dir).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opens_archives_like_folders() {
        let dir = std::env::temp_dir().join(format!("fm-look-in-{}", std::process::id()));
        fs::create_dir_all(dir.join("top/in/deep")).unwrap();
        fs::write(dir.join("top/a.txt"), "aaa").unwrap();
        fs::write(dir.join("top/in/deep/b c.txt"), "deep").unwrap();
        pack(&[dir.join("top")], false).unwrap();
        for f in ["top.7z", "top.tar", "top.tar.gz", "top.tar.xz"] {
            tar(&dir, &["-c", "-a", "-f", f, "top"]);
        }
        for f in ["top.zip", "top.7z", "top.tar", "top.tar.gz", "top.tar.xz"] {
            let archive = dir.join(f);
            fs::write(stream(&archive), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
            let names = |p: &Path| {
                let mut all: Vec<_> = ops::list(p).unwrap_or_else(|e| panic!("{f}: {e}")).into_iter().map(|e| (e.label, e.is_dir, e.size)).collect();
                all.sort();
                all
            };
            assert_eq!(names(&archive), [("top".to_owned(), true, 7)], "{f}");
            assert_eq!(names(&archive.join("top")), [("a.txt".to_owned(), false, 3), ("in".to_owned(), true, 4)], "{f}");
            assert_eq!(names(&archive.join("top/in/deep")), [("b c.txt".to_owned(), false, 4)], "{f}");
            assert!(ops::list(&archive.join("gone")).is_err());
            let out = take(&[archive.join("top/in"), archive.join("top/a.txt")]).unwrap();
            assert_eq!(fs::read_to_string(out[0].join("deep/b c.txt")).unwrap(), "deep");
            assert_eq!(fs::read_to_string(&out[1]).unwrap(), "aaa");
            assert!(stream(&out[1]).exists());
            fs::remove_dir_all(out[0].parent().unwrap()).unwrap();
            assert_eq!(peek(&archive.join("top/a.txt"), |p| fs::read_to_string(p).ok()).unwrap(), "aaa");
        }
        // A small RAR made by hand, as nothing here can write them.
        fs::write(dir.join("r.rar"), b"\x52\x61\x72\x21\x1a\x07\x00\xcf\x90\x73\x00\x00\x0d\x00\x00\x00\x00\x00\x00\x00\x61\x79\x74\x00\x80\x28\x00\x03\x00\x00\x00\x03\x00\x00\x00\x02\x55\xdb\xb3\x1a\x00\x00\x21\x5a\x14\x30\x08\x00\x20\x00\x00\x00\x69\x6e\x5c\x72\x2e\x74\x78\x74\x72\x61\x77\xc4\x3d\x7b\x00\x40\x07\x00").unwrap();
        let out = take(&[dir.join("r.rar/in")]).unwrap();
        assert_eq!(fs::read_to_string(out[0].join("r.txt")).unwrap(), "raw");
        fs::remove_dir_all(out[0].parent().unwrap()).unwrap();
        // One packed file, without a list of names in it.
        fs::write(dir.join("one.txt.gz"), b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\x0a\xcb\xcf\x4b\x05\x00\xf1\x86\x6c\x7a\x03\x00\x00\x00").unwrap();
        assert_eq!(ops::list(&dir.join("one.txt.gz")).unwrap()[0].label, "one.txt");
        // From Linux: a name in other letters, and a second name for the same file.
        fs::write(dir.join("linux.tgz"), b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\x0a\xed\xd4\xb1\x0d\xc2\x30\x10\x85\xe1\x1b\xe5\x26\x40\xbe\xc4\x62\x1f\xa4\xa4\x40\x20\x2b\x0a\x46\x62\x03\x36\xc8\x1a\x59\x20\x9d\x77\x61\x0e\x2c\x2a\xe4\x8a\x26\x96\x90\xff\xaf\x79\x4f\xd7\xbf\x4b\x5b\x48\xab\xbe\x96\xe7\x21\x3e\xa2\xec\xc3\x65\x47\xef\x3f\x99\x95\x99\xf9\xaf\x9e\xef\x66\x7d\x67\xa2\x4e\x2a\xb8\xdf\xe2\x69\x56\x95\x46\x0d\xe3\x38\x09\x9a\x75\x3d\x87\xcb\x8e\xd3\xff\x71\xff\x45\xb7\xde\x59\x27\x6a\xa9\xc2\x73\x6a\x7c\xff\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xf8\x6f\x6f\xe0\xe9\x6f\x7b\x00\x28\x00\x00").unwrap();
        let out = take(&["ünï 文.txt", "link.txt"].map(|n| dir.join("linux.tgz").join(n))).unwrap();
        assert!(out.len() == 2 && out.iter().all(|p| fs::read_to_string(p).unwrap() == "deep"));
        fs::remove_dir_all(out[0].parent().unwrap()).unwrap();
        // A folder that is only named like an archive is a folder.
        fs::create_dir(dir.join("odd.zip")).unwrap();
        assert!(split(&dir.join("odd.zip/x")).is_none() && split(&dir).is_none());
        clean_up(&dir);
    }

    #[test]
    fn zips_and_unzips() {
        let dir = std::env::temp_dir().join(format!("fm-zip-{}", std::process::id()));
        fs::create_dir_all(dir.join("folder/in")).unwrap();
        let names = ["folder", "@odd.txt", "-v.txt", "ünï 文 😀.txt"];
        fs::write(dir.join("folder/in/x.txt"), "x").unwrap();
        names[1..].iter().for_each(|n| fs::write(dir.join(n), n).unwrap());
        let zip = pack(&names.map(|n| dir.join(n)), false).unwrap();
        assert!(is_archive(&zip.to_string_lossy()));
        // Downloaded, and with a read-only file.
        fs::write(stream(&zip), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let out = unpack(&zip).unwrap();
        assert_ne!(out, dir);
        assert_eq!(fs::read_to_string(out.join("folder/in/x.txt")).unwrap(), "x");
        for n in &names[1..] {
            assert_eq!(fs::read_to_string(out.join(n)).unwrap(), *n);
            assert!(fs::read_to_string(stream(&out.join(n))).unwrap().contains("ZoneId=3"));
        }
        assert!(stream(&out.join("folder/in/x.txt")).exists());
        // Windows' own unzip must read it too, names included.
        let ps = format!("Expand-Archive -LiteralPath '{}' -DestinationPath '{}'", zip.display(), dir.join("ps").display());
        assert!(Command::new("powershell").args(["-NoProfile", "-Command", &ps]).status().unwrap().success());
        assert_eq!(fs::read_to_string(dir.join("ps").join(names[3])).unwrap(), names[3]);

        // Dates survive, to the 2 seconds a zip can hold.
        let age = |p: PathBuf| fs::metadata(p).unwrap().modified().unwrap();
        let old = age(dir.join(names[1]));
        assert!(old.duration_since(age(out.join(names[1]))).unwrap_or_default().as_secs() <= 2);

        assert_eq!(safe("/a/./b:c?.txt").unwrap(), Path::new("a/b_c_.txt"));
        // An entry that tries to climb out is left out.
        let evil = dir.join("evil.zip");
        let mut w = ZipWriter::new(fs::File::create(&evil).unwrap());
        for n in ["../../escaped.txt", "fine.txt"] {
            w.start_file(n, SimpleFileOptions::default()).unwrap();
        }
        w.finish().unwrap();
        let out = unpack(&evil).unwrap();
        assert!(out.join("fine.txt").exists() && fs::read_dir(&out).unwrap().count() == 1 && !dir.join("../escaped.txt").exists());

        // The other kinds, made by tar.exe itself.
        tar(&dir, &["-c", "-a", "-f", "other.7z", "folder"]);
        assert!(unpack(&dir.join("other.7z")).unwrap().join("folder/in/x.txt").exists());

        assert_ne!(pack(&[dir.join("folder")], false).unwrap(), pack(&[dir.join("folder")], false).unwrap());
        fs::write(dir.join("bad.zip"), "not a zip").unwrap();
        assert!(unpack(&dir.join("bad.zip")).is_err() && !dir.join("bad").exists());
        assert!(pack(&[dir.join("gone.txt")], false).is_err() && !dir.join("gone.zip").exists());
        assert!(pack(&[dir.join("gone.txt")], true).is_err() && !dir.join("gone.7z").exists());
        clean_up(&dir);
    }

    #[test]
    fn makes_7z_files() {
        let dir = std::env::temp_dir().join(format!("fm-seven-{}", std::process::id()));
        let odd = dir.join("top/ünï 文 😀");
        fs::create_dir_all(&odd).unwrap();
        fs::create_dir(dir.join("top/empty")).unwrap();
        fs::write(dir.join("top/nothing.txt"), "").unwrap();
        // Big enough for more than one piece, and not all the same.
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        fs::write(odd.join("big ß.bin"), &big).unwrap();
        fs::write(odd.join("small.txt"), "small").unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::File::options().write(true).open(odd.join("small.txt")).unwrap().set_modified(old).unwrap();
        let made = pack(&[dir.join("top")], true).unwrap();
        assert_eq!(made, dir.join("top.7z"));
        let out = unpack(&made).unwrap().join("top");
        assert!(out.join("empty").is_dir() && fs::read(out.join("nothing.txt")).unwrap().is_empty());
        assert!(fs::read(out.join("ünï 文 😀/big ß.bin")).unwrap() == big);
        assert_eq!(fs::read(out.join("ünï 文 😀/small.txt")).unwrap(), b"small");
        assert_eq!(fs::metadata(out.join("ünï 文 😀/small.txt")).unwrap().modified().unwrap(), old);
        // Windows' own program agrees, as long as it can show the names.
        fs::remove_dir_all(&odd).unwrap();
        fs::write(dir.join("top/plain.txt"), "plain").unwrap();
        let plain = pack(&[dir.join("top")], true).unwrap();
        let tar = std::process::Command::new(r"C:\Windows\System32\tar.exe").arg("-xOf").arg(&plain).arg("top/plain.txt").output().unwrap();
        assert!(tar.status.success() && tar.stdout == b"plain", "{tar:?}");
        clean_up(&dir);
    }
}
