//! More blur than Windows' frosted glass has: a sheet of our own right behind the window blurs what is
//! behind it, and the window's glass blurs that again. Without the sheet, only the window's is left.

use std::cell::RefCell;
use std::ptr::null_mut;

use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl};
use windows::System::DispatcherQueueController;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionEffectSourceParameter, Compositor, SpriteVisual};
use windows::Win32::Foundation::{E_BOUNDS, E_NOTIMPL};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Graphics::Direct2D::{GRAPHICS_EFFECT_PROPERTY_MAPPING, IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl};
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions};
use windows::core::{GUID, HRESULT, HSTRING, Interface, PCWSTR, Result, h, implement};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_USE_HOSTBACKDROPBRUSH, DwmGetWindowAttribute, DwmSetWindowAttribute};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_LBUTTON};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, GetWindowRect, IsIconic, IsWindowVisible, KillTimer, SWP_HIDEWINDOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetTimer, SetWindowPos, WINEVENT_OUTOFCONTEXT, WM_NCDESTROY, WM_WINDOWPOSCHANGED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

const BLUR: f32 = 80.0;
const COLOUR: f32 = 1.8;
/// Smaller than the window, so it never sticks out, not even at the round corners.
const INSET: i32 = 6;
/// Windows lets a window grow into its new size for about this long, and the sheet would stick out.
const GROWS_MS: u32 = 300;

enum Value {
    Number(f32),
    Choice(u32),
}

/// One of Direct2D's effects, as Windows has no ready-made way to name one.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Effect {
    id: GUID,
    values: Vec<Value>,
    source: IGraphicsEffectSource,
}

impl IGraphicsEffect_Impl for Effect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(HSTRING::new())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for Effect_Impl {}

impl IGraphicsEffectD2D1Interop_Impl for Effect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }
    fn GetNamedPropertyMapping(&self, _: &PCWSTR, _: *mut u32, _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.values.len() as u32)
    }
    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match self.values.get(index as usize).ok_or(E_BOUNDS)? {
            Value::Number(n) => PropertyValue::CreateSingle(*n),
            Value::Choice(n) => PropertyValue::CreateUInt32(*n),
        }?
        .cast()
    }
    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        if index == 0 { Ok(self.source.clone()) } else { Err(E_BOUNDS.into()) }
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
}

struct Sheet {
    hwnd: HWND,
    window: HWND,
    /// The window's, or nothing while it is not to be seen.
    size: Option<(i32, i32)>,
    visual: SpriteVisual,
    /// The blur is there for as long as these are.
    _kept: (DesktopWindowTarget, Option<DispatcherQueueController>),
}

thread_local! {
    static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) };
}

/// Puts the sheet behind the window. On the window's own thread.
pub fn lay(window: isize) -> Result<()> {
    let window = window as HWND;
    const STYLE: u32 = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP;
    let hwnd = unsafe { CreateWindowExW(STYLE, windows_sys::w!("Static"), windows_sys::w!(""), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), null_mut()) };
    if hwnd.is_null() {
        return Err(windows::core::Error::from_thread());
    }
    let (visual, kept) = match blur(hwnd) {
        Ok(made) => made,
        Err(e) => {
            unsafe { DestroyWindow(hwnd) };
            return Err(e);
        }
    };
    SHEET.set(Some(Sheet { hwnd, window, size: None, visual, _kept: kept }));
    unsafe {
        SetWindowSubclass(window, Some(moved), 1, 0);
        // Windows on another virtual desktop are only cloaked, and a sheet alone would stay.
        SetWinEventHook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, null_mut(), Some(cloaked), GetCurrentProcessId(), 0, WINEVENT_OUTOFCONTEXT);
    }
    follow();
    Ok(())
}

fn blur(hwnd: HWND) -> Result<(SpriteVisual, (DesktopWindowTarget, Option<DispatcherQueueController>))> {
    let options = DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_NONE };
    // Fails when the thread has one already, which is just as good.
    let queue = unsafe { CreateDispatcherQueueController(options) }.ok();
    let compositor = Compositor::new()?;
    let source: IGraphicsEffectSource = CompositionEffectSourceParameter::Create(h!("behind"))?.cast()?;
    let colour: IGraphicsEffect = Effect { id: GUID::from_u128(0x5CB2D9CF_327D_459F_A0CE_40C0B2086BF7), values: vec![Value::Number(COLOUR)], source }.into();
    // Quality: balanced. Edges: as if the picture went on, or they would get dark.
    let values = vec![Value::Number(BLUR), Value::Choice(1), Value::Choice(1)];
    let blur: IGraphicsEffect = Effect { id: GUID::from_u128(0x1FEB6D69_2FE6_4AC9_8C58_1D7F93E7A6A5), values, source: colour.cast()? }.into();
    let brush = compositor.CreateEffectFactory(&blur)?.CreateBrush()?;
    brush.SetSourceParameter(h!("behind"), &compositor.CreateHostBackdropBrush()?)?;
    let visual = compositor.CreateSpriteVisual()?;
    visual.SetRelativeSizeAdjustment(windows_numerics::Vector2 { X: 1.0, Y: 1.0 })?;
    visual.SetBrush(&brush)?;
    let target = unsafe { compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(windows::Win32::Foundation::HWND(hwnd), false)? };
    target.SetRoot(&visual)?;
    let on = windows_sys::core::BOOL::from(true);
    HRESULT(unsafe { DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH as _, (&raw const on).cast(), 4) }).ok()?;
    Ok((visual, (target, queue)))
}

/// Puts the sheet where the window is now, or away with it.
fn follow() {
    SHEET.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        unsafe {
            let mut hidden = 0u32;
            DwmGetWindowAttribute(s.window, DWMWA_CLOAKED as _, (&raw mut hidden).cast(), 4);
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(s.window, &mut r);
            let seen = hidden == 0 && IsWindowVisible(s.window) != 0 && IsIconic(s.window) == 0;
            let size = seen.then_some((r.right - r.left, r.bottom - r.top));
            // Dragged by its edge it grows at once, but not when maximised, snapped or brought back.
            let jumped = size != s.size && (s.size.is_none() || GetKeyState(VK_LBUTTON as i32) >= 0);
            s.size = size;
            let hide = if jumped || !seen { SWP_HIDEWINDOW } else { 0 };
            if !seen {
                KillTimer(s.hwnd, 1);
            } else if jumped {
                SetTimer(s.hwnd, 1, GROWS_MS, Some(grown));
            }
            // Right below the window.
            let (w, h) = size.unwrap_or_default();
            SetWindowPos(s.hwnd, s.window, r.left + INSET, r.top + INSET, (w - 2 * INSET).max(1), (h - 2 * INSET).max(1), hide | SWP_NOACTIVATE);
        }
    });
}

/// The window has its size, so the sheet can come, softly.
unsafe extern "system" fn grown(hwnd: HWND, _: u32, id: usize, _: u32) {
    unsafe { KillTimer(hwnd, id) };
    SHEET.with_borrow(|s| {
        let Some(s) = s else { return };
        let _ = appear(&s.visual);
        unsafe { SetWindowPos(s.hwnd, s.window, 0, 0, 0, 0, SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE) };
    });
}

fn appear(visual: &SpriteVisual) -> Result<()> {
    let fade = visual.Compositor()?.CreateScalarKeyFrameAnimation()?;
    fade.InsertKeyFrame(0.0, 0.0)?;
    fade.InsertKeyFrame(1.0, 1.0)?;
    fade.SetDuration(std::time::Duration::from_millis(250).into())?;
    visual.StartAnimation(h!("Opacity"), &fade)
}

unsafe extern "system" fn moved(window: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_WINDOWPOSCHANGED {
            follow();
        } else if msg == WM_NCDESTROY {
            RemoveWindowSubclass(window, Some(moved), 1);
            if let Some(sheet) = SHEET.take() {
                DestroyWindow(sheet.hwnd);
            }
        }
        DefSubclassProc(window, msg, w, l)
    }
}

unsafe extern "system" fn cloaked(_: HWINEVENTHOOK, _: u32, hwnd: HWND, object: i32, _: i32, _: u32, _: u32) {
    if object == 0 && SHEET.with_borrow(|s| s.as_ref().is_some_and(|s| s.window == hwnd)) {
        follow();
    }
}
