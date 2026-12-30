//! Takes over Explorer's windows. The taskbar, Win+E and "show in folder" start Explorer whatever
//! the default is, so a small copy of the app waits for such a window, opens the same folder here
//! and closes it. Runs from when the user signs in, for as long as folders open in this app.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    IFolderView, IPersistFolder2, IShellBrowser, IShellItemArray, IShellWindows, IWebBrowser2, SHGetNameFromIDList, SIGDN,
    SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH, SVGIO_SELECTION, ShellWindows,
};
use windows::core::{GUID, Interface, PWSTR};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_SHOW, FindWindowExW, GWL_EXSTYLE, GetClassNameW, GetMessageW,
    GetWindowLongPtrW, HWND_MESSAGE, IsWindow, IsWindowVisible, LWA_ALPHA, PostMessageW, PostQuitMessage, RegisterClassW, SMTO_ABORTIFHUNG,
    SendMessageTimeoutW, SetLayeredWindowAttributes, SetWindowLongPtrW, WINEVENT_OUTOFCONTEXT, WM_CLOSE, WM_DESTROY, WNDCLASSW,
    WS_EX_LAYERED,
};

use crate::start;

/// The windows that were there before, or were looked at already.
static SEEN: Mutex<Option<HashSet<isize>>> = Mutex::new(None);

/// How many windows are being taken over right now.
static BUSY: AtomicUsize = AtomicUsize::new(0);

fn name() -> Vec<u16> {
    start::name("stand-in")
}

/// Ends the copy that waits, if there is one.
pub fn stop() {
    unsafe {
        let old = FindWindowExW(HWND_MESSAGE, null_mut(), name().as_ptr(), null());
        if !old.is_null() {
            SendMessageTimeoutW(old, WM_CLOSE, 0, 0, SMTO_ABORTIFHUNG, 1000, null_mut());
        }
    }
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_DESTROY {
            // Here, as a new helper that waits for this hides them again right after.
            // The visible ones are being taken over, and show again by themselves.
            windows().into_iter().filter(|h| IsWindowVisible(*h) == 0).for_each(reveal);
            PostQuitMessage(0);
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

pub fn run() {
    // The newest one stays, as it may be a newer version.
    stop();
    if !start::is_default() {
        return;
    }
    unsafe {
        let mut seen = HashSet::new();
        for at in windows() {
            // Windows keeps a hidden one ready and only shows it at Win+E: that one is new.
            if IsWindowVisible(at) != 0 {
                seen.insert(at as isize);
                // In case an earlier helper was ended by force.
                reveal(at);
            } else {
                hide(at);
            }
        }
        *SEEN.lock().unwrap() = Some(seen);
        let name = name();
        let class = WNDCLASSW { lpfnWndProc: Some(window), lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&class);
        CreateWindowExW(0, name.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), null_mut(), null());
        SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, null_mut(), Some(changed), 0, 0, WINEVENT_OUTOFCONTEXT);
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
        // Ending in the middle would leave a window that nobody can see.
        wait(8000, || (BUSY.load(SeqCst) == 0).then_some(()));
    }
}

unsafe extern "system" fn changed(_: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, _: i32, _: u32, _: u32) {
    // 0 is the window itself, not something in it.
    if object != 0 || event == EVENT_OBJECT_DESTROY {
        return;
    }
    let mut class = [0u16; 32];
    let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), 32) } as usize;
    if String::from_utf16_lossy(&class[..len]) != "CabinetWClass" {
        return;
    }
    // Before it shows, or it would flash by.
    if event == EVENT_OBJECT_CREATE {
        return hide(hwnd);
    }
    let mut seen = SEEN.lock().unwrap();
    let seen = seen.get_or_insert_default();
    // Windows gives the numbers of closed windows to new ones.
    seen.retain(|h| unsafe { IsWindowVisible(*h as HWND) } != 0);
    if !seen.insert(hwnd as isize) {
        return;
    }
    // Shift is the way to get Explorer itself.
    if unsafe { GetAsyncKeyState(VK_SHIFT as i32) } < 0 {
        reveal(hwnd);
    } else {
        let hwnd = hwnd as isize;
        BUSY.fetch_add(1, SeqCst);
        std::thread::spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            take(hwnd);
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
            BUSY.fetch_sub(1, SeqCst);
        });
    }
}

/// All of Explorer's windows, also the hidden ones.
fn windows() -> Vec<HWND> {
    let class = start::wide("CabinetWClass");
    let next = |at: HWND| Some(unsafe { FindWindowExW(null_mut(), at, class.as_ptr(), null()) }).filter(|h| !h.is_null());
    std::iter::successors(next(null_mut()), |at| next(*at)).collect()
}

/// Makes a window see-through, whether it shows already or not.
fn hide(hwnd: HWND) {
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_LAYERED as isize);
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
    }
}

fn reveal(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if style & WS_EX_LAYERED as isize != 0 {
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED as isize));
        }
    }
}

/// Shows the window again at the end, if it is still there.
struct Unseen(HWND);

impl Drop for Unseen {
    fn drop(&mut self) {
        reveal(self.0);
    }
}

fn wait<T>(ms: u64, mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        if let Some(found) = look() {
            return Some(found);
        }
        if Instant::now() > end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// What to open here for what Explorer shows. None for things only Explorer can show, such as
/// the Control Panel, the Recycle Bin and phones.
fn ours(shown: &str) -> Option<Option<PathBuf>> {
    // Home and This PC: just the app.
    const START: [&str; 2] = ["::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"];
    if START.iter().any(|s| s.eq_ignore_ascii_case(shown)) {
        return Some(None);
    }
    let path = Path::new(shown);
    (path.is_absolute() && path.is_dir()).then(|| Some(path.into()))
}

fn take(hwnd: isize) {
    let hwnd = hwnd as HWND;
    hide(hwnd);
    let _unseen = Unseen(hwnd);
    let Some((view, shown)) = wait(3000, || view(hwnd).ok()) else { return };
    let Some(mut open) = ours(&shown) else { return };
    if open.is_some()
        && let Some(file) = wait(200, || selected(&view).ok())
    {
        open = Some(file);
    }
    let started = start::is_default() && start::installed().is_some_and(|exe| Command::new(exe).args(open).spawn().is_ok());
    if started {
        unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        wait(3000, || unsafe { IsWindow(hwnd) == 0 }.then_some(()));
    }
}

fn text(name: PWSTR) -> windows::core::Result<String> {
    let text = unsafe { name.to_string() };
    unsafe { CoTaskMemFree(Some(name.0.cast())) };
    Ok(text?)
}

/// The view in an Explorer window and the folder it shows.
fn view(hwnd: HWND) -> windows::core::Result<(IFolderView, String)> {
    const BROWSER: GUID = GUID::from_u128(0x4C96BE40_915C_11CF_99D3_00AA004AE837);
    unsafe {
        let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        for i in 0..all.Count()? {
            let Ok(one) = all.Item(&VARIANT::from(i)).and_then(|w| w.cast::<IWebBrowser2>()) else { continue };
            if one.HWND()?.0 as isize != hwnd as isize {
                continue;
            }
            let browser: IShellBrowser = one.cast::<IServiceProvider>()?.QueryService(&BROWSER)?;
            let view: IFolderView = browser.QueryActiveShellView()?.cast()?;
            let id = view.GetFolder::<IPersistFolder2>()?.GetCurFolder()?;
            let name = SHGetNameFromIDList(id, SIGDN_DESKTOPABSOLUTEPARSING);
            CoTaskMemFree(Some(id.cast()));
            return Ok((view, text(name?)?));
        }
    }
    Err(windows::core::Error::empty())
}

/// The file another program asked Explorer to show.
fn selected(view: &IFolderView) -> windows::core::Result<PathBuf> {
    unsafe {
        let items: IShellItemArray = view.Items(SVGIO_SELECTION)?;
        let kind: SIGDN = SIGDN_FILESYSPATH;
        Ok(text(items.GetItemAt(0)?.GetDisplayName(kind)?)?.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_folders_and_the_start() {
        assert_eq!(ours("::{20d04fe0-3aea-1069-a2d8-08002b30309d}"), Some(None));
        assert_eq!(ours(r"C:\Windows"), Some(Some(r"C:\Windows".into())));
        // Recycle Bin, Control Panel, a file such as an opened zip, gone.
        for not in ["::{645FF040-5081-101B-9F08-00AA002F954E}", "::{26EE0668-A00A-44D7-9371-BEB064C98683}", r"C:\Windows\explorer.exe", r"C:\not there", ""] {
            assert_eq!(ours(not), None, "{not}");
        }
    }
}
