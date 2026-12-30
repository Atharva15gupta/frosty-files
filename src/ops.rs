//! Everything that touches the disk. No UI code here.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{fs, io};

use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetLongPathNameW, GetShortPathNameW, MoveFileW};
use windows_sys::Win32::UI::Shell::{
    ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_COMMAND, AssocIsDangerous, AssocQueryStringW, CFSTR_PREFERREDDROPEFFECT, DROPFILES, DragQueryFileW, SHFILEINFOW, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SHGetKnownFolderPath, ShellExecuteW,
};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, GlobalFree, HWND, SYSTEMTIME};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Threading::{CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime, TzSpecificLocalTimeToSystemTime};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, SW_SHOWNORMAL};
use windows_sys::w;

const HIDDEN: u32 = 0x2;

#[derive(Clone, Debug)]
pub struct Entry {
    /// File name, or the full path for a search result.
    pub name: OsString,
    pub label: String,
    pub lower: String,
    sort_key: String,
    pub is_dir: bool,
    pub hidden: bool,
    pub size: u64,
    /// Windows FILETIME; 0 when unknown.
    pub modified: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    Name,
    Modified,
    Type,
    Size,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GroupBy {
    Nothing,
    Kind,
    Date,
    Size,
}

/// Midnight today, here, as a FILETIME.
pub fn today() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let now = (now + 11_644_473_600) * 10_000_000;
    let [.., hour, minute, second] = local_time(now).unwrap_or_default();
    now - (hour as u64 * 3600 + minute as u64 * 60 + second as u64) * 10_000_000
}

/// Which group a file is in: its place among the groups, and its name.
pub fn group(by: GroupBy, e: &Entry, today: u64, measured: bool) -> (usize, &'static str) {
    const DAY: u64 = 864_000_000_000;
    let first = |all: &[(bool, &'static str)]| all.iter().position(|a| a.0).map_or((all.len(), "Other"), |i| (i, all[i].1));
    match by {
        GroupBy::Nothing => (0, ""),
        GroupBy::Kind => crate::search::kind_of(&e.lower, e.is_dir).map_or((usize::MAX, "Other"), |i| (i, crate::search::KINDS[i].name)),
        GroupBy::Date => {
            let after = |days| e.modified >= today - days * DAY;
            first(&[
                (after(0), "Today"), (after(1), "Yesterday"), (after(7), "Last 7 days"), (after(30), "Last 30 days"),
                (after(365), "Last 12 months"), (e.modified > 0, "Older"), (true, "No date"),
            ])
        }
        GroupBy::Size => first(&[
            (e.is_dir && !measured, "Folders"), (e.size >= 1 << 30, "Over 1 GB"), (e.size >= 100 << 20, "100 MB to 1 GB"),
            (e.size >= 1 << 20, "1 MB to 100 MB"), (e.size > 0, "Under 1 MB"), (true, "Empty"),
        ]),
    }
}

/// Windows returns size, dates and attributes with the listing itself, so
/// `DirEntry::metadata` costs no extra disk access per file.
pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    let items = match fs::read_dir(dir) {
        Ok(items) => items,
        Err(e) => return crate::archive::split(dir).map_or(Err(e), |(archive, folder)| crate::archive::list(&archive, &folder)),
    };
    let mut out = Vec::new();
    for item in items {
        let item = item?;
        // A file deleted mid-listing must not fail the whole folder.
        let Ok(meta) = item.metadata() else { continue };
        let name = item.file_name();
        out.push(entry(name.to_string_lossy().into_owned(), name, &meta));
    }
    Ok(out)
}

fn entry(label: String, name: OsString, meta: &fs::Metadata) -> Entry {
    let lower = label.to_lowercase();
    Entry {
        sort_key: natural_key(&lower),
        // Junctions and folder symlinks report false from is_dir().
        is_dir: meta.file_attributes() & 0x10 != 0,
        hidden: meta.file_attributes() & HIDDEN != 0,
        size: meta.len(),
        modified: meta.last_write_time(),
        name,
        label,
        lower,
    }
}

/// Something inside an archive.
pub fn packed(name: OsString, is_dir: bool, size: u64, modified: Option<std::time::SystemTime>) -> Entry {
    let label = name.to_string_lossy().into_owned();
    let lower = label.to_lowercase();
    let since = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let modified = since.map_or(0, |d| 116_444_736_000_000_000 + (d.as_nanos() / 100) as u64);
    Entry { sort_key: natural_key(&lower), is_dir, hidden: false, size, modified, name, label, lower }
}

/// A search result. Its `name` is the full path, and joining a full path to any
/// folder gives that path back, so every action works on it unchanged.
/// None if the file is gone.
pub fn found(path: PathBuf) -> Option<Entry> {
    let meta = fs::symlink_metadata(&path).ok()?;
    let label = path.file_name()?.to_string_lossy().into_owned();
    Some(entry(label, path.into_os_string(), &meta))
}

/// `found` for many, in the same order.
pub fn found_all(paths: Vec<PathBuf>) -> Vec<Entry> {
    std::thread::scope(|s| {
        let all: Vec<_> = paths.chunks(64).map(|some| s.spawn(|| some.iter().cloned().filter_map(found).collect::<Vec<_>>())).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    })
}

/// Makes "file2" sort before "file10": each number is prefixed by its length.
fn natural_key(lower: &str) -> String {
    let mut key = String::with_capacity(lower.len() + 4);
    let mut rest = lower;
    while let Some(c) = rest.chars().next() {
        if c.is_ascii_digit() {
            let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            let digits = rest[..end].trim_start_matches('0');
            key.push('0');
            // File names are at most 255 characters, so this always fits.
            key.push(char::from(digits.len().min(255) as u8));
            key.push_str(digits);
            rest = &rest[end..];
        } else {
            key.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    key
}

/// What Windows calls this type of file, such as "Text Document".
pub fn type_of(e: &Entry) -> Arc<str> {
    static KNOWN: Mutex<BTreeMap<String, Arc<str>>> = Mutex::new(BTreeMap::new());
    let ending = ending(e);
    let mut known = KNOWN.lock().unwrap();
    if let Some(name) = known.get(ending) {
        return name.clone();
    }
    // Goes by the ending alone, so it doesn't touch the file.
    let (name, kind) = if e.is_dir { ("folder".into(), FILE_ATTRIBUTE_DIRECTORY) } else { (format!("file{ending}"), FILE_ATTRIBUTE_NORMAL) };
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    unsafe { SHGetFileInfoW(wide(OsStr::new(&name)).as_ptr(), kind, &mut info, size_of::<SHFILEINFOW>() as u32, SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES) };
    let len = info.szTypeName.iter().position(|c| *c == 0).unwrap_or(0);
    let name: Arc<str> = String::from_utf16_lossy(&info.szTypeName[..len]).into();
    known.insert(ending.to_owned(), name.clone());
    name
}

/// With its dot, or "/" for a folder.
fn ending(e: &Entry) -> &str {
    if e.is_dir { "/" } else { e.lower.rfind('.').map_or("", |i| &e.lower[i..]) }
}

pub fn sort(entries: &mut [Entry], by: SortBy, descending: bool) {
    // Looked up once per type, not at every comparison.
    let types: HashMap<String, Arc<str>> = if by == SortBy::Type {
        entries.iter().map(|e| (ending(e), e)).collect::<HashMap<_, _>>().into_iter().map(|(k, e)| (k.to_owned(), type_of(e))).collect()
    } else {
        HashMap::new()
    };
    entries.sort_unstable_by(|a, b| {
        let name = || a.sort_key.cmp(&b.sort_key).then_with(|| a.name.cmp(&b.name));
        let order = match by {
            SortBy::Name => name(),
            SortBy::Modified => a.modified.cmp(&b.modified).then_with(name),
            SortBy::Type => types[ending(a)].cmp(&types[ending(b)]).then_with(name),
            SortBy::Size => a.size.cmp(&b.size).then_with(name),
        };
        let order = if descending { order.reverse() } else { order };
        // Folders stay on top in either direction.
        match b.is_dir.cmp(&a.is_dir) {
            Ordering::Equal => order,
            folders_first => folders_first,
        }
    });
}

pub fn drives() -> Vec<PathBuf> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\", (b'A' + i) as char)))
        .collect()
}

/// Without network and disc drives, which are slow to read whole.
pub fn local_drives() -> Vec<PathBuf> {
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    const RAMDISK: u32 = 6;
    let mut all = drives();
    all.retain(|d| matches!(unsafe { GetDriveTypeW(wide(d.as_os_str()).as_ptr()) }, REMOVABLE | FIXED | RAMDISK));
    all
}

/// Asks Windows, because OneDrive often relocates Desktop, Documents and Pictures.
pub fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut raw = std::ptr::null_mut();
    unsafe {
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw);
        let path = (hr >= 0 && !raw.is_null()).then(|| {
            let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
            PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, len)))
        });
        CoTaskMemFree(raw as _);
        path
    }
}

/// Shell calls can block and need COM, so they get their own thread.
pub fn in_background(work: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as _);
        work();
        if hr >= 0 {
            CoUninitialize();
        }
    });
}

pub fn date(filetime: u64) -> String {
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let Some([year, month, day, hour, minute, _]) = local_time(filetime) else { return String::new() };
    format!("{day} {} {year}, {hour:02}:{minute:02}", MONTHS[month as usize - 1])
}

/// Year, month, day, hour, minute and second here. None if unknown.
pub fn local_time(filetime: u64) -> Option<[u16; 6]> {
    let ft = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let (mut utc, mut t): (SYSTEMTIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    let ok = filetime != 0
        && unsafe {
            FileTimeToSystemTime(&ft, &mut utc) != 0
                && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut t) != 0
        };
    ok.then_some([t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond])
}

#[allow(non_snake_case)]
pub fn from_local_time([wYear, wMonth, wDay, wHour, wMinute, wSecond]: [u16; 6]) -> Option<std::time::SystemTime> {
    let t = SYSTEMTIME { wYear, wMonth, wDay, wHour, wMinute, wSecond, wDayOfWeek: 0, wMilliseconds: 0 };
    let (mut utc, mut ft): (SYSTEMTIME, FILETIME) = unsafe { std::mem::zeroed() };
    let ok = unsafe { TzSpecificLocalTimeToSystemTime(std::ptr::null(), &t, &mut utc) != 0 && SystemTimeToFileTime(&utc, &mut ft) != 0 };
    // FILETIME counts 100 ns steps from 1601.
    let steps = (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64;
    let since_1970 = std::time::Duration::from_nanos(steps.checked_sub(116_444_736_000_000_000)?.checked_mul(100)?);
    ok.then(|| std::time::UNIX_EPOCH + since_1970)
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// Past this many letters, older Windows calls need the "\\\\?\" form or a short name.
/// It is 260 for files, but folders must leave room for a file name.
const LONG: usize = 248;

/// Works at any length, also where Windows has long paths switched off.
pub fn wide_long(path: &Path) -> Vec<u16> {
    // The long form takes no "/" or "..".
    let path = &std::path::absolute(path).unwrap_or(path.to_owned());
    let full = wide(path.as_os_str());
    let text = path.to_string_lossy();
    if full.len() <= LONG || text.starts_with(r"\\?\") {
        return full;
    }
    match text.starts_with(r"\\") {
        true => r"\\?\UNC".encode_utf16().chain(full[1..].iter().copied()).collect(),
        false => r"\\?\".encode_utf16().chain(full).collect(),
    }
}

/// Asks Windows for another spelling of a path. The path itself if there is none.
fn respell(path: PathBuf, ask: unsafe extern "system" fn(*const u16, *mut u16, u32) -> u32) -> PathBuf {
    let (long, mut out) = (wide_long(&path), vec![0u16; 32768]);
    let len = unsafe { ask(long.as_ptr(), out.as_mut_ptr(), out.len() as u32) } as usize;
    if len == 0 || len > out.len() {
        return path;
    }
    let name = OsString::from_wide(&out[..len]);
    match name.to_str().and_then(|n| n.strip_prefix(r"\\?\")) {
        Some(rest) if rest.starts_with(r"UNC\") => format!(r"\\{}", &rest[4..]).into(),
        Some(rest) => rest.into(),
        None => name.into(),
    }
}

/// Windows hands out long paths with cut names ("FOLDER~1"). This gives the real ones.
pub fn real_name(path: PathBuf) -> PathBuf {
    if path.to_string_lossy().contains('~') { respell(path, GetLongPathNameW) } else { path }
}

pub fn too_long(path: &Path) -> bool {
    path.as_os_str().encode_wide().count() >= LONG
}

fn check_name(name: &str) -> io::Result<&str> {
    let name = name.trim().trim_end_matches(['.', ' ']);
    let bad = |c: char| c < ' ' || r#"<>:"/\|?*"#.contains(c);
    if name.is_empty() || name.contains(bad) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            r#"A name can't be empty or contain < > : " / \ | ? *"#,
        ));
    }
    Ok(name)
}

pub fn rename(path: &Path, new_name: &str) -> io::Result<PathBuf> {
    let to = path.with_file_name(check_name(new_name)?);
    // Not fs::rename: that silently replaces an existing file.
    let ok = unsafe {
        MoveFileW(wide_long(path).as_ptr(), wide_long(&to).as_ptr())
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(to) }
}

pub fn new_folder(dir: &Path) -> io::Result<PathBuf> {
    fresh(dir, "New folder", "", |p| fs::create_dir(p))
}

pub fn new_file(dir: &Path) -> io::Result<PathBuf> {
    fresh(dir, "New file", ".txt", |p| fs::File::create_new(p).map(|_| ()))
}

/// Makes "name", or "name (2)" and so on if that is taken. `make` must fail on existing paths.
pub fn fresh(dir: &Path, stem: &str, ext: &str, make: impl Fn(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let path = dir.join(if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") });
        match make(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// How to rename many files at once.
#[derive(Clone, PartialEq, Debug)]
pub struct Naming {
    /// `*` is the old name, `#` a number.
    pub pattern: String,
    /// Or instead of the pattern, put `with` wherever `find` is.
    pub replace: bool,
    pub find: String,
    pub with: String,
}

/// Capitals make no difference in what is found.
fn replace(text: &str, find: &str, with: &str) -> String {
    let find: Vec<char> = find.chars().collect();
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let (mut out, mut left) = (String::new(), text);
    while let Some(c) = left.chars().next() {
        let mut next = left.char_indices();
        if !find.is_empty() && find.iter().all(|f| next.next().is_some_and(|(_, c)| same(c, *f))) {
            out += with;
            left = next.as_str();
        } else {
            out.push(c);
            left = &left[c.len_utf8()..];
        }
    }
    out
}

/// The new names, for files whose name changes. Extensions stay.
pub fn new_names(paths: &[PathBuf], naming: &Naming) -> Vec<(PathBuf, String)> {
    let digits = paths.len().to_string().len();
    let name = |(i, p): (usize, &PathBuf)| {
        let part = |x: Option<&OsStr>| x.unwrap_or_default().to_string_lossy().into_owned();
        // "v1.2" is a whole folder name.
        let (stem, ext) = match p.extension() {
            Some(ext) if !p.is_dir() => (part(p.file_stem()), format!(".{}", ext.to_string_lossy())),
            _ => (part(p.file_name()), String::new()),
        };
        if naming.replace {
            return (p.clone(), replace(&stem, &naming.find, &naming.with) + &ext);
        }
        let numbered = naming.pattern.replace('#', &format!("{:0digits$}", i + 1));
        (p.clone(), numbered.replace('*', &stem) + &ext)
    };
    paths.iter().enumerate().map(name).filter(|(p, new)| p.file_name() != Some(OsStr::new(new))).collect()
}

/// What someone typed as a path: may have quotes, %VARIABLES% and "..", or start from `here`.
pub fn typed_path(text: &str, here: &Path) -> PathBuf {
    let text = wide(OsStr::new(text.trim().trim_matches('"')));
    let mut out = vec![0u16; 32768];
    let len = unsafe { ExpandEnvironmentStringsW(text.as_ptr(), out.as_mut_ptr(), out.len() as u32) } as usize;
    let mut text = String::from_utf16_lossy(&out[..len.clamp(1, out.len()) - 1]);
    // "C:" alone means wherever that drive was last, which nobody wants.
    if text.ends_with(':') {
        text.push('\\');
    }
    let path = here.join(text);
    std::path::absolute(&path).unwrap_or(path)
}

pub fn terminal(dir: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    let run = |app: &str, args: &[&str]| std::process::Command::new(app).args(args).current_dir(dir).creation_flags(CREATE_NEW_CONSOLE).spawn();
    run("wt.exe", &["-d", "."]).or_else(|_| run("powershell.exe", &[])).map(|_| ())
}

/// Puts files on the Windows clipboard the way Explorer does, so either app can paste them.
pub fn clip_write(paths: &[PathBuf], cut: bool) -> io::Result<()> {
    let header = size_of::<DROPFILES>();
    let names: Vec<u16> = paths.iter().flat_map(|p| wide(p.as_os_str())).chain([0]).collect();
    let mut files = vec![0u8; header];
    // DROPFILES: where the names start, a point and a flag we don't use, then "names are UTF-16".
    files[..4].copy_from_slice(&(header as u32).to_ne_bytes());
    files[header - 4..].copy_from_slice(&1u32.to_ne_bytes());
    files.extend(names.iter().flat_map(|u| u.to_ne_bytes()));
    let effect = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY } as u32;
    let _open = Clipboard::open()?;
    unsafe {
        if EmptyClipboard() == 0 {
            return Err(io::Error::last_os_error());
        }
        // Effect first: if the files then fail, nothing half-made can be pasted.
        set_clip(RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT), &effect.to_ne_bytes())?;
        set_clip(CF_HDROP as u32, &files)
    }
}

/// The files on the clipboard, and whether they were cut (so pasting moves them).
pub fn clip_read() -> io::Result<(Vec<PathBuf>, bool)> {
    let _open = Clipboard::open()?;
    let mut paths = vec![];
    unsafe {
        let drop = GetClipboardData(CF_HDROP as u32);
        if drop.is_null() {
            let e = io::Error::last_os_error();
            return if clip_has_files() { Err(e) } else { Ok((paths, false)) };
        }
        paths = drop_names(drop as _);
        let mut effect = 0;
        let data = GetClipboardData(RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT));
        if !data.is_null() && GlobalSize(data as _) >= 4 {
            let p = GlobalLock(data as _) as *const u32;
            if !p.is_null() {
                effect = p.read_unaligned();
                GlobalUnlock(data as _);
            }
        }
        let cut = effect & DROPEFFECT_MOVE as u32 != 0 && effect & DROPEFFECT_COPY as u32 == 0;
        Ok((paths, cut))
    }
}

/// Reads a CF_HDROP list, the form both the clipboard and dragging use for files.
///
/// # Safety
/// `drop` must be a valid HDROP.
pub unsafe fn drop_names(drop: *mut std::ffi::c_void) -> Vec<PathBuf> {
    unsafe {
        let count = DragQueryFileW(drop as _, u32::MAX, std::ptr::null_mut(), 0);
        (0..count).map(|i| {
            let len = DragQueryFileW(drop as _, i, std::ptr::null_mut(), 0);
            let mut name = vec![0u16; len as usize + 1];
            DragQueryFileW(drop as _, i, name.as_mut_ptr(), len + 1);
            real_name(OsString::from_wide(&name[..len as usize]).into())
        }).collect()
    }
}

pub fn clip_has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP as u32) != 0 }
}

/// Changes every time any app changes the clipboard.
pub fn clip_version() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Cut files can only be pasted once. Leaves anything copied since then alone.
pub fn clip_clear(version: u32) {
    if let Ok(_open) = Clipboard::open()
        && clip_version() == version
    {
        unsafe { EmptyClipboard() };
    }
}

/// Holds the clipboard open through a hidden window of our own. Opened without a
/// window, Windows lets any other app that does the same take it over halfway.
struct Clipboard(HWND);

impl Clipboard {
    fn open() -> io::Result<Self> {
        let null = std::ptr::null_mut;
        let window = unsafe {
            CreateWindowExW(0, w!("STATIC"), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null(), null(), std::ptr::null())
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        // Another app may be holding it for a moment.
        for _ in 0..10 {
            if unsafe { OpenClipboard(window) } != 0 {
                return Ok(Clipboard(window));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        unsafe { DestroyWindow(window) };
        Err(io::Error::other("Another app is using the clipboard. Try again."))
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
            DestroyWindow(self.0);
        }
    }
}

/// The clipboard must be open. On success Windows owns the memory.
unsafe fn set_clip(format: u32, bytes: &[u8]) -> io::Result<()> {
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        let to = if mem.is_null() { std::ptr::null_mut() } else { GlobalLock(mem) };
        if to.is_null() {
            return Err(io::Error::last_os_error());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, bytes.len());
        GlobalUnlock(mem);
        if SetClipboardData(format, mem as _).is_null() {
            let e = io::Error::last_os_error();
            GlobalFree(mem);
            return Err(e);
        }
        Ok(())
    }
}

/// Windows refuses to open files past its limit, so this starts their app itself.
fn open_deep(path: &Path) -> io::Result<()> {
    let kind = OsString::from(format!(".{}", path.extension().unwrap_or_default().to_string_lossy()));
    let kind = wide(&kind);
    // Windows warns before it runs a download. Started from here, that would be skipped.
    if unsafe { AssocIsDangerous(kind.as_ptr()) } != 0 {
        return Err(io::Error::other("Windows can't run programs this deep. Copy it to a folder higher up and run it there."));
    }
    let mut command = vec![0u16; 4096];
    let mut len = command.len() as u32;
    let found = unsafe {
        AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_COMMAND, kind.as_ptr(), std::ptr::null(), command.as_mut_ptr(), &mut len)
    };
    // Store apps have no command.
    if found != 0 || len < 2 {
        return Err(io::Error::other("The app for this file can't open it this deep. Copy it to a folder higher up and open it there."));
    }
    start(&String::from_utf16_lossy(&command[..len as usize - 1]), path)
}

/// Runs a command from the registry, such as `"C:\app.exe" "%1"`, on a file.
fn start(command: &str, path: &Path) -> io::Result<()> {
    // Many apps can't open a long path, but do take its cut form, if the drive has those.
    let line = fill(command, &respell(path.to_owned(), GetShortPathNameW).to_string_lossy());
    let mut line = wide(OsStr::new(&line));
    use std::ptr::null;
    unsafe {
        let info = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..std::mem::zeroed() };
        let mut process: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 0, 0, null(), null(), &info, &mut process) == 0 {
            return Err(io::Error::last_os_error());
        }
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(())
}

/// Puts the file into the command where Windows would.
fn fill(command: &str, file: &str) -> String {
    let (mut out, mut chars, mut used) = (String::new(), command.chars(), false);
    while let Some(c) = chars.next() {
        match if c == '%' { chars.next() } else { None } {
            None => out.push(c),
            Some('1' | 'l' | 'L' | 'v' | 'V' | 'd' | 'D') => {
                out += file;
                used = true;
            }
            Some('%') => out.push('%'),
            // More arguments, a web address and a shell object, none of which there are.
            Some('*' | '0' | '2'..='9' | 'u' | 'U' | 'i' | 'I') => {}
            Some(other) => out.extend(['%', other]),
        }
    }
    if used { out } else { format!("{out} \"{file}\"") }
}

pub fn open(path: &Path) -> io::Result<()> {
    let file = wide(path.as_os_str());
    if file.len() > 260 {
        return open_deep(path);
    }
    let dir = wide(path.parent().unwrap_or(path).as_os_str());
    let null = std::ptr::null;
    let result = unsafe {
        ShellExecuteW(std::ptr::null_mut(), null(), file.as_ptr(), null(), dir.as_ptr(), SW_SHOWNORMAL)
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::other("Windows has no app to open this file, or access was denied"))
    }
}

/// Free and total bytes on a drive. None for an empty card reader and the like.
pub fn space(drive: &Path) -> Option<(u64, u64)> {
    let (mut free, mut total) = (0, 0);
    let ok = unsafe { GetDiskFreeSpaceExW(wide(drive.as_os_str()).as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    (ok != 0 && total > 0).then_some((free, total))
}

/// Everything inside, without following links. Folders that can't be read count as empty.
pub fn folder_size(dir: &Path) -> u64 {
    let (mut size, mut dirs) = (0, vec![dir.to_owned()]);
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = item.metadata() else { continue };
            if meta.is_dir() {
                dirs.push(item.path());
            } else {
                size += meta.len();
            }
        }
    }
    size
}

pub fn human_size(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if n < 1024.0 {
            return if unit == "B" || n >= 10.0 { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") };
        }
        n /= 1024.0;
    }
    format!("{n:.1} TB")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speed check, run on demand: FM_BENCH=<folder> cargo test --release bench -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench() {
        let dir = PathBuf::from(std::env::var("FM_BENCH").unwrap());
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let mut e = list(&dir).unwrap();
            let listed = t.elapsed();
            sort(&mut e, SortBy::Name, false);
            println!("{} items: list {listed:?}, list+sort {:?}", e.len(), t.elapsed());
        }
    }

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("fm-test-{}-{name}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            Tmp(p)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn starts_apps_on_deep_files() {
        assert_eq!(fill(r#""C:\a b\x.exe" /n "%1" %*"#, r"D:\f.txt"), r#""C:\a b\x.exe" /n "D:\f.txt" "#);
        assert_eq!(fill(r#"w.exe /n "%1" /o "%u""#, "f"), r#"w.exe /n "f" /o """#);
        assert_eq!(fill("x.exe", "f"), r#"x.exe "f""#);
        assert_eq!(fill("x.exe 100%% %L %", "f"), "x.exe 100% f %");

        let t = Tmp::new("open");
        let deep = (0..5).fold(t.0.clone(), |p, i| p.join(format!("{i}{}", "x".repeat(60))));
        fs::create_dir_all(&deep).unwrap();
        // A script without a window that leaves a mark.
        let (file, mark) = (deep.join("a long name.vbs"), t.0.join("mark"));
        fs::write(&file, format!("CreateObject(\"Scripting.FileSystemObject\").CreateTextFile \"{}\"", mark.display())).unwrap();
        assert!(open(&file).unwrap_err().to_string().contains("run programs"));
        start(r#"wscript.exe "%1" %*"#, &file).unwrap();
        for _ in 0..100 {
            if mark.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(mark.exists());
        assert!(open(&deep.join("a.fm-no-such-kind")).is_err());
    }

    /// Prints which command opens each common kind of file on this PC. Starts nothing.
    #[test]
    #[ignore]
    fn commands() {
        for kind in ["txt", "pdf", "docx", "xlsx", "jpg", "png", "mp4", "mp3", "zip", "html", "json", "rs", "exe", "bat", "lnk", "url", "nokind", ""] {
            let k = wide(OsStr::new(&format!(".{kind}")));
            let mut c = vec![0u16; 4096];
            let mut len = 4096;
            let hr = unsafe { AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_COMMAND, k.as_ptr(), std::ptr::null(), c.as_mut_ptr(), &mut len) };
            let text = String::from_utf16_lossy(&c[..if hr == 0 { len as usize - 1 } else { 0 }]);
            println!("CMD {kind} dangerous={} {hr:#x} {text}", unsafe { AssocIsDangerous(k.as_ptr()) });
        }
    }

    #[test]
    fn reads_typed_paths() {
        let here = Path::new(r"D:\a\b");
        let to = |t: &str| typed_path(t, here).to_string_lossy().into_owned();
        assert_eq!(to("C:"), "C:\\");
        assert_eq!(to(" \"C:/x y/z\" "), r"C:\x y\z");
        assert_eq!(to(".."), r"D:\a");
        assert_eq!(to("sub"), r"D:\a\b\sub");
        assert_eq!(to("%SystemRoot%"), std::env::var("SystemRoot").unwrap());
        assert_eq!(to(r"\\srv\share\x"), r"\\srv\share\x");
    }

    #[test]
    fn names_many_files() {
        let names = |n: usize, p: &str| {
            let files: Vec<PathBuf> = (0..n).map(|i| format!(r"C:\f{i}.tar.gz").into()).collect();
            let naming = Naming { pattern: p.into(), replace: false, find: String::new(), with: String::new() };
            new_names(&files, &naming).into_iter().map(|x| x.1).collect::<Vec<_>>()
        };
        assert_eq!(names(2, "trip #"), ["trip 1.gz", "trip 2.gz"]);
        assert_eq!(names(10, "#-*")[..2], ["01-f0.tar.gz", "02-f1.tar.gz"]);
        assert!(names(3, "*").is_empty());
        assert_eq!(replace("IMG_img-Ä", "img", "x"), "x_x-Ä");
        assert_eq!(replace("aÄäb", "ä", ""), "ab");
        assert_eq!(replace("aaa", "aa", "b"), "ba");
        assert_eq!(replace("abc", "", "x"), "abc");
        // A sign that gets longer in small letters.
        assert_eq!(replace("İx.y", "X", "z"), "İz.y");
        let naming = Naming { pattern: String::new(), replace: true, find: "JPG".into(), with: "photo".into() };
        assert_eq!(new_names(&[r"C:\jpg 1.jpg".into(), r"C:\b.jpg".into()], &naming), [(r"C:\jpg 1.jpg".into(), "photo 1.jpg".to_owned())]);
    }

    #[test]
    fn long_form_of_paths() {
        let form = |p: &str| String::from_utf16(&wide_long(Path::new(p))).unwrap();
        let tail = "x".repeat(250);
        assert_eq!(form(r"C:\a"), "C:\\a\0");
        assert_eq!(form(&format!("C:/a/../{tail}")), format!("\\\\?\\C:\\{tail}\0"));
        assert_eq!(form(&format!(r"\\srv\share\{tail}")), format!("\\\\?\\UNC\\srv\\share\\{tail}\0"));
    }

    fn names(e: &[Entry]) -> Vec<&str> {
        e.iter().map(|e| e.label.as_str()).collect()
    }

    #[test]
    fn sorts_naturally_with_folders_first() {
        let t = Tmp::new("sort");
        for f in ["file10.txt", "file2.txt", "File1.txt"] {
            fs::write(t.0.join(f), f).unwrap();
        }
        fs::create_dir(t.0.join("zoo")).unwrap();
        let mut e = list(&t.0).unwrap();
        sort(&mut e, SortBy::Name, false);
        assert_eq!(names(&e), ["zoo", "File1.txt", "file2.txt", "file10.txt"]);
        sort(&mut e, SortBy::Name, true);
        assert_eq!(names(&e), ["zoo", "file10.txt", "file2.txt", "File1.txt"]);
    }

    #[test]
    fn rename_never_overwrites_or_escapes() {
        let t = Tmp::new("rename");
        let (a, b) = (t.0.join("a.txt"), t.0.join("b.txt"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert!(rename(&a, "b.txt").is_err());
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        for bad in ["", "..", r"..\x", "a/b", "a:b"] {
            assert!(rename(&a, bad).is_err(), "{bad}");
        }
        assert!(rename(&a, "A.txt").is_ok());
        assert_eq!(rename(&a, "c.txt").unwrap(), t.0.join("c.txt"));
    }

    #[test]
    fn new_folder_picks_a_free_name() {
        let t = Tmp::new("newdir");
        assert!(new_folder(&t.0).unwrap().ends_with("New folder"));
        assert!(new_folder(&t.0).unwrap().ends_with("New folder (2)"));
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(29 * 1024), "29 KB");
    }
}
