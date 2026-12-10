//! Notification-area (tray) icon with a small right-click menu.
use std::cell::Cell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const CMD_SELECT: usize = 1001;
const CMD_POPUP: usize = 1003;
const CMD_QUIT: usize = 1002;
const ICON_ID: u32 = 1;
const TIP: &str = "Game Translator  -  Ctrl+T translate";

thread_local! { static TASKBAR_CREATED: Cell<u32> = Cell::new(0); }

pub struct Tray {
    hwnd: HWND,
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    unsafe {
        // Resource #1 is icon.ico (embedded by build.rs); pick the size the tray wants.
        let size = GetSystemMetrics(SM_CXSMICON);
        let from_exe = GetModuleHandleW(None).ok().and_then(|h| {
            LoadImageW(Some(h.into()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).ok()
        });
        nid.hIcon = match from_exe {
            Some(h) => HICON(h.0),
            None => LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        };
    }
    for (i, c) in TIP.encode_utf16().take(127).enumerate() {
        nid.szTip[i] = c;
    }
    nid
}

fn add_icon(hwnd: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &icon_data(hwnd));
    }
}

unsafe fn show_menu(hwnd: HWND) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, CMD_SELECT, w!("Select capture region\tCtrl+Shift+T"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_POPUP, w!("Set popup position\tCtrl+Alt+T"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("Quit"));
        // Required so the menu closes when you click elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_TRAY {
            let ev = (lp.0 & 0xffff) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP || ev == WM_CONTEXTMENU {
                show_menu(hwnd);
            }
            return LRESULT(0);
        }
        if msg == WM_COMMAND {
            match wp.0 & 0xffff {
                CMD_SELECT => {
                    // Same path as the hotkey: the main loop handles it.
                    let _ = PostThreadMessageW(GetCurrentThreadId(), WM_HOTKEY, WPARAM(crate::HK_SELECT as usize), LPARAM(0));
                }
                CMD_POPUP => {
                    let _ = PostThreadMessageW(GetCurrentThreadId(), WM_HOTKEY, WPARAM(crate::HK_POPUP as usize), LPARAM(0));
                }
                CMD_QUIT => PostQuitMessage(0),
                _ => {}
            }
            return LRESULT(0);
        }
        if msg != 0 && msg == TASKBAR_CREATED.get() {
            add_icon(hwnd); // Explorer restarted: put the icon back
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

impl Tray {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        unsafe {
            TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
            let hinst = GetModuleHandleW(None)?;
            let class = w!("GameTranslatorTray");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            // A normal (never shown) top-level window; message-only windows miss "TaskbarCreated".
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!("Game Translator"),
                WS_POPUP,
                0, 0, 0, 0,
                None, None, Some(hinst.into()), None,
            )?;
            add_icon(hwnd);
            Ok(Self { hwnd })
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(self.hwnd));
        }
    }
}
