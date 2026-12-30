//! Finds files by name on whole drives. Many threads list every folder once into
//! memory; after that each search only scans that list, and Windows reports what
//! is new so the list stays current. Needs no admin rights. The list is also kept on
//! disk, so the next run can search at once while it reads the drive again.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use windows_sys::Win32::Storage::FileSystem::{FILE_ACTION_ADDED, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME};
use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

use crate::watch::{self, Change, Watch};

pub const LIMIT: usize = 1000;

/// What one thread found. Names sit back to back, each followed by a newline,
/// which no Windows file name can contain, so one scan covers them all.
#[derive(Default)]
struct Chunk {
    dirs: Vec<PathBuf>,
    items: Vec<Item>,
    names: String,
    lower: String,
    denied: usize,
}

struct Item {
    dir: u32,
    /// Where the name ends in `names` and in `lower`.
    name: u32,
    lower: u32,
    facts: Facts,
}

/// Size, or `FOLDER`, and when it was changed, in minutes since 1601.
type Facts = (u64, u32);

const FOLDER: u64 = u64::MAX;
/// Windows counts in steps of 100 nanoseconds.
const MINUTE: u64 = 600_000_000;

fn facts(meta: io::Result<fs::Metadata>) -> Facts {
    // Links to folders are folders too, though they are never walked.
    meta.map_or((0, 0), |m| (if m.file_attributes() & 0x10 != 0 { FOLDER } else { m.len() }, (m.last_write_time() / MINUTE) as u32))
}

#[derive(PartialEq, Debug)]
pub struct Kind {
    pub name: &'static str,
    pub icon: char,
    /// Empty for folders.
    endings: &'static [&'static str],
}

pub const KINDS: [Kind; 8] = [
    Kind { name: "Folders", icon: '\u{E8B7}', endings: &[] },
    Kind { name: "Pictures", icon: '\u{E8B9}', endings: &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "heic", "tif", "tiff", "psd", "raw"] },
    Kind { name: "Videos", icon: '\u{E714}', endings: &["mp4", "mkv", "mov", "avi", "webm", "wmv", "m4v", "flv"] },
    Kind { name: "Music", icon: '\u{EC4F}', endings: &["mp3", "wav", "flac", "ogg", "m4a", "aac", "wma", "opus"] },
    Kind { name: "Documents", icon: '\u{E8A5}', endings: &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "odt", "ods", "odp", "rtf", "csv", "epub"] },
    Kind { name: "Zip files", icon: '\u{F012}', endings: &["zip", "rar", "7z", "gz", "tar", "xz", "bz2", "zst", "tgz", "iso"] },
    Kind { name: "Programs", icon: '\u{E756}', endings: &["exe", "msi", "bat", "cmd", "ps1", "msix", "appx"] },
    Kind { name: "Code", icon: '\u{E943}', endings: &["rs", "py", "js", "ts", "tsx", "jsx", "c", "cpp", "h", "hpp", "cs", "java", "go", "html", "css", "json", "toml", "yaml", "yml", "sql", "sh"] },
];

/// Its place in `KINDS`.
pub fn kind_of(lower: &str, folder: bool) -> Option<usize> {
    KINDS.iter().position(|k| k.is(lower, folder))
}

impl Kind {
    fn is(&self, lower: &str, folder: bool) -> bool {
        match self.endings {
            [] => folder,
            endings => !folder && lower.rsplit_once('.').is_some_and(|x| endings.contains(&x.1)),
        }
    }
}

/// What a search is narrowed to, besides the name.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Only {
    pub kind: Option<&'static Kind>,
    /// At least this many bytes.
    pub bigger: u64,
    /// Changed in this many days; 0 for any time.
    pub days: u32,
}

impl Only {
    /// The first minute that is recent enough.
    fn since(&self) -> u32 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 60) as u32;
        // Minutes from 1601 to 1970.
        if self.days == 0 { 0 } else { now + 194_074_560 - self.days * 1440 }
    }

    fn keeps(&self, since: u32, lower: &str, (size, changed): Facts) -> bool {
        let big = self.bigger == 0 || (size != FOLDER && size >= self.bigger);
        big && changed >= since && self.kind.is_none_or(|k| k.is(lower, size == FOLDER))
    }

    /// Checks again what the disk says now.
    pub fn check(&self, entries: &mut Vec<crate::ops::Entry>) {
        let since = self.since();
        entries.retain(|e| self.keeps(since, &e.lower, (if e.is_dir { FOLDER } else { e.size }, (e.modified / MINUTE) as u32)));
    }
}

pub struct Index {
    chunks: Vec<Chunk>,
    live: Arc<Live>,
    _watch: Option<Watch>,
    /// False if an eject cut the reading short, or if this is the list of an earlier run.
    pub whole: bool,
    pub built: Instant,
}

/// What changed since the drive was read.
/// shortcut: a file that grows in place keeps its old size, until the drive is read again
#[derive(Default)]
struct Live {
    added: Mutex<Added>,
    /// False once changes may have been missed.
    current: AtomicBool,
    /// The drive is being ejected.
    leaving: AtomicBool,
    /// Locked while the drive is being read.
    reading: Mutex<()>,
}

#[derive(Default)]
struct Added {
    chunk: Chunk,
    dirs: HashMap<PathBuf, u32>,
    /// Where each path is in `chunk`.
    seen: HashMap<PathBuf, usize>,
    /// Deleted or moved away. Search checks its results on disk anyway; sizes need this.
    gone: HashSet<PathBuf>,
}

impl Added {
    /// Past this it is cheaper to read the drive again.
    const MAX: usize = 300_000;

    fn remove(&mut self, path: PathBuf) {
        let mut empty = |i: usize| self.chunk.items[i].facts.0 = 0;
        if let Some(i) = self.seen.remove(&path) {
            empty(i);
        }
        // A folder takes along everything inside it.
        if self.dirs.keys().any(|d| d.starts_with(&path)) {
            self.seen.retain(|p, i| !p.starts_with(&path) || { empty(*i); false });
        }
        self.gone.insert(path);
    }

    fn add(&mut self, path: PathBuf, facts: Facts) {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return };
        if let Some(&i) = self.seen.get(&path) {
            self.chunk.items[i].facts = facts;
            return;
        }
        let id = *self.dirs.entry(dir.to_owned()).or_insert_with(|| {
            self.chunk.dirs.push(dir.to_owned());
            self.chunk.dirs.len() as u32 - 1
        });
        self.chunk.push(id, &name.to_string_lossy(), facts);
        self.seen.insert(path, self.chunk.items.len() - 1);
    }
}

/// Names that changed, in lower case, or None if Windows lost track of some.
pub type Changes = Option<Vec<String>>;

/// Keeps `live` up to date and reports changes until the watch is dropped.
fn watch(root: &Path, live: Arc<Live>, report: impl Fn(Changes) + Send + 'static) -> Option<Watch> {
    let started = {
        let live = live.clone();
        Watch::start(root, 1024, watch::NAMES, move |change| {
            if let Change::Leaving = change {
                live.leaving.store(true, Ordering::Relaxed);
                live.current.store(false, Ordering::Relaxed);
                drop(live.reading.lock());
                return true;
            }
            let Change::Events(events) = change else {
                live.current.store(false, Ordering::Relaxed);
                report(None);
                return false;
            };
            let mut names = vec![];
            let mut new = vec![];
            for (action, path) in events {
                names.extend(path.file_name().map(|n| n.to_string_lossy().to_lowercase()));
                if action == FILE_ACTION_ADDED || action == FILE_ACTION_RENAMED_NEW_NAME {
                    // A folder moved in or renamed is one event for everything inside it.
                    let mut folders = vec![];
                    let meta = fs::symlink_metadata(&path);
                    if meta.as_ref().is_ok_and(|m| m.is_dir()) {
                        folders.push(path.clone());
                    }
                    new.push((path, Some(facts(meta))));
                    while let Some(folder) = folders.pop() {
                        for item in fs::read_dir(folder).into_iter().flatten().flatten() {
                            names.push(item.file_name().to_string_lossy().to_lowercase());
                            if item.file_type().is_ok_and(|t| t.is_dir()) {
                                folders.push(item.path());
                            }
                            new.push((item.path(), Some(facts(item.metadata()))));
                        }
                    }
                } else if action == FILE_ACTION_REMOVED || action == FILE_ACTION_RENAMED_OLD_NAME {
                    new.push((path, None));
                }
            }
            let mut added = live.added.lock().unwrap();
            for (path, facts) in new {
                match facts {
                    Some(facts) => added.add(path, facts),
                    None => added.remove(path),
                }
            }
            let full = added.seen.len() + added.gone.len() > Added::MAX;
            drop(added);
            if full {
                live.current.store(false, Ordering::Relaxed);
            }
            report((!full).then_some(names));
            !full
        })
    };
    // If it can't be watched, the index is simply rebuilt now and then.
    let watch = started.ok()?;
    live.current.store(watch.alive(), Ordering::Relaxed);
    Some(watch)
}

impl Index {
    /// `report` is called from another thread whenever names on the drive change.
    pub fn build(root: &Path, report: impl Fn(Changes) + Send + 'static) -> Index {
        let live = Arc::<Live>::default();
        let reading = live.reading.lock().unwrap();
        // First, so that nothing created during the walk is missed.
        let _watch = watch(root, live.clone(), report);
        // Folders still to list, and how many threads are listing one right now.
        let queue = Mutex::new((vec![root.to_path_buf()], 0usize));
        let wake = Condvar::new();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let worker = || {
            // The window, and whatever else runs, goes first.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
            let mut chunk = Chunk::default();
            loop {
                let mut q = queue.lock().unwrap();
                let dir = loop {
                    if live.leaving.load(Ordering::Relaxed) {
                        q.0.clear();
                    }
                    if let Some(dir) = q.0.pop() {
                        break dir;
                    }
                    if q.1 == 0 {
                        return chunk;
                    }
                    q = wake.wait(q).unwrap();
                };
                q.1 += 1;
                drop(q);
                let found = chunk.list(dir);
                let mut q = queue.lock().unwrap();
                q.0.extend(found);
                q.1 -= 1;
                drop(q);
                wake.notify_all();
            }
        };
        let chunks = std::thread::scope(|s| {
            let all: Vec<_> = (0..threads).map(|_| s.spawn(worker)).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        drop(reading);
        let whole = !live.leaving.load(Ordering::Relaxed);
        Index { chunks, live, _watch, whole, built: Instant::now() }
    }

    pub fn len(&self) -> usize {
        self.chunks.iter().map(|c| c.items.len()).sum::<usize>() + self.live.added.lock().unwrap().chunk.items.len()
    }

    /// Is Windows still reporting every change?
    pub fn current(&self) -> bool {
        self.live.current.load(Ordering::Relaxed)
    }

    /// Adds a file now rather than when Windows reports it.
    pub fn add(&self, path: PathBuf) {
        let facts = facts(fs::symlink_metadata(&path));
        self.live.added.lock().unwrap().add(path, facts);
    }

    /// Folders Windows would not let us read.
    pub fn denied(&self) -> usize {
        self.chunks.iter().map(|c| c.denied).sum()
    }

    /// The bytes in each folder in `folder`, with everything inside.
    pub fn space(&self, folder: &Path) -> HashMap<String, u64> {
        let added = self.live.added.lock().unwrap();
        let none = HashSet::new();
        // What is deleted is only in the first list; the live one is up to date.
        let chunks = self.chunks.iter().map(|c| (c, &added.gone)).chain([(&added.chunk, &none)]);
        let folder = folder.to_string_lossy();
        let folder = folder.trim_end_matches('\\');
        let mut all = HashMap::new();
        std::thread::scope(|s| {
            let parts: Vec<_> = chunks.map(|(chunk, gone)| s.spawn(move || chunk.space(folder, gone))).collect();
            for (name, size) in parts.into_iter().flat_map(|t| t.join().unwrap()) {
                *all.entry(name).or_default() += size;
            }
        });
        all
    }

    /// Per thread's chunk: its sizes, the folders, the names, and for each name its
    /// folder, size and date.
    pub fn save(&self, file: &Path) -> io::Result<()> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        // Written aside first, so a crash can't leave half a file; not shared, so a
        // second window can't write into it.
        let new = file.with_extension("new");
        let mut out = BufWriter::new(fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).open(&new)?);
        out.write_all(MAGIC)?;
        for c in &self.chunks {
            let dirs: String = c.dirs.iter().map(|d| d.to_string_lossy() + "\n").collect();
            for n in [dirs.len(), c.names.len(), c.items.len()] {
                out.write_all(&(n as u64).to_le_bytes())?;
            }
            out.write_all(dirs.as_bytes())?;
            out.write_all(c.names.as_bytes())?;
            for item in &c.items {
                out.write_all(&item.dir.to_le_bytes())?;
                out.write_all(&item.facts.0.to_le_bytes())?;
                out.write_all(&item.facts.1.to_le_bytes())?;
            }
        }
        out.into_inner()?;
        fs::rename(new, file)
    }

    /// The list of an earlier run. None if there is none or it is damaged.
    pub fn load(file: &Path) -> Option<Index> {
        let data = fs::read(file).ok()?;
        let mut rest = data.strip_prefix(MAGIC)?;
        let mut parts = vec![];
        while !rest.is_empty() {
            let mut take = |n: usize| rest.split_off(..n);
            let mut size = || Some(u64::from_le_bytes(take(8)?.try_into().ok()?) as usize);
            let (dirs, names, items) = (size()?, size()?, size()?);
            parts.push((take(dirs)?, take(names)?, take(items.checked_mul(16)?)?));
        }
        let chunks = std::thread::scope(|s| {
            let all: Vec<_> = parts.into_iter().map(|(dirs, names, ids)| {
                s.spawn(move || {
                    let mut chunk = Chunk { dirs: str::from_utf8(dirs).ok()?.lines().map(Into::into).collect(), ..Default::default() };
                    let mut ids = ids.chunks_exact(16).map(|b| {
                        let (dir, size, changed) = (b[..4].try_into().unwrap(), b[4..12].try_into().unwrap(), b[12..].try_into().unwrap());
                        (u32::from_le_bytes(dir), (u64::from_le_bytes(size), u32::from_le_bytes(changed)))
                    });
                    for name in str::from_utf8(names).ok()?.split_terminator('\n') {
                        let (dir, facts) = ids.next().filter(|x| (x.0 as usize) < chunk.dirs.len())?;
                        chunk.push(dir, name, facts);
                    }
                    Some(chunk)
                })
            }).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect::<Option<_>>()
        })?;
        Some(Index { chunks, live: Default::default(), _watch: None, whole: false, built: Instant::now() })
    }
}

const MAGIC: &[u8] = b"Frosty Files list 2\n";

/// Paths on any of these drives whose name contains every word, best match first, and
/// how many matched in all. Without words, the biggest or the newest come first.
pub fn find(drives: &[Arc<Index>], query: &str, only: Only) -> (Vec<PathBuf>, usize) {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    // The longest word is the rarest, so scan for that one.
    let main = words.iter().max_by_key(|w| w.len());
    if main.is_none() && only == Only::default() {
        return (vec![], 0);
    }
    let since = only.since();
    let newest = only.bigger == 0 && (only.days > 0 || only.kind.is_some_and(|k| k.endings.is_empty()));
    let whole = query.trim();
    let added: Vec<_> = drives.iter().map(|d| d.live.added.lock().unwrap()).collect();
    let chunks: Vec<&Chunk> = drives.iter().flat_map(|d| &d.chunks).chain(added.iter().map(|a| &a.chunk)).collect();
    let mut hits: Vec<(u8, u64, usize, usize)> = std::thread::scope(|s| {
        let words = &words;
        let all: Vec<_> = chunks.iter().enumerate().map(|(c, chunk)| {
            s.spawn(move || {
                let mut hits = vec![];
                let mut look = |i: usize| {
                    let (name, facts) = (chunk.lower(i), chunk.items[i].facts);
                    if !words.iter().all(|w| name.contains(w)) || !only.keeps(since, name, facts) {
                        return;
                    }
                    let (rank, order) = match name.strip_prefix(whole) {
                        _ if words.is_empty() && newest => (0, !facts.1 as u64),
                        _ if words.is_empty() => (0, !facts.0),
                        Some("") => (0, name.len() as u64),
                        Some(rest) if rest.starts_with('.') => (1, name.len() as u64),
                        Some(_) => (2, name.len() as u64),
                        None => (3, name.len() as u64),
                    };
                    hits.push((rank, order, c, i));
                };
                let Some(main) = main else {
                    (0..chunk.items.len()).for_each(look);
                    return hits;
                };
                let (mut from, mut next) = (0, 0);
                while let Some(at) = chunk.lower[from..].find(main) {
                    // Common words often match the very next name; else skip ahead.
                    let i = match chunk.items[next].lower as usize > from + at {
                        true => next,
                        false => next + chunk.items[next..].partition_point(|x| x.lower as usize <= from + at),
                    };
                    next = i + 1;
                    from = chunk.items[i].lower as usize;
                    look(i);
                }
                hits
            })
        }).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    let total = hits.len();
    if total > LIMIT {
        hits.select_nth_unstable(LIMIT);
        hits.truncate(LIMIT);
    }
    hits.sort_unstable();
    // A file that was replaced is in both the first list and the live one.
    let mut seen = HashSet::new();
    let count = hits.len();
    let paths: Vec<_> = hits.into_iter().map(|(_, _, c, i)| chunks[c].path(i)).filter(|p| seen.insert(p.clone())).collect();
    let total = total - (count - paths.len());
    (paths, total)
}

impl Chunk {
    /// Records everything in `dir` and returns the folders in it.
    fn list(&mut self, dir: PathBuf) -> Vec<PathBuf> {
        let mut found = vec![];
        let Ok(items) = fs::read_dir(&dir) else {
            self.denied += 1;
            return found;
        };
        let id = self.dirs.len() as u32;
        for item in items.flatten() {
            let name = item.file_name();
            let name = name.to_string_lossy();
            self.push(id, &name, facts(item.metadata()));
            // False for links to other folders, so nothing is walked twice or forever.
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                found.push(dir.join(&*name));
            }
        }
        self.dirs.push(dir);
        found
    }

    fn push(&mut self, dir: u32, name: &str, facts: Facts) {
        self.names.push_str(name);
        self.names.push('\n');
        self.lower.push_str(&name.to_lowercase());
        self.lower.push('\n');
        self.items.push(Item { dir, name: self.names.len() as u32, lower: self.lower.len() as u32, facts });
    }

    fn path(&self, i: usize) -> PathBuf {
        self.dirs[self.items[i].dir as usize].join(self.name(i))
    }

    fn name(&self, i: usize) -> &str {
        let start = if i == 0 { 0 } else { self.items[i - 1].name as usize };
        &self.names[start..self.items[i].name as usize - 1]
    }

    fn lower(&self, i: usize) -> &str {
        let start = if i == 0 { 0 } else { self.items[i - 1].lower as usize };
        &self.lower[start..self.items[i].lower as usize - 1]
    }

    fn space(&self, folder: &str, gone: &HashSet<PathBuf>) -> Vec<(String, u64)> {
        let mut out: Vec<(String, u64)> = vec![];
        let mut ids: HashMap<&str, usize> = HashMap::new();
        // Which folder in `folder` each one is in, and whether something was deleted from it.
        let parents: HashSet<&Path> = gone.iter().filter_map(|p| p.parent()).collect();
        let inside: Vec<Option<(usize, bool)>> = self.dirs.iter().map(|dir| {
            let path = dir.to_str()?;
            let rest = path.get(folder.len()..).filter(|_| path.as_bytes()[..folder.len()].eq_ignore_ascii_case(folder.as_bytes()))?;
            let name = rest.strip_prefix('\\')?.split('\\').next().filter(|n| !n.is_empty())?;
            if !gone.is_empty() && dir.ancestors().any(|d| gone.contains(d)) {
                return None;
            }
            let id = *ids.entry(name).or_insert_with(|| {
                out.push((name.to_owned(), 0));
                out.len() - 1
            });
            Some((id, parents.contains(&**dir)))
        }).collect();
        for (i, item) in self.items.iter().enumerate() {
            if let Some((id, check)) = inside[item.dir as usize]
                && item.facts.0 != FOLDER
                && !(check && gone.contains(&self.path(i)))
            {
                out[id].1 += item.facts.0;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_by_words_best_first() {
        let dir = std::env::temp_dir().join(format!("fm-search-{}", std::process::id()));
        fs::create_dir_all(dir.join("deep/er")).unwrap();
        for f in ["my report old.txt", "deep/Report.txt", "deep/er/report-2.txt", "deep/er/ÜBER.txt", "x.txt"] {
            fs::write(dir.join(f), "").unwrap();
        }
        let file = dir.with_extension("list");
        let index = Index::build(&dir, |_| {});
        index.save(&file).unwrap();
        let saved = Index::load(&file).unwrap();
        assert_eq!((saved.len(), saved.whole), (7, false));
        // A damaged list is refused, not half used.
        let data = fs::read(&file).unwrap();
        for cut in [0, 5, 30, data.len() - 1] {
            fs::write(&file, &data[..cut]).unwrap();
            assert!(Index::load(&file).is_none(), "{cut}");
        }
        fs::remove_file(&file).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let both = [Arc::new(index), Arc::new(saved)];
        let find = |q: &str| -> Vec<String> {
            let paths = find(&both[..1], q, Only::default()).0;
            assert_eq!(paths, find(&both[1..], q, Only::default()).0);
            // The same file on both is listed once.
            assert_eq!(find(&both, q, Only::default()).1, paths.len());
            paths.iter().map(|p| p.strip_prefix(&dir).unwrap().display().to_string()).collect()
        };
        assert_eq!(both[0].len(), 7);
        assert_eq!(find("report"), [r"deep\Report.txt", r"deep\er\report-2.txt", "my report old.txt"]);
        assert_eq!(find("OLD rep"), ["my report old.txt"]);
        assert_eq!(find("über"), [r"deep\er\ÜBER.txt"]);
        assert!(find("  ").is_empty() && find("nope").is_empty());
    }

    #[test]
    fn filters_and_adds_up() {
        let dir = std::env::temp_dir().join(format!("fm-space-{}", std::process::id()));
        fs::create_dir_all(dir.join("a/deep")).unwrap();
        fs::create_dir_all(dir.join("ab")).unwrap();
        for (f, size) in [("a/one.MP4", 3000), ("a/deep/two.txt", 500), ("ab/three.txt", 70), ("here.png", 9)] {
            fs::write(dir.join(f), vec![0; size]).unwrap();
        }
        let old = fs::File::options().write(true).open(dir.join("here.png")).unwrap();
        old.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86400)).unwrap();
        drop(old);
        let (tx, rx) = std::sync::mpsc::channel();
        let index = Arc::new(Index::build(&dir, move |c| drop(tx.send(c))));
        let names = |q: &str, only: Only| -> Vec<String> {
            find(&[index.clone()], q, only).0.iter().map(|p| p.file_name().unwrap().to_string_lossy().into()).collect()
        };
        let kind = |n: &str| KINDS.iter().find(|k| k.name == n);
        assert_eq!(names("", Only { bigger: 70, ..Default::default() }), ["one.MP4", "two.txt", "three.txt"]);
        assert_eq!(names("t", Only { bigger: 71, ..Default::default() }), ["two.txt"]);
        assert_eq!(names("", Only { kind: kind("Videos"), ..Default::default() }), ["one.MP4"]);
        assert_eq!(names("deep", Only { kind: kind("Folders"), ..Default::default() }), ["deep"]);
        assert_eq!(names("", Only { kind: kind("Pictures"), days: 60, ..Default::default() }), ["here.png"]);
        assert!(names("", Only { kind: kind("Pictures"), days: 30, ..Default::default() }).is_empty());

        // "ab" is not inside "a", and a folder may be typed in any case.
        let space = |sub: &str| {
            let mut all: Vec<_> = index.space(&dir.join(sub)).into_iter().collect();
            all.sort();
            all
        };
        let is = |all: &[(&str, u64)]| all.iter().map(|x| (x.0.to_string(), x.1)).collect::<Vec<_>>();
        assert_eq!(space(""), is(&[("a", 3500), ("ab", 70)]));
        assert_eq!(space("A"), is(&[("deep", 500)]));
        let wait = |name: &str| while !rx.recv_timeout(std::time::Duration::from_secs(5)).expect(name).unwrap().contains(&name.to_string()) {};
        fs::remove_file(dir.join("a/one.MP4")).unwrap();
        fs::rename(dir.join("a/deep"), dir.join("ab/moved")).unwrap();
        fs::rename(dir.join("here.png"), dir.join("a/last.png")).unwrap();
        wait("last.png");
        assert_eq!(space(""), is(&[("a", 9), ("ab", 570)]));
        // Now from the live list.
        fs::rename(dir.join("ab/moved"), dir.join("moved")).unwrap();
        fs::remove_file(dir.join("a/last.png")).unwrap();
        fs::write(dir.join("end"), "").unwrap();
        wait("end");
        assert_eq!(space(""), is(&[("a", 0), ("ab", 70), ("moved", 500)]));
        drop(index);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sees_changes_live() {
        let base = std::env::temp_dir().join(format!("fm-live-{}", std::process::id()));
        let (dir, outside) = (base.join("drive"), base.join("outside"));
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(outside.join("deep")).unwrap();
        fs::write(outside.join("deep/inner.txt"), "").unwrap();
        fs::write(dir.join("old.txt"), "").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let index = Arc::new(Index::build(&dir, move |c| drop(tx.send(c))));
        assert!(index.current());
        let wait = |name: &str| {
            let end = Instant::now() + std::time::Duration::from_secs(5);
            while !rx.recv_timeout(end - Instant::now()).expect(name).unwrap().contains(&name.to_string()) {}
            find(&[index.clone()], name, Only::default()).0
        };
        fs::write(dir.join("Neü.txt"), "").unwrap();
        assert_eq!(wait("neü.txt"), [dir.join("Neü.txt")]);
        fs::rename(dir.join("Neü.txt"), dir.join("named.txt")).unwrap();
        assert_eq!(wait("named.txt"), [dir.join("named.txt")]);
        fs::rename(&outside, dir.join("moved")).unwrap();
        assert_eq!(wait("inner.txt"), [dir.join("moved/deep/inner.txt")]);
        // Deleting is reported too, and a file made again is listed once.
        fs::remove_file(dir.join("old.txt")).unwrap();
        wait("old.txt");
        fs::write(dir.join("old.txt"), "").unwrap();
        assert_eq!(wait("old.txt"), [dir.join("old.txt")]);
        drop(index);
        fs::remove_dir_all(&base).unwrap();
    }

    /// FM_BENCH='C:\ D:\' cargo test --release bench_drives -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_drives() {
        let roots = std::env::var("FM_BENCH").unwrap();
        let start = Instant::now();
        let all: Vec<_> = std::thread::scope(|s| {
            let all: Vec<_> = roots.split(' ').map(|root| s.spawn(move || {
                let index = Index::build(root.as_ref(), |_| {});
                println!("{root}: {} items, {} denied, ready after {:?}", index.len(), index.denied(), start.elapsed());
                Arc::new(index)
            })).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let file = std::env::temp_dir().join(format!("fm-bench-{}", std::process::id()));
        for index in &all {
            let t = Instant::now();
            index.save(&file).unwrap();
            let (saved, t) = (t.elapsed(), Instant::now());
            let again = Index::load(&file).unwrap();
            println!("saved in {saved:?}, {} MB, loaded in {:?}", fs::metadata(&file).unwrap().len() >> 20, t.elapsed());
            assert_eq!(again.len(), index.chunks.iter().map(|c| c.items.len()).sum::<usize>());
        }
        fs::remove_file(file).unwrap();
        let t = Instant::now();
        let space = all[0].space(roots.split(' ').next().unwrap().as_ref());
        println!("space: {} GB in {} folders in {:?}", space.values().sum::<u64>() >> 30, space.len(), t.elapsed());
        for q in ["e", "report", "notepad.exe", "zzzqqq", ""] {
            let t = Instant::now();
            let (paths, total) = find(&all, q, Only { bigger: if q.is_empty() { 100 << 20 } else { 0 }, ..Default::default() });
            let (searched, t) = (t.elapsed(), Instant::now());
            let shown = crate::ops::found_all(paths).len();
            println!("  {q}: {total} found in {searched:?}, {shown} looked up in {:?}", t.elapsed());
        }
    }
}
