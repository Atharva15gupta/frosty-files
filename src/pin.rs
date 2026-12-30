//! Turns File Explorer's button on the taskbar into ours. Windows has no official way for that, but
//! the button is a shortcut in a folder of the user's, and the taskbar follows a change of it at once.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::{fs, io};

use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{Interface, PCWSTR};
use windows_sys::Win32::UI::Shell::{FOLDERID_UserPinned, SHCNE_ASSOCCHANGED, SHCNE_UPDATEITEM, SHCNF_FLUSH, SHCNF_IDLIST, SHCNF_PATHW, SHChangeNotify};

use crate::{ops, start};

/// Explorer's shortcut on the taskbar, and where the original is kept.
fn places() -> Option<(PathBuf, PathBuf)> {
    const NAME: &str = "File Explorer.lnk";
    let taskbar = match std::env::var_os("FILES_SETTINGS") {
        // A copy for trying things out leaves the user's taskbar alone.
        Some(file) => Path::new(&file).with_file_name("taskbar"),
        None => ops::known_folder(&FOLDERID_UserPinned)?.join("TaskBar"),
    };
    Some((taskbar.join(NAME), start::installed()?.with_file_name(NAME)))
}

/// Does it once: who pins File Explorer again after that wants both.
pub fn take() {
    if let (Some((link, kept)), Some(exe)) = (places(), start::installed())
        && link.exists()
        && !kept.exists()
        && swap(&link, &kept, &exe).is_ok()
    {
        tell(&link);
    }
}

pub fn give_back() {
    if let Some((link, kept)) = places()
        && restore(&link, &kept).is_ok()
    {
        tell(&link);
    }
}

fn swap(link: &Path, kept: &Path, exe: &Path) -> io::Result<()> {
    let new = kept.with_extension("new");
    write(&new, exe)?;
    let done = fs::copy(link, kept).and_then(|_| fs::copy(&new, link));
    let _ = fs::remove_file(&new);
    if done.is_err() && fs::copy(kept, link).is_ok() {
        let _ = fs::remove_file(kept);
    }
    done.map(drop)
}

fn restore(link: &Path, kept: &Path) -> io::Result<()> {
    // Gone when the user took the button off the taskbar, and then it stays off.
    if link.exists() {
        fs::copy(kept, link)?;
    }
    fs::remove_file(kept)
}

fn write(to: &Path, exe: &Path) -> io::Result<()> {
    let wide = |t: &OsStr| t.encode_wide().chain([0]).collect::<Vec<_>>();
    let (to, exe) = (wide(to.as_os_str()), wide(exe.as_os_str()));
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let done = (|| {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL)?;
            link.SetPath(PCWSTR(exe.as_ptr()))?;
            link.cast::<IPersistFile>()?.Save(PCWSTR(to.as_ptr()), true)
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        done.map_err(|e| io::Error::other(e.message()))
    }
}

/// Has the taskbar look at the button again.
fn tell(link: &Path) {
    let link: Vec<u16> = link.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        SHChangeNotify(SHCNE_UPDATEITEM as i32, SHCNF_PATHW | SHCNF_FLUSH, link.as_ptr().cast(), null());
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST | SHCNF_FLUSH, null(), null());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_the_button_and_gives_it_back() {
        let dir = std::env::temp_dir().join(format!("frosty pin {}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (link, kept) = (dir.join("a.lnk"), dir.join("kept.lnk"));
        fs::write(&link, "the original").unwrap();
        swap(&link, &kept, &std::env::current_exe().unwrap()).unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"the original");
        // How every shortcut file starts.
        assert!(fs::read(&link).unwrap().starts_with(&[0x4c, 0, 0, 0]));
        restore(&link, &kept).unwrap();
        assert_eq!(fs::read(&link).unwrap(), b"the original");
        assert!(!kept.exists());
        // Taken off the taskbar in between: doesn't come back.
        swap(&link, &kept, &std::env::current_exe().unwrap()).unwrap();
        fs::remove_file(&link).unwrap();
        restore(&link, &kept).unwrap();
        assert!(!link.exists() && !kept.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
