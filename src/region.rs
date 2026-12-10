//! Single saved capture region + a drag-to-select overlay (raw Win32, no extra deps).
use std::cell::Cell;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

const FILE: &str = "region.txt";

fn file(name: &str) -> std::path::PathBuf {
    crate::app::path(name)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

pub fn load() -> Option<Region> {
    load_named(FILE)
}

pub fn save(r: &Region) -> std::io::Result<()> {
    save_named(FILE, r)
}

pub fn load_named(name: &str) -> Option<Region> {
    let s = std::fs::read_to_string(file(name)).ok()?;
    let v: Vec<u32> = s.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    (v.len() == 4 && v[2] > 0 && v[3] > 0).then(|| Region { x: v[0], y: v[1], w: v[2], h: v[3] })
}

pub fn save_named(name: &str, r: &Region) -> std::io::Result<()> {
    std::fs::write(file(name), format!("{} {} {} {}\n", r.x, r.y, r.w, r.h))
}

#[derive(Clone, Copy, Default)]
struct State {
    color: u32,
    start: (i32, i32),
    cur: (i32, i32),
    dragging: bool,
    result: Option<(i32, i32, i32, i32)>,
    done: bool,
}

thread_local! { static ST: Cell<State> = Cell::new(State::default()); }

fn pos(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32)
}

fn norm(a: (i32, i32), b: (i32, i32)) -> (i32, i32, i32, i32) {
    (a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let mut st = ST.get();
        match msg {
            WM_LBUTTONDOWN => {
                st.start = pos(lp);
                st.cur = st.start;
                st.dragging = true;
                ST.set(st);
                SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if st.dragging {
                    st.cur = pos(lp);
                    ST.set(st);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if st.dragging {
                    st.cur = pos(lp);
                    st.dragging = false;
                    let r = norm(st.start, st.cur);
                    if r.2 >= 10 && r.3 >= 10 {
                        st.result = Some(r);
                    }
                    st.done = true;
                    ST.set(st);
                    let _ = ReleaseCapture();
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                st.done = true;
                ST.set(st);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                st.done = true;
                ST.set(st);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                FillRect(hdc, &rc, HBRUSH(GetStockObject(BLACK_BRUSH).0));
                if st.dragging {
                    let (x, y, w, h) = norm(st.start, st.cur);
                    let sel = RECT { left: x, top: y, right: x + w, bottom: y + h };
                    let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(st.color));
                    FillRect(hdc, &sel, brush);
                    let _ = DeleteObject(brush.into());
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Shows the selection overlay over the primary monitor; returns the chosen
/// rectangle in screen pixels, or None if cancelled.
pub fn select(color: u32) -> Result<Option<Region>, Box<dyn std::error::Error>> {
    unsafe {
        ST.set(State { color, ..State::default() });
        let hinst = GetModuleHandleW(None)?;
        let class = w!("GameTranslatorRegionSelect");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_CROSS)?,
            ..Default::default()
        };
        RegisterClassW(&wc); // already-registered on later calls is fine

        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            class,
            w!("Select capture region"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            sw,
            sh,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 110, LWA_ALPHA)?;
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        while !ST.get().done && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(ST.get().result.map(|(x, y, w, h)| Region {
            x: x.max(0) as u32,
            y: y.max(0) as u32,
            w: w as u32,
            h: h as u32,
        }))
    }
}
