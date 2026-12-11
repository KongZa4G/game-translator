//! Popup cards: one small always-on-top window per word, stacked inside the user's chosen area.
//! Newest cards take the first slot and push older ones down; the oldest are dropped when the
//! area is full. Each card fades after a few seconds, brightens on hover, and has two buttons
//! (close, mark as known).
use crate::region::Region;
use crate::vocab::Entry;
use std::cell::{Cell, RefCell};
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Overall size of the popups (1.0 = the original size).
const SCALE: f32 = 0.8;

fn s(px: i32) -> i32 {
    (px as f32 * SCALE).round() as i32
}

const DEFAULT_WIDTH: i32 = 440;
const DEFAULT_HEIGHT: i32 = 640;
const MARGIN: i32 = 24; // distance from the screen edge for the default spot
const MIN_WIDTH: i32 = 240;
const MIN_HEIGHT: i32 = 120;
const GAP: i32 = 8; // between stacked cards

// Timeline per card, measured from the last time it was shown or hovered.
const HOLD_MS: u128 = 5_000; // fully bright
const FADE_MS: u128 = 1_000; // then fades to DIM_ALPHA over this long
const GONE_MS: u128 = 10_000; // then disappears
const SLOW_HOLD_MS: u128 = 20_000; // sentence cards: longer, there is more to read
const SLOW_GONE_MS: u128 = 40_000;
const FULL_ALPHA: u8 = 238;
const DIM_ALPHA: u8 = 85;
const TICK_MS: u32 = 100;
const TIMER_TICK: usize = 1;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

// Colors are BGR. Deliberately not near-white, so a later capture never reads a card as subtitles.
const BG: u32 = 0x0020_1c18;
const ACCENT: u32 = 0x0078_dcff; // warm yellow (word)
const THAI: u32 = 0x00ff_dc6e; // light blue (Thai meaning)
const GREY: u32 = 0x00a0_9a94;
const BTN_HOVER_BG: u32 = 0x0042_3a34;

#[derive(Clone)]
enum Body {
    Status(String),
    Word(Entry),
    /// "+N more": the words of a batch that did not fit. Clicking it shows them.
    More(usize),
    /// A whole translated sentence (Ctrl+X).
    Sentence { original: String, thai: String },
}

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Close,
    Known,
    More,
}

#[derive(Clone)]
struct Card {
    hwnd: HWND,
    body: Body,
    slow: bool, // sentence cards stay longer so there is time to read them
    width: i32,
    height: i32,
    close: RECT,
    known: RECT,
    hover: Option<Btn>,
    tracking: bool,
    active_since: Instant,
    alpha: u8,
    temp_hidden: bool,
}

/// Something the user did in a card that the rest of the app has to act on.
pub enum Action {
    Known { key: String, display: String },
}

#[derive(Default)]
struct Manager {
    cards: Vec<Card>, // top to bottom; a "+N more" card is always last
    actions: Vec<Action>,
    pending: Vec<Entry>, // words that did not fit, shown when "+N more" is clicked
}

thread_local! {
    static M: RefCell<Manager> = RefCell::new(Manager::default());
    static AREA: Cell<Option<Region>> = Cell::new(None);
}

fn with_card<R>(hwnd: HWND, f: impl FnOnce(&mut Card) -> R) -> Option<R> {
    M.with_borrow_mut(|m| m.cards.iter_mut().find(|c| c.hwnd == hwnd).map(f))
}

// ---------------------------------------------------------------- layout

struct Fonts {
    word: HFONT,
    pos: HFONT,
    thai: HFONT,
    def: HFONT,
    btn: HFONT,
}

impl Fonts {
    fn new() -> Self {
        let mk = |px: i32, weight: i32| unsafe {
            CreateFontW(
                -s(px), 0, 0, 0, weight, 0, 0, 0,
                FONT_CHARSET(1), // DEFAULT_CHARSET
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(5), // CLEARTYPE_QUALITY
                0,
                w!("Leelawadee UI"),
            )
        };
        Self { word: mk(24, 700), pos: mk(16, 400), thai: mk(26, 400), def: mk(15, 400), btn: mk(14, 400) }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [self.word, self.pos, self.thai, self.def, self.btn] {
                let _ = DeleteObject(f.into());
            }
        }
    }
}

enum Item {
    Text { text: String, font: HFONT, color: u32, rect: RECT, flags: DRAW_TEXT_FORMAT },
    Eye { rect: RECT },
    Close { rect: RECT },
    Known { rect: RECT },
}

struct Laid {
    items: Vec<Item>,
    height: i32,
    close: RECT,
    known: RECT,
}

fn flags(extra: DRAW_TEXT_FORMAT) -> DRAW_TEXT_FORMAT {
    DT_LEFT | DT_NOPREFIX | extra
}

/// Returns (width, height) of the text when drawn.
unsafe fn measure(hdc: HDC, font: HFONT, text: &str, width: i32, wrap: bool, max_h: i32) -> (i32, i32) {
    unsafe {
        let old = SelectObject(hdc, font.into());
        let mut rc = RECT { left: 0, top: 0, right: width, bottom: 0 };
        let mut buf: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(hdc, &mut buf, &mut rc, flags(DT_CALCRECT | if wrap { DT_WORDBREAK } else { DT_SINGLELINE }));
        SelectObject(hdc, old);
        let h = rc.bottom - rc.top;
        (rc.right - rc.left, if max_h > 0 { h.min(max_h) } else { h })
    }
}

unsafe fn layout(hdc: HDC, f: &Fonts, body: &Body, width: i32) -> Laid {
    unsafe {
        let pad_x = s(14);
        let pad_y = s(11);
        let inner = width - pad_x * 2;
        let csz = s(18); // close button
        let mut items: Vec<Item> = Vec::new();
        let mut y = pad_y;

        let wrap_text = |items: &mut Vec<Item>, y: &mut i32, t: String, font: HFONT, color: u32, w: i32, cap: i32| {
            let (_, h) = measure(hdc, font, &t, w, true, cap);
            items.push(Item::Text {
                text: t,
                font,
                color,
                rect: RECT { left: pad_x, top: *y, right: pad_x + w, bottom: *y + h },
                flags: flags(DT_WORDBREAK | DT_END_ELLIPSIS),
            });
            *y += h;
        };

        match body {
            Body::Status(_) | Body::More(_) => {
                let (t, color) = match body {
                    Body::More(n) => (format!("+{n} more  \u{203a}  click to show"), ACCENT),
                    Body::Status(t) => (t.clone(), GREY),
                    _ => unreachable!(),
                };
                let tw = inner - csz - s(8);
                let (_, th) = measure(hdc, f.thai, &t, tw, true, 0);
                let row = th.max(csz);
                let cy = y + row / 2;
                items.push(Item::Text {
                    text: t,
                    font: f.thai,
                    color,
                    rect: RECT { left: pad_x, top: cy - th / 2, right: pad_x + tw, bottom: cy + th / 2 },
                    flags: flags(DT_WORDBREAK | DT_END_ELLIPSIS),
                });
                let close = RECT { left: width - pad_x - csz, top: cy - csz / 2, right: width - pad_x, bottom: cy + csz / 2 };
                items.push(Item::Close { rect: close });
                Laid { items, height: y + row + pad_y, close, known: RECT::default() }
            }
            Body::Sentence { original, thai } => {
                let head = "Sentence";
                let (_, head_h) = measure(hdc, f.word, head, inner, false, 0);
                let row = head_h.max(csz);
                let cy = y + row / 2;
                let close = RECT { left: width - pad_x - csz, top: cy - csz / 2, right: width - pad_x, bottom: cy + csz / 2 };
                items.push(Item::Text {
                    text: head.to_string(),
                    font: f.word,
                    color: ACCENT,
                    rect: RECT { left: pad_x, top: cy - head_h / 2, right: close.left - s(8), bottom: cy + head_h / 2 },
                    flags: flags(DT_SINGLELINE | DT_END_ELLIPSIS),
                });
                items.push(Item::Close { rect: close });
                y += row;
                let (_, _, _, ah) = area_rect();
                let cap = (ah - s(150)).max(s(90));
                wrap_text(&mut items, &mut y, thai.clone(), f.thai, THAI, inner, cap);
                y += s(4);
                wrap_text(&mut items, &mut y, original.clone(), f.def, GREY, inner, s(15) * 3 + s(6));
                Laid { items, height: y + pad_y, close, known: RECT::default() }
            }
            Body::Word(e) => {
                let head = if e.pos.is_empty() { e.word.clone() } else { format!("{}  ({})", e.word, e.pos) };
                let count = e.views.to_string();
                let (cw, ch) = measure(hdc, f.pos, &count, inner, false, 0);
                let (icon_w, icon_h) = (s(17), s(10));
                let eye_block = icon_w + s(5) + cw;
                let (_, head_h) = measure(hdc, f.word, &head, inner, false, 0);
                let row = head_h.max(csz);
                let cy = y + row / 2;

                let close = RECT { left: width - pad_x - csz, top: cy - csz / 2, right: width - pad_x, bottom: cy + csz / 2 };
                let eye_right = close.left - s(8);
                items.push(Item::Text {
                    text: head,
                    font: f.word,
                    color: ACCENT,
                    rect: RECT { left: pad_x, top: cy - head_h / 2, right: eye_right - eye_block - s(10), bottom: cy + head_h / 2 },
                    flags: flags(DT_SINGLELINE | DT_END_ELLIPSIS),
                });
                items.push(Item::Text {
                    text: count,
                    font: f.pos,
                    color: GREY,
                    rect: RECT { left: eye_right - cw, top: cy - ch / 2, right: eye_right, bottom: cy + ch / 2 + 2 },
                    flags: flags(DT_SINGLELINE),
                });
                items.push(Item::Eye {
                    rect: RECT { left: eye_right - eye_block, top: cy - icon_h / 2, right: eye_right - eye_block + icon_w, bottom: cy + icon_h / 2 },
                });
                items.push(Item::Close { rect: close });
                y += row;

                wrap_text(&mut items, &mut y, e.thai.clone(), f.thai, THAI, inner, 0);
                if !e.definition.is_empty() {
                    wrap_text(&mut items, &mut y, e.definition.clone(), f.def, GREY, inner, s(15) * 3 + s(6));
                }

                // Bottom row: [check  Mark as known]
                y += s(7);
                let bh = s(22);
                let label = "Mark as known";
                let (lw, _) = measure(hdc, f.btn, label, inner, false, 0);
                let icon = s(11);
                let bw = s(9) + icon + s(6) + lw + s(9);
                let known = RECT { left: pad_x, top: y, right: pad_x + bw, bottom: y + bh };
                items.push(Item::Known { rect: known });
                items.push(Item::Text {
                    text: label.to_string(),
                    font: f.btn,
                    color: GREY,
                    rect: RECT { left: known.left + s(9) + icon + s(6), top: y, right: known.right, bottom: y + bh },
                    flags: flags(DT_SINGLELINE | DT_VCENTER),
                });
                y += bh;
                Laid { items, height: y + pad_y, close, known }
            }
        }
    }
}

// ---------------------------------------------------------------- drawing

unsafe fn pen_lines(hdc: HDC, color: u32, width: i32, pts: &[(i32, i32)]) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width, COLORREF(color));
        let old = SelectObject(hdc, pen.into());
        if let Some(&(x, y)) = pts.first() {
            let _ = MoveToEx(hdc, x, y, None);
            for &(x, y) in &pts[1..] {
                let _ = LineTo(hdc, x, y);
            }
        }
        SelectObject(hdc, old);
        let _ = DeleteObject(pen.into());
    }
}

unsafe fn fill(hdc: HDC, r: RECT, color: u32) {
    unsafe {
        let b = CreateSolidBrush(COLORREF(color));
        FillRect(hdc, &r, b);
        let _ = DeleteObject(b.into());
    }
}

unsafe fn draw_eye(hdc: HDC, r: RECT, color: u32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, COLORREF(color));
        let old_pen = SelectObject(hdc, pen.into());
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let _ = Ellipse(hdc, r.left, r.top, r.right, r.bottom); // eye outline
        let brush = CreateSolidBrush(COLORREF(color));
        SelectObject(hdc, brush.into());
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let rad = ((r.bottom - r.top) / 4).max(2);
        let _ = Ellipse(hdc, cx - rad, cy - rad, cx + rad + 1, cy + rad + 1); // pupil
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let card = M.with_borrow(|m| m.cards.iter().find(|c| c.hwnd == hwnd).cloned());
        if let Some(card) = card {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            fill(hdc, rc, if card.hover == Some(Btn::More) { BTN_HOVER_BG } else { BG });
            fill(hdc, RECT { left: 0, top: 0, right: s(4).max(3), bottom: rc.bottom }, ACCENT);

            let fonts = Fonts::new();
            let laid = layout(hdc, &fonts, &card.body, card.width);
            SetBkMode(hdc, TRANSPARENT);
            for it in laid.items {
                match it {
                    Item::Text { text, font, color, mut rect, flags } => {
                        SelectObject(hdc, font.into());
                        SetTextColor(hdc, COLORREF(color));
                        let mut buf: Vec<u16> = text.encode_utf16().collect();
                        DrawTextW(hdc, &mut buf, &mut rect, flags);
                    }
                    Item::Eye { rect } => draw_eye(hdc, rect, GREY),
                    Item::Close { rect } => {
                        let hot = card.hover == Some(Btn::Close);
                        if hot {
                            fill(hdc, rect, BTN_HOVER_BG);
                        }
                        let i = s(5);
                        let c = if hot { ACCENT } else { GREY };
                        pen_lines(hdc, c, 2, &[(rect.left + i, rect.top + i), (rect.right - i, rect.bottom - i)]);
                        pen_lines(hdc, c, 2, &[(rect.right - i, rect.top + i), (rect.left + i, rect.bottom - i)]);
                    }
                    Item::Known { rect } => {
                        let hot = card.hover == Some(Btn::Known);
                        let c = if hot { ACCENT } else { GREY };
                        if hot {
                            fill(hdc, rect, BTN_HOVER_BG);
                        }
                        // border
                        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                        let pen = CreatePen(PS_SOLID, 1, COLORREF(c));
                        let old_pen = SelectObject(hdc, pen.into());
                        let _ = Rectangle(hdc, rect.left, rect.top, rect.right, rect.bottom);
                        SelectObject(hdc, old_pen);
                        SelectObject(hdc, old_brush);
                        let _ = DeleteObject(pen.into());
                        // check mark
                        let (ix, iy, isz) = (rect.left + s(9), (rect.top + rect.bottom) / 2 - s(5), s(11));
                        pen_lines(
                            hdc,
                            c,
                            2,
                            &[(ix, iy + isz / 2), (ix + isz * 4 / 10, iy + isz - 1), (ix + isz, iy)],
                        );
                    }
                }
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

// ---------------------------------------------------------------- placement

fn screen() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// (x, y, card width, max stack height) of the area the cards live in.
fn area_rect() -> (i32, i32, i32, i32) {
    let (sw, _) = screen();
    match AREA.get() {
        Some(r) => {
            let w = (r.w as i32).clamp(s(MIN_WIDTH), sw);
            (r.x as i32, r.y as i32, w, (r.h as i32).max(s(MIN_HEIGHT)))
        }
        None => {
            let w = s(DEFAULT_WIDTH);
            (sw - w - MARGIN, MARGIN, w, s(DEFAULT_HEIGHT))
        }
    }
}

/// Stacks the cards from the first slot downward inside the area. Cards that no longer fit
/// (the oldest, at the bottom) are removed; a "+N more" card (always last) keeps its own space.
/// Returns the cards that were dropped (their windows are already destroyed).
fn relayout() -> Vec<Card> {
    let (sw, sh) = screen();
    let (ax, ay, _, ah) = area_rect();
    let (moves, evicted) = M.with_borrow_mut(|m| {
        let mut all = std::mem::take(&mut m.cards);
        let more = if all.last().is_some_and(|c| matches!(c.body, Body::More(_))) { all.pop() } else { None };
        let limit = ay + ah - more.as_ref().map_or(0, |c| c.height + s(GAP));
        let mut y = ay;
        let mut moves = Vec::new();
        let mut evicted = Vec::new();
        let mut keep: Vec<Card> = Vec::new();
        let mut full = false;
        for c in all {
            // The first card is always kept, even if the area is smaller than one card.
            if !full && (y + c.height <= limit || keep.is_empty()) {
                moves.push((c.hwnd, ax, y, c.width, c.height, c.temp_hidden));
                y += c.height + s(GAP);
                keep.push(c);
            } else {
                full = true; // everything below a card that didn't fit goes too
                evicted.push(c);
            }
        }
        if let Some(c) = more {
            moves.push((c.hwnd, ax, y, c.width, c.height, c.temp_hidden));
            keep.push(c);
        }
        m.cards = keep;
        (moves, evicted)
    });
    unsafe {
        for c in &evicted {
            let _ = KillTimer(Some(c.hwnd), TIMER_TICK);
            let _ = DestroyWindow(c.hwnd);
        }
        for (hwnd, x, y, w, h, temp_hidden) in moves {
            let x = x.clamp(0, (sw - w).max(0));
            let y = y.clamp(0, (sh - h).max(0)); // never off the bottom of the screen
            let vis = if temp_hidden { SWP_NOACTIVATE } else { SWP_NOACTIVATE | SWP_SHOWWINDOW };
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, vis);
        }
    }
    evicted
}

fn destroy(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_TICK);
        let _ = DestroyWindow(hwnd);
    }
}

fn close_card(hwnd: HWND) {
    M.with_borrow_mut(|m| {
        // Closing the "+N more" card forgets the words behind it.
        if m.cards.iter().any(|c| c.hwnd == hwnd && matches!(c.body, Body::More(_))) {
            m.pending.clear();
        }
        m.cards.retain(|c| c.hwnd != hwnd);
    });
    destroy(hwnd);
    relayout();
}

/// Removes every card whose body matches.
fn remove_where(pred: impl Fn(&Body) -> bool) {
    let gone: Vec<HWND> = M.with_borrow_mut(|m| {
        let (gone, keep): (Vec<Card>, Vec<Card>) = std::mem::take(&mut m.cards).into_iter().partition(|c| pred(&c.body));
        m.cards = keep;
        gone.into_iter().map(|c| c.hwnd).collect()
    });
    for h in gone {
        destroy(h);
    }
}

fn word_entry(c: &Card) -> Option<Entry> {
    match &c.body {
        Body::Word(e) => Some(e.clone()),
        _ => None,
    }
}

/// One card per word. They take the first slots; older cards move down. Words that don't fit
/// are kept behind a "+N more" card.
fn show_entries_impl(entries: Vec<Entry>) {
    remove_where(|b| matches!(b, Body::Status(_) | Body::More(_)));
    M.with_borrow_mut(|m| m.pending.clear());

    // A word that is already showing isn't added twice: its old card is dropped and the word
    // is re-added at the first slot (fresh timer, current view count).
    remove_where(|b| matches!(b, Body::Word(e) if entries.iter().any(|n| n.key == e.key || n.word == e.word)));

    let new: Vec<Card> = entries.into_iter().filter_map(|e| create_card(Body::Word(e))).collect();
    let new_hwnds: Vec<HWND> = new.iter().map(|c| c.hwnd).collect();
    M.with_borrow_mut(|m| {
        for (i, c) in new.into_iter().enumerate() {
            m.cards.insert(i, c);
        }
    });
    let mut pending: Vec<Entry> =
        relayout().iter().filter(|c| new_hwnds.contains(&c.hwnd)).filter_map(word_entry).collect();
    if pending.is_empty() {
        return;
    }

    // Some of this batch didn't fit: add the "+N more" card, which takes its own space (this can
    // push out one more word, which then goes first in the queue).
    let Some(more) = create_card(Body::More(pending.len())) else { return };
    let more_hwnd = more.hwnd;
    M.with_borrow_mut(|m| m.cards.push(more));
    let mut first: Vec<Entry> =
        relayout().iter().filter(|c| new_hwnds.contains(&c.hwnd)).filter_map(word_entry).collect();
    first.append(&mut pending);
    let n = first.len();
    with_card(more_hwnd, |c| c.body = Body::More(n));
    unsafe {
        let _ = InvalidateRect(Some(more_hwnd), None, false);
    }
    M.with_borrow_mut(|m| m.pending = first);
}

/// The "+N more" card was clicked: replace the cards with the words that didn't fit.
fn show_more() {
    let pending = M.with_borrow_mut(|m| std::mem::take(&mut m.pending));
    remove_where(|b| matches!(b, Body::Word(_) | Body::More(_) | Body::Status(_)));
    if !pending.is_empty() {
        show_entries_impl(pending);
    }
}

fn create_card(body: Body) -> Option<Card> {
    let (_, _, width, _) = area_rect();
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("GameTranslatorCard"),
            PCWSTR::null(),
            WS_POPUP,
            0, 0, width, 50,
            None, None, Some(hinst.into()), None,
        )
        .ok()?;
        let hdc = GetDC(Some(hwnd));
        let fonts = Fonts::new();
        let laid = layout(hdc, &fonts, &body, width);
        ReleaseDC(Some(hwnd), hdc);
        set_alpha(hwnd, FULL_ALPHA);
        SetTimer(Some(hwnd), TIMER_TICK, TICK_MS, None);
        Some(Card {
            hwnd,
            slow: matches!(body, Body::Sentence { .. }),
            body,
            width,
            height: laid.height,
            close: laid.close,
            known: laid.known,
            hover: None,
            tracking: false,
            active_since: Instant::now(),
            alpha: FULL_ALPHA,
            temp_hidden: false,
        })
    }
}

// ---------------------------------------------------------------- window procedure

fn hit(card: &Card, x: i32, y: i32) -> Option<Btn> {
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if inside(&card.close) {
        Some(Btn::Close)
    } else if matches!(card.body, Body::More(_)) {
        Some(Btn::More) // the whole card is the button
    } else if matches!(card.body, Body::Word(_)) && inside(&card.known) {
        Some(Btn::Known)
    } else {
        None
    }
}

fn pos(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32)
}

unsafe fn set_alpha(hwnd: HWND, alpha: u8) {
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
    }
}

/// Every TICK_MS: hovering keeps a card alive; otherwise it fades and then goes away.
unsafe fn tick(hwnd: HWND) {
    unsafe {
        let mut pt = POINT::default();
        let mut rc = RECT::default();
        let inside = IsWindowVisible(hwnd).as_bool()
            && GetCursorPos(&mut pt).is_ok()
            && GetWindowRect(hwnd, &mut rc).is_ok()
            && pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom;

        enum Next {
            Gone,
            Alpha(u8),
            Keep,
        }
        let next = with_card(hwnd, |c| {
            if inside {
                c.active_since = Instant::now();
            }
            let el = c.active_since.elapsed().as_millis();
            let (hold, gone) = if c.slow { (SLOW_HOLD_MS, SLOW_GONE_MS) } else { (HOLD_MS, GONE_MS) };
            if el >= gone {
                return Next::Gone;
            }
            let a = if el < hold {
                FULL_ALPHA
            } else if el < hold + FADE_MS {
                let t = (el - hold) as f32 / FADE_MS as f32;
                (FULL_ALPHA as f32 + (DIM_ALPHA as f32 - FULL_ALPHA as f32) * t) as u8
            } else {
                DIM_ALPHA
            };
            if a != c.alpha {
                c.alpha = a;
                Next::Alpha(a)
            } else {
                Next::Keep
            }
        });
        match next {
            Some(Next::Gone) => close_card(hwnd),
            Some(Next::Alpha(a)) => set_alpha(hwnd, a),
            _ => {}
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_TIMER if wp.0 == TIMER_TICK => {
                tick(hwnd);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(3), // MA_NOACTIVATE: clicking a card never steals focus from the game
            WM_MOUSEMOVE => {
                let (x, y) = pos(lp);
                let changed = with_card(hwnd, |c| {
                    c.active_since = Instant::now();
                    let h = hit(c, x, y);
                    let need_track = !c.tracking;
                    c.tracking = true;
                    let changed = h != c.hover;
                    c.hover = h;
                    (changed, need_track)
                });
                if let Some((changed, need_track)) = changed {
                    if need_track {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    if changed {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE_MSG => {
                with_card(hwnd, |c| {
                    c.hover = None;
                    c.tracking = false;
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let hand = with_card(hwnd, |c| c.hover.is_some()).unwrap_or(false);
                if hand {
                    SetCursor(LoadCursorW(None, IDC_HAND).ok());
                    LRESULT(1)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_LBUTTONUP => {
                let (x, y) = pos(lp);
                let clicked = with_card(hwnd, |c| {
                    hit(c, x, y).map(|b| {
                        let who = match &c.body {
                            Body::Word(e) => Some((e.key.clone(), e.word.clone())),
                            _ => None,
                        };
                        (b, who)
                    })
                })
                .flatten();
                match clicked {
                    Some((Btn::Close, _)) => close_card(hwnd),
                    Some((Btn::More, _)) => show_more(),
                    Some((Btn::Known, Some((key, display)))) => {
                        M.with_borrow_mut(|m| m.actions.push(Action::Known { key, display }));
                        close_card(hwnd);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

// ---------------------------------------------------------------- public API

pub struct Overlay;

const PLACEMENT_FILE: &str = "popup.txt";

impl Overlay {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: w!("GameTranslatorCard"),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&wc);
        }
        AREA.set(crate::region::load_named(PLACEMENT_FILE));
        Ok(Self)
    }

    /// Saves where the popups should appear (the rectangle the user dragged) and clears what's showing.
    pub fn set_placement(&self, r: Region) {
        self.clear_all();
        AREA.set(Some(r));
        let _ = crate::region::save_named(PLACEMENT_FILE, &r);
    }

    /// Uses an area for this run only (demo/testing).
    pub fn set_placement_temporary(&self, r: Region) {
        AREA.set(Some(r));
    }

    pub fn clear_all(&self) {
        M.with_borrow_mut(|m| m.pending.clear());
        remove_where(|_| true);
    }

    /// Actions from the card buttons (e.g. "mark as known") for the main loop to carry out.
    pub fn take_actions(&self) -> Vec<Action> {
        M.with_borrow_mut(|m| std::mem::take(&mut m.actions))
    }

    /// Hides the cards that overlap `region` (or all of them when None = whole screen), so they
    /// can't cover the text being captured. Call `restore` afterwards.
    pub fn hide_overlapping(&self, region: Option<Region>) {
        let cards: Vec<HWND> = M.with_borrow(|m| m.cards.iter().map(|c| c.hwnd).collect());
        for h in cards {
            unsafe {
                let mut rc = RECT::default();
                if GetWindowRect(h, &mut rc).is_err() {
                    continue;
                }
                let overlaps = match region {
                    None => true,
                    Some(r) => {
                        rc.left < (r.x + r.w) as i32 && rc.right > r.x as i32 && rc.top < (r.y + r.h) as i32 && rc.bottom > r.y as i32
                    }
                };
                if overlaps {
                    with_card(h, |c| c.temp_hidden = true);
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
        }
    }

    pub fn restore(&self) {
        let cards: Vec<HWND> = M.with_borrow(|m| m.cards.iter().filter(|c| c.temp_hidden).map(|c| c.hwnd).collect());
        for h in cards {
            with_card(h, |c| c.temp_hidden = false);
            unsafe {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
        }
    }

    /// A small message card ("Translating…", errors) in the first slot.
    pub fn show_status(&self, text: &str) {
        remove_where(|b| matches!(b, Body::Status(_)));
        if let Some(card) = create_card(Body::Status(text.to_string())) {
            M.with_borrow_mut(|m| m.cards.insert(0, card));
            relayout();
        }
    }

    /// One card per word. They take the first slots; older cards move down.
    pub fn show_entries(&self, entries: Vec<Entry>) {
        if entries.is_empty() {
            self.show_status("No uncommon words found");
            return;
        }
        show_entries_impl(entries);
    }

    /// A translated sentence in the first slot.
    pub fn show_sentence(&self, original: &str, thai: &str) {
        remove_where(|b| matches!(b, Body::Status(_)));
        if let Some(card) = create_card(Body::Sentence { original: original.to_string(), thai: thai.to_string() }) {
            M.with_borrow_mut(|m| m.cards.insert(0, card));
            relayout();
        }
    }
}
