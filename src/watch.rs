//! Live reports of what changes on a drive.
//!
//! Always watches from the top of the drive: an open handle on a folder further
//! down would stop everyone from renaming the folders above it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICECUSTOMEVENT, CM_NOTIFY_ACTION_DEVICEQUERYREMOVE,
    CM_NOTIFY_ACTION_DEVICEQUERYREMOVEFAILED, CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE, CM_NOTIFY_EVENT_DATA,
    CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE, CM_Register_Notification, CM_Unregister_Notification,
    CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::CancelIoEx;
use windows_sys::Win32::UI::WindowsAndMessaging::{GUID_IO_VOLUME_LOCK, GUID_IO_VOLUME_LOCK_FAILED, GUID_IO_VOLUME_UNLOCK};
use windows_sys::core::GUID;

pub const NAMES: u32 = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
const NAMES_AND_WRITES: u32 = NAMES | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;

pub enum Change {
    /// What happened (a FILE_ACTION value) and to which path.
    Events(Vec<(u32, PathBuf)>),
    /// Too much happened at once and Windows dropped the details.
    Missed,
    /// The drive is gone or can't report changes.
    Ended,
    /// Someone wants to eject the drive: close everything on it before returning.
    Leaving,
    /// The drive was ejected, or stayed after all. This watch is over either way.
    Settled,
}

/// Stops watching, and lets go of the drive, when dropped.
pub struct Watch {
    /// Only the watching thread keeps the drive open.
    dir: Weak<File>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    notice: Option<Notice>,
}

impl Watch {
    /// Windows starts recording at the first read, so this returns only when that
    /// is about to happen. `on` runs on the watching thread and returns false to end.
    /// Network drives refuse a buffer over 64 KB.
    pub fn start(root: &Path, kb: usize, what: u32, on: impl Fn(Change) -> bool + Send + 'static) -> io::Result<Watch> {
        let dir = fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(root)?;
        let (dir, stop) = (Arc::new(dir), Arc::new(AtomicBool::new(false)));
        let weak = Arc::downgrade(&dir);
        let leaving = Arc::new(AtomicBool::new(false));
        let (news, outcome) = mpsc::channel();
        // Before the first read, as that keeps the handle busy.
        let notice = Notice::ask(&dir, Asked { dir: weak.clone(), leaving: leaving.clone(), news });
        let (ready, started) = mpsc::channel();
        let thread = std::thread::spawn({
            let (stop, root) = (stop.clone(), root.to_owned());
            move || {
                // u32 because Windows needs the buffer aligned.
                let mut buffer = vec![0u32; kb * 256];
                let _ = ready.send(());
                while !stop.load(Ordering::Relaxed) {
                    let change = read(&dir, &root, &mut buffer, what);
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if leaving.load(Ordering::Relaxed) {
                        on(Change::Leaving);
                        drop(dir);
                        if settled(&outcome) {
                            // Set first, so that whoever hears this can start a new watch.
                            stop.store(true, Ordering::Relaxed);
                            on(Change::Settled);
                        }
                        return;
                    }
                    let ended = matches!(change, Change::Ended);
                    if !on(change) || ended {
                        return;
                    }
                }
            }
        });
        let _ = started.recv();
        Ok(Watch { dir: weak, stop, thread, notice })
    }

    pub fn alive(&self) -> bool {
        !self.stop.load(Ordering::Relaxed) && !self.thread.is_finished()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.notice = None;
        // If the thread is busy it sees `stop` by itself, so don't hold up the caller for it.
        hang_up(&self.dir, Duration::from_millis(20));
    }
}

/// Makes the watching thread stop waiting and close the drive.
fn hang_up(dir: &Weak<File>, limit: Duration) {
    let start = Instant::now();
    // Repeated, as the thread may be just about to wait again.
    while let Some(file) = dir.upgrade() {
        unsafe { CancelIoEx(file.as_raw_handle() as _, std::ptr::null()) };
        drop(file);
        if start.elapsed() > limit {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until it is clear whether the drive went. False if nobody cares any more.
fn settled(outcome: &Receiver<bool>) -> bool {
    let mut known = false;
    loop {
        // Explorer tries a few times in a row; opening the drive in between would spoil that.
        match outcome.recv_timeout(Duration::from_secs(if known { 2 } else { 15 })) {
            Ok(now) => known = now,
            Err(RecvTimeoutError::Timeout) => return true,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

struct Asked {
    dir: Weak<File>,
    leaving: Arc<AtomicBool>,
    /// True once an attempt to eject has ended, false when one starts.
    news: Sender<bool>,
}

/// Has Windows ask before it ejects the drive a file is on. Any open handle blocks that.
struct Notice {
    handle: HCMNOTIFICATION,
    /// Windows holds a pointer to this until `handle` is unregistered.
    _asked: Box<Asked>,
}

// The handle is only ever used once, to unregister.
unsafe impl Send for Notice {}
unsafe impl Sync for Notice {}

impl Notice {
    /// None where Windows doesn't offer this, such as on network drives.
    fn ask(file: &File, asked: Asked) -> Option<Notice> {
        let asked = Box::new(asked);
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE,
            ..Default::default()
        };
        filter.u.DeviceHandle.hTarget = file.as_raw_handle() as _;
        let mut handle = Default::default();
        let result = unsafe { CM_Register_Notification(&filter, &raw const *asked as _, Some(notified), &mut handle) };
        (result == CR_SUCCESS).then_some(Notice { handle, _asked: asked })
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        // Waits for `notified` if it is running.
        unsafe { CM_Unregister_Notification(self.handle) };
    }
}

/// The drive must be closed by the time this returns.
unsafe extern "system" fn notified(
    _: HCMNOTIFICATION,
    asked: *const std::ffi::c_void,
    action: CM_NOTIFY_ACTION,
    data: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    let asked = unsafe { &*(asked as *const Asked) };
    // Some ways to eject lock the drive first, which an open handle blocks as well.
    let is = |id: GUID| {
        if action != CM_NOTIFY_ACTION_DEVICECUSTOMEVENT {
            return false;
        }
        let e = unsafe { (*data).u.DeviceHandle.EventGuid };
        (e.data1, e.data2, e.data3, e.data4) == (id.data1, id.data2, id.data3, id.data4)
    };
    if action == CM_NOTIFY_ACTION_DEVICEQUERYREMOVE || is(GUID_IO_VOLUME_LOCK) {
        asked.leaving.store(true, Ordering::Relaxed);
        let _ = asked.news.send(false);
        hang_up(&asked.dir, Duration::from_secs(2));
    } else if action == CM_NOTIFY_ACTION_DEVICEQUERYREMOVEFAILED
        || action == CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE
        || is(GUID_IO_VOLUME_LOCK_FAILED)
        || is(GUID_IO_VOLUME_UNLOCK)
    {
        let _ = asked.news.send(true);
    }
    ERROR_SUCCESS
}

fn read(dir: &File, root: &Path, buffer: &mut [u32], what: u32) -> Change {
    let mut size = 0;
    let ok = unsafe {
        ReadDirectoryChangesW(
            dir.as_raw_handle() as _,
            buffer.as_mut_ptr() as _,
            size_of_val(buffer) as u32,
            1,
            what,
            &mut size,
            std::ptr::null_mut(),
            None,
        )
    };
    if ok == 0 {
        return Change::Ended;
    }
    if size == 0 {
        return Change::Missed;
    }
    // Each record: offset to the next one, action, name length in bytes, name.
    let mut events = vec![];
    let mut at = 0;
    loop {
        let record = &buffer[at / 4..];
        let len = record[2] as usize / 2;
        let name: Vec<u16> = record[3..].iter().flat_map(|w| [*w as u16, (*w >> 16) as u16]).take(len).collect();
        events.push((record[1], root.join(OsString::from_wide(&name))));
        if record[0] == 0 {
            return Change::Events(events);
        }
        at += record[0] as usize;
    }
}

/// The folders on screen, and one watch for each drive they are on.
#[derive(Clone, Default)]
pub struct Folders(Arc<Mutex<Open>>);

#[derive(Default)]
struct Open {
    /// Per tab: the load that asked, and the folder's real path in lower case.
    shown: HashMap<u64, (u64, PathBuf)>,
    drives: HashMap<PathBuf, Watch>,
}

impl Open {
    /// Returns the watches no tab needs any more. Drop them after unlocking:
    /// their threads may be waiting for the lock.
    fn unused(&mut self) -> Vec<Watch> {
        let shown = &self.shown;
        self.drives.extract_if(|root, _| !shown.values().any(|(_, dir)| dir.starts_with(root))).map(|x| x.1).collect()
    }
}

fn lower(path: &Path) -> PathBuf {
    path.to_string_lossy().to_lowercase().into()
}

impl Folders {
    /// Calls `changed` with the tab's id when something in `dir` changes. Call before
    /// listing the folder, so no change falls in between, and not on the UI thread.
    pub fn follow(&self, tab: u64, load: u64, dir: &Path, changed: impl Fn(u64) + Send + 'static) {
        // Events carry real paths, so links and short names must be resolved first.
        let Ok(dir) = fs::canonicalize(dir) else { return self.leave(tab) };
        let dir = lower(&dir);
        let root = dir.ancestors().last().unwrap_or(&dir).to_owned();
        let mut open = self.0.lock().unwrap();
        if open.shown.get(&tab).is_some_and(|x| x.0 > load) {
            return;
        }
        open.shown.insert(tab, (load, dir));
        if !open.drives.get(&root).is_some_and(Watch::alive) {
            let (all, on_drive) = (Arc::downgrade(&self.0), root.clone());
            let watch = Watch::start(&root, 64, NAMES_AND_WRITES, move |change| {
                let Some(all) = all.upgrade() else { return false };
                let events = match change {
                    Change::Events(events) => Some(events),
                    Change::Missed | Change::Settled => None,
                    Change::Leaving => return true,
                    // Asking again would fail again, so this must not cause a reload.
                    Change::Ended => return false,
                };
                let events = events.map(|e| e.into_iter().map(|(action, path)| (action, lower(&path))).collect::<Vec<_>>());
                let hit = |dir: &Path| match &events {
                    None => dir.starts_with(&on_drive),
                    Some(events) => events.iter().any(|(action, path)| {
                        let gone = *action == FILE_ACTION_REMOVED || *action == FILE_ACTION_RENAMED_OLD_NAME;
                        path.parent() == Some(dir) || gone && dir.starts_with(path)
                    }),
                };
                let tabs: Vec<u64> = all.lock().unwrap().shown.iter().filter(|(_, x)| hit(&x.1)).map(|x| *x.0).collect();
                tabs.into_iter().for_each(&changed);
                true
            });
            if let Ok(watch) = watch {
                open.drives.insert(root, watch);
            }
        }
        let unused = open.unused();
        drop(open);
        drop(unused);
    }

    pub fn leave(&self, tab: u64) {
        let mut open = self.0.lock().unwrap();
        open.shown.remove(&tab);
        let unused = open.unused();
        drop(open);
        drop(unused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lets_go_of_an_idle_drive_at_once() {
        let dir = std::env::temp_dir().join(format!("fm-idle-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let watch = Watch::start(&dir, 64, NAMES, |_| true).unwrap();
        let file = watch.dir.clone();
        std::thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        drop(watch);
        assert!(file.upgrade().is_none(), "still open");
        assert!(start.elapsed() < Duration::from_millis(500));
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn closes_the_drive_when_windows_asks() {
        let (tx, rx) = mpsc::channel();
        let on = move |c| tx.send(match c { Change::Leaving => 1, Change::Settled => 2, _ => 0 }).is_ok();
        let watch = Watch::start(&std::env::temp_dir(), 64, NAMES_AND_WRITES, on).unwrap();
        let notice = watch.notice.as_ref().expect("Windows must accept the request");
        let tell = |action| unsafe { notified(notice.handle, &raw const *notice._asked as _, action, std::ptr::null(), 0) };
        tell(CM_NOTIFY_ACTION_DEVICEQUERYREMOVE);
        assert!(watch.dir.upgrade().is_none(), "still open");
        assert!(watch.alive(), "a new watch now would block the eject");
        tell(CM_NOTIFY_ACTION_DEVICEQUERYREMOVEFAILED);
        let seen: Vec<i32> = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok()).filter(|x| *x > 0).collect();
        assert_eq!(seen, [1, 2]);
        assert!(!watch.alive());
    }

    /// Run by hand with FM_EJECT set to a drive to eject: first an eject that something
    /// else blocks, then one that must work.
    #[test]
    #[ignore]
    fn ejects() {
        let root = PathBuf::from(std::env::var("FM_EJECT").unwrap());
        let folders = Folders::default();
        for round in 1..=2 {
            let (tx, rx) = mpsc::channel();
            let (folder, search) = (tx.clone(), tx);
            folders.follow(1, round, &root.join("folder"), move |_| folder.send("folder").unwrap_or_default());
            let index = crate::search::Index::build(&root, move |c| if c.is_none() { search.send("search").unwrap_or_default() });
            assert!(index.current() && index.len() > 0, "not watched in round {round}");
            assert!(folders.0.lock().unwrap().drives.values().all(Watch::alive));
            println!("READY {round}");
            let mut seen = [(); 2].map(|_| rx.recv_timeout(Duration::from_secs(25)).unwrap());
            seen.sort();
            assert_eq!(seen, ["folder", "search"]);
            assert_eq!(root.exists(), round == 1);
        }
    }
}
