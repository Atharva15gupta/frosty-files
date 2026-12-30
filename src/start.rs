//! How the app gets started: only one window, and as what Windows opens folders with.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::Duration;
use std::{fs, io};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowExW, GetMessageW, HWND_MESSAGE, IsIconic, IsWindow, MB_ICONWARNING, MB_SETFOREGROUND, MessageBoxW,
    RegisterClassW, SMTO_ABORTIFHUNG, SW_RESTORE, SendMessageTimeoutW, SetForegroundWindow, ShowWindowAsync,
    WM_COPYDATA, WNDCLASSW,
};

use crate::{ops, pin, standin};

/// Waits until another copy has ended, as only one can have the window.
pub fn wait_for(process: u32) {
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, process);
        if !handle.is_null() {
            WaitForSingleObject(handle, 20_000);
            CloseHandle(handle);
        }
    }
}

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// The folder to open. Windows passes a drive as `"D:\"`, where the last quote counts as
/// part of the name, swallows the backslash, and lets in any space that follows.
pub fn folder(arg: &OsStr) -> Option<PathBuf> {
    let text = arg.to_string_lossy();
    match text.trim_end().strip_suffix('"') {
        Some(cut) => std::path::absolute(format!("{cut}\\")).ok(),
        None => std::path::absolute(arg).ok(),
    }
}

/// Copies that use other settings, as for tests, are apps of their own.
pub fn name(part: &str) -> Vec<u16> {
    let other = std::env::var("FILES_SETTINGS").unwrap_or_default().replace('\\', "/");
    let end: String = other.chars().rev().take(200).collect();
    wide(format!("Frosty Files {part} {end}"))
}

/// Whether this is the first copy running. It holds that place until it ends.
fn first(name: &[u16]) -> bool {
    unsafe {
        let mutex = CreateMutexW(null(), 0, name.as_ptr());
        let first = !mutex.is_null() && GetLastError() != ERROR_ALREADY_EXISTS;
        if !first && !mutex.is_null() {
            CloseHandle(mutex);
        }
        first
    }
}

/// Has the window that is already open show `folder`. False if this copy has to open one.
pub fn hand_over(folder: Option<&Path>) -> bool {
    let name = name("inbox");
    // The other copy may still be starting, or be on its way out.
    for _ in 0..40 {
        if first(&name) {
            return false;
        }
        let inbox = unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), name.as_ptr(), null()) };
        if !inbox.is_null() {
            return send(inbox, folder);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn send(inbox: HWND, folder: Option<&Path>) -> bool {
    let text: Vec<u16> = folder.map_or(vec![], |f| f.as_os_str().encode_wide().collect());
    let data = COPYDATASTRUCT { dwData: 0, cbData: size_of_val(&text[..]) as u32, lpData: text.as_ptr() as _ };
    let mut window = 0;
    unsafe {
        // Fails when the other copy runs as administrator, which is when a second window is right.
        if SendMessageTimeoutW(inbox, WM_COPYDATA, 0, &raw const data as LPARAM, SMTO_ABORTIFHUNG, 3000, &mut window) == 0 || window == 0 {
            return false;
        }
        // From here, as Windows lets only the app the user just started bring a window to the front.
        if IsIconic(window as HWND) != 0 {
            ShowWindowAsync(window as HWND, SW_RESTORE);
        }
        // The stand-in starts us too, and then Explorer is in front. An input counts as the user
        // being here, even one that moves the mouse by nothing.
        let nothing = INPUT { r#type: INPUT_MOUSE, ..std::mem::zeroed() };
        SendInput(1, &nothing, size_of::<INPUT>() as i32);
        SetForegroundWindow(window as HWND);
    }
    true
}

type Show = Box<dyn Fn(Option<PathBuf>) + Send + Sync>;
static INBOX: OnceLock<(isize, Show)> = OnceLock::new();

unsafe extern "system" fn receive(inbox: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg != WM_COPYDATA {
            return DefWindowProcW(inbox, msg, w, l);
        }
        let Some((window, show)) = INBOX.get().filter(|i| IsWindow(i.0 as HWND) != 0) else { return 0 };
        let data = &*(l as *const COPYDATASTRUCT);
        let text = match data.cbData as usize / 2 {
            0 => &[],
            len => std::slice::from_raw_parts(data.lpData as *const u16, len),
        };
        show((!text.is_empty()).then(|| OsString::from_wide(text).into()));
        *window
    }
}

/// Calls `show` with the folder whenever the app is started again.
pub fn listen(window: isize, show: impl Fn(Option<PathBuf>) + Send + Sync + 'static) {
    if INBOX.set((window, Box::new(show))).is_err() {
        return;
    }
    // On a thread of its own, so it answers while the window is busy.
    std::thread::spawn(|| unsafe {
        let name = name("inbox");
        let class = WNDCLASSW { lpfnWndProc: Some(receive), lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&class);
        CreateWindowExW(0, name.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), null_mut(), null());
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    });
}

/// Where Windows keeps, for this user only, what opens what.
fn classes() -> &'static str {
    // A copy for trying things out must not change what opens the user's folders.
    if std::env::var_os("FILES_SETTINGS").is_some() { r"Software\Frosty Files test" } else { r"Software\Classes" }
}
const VERB: &str = "FrostyFiles";
/// Holds what was set before us.
const BEFORE: &str = "Before Frosty Files";

fn get(key: &str, value: &str) -> Option<String> {
    let mut text = [0u16; 2048];
    let mut size = size_of_val(&text) as u32;
    let failed = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(value).as_ptr(), RRF_RT_REG_SZ, null_mut(), text.as_mut_ptr().cast(), &mut size)
    };
    (failed == 0).then(|| String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]))
}

fn set(key: &str, value: &str, text: &str) -> io::Result<()> {
    let text = wide(text);
    done(unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(value).as_ptr(), REG_SZ, text.as_ptr().cast(), size_of_val(&text[..]) as u32)
    })
}

fn unset(key: &str, value: &str) -> io::Result<()> {
    done(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(value).as_ptr()) })
}

fn remove(key: &str) -> io::Result<()> {
    done(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(key).as_ptr()) })
}

/// Something to remove that isn't there is fine.
fn done(code: u32) -> io::Result<()> {
    if code == 0 || code == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
}

fn turn_on(classes: &str, exe: &Path) -> io::Result<()> {
    let exe = exe.display();
    for kind in ["Directory", "Drive"] {
        let shell = format!(r"{classes}\{kind}\shell");
        let ours = format!(r"{shell}\{VERB}");
        if let Some(before) = get(&shell, "").filter(|b| b != VERB) {
            set(&ours, BEFORE, &before)?;
        }
        set(&ours, "", "Open in FROSTY FILES")?;
        set(&format!(r"{ours}\command"), "", &format!("\"{exe}\" \"%1\""))?;
        // Last, so that failing halfway changes nothing.
        set(&shell, "", VERB)?;
    }
    Ok(())
}

fn turn_off(classes: &str) -> io::Result<()> {
    for kind in ["Directory", "Drive"] {
        let shell = format!(r"{classes}\{kind}\shell");
        let ours = format!(r"{shell}\{VERB}");
        // Another app may have become the default since.
        if get(&shell, "").as_deref() == Some(VERB) {
            match get(&ours, BEFORE) {
                Some(before) => set(&shell, "", &before)?,
                None => unset(&shell, "")?,
            }
        }
        remove(&ours)?;
    }
    Ok(())
}

/// The copy Windows starts. Not the one just built, as that one comes and goes.
pub fn installed() -> Option<PathBuf> {
    match std::env::var_os("FILES_SETTINGS") {
        Some(file) => Some(Path::new(&file).with_file_name("installed").join("Frosty Files.exe")),
        None => Some(ops::known_folder(&FOLDERID_LocalAppData)?.join("Frosty Files").join("Frosty Files.exe")),
    }
}

/// Whether Windows opens folders in this app.
pub fn is_default() -> bool {
    get(&format!(r"{}\Directory\shell", classes()), "").as_deref() == Some(VERB)
}

/// Starts the copy that takes over Explorer's own windows, now and whenever the user signs in.
pub fn stand_in() -> io::Result<()> {
    let exe = installed().ok_or(io::ErrorKind::NotFound)?;
    set(&run_key(), "Frosty Files", &format!("\"{}\" --stand-in", exe.display()))?;
    Command::new(exe).arg("--stand-in").spawn()?;
    pin::take();
    Ok(())
}

/// What Windows starts when the user signs in.
fn run_key() -> String {
    if std::env::var_os("FILES_SETTINGS").is_some() { format!(r"{}\Run", classes()) } else { r"Software\Microsoft\Windows\CurrentVersion\Run".into() }
}

/// For when the app itself is broken: double-click it, and folders open in Explorer again.
const RESCUE: &str = r#"Windows Registry Editor Version 5.00

[HKEY_CURRENT_USER\Software\Classes\Directory\shell]
@=-

[-HKEY_CURRENT_USER\Software\Classes\Directory\shell\FrostyFiles]

[HKEY_CURRENT_USER\Software\Classes\Drive\shell]
@=-

[-HKEY_CURRENT_USER\Software\Classes\Drive\shell\FrostyFiles]

[HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run]
"Frosty Files"=-
"#;

pub fn set_default(on: bool) -> io::Result<()> {
    if on {
        let to = installed().ok_or(io::ErrorKind::NotFound)?;
        install(&to)?;
        fs::write(to.with_file_name("Back to Explorer.reg"), RESCUE.replace('\n', "\r\n"))?;
        turn_on(classes(), &to)?;
        stand_in()?;
    } else {
        turn_off(classes())?;
        unset(&run_key(), "Frosty Files")?;
        standin::stop();
        pin::give_back();
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };
    Ok(())
}

fn install(to: &Path) -> io::Result<()> {
    let from = std::env::current_exe()?;
    if from == to {
        return Ok(());
    }
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    place(&from, to)
}

/// The names a replaced program can get.
fn olds(exe: &Path) -> impl Iterator<Item = PathBuf> {
    (0..5).map(move |n| exe.with_extension(if n == 0 { "old".to_owned() } else { format!("old{n}") }))
}

/// Puts a program in place of another, also while that one runs.
pub fn place(from: &Path, to: &Path) -> io::Result<()> {
    let new = to.with_extension("new");
    fs::copy(from, &new)?;
    // The user already chose to run this program, so Windows need not ask at every folder.
    let _ = fs::remove_file(format!("{}:Zone.Identifier", new.display()));
    // A running program can't be replaced, but it can be renamed.
    // The one before that may be running too, so there can be a few.
    let old = olds(to).find(|o| fs::remove_file(o).is_ok() || !o.exists()).ok_or(io::ErrorKind::ResourceBusy)?;
    let _ = fs::rename(to, &old);
    if let Err(e) = fs::rename(&new, to) {
        let _ = fs::rename(&old, to);
        return Err(e);
    }
    let _ = fs::remove_file(&old);
    Ok(())
}

/// Has a second, tiny copy keep an eye on this one, as a crashed app can't help itself.
pub fn be_watched(folder: Option<&Path>) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("--watch").arg(std::process::id().to_string()).args(folder).spawn();
    }
}

/// Whether a program that ended this way crashed. 101 is Rust's own; Windows' are errors of the
/// highest kind. Closing, ending it in Task Manager and shutting down give others.
fn crashed(code: u32) -> bool {
    code == 101 || code >= 0xC000_0000
}

/// Waits for the app to end. After a crash, folders open in Explorer again.
pub fn watch(process: u32, folder: Option<&OsStr>) {
    let code = unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if handle.is_null() {
            // Gone before we could look, so it didn't even open its window.
            101
        } else {
            let mut code = 0;
            WaitForSingleObject(handle, INFINITE);
            GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            code
        }
    };
    if !crashed(code) {
        return;
    }
    let was = is_default();
    if was {
        let _ = set_default(false);
    }
    let _ = Command::new("explorer.exe").args(folder).spawn();
    let text = if was { "FROSTY FILES stopped working, so folders open in File Explorer again.\n\nTo use FROSTY FILES for them again, start it, click the gear and choose \"Open folders from Windows here\"." } else { "FROSTY FILES stopped working. You can start it again." };
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide("FROSTY FILES").as_ptr(), MB_ICONWARNING | MB_SETFOREGROUND) };
}

/// The version Windows shows for a program, as one number. None if it isn't there or has none.
fn version(exe: &Path) -> Option<u64> {
    let (exe, mut info, mut len) = (wide(exe), null_mut(), 0);
    unsafe {
        let mut data = vec![0u8; GetFileVersionInfoSizeW(exe.as_ptr(), null_mut()) as usize];
        if data.is_empty()
            || GetFileVersionInfoW(exe.as_ptr(), 0, data.len() as u32, data.as_mut_ptr().cast()) == 0
            || VerQueryValueW(data.as_ptr().cast(), wide("\\").as_ptr(), &mut info, &mut len) == 0
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let info = info.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        Some((info.dwFileVersionMS as u64) << 32 | info.dwFileVersionLS as u64)
    }
}

/// Brings the copy Windows starts up to date when a newer build is run.
pub fn update() {
    // What an update had to leave, as it was still running.
    if let Ok(exe) = std::env::current_exe() {
        olds(&exe).for_each(|o| drop(fs::remove_file(o)));
    }
    // By version first: an old download that was just unpacked has a new date.
    let age = |p: &Path| (version(p), fs::metadata(p).and_then(|m| m.modified()).ok());
    if std::env::var_os("FILES_SETTINGS").is_none()
        && is_default()
        && let (Some(to), Ok(from)) = (installed(), std::env::current_exe())
        && age(&from) > age(&to)
    {
        let _ = install(&to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_folder_windows_passes() {
        let is = |arg: &str, path: &str| assert_eq!(folder(OsStr::new(arg)), Some(path.into()), "{arg}");
        is(r"D:\a b", r"D:\a b");
        // How `"D:\"` arrives.
        is("D:\"", "D:\\");
        is("D:\" ", "D:\\");
        is("D:\\", "D:\\");
    }

    #[test]
    fn reads_versions() {
        let [a, b, c, _] = env!("CARGO_PKG_VERSION").split('.').chain(["0"]).map(|n| n.parse::<u64>().unwrap()).collect::<Vec<_>>()[..] else { panic!() };
        assert_eq!(version(&std::env::current_exe().unwrap()), Some(a << 48 | b << 32 | c << 16));
        assert_eq!(version(Path::new("Cargo.toml")), None);
        assert_eq!(version(Path::new("not there")), None);
    }

    #[test]
    fn tells_a_crash_from_a_normal_end() {
        // Rust's panic, wrong memory, stack overflow, abort, a hang that Windows ended.
        for code in [101, 0xC000_0005, 0xC000_00FD, 0xC000_0409, 0xCFFF_FFFF] {
            assert!(crashed(code), "{code:x}");
        }
        // Closed, Task Manager, shutting down.
        for code in [0, 1, 0x4001_0004] {
            assert!(!crashed(code), "{code:x}");
        }
    }

    /// In a corner of the registry that Windows doesn't look at.
    #[test]
    fn becomes_the_default_and_leaves_no_trace() {
        let base = format!(r"Software\Frosty Files test {}", std::process::id());
        let (dir, drive) = (format!(r"{base}\Directory\shell"), format!(r"{base}\Drive\shell"));
        // Another app was the default for folders and has an entry of its own there.
        set(&dir, "", "Other").unwrap();
        set(&format!(r"{dir}\Other\command"), "", "other.exe").unwrap();
        for _ in 0..2 {
            // Twice, as a second time must not take ourselves for what was there before.
            turn_on(&base, Path::new(r"C:\x y\Frosty Files.exe")).unwrap();
        }
        assert_eq!(get(&dir, "").as_deref(), Some(VERB));
        assert_eq!(get(&format!(r"{drive}\{VERB}\command"), "").as_deref(), Some("\"C:\\x y\\Frosty Files.exe\" \"%1\""));

        turn_off(&base).unwrap();
        assert_eq!(get(&dir, "").as_deref(), Some("Other"));
        assert_eq!(get(&format!(r"{dir}\Other\command"), "").as_deref(), Some("other.exe"));
        assert_eq!(get(&drive, ""), None);
        assert_eq!(get(&format!(r"{dir}\{VERB}"), ""), None);
        turn_off(&base).unwrap();

        // A default chosen after ours is left alone.
        turn_on(&base, Path::new("Frosty Files.exe")).unwrap();
        set(&dir, "", "Third").unwrap();
        turn_off(&base).unwrap();
        assert_eq!(get(&dir, "").as_deref(), Some("Third"));
        remove(&base).unwrap();
    }
}
