//! Uncommon-word extraction, dictionary/Thai lookup and the local SQLite cache.
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const MIN_LEN: usize = 3;
/// The N most frequent English words count as "common" and are skipped.
/// Lower = more words shown, higher = fewer. (List holds ~9,900 words.)
const COMMON_RANK: usize = 1000;
/// Max Thai meanings shown per word.
const MAX_THAI: usize = 3;
const DB_FILE: &str = "words.db";
/// Bump when the cached data format/meaning changes; the cache is rebuilt.
const SCHEMA_VERSION: i64 = 3;

#[derive(Debug, Clone)]
pub struct Entry {
    /// The word as it appeared (the cache key); `word` below is the corrected spelling shown.
    pub key: String,
    pub word: String,
    pub pos: String,
    pub definition: String,
    pub thai: String,
    /// How many times you have seen this word (shown as the eye counter).
    pub views: i64,
}

pub struct Vocab {
    db: Connection,
    /// Words the user marked as known (never shown again).
    known: HashSet<String>,
    /// Words the user asked for (Ctrl+N): shown even if they are in the common-word list.
    learned: HashSet<String>,
    common: HashSet<&'static str>,
    agent: ureq::Agent,
}

impl Vocab {
    pub fn open() -> Result<Self> {
        let db = Connection::open(crate::app::path(DB_FILE))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 2 {
            db.execute_batch("DROP TABLE IF EXISTS words;")?;
        }
        db.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS words (
                word TEXT PRIMARY KEY,
                found INTEGER NOT NULL,
                display TEXT NOT NULL DEFAULT '',
                pos TEXT NOT NULL DEFAULT '',
                definition TEXT NOT NULL DEFAULT '',
                thai TEXT NOT NULL DEFAULT '',
                seen_count INTEGER NOT NULL DEFAULT 0,
                last_seen TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                known INTEGER NOT NULL DEFAULT 0
            );"
        ))?;
        if version == 2 {
            // v2 -> v3 keeps the cache and view counts, it only adds the "known" flag.
            let _ = db.execute("ALTER TABLE words ADD COLUMN known INTEGER NOT NULL DEFAULT 0", []);
        }
        db.execute_batch("CREATE TABLE IF NOT EXISTS learned (word TEXT PRIMARY KEY);")?;
        db.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        let learned: HashSet<String> = {
            let mut st = db.prepare("SELECT word FROM learned")?;
            st.query_map([], |r| r.get::<_, String>(0))?.flatten().collect()
        };
        let mut known = HashSet::new();
        {
            let mut st = db.prepare("SELECT word, display FROM words WHERE known = 1")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for (k, d) in rows.flatten() {
                known.insert(k);
                if !d.is_empty() {
                    known.insert(d);
                }
            }
        }
        let common = include_str!("../data/common_words.txt")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(COMMON_RANK)
            .collect();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(8)))
            .build()
            .into();
        Ok(Self { db, known, learned, common, agent })
    }

    /// Unique lowercase words that are not common English, in order of appearance.
    pub fn uncommon_words(&self, lines: &[String]) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new(); // every form of every word kept so far
        let mut out = Vec::new();
        for line in lines {
            for tok in tokens(line) {
                let w = tok.to_ascii_lowercase();
                if w.len() < MIN_LEN || self.is_common(&w) || forms(&w).iter().any(|f| self.known.contains(f)) {
                    continue;
                }
                // "pillars" after "pillar" (or the reverse) is the same word.
                let fs = forms(&w);
                if fs.iter().any(|f| seen.contains(f)) {
                    continue;
                }
                seen.extend(fs);
                out.push(w);
            }
        }
        out
    }

    fn is_common(&self, w: &str) -> bool {
        if forms(w).iter().any(|f| self.learned.contains(f)) {
            return false; // the user wants this one
        }
        let known = |x: &str| forms(x).iter().any(|f| self.common.contains(f.as_str()));
        // "awayl" is "away" + a misread "!": common if the word minus that trailing l is.
        known(w) || trailing_l(w).is_some_and(|s| known(&s))
    }

    /// Looks the words up (cache first, then network) and returns only the ones
    /// the dictionary knows. Unknown words are cached as not-found and hidden.
    pub fn resolve(&mut self, words: &[String]) -> Vec<Entry> {
        let mut cached: Vec<Option<Option<Entry>>> = Vec::new(); // None = not in cache
        for w in words {
            cached.push(self.cache_get(w));
        }

        // Fetch cache misses in parallel.
        let agent = &self.agent;
        let fetched: Vec<(usize, std::result::Result<Option<Entry>, String>)> =
            std::thread::scope(|s| {
                let handles: Vec<_> = words
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| cached[*i].is_none())
                    .map(|(i, w)| (i, s.spawn(move || fetch(agent, w))))
                    .collect();
                handles
                    .into_iter()
                    .map(|(i, h)| (i, h.join().unwrap_or_else(|_| Err("thread panic".into()))))
                    .collect()
            });

        for (i, res) in fetched {
            match res {
                Ok(entry) => {
                    self.cache_put(&words[i], entry.as_ref());
                    cached[i] = Some(entry);
                }
                Err(e) => crate::app::log(&format!("lookup failed for '{}': {e} (not cached)", words[i])),
            }
        }

        let mut out: Vec<Entry> = Vec::new();
        for (w, c) in words.iter().zip(cached) {
            if let Some(Some(mut entry)) = c {
                entry.views = self.count_view(w);
                // Two misspellings can resolve to the same real word.
                if !out.iter().any(|e| e.word == entry.word) {
                    out.push(entry);
                }
            }
        }
        out
    }

    /// The user marked this word as known: remember it and never show it again.
    pub fn mark_known(&mut self, key: &str, display: &str) {
        let _ = self.db.execute("UPDATE words SET known = 1 WHERE word = ?1", params![key]);
        self.known.insert(key.to_string());
        if !display.is_empty() {
            self.known.insert(display.to_string());
        }
    }

    /// The user typed this word (Ctrl+N): from now on it is shown even if it is a common word, and
    /// it is taken off the "known" list if it was on it.
    pub fn learn(&mut self, word: &str) {
        let fs = forms(word);
        let _ = self.db.execute("INSERT OR IGNORE INTO learned (word) VALUES (?1)", params![word]);
        self.learned.insert(word.to_string());
        let hit = |k: &str| forms(k).iter().any(|f| fs.contains(f));
        self.known.retain(|k| !hit(k));
        let rows: Vec<(String, String)> = self
            .db
            .prepare("SELECT word, display FROM words WHERE known = 1")
            .and_then(|mut st| Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect()))
            .unwrap_or_default();
        for (k, d) in rows {
            if hit(&k) || hit(&d) {
                let _ = self.db.execute("UPDATE words SET known = 0 WHERE word = ?1", params![k]);
            }
        }
    }

    /// Translates a whole sentence to Thai (no caching).
    pub fn translate_text(&self, text: &str) -> std::result::Result<String, String> {
        let body = self
            .agent
            .get("https://translate.googleapis.com/translate_a/single")
            .query("client", "gtx")
            .query("sl", "en")
            .query("tl", "th")
            .query("dt", "t")
            .query("q", text)
            .call()
            .map_err(|e| e.to_string())?
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let t = plain_text(&v);
        if t.trim().is_empty() { Err("empty translation".into()) } else { Ok(t) }
    }

    /// Counts one view of the word (pressing again on the same line within 30 s doesn't count twice)
    /// and returns the total.
    fn count_view(&self, w: &str) -> i64 {
        let _ = self.db.execute(
            "UPDATE words SET seen_count = seen_count + 1, last_seen = CURRENT_TIMESTAMP
             WHERE word = ?1 AND (seen_count = 0 OR last_seen < datetime('now', '-30 seconds'))",
            params![w],
        );
        self.db
            .query_row("SELECT seen_count FROM words WHERE word = ?1", params![w], |r| r.get(0))
            .unwrap_or(1)
    }

    fn cache_get(&self, w: &str) -> Option<Option<Entry>> {
        self.db
            .query_row(
                "SELECT found, display, pos, definition, thai FROM words WHERE word = ?1",
                params![w],
                |r| {
                    let found: i64 = r.get(0)?;
                    Ok((found != 0).then(|| Entry {
                        key: w.to_string(),
                        word: r.get(1).unwrap_or_else(|_| w.to_string()),
                        pos: r.get(2).unwrap_or_default(),
                        definition: r.get(3).unwrap_or_default(),
                        thai: r.get(4).unwrap_or_default(),
                        views: 0,
                    }))
                },
            )
            .ok()
    }

    fn cache_put(&self, w: &str, e: Option<&Entry>) {
        let (found, display, pos, def, thai) = match e {
            Some(e) => (1, e.word.as_str(), e.pos.as_str(), e.definition.as_str(), e.thai.as_str()),
            None => (0, "", "", "", ""),
        };
        if let Err(err) = self.db.execute(
            "INSERT OR REPLACE INTO words (word, found, display, pos, definition, thai) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![w, found, display, pos, def, thai],
        ) {
            crate::app::log(&format!("cache write failed: {err}"));
        }
    }
}

/// Splits text into word tokens, repairing a few common OCR confusions:
/// digits inside a word ("w0rd" -> "word") and a capital I between lowercase letters ("PiIlar" -> "Pillar").
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in line.split(|c: char| !c.is_ascii_alphanumeric()) {
        if !raw.chars().any(|c| c.is_ascii_alphabetic()) {
            continue; // pure numbers, e.g. the UID
        }
        let chars: Vec<char> = raw.chars().collect();
        let mut fixed = String::with_capacity(raw.len());
        for (i, &c) in chars.iter().enumerate() {
            let prev_lower = i > 0 && chars[i - 1].is_ascii_lowercase();
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase());
            fixed.push(match c {
                '0' => 'o',
                '1' => 'l',
                '5' => 's',
                'I' if prev_lower && next_lower => 'l',
                c => c,
            });
        }
        // Anything left that isn't a letter (e.g. "7") splits the token.
        for part in fixed.split(|c: char| !c.is_ascii_alphabetic()) {
            if !part.is_empty() {
                out.push(part.to_string());
            }
        }
    }
    out
}

/// "awayl" -> Some("away") (a misread trailing "!" or "I").
fn trailing_l(w: &str) -> Option<String> {
    (w.len() >= 5 && w.ends_with('l')).then(|| w[..w.len() - 1].to_string())
}

/// Alternative spellings to try when the word itself isn't in the dictionary.
fn ocr_variants(w: &str) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(s) = trailing_l(w) {
        v.push(s);
    }
    if w.contains("rn") {
        v.push(w.replace("rn", "m")); // "Endrnin" -> "Endmin"
    }
    if w.contains('m') {
        v.push(w.replace('m', "rn")); // reverse confusion
    }
    v
}

/// The word plus simple inflection-stripped forms ("pillars" -> "pillar").
fn forms(w: &str) -> Vec<String> {
    let mut v = vec![w.to_string()];
    let strip = |suffix: &str, add: &str| w.strip_suffix(suffix).filter(|s| s.len() >= 2).map(|s| format!("{s}{add}"));
    for (suf, add) in [
        ("ies", "y"), ("es", ""), ("s", ""), ("ed", ""), ("ed", "e"), ("ing", ""), ("ing", "e"), ("ly", ""), ("er", ""), ("est", ""),
    ] {
        if let Some(f) = strip(suf, add) {
            v.push(f);
        }
    }
    v
}

/// Ok(None) = the dictionary doesn't have the word. Err = network/parse problem.
fn fetch(agent: &ureq::Agent, word: &str) -> std::result::Result<Option<Entry>, String> {
    // The word as written first, then OCR-corrected spellings.
    let mut attempts = vec![(word.to_string(), forms(word))];
    for v in ocr_variants(word) {
        let f = forms(&v);
        attempts.push((v, f));
    }
    let mut tried = HashSet::new();
    for (display, candidates) in attempts {
        for cand in candidates {
            if !tried.insert(cand.clone()) {
                continue;
            }
            let senses = dictionary(agent, &cand)?;
            if senses.is_empty() {
                continue;
            }
            let (pos, definition, thai) = meaning(agent, &cand, &senses)?;
            return Ok(Some(Entry { key: word.to_string(), word: display, pos, definition, thai, views: 0 }));
        }
    }
    Ok(None)
}

/// Picks the part of speech and builds the Thai meaning list for a word the dictionary knows.
fn meaning(
    agent: &ureq::Agent,
    word: &str,
    senses: &[(String, String)],
) -> std::result::Result<(String, String, String), String> {
    let (plain, groups) = google(agent, word)?;

    // Google lists parts of speech by how common they are, so use the first one the
    // dictionary also has. Otherwise fall back to the dictionary's first sense.
    let chosen = groups
        .iter()
        .find_map(|(gpos, alts)| senses.iter().find(|(p, _)| p == gpos).map(|(p, d)| (p.clone(), d.clone(), alts.clone())))
        .unwrap_or_else(|| (senses[0].0.clone(), senses[0].1.clone(), vec![plain.clone()]));
    let (pos, definition, alts) = chosen;

    // Translating "a blight" / "to ebb" nudges Google to the right sense (plain "blight" gives a verb).
    let phrase = match pos.as_str() {
        "noun" => Some(format!("a {word}")),
        "verb" => Some(format!("to {word}")),
        _ => None,
    };
    let mut meanings: Vec<String> = Vec::new();
    if let Some(p) = phrase {
        if let Ok(t) = translate_plain(agent, &p) {
            // "to ebb" comes back as "ที่จะลดลง" ("that will ..."); drop the infinitive marker.
            let t = t.strip_prefix("ที่จะ").unwrap_or(&t).trim().to_string();
            meanings.push(t);
        }
    }
    meanings.extend(alts);
    let mut seen = HashSet::new();
    meanings.retain(|m| !m.trim().is_empty() && seen.insert(m.clone()));
    meanings.truncate(MAX_THAI);
    if meanings.is_empty() {
        return Err("no Thai meaning".into());
    }
    Ok((pos, definition, meanings.join(" / ")))
}

fn get_text(agent: &ureq::Agent, url: &str) -> std::result::Result<Option<String>, String> {
    match agent.get(url).call() {
        Ok(mut resp) => resp.body_mut().read_to_string().map(Some).map_err(|e| e.to_string()),
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// One (part of speech, first definition) per part of speech; empty if the word is unknown.
fn dictionary(agent: &ureq::Agent, word: &str) -> std::result::Result<Vec<(String, String)>, String> {
    let Some(body) = get_text(agent, &format!("https://api.dictionaryapi.dev/api/v2/entries/en/{word}"))? else {
        return Ok(vec![]);
    };
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let mut out: Vec<(String, String)> = Vec::new();
    for entry in v.as_array().into_iter().flatten() {
        for m in entry["meanings"].as_array().into_iter().flatten() {
            let pos = m["partOfSpeech"].as_str().unwrap_or("").to_string();
            let def = m["definitions"][0]["definition"].as_str().unwrap_or("").to_string();
            if !pos.is_empty() && !out.iter().any(|(p, _)| *p == pos) {
                out.push((pos, def));
            }
        }
    }
    Ok(out)
}

fn google_url(q: &str, bilingual: bool) -> String {
    let bd = if bilingual { "&dt=bd" } else { "" };
    format!("https://translate.googleapis.com/translate_a/single?client=gtx&sl=en&tl=th&dt=t{bd}&q={}", q.replace(' ', "%20"))
}

fn plain_text(v: &Value) -> String {
    let mut out = String::new();
    for p in v[0].as_array().into_iter().flatten() {
        if let Some(t) = p[0].as_str() {
            out.push_str(t);
        }
    }
    out
}

/// (plain translation, [(part of speech, Thai alternatives)]) from Google's dictionary block.
#[allow(clippy::type_complexity)]
fn google(agent: &ureq::Agent, word: &str) -> std::result::Result<(String, Vec<(String, Vec<String>)>), String> {
    let body = get_text(agent, &google_url(word, true))?.ok_or("translate returned 404")?;
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let groups = v[1]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| {
            let pos = g[0].as_str()?.to_string();
            let alts: Vec<String> = g[1].as_array()?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
            Some((pos, alts))
        })
        .collect();
    Ok((plain_text(&v), groups))
}

fn translate_plain(agent: &ureq::Agent, text: &str) -> std::result::Result<String, String> {
    let body = get_text(agent, &google_url(text, false))?.ok_or("translate returned 404")?;
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let t = plain_text(&v);
    if t.is_empty() { Err("empty translation".into()) } else { Ok(t) }
}
