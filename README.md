# Game Translator: an English → Thai vocabulary helper for games

Built for practising English while playing *Arknights: Endfield*, but it works on any on-screen
English text. Windows only.

Press a hotkey while playing. It reads the subtitle text on screen (Windows OCR), picks the
uncommon English words, looks up their part of speech + Thai meaning (cached locally), and shows
them in a small popup.

## Using it

Run `dist\game-translator.exe` (no console window; look for the tray icon near the clock).

| Key | What it does |
|---|---|
| **Ctrl+Alt+G** | Turn game mode on/off (a popup confirms). The keys below only work while it is on, so other apps keep Ctrl+T |
| **Ctrl+T** | Read the capture region and show the words |
| **Ctrl+N** | A small box appears: type a word, Enter. The word is remembered as "not common" (and taken off the known list) and translated. Saved in `words.db` |
| **Ctrl+X** | Drag a box around a sentence (orange, not saved). It is read and the whole sentence is translated into one card |
| **Ctrl+Shift+T** | Drag a box around where the text appears (blue). Saved to `region.txt` |
| **Ctrl+Alt+T** | Drag a box for where the popup shows (green). Saved to `popup.txt` |
| Tray icon, right-click | Select region, set popup position, **Quit** |

Popups: **one card per word**. The newest words take the first slot of your popup area and older
cards slide down; when a card closes or fades, the cards below move up.

- **✕** closes that card. **Mark as known** hides the word from now on (saved in `words.db`).
- Each card is bright for 5 s, dims for 5 s, then disappears. Hover a card to keep it bright.
- The eye icon is how many times you have seen that word.
- Buttons need a visible mouse cursor. Cards never take keyboard focus from the game.
- **When the area is full** the oldest card (bottom) is removed to make room. If one capture has
  more words than fit, a **+N more** card appears under them: click it to show the rest (it
  replaces the current cards; closing it forgets them) Cards never leave your area or the screen, and the top card always shows even if
  the area is smaller than one card.
- Cards that overlap the capture region are hidden for a moment while the screen is captured, so
  they can't cover the text being read.

Files live next to the exe: `region.txt`, `popup.txt`, `words.db` (word cache + view counts),
`game-translator.log` (what happened; times are UTC).

## Testing the latest version (every time you change something)

1. **Rebuild + install:** double-click `package.bat` (or run `.\package.bat`).
   It closes the running copy, builds release, and updates `dist\game-translator.exe`.
   First build ~10 min; later ones ~1–3 min.
2. **Start it:** run `dist\game-translator.exe`.
3. **Check it started:** open `dist\game-translator.log`. The first line should be `Ready. ...`.
   If the exe flashes and disappears, read the last line of the log, or you will get an error box.
4. **Test in game:** open a dialogue line, press Ctrl+T.

> The app allows **one copy at a time**. If you see "already running", quit it from the tray icon
> (or `taskkill /F /IM game-translator.exe`) before starting another. Always check you launched
> the *new* exe, not an old shortcut.

## Testing without the game (fast, no keypresses)

Run these from a terminal in the project folder (debug build: `.\build.bat build`):

```
.\target\debug\game-translator.exe --text "The Blight Tide has ebbed awayl"
.\target\debug\game-translator.exe --file captures\last.png
.\target\debug\game-translator.exe --popup-demo 14
```

- `--text` word filter + lookups + cache, no OCR
- `--file` OCR a saved screenshot (tries several text thresholds), then lookups
- `--popup-demo N` shows 5 sample cards for N seconds (stacking, fade, hover, buttons). Set the
  env var `GT_DEMO_AREA="x y w h"` to try a small area and see the "+N more" overflow

To save what the app captures, set `SAVE_CAPTURE=1` before launching; it writes `captures\last.png`.

## Build commands

`build.bat` loads the Visual Studio environment (rustc can't find VS 2026 by itself) then runs cargo:

```
.\build.bat build            debug build (faster to compile, for testing)
.\build.bat build --release  release build (what package.bat does)
```

Plain `cargo` will fail with a linker error (Git's `link.exe` is picked up). Use `build.bat`.

## Tuning (constants in the code; need a rebuild until a config file exists)

| Setting | File | Constant |
|---|---|---|
| How common a word must be to be hidden (lower = more words) | `src/vocab.rs` | `COMMON_RANK` (1000) |
| Thai meanings shown per word | `src/vocab.rs` | `MAX_THAI` (3) |
| Popup size | `src/overlay.rs` | `SCALE` (0.8) |
| Gap between stacked cards | `src/overlay.rs` | `GAP` |
| Fade timing / dimness | `src/overlay.rs` | `HOLD_MS`, `FADE_MS`, `GONE_MS`, `DIM_ALPHA` |
| Text brightness threshold for OCR | `src/main.rs` | `read_white_text(&img, 190)` |
| Hotkeys | `src/main.rs` | `RegisterHotKey(...)` |

## Troubleshooting

- **Nothing happens on Ctrl+T:** is it running (tray icon)? Another program may own the key
  (the log/error box says so at startup).
- **Wrong or missing words:** run `--file` on a saved capture to see the OCR output and thresholds.
- **A word's meaning is stale/wrong:** delete `words.db` (view counts and known words reset) and try again.
- **Un-know a word:** it is stored in `words.db` (table `words`, column `known`); set it back to 0.
- **Popup invisible over the game:** the game must be borderless/windowed, not exclusive fullscreen.
- **Windows OCR error at startup:** add English under Settings > Time & Language > Language.

## Code map

- `src/main.rs` hotkeys, capture, main loop, test modes
- `src/ocr.rs` Windows OCR + white-text preprocessing
- `src/vocab.rs` word filter, dictionary + Google lookups, SQLite cache, view counts
- `src/overlay.rs` popup cards: stacking, fade, hover, buttons, eye icon
- `src/region.rs` drag-to-select overlay and saved rectangles
- `src/tray.rs` tray icon + menu, `src/app.rs` file paths + log
- `data/common_words.txt` word frequency list (first `COMMON_RANK` lines = "common")

## Building from source

Requirements: Windows 10/11, [Rust](https://rustup.rs) (MSVC toolchain), Visual Studio Build Tools
with the "Desktop development with C++" workload (includes the Windows SDK), and the Windows
English OCR language pack (Settings > Time & Language > Language > English).

```
git clone <this repo>
cd game-translator
package.bat        :: builds release and copies the exe to dist```

`build.bat` finds Visual Studio with `vswhere`. Put your own `icon.ico` in the project root to change
the app icon.

## Notes and disclaimer

- This is an unofficial fan tool, not affiliated with or endorsed by Hypergryph/Gryphline or any
  game publisher. Game names belong to their owners.
- It only reads pixels from your screen (a normal screenshot and Windows OCR). It does not touch the
  game's process or memory. Use it at your own risk and follow the rules of any game you use it with.
- Word lookups call two free public web services without API keys: `api.dictionaryapi.dev`
  (definitions) and Google Translate's unofficial `translate.googleapis.com` endpoint (Thai). The
  Google endpoint is not an official API: it can change, be rate limited, or stop working, and you
  are responsible for complying with its terms. Lookups are cached locally in `words.db`.
- Words you see and the text you capture stay on your machine, except for the single words sent to
  those two services.

## Credits and license

- Code: [MIT](LICENSE).
- `data/common_words.txt` is the first 9,894 entries (without profanity) of
  [first20hours/google-10000-english](https://github.com/first20hours/google-10000-english), a
  frequency list derived from the Google Trillion Word Corpus (Peter Norvig's n-gram data).
