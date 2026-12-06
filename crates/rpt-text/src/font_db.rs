//! [`FontDb`] — the shared face-resolution policy for the physical render backends.
//!
//! A physical backend needs to locate a face for a [`FontSpec`]'s family (with bold/italic), then
//! hand its bytes to its own font parser (krilla's `Font` for the PDF backend). This type owns the
//! [`fontdb`] database and the resolution policy — the [`fontdb::Query`] built from a `FontSpec`
//! (named family, generic fallback; weight from `bold`, style from `italic`) — so the policy lives
//! in one place instead of being re-implemented per backend.
//!
//! This module is dependency-light (just `fontdb`) and always compiled, independent of the
//! cosmic-text feature — so a backend depends on `rpt-text` with `default-features = false` and pulls
//! only `fontdb`, not the whole shaping stack.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;

use fontdb::{Database, Family, Query, Stretch, Style, Weight, ID};
use rpt_pages::FontSpec;

/// A maximal run of `text` that a single face covers: the byte `range` (a slice of the original
/// string) drawn with `face`. `substituted` marks a run served by a fallback face because the
/// requested family lacked those glyphs — the signal behind `FontSubstituted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceRun {
    /// The face that covers every char in this run.
    pub face: ID,
    /// Byte range of this run within the segmented text.
    pub range: Range<usize>,
    /// True when `face` is a fallback face (the primary family lacked these glyphs).
    pub substituted: bool,
}

/// Which font files, directories, in-memory bytes, or system fonts a [`FontDb`] (and
/// `FontProvider`) is built from.
///
/// [`Default`] is empty: no OS font scan and no embedded fonts. Callers supply fonts explicitly at
/// runtime via [`dirs`](Self::dirs), [`files`](Self::files), or [`bytes`](Self::bytes), or opt
/// into host-installed fonts via [`FontSource::system`] / [`use_system_fonts`](Self::use_system_fonts).
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct FontSource {
    /// Directories scanned for font files (`.ttf`, `.otf`, `.ttc`, `.otc`), loaded in order.
    pub dirs: Vec<PathBuf>,
    /// Individual font files to load, in order.
    pub files: Vec<PathBuf>,
    /// Raw font bytes loaded directly in memory.
    pub bytes: Vec<Vec<u8>>,
    /// Whether to also scan the host OS's installed font directories. Default: `false`.
    pub use_system_fonts: bool,
}

impl FontSource {
    /// Host OS-installed fonts only (`use_system_fonts = true`).
    pub fn system() -> Self {
        Self {
            use_system_fonts: true,
            ..Self::default()
        }
    }

    /// A single directory scanned for font files (no OS scan).
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dirs: vec![dir.into()],
            ..Self::default()
        }
    }

    /// Multiple directories scanned for font files in order (no OS scan).
    pub fn from_dirs(dirs: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            dirs: dirs.into_iter().collect(),
            ..Self::default()
        }
    }

    /// A single font file (no OS scan).
    pub fn from_file(file: impl Into<PathBuf>) -> Self {
        Self {
            files: vec![file.into()],
            ..Self::default()
        }
    }

    /// Raw font bytes loaded directly in memory (no OS scan).
    pub fn from_bytes(bytes: impl IntoIterator<Item = Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Append a directory to scan for font files.
    pub fn with_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dirs.push(dir.into());
        self
    }

    /// Append an individual font file.
    pub fn with_file(mut self, file: impl Into<PathBuf>) -> Self {
        self.files.push(file.into());
        self
    }

    /// Append raw in-memory font bytes.
    pub fn with_bytes(mut self, data: Vec<u8>) -> Self {
        self.bytes.push(data);
        self
    }

    /// Enable or disable scanning the host OS's installed font directories.
    pub fn with_system_fonts(mut self, enable: bool) -> Self {
        self.use_system_fonts = enable;
        self
    }

    /// Returns `true` when no font files, directories, bytes, or system font scan are configured.
    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty()
            && self.files.is_empty()
            && self.bytes.is_empty()
            && !self.use_system_fonts
    }

    /// Build the [`FontDb`] this source describes.
    pub fn load(&self) -> FontDb {
        let mut db = Database::new();
        self.populate_db(&mut db);
        FontDb::from_db(db)
    }

    /// Load all configured files, bytes, directories, and optional system fonts into `db` in
    /// priority order, then configure deterministic generic family fallbacks.
    pub(crate) fn populate_db(&self, db: &mut Database) {
        for path in &self.files {
            let _ = db.load_font_file(path);
        }
        for data in &self.bytes {
            db.load_font_data(data.clone());
        }
        for dir in &self.dirs {
            db.load_fonts_dir(dir);
        }
        if self.use_system_fonts {
            db.load_system_fonts();
        }
        configure_generics(db);
    }
}

/// Assign deterministic generic family defaults (`sans-serif`, `serif`, `monospace`) from the faces
/// actually loaded in `db`, independent of filesystem directory traversal order.
fn configure_generics(db: &mut Database) {
    if db.is_empty() {
        return;
    }
    let mut families: Vec<(String, String, bool)> = Vec::new();
    let mut by_lower: HashMap<String, usize> = HashMap::new();
    for face in db.faces() {
        for (name, _) in &face.families {
            let lower = name.to_lowercase();
            if let Some(&idx) = by_lower.get(&lower) {
                if face.monospaced {
                    families[idx].2 = true;
                }
            } else {
                let idx = families.len();
                by_lower.insert(lower.clone(), idx);
                families.push((lower, name.clone(), face.monospaced));
            }
        }
    }
    if families.is_empty() {
        return;
    }
    families.sort_by(|a, b| a.0.cmp(&b.0));

    let find_preferred = |prefs: &[&str]| -> Option<String> {
        for pref in prefs {
            let needle = pref.to_lowercase();
            if let Some((_, name, _)) = families.iter().find(|(l, _, _)| l == &needle) {
                return Some(name.clone());
            }
        }
        None
    };

    let has_family = |name: &str| -> bool {
        !name.is_empty() && families.iter().any(|(l, _, _)| l == &name.to_lowercase())
    };

    let sans = if has_family(db.family_name(&Family::SansSerif)) {
        db.family_name(&Family::SansSerif).to_string()
    } else {
        find_preferred(&[
            "Liberation Sans",
            "Arial",
            "Helvetica",
            "Noto Sans",
            "DejaVu Sans",
            "Carlito",
            "Calibri",
        ])
        .or_else(|| {
            families
                .iter()
                .find(|(_, name, mono)| !*mono && generic_for(name) == GenericFamily::SansSerif)
                .map(|(_, name, _)| name.clone())
        })
        .unwrap_or_else(|| families[0].1.clone())
    };
    db.set_sans_serif_family(sans.clone());

    if !has_family(db.family_name(&Family::Serif)) {
        let serif = find_preferred(&[
            "Liberation Serif",
            "Times New Roman",
            "Times",
            "Noto Serif",
            "DejaVu Serif",
            "Georgia",
        ])
        .or_else(|| {
            families
                .iter()
                .find(|(_, name, _)| generic_for(name) == GenericFamily::Serif)
                .map(|(_, name, _)| name.clone())
        })
        .unwrap_or_else(|| sans.clone());
        db.set_serif_family(serif);
    }

    if !has_family(db.family_name(&Family::Monospace)) {
        let mono = find_preferred(&[
            "Liberation Mono",
            "Courier New",
            "Courier",
            "Noto Sans Mono",
            "DejaVu Sans Mono",
            "Consolas",
        ])
        .or_else(|| {
            families
                .iter()
                .find(|(_, name, mono)| *mono || generic_for(name) == GenericFamily::Monospace)
                .map(|(_, name, _)| name.clone())
        })
        .unwrap_or(sans);
        db.set_monospace_family(mono);
    }
}

/// A font database plus the shared [`FontSpec`] → face resolution policy. Build it once from a
/// [`FontSource`] ([`FontDb::from_source`]) or from OS-installed fonts ([`FontDb::with_system_fonts`])
/// and resolve many specs; a backend keeps only its own parse+cache of the resolved face bytes.
pub struct FontDb {
    db: Database,
    /// Memoized family resolution: `(family, bold, italic)` → resolved primary face id (`None` = no
    /// match). [`segment_by_coverage`](FontDb::segment_by_coverage) runs once per text op and the
    /// underlying fontdb family query is a linear scan over every installed face, so caching keeps it
    /// to one query per distinct font spec — the difference between a fast render and a slow one.
    primary_cache: RefCell<HashMap<(String, bool, bool), Option<ID>>>,
    /// The optional `"DejaVu Sans"` symbol fallback id, resolved lazily once.
    symbol_cache: RefCell<Option<Option<ID>>>,
}

impl std::fmt::Debug for FontDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontDb")
            .field("faces", &self.db.len())
            .finish()
    }
}

/// The generic class a font family belongs to, independent of any font library's own `Family` type.
/// Both halves of the font stack — the layout metrics and the PDF's face resolution — must classify a
/// family the same way, or one measures with a face the other does not embed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GenericFamily {
    SansSerif,
    Serif,
    Monospace,
}

/// Families that are serif or monospace despite not being installed, so an absent one falls back to
/// the matching metric-compatible Liberation face instead of collapsing to sans.
///
/// Sending every unknown family to sans-serif is what this table exists to stop: Liberation Serif is
/// metric-compatible with Times New Roman and Liberation Mono with Courier New, exactly as Liberation
/// Sans is with Arial, so the wrong generic gives a Times report Arial advances — a geometry change,
/// and therefore a pagination change.
///
/// It is a list of NAMES, not an inference from metrics: these are the Windows families Crystal
/// reports actually name. Widening it is expected and cheap; deriving the class from the font would
/// require the font, which is precisely what is missing when this runs.
const SERIF_FAMILIES: &[&str] = &[
    "times new roman",
    "times",
    "georgia",
    "cambria",
    "garamond",
    "book antiqua",
    "palatino linotype",
    "palatino",
    "century schoolbook",
    "constantia",
    "rockwell",
    "bookman old style",
    "bodoni mt",
    "bodoni mt black",
];

/// The monospace counterpart of [`SERIF_FAMILIES`].
const MONOSPACE_FAMILIES: &[&str] = &[
    "courier new",
    "courier",
    "consolas",
    "lucida console",
    "lucida sans typewriter",
    "monaco",
    "menlo",
    "dejavu sans mono",
];

/// The generic an unknown family should resolve through, from its name.
///
/// Checks the explicit tables first, then falls back to the name itself: a family containing `mono`
/// or `courier` is monospace, and one containing `serif` is serif unless it says `sans serif`. That
/// backstop is what keeps a family the tables have never heard of — a foundry variant, a localized
/// name — from silently becoming sans.
pub(crate) fn generic_for(family: &str) -> GenericFamily {
    let f = family.trim().to_lowercase();
    if MONOSPACE_FAMILIES.contains(&f.as_str()) {
        return GenericFamily::Monospace;
    }
    if SERIF_FAMILIES.contains(&f.as_str()) {
        return GenericFamily::Serif;
    }
    if f.contains("mono") || f.contains("courier") {
        return GenericFamily::Monospace;
    }
    let sans = f.contains("sans serif") || f.contains("sans-serif") || f.contains("sansserif");
    if f.contains("serif") && !sans {
        return GenericFamily::Serif;
    }
    GenericFamily::SansSerif
}

/// One face in a [`FontDb`], flattened for reporting: what it is and where it came from.
#[derive(Clone, Debug)]
pub struct FaceReport {
    /// The family name a report would ask for.
    pub family: String,
    /// PostScript name, which identifies the face rather than the family.
    pub post_script_name: String,
    /// `Normal`, `Italic` or `Oblique`.
    pub style: String,
    /// OpenType weight class (400 = regular, 700 = bold).
    pub weight: u16,
    /// Width class, as fontdb names it.
    pub stretch: String,
    /// Whether the face declares itself monospaced.
    pub monospaced: bool,
    /// Where the bytes came from: a filesystem path, or `None` for in-memory font bytes.
    pub path: Option<std::path::PathBuf>,
    /// Face index within its file — non-zero only for a collection (`.ttc`).
    pub index: u32,
}

/// What a [`FontDb`] actually contains, for `--list-fonts` and for answering "which face did it pick".
#[derive(Clone, Debug)]
pub struct FontInventory {
    /// Every loaded face.
    pub faces: Vec<FaceReport>,
    /// The families the three generics resolve to. Every fallback goes through one of these, so a
    /// wrong mapping here misroutes an entire class of family and is otherwise invisible.
    pub sans_serif: String,
    /// The family the serif generic resolves to.
    pub serif: String,
    /// The family the monospace generic resolves to.
    pub monospace: String,
}

impl FontInventory {
    /// Faces loaded from the filesystem (files, directories, or system font scan).
    pub fn file_count(&self) -> usize {
        self.faces.iter().filter(|f| f.path.is_some()).count()
    }

    /// Faces loaded from in-memory byte buffers.
    pub fn memory_count(&self) -> usize {
        self.faces.iter().filter(|f| f.path.is_none()).count()
    }
}

/// The directories a system-font scan looks in, whether or not they exist.
///
/// Reported rather than inferred from what was found: a directory that was searched and turned out
/// empty explains an absent font far better than the font simply not appearing in a list. This mirrors
/// the platform list [`fontdb`] itself walks — it does not expose one, so keeping the two in step is a
/// maintenance obligation, and the listing says so rather than implying authority it does not have.
pub fn system_font_dirs() -> Vec<std::path::PathBuf> {
    #[allow(unused_mut)] // every push below is behind a target cfg; on wasm there are none.
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        dirs.push("/usr/share/fonts".into());
        dirs.push("/usr/local/share/fonts".into());
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(std::path::Path::new(&home).join(".fonts"));
            dirs.push(std::path::Path::new(&home).join(".local/share/fonts"));
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            dirs.push(std::path::Path::new(&xdg).join("fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push("/Library/Fonts".into());
        dirs.push("/System/Library/Fonts".into());
        dirs.push("/Network/Library/Fonts".into());
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(std::path::Path::new(&home).join("Library/Fonts"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(win) = std::env::var("SystemRoot") {
            dirs.push(std::path::Path::new(&win).join("Fonts"));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            dirs.push(std::path::Path::new(&local).join("Microsoft/Windows/Fonts"));
        }
    }
    dirs
}

impl FontDb {
    /// Build a database from an explicit [`FontSource`].
    pub fn from_source(source: &FontSource) -> FontDb {
        source.load()
    }

    /// A database loaded with the OS-installed fonts only.
    pub fn with_system_fonts() -> FontDb {
        FontSource::system().load()
    }

    /// Returns `true` when no font faces are loaded in this database.
    pub fn is_empty(&self) -> bool {
        self.db.len() == 0
    }

    /// Number of loaded font faces in this database.
    pub fn len(&self) -> usize {
        self.db.len()
    }

    /// Wrap a loaded [`Database`] with empty resolution caches.
    fn from_db(db: Database) -> FontDb {
        FontDb {
            db,
            primary_cache: RefCell::new(HashMap::new()),
            symbol_cache: RefCell::new(None),
        }
    }

    /// Everything this database holds, for reporting. Built from the same `FontDb` a render would
    /// use, so the listing cannot disagree with what the renderer actually resolves.
    pub fn inventory(&self) -> FontInventory {
        let mut faces: Vec<FaceReport> = self
            .db
            .faces()
            .map(|f| FaceReport {
                family: f
                    .families
                    .first()
                    .map(|(n, _)| n.clone())
                    .unwrap_or_default(),
                post_script_name: f.post_script_name.clone(),
                style: format!("{:?}", f.style),
                weight: f.weight.0,
                stretch: format!("{:?}", f.stretch),
                monospaced: f.monospaced,
                path: match &f.source {
                    fontdb::Source::File(p) => Some(p.clone()),
                    _ => None,
                },
                index: f.index,
            })
            .collect();
        faces.sort_by(|a, b| (&a.family, a.weight, &a.style).cmp(&(&b.family, b.weight, &b.style)));
        FontInventory {
            faces,
            sans_serif: self.db.family_name(&Family::SansSerif).to_string(),
            serif: self.db.family_name(&Family::Serif).to_string(),
            monospace: self.db.family_name(&Family::Monospace).to_string(),
        }
    }

    /// The resolved primary face for `spec`, memoized by `(family, bold, italic)` so the fontdb
    /// family scan runs once per distinct spec rather than once per text op. Same result as
    /// [`query`](FontDb::query).
    fn primary_for(&self, spec: &FontSpec) -> Option<ID> {
        let key = (spec.family.clone(), spec.bold, spec.italic);
        if let Some(&id) = self.primary_cache.borrow().get(&key) {
            return id;
        }
        let id = self.query(spec);
        self.primary_cache.borrow_mut().insert(key, id);
        id
    }

    /// The symbol fallback id (`"DejaVu Sans"`, if loaded), resolved once and cached
    /// ([`symbol_face`](FontDb::symbol_face) otherwise re-runs its query on every non-ASCII run).
    fn symbol_cached(&self) -> Option<ID> {
        if let Some(id) = *self.symbol_cache.borrow() {
            return id;
        }
        let id = self.symbol_face();
        *self.symbol_cache.borrow_mut() = Some(id);
        id
    }

    /// Resolve a [`FontSpec`] to a face id via the shared query: the named family first, then the
    /// generic fallback; weight from `bold`, style from `italic`, stretch normal. `None`
    /// when nothing matches at all.
    pub fn query(&self, spec: &FontSpec) -> Option<ID> {
        let query = Query {
            families: &[Family::Name(&spec.family), generic_fallback(&spec.family)],
            weight: if spec.bold {
                Weight::BOLD
            } else {
                Weight::NORMAL
            },
            stretch: Stretch::Normal,
            style: if spec.italic {
                Style::Italic
            } else {
                Style::Normal
            },
        };
        self.db.query(&query)
    }

    /// Run `f` over a resolved face's raw bytes and face index (for the backend's own parser). `None`
    /// if the id is unknown or its data can't be read.
    pub fn with_face_data<T>(&self, id: ID, f: impl FnOnce(&[u8], u32) -> T) -> Option<T> {
        self.db.with_face_data(id, f)
    }

    /// The first available face id — a last-resort fallback when no family matches at all (the PDF
    /// backend uses this so a page never renders with zero usable fonts).
    pub fn first_face(&self) -> Option<ID> {
        self.db.faces().next().map(|f| f.id)
    }

    /// The symbol fallback face (`DejaVu Sans`), if loaded in this database.
    pub fn symbol_face(&self) -> Option<ID> {
        self.db.query(&Query {
            families: &[Family::Name("DejaVu Sans")],
            weight: Weight::NORMAL,
            stretch: Stretch::Normal,
            style: Style::Normal,
        })
    }

    /// Whether `face` has a glyph for codepoint `c`. Reads the face's cmap; `false` if the face is
    /// unknown/unparseable. A control char (newline etc.) counts as covered — it is not drawn.
    pub fn face_covers(&self, face: ID, c: char) -> bool {
        if c.is_control() {
            return true;
        }
        self.with_face_data(face, |data, index| {
            ttf_parser::Face::parse(data, index)
                .ok()
                .and_then(|f| f.glyph_index(c))
                .is_some()
        })
        .unwrap_or(false)
    }

    /// Find any loaded face (other than `primary` and `symbol`) that covers `c`.
    fn find_covering_face(&self, primary: Option<ID>, symbol: Option<ID>, c: char) -> Option<ID> {
        self.db
            .faces()
            .filter(|f| Some(f.id) != primary && Some(f.id) != symbol)
            .find(|f| self.face_covers(f.id, c))
            .map(|f| f.id)
    }

    /// Split `text` into maximal `FaceRun`s each covered by a single face: the resolved primary
    /// face for `spec` where it has the glyph, else a loaded fallback face (preferring `DejaVu Sans`
    /// when present) for the runs it lacks. Adjacent chars sharing a face coalesce into one run.
    /// Returns an empty vec for empty text or an empty database.
    pub fn segment_by_coverage(&self, spec: &FontSpec, text: &str) -> Vec<FaceRun> {
        if text.is_empty() || self.db.is_empty() {
            return Vec::new();
        }
        let primary = self.primary_for(spec).or_else(|| self.first_face());
        // Fast path: pure-ASCII text is fully covered by any Latin text face, so skip the per-char
        // cmap probing entirely and emit one primary run. This is the overwhelming majority of text
        // ops (names, numbers, dates) — the coverage scan below is only for the rare non-ASCII run.
        if text.is_ascii() {
            if let Some(face) = primary {
                return vec![FaceRun {
                    face,
                    range: 0..text.len(),
                    substituted: false,
                }];
            }
        }
        // Non-ASCII: parse the primary and preferred symbol faces *once* here and probe their cmaps
        // per char via `glyph_index`. If neither covers a char, fall back to scanning other loaded
        // faces in the database.
        let symbol = self.symbol_cached();
        let classify = |pface: Option<&ttf_parser::Face>, sface: Option<&ttf_parser::Face>| {
            let covers = |face: Option<&ttf_parser::Face>, c: char| {
                c.is_control() || face.and_then(|f| f.glyph_index(c)).is_some()
            };
            let mut runs: Vec<FaceRun> = Vec::new();
            let mut last_extra: Option<ID> = None;
            for (offset, c) in text.char_indices() {
                // The primary if it covers this char, else the preferred symbol face if that does,
                // else any other loaded face that covers it, else stay on the primary.
                let (face, substituted) = if primary.is_some() && covers(pface, c) {
                    (primary, false)
                } else if symbol.is_some() && covers(sface, c) {
                    (symbol, true)
                } else if let Some(extra) = last_extra.filter(|&id| self.face_covers(id, c)) {
                    (Some(extra), true)
                } else if let Some(extra) = self.find_covering_face(primary, symbol, c) {
                    last_extra = Some(extra);
                    (Some(extra), true)
                } else {
                    (primary, false)
                };
                let Some(face) = face else { continue };
                let end = offset + c.len_utf8();
                match runs.last_mut() {
                    Some(last) if last.face == face && last.substituted == substituted => {
                        last.range.end = end;
                    }
                    _ => runs.push(FaceRun {
                        face,
                        range: offset..end,
                        substituted,
                    }),
                }
            }
            runs
        };
        // Parse primary (outer) then symbol (inner) once each, then classify. `with_face_data`
        // returns `None` only if the id is unknown/unreadable — then classify with that face absent.
        let with_symbol = |pface: Option<&ttf_parser::Face>| match symbol {
            Some(sid) => self
                .with_face_data(sid, |data, idx| {
                    classify(pface, ttf_parser::Face::parse(data, idx).ok().as_ref())
                })
                .unwrap_or_else(|| classify(pface, None)),
            None => classify(pface, None),
        };
        match primary {
            Some(pid) => self
                .with_face_data(pid, |data, idx| {
                    with_symbol(ttf_parser::Face::parse(data, idx).ok().as_ref())
                })
                .unwrap_or_else(|| with_symbol(None)),
            None => with_symbol(None),
        }
    }
}

/// The fontdb generic an absent family falls back to, from [`generic_for`]. Keeping this in step with
/// the layout side is what stops the writer embedding one face while the metrics came from another.
pub(crate) fn generic_fallback(family: &str) -> Family<'static> {
    match generic_for(family) {
        GenericFamily::Serif => Family::Serif,
        GenericFamily::Monospace => Family::Monospace,
        GenericFamily::SansSerif => Family::SansSerif,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_db() -> FontDb {
        FontSource::from_dir(rpt_test_support::fixture_fonts_dir()).load()
    }

    fn spec(family: &str) -> FontSpec {
        FontSpec {
            family: family.into(),
            ..FontSpec::default()
        }
    }

    #[test]
    fn default_font_source_is_empty() {
        let src = FontSource::default();
        assert!(src.is_empty());
        let db = src.load();
        assert!(db.is_empty());
        assert_eq!(db.len(), 0);
        assert!(db.query(&spec("Arial")).is_none());
        assert!(db.segment_by_coverage(&spec("Arial"), "Hello").is_empty());
    }

    #[test]
    fn dir_font_source_resolves_unknown_family_deterministically() {
        let db = fixture_db();
        let unknown = spec("Totally Absent Family 12345");
        let id = db.query(&unknown);
        assert!(
            id.is_some(),
            "unknown family must resolve via configured generic fallback"
        );
        assert_eq!(id, db.query(&unknown), "resolution is deterministic");
    }

    #[test]
    fn single_file_and_bytes_font_sources_resolve_any_family() {
        let ttf = rpt_test_support::fixture_fonts_dir().join("LiberationSans-Regular.ttf");
        let file_db = FontSource::from_file(&ttf).load();
        assert_eq!(file_db.len(), 1);
        assert_eq!(file_db.inventory().file_count(), 1);
        assert_eq!(file_db.inventory().memory_count(), 0);
        assert!(file_db.query(&spec("Arial")).is_some());

        let bytes = std::fs::read(&ttf).expect("read fixture ttf");
        let mem_db = FontSource::from_bytes([bytes]).load();
        assert_eq!(mem_db.len(), 1);
        assert_eq!(mem_db.inventory().file_count(), 0);
        assert_eq!(mem_db.inventory().memory_count(), 1);
        assert!(mem_db.query(&spec("Arial")).is_some());
    }

    #[test]
    fn symbol_fallback_covers_the_glyphs_the_text_faces_lack() {
        let db = fixture_db();
        let symbol = db.symbol_face().expect("symbol face registered");
        assert!(db.face_covers(symbol, '\u{26A0}'), "DejaVu covers ⚠");
        let arial = db.query(&spec("Arial")).expect("Arial → Liberation");
        assert!(db.face_covers(arial, 'A'), "text face covers ASCII");
        assert!(
            !db.face_covers(arial, '\u{26A0}'),
            "the Latin text face lacks ⚠ (drives the fallback)"
        );
    }

    #[test]
    fn segments_split_primary_and_symbol_fallback() {
        let db = fixture_db();
        let runs = db.segment_by_coverage(&spec("Arial"), "\u{26A0} HAZ");
        assert_eq!(runs.len(), 2, "one symbol run + one primary run: {runs:?}");
        assert!(runs[0].substituted, "leading ⚠ is substituted");
        assert_eq!(runs[0].range, 0..'\u{26A0}'.len_utf8());
        assert!(!runs[1].substituted, "' HAZ' is the primary face");
        assert_eq!(runs[0].face, db.symbol_face().unwrap());
        assert_eq!(runs[0].range.end, runs[1].range.start);
        assert_eq!(runs[1].range.end, "\u{26A0} HAZ".len());
    }

    #[test]
    fn all_ascii_is_a_single_unsubstituted_run() {
        let db = fixture_db();
        let runs = db.segment_by_coverage(&spec("Arial"), "HAZ");
        assert_eq!(runs.len(), 1);
        assert!(!runs[0].substituted);
        assert_eq!(runs[0].range, 0.."HAZ".len());
        assert!(db.segment_by_coverage(&spec("Arial"), "").is_empty());
    }

    #[test]
    fn fixture_fonts_resolve_the_crystal_default_families() {
        let db = fixture_db();
        for family in ["Arial", "Times New Roman", "Courier New"] {
            assert!(
                db.query(&spec(family)).is_some(),
                "{family} must resolve via generic fallback"
            );
        }
    }
}
