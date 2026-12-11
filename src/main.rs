// Release builds run without a console window; messages go to game-translator.log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use image::imageops;
use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MSG, MessageBoxW,
    SetProcessDPIAware, TranslateMessage, WM_HOTKEY,
};
use xcap::Monitor;

mod app;
macro_rules! log {
    ($($a:tt)*) => { $crate::app::log(&format!($($a)*)) };
}
mod input;
mod ocr;
mod overlay;
mod region;
mod tray;
mod vocab;

const HK_CAPTURE: i32 = 1;
pub const HK_SELECT: i32 = 2;
pub const HK_POPUP: i32 = 3;
const HK_LEARN: i32 = 5; // Ctrl+N: type a word to remember + translate
const HK_SENTENCE: i32 = 6; // Ctrl+X: drag a box, translate the whole sentence
const HK_MODE: i32 = 4; // Ctrl+Alt+G: the only key always registered; toggles game mode

// Selection colors (BGR) so the two drag-selects look different.
const REGION_COLOR: u32 = 0x00ff_a050; // blue: where to read text
const POPUP_COLOR: u32 = 0x0050_dc78; // green: where the popup appears
const SENTENCE_COLOR: u32 = 0x0032_96ff; // orange: a sentence to translate once

fn grab() -> Result<image::RgbaImage, Box<dyn std::error::Error>> {
    let monitor = Monitor::all()?
        .into_iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .ok_or("no primary monitor")?;
    Ok(monitor.capture_image()?)
}

fn capture(
    ocr: &ocr::Ocr,
    vocab: &mut vocab::Vocab,
    overlay: &overlay::Overlay,
    region: Option<region::Region>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Popups sitting over the text being read would end up in the capture: hide them briefly.
    overlay.hide_overlapping(region);
    std::thread::sleep(std::time::Duration::from_millis(40));
    let t = Instant::now();
    let full = grab();
    overlay.restore();
    let full = full?;
    let t_cap = t.elapsed();

    let img = match region {
        Some(r) if r.x + r.w <= full.width() && r.y + r.h <= full.height() => {
            imageops::crop_imm(&full, r.x, r.y, r.w, r.h).to_image()
        }
        Some(_) => {
            log!("saved region is outside the screen; using full screen (re-select with Ctrl+Shift+T)");
            full
        }
        None => full,
    };

    if std::env::var_os("SAVE_CAPTURE").is_some() {
        std::fs::create_dir_all(app::path("captures"))?;
        img.save(app::path("captures/last.png"))?;
    }

    let t2 = Instant::now();
    let lines = ocr.read_white_text(&img, 190)?;
    log!(
        "--- {}x{} | capture {:?} | ocr {:?} | {} lines",
        img.width(),
        img.height(),
        t_cap,
        t2.elapsed(),
        lines.len()
    );
    for l in &lines {
        log!("{l}");
    }

    let t3 = Instant::now();
    let candidates = vocab.uncommon_words(&lines);
    if candidates.is_empty() {
        overlay.show_status("No uncommon words found");
        return Ok(());
    }
    overlay.show_status("Translating…");
    let entries = vocab.resolve(&candidates);
    log!("words ({} candidates, lookup {:?}):", candidates.len(), t3.elapsed());
    for e in &entries {
        log!("  {} ({}) = {}   [{}]", e.word, e.pos, e.thai, e.definition);
    }
    overlay.show_entries(entries);
    Ok(())
}

fn letters(lines: &[String]) -> usize {
    lines.iter().flat_map(|l| l.chars()).filter(|c| c.is_alphabetic()).count()
}

/// Ctrl+X: drag a box (not saved), read the text in it and show the whole sentence in Thai.
fn sentence(ocr: &ocr::Ocr, vocab: &vocab::Vocab, overlay: &overlay::Overlay) -> Result<(), Box<dyn std::error::Error>> {
    let Some(r) = region::select(SENTENCE_COLOR)? else {
        log!("Sentence selection cancelled.");
        return Ok(());
    };
    overlay.hide_overlapping(Some(r));
    std::thread::sleep(std::time::Duration::from_millis(150)); // let the selection overlay disappear
    let full = grab();
    overlay.restore();
    let full = full?;
    let (x, y) = (r.x.min(full.width().saturating_sub(1)), r.y.min(full.height().saturating_sub(1)));
    let img = imageops::crop_imm(&full, x, y, r.w.min(full.width() - x), r.h.min(full.height() - y)).to_image();

    // Game subtitles are white; anything else (dark text, colored text) falls back to a plain read.
    let mut lines = ocr.read_white_text(&img, 190)?;
    if letters(&lines) < 8 {
        let plain = ocr.read(&img)?;
        if letters(&plain) > letters(&lines) {
            lines = plain;
        }
    }
    let text = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    if letters(&lines) == 0 {
        overlay.show_status("No text found in that box");
        return Ok(());
    }
    log!("sentence: {text}");
    overlay.show_status("Translating…");
    match vocab.translate_text(&text) {
        Ok(thai) => {
            log!("  = {thai}");
            overlay.show_sentence(&text, &thai);
        }
        Err(e) => {
            log!("sentence translate failed: {e}");
            overlay.show_status(&format!("Couldn't translate (offline?): {e}"));
        }
    }
    Ok(())
}

/// Ctrl+N: type a word; it is remembered as "not common" (and un-known) and translated.
fn learn_word(vocab: &mut vocab::Vocab, overlay: &overlay::Overlay) -> Result<(), Box<dyn std::error::Error>> {
    let Some(text) = input::ask()? else { return Ok(()) };
    let mut words: Vec<String> = Vec::new();
    for w in text.split(|c: char| !c.is_ascii_alphabetic()).filter(|w| !w.is_empty()) {
        let w = w.to_ascii_lowercase();
        if !words.contains(&w) {
            words.push(w);
        }
    }
    if words.is_empty() {
        overlay.show_status("Type an English word");
        return Ok(());
    }
    for w in &words {
        vocab.learn(w);
        log!("learned: {w}");
    }
    overlay.show_status("Translating…");
    let entries = vocab.resolve(&words);
    if entries.is_empty() {
        overlay.show_status(&format!("No translation found for \"{}\" (misspelled or offline?)", words.join(" ")));
    } else {
        overlay.show_entries(entries);
    }
    Ok(())
}

/// Carries out what the user clicked in the popup cards.
fn drain_actions(overlay: &overlay::Overlay, vocab: &mut vocab::Vocab) {
    for a in overlay.take_actions() {
        match a {
            overlay::Action::Known { key, display } => {
                vocab.mark_known(&key, &display);
                log!("marked as known: {display}");
            }
        }
    }
}

fn message_box(text: &str, error: bool) {
    let mut t: Vec<u16> = text.encode_utf16().collect();
    t.push(0);
    unsafe {
        MessageBoxW(
            None,
            windows::core::PCWSTR(t.as_ptr()),
            w!("Game Translator"),
            MB_OK | if error { MB_ICONERROR } else { MB_ICONINFORMATION },
        );
    }
}

/// Developer test modes that print to the terminal and exit. Returns true if one ran.
fn test_modes(args: &[String]) -> Result<bool, Box<dyn std::error::Error>> {
    if args.len() != 3 {
        return Ok(false);
    }
    match args[1].as_str() {
        // `--popup-demo 14`: show sample cards for N seconds. Optional env GT_DEMO_AREA="x y w h" uses
        // that area (not saved) so stacking/overflow can be tried without touching popup.txt.
        "--popup-demo" => {
            let overlay = overlay::Overlay::new()?;
            let mut vocab = vocab::Vocab::open()?;
            if let Ok(a) = std::env::var("GT_DEMO_AREA") {
                let v: Vec<u32> = a.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                if v.len() == 4 {
                    overlay.set_placement_temporary(region::Region { x: v[0], y: v[1], w: v[2], h: v[3] });
                }
            }
            let mk = |word: &str, pos: &str, thai: &str, def: &str, views| vocab::Entry {
                key: word.into(), word: word.into(), pos: pos.into(), thai: thai.into(), definition: def.into(), views,
            };
            overlay.show_entries(vec![
                mk("blight", "noun", "โรคใบไหม้ / ทำลาย / ทำให้เสีย", "Any of many plant diseases causing damage to leaves, fruit or other parts.", 12),
                mk("ebbed", "verb", "ลดลง", "To flow back or recede", 1),
                mk("pillar", "noun", "เสา / หลัก / ตอม่อ", "A large post, often used as supporting architecture.", 148),
                mk("array", "noun", "อาร์เรย์ / แถว", "Clothing and ornamentation.", 4),
                mk("tide", "noun", "กระแสน้ำ / น้ำขึ้นน้ำลง", "The periodic change of the sea level.", 7),
            ]);
            let end = Instant::now() + std::time::Duration::from_secs(args[2].parse().unwrap_or(14));
            // GT_DEMO_REPEAT=1: after 3 s show a second batch that repeats "pillar" (plus one new word),
            // to check that a word already on screen moves to the first slot instead of being duplicated.
            let repeat_at = std::env::var_os("GT_DEMO_REPEAT").map(|_| Instant::now() + std::time::Duration::from_secs(3));
            let mut repeated = false;
            let mut msg = MSG::default();
            unsafe {
                while Instant::now() < end {
                    if let Some(t) = repeat_at {
                        if !repeated && Instant::now() >= t {
                            repeated = true;
                            overlay.show_entries(vec![
                                mk("pillar", "noun", "เสา / หลัก / ตอม่อ", "A large post, often used as supporting architecture.", 149),
                                mk("gale", "noun", "พายุ / ลมแรง", "A very strong wind.", 1),
                            ]);
                        }
                    }
                    if windows::Win32::UI::WindowsAndMessaging::PeekMessageW(&mut msg, None, 0, 0, windows::Win32::UI::WindowsAndMessaging::PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                        drain_actions(&overlay, &mut vocab);
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
        }
        // `--translate "A whole sentence"`: the Ctrl+X translation without capture and OCR.
        "--translate" => {
            let vocab = vocab::Vocab::open()?;
            println!("{:?}", vocab.translate_text(&args[2]));
        }
        // `--learn word`: what Ctrl+N does after you type a word (uses and changes words.db).
        "--learn" => {
            let mut vocab = vocab::Vocab::open()?;
            vocab.learn(&args[2].to_ascii_lowercase());
            let words = vocab.uncommon_words(&[args[2].clone()]);
            println!("candidates now: {words:?}");
            for e in vocab.resolve(&words) {
                println!("  {} ({}) = {}   [{}]", e.word, e.pos, e.thai, e.definition);
            }
        }
        // `--text "Some line of dialogue"`: skip capture and OCR.
        "--text" => {
            let mut vocab = vocab::Vocab::open()?;
            let words = vocab.uncommon_words(&[args[2].clone()]);
            println!("candidates: {words:?}");
            for e in vocab.resolve(&words) {
                println!("  {} ({}) = {}   [{}]", e.word, e.pos, e.thai, e.definition);
            }
        }
        // `--file captures/last.png`: OCR a saved image at several thresholds, then look up its words.
        "--file" => {
            let ocr = ocr::Ocr::new()?;
            let mut vocab = vocab::Vocab::open()?;
            let img = image::open(&args[2])?.to_rgba8();
            for th in [170u8, 190, 200, 215] {
                println!("--- white-text threshold {th}");
                for l in ocr.read_white_text(&img, th)? {
                    println!("{l}");
                }
            }
            let lines = ocr.read_white_text(&img, 190)?;
            let words = vocab.uncommon_words(&lines);
            println!("candidates: {words:?}");
            for e in vocab.resolve(&words) {
                println!("  {} ({}) = {}   [{}]", e.word, e.pos, e.thai, e.definition);
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The translate hotkeys, held only while game mode is on so other apps (Photoshop's Ctrl+T) keep them.
fn register_game_keys() -> Result<(), String> {
    unsafe {
        RegisterHotKey(None, HK_CAPTURE, MOD_CONTROL | MOD_NOREPEAT, 'T' as u32)
            .map_err(|e| format!("Ctrl+T is already taken by another program ({e})"))?;
        RegisterHotKey(None, HK_SELECT, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 'T' as u32)
            .map_err(|e| format!("Ctrl+Shift+T is already taken by another program ({e})"))?;
        RegisterHotKey(None, HK_POPUP, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'T' as u32)
            .map_err(|e| format!("Ctrl+Alt+T is already taken by another program ({e})"))?;
        RegisterHotKey(None, HK_LEARN, MOD_CONTROL | MOD_NOREPEAT, 'N' as u32)
            .map_err(|e| format!("Ctrl+N is already taken by another program ({e})"))?;
        RegisterHotKey(None, HK_SENTENCE, MOD_CONTROL | MOD_NOREPEAT, 'X' as u32)
            .map_err(|e| format!("Ctrl+X is already taken by another program ({e})"))?;
    }
    Ok(())
}

fn unregister_game_keys() {
    unsafe {
        let _ = UnregisterHotKey(None, HK_CAPTURE);
        let _ = UnregisterHotKey(None, HK_SELECT);
        let _ = UnregisterHotKey(None, HK_POPUP);
        let _ = UnregisterHotKey(None, HK_LEARN);
        let _ = UnregisterHotKey(None, HK_SENTENCE);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Real pixels for window/mouse coordinates, so they match the capture.
    unsafe {
        let _ = SetProcessDPIAware();
    }

    let args: Vec<String> = std::env::args().collect();
    if test_modes(&args)? {
        return Ok(());
    }

    // Only one copy at a time (two would fight over the hotkeys).
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\GameTranslatorSingleton"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            message_box("Game Translator is already running (see the tray icon).", false);
            return Ok(());
        }
    }

    app::reset_log();
    let ocr = ocr::Ocr::new()?;
    let mut vocab = vocab::Vocab::open()?;
    let overlay = overlay::Overlay::new()?;
    let _tray = tray::Tray::new()?;

    let mut region = region::load();
    unsafe {
        RegisterHotKey(None, HK_MODE, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'G' as u32)
            .map_err(|e| format!("Ctrl+Alt+G is already taken by another program ({e})"))?;
    }
    let mut game_mode = false;
    log!("Ready (game mode OFF).  Ctrl+Alt+G = toggle game mode.  In game mode: Ctrl+T = translate   Ctrl+N = add a word   Ctrl+X = translate a sentence   Ctrl+Shift+T = select capture region   Ctrl+Alt+T = set popup position   tray icon > Quit");
    match region {
        Some(r) => log!("Region: x={} y={} {}x{}", r.x, r.y, r.w, r.h),
        None => log!("No region saved: using the full screen."),
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message != WM_HOTKEY {
                // Window messages (tray icon, popup cards and their buttons).
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                drain_actions(&overlay, &mut vocab);
                continue;
            }
            match msg.wParam.0 as i32 {
                HK_MODE => {
                    if game_mode {
                        unregister_game_keys();
                        game_mode = false;
                        overlay.show_status("Game mode OFF");
                    } else {
                        match register_game_keys() {
                            Ok(()) => {
                                game_mode = true;
                                overlay.show_status("Game mode ON  (Ctrl+T words · Ctrl+N add word · Ctrl+X sentence)");
                            }
                            Err(e) => {
                                unregister_game_keys();
                                log!("game mode failed: {e}");
                                overlay.show_status(&format!("Game mode failed: {e}"));
                            }
                        }
                    }
                    log!("Game mode {}", if game_mode { "ON" } else { "OFF" });
                }
                HK_CAPTURE => {
                    if let Err(e) = capture(&ocr, &mut vocab, &overlay, region) {
                        log!("capture failed: {e}");
                        overlay.show_status(&format!("Error: {e}"));
                    }
                }
                HK_LEARN => {
                    if let Err(e) = learn_word(&mut vocab, &overlay) {
                        log!("add word failed: {e}");
                        overlay.show_status(&format!("Error: {e}"));
                    }
                }
                HK_SENTENCE => {
                    if let Err(e) = sentence(&ocr, &vocab, &overlay) {
                        log!("sentence failed: {e}");
                        overlay.show_status(&format!("Error: {e}"));
                    }
                }
                HK_SELECT => match region::select(REGION_COLOR) {
                    Ok(Some(r)) => {
                        region = Some(r);
                        let _ = region::save(&r);
                        log!("Region saved: x={} y={} {}x{}", r.x, r.y, r.w, r.h);
                    }
                    Ok(None) => log!("Region selection cancelled."),
                    Err(e) => log!("region select failed: {e}"),
                },
                HK_POPUP => match region::select(POPUP_COLOR) {
                    Ok(Some(r)) => {
                        overlay.set_placement(r);
                        log!("Popup position saved: x={} y={} {}x{}", r.x, r.y, r.w, r.h);
                        overlay.show_entries(vec![vocab::Entry {
                            key: "sample".into(),
                            word: "sample".into(),
                            pos: "noun".into(),
                            definition: "The popup will appear here.".into(),
                            thai: "ตัวอย่าง / ทดสอบ".into(),
                            views: 3,
                        }]);
                    }
                    Ok(None) => log!("Popup position cancelled."),
                    Err(e) => log!("popup position failed: {e}"),
                },
                _ => {}
            }
        }
        unregister_game_keys();
        let _ = UnregisterHotKey(None, HK_MODE);
    }
    log!("Quit.");
    Ok(())
}

fn main() {
    // Lets `--text` / `--file` print to the terminal you launched from, even in the release build.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if let Err(e) = run() {
        app::log(&format!("fatal: {e}"));
        message_box(&format!("Game Translator could not start:\n\n{e}"), true);
    }
}
