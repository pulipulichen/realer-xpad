//! Note persistence.
//!
//! Each note is stored as two files in the data directory:
//!
//! * `<id>.md`   – the note's Markdown text, readable with any editor
//! * `<id>.json` – metadata (colour, size, position, drawing strokes, ...)
//!
//! Pasted pictures are PNG files in `images/`, which notes refer to by name.
//!
//! Deleted notes are moved to `trash/` instead of being removed outright.
//! Files are only rewritten when their content changed. If a note's `.md`
//! was edited elsewhere while the app also changed it, the other version is
//! kept in `trash/` rather than overwritten.
//! The format is the same one the original Python version used.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::drawing::{Picture, Stroke};

/// App settings, beside the notes so they follow `REALER_XPAD_DATA`.
const SETTINGS: &str = "settings.conf";

pub const COLORS: [&str; crate::theme::PALETTE.len()] = {
    let mut colors = [""; crate::theme::PALETTE.len()];
    let mut index = 0;
    while index < colors.len() {
        colors[index] = crate::theme::PALETTE[index].0;
        index += 1;
    }
    colors
};
pub const DEFAULT_COLOR: &str = "yellow";
pub const DEFAULT_SIZE: (i32, i32) = (300, 200);
pub const MIN_NOTE_SIZE: (i32, i32) = (230, 140);
pub const MAX_NOTE_SIZE: i32 = 4096;
const NOTE_SIZE_SETTING: &str = "new-note-size";
const PIN_NEW_NOTES_SETTING: &str = "pin-new-notes-to-top";
const NEW_NOTE_POSITION_SETTING: &str = "new-note-position";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotePosition {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
    Center,
}

impl NotePosition {
    pub fn setting_value(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
            Self::Center => "center",
        }
    }

    pub fn from_setting(value: &str) -> Option<Self> {
        match value {
            "top-left" => Some(Self::TopLeft),
            "top-right" => Some(Self::TopRight),
            "bottom-left" => Some(Self::BottomLeft),
            "bottom-right" => Some(Self::BottomRight),
            "center" => Some(Self::Center),
            _ => None,
        }
    }

    pub fn index(self) -> u32 {
        match self {
            Self::TopLeft => 0,
            Self::TopRight => 1,
            Self::BottomLeft => 2,
            Self::BottomRight => 3,
            Self::Center => 4,
        }
    }

    pub fn from_index(index: u32) -> Option<Self> {
        match index {
            0 => Some(Self::TopLeft),
            1 => Some(Self::TopRight),
            2 => Some(Self::BottomLeft),
            3 => Some(Self::BottomRight),
            4 => Some(Self::Center),
            _ => None,
        }
    }

    /// Coordinates within a usable work area, with a small inset from its edges.
    pub fn coordinates(self, area: (i32, i32, i32, i32), width: i32, height: i32, margin: i32) -> (i32, i32) {
        let (x, y, area_width, area_height) = area;
        let margin = margin.max(0);
        let right = x.saturating_add(area_width).saturating_sub(width).saturating_sub(margin).max(x);
        let bottom = y.saturating_add(area_height).saturating_sub(height).saturating_sub(margin).max(y);
        let left = x.saturating_add(margin).min(right);
        let top = y.saturating_add(margin).min(bottom);

        match self {
            Self::TopLeft => (left, top),
            Self::TopRight => (right, top),
            Self::BottomLeft => (left, bottom),
            Self::BottomRight => (right, bottom),
            Self::Center => (
                x.saturating_add(area_width.saturating_sub(width).max(0) / 2),
                y.saturating_add(area_height.saturating_sub(height).max(0) / 2),
            ),
        }
    }
}

/// Find a legal origin using window edges and the preferred anchor. All values use the same units.
/// When the preferred origin is occupied, clear candidates above the anchor (or source note)
/// win before distance; if every candidate overlaps, minimize overlap before considering distance.
pub fn smart_position(
    area: (i32, i32, i32, i32),
    size: (i32, i32),
    anchor: (i32, i32),
    obstacles: &[(i32, i32, i32, i32)],
    gap: i32,
    above_source: Option<(i32, i32, i32, i32)>,
) -> (i32, i32) {
    let (ax, ay, aw, ah) = area;
    let (w, h) = (size.0.min(aw), size.1.min(ah));
    let max_x = ax.saturating_add(aw).saturating_sub(w).max(ax);
    let max_y = ay.saturating_add(ah).saturating_sub(h).max(ay);
    let clamp_x = |x: i32| x.clamp(ax, max_x);
    let clamp_y = |y: i32| y.clamp(ay, max_y);
    let preferred = (clamp_x(anchor.0), clamp_y(anchor.1));
    let overlap = |x: i32, y: i32, pad: i32| -> i64 {
        obstacles
            .iter()
            .map(|&(ox, oy, ow, oh)| {
                let dx = (x.saturating_add(w).min(ox.saturating_add(ow).saturating_add(pad))
                    - x.max(ox.saturating_sub(pad)))
                .max(0);
                let dy = (y.saturating_add(h).min(oy.saturating_add(oh).saturating_add(pad))
                    - y.max(oy.saturating_sub(pad)))
                .max(0);
                i64::from(dx) * i64::from(dy)
            })
            .sum()
    };

    // Do not move a note away from its configured position when it is already clear.
    // This also preserves the original behavior when automatic overlap avoidance is off.
    if obstacles.is_empty() || (overlap(preferred.0, preferred.1, 0) == 0 && overlap(preferred.0, preferred.1, gap) == 0) {
        return preferred;
    }

    let mut xs = vec![ax, max_x, preferred.0];
    let mut ys = vec![ay, max_y, preferred.1];
    for &(x, y, ow, oh) in obstacles {
        xs.extend([
            clamp_x(x.saturating_sub(w).saturating_sub(gap)),
            clamp_x(x.saturating_add(ow).saturating_add(gap)),
            clamp_x(x.saturating_sub(w)),
            clamp_x(x.saturating_add(ow)),
        ]);
        ys.extend([
            clamp_y(y.saturating_sub(h).saturating_sub(gap)),
            clamp_y(y.saturating_add(oh).saturating_add(gap)),
            clamp_y(y.saturating_sub(h)),
            clamp_y(y.saturating_add(oh)),
        ]);
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();

    let mut best = None;
    for x in xs {
        for &y in &ys {
            let covered = overlap(x, y, 0);
            let padded = if covered == 0 { overlap(x, y, gap) } else { 0 };
            let above = above_source.map_or(y < anchor.1, |(_, source_y, _, _)| {
                y.saturating_add(h).saturating_add(gap) <= source_y
            });
            let distance = (i64::from(x) - i64::from(anchor.0)).pow(2)
                + (i64::from(y) - i64::from(anchor.1)).pow(2);
            let vertical_distance = (i64::from(y) - i64::from(anchor.1)).abs();
            let direction_penalty = !above;
            let clear = covered == 0 && padded == 0;
            // For clear candidates, upward preference precedes distance. If all candidates
            // overlap, the overlap area and distance take precedence, with direction as a tie-break.
            let key = (
                covered,
                padded,
                clear && direction_penalty,
                distance,
                !clear && direction_penalty,
                vertical_distance,
                x,
            );
            if best.as_ref().is_none_or(|(current, _)| key < *current) {
                best = Some((key, (x, y)));
            }
        }
    }
    best.map_or(preferred, |(_, position)| position)
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// A random 128-bit hex id, like Python's `uuid4().hex`.
pub fn new_id() -> String {
    let mut bytes = [0u8; 16];
    if fs::File::open("/dev/urandom").and_then(|mut f| io::Read::read_exact(&mut f, &mut bytes)).is_err() {
        // Fall back to time + address entropy; ids only need to be unique locally.
        let seed = now().to_bits() ^ (&bytes as *const _ as u64);
        bytes[..8].copy_from_slice(&seed.to_le_bytes());
        bytes[8..].copy_from_slice(&seed.rotate_left(29).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("REALER_XPAD_DATA") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("realer-xpad")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub id: String,
    #[serde(skip)]
    pub text: String,
    pub color: String,
    pub width: i32,
    pub height: i32,
    /// Only known/restorable on compositors that expose it (Hyprland).
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_scale: Option<f64>,
    pub visible: bool,
    /// `"text"` or `"draw"`.
    pub mode: String,
    pub strokes: Vec<Stroke>,
    #[serde(rename = "images", skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
    pub created: f64,
    pub updated: f64,
    /// What the files on disk hold, as of the last load or save.
    #[serde(skip)]
    pub disk: Option<OnDisk>,
}

/// A note's last loaded or saved state: text, strokes and metadata as JSON.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OnDisk {
    text: String,
    strokes: String,
    meta: String,
}

impl Default for Note {
    fn default() -> Self {
        let t = now();
        Note {
            id: new_id(),
            text: String::new(),
            color: DEFAULT_COLOR.into(),
            width: DEFAULT_SIZE.0,
            height: DEFAULT_SIZE.1,
            x: None,
            y: None,
            pinned: false,
            text_scale: None,
            visible: true,
            mode: "text".into(),
            strokes: Vec::new(),
            pictures: Vec::new(),
            created: t,
            updated: t,
            disk: None,
        }
    }
}

impl Note {
    pub fn title(&self) -> String {
        for line in self.text.lines() {
            let line =
                line.trim().trim_start_matches(['#', '>', '-', '*', '+', ' ']).replace("[ ] ", "").replace("[x] ", "");
            let line = line.trim();
            if !line.is_empty() {
                return line.chars().take(60).collect();
            }
        }
        if !self.strokes.is_empty() {
            "Drawing"
        } else if !self.pictures.is_empty() {
            "Image"
        } else {
            "Empty note"
        }
        .into()
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.strokes.is_empty() && self.pictures.is_empty()
    }
}

pub struct NoteStore {
    pub dir: PathBuf,
}

impl NoteStore {
    pub fn new(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        Ok(NoteStore { dir })
    }

    fn md(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.md"))
    }

    fn json(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// A setting from `settings.conf` (`key=value` lines) in the notes folder.
    pub fn setting(&self, key: &str) -> Option<String> {
        let text = fs::read_to_string(self.dir.join(SETTINGS)).ok()?;
        text.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string()))
    }

    pub fn set_setting(&self, key: &str, value: &str) -> io::Result<()> {
        let path = self.dir.join(SETTINGS);
        let old = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err),
        };
        let mut lines: Vec<String> =
            old.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key)).map(String::from).collect();
        lines.push(format!("{key}={value}"));
        atomic_write(&path, lines.join("\n") + "\n")
    }

    pub fn new_note_size(&self) -> (i32, i32) {
        self.setting(NOTE_SIZE_SETTING)
            .and_then(|value| {
                let (width, height) = value.split_once('x')?;
                Some((width.parse().ok()?, height.parse().ok()?))
            })
            .filter(|&(width, height)| {
                (MIN_NOTE_SIZE.0..=MAX_NOTE_SIZE).contains(&width)
                    && (MIN_NOTE_SIZE.1..=MAX_NOTE_SIZE).contains(&height)
            })
            .unwrap_or(DEFAULT_SIZE)
    }

    pub fn set_new_note_size(&self, width: i32, height: i32) -> io::Result<()> {
        self.set_setting(NOTE_SIZE_SETTING, &format!("{width}x{height}"))
    }

    pub fn avoid_overlap(&self) -> bool {
        self.setting("avoid-note-overlap").and_then(|value| value.parse().ok()).unwrap_or(true)
    }

    pub fn rich_copy(&self) -> bool {
        self.setting("copy-all-format").as_deref() != Some("plain")
    }

    pub fn pin_new_notes(&self) -> bool {
        self.setting(PIN_NEW_NOTES_SETTING).and_then(|value| value.parse().ok()).unwrap_or(true)
    }

    pub fn set_pin_new_notes(&self, pinned: bool) -> io::Result<()> {
        self.set_setting(PIN_NEW_NOTES_SETTING, if pinned { "true" } else { "false" })
    }

    pub fn new_note_position(&self) -> NotePosition {
        self.setting(NEW_NOTE_POSITION_SETTING).and_then(|value| NotePosition::from_setting(&value)).unwrap_or_default()
    }

    pub fn set_new_note_position(&self, position: NotePosition) -> io::Result<()> {
        self.set_setting(NEW_NOTE_POSITION_SETTING, position.setting_value())
    }

    pub fn load_all(&self) -> Vec<Note> {
        let mut notes: Vec<Note> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                (path.extension()? == "json").then(|| self.load(path.file_stem()?.to_str()?))?
            })
            .collect();
        notes.sort_by(|a, b| a.created.total_cmp(&b.created));
        notes
    }

    pub fn load(&self, id: &str) -> Option<Note> {
        let meta = fs::read_to_string(self.json(id)).ok()?;
        let mut note: Note = serde_json::from_str(&meta).ok()?;
        note.id = id.into();
        note.text = match fs::read_to_string(self.md(id)) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
            Err(err) => {
                // Not UTF-8, or unreadable: leave it alone rather than load it
                // empty and later save that over it.
                eprintln!("realer-xpad: skipping note {id}: {}: {err}", self.md(id).display());
                return None;
            }
        };
        if !COLORS.contains(&note.color.as_str()) {
            note.color = DEFAULT_COLOR.into();
        }
        note.disk = Some(OnDisk { text: note.text.clone(), strokes: strokes_json(&note)?, meta: meta_json(&note)? });
        Some(note)
    }

    /// Write whatever changed. Changing the text or drawing updates `updated`;
    /// colour, size, position and visibility don't. Returns whether anything
    /// was written.
    pub fn save(&self, note: &mut Note) -> io::Result<bool> {
        let strokes = strokes_json(note).ok_or_else(|| io::Error::other("strokes"))?;
        let disk = note.disk.take();
        let edited = disk.as_ref().is_some_and(|d| d.text != note.text || d.strokes != strokes);
        if edited {
            note.updated = now();
        }
        let result = self.write(note, disk.as_ref(), strokes);
        if result.is_err() {
            note.disk = disk; // try again next time
        }
        result
    }

    fn write(&self, note: &mut Note, disk: Option<&OnDisk>, strokes: String) -> io::Result<bool> {
        let md = self.md(&note.id);
        let mut wrote = false;
        if disk.is_none_or(|d| d.text != note.text) {
            if let Some(d) = disk
                && let Ok(current) = fs::read_to_string(&md)
                && current != d.text
            {
                // Edited elsewhere since we last read it: keep that version too.
                self.trash_copy(&md, &format!("{}-{}.md", note.id, now() as u64))?;
            }
            atomic_write(&md, &note.text)?;
            wrote = true;
        }
        let meta = meta_json(note).ok_or_else(|| io::Error::other("metadata"))?;
        if disk.is_none_or(|d| d.meta != meta) {
            atomic_write(&self.json(&note.id), &meta)?;
            wrote = true;
        }
        note.disk = Some(OnDisk { text: note.text.clone(), strokes, meta });
        Ok(wrote)
    }

    fn trash(&self) -> io::Result<PathBuf> {
        let trash = self.dir.join("trash");
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&trash)?;
        Ok(trash)
    }

    fn trash_copy(&self, path: &Path, name: &str) -> io::Result<()> {
        fs::copy(path, self.trash()?.join(name)).map(drop)
    }

    pub fn delete(&self, id: &str) -> io::Result<()> {
        let trash = self.trash()?;
        // Metadata first: a note without its .json no longer loads, while a
        // .json without its .md would load as an empty note.
        for path in [self.json(id), self.md(id)] {
            if path.exists() {
                fs::rename(&path, trash.join(path.file_name().unwrap()))?;
            }
        }
        Ok(())
    }

    pub fn restore(&self, id: &str) -> Option<Note> {
        let trash = self.dir.join("trash");
        for name in [format!("{id}.md"), format!("{id}.json")] {
            if trash.join(&name).exists() {
                fs::rename(trash.join(&name), self.dir.join(&name)).ok()?;
            }
        }
        self.load(id)
    }
}

/// The drawing, pictures included, to tell whether it changed.
fn strokes_json(note: &Note) -> Option<String> {
    serde_json::to_string(&(&note.strokes, &note.pictures)).ok()
}

/// Save a PNG to `images/` in the notes folder `dir`; returns the name notes refer to it by.
pub fn save_image(dir: &Path, png: &[u8]) -> io::Result<String> {
    let images = dir.join("images");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&images)?;
    let name = format!("images/{}.png", new_id());
    atomic_write(&dir.join(&name), png)?;
    Ok(name)
}

fn meta_json(note: &Note) -> Option<String> {
    serde_json::to_string_pretty(note).ok()
}

/// Write to a temporary file, flush it to disk, then rename it over `path`, so a
/// crash leaves either the old or the new content, never an empty file.
pub(crate) fn atomic_write(path: &Path, content: impl AsRef<[u8]>) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    file.write_all(content.as_ref())?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, NoteStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = NoteStore::new(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn save_and_load_roundtrip() {
        let (_d, store) = store();
        let stroke = Stroke::new("pen", "ink", 2.0, vec![(1.0, 2.0, 1.0)]);
        let mut note = Note {
            text: "# Hi\nthere".into(),
            color: "mint".into(),
            x: Some(10),
            y: Some(20),
            strokes: vec![stroke],
            ..Default::default()
        };
        store.save(&mut note).unwrap();
        assert_eq!(fs::read_to_string(store.md(&note.id)).unwrap(), "# Hi\nthere");
        assert_eq!(store.load(&note.id).unwrap(), note);
    }

    #[test]
    fn settings_are_kept_beside_the_notes() {
        let (_d, store) = store();
        assert_eq!(store.setting("text-scale"), None);
        store.set_setting("text-scale", "1.25").unwrap();
        store.set_setting("other", "x").unwrap();
        store.set_setting("text-scale", "0.9").unwrap();
        assert_eq!(store.setting("text-scale").as_deref(), Some("0.9"));
        assert_eq!(store.setting("other").as_deref(), Some("x"));
        assert!(store.load_all().is_empty(), "settings are not a note");
    }

    #[test]
    fn load_all_sorted_by_creation() {
        let (_d, store) = store();
        let mut a = Note { text: "a".into(), created: 2.0, ..Default::default() };
        let mut b = Note { text: "b".into(), created: 1.0, ..Default::default() };
        store.save(&mut a).unwrap();
        store.save(&mut b).unwrap();
        let texts: Vec<_> = store.load_all().into_iter().map(|n| n.text).collect();
        assert_eq!(texts, ["b", "a"]);
    }

    #[test]
    fn delete_moves_to_trash_and_restore() {
        let (_d, store) = store();
        let mut note = Note { text: "bye".into(), ..Default::default() };
        store.save(&mut note).unwrap();
        store.delete(&note.id).unwrap();
        assert!(store.load_all().is_empty());
        assert!(store.dir.join("trash").join(format!("{}.md", note.id)).exists());
        assert_eq!(store.restore(&note.id).unwrap().text, "bye");
    }

    #[test]
    fn unreadable_text_is_skipped_and_left_alone() {
        let (_d, store) = store();
        let mut note = Note { text: "x".into(), ..Default::default() };
        store.save(&mut note).unwrap();
        fs::write(store.md(&note.id), b"caf\xe9 latin-1").unwrap();
        assert!(store.load_all().is_empty(), "not loaded as an empty note");
        assert_eq!(fs::read(store.md(&note.id)).unwrap(), b"caf\xe9 latin-1");
    }

    #[test]
    fn only_changes_are_written_and_only_edits_count_as_edits() {
        let (_d, store) = store();
        let mut note = Note { text: "a".into(), updated: 1.0, ..Default::default() };
        assert!(store.save(&mut note).unwrap(), "a new note is written");
        assert!(!store.save(&mut note).unwrap(), "nothing changed");
        note.width = 400;
        assert!(store.save(&mut note).unwrap());
        assert_eq!(note.updated, 1.0, "resizing isn't an edit");
        note.text = "b".into();
        store.save(&mut note).unwrap();
        assert!(note.updated > 1.0);
        let mut loaded = store.load(&note.id).unwrap();
        assert!(!store.save(&mut loaded).unwrap(), "loading then saving changes nothing");
    }

    #[test]
    fn edits_made_elsewhere_are_kept() {
        let (_d, store) = store();
        let mut note = Note { text: "mine".into(), ..Default::default() };
        store.save(&mut note).unwrap();
        fs::write(store.md(&note.id), "edited in vim").unwrap();
        note.width = 500;
        store.save(&mut note).unwrap();
        assert_eq!(fs::read_to_string(store.md(&note.id)).unwrap(), "edited in vim", "text untouched");
        note.text = "mine, changed".into();
        store.save(&mut note).unwrap();
        let kept: Vec<_> = fs::read_dir(store.dir.join("trash")).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read_to_string(&kept[0]).unwrap(), "edited in vim");
    }

    #[test]
    fn pictures_are_saved_with_the_note() {
        use crate::drawing::Picture;
        use std::os::unix::fs::PermissionsExt;
        let (_d, store) = store();
        let mut note = Note::default();
        store.save(&mut note).unwrap();
        assert!(!fs::read_to_string(store.json(&note.id)).unwrap().contains("images"), "no empty list in old notes");
        let name = save_image(&store.dir, b"png").unwrap();
        assert!(name.starts_with("images/") && name.ends_with(".png"));
        assert_eq!(fs::read(store.dir.join(&name)).unwrap(), b"png");
        assert_eq!(fs::metadata(store.dir.join(&name)).unwrap().permissions().mode() & 0o777, 0o600);
        note.pictures.push(Picture::new(&name, (10.0, 20.0), (30.0, 40.0)));
        let updated = note.updated;
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(store.save(&mut note).unwrap());
        assert!(note.updated > updated, "adding a picture is an edit");
        assert_eq!(store.load(&note.id).unwrap().pictures, note.pictures);
        assert!(!note.is_empty());
        assert_eq!(note.title(), "Image");
    }

    #[test]
    fn notes_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let store = NoteStore::new(d.path().join("notes")).unwrap();
        let mut note = Note::default();
        store.save(&mut note).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&store.dir), 0o700);
        assert_eq!(mode(&store.md(&note.id)), 0o600);
        assert_eq!(mode(&store.json(&note.id)), 0o600);
    }

    #[test]
    fn corrupt_and_unknown_fields_are_tolerated() {
        let (_d, store) = store();
        fs::write(store.dir.join("bad.json"), "{not json").unwrap();
        fs::write(store.dir.join("old.json"), r#"{"color": "neon", "future_field": 1}"#).unwrap();
        let notes = store.load_all();
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].id.as_str(), notes[0].color.as_str(), notes[0].text.as_str()), ("old", "yellow", ""));
    }

    #[test]
    fn reads_notes_written_by_the_python_version() {
        let (_d, store) = store();
        let meta = r#"{"id": "abc", "color": "sky", "width": 280, "height": 250, "x": null, "y": null,
            "pinned": true, "visible": false, "mode": "draw",
            "strokes": [{"tool": "pen", "color": "ink", "width": 2.0, "points": [[1.0, 2.0, 0.5]]}],
            "created": 1.5, "updated": 2.5}"#;
        fs::write(store.dir.join("abc.json"), meta).unwrap();
        fs::write(store.dir.join("abc.md"), "- [ ] hi").unwrap();
        let note = store.load("abc").unwrap();
        assert_eq!((note.color.as_str(), note.width, note.pinned, note.visible), ("sky", 280, true, false));
        assert_eq!(note.strokes[0].points, [(1.0, 2.0, 0.5)]);
        assert_eq!(note.text, "- [ ] hi");
    }

    #[test]
    fn smart_position_avoids_notes_and_handles_negative_origins() {
        let area = (-600, 0, 600, 400);
        let obstacles = [(-300, 200, 300, 200)];
        assert_eq!(smart_position(area, (200, 100), (-200, 300), &obstacles, 8, None), (-200, 92));
        assert_eq!(smart_position(area, (600, 400), (0, 0), &obstacles, 8, None), (-600, 0));
    }

    #[test]
    fn smart_position_keeps_a_clear_preferred_position() {
        let area = (0, 0, 1000, 600);
        let obstacles = [(0, 0, 200, 200)];
        assert_eq!(smart_position(area, (300, 200), (684, 384), &obstacles, 8, None), (684, 384));
        assert_eq!(smart_position(area, (300, 200), (684, 384), &[], 8, None), (684, 384));
    }

    #[test]
    fn bottom_right_prefers_above_before_other_sides() {
        let area = (0, 0, 1000, 600);
        let obstacles = [(684, 384, 300, 200)];
        assert_eq!(smart_position(area, (300, 200), (684, 384), &obstacles, 8, None), (684, 176));
    }

    #[test]
    fn source_note_prefers_the_position_directly_above() {
        let area = (0, 0, 1200, 800);
        let source = (600, 500, 300, 200);
        let anchor = (source.0, source.1 - 200 - 8);
        assert_eq!(smart_position(area, (300, 200), anchor, &[source], 8, Some(source)), anchor);
    }

    #[test]
    fn source_note_falls_back_to_the_nearest_side_when_above_is_unavailable() {
        let area = (0, 0, 1000, 600);
        let source = (350, 0, 300, 200);
        let anchor = (source.0, source.1 - 200 - 8);
        assert_eq!(smart_position(area, (300, 200), anchor, &[source], 8, Some(source)), (42, 0));
    }

    #[test]
    fn full_area_minimizes_overlap() {
        let obstacles = [(0, 0, 100, 100), (80, 0, 20, 100)];
        assert_eq!(smart_position((0, 0, 100, 100), (50, 100), (50, 0), &obstacles, 8, None), (30, 0));
    }

    #[test]
    fn new_settings_defaults_and_persist() {
        let (_dir, store) = store();
        assert_eq!(store.new_note_size(), (300, 200));
        assert!(store.avoid_overlap());
        assert!(store.rich_copy());
        store.set_setting("avoid-note-overlap", "false").unwrap();
        store.set_setting("copy-all-format", "plain").unwrap();
        store.set_new_note_size(420, 260).unwrap();
        assert!(!store.avoid_overlap());
        assert!(!store.rich_copy());
        assert_eq!(store.new_note_size(), (420, 260));
    }

    #[test]
    fn new_note_position_defaults_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let store = NoteStore::new(dir.path()).unwrap();
        assert_eq!(store.new_note_position(), NotePosition::BottomRight);

        store.set_new_note_position(NotePosition::TopLeft).unwrap();
        assert_eq!(store.new_note_position(), NotePosition::TopLeft);

        fs::write(store.dir.join(SETTINGS), "new-note-position=not-a-position\n").unwrap();
        assert_eq!(store.new_note_position(), NotePosition::BottomRight);
    }

    #[test]
    fn note_position_coordinates_cover_all_anchors() {
        let area = (100, 200, 1000, 800);
        assert_eq!(NotePosition::TopLeft.coordinates(area, 300, 200, 16), (116, 216));
        assert_eq!(NotePosition::TopRight.coordinates(area, 300, 200, 16), (784, 216));
        assert_eq!(NotePosition::BottomLeft.coordinates(area, 300, 200, 16), (116, 784));
        assert_eq!(NotePosition::BottomRight.coordinates(area, 300, 200, 16), (784, 784));
        assert_eq!(NotePosition::Center.coordinates(area, 300, 200, 16), (450, 500));
        assert_eq!(NotePosition::BottomRight.coordinates((0, 0, 100, 100), 300, 300, 16), (0, 0));
    }

    #[test]
    fn titles() {
        let title = |text: &str| Note { text: text.into(), ..Default::default() }.title();
        assert_eq!(title("\n## Shopping list\n- milk"), "Shopping list");
        assert_eq!(title("- [ ] call mom"), "call mom");
        assert_eq!(title(""), "Empty note");
        let drawing = Note { strokes: vec![Stroke::new("pen", "ink", 1.0, vec![])], ..Default::default() };
        assert_eq!(drawing.title(), "Drawing");
    }

    #[test]
    fn timestamps_roundtrip_exactly() {
        for i in 0..1000 {
            let note = Note { created: 1.791748070436144e9 + i as f64 * 0.000_137, ..Default::default() };
            let back: Note = serde_json::from_str(&serde_json::to_string(&note).unwrap()).unwrap();
            assert_eq!(back.created.to_bits(), note.created.to_bits(), "{}", note.created);
        }
    }

    #[test]
    fn ids_are_unique_hex() {
        let (a, b) = (new_id(), new_id());
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
