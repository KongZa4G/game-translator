//! A small centered text box (like Spotlight): type a word, Enter to accept, Esc to cancel.
use std::cell::Cell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;

const WIDTH: i32 = 560;
const HEIGHT: i32 = 100;
const BG: u32 = 0x0020_1c18;
const FIELD_BG: u32 = 0x0034_2e28;
const ACCENT: u32 = 0x0078_dcff;
const GREY: u32 = 0x00a0_9a94;
const WHITE: u32 = 0x00ff_ffff;
const TIMER_TIMEOUT: usize = 1;

thread_local! {
    static DONE: Cell<bool> = Cell::new(false);
    static ACTIVATED: Cell<bool> = Cell::new(false);
    static BRUSH: Cell<isize> = Cell::new(0);
}

fn font(px: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, FONT_CHARSET(1), FONT_OUTPUT_PRECISION(0), FONT_CLIP_PRECISION(0), FONT_QUALITY(5), 0, w!("Leelawadee UI"))
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let fill = |r: RECT, c: u32| {
                    let b = CreateSolidBrush(COLORREF(c));
                    FillRect(hdc, &r, b);
                    let _ = DeleteObject(b.into());
                };
                fill(rc, BG);
                fill(RECT { left: 0, top: 0, right: 4, bottom: rc.bottom }, ACCENT);
                fill(RECT { left: 18, top: 14, right: rc.right - 18, bottom: 62 }, FIELD_BG);
                let f = font(15, 400);
                let old = SelectObject(hdc, f.into());
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(GREY));
                let mut hint: Vec<u16> = "Type a word  -  Enter: remember & translate      Esc: cancel".encode_utf16().collect();
                let mut r = RECT { left: 22, top: 68, right: rc.right - 18, bottom: rc.bottom };
                DrawTextW(hdc, &mut hint, &mut r, DT_LEFT | DT_NOPREFIX | DT_SINGLELINE);
                SelectObject(hdc, old);
                let _ = DeleteObject(f.into());
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wp.0 as *mut _);
                SetTextColor(hdc, COLORREF(WHITE));
                SetBkColor(hdc, COLORREF(FIELD_BG));
                LRESULT(BRUSH.get())
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xffff) == 0 {
                    // Clicking elsewhere closes the box (but ignore the deactivation before it was ever active).
                    if ACTIVATED.get() {
                        DONE.set(true);
                    }
                } else {
                    ACTIVATED.set(true);
                }
                LRESULT(0)
            }
            WM_TIMER if wp.0 == TIMER_TIMEOUT => {
                DONE.set(true); // safety net: never block the app forever
                LRESULT(0)
            }
            WM_CLOSE => {
                DONE.set(true);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Shows the box and waits. Returns the typed text, or None if cancelled or empty.
pub fn ask() -> Result<Option<String>, Box<dyn std::error::Error>> {
    unsafe {
        DONE.set(false);
        ACTIVATED.set(false);
        let hinst = GetModuleHandleW(None)?;
        let class = w!("GameTranslatorInput");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc); // already registered on later calls is fine

        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            w!("Add a word"),
            WS_POPUP | WS_VISIBLE,
            (sw - WIDTH) / 2,
            sh / 4,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        let brush = CreateSolidBrush(COLORREF(FIELD_BG));
        BRUSH.set(brush.0 as isize);
        let edit_font = font(30, 400);
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            28,
            18,
            WIDTH - 56,
            40,
            Some(hwnd),
            None,
            Some(hinst.into()),
            None,
        )?;
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(edit_font.0 as usize)), Some(LPARAM(1)));
        SetTimer(Some(hwnd), TIMER_TIMEOUT, 120_000, None);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(edit));

        let mut submit = false;
        let mut msg = MSG::default();
        while !DONE.get() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.hwnd == edit {
                if msg.wParam.0 as u16 == VK_RETURN.0 {
                    submit = true;
                    break;
                }
                if msg.wParam.0 as u16 == VK_ESCAPE.0 {
                    break;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut text = String::new();
        if submit {
            let len = GetWindowTextLengthW(edit);
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(edit, &mut buf);
            text = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        }
        let _ = KillTimer(Some(hwnd), TIMER_TIMEOUT);
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(edit_font.into());
        let _ = DeleteObject(brush.into());
        BRUSH.set(0);
        let text = text.trim().to_string();
        Ok((!text.is_empty()).then_some(text))
    }
}
