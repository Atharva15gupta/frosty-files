//! Windows' own dialogs and menus for files. Call these on the window's thread.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Shell::{
    BHID_DataObject, BHID_SFUIObject, CMF_EXPLORE, CMF_NORMAL, CMINVOKECOMMANDINFO, DefSubclassProc, IContextMenu,
    IContextMenu2, IContextMenu3, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO, RemoveWindowSubclass,
    SHMultiFileProperties, SHOpenWithDialog, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, HMENU, PostMessageW, SPI_GETCLIENTAREAANIMATION, SW_SHOWNORMAL, SetForegroundWindow, SystemParametersInfoW, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
    WM_MOUSEMOVE, WindowFromPoint,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::core::{HSTRING, Interface, PCSTR, PCWSTR, Result};

use crate::drag::bind;

pub fn properties(paths: &[PathBuf]) -> Result<()> {
    unsafe { SHMultiFileProperties(&bind::<windows::Win32::System::Com::IDataObject>(paths, &BHID_DataObject)?, 0) }
}

/// Lets the user pick an app. Waits for the answer, so not on the window's thread.
pub fn open_with(path: &Path) -> Result<()> {
    let file = HSTRING::from(path.as_os_str());
    let info = OPENASINFO { pcszFile: PCWSTR(file.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION };
    unsafe { SHOpenWithDialog(None, &info) }
}

/// Whether Windows draws its part of the window, such as the frosted glass, dark.
pub fn set_dark(hwnd: isize, dark: bool) {
    let dark = windows_sys::core::BOOL::from(dark);
    unsafe { DwmSetWindowAttribute(hwnd as _, DWMWA_USE_IMMERSIVE_DARK_MODE as _, (&raw const dark).cast(), 4) };
}

/// The "Transparency effects" switch in Windows' settings.
pub fn transparency_on() -> bool {
    let (mut on, mut size) = (1u32, 4u32);
    let (key, name) = (windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), windows::core::w!("EnableTransparency"));
    let _ = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some((&raw mut on).cast()), Some(&mut size)) };
    on != 0
}

/// Frosted glass with a tint of our own. Windows 11 has a newer one, but that is nearly all grey.
/// Not in Microsoft's documents, though many programs use it, so it may be missing one day.
pub fn glass(hwnd: isize, tint: (u8, u8, u8, u8)) -> bool {
    #[repr(C)]
    struct Policy {
        state: u32,
        flags: u32,
        colour: u32,
        animation: u32,
    }
    #[repr(C)]
    struct Data {
        what: u32,
        policy: *mut Policy,
        size: usize,
    }
    type Set = unsafe extern "system" fn(isize, *mut Data) -> i32;
    const ACRYLIC: u32 = 4;
    const ACCENT_POLICY: u32 = 19;
    let mut policy = Policy { state: ACRYLIC, flags: 0, colour: u32::from_le_bytes([tint.0, tint.1, tint.2, tint.3]), animation: 0 };
    let mut data = Data { what: ACCENT_POLICY, policy: &mut policy, size: size_of::<Policy>() };
    unsafe {
        let user = GetModuleHandleW(windows_sys::w!("user32.dll"));
        let Some(set) = GetProcAddress(user, c"SetWindowCompositionAttribute".as_ptr().cast()) else { return false };
        std::mem::transmute::<unsafe extern "system" fn() -> isize, Set>(set)(hwnd, &mut data) != 0
    }
}

/// The "Animation effects" switch in Windows' settings.
pub fn animations_on() -> bool {
    let mut on = windows::core::BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&raw mut on as _), Default::default()) };
    on.as_bool()
}

/// After a dialog closes over a mouse that didn't move, winit reports no position and
/// egui then drops clicks. A move that is one pixel off gets it going again.
pub fn find_mouse(hwnd: isize) {
    let hwnd = HWND(hwnd as _);
    let mut p = POINT::default();
    unsafe {
        if GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == hwnd && ScreenToClient(hwnd, &mut p).as_bool() {
            let at = (p.y as u16 as isize) << 16 | (p.x ^ 1) as u16 as isize;
            let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), LPARAM(at));
        }
    }
}

const FIRST: u32 = 1;

struct Menu(HMENU, IContextMenu);

impl Drop for Menu {
    fn drop(&mut self) {
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

fn load(paths: &[PathBuf]) -> Result<Menu> {
    let commands: IContextMenu = bind(paths, &BHID_SFUIObject)?;
    unsafe {
        let menu = Menu(CreatePopupMenu()?, commands);
        menu.1.QueryContextMenu(menu.0, 0, FIRST, 0x7FFF, CMF_NORMAL | CMF_EXPLORE).ok()?;
        Ok(menu)
    }
}

thread_local! {
    /// The menu on screen. Entries such as "Send to" fill in and draw themselves.
    static SHOWN: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

unsafe extern "system" fn forward(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        // Cloned, so the borrow ends before the menu runs code of its own.
        if let Some(menu) = SHOWN.with(|s| s.borrow().clone()) {
            unsafe {
                if let Ok(menu) = menu.cast::<IContextMenu3>() {
                    let mut result = LRESULT(0);
                    if menu.HandleMenuMsg2(msg, w, l, Some(&mut result)).is_ok() {
                        return result;
                    }
                } else if let Ok(menu) = menu.cast::<IContextMenu2>()
                    && menu.HandleMenuMsg(msg, w, l).is_ok()
                {
                    return LRESULT(0);
                }
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

/// The full menu Explorer shows, with what other apps added to it.
pub fn full_menu(hwnd: isize, paths: &[PathBuf]) -> Result<()> {
    const ID: usize = 0x464D;
    let hwnd = HWND(hwnd as _);
    let menu = load(paths)?;
    unsafe {
        let mut p = POINT::default();
        GetCursorPos(&mut p)?;
        SHOWN.with(|s| s.replace(Some(menu.1.clone())));
        let _ = SetWindowSubclass(hwnd, Some(forward), ID, 0);
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenuEx(menu.0, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, p.x, p.y, hwnd, None).0 as u32;
        let _ = RemoveWindowSubclass(hwnd, Some(forward), ID);
        SHOWN.with(|s| s.replace(None));
        if picked < FIRST {
            return Ok(());
        }
        menu.1.InvokeCommand(&CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd,
            // A number instead of a name means "the entry with this position".
            lpVerb: PCSTR((picked - FIRST) as usize as _),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// By hand: loads the menu entries of whatever apps are installed. Shows and runs nothing.
    #[test]
    #[ignore]
    fn loads_the_windows_menu() {
        use windows::Win32::UI::WindowsAndMessaging::GetMenuItemCount;
        unsafe { windows::Win32::System::Ole::OleInitialize(None).unwrap() };
        let file = std::env::temp_dir().join(format!("fm-menu-{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let count = load(&[file.clone()]).map(|m| unsafe { GetMenuItemCount(Some(m.0)) });
        std::fs::remove_file(&file).unwrap();
        println!("MENU {count:?}");
        assert!(count.unwrap() > 5);
    }

    /// By hand: a properties window shows up for a moment, and is closed again.
    #[test]
    #[ignore]
    fn shows_properties() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe extern "system" fn find(w: HWND, found: LPARAM) -> windows::core::BOOL {
            let (mut pid, mut class) = (0, [0u16; 16]);
            unsafe {
                GetWindowThreadProcessId(w, Some(&mut pid));
                let n = GetClassNameW(w, &mut class) as usize;
                if pid == std::process::id() && IsWindowVisible(w).as_bool() && String::from_utf16_lossy(&class[..n]) == "#32770" {
                    *(found.0 as *mut HWND) = w;
                }
            }
            true.into()
        }
        unsafe { windows::Win32::System::Ole::OleInitialize(None).unwrap() };
        let file = std::env::temp_dir().join(format!("fm-prop-{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        properties(&[file.clone()]).unwrap();
        let mut shown = HWND::default();
        for _ in 0..500 {
            unsafe {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                let _ = EnumWindows(Some(find), LPARAM(&raw mut shown as isize));
            }
            if !shown.is_invalid() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut title = [0u16; 200];
        let n = unsafe { GetWindowTextW(shown, &mut title) } as usize;
        println!("TITLE {}", String::from_utf16_lossy(&title[..n]));
        let _ = unsafe { PostMessageW(Some(shown), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        std::fs::remove_file(&file).unwrap();
        assert!(!shown.is_invalid());
    }
}
