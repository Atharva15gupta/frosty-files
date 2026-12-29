//! Copy, move and delete through Explorer's own engine: progress window, conflict
//! and admin prompts, Recycle Bin. It reports what really happened to each item,
//! which is what undo is built on.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{fs, io};

use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    COPYENGINE_E_USER_CANCELLED, FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMMKDIR, FOF_RENAMEONCOLLISION,
    FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result, implement};

use crate::ops;

/// Where an item was, and where it is now. For a deleted item that is its file in the Recycle Bin.
pub type Moves = Vec<(PathBuf, PathBuf)>;

pub struct Report {
    pub result: std::result::Result<(), String>,
    pub moved: Moves,
}

pub fn copy(from: &[PathBuf], to: &Path) -> Report {
    // Windows' own engine gives up on folders that would end up too deep.
    let deep = |p: &&PathBuf| p.file_name().is_some_and(|n| {
        let target = to.join(n);
        p.is_dir() && !target.exists() && !target.starts_with(p) && !p.is_symlink() && gets_too_long(p, &target).unwrap_or(false)
    });
    let (deep, from): (Vec<&PathBuf>, Vec<&PathBuf>) = from.iter().partition(deep);
    for p in deep {
        if let Err(e) = copy_tree(p, &to.join(p.file_name().unwrap_or_default())) {
            return Report { result: Err(format!("Copying {} stopped: {e}", p.display())), moved: vec![] };
        }
    }
    if from.is_empty() {
        return Report { result: Ok(()), moved: vec![] };
    }
    // Pasting into the same folder makes "x - Copy"; elsewhere Windows asks.
    let same = from.iter().any(|p| p.parent() == Some(to));
    run(from.iter().map(|p| (p.to_path_buf(), Job::Copy(to))), if same { FOF_RENAMEONCOLLISION } else { FILEOPERATION_FLAGS(0) })
}

/// Would anything in `from` pass Windows' limit as part of `to`? No if there are
/// links inside: Windows knows how to copy those, `copy_tree` doesn't.
fn gets_too_long(from: &Path, to: &Path) -> io::Result<bool> {
    let mut long = ops::too_long(to);
    for item in fs::read_dir(from)? {
        let item = item?;
        let (kind, target) = (item.file_type()?, to.join(item.file_name()));
        if kind.is_symlink() {
            return Err(io::Error::other("link"));
        }
        long |= if kind.is_dir() { gets_too_long(&item.path(), &target)? } else { ops::too_long(&target) };
    }
    Ok(long)
}

/// `to` must be new, so nothing can be replaced.
/// shortcut: no progress window or cancel, add them if huge deep folders get copied often
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for item in fs::read_dir(from)? {
        let item = item?;
        let target = to.join(item.file_name());
        if item.file_type()?.is_dir() {
            copy_tree(&item.path(), &target)?;
        } else {
            fs::copy(item.path(), target)?;
        }
    }
    Ok(())
}

pub fn move_to(from: &[PathBuf], to: &Path) -> Report {
    run(from.iter().map(|p| (p.clone(), Job::Move(to, None))), FILEOPERATION_FLAGS(0))
}

/// Recycle Bin only; Windows warns first if an item can't go there.
pub fn recycle(paths: &[PathBuf]) -> Report {
    run(paths.iter().map(|p| (p.clone(), Job::Recycle)), FOF_WANTNUKEWARNING | FOFX_RECYCLEONDELETE)
}

/// Undoes `moves`. The report's `moved` holds what could not be put back.
pub fn put_back(mut moves: Moves) -> Report {
    let mut result = Ok(());
    // Gone for good, such as after emptying the Recycle Bin. Keeping it would block older undos.
    moves.retain(|(was, now)| {
        let gone = fs::symlink_metadata(now).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
        if gone {
            result = Err(format!("{} is no longer there", was.file_name().unwrap_or_default().to_string_lossy()));
        }
        !gone
    });
    // A rename. ops::rename refuses to replace a file that has the old name by now.
    moves.retain(|(was, now)| {
        if was.parent() != now.parent() {
            return true;
        }
        let name = was.file_name().unwrap_or_default().to_string_lossy();
        ops::rename(now, &name).map_err(|e| result = Err(e.to_string())).is_err()
    });
    let away: Moves = moves.iter().filter(|(was, now)| was.parent() != now.parent()).cloned().collect();
    if !away.is_empty() {
        // The old folder may be gone by now. If this fails, the move itself reports why.
        away.iter().filter_map(|m| m.0.parent()).for_each(|p| drop(fs::create_dir_all(p)));
        let jobs = away.iter().filter_map(|(was, now)| Some((now.clone(), Job::Move(was.parent()?, was.file_name()?.to_str()))));
        let report = run(jobs, FILEOPERATION_FLAGS(0));
        for (now, _) in &report.moved {
            moves.retain(|m| m.1 != *now);
            forget_recycled(now);
        }
        if result.is_ok() {
            result = report.result;
        }
    }
    Report { result, moved: moves }
}

/// Does `moves` once more after they were undone.
pub fn again(moves: Moves) -> Report {
    let swap = |m: &(PathBuf, PathBuf)| (m.1.clone(), m.0.clone());
    // The other way round than undo went.
    let Report { result, moved: failed } = put_back(moves.iter().rev().map(swap).collect());
    let done = |m: &(PathBuf, PathBuf)| !failed.contains(&swap(m)) && fs::symlink_metadata(&m.1).is_ok();
    Report { result, moved: moves.into_iter().filter(done).collect() }
}

/// Each "$Rxyz" in the Recycle Bin has an "$Ixyz" that says where it came from.
/// Once the file is back, that note would show as a broken entry.
fn forget_recycled(path: &Path) {
    let in_bin = path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if in_bin && let Some(rest) = name.strip_prefix("$R") {
        let _ = fs::remove_file(path.with_file_name(format!("$I{rest}")));
    }
}

#[derive(Clone, Copy)]
enum Job<'a> {
    Copy(&'a Path),
    /// Into this folder, optionally under another name.
    Move(&'a Path, Option<&'a str>),
    Recycle,
}

fn run<'a>(jobs: impl Iterator<Item = (PathBuf, Job<'a>)>, flags: FILEOPERATION_FLAGS) -> Report {
    struct Com(HRESULT);
    impl Drop for Com {
        fn drop(&mut self) {
            if self.0.is_ok() {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) });
    let moved = Arc::new(Mutex::new(vec![]));
    let result = perform(jobs, flags, &moved);
    let result = match result {
        // Cancelling in the Windows dialog is a choice, not an error.
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() || e.code() == COPYENGINE_E_USER_CANCELLED => Ok(()),
        other => other.map_err(|e| e.message()),
    };
    Report { result, moved: std::mem::take(&mut moved.lock().unwrap()) }
}

fn perform<'a>(jobs: impl Iterator<Item = (PathBuf, Job<'a>)>, flags: FILEOPERATION_FLAGS, moved: &Arc<Mutex<Moves>>) -> Result<()> {
    let item = |p: &Path| -> Result<IShellItem> {
        // A relative path could make the shell act on the wrong thing.
        if !p.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Not a full path").into());
        }
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(p.as_os_str()), None) }
    };
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | flags)?;
        for (from, job) in jobs {
            let source = item(&from)?;
            match job {
                Job::Copy(to) => op.CopyItem(&source, &item(to)?, PCWSTR::null(), None)?,
                Job::Move(to, name) => {
                    let target = to.join(name.map_or(from.file_name().unwrap_or_default(), |n| n.as_ref()));
                    // Merging into a folder that was there already can't be undone by
                    // moving that folder: its own files would go along.
                    let merge = from.is_dir() && target.is_dir();
                    let sink = (!merge).then(|| Sink { from, to: Some(to.to_owned()), moved: moved.clone() }.into());
                    let sink: Option<IFileOperationProgressSink> = sink;
                    let name = name.map(HSTRING::from);
                    let name = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
                    op.MoveItem(&source, &item(to)?, name, sink.as_ref())?;
                }
                Job::Recycle => {
                    let sink: IFileOperationProgressSink = Sink { from, to: None, moved: moved.clone() }.into();
                    op.DeleteItem(&source, &sink)?;
                }
            }
        }
        op.PerformOperations()
    }
}

/// Hears how one item went.
#[implement(IFileOperationProgressSink)]
struct Sink {
    from: PathBuf,
    /// The folder it goes to, or None for the Recycle Bin.
    to: Option<PathBuf>,
    moved: Arc<Mutex<Moves>>,
}

impl Sink {
    fn done(&self, result: HRESULT, new: Ref<IShellItem>) {
        // A skipped item counts as success too, but has no new place.
        let Some(new) = new.as_ref().filter(|_| result.is_ok()) else { return };
        let path = unsafe {
            let Ok(raw) = new.GetDisplayName(SIGDN_FILESYSPATH) else { return };
            let path = raw.to_string();
            CoTaskMemFree(Some(raw.0 as _));
            let Ok(path) = path else { return };
            PathBuf::from(path)
        };
        let path = ops::real_name(path);
        // Files inside a folder can be reported as well; only the item itself counts.
        let itself = match &self.to {
            Some(to) => path.parent() == Some(to),
            None => path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("$R")),
        };
        if itself {
            self.moved.lock().unwrap().push((self.from.clone(), path));
        }
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, hr: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.done(hr, new);
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, hr: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.done(hr, new);
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> { Ok(()) }
    fn ResetTimer(&self) -> Result<()> { Ok(()) }
    fn PauseTimer(&self) -> Result<()> { Ok(()) }
    fn ResumeTimer(&self) -> Result<()> { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("fm-op-{}-{name}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            // Results come back with real names, so a short temp path wouldn't match.
            let real = fs::canonicalize(&p).unwrap();
            Tmp(real.to_string_lossy().trim_start_matches(r"\\?\").into())
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn ok(r: Report) -> Moves {
        r.result.unwrap();
        r.moved
    }

    #[test]
    fn copies_and_moves() {
        let t = Tmp::new("copy");
        let (src, dst) = (t.0.join("src"), t.0.join("dst"));
        fs::create_dir_all(src.join("deep")).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(src.join("deep/x.txt"), "x").unwrap();
        assert!(ok(copy(&[src.clone()], &dst)).is_empty());
        assert_eq!(fs::read_to_string(dst.join("src/deep/x.txt")).unwrap(), "x");
        assert!(src.exists());
        let y = t.0.join("y.txt");
        fs::write(&y, "y").unwrap();
        ok(move_to(&[y.clone()], &dst));
        assert!(!y.exists() && dst.join("y.txt").exists());
        // Same-folder copy keeps the original and adds a second file.
        ok(copy(&[dst.join("y.txt")], &dst));
        assert_eq!(ops::list(&dst).unwrap().len(), 3);
        assert!(recycle(&["relative.txt".into()]).result.is_err());
        assert!(move_to(&[t.0.join("missing")], &dst).result.is_err());
    }

    #[test]
    fn undoes_moves_and_renames() {
        let t = Tmp::new("undo");
        let (dst, folder, file) = (t.0.join("dst"), t.0.join("folder"), t.0.join("ünï 文.txt"));
        fs::create_dir_all(folder.join("in")).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(folder.join("in/x.txt"), "x").unwrap();
        fs::write(&file, "file").unwrap();
        let mut moved = ok(move_to(&[folder.clone(), file.clone()], &dst));
        moved.sort();
        assert_eq!(moved, [(folder.clone(), dst.join("folder")), (file.clone(), dst.join("ünï 文.txt"))]);
        assert!(!folder.exists() && !file.exists());
        assert!(ok(put_back(moved.clone())).is_empty());
        assert_eq!(ok(again(moved.clone())), moved);
        assert!(!file.exists() && dst.join("folder/in/x.txt").exists());
        assert!(ok(put_back(moved)).is_empty());
        assert_eq!(fs::read_to_string(folder.join("in/x.txt")).unwrap(), "x");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);

        let new = ops::rename(&file, "new.txt").unwrap();
        fs::write(&file, "other").unwrap();
        let blocked = put_back(vec![(file.clone(), new.clone())]);
        assert!(blocked.result.is_err() && blocked.moved.len() == 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "other");
        fs::remove_file(&file).unwrap();
        assert!(ok(put_back(blocked.moved)).is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), "file");

        // One item is gone, and so is the folder the other one came from.
        let old = t.0.join("old");
        let lost = (old.join("lost.txt"), dst.join("lost.txt"));
        fs::rename(&file, dst.join("kept.txt")).unwrap();
        let r = put_back(vec![lost, (old.join("kept.txt"), dst.join("kept.txt"))]);
        assert_eq!(r.result.unwrap_err(), "lost.txt is no longer there");
        assert!(r.moved.is_empty() && old.join("kept.txt").exists());
    }

    /// Goes through the real Recycle Bin and leaves nothing there. On demand, as
    /// Windows may be set to ask before each delete.
    #[test]
    #[ignore]
    fn undoes_deletes() {
        let t = Tmp::new("bin");
        let (folder, file) = (t.0.join("folder"), t.0.join("a.txt"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("x.txt"), "x").unwrap();
        fs::write(&file, "a").unwrap();
        let moved = ok(recycle(&[folder.clone(), file.clone()]));
        println!("{moved:?}");
        assert!(moved.len() == 2 && !folder.exists() && !file.exists());
        let bin: Vec<PathBuf> = moved.iter().map(|m| m.1.clone()).collect();
        let note = |p: &PathBuf| p.with_file_name(p.file_name().unwrap().to_str().unwrap().replacen("$R", "$I", 1));
        assert!(bin.iter().all(|p| p.exists() && note(p).exists()));
        assert!(ok(put_back(moved)).is_empty());
        assert_eq!(fs::read_to_string(folder.join("x.txt")).unwrap(), "x");
        assert_eq!(fs::read_to_string(&file).unwrap(), "a");
        assert!(bin.iter().all(|p| !p.exists() && !note(p).exists()));
        let (deep, top) = deep(&t);
        for p in [&deep.join("a.txt"), &top] {
            let moved = ok(recycle(&[p.clone()]));
            assert!(moved.len() == 1 && !p.exists());
            assert!(ok(put_back(moved)).is_empty());
            assert!(deep.join("a.txt").exists());
        }
    }

    /// A folder over 300 letters deep with a.txt in it, and its topmost part.
    fn deep(t: &Tmp) -> (PathBuf, PathBuf) {
        let part = |i| format!("{i}{}", "x".repeat(60));
        let deep = (0..5).fold(t.0.clone(), |p, i| p.join(part(i)));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("a.txt"), "a").unwrap();
        (deep, t.0.join(part(0)))
    }

    #[test]
    fn handles_long_paths() {
        let t = Tmp::new("long");
        let (deep, top) = deep(&t);
        let (b, near) = (t.0.join("b.txt"), t.0.join("near"));
        fs::create_dir(&near).unwrap();
        fs::write(&b, "b").unwrap();
        let file = ops::rename(&deep.join("a.txt"), "c.txt").unwrap();
        assert!(file.exists());
        crate::drag::tests::can_drag(&[file.clone(), b.clone()]);
        for (from, to) in [(&b, deep.join("b.txt")), (&file, near.join("c.txt"))] {
            let moved = ok(move_to(&[from.clone()], to.parent().unwrap()));
            assert_eq!(moved, [(from.clone(), to.clone())]);
            assert!(to.exists() && !from.exists());
            assert!(ok(put_back(moved)).is_empty());
            assert!(from.exists() && !to.exists());
        }
        let folder = ops::new_folder(&deep).unwrap();
        ok(copy(&[b.clone()], &folder));
        assert_eq!(ops::list(&folder).unwrap().len(), 1);

        // Whole folders: a deep one copied, together with a plain file, and one moved into the deep.
        ok(copy(&[top.clone(), t.0.join("b.txt")], &near));
        let copied = near.join(folder.strip_prefix(&t.0).unwrap()).join("b.txt");
        assert_eq!(fs::read_to_string(copied).unwrap(), "b");
        assert!(near.join("b.txt").exists());
        let small = t.0.join("small");
        fs::create_dir(&small).unwrap();
        fs::write(small.join("s.txt"), "s").unwrap();
        let moved = ok(move_to(&[small.clone()], &deep));
        assert!(deep.join("small/s.txt").exists() && !small.exists());
        assert!(ok(put_back(moved)).is_empty());
        assert!(small.join("s.txt").exists());
    }
}
