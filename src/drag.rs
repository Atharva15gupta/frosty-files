//! Dragging files out to other apps, and dropping files in from them (or from here).

use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use eframe::egui::{Pos2, Rect, pos2};
use windows::Win32::Foundation::{HGLOBAL, HWND, POINT, POINTL};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0,
    TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl,
    OleInitialize, RegisterDragDrop, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, CFSTR_DROPDESCRIPTION, CLSID_DragDropHelper, DROPDESCRIPTION, DROPIMAGE_COPY, DROPIMAGE_INVALID,
    DROPIMAGE_MOVE, DROPIMAGE_NONE, IDropTargetHelper, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
    SHParseDisplayName,
};
use windows::core::{GUID, HSTRING, Interface, Ref, Result, implement};
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, PostMessageW, WM_LBUTTONUP};

use crate::{name_of, ops};

/// Files let go over the window: what, into which folder, and move or copy.
pub struct Dropped {
    pub paths: Vec<PathBuf>,
    pub to: PathBuf,
    pub cut: bool,
}

/// Shared between the last drawn frame and the Windows callbacks, on one thread.
#[derive(Default)]
pub struct Zones {
    /// Where files can be dropped, in points, later ones on top. None blocks what is below.
    pub areas: Vec<(Rect, Option<PathBuf>)>,
    pub scale: f32,
    /// The area files are being held over right now.
    pub over: Option<Rect>,
}

impl Zones {
    fn at(&self, p: Pos2) -> Option<(Rect, &Path)> {
        let (rect, folder) = self.areas.iter().rev().find(|(r, _)| r.contains(p))?;
        Some((*rect, folder.as_deref()?))
    }
}

pub type SharedZones = Rc<RefCell<Zones>>;

/// Lets the window accept files. Call once, on the window's own thread.
pub fn accept(hwnd: isize, zones: SharedZones, wake: impl Fn(Option<Dropped>) + 'static) -> Result<()> {
    let hwnd = HWND(hwnd as _);
    unsafe {
        OleInitialize(None)?;
        let target: IDropTarget = Target::new(hwnd, zones, wake).into();
        RegisterDragDrop(hwnd, &target)
    }
}

/// Runs a drag until the user lets go. Whoever receives the files moves or copies
/// them; nothing is ever deleted here, so a failed drop can't lose files.
pub fn out(hwnd: isize, paths: &[PathBuf]) -> Result<()> {
    let data = data_object(paths)?;
    let effects = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    let result = unsafe { SHDoDragDrop(Some(HWND(hwnd as _)), &data, None, effects) };
    // The drag swallowed the button release; without one the window thinks it is still held.
    unsafe {
        let mut p = std::mem::zeroed();
        GetCursorPos(&mut p);
        ScreenToClient(hwnd as _, &mut p);
        PostMessageW(hwnd as _, WM_LBUTTONUP, 0, ((p.y as u16 as isize) << 16) | p.x as u16 as isize);
    }
    result.map(|_| ())
}

fn data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    bind(paths, &BHID_DataObject)
}

/// Asks Windows for something that stands for these files together.
pub fn bind<T: Interface>(paths: &[PathBuf], what: &GUID) -> Result<T> {
    let mut ids: Vec<*const ITEMIDLIST> = vec![];
    let result = (|| unsafe {
        for path in paths {
            let mut id = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(path.as_os_str()), None, &mut id, 0, None)?;
            ids.push(id);
        }
        SHCreateShellItemArrayFromIDLists(&ids)?.BindToHandler(None, what)
    })();
    ids.iter().for_each(|id| unsafe { ILFree(Some(*id)) });
    result
}

fn format(id: u32) -> FORMATETC {
    FORMATETC { cfFormat: id as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

fn files_in(data: &IDataObject) -> Vec<PathBuf> {
    unsafe {
        let Ok(mut medium) = data.GetData(&format(windows_sys::Win32::System::Ole::CF_HDROP as u32)) else { return vec![] };
        let paths = ops::drop_names(medium.u.hGlobal.0);
        ReleaseStgMedium(&mut medium);
        paths
    }
}

/// The words Windows shows beside the pointer, such as "Move to Pictures".
fn describe(data: &IDataObject, effect: DROPEFFECT, folder: Option<&Path>) {
    let mut text = DROPDESCRIPTION { r#type: DROPIMAGE_INVALID, ..Default::default() };
    if let Some(folder) = folder {
        let (image, message) = match effect {
            DROPEFFECT_COPY => (DROPIMAGE_COPY, "Copy to %1"),
            DROPEFFECT_MOVE => (DROPIMAGE_MOVE, "Move to %1"),
            _ => (DROPIMAGE_NONE, ""),
        };
        let fill = |s: &str| {
            let mut out = [0u16; 260];
            // One short, to keep the closing zero.
            out[..259].iter_mut().zip(s.encode_utf16()).for_each(|(o, c)| *o = c);
            out
        };
        text = DROPDESCRIPTION { r#type: image, szMessage: fill(message), szInsert: fill(&name_of(folder)) };
    }
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, size_of::<DROPDESCRIPTION>());
        let to = if mem.is_null() { std::ptr::null_mut() } else { GlobalLock(mem) };
        if to.is_null() {
            return;
        }
        (to as *mut DROPDESCRIPTION).write_unaligned(text);
        GlobalUnlock(mem);
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: HGLOBAL(mem) }, pUnkForRelease: ManuallyDrop::new(None) };
        // Only decoration, and some apps don't take it.
        if data.SetData(&format(RegisterClipboardFormatW(CFSTR_DROPDESCRIPTION.0)), &medium, true).is_err() {
            GlobalFree(mem);
        }
    }
}

/// Explorer's rule: Ctrl copies, Shift moves, otherwise move within a drive and copy across.
fn choose(paths: &[PathBuf], to: &Path, keys: MODIFIERKEYS_FLAGS, allowed: DROPEFFECT) -> DROPEFFECT {
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let to = lower(to);
    let drive = |p: &Path| p.ancestors().last().map(Path::to_owned);
    // A folder can't go into itself or anything inside it.
    if paths.is_empty() || paths.iter().any(|p| to.starts_with(lower(p))) {
        return DROPEFFECT_NONE;
    }
    let copy = if keys.0 & MK_CONTROL.0 != 0 {
        true
    } else if keys.0 & MK_SHIFT.0 != 0 {
        false
    } else {
        paths.iter().any(|p| drive(&lower(p)) != drive(&to))
    };
    let (first, second) = if copy { (DROPEFFECT_COPY, DROPEFFECT_MOVE) } else { (DROPEFFECT_MOVE, DROPEFFECT_COPY) };
    let effect = if allowed.contains(first) { first } else if allowed.contains(second) { second } else { DROPEFFECT_NONE };
    // Moving something to where it already is does nothing.
    if effect == DROPEFFECT_MOVE && paths.iter().all(|p| p.parent().map(lower).as_ref() == Some(&to)) {
        return DROPEFFECT_NONE;
    }
    effect
}

#[implement(IDropTarget)]
struct Target {
    hwnd: HWND,
    zones: SharedZones,
    wake: Box<dyn Fn(Option<Dropped>)>,
    held: RefCell<Option<(IDataObject, Vec<PathBuf>)>>,
    /// Draws the picture of the dragged files that Explorer supplies.
    picture: Option<IDropTargetHelper>,
}

impl Target {
    fn new(hwnd: HWND, zones: SharedZones, wake: impl Fn(Option<Dropped>) + 'static) -> Self {
        let picture = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok();
        Target { hwnd, zones, wake: Box::new(wake), held: RefCell::new(None), picture }
    }

    /// Decides what letting go here would do, and updates the highlight and the words.
    fn hover(&self, keys: MODIFIERKEYS_FLAGS, p: &POINTL, allowed: DROPEFFECT) -> (DROPEFFECT, Option<PathBuf>) {
        let held = self.held.borrow();
        let Some((data, paths)) = &*held else { return (DROPEFFECT_NONE, None) };
        let mut at = windows_sys::Win32::Foundation::POINT { x: p.x, y: p.y };
        unsafe { ScreenToClient(self.hwnd.0, &mut at) };
        let mut zones = self.zones.borrow_mut();
        let found = zones.at(pos2(at.x as f32, at.y as f32) / zones.scale).map(|(r, f)| (r, f.to_owned()));
        let effect = found.as_ref().map_or(DROPEFFECT_NONE, |(_, to)| choose(paths, to, keys, allowed));
        let over = found.as_ref().filter(|_| effect != DROPEFFECT_NONE).map(|f| f.0);
        let changed = zones.over != over;
        zones.over = over;
        drop(zones);
        let folder = found.map(|f| f.1).filter(|_| effect != DROPEFFECT_NONE);
        describe(data, effect, folder.as_deref());
        if changed {
            (self.wake)(None);
        }
        (effect, folder)
    }

    fn end(&self) {
        if let Some((data, _)) = self.held.take() {
            describe(&data, DROPEFFECT_NONE, None);
        }
        self.zones.borrow_mut().over = None;
        (self.wake)(None);
    }
}

fn point(p: &POINTL) -> POINT {
    POINT { x: p.x, y: p.y }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let data = data.ok()?;
        self.held.replace(Some((data.clone(), files_in(data))));
        unsafe {
            *effect = self.hover(keys, p, *effect).0;
            if let Some(h) = &self.picture {
                let _ = h.DragEnter(self.hwnd, data, &point(p), *effect);
            }
        }
        Ok(())
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            *effect = self.hover(keys, p, *effect).0;
            if let Some(h) = &self.picture {
                let _ = h.DragOver(&point(p), *effect);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if let Some(h) = &self.picture {
            let _ = unsafe { h.DragLeave() };
        }
        self.end();
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            let (chosen, folder) = self.hover(keys, p, *effect);
            if let Some(h) = &self.picture {
                let _ = h.Drop(data.ok()?, &point(p), chosen);
            }
            let paths = self.held.borrow().as_ref().map(|h| h.1.clone()).unwrap_or_default();
            self.end();
            // We move the files ourselves. Answering "moved" would tell the other app
            // to delete its originals, maybe before our move has finished.
            *effect = if chosen == DROPEFFECT_COPY { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
            if let Some(to) = folder {
                (self.wake)(Some(Dropped { paths, to, cut: chosen == DROPEFFECT_MOVE }));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn can_drag(paths: &[PathBuf]) {
        unsafe { OleInitialize(None).unwrap() };
        assert_eq!(files_in(&data_object(paths).unwrap()), paths);
    }

    /// By hand: gives our files to the drop handler Explorer uses for a folder, for real.
    #[test]
    #[ignore]
    fn explorer_takes_our_files() {
        let dir = std::env::temp_dir().join(format!("fm-expl-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let names = ["a.txt", "ünï 文.txt", "c.txt"];
        let files = names.map(|n| dir.join(n));
        unsafe { OleInitialize(None).unwrap() };
        for (keys, stay) in [(MK_CONTROL, true), (MK_SHIFT, false)] {
            files.iter().for_each(|f| std::fs::write(f, "x").unwrap());
            names.iter().for_each(|n| drop(std::fs::remove_file(dir.join("sub").join(n))));
            let target: IDropTarget = bind(&[dir.join("sub")], &windows::Win32::UI::Shell::BHID_SFUIObject).unwrap();
            let data = data_object(&files).unwrap();
            let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
            unsafe {
                // Without the left button Windows takes it for a right drag, and asks what to do.
                let keys = keys | windows::Win32::System::SystemServices::MK_LBUTTON;
                target.DragEnter(&data, keys, POINTL::default(), &mut effect).unwrap();
                assert_eq!(effect, if stay { DROPEFFECT_COPY } else { DROPEFFECT_MOVE });
                target.Drop(&data, keys, POINTL::default(), &mut effect).unwrap();
            }
            let done = || names.iter().all(|n| dir.join("sub").join(n).exists() && dir.join(n).exists() == stay);
            // Explorer may finish on a thread of its own.
            for _ in 0..500 {
                if done() {
                    break;
                }
                // It reads our files through this thread's messages.
                unsafe {
                    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(done(), "stay {stay}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn drops_real_file_objects() {
        let dir = std::env::temp_dir().join(format!("fm-drag-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let files = [dir.join("a.txt"), dir.join("ünï 文.txt")];
        files.iter().for_each(|f| std::fs::write(f, "").unwrap());
        unsafe { OleInitialize(None).unwrap() };

        let zones = SharedZones::default();
        let area = |x: f32| Rect::from_min_max(pos2(x, 0.0), pos2(x + 10.0, 10.0));
        *zones.borrow_mut() = Zones {
            areas: vec![(area(0.0), Some(dir.clone())), (area(20.0), Some(dir.join("sub"))), (area(40.0), Some(r"Q:\else".into())), (area(20.0).shrink(4.0), None)],
            scale: 2.0,
            over: None,
        };
        let got = Rc::new(RefCell::new(vec![]));
        let log = got.clone();
        let target: IDropTarget = Target::new(HWND::default(), zones.clone(), move |d| log.borrow_mut().extend(d)).into();
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        let none = MODIFIERKEYS_FLAGS(0);
        // Pointer in pixels, twice the points above.
        let drop_at = |data: &IDataObject, x: i32, keys, allowed: DROPEFFECT| unsafe {
            let p = POINTL { x, y: 2 };
            let (mut over, mut end) = (allowed, allowed);
            target.DragEnter(data, keys, p, &mut over).unwrap();
            over = allowed;
            target.DragOver(keys, p, &mut over).unwrap();
            assert_eq!(zones.borrow().over.is_some(), over != DROPEFFECT_NONE);
            target.Drop(data, keys, p, &mut end).unwrap();
            assert!(zones.borrow().over.is_none());
            (over, end, got.borrow_mut().pop().map(|d| (d.paths, d.to, d.cut)))
        };
        let data = data_object(&files).unwrap();
        let sub = |cut| Some((files.to_vec(), dir.join("sub"), cut));
        // Never answers "moved", or the source could delete its files.
        assert_eq!(drop_at(&data, 42, none, all), (DROPEFFECT_MOVE, DROPEFFECT_NONE, sub(true)));
        assert_eq!(drop_at(&data, 42, MK_CONTROL, all), (DROPEFFECT_COPY, DROPEFFECT_COPY, sub(false)));
        assert_eq!(drop_at(&data, 42, none, DROPEFFECT_COPY), (DROPEFFECT_COPY, DROPEFFECT_COPY, sub(false)));
        assert_eq!(drop_at(&data, 82, none, all).0, DROPEFFECT_COPY);
        assert_eq!(drop_at(&data, 82, MK_SHIFT, all).0, DROPEFFECT_MOVE);
        let nothing = (DROPEFFECT_NONE, DROPEFFECT_NONE, None);
        assert_eq!(drop_at(&data, 2, none, all), nothing, "already there");
        assert_eq!(drop_at(&data, 500, none, all), nothing, "outside");
        assert_eq!(drop_at(&data_object(&[dir.join("sub")]).unwrap(), 42, none, all), nothing, "into itself");
        unsafe {
            let mut e = all;
            target.DragEnter(&data, none, POINTL { x: 50, y: 10 }, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_NONE, "covered");
            target.DragLeave().unwrap();
        }
        assert!(data_object(&[dir.join("missing")]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
