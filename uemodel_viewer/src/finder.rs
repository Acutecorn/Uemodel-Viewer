//! The "Files" tab: find model files under a folder.

use crate::theme;
use crate::{
    console,
    library::{self, Library},
    regames::{self, ReSettings},
    settings, ucas,
};

use chrono::{DateTime, Local};
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use std::{
    collections::BTreeSet,
    cmp::Ordering,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant, SystemTime},
};
use walkdir::WalkDir;

/// How long a selection has to rest before it is previewed, so that holding an
/// arrow key does not load every model on the way.
const PREVIEW_DELAY: Duration = Duration::from_millis(150);

struct FoundFile {
    name: String,
    path: PathBuf,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    /// Name in the library.
    key: String,
    /// Path below the scanned folder, lowercase, for searching.
    searched: String,
    /// The folder of the root it is in. Empty for files straight in the root.
    top: String,
    /// The RE Engine game, for `.mesh.NUMBER` files.
    game: Option<String>,
    /// Whether an RE Engine mesh is a character and not a prop, weapon or stage.
    character: bool,
}

/// Which file types the list shows.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Format {
    UeModel,
    Pskx,
    Uasset,
    Obj,
    Fbx,
    Ucas,
    /// Hides these model files and keeps the RE Engine meshes. Only offered while those are shown.
    ReEngine,
    All,
}

impl Format {
    const ALL: [Format; 8] = [Self::UeModel, Self::Pskx, Self::Uasset, Self::Obj, Self::Fbx, Self::Ucas, Self::ReEngine, Self::All];

    /// The format of a model file by its extension. RE Engine meshes are told apart elsewhere.
    fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "uemodel" => Some(Self::UeModel),
            "psk" | "pskx" => Some(Self::Pskx),
            "uasset" => Some(Self::Uasset),
            "obj" => Some(Self::Obj),
            "fbx" => Some(Self::Fbx),
            "ucas" => Some(Self::Ucas),
            _ => None,
        }
    }

    /// The name kept in the session file.
    fn key(self) -> &'static str {
        match self {
            Self::UeModel => "uemodel",
            Self::Pskx => "pskx",
            Self::Uasset => "uasset",
            Self::Obj => "obj",
            Self::Fbx => "fbx",
            Self::Ucas => "ucas",
            // The name sessions saved before this was called "All".
            Self::All => "both",
            Self::ReEngine => "reengine",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::UeModel => ".uemodel",
            Self::Pskx => ".pskx / .psk",
            Self::Uasset => ".uasset",
            Self::Obj => ".obj",
            Self::Fbx => ".fbx",
            Self::Ucas => ".ucas",
            Self::All => "All",
            Self::ReEngine => ".mesh",
        }
    }

    fn matches(self, path: &Path) -> bool {
        Self::of(path).is_some_and(|format| self == Self::All || self == format)
    }
}

enum ScanMessage {
    Warning(String),
    Progress(usize),
    Found(FoundFile),
    Finished,
}

#[derive(Clone, Copy, PartialEq)]
enum SortColumn {
    Name,
    Path,
    Modified,
    Created,
}

const COLUMNS: [(SortColumn, &str); 4] = [
    (SortColumn::Name, "Name"),
    (SortColumn::Path, "Path"),
    (SortColumn::Modified, "Modified date"),
    (SortColumn::Created, "Created date"),
];

/// Something the app has to do with a model picked in the list.
pub enum Request {
    /// Show these in the viewer.
    Open(Vec<PathBuf>),
    /// Add these to what the viewer shows.
    Add(Vec<PathBuf>),
    SendToBlender(Vec<PathBuf>),
    /// Show the model beside the list.
    Preview(PathBuf),
}

enum Action {
    Open(Vec<PathBuf>),
    Add(Vec<PathBuf>),
    SendToBlender(Vec<PathBuf>),
    ShowLocation(PathBuf),
    CopyPath(Vec<PathBuf>),
    ToggleFavorite(usize),
    Delete(Vec<PathBuf>),
    /// The folders these models are in, with everything inside.
    DeleteFolders(Vec<PathBuf>),
}

pub struct Finder {
    root: Option<PathBuf>,
    results: Vec<FoundFile>,
    sorted_indices: Vec<usize>,
    format: Format,
    /// Whether to list RE Engine meshes, and the folders to look for them in.
    re: ReSettings,
    /// `None` shows every game.
    game_filter: Option<String>,
    characters_only: bool,
    /// The games that have meshes in the results.
    found_games: BTreeSet<String>,
    /// The formats that have files in the results.
    found_formats: BTreeSet<Format>,
    sort_column: SortColumn,
    sort_ascending: bool,
    /// The row the keyboard is on, which is also the one previewed.
    selected: Option<usize>,
    /// Every highlighted row, `selected` included.
    picked: BTreeSet<usize>,
    /// Where a Shift selection starts.
    anchor: Option<usize>,
    scanned_count: usize,
    /// `Some` while a scan is running.
    receiver: Option<Receiver<ScanMessage>>,
    /// Set `root` without scanning it until the list is first shown.
    pending_scan: bool,
    status: String,
    /// Folders directly inside the root, such as the games in an FModel export.
    folders: Vec<String>,
    /// Folders the user has switched off. New folders start out shown.
    hidden_folders: BTreeSet<String>,
    library: Library,
    query: String,
    favorites_only: bool,
    tag_filter: Option<String>,
    /// The tags being typed, and the file they belong to.
    tag_edit: Option<(String, String)>,
    preview: bool,
    /// A selection waiting to be previewed.
    pending_preview: Option<(PathBuf, Instant)>,
    scroll_to_selected: bool,
}

impl Default for Finder {
    fn default() -> Self {
        Self {
            root: None,
            results: Vec::new(),
            sorted_indices: Vec::new(),
            format: Format::UeModel,
            re: ReSettings::default(),
            game_filter: None,
            characters_only: true,
            found_games: BTreeSet::new(),
            found_formats: BTreeSet::new(),
            sort_column: SortColumn::Name,
            sort_ascending: true,
            selected: None,
            picked: BTreeSet::new(),
            anchor: None,
            scanned_count: 0,
            receiver: None,
            pending_scan: false,
            status: "Choose a folder to begin.".to_owned(),
            folders: Vec::new(),
            hidden_folders: BTreeSet::new(),
            library: Library::default(),
            query: String::new(),
            favorites_only: false,
            tag_filter: None,
            tag_edit: None,
            preview: true,
            pending_preview: None,
            scroll_to_selected: false,
        }
    }
}

impl Finder {
    pub fn load() -> Self {
        let file = settings::data_dir().map(|d| d.join("library.json"));
        Self { library: Library::load(file), ..Self::default() }
    }

    /// The choices that are kept between runs: format and hidden folders.
    pub fn remembered(&self) -> (&'static str, Vec<String>) {
        (self.format.key(), self.hidden_folders.iter().cloned().collect())
    }

    pub fn remember(&mut self, format: &str, hidden: &[String]) {
        if let Some(format) = Format::ALL.into_iter().find(|f| f.key() == format) {
            self.format = format;
        }
        self.hidden_folders = hidden.iter().cloned().collect();
    }

    /// Called every frame with the settings. A change rescans, since what is
    /// found depends on the RE Engine folders.
    pub fn configure_re(&mut self, re: &ReSettings) {
        // Session restore can select a hidden option even when scan settings are unchanged.
        if self.format == Format::ReEngine && !re.show_in_files {
            self.format = Format::UeModel;
        }
        if self.re == *re {
            return;
        }
        self.re = re.clone();
        if !re.show_in_files {
            self.game_filter = None;
        }
        // Disabling the only scan source must also clear its results and detach its worker.
        if self.root.is_some() || re.show_in_files || self.receiver.is_some() || !self.results.is_empty() {
            self.pending_scan = true;
        }
    }

    fn choose_root(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.scan(path);
        }
    }

    /// List `root` the next time the tab is shown.
    pub fn use_folder(&mut self, root: PathBuf) {
        self.root = Some(root);
        self.pending_scan = true;
    }

    pub fn scan(&mut self, root: PathBuf) {
        self.root = Some(root.clone());
        self.begin_scan(Some(root));
    }

    /// Scan `root` and, when they are switched on, the RE Engine folders.
    fn begin_scan(&mut self, root: Option<PathBuf>) {
        self.pending_scan = false;
        self.results.clear();
        self.sorted_indices.clear();
        self.selected = None;
        self.picked.clear();
        self.pending_preview = None;
        self.scanned_count = 0;
        self.status = "Scanning…".to_owned();
        self.found_games.clear();
        self.found_formats.clear();
        self.folders = root.as_deref().map(subfolders).unwrap_or_default();
        self.hidden_folders.retain(|h| self.folders.contains(h));

        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        // The chosen folder accepts every enabled format. Settings add mesh-only roots.
        let show_re = self.re.show_in_files;
        let mut jobs: Vec<(PathBuf, bool)> = root.into_iter().map(|r| (r, false)).collect();
        if show_re {
            jobs.extend(self.re.folders.iter().cloned().map(|f| (f, true)));
        }

        thread::spawn(move || {
            let mut scanned = 0usize;
            // Scan the chosen root first so overlapping folders keep its subfolder filters.
            let mut scanned_roots = Vec::<PathBuf>::new();
            for (root, mesh_only) in &jobs {
                let absolute = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
                if scanned_roots.iter().any(|previous| absolute.starts_with(previous)) {
                    continue;
                }
                let entries = WalkDir::new(root).follow_links(false).into_iter().filter_entry(|entry| {
                    if scanned_roots.is_empty() || !entry.file_type().is_dir() {
                        return true;
                    }
                    let dir = absolute.join(entry.path().strip_prefix(root).unwrap_or(entry.path()));
                    !scanned_roots.contains(&dir)
                });
                for entry in entries {
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(e) => {
                            let _ = tx.send(ScanMessage::Warning(format!("Scan: {e}")));
                            continue;
                        }
                    };
                    scanned += 1;
                    let path = entry.path();
                    if entry.file_type().is_file() {
                        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        // (stem, mesh number) of an RE Engine mesh; the first bytes tell a real mesh from a file that is just named like one.
                        let re_mesh = show_re.then(|| regames::parse_mesh_name(&file_name)).flatten().filter(|_| is_re_mesh(path));
                        if re_mesh.is_some() || (!mesh_only && Format::of(path).is_some_and(|f| f != Format::Uasset || ucas::is_mesh_uasset(path))) {
                            let metadata = fs::metadata(path).ok();
                            let mut searched = path.strip_prefix(root).unwrap_or(path).to_string_lossy().to_lowercase();
                            let (name, game, character) = match re_mesh {
                                Some((stem, number)) => {
                                    let game = regames::game_label(number);
                                    searched.push(' ');
                                    searched.push_str(&game.to_lowercase());
                                    (regames::display_name(stem, number), Some(game), regames::is_character(path, stem))
                                }
                                None => (file_name, None, false),
                            };
                            let found = FoundFile {
                                name,
                                game,
                                character,
                                path: path.to_path_buf(),
                                modified: metadata.as_ref().and_then(|m| m.modified().ok()),
                                created: metadata.as_ref().and_then(|m| m.created().ok()),
                                key: library::key(path),
                                top: if *mesh_only { String::new() } else { top_folder(root, path) },
                                searched,
                            };
                            if tx.send(ScanMessage::Found(found)).is_err() {
                                return;
                            }
                        }
                    }
                    if scanned % 128 == 0 && tx.send(ScanMessage::Progress(scanned)).is_err() {
                        return;
                    }
                }
                scanned_roots.push(absolute);
            }
            let _ = tx.send(ScanMessage::Progress(scanned));
            let _ = tx.send(ScanMessage::Finished);
        });
    }

    /// Collect scan results. Call every frame, whichever tab is showing.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.receiver else { return };
        loop {
            match receiver.try_recv() {
                Ok(ScanMessage::Progress(count)) => self.scanned_count = count,
                Ok(ScanMessage::Warning(message)) => console::warn(message),
                Ok(ScanMessage::Found(item)) => {
                    if let Some(game) = item.game.as_ref().filter(|g| !self.found_games.contains(*g)) {
                        self.found_games.insert(game.clone());
                    }
                    let format = if item.game.is_some() { Some(Format::ReEngine) } else { Format::of(&item.path) };
                    self.found_formats.extend(format);
                    self.sorted_indices.push(self.results.len());
                    self.results.push(item);
                }
                Err(TryRecvError::Empty) => break,
                Ok(ScanMessage::Finished) | Err(TryRecvError::Disconnected) => {
                    self.receiver = None;
                    // Show everything rather than an empty list when the folder
                    // has nothing in the chosen format.
                    if !self.results.is_empty() && !self.format_options().contains(&self.format) {
                        self.format = Format::All;
                    }
                    self.refresh_sort();
                    self.status = format!("Finished scanning {} entries.", self.scanned_count);
                    console::info(format!("Scan finished: {} model file(s) found.", self.results.len()));
                    break;
                }
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// What the Format menu offers: the formats found, then "All".
    fn format_options(&self) -> Vec<Format> {
        self.found_formats.iter().copied().chain([Format::All]).collect()
    }

    fn refresh_sort(&mut self) {
        let (column, ascending, results) = (self.sort_column, self.sort_ascending, &self.results);
        self.sorted_indices = (0..results.len()).collect();
        self.sorted_indices.sort_by(|&a, &b| {
            let (left, right) = (&results[a], &results[b]);
            let order = match column {
                SortColumn::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                SortColumn::Path => left.path.to_string_lossy().to_lowercase().cmp(&right.path.to_string_lossy().to_lowercase()),
                SortColumn::Modified => compare_dates(left.modified, right.modified),
                SortColumn::Created => compare_dates(left.created, right.created),
            };
            if ascending { order } else { order.reverse() }
        });
    }

    fn set_sort(&mut self, column: SortColumn) {
        self.sort_ascending = self.sort_column != column || !self.sort_ascending;
        self.sort_column = column;
        self.refresh_sort();
    }

    fn is_favorite(&self, index: usize) -> bool {
        self.library.get(&self.results[index].key).is_some_and(|m| m.favorite)
    }

    fn tags(&self, index: usize) -> &[String] {
        self.library.get(&self.results[index].key).map_or(&[], |m| &m.tags)
    }

    /// The sorted results that pass the format, favorite, tag and search filters.
    fn visible(&self) -> Vec<usize> {
        let query = self.query.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        self.sorted_indices
            .iter()
            .copied()
            .filter(|&i| {
                let item = &self.results[i];
                let listed = match &item.game {
                    Some(game) => {
                    matches!(self.format, Format::ReEngine | Format::All)
                        && self.re.show_in_files
                        && self.game_filter.as_ref().is_none_or(|wanted| wanted == game)
                        && (!self.characters_only || item.character)
                    }
                    None => self.format.matches(&item.path),
                };
                listed
                    && !self.hidden_folders.contains(&item.top)
                    && (!self.favorites_only || self.is_favorite(i))
                    && self.tag_filter.as_ref().is_none_or(|tag| self.tags(i).contains(tag))
                    && matches_words(&words, &item.searched, self.tags(i))
            })
            .collect()
    }

    /// Select a result as a click would: Ctrl adds or removes it, Shift
    /// selects everything from the last plain click.
    fn select(&mut self, index: usize, modifiers: egui::Modifiers, visible: &[usize]) {
        let position = |i: usize| visible.iter().position(|&v| v == i);
        let range = self.anchor.and_then(position).zip(position(index)).filter(|_| modifiers.shift);
        let mut cursor = Some(index);
        if let Some((from, to)) = range {
            self.picked = visible[from.min(to)..=from.max(to)].iter().copied().collect();
        } else {
            if modifiers.command {
                if !self.picked.remove(&index) {
                    self.picked.insert(index);
                } else {
                    cursor = self.picked.iter().next().copied();
                }
            } else {
                self.picked = BTreeSet::from([index]);
            }
            self.anchor = Some(index);
        }
        if self.selected != cursor {
            self.selected = cursor;
            self.pending_preview = cursor.filter(|_| self.preview).map(|i| (self.results[i].path.clone(), Instant::now()));
        }
    }

    /// The highlighted files, in the order they are listed.
    fn picked_paths(&self, visible: &[usize]) -> Vec<PathBuf> {
        visible.iter().filter(|i| self.picked.contains(i)).map(|&i| self.results[i].path.clone()).collect()
    }

    /// Arrow keys and friends. Returns an action for Enter and S.
    fn keyboard(&mut self, ctx: &egui::Context, visible: &[usize], search: egui::Id) -> Option<Action> {
        let focused = ctx.memory(|m| m.focused());
        // The list can be moved while typing a search, but not while typing
        // tags or with a menu open.
        if focused.is_some_and(|id| id != search) || ctx.memory(|m| m.any_popup_open()) {
            return None;
        }
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        let current = self.selected.and_then(|s| visible.iter().position(|&i| i == s));
        let last = visible.len().checked_sub(1)?;
        use egui::Key;
        let mut target = None;
        for (key, step) in [(Key::ArrowDown, 1), (Key::ArrowUp, -1), (Key::PageDown, 20), (Key::PageUp, -20isize)] {
            // Several presses can arrive at once after a slow preview.
            let presses = ctx.input(|i| i.num_presses(key)) as isize;
            if presses > 0 {
                target = Some(current.map_or(0, |c| c.saturating_add_signed(step * presses).min(last)));
            }
        }
        if focused.is_none() {
            if pressed(Key::Home) {
                target = Some(0);
            }
            if pressed(Key::End) {
                target = Some(last);
            }
        }
        if let Some(position) = target {
            let shift = ctx.input(|i| i.modifiers.shift);
            self.select(visible[position], egui::Modifiers { shift, ..Default::default() }, visible);
            self.scroll_to_selected = true;
        }
        let index = self.selected.filter(|s| visible.contains(s))?;
        if pressed(Key::Enter) {
            return Some(Action::Open(self.picked_paths(visible)));
        }
        (focused.is_none() && pressed(Key::S)).then_some(Action::ToggleFavorite(index))
    }

    /// Which of the root's folders are listed.
    fn folder_menu(&mut self, ui: &mut egui::Ui) {
        ui.label("Show folders:");
        let total = self.folders.len();
        let shown = self.folders.iter().filter(|f| !self.hidden_folders.contains(*f)).count();
        let text = if shown == total { format!("All ({total})") } else { format!("{shown} of {total}") };
        let menu = egui::ComboBox::from_id_salt("folder_filter")
            .selected_text(text)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .height(400.0);
        let response = menu.show_ui(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Select all").clicked() {
                    self.hidden_folders.clear();
                }
                if ui.button("Select none").clicked() {
                    self.hidden_folders = self.folders.iter().cloned().collect();
                }
            });
            ui.separator();
            if self.folders.is_empty() {
                ui.label("The root folder has no folders in it.");
            }
            // With everything ticked, a click picks just that folder. After
            // that, clicks tick and untick as usual.
            let all_shown = self.hidden_folders.is_empty();
            let mut solo = None;
            for folder in &self.folders {
                let mut on = !self.hidden_folders.contains(folder);
                if ui.checkbox(&mut on, folder).changed() {
                    if all_shown {
                        solo = Some(folder.clone());
                    } else if on {
                        self.hidden_folders.remove(folder);
                    } else {
                        self.hidden_folders.insert(folder.clone());
                    }
                }
            }
            if let Some(only) = solo {
                self.hidden_folders = self.folders.iter().filter(|f| **f != only).cloned().collect();
            }
        });
        response.response.on_hover_text("Only models inside the ticked folders of the root folder are listed. Files directly in the root are always listed.");
    }

    /// The tag box for the selected file. Saves when the typing is done.
    fn tag_editor(&mut self, ui: &mut egui::Ui) {
        let key = self.selected.map(|i| self.results[i].key.clone());
        // The selection moved on while tags were being typed: keep them.
        if self.tag_edit.as_ref().is_some_and(|(k, _)| Some(k) != key.as_ref()) {
            self.save_tags();
        }
        let Some(index) = self.selected else { return };
        let mut text = match &self.tag_edit {
            Some((_, typed)) => typed.clone(),
            None => self.tags(index).join(", "),
        };
        ui.label("Tags:");
        let response = ui.add(egui::TextEdit::singleline(&mut text).hint_text("type tags, separated by commas").desired_width(260.0).margin(egui::vec2(8.0, 5.0)));
        if response.changed() {
            self.tag_edit = key.map(|k| (k, text));
        }
        if response.lost_focus() {
            self.save_tags();
        }
    }

    fn save_tags(&mut self) {
        if let Some((key, text)) = self.tag_edit.take() {
            self.library.update(&key, |mark| mark.tags = library::parse_tags(&text));
        }
    }

    fn export_csv(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("model_files.csv")
            .add_filter("CSV file", &["csv"])
            .save_file()
        else {
            return;
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut writer = csv::Writer::from_path(&path)?;
            writer.write_record(["Name", "Path", "Modified date", "Created date", "Favorite", "Tags"])?;
            for i in self.visible() {
                let item = &self.results[i];
                writer.write_record([
                    item.name.as_str(),
                    item.path.to_string_lossy().as_ref(),
                    format_time(item.modified).as_str(),
                    format_time(item.created).as_str(),
                    if self.is_favorite(i) { "yes" } else { "" },
                    self.tags(i).join(", ").as_str(),
                ])?;
            }
            writer.flush()?;
            Ok(())
        })();
        self.status = match result {
            Ok(()) => format!("Exported {} result(s) to {}.", self.visible().len(), path.display()),
            Err(error) => {
                console::error(format!("CSV export failed: {error}"));
                format!("CSV export failed: {error}")
            }
        };
    }

    /// Ask first, then move the models to the recycle bin and drop their rows.
    fn delete(&mut self, paths: &[PathBuf]) {
        let files: Vec<PathBuf> = paths.iter().flat_map(|p| with_companions(p)).collect();
        let mut question = match paths {
            [path] => format!("Move this model to the {BIN}?\n\n{}", path.display()),
            _ => format!("Move {} models to the {BIN}?", paths.len()),
        };
        if files.len() > paths.len() {
            question.push_str(&format!("\n\n{} file(s) that belong to it go too.", files.len() - paths.len()));
        }
        if paths.iter().any(|p| Format::of(p) == Some(Format::Ucas)) {
            question.push_str("\n\nA .ucas container holds many models. All of them will be removed.");
        }
        if !confirmed(question) {
            return;
        }
        let mut failed = 0;
        for file in &files {
            if let Err(e) = trash::delete(file) {
                failed += 1;
                console::error(format!("Could not move {} to the {BIN}: {e}", file.display()));
            }
        }
        self.drop_missing(paths);
        self.status = if failed == 0 {
            format!("Moved {} file(s) to the {BIN}.", files.len())
        } else {
            format!("{failed} file(s) could not be moved to the {BIN}. See the console.")
        };
    }

    /// Ask first, then move each model's folder to the recycle bin, textures
    /// and all.
    fn delete_folders(&mut self, paths: &[PathBuf]) {
        let folders = folders_of(paths);
        // Losing the whole library to one menu click is never what is meant.
        if let Some(folder) = folders.iter().find(|f| self.is_protected(f)) {
            self.status = format!("{} is or holds a folder being scanned, so it was not removed.", folder.display());
            console::warn(self.status.clone());
            return;
        }
        let inside = |path: &Path| folders.iter().any(|f| path.starts_with(f));
        let models: Vec<PathBuf> = self.results.iter().map(|f| f.path.clone()).filter(|p| inside(p)).collect();
        let files: usize = folders.iter().map(|f| WalkDir::new(f).into_iter().flatten().filter(|e| !e.file_type().is_dir()).count()).sum();
        let listed: Vec<String> = folders.iter().take(8).map(|f| f.display().to_string()).collect();
        let more = if folders.len() > listed.len() { "\n…" } else { "" };
        let question = format!(
            "Move {} folder(s) to the {BIN}?\n\n{}{more}\n\nEverything inside goes, subfolders included: {files} file(s), {} of them models in the list.",
            folders.len(),
            listed.join("\n"),
            models.len(),
        );
        if !confirmed(question) {
            return;
        }
        let mut failed = 0;
        for folder in &folders {
            if let Err(e) = trash::delete(folder) {
                failed += 1;
                console::error(format!("Could not move {} to the {BIN}: {e}", folder.display()));
            }
        }
        self.drop_missing(&models);
        if let Some(root) = &self.root {
            self.folders = subfolders(root);
        }
        self.status = if failed == 0 {
            format!("Moved {} folder(s) to the {BIN}.", folders.len())
        } else {
            format!("{failed} folder(s) could not be moved to the {BIN}. See the console.")
        };
    }

    /// Whether removing `folder` would take a scanned folder or a whole drive.
    fn is_protected(&self, folder: &Path) -> bool {
        let absolute = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let folder = absolute(folder);
        folder.parent().is_none() || self.root.iter().chain(&self.re.folders).any(|root| absolute(root).starts_with(&folder))
    }

    /// Remove the rows of those `paths` that are no longer on disk.
    fn drop_missing(&mut self, paths: &[PathBuf]) {
        self.results.retain(|f| !paths.contains(&f.path) || f.path.exists());
        // Row numbers have moved, so nothing stays selected.
        self.selected = None;
        self.anchor = None;
        self.picked.clear();
        self.pending_preview = None;
        self.found_formats = self.results.iter().filter_map(|f| if f.game.is_some() { Some(Format::ReEngine) } else { Format::of(&f.path) }).collect();
        if !self.format_options().contains(&self.format) {
            self.format = Format::All;
        }
        self.refresh_sort();
    }

    fn selected_path(&self) -> Option<PathBuf> {
        self.selected.and_then(|i| self.results.get(i)).map(|f| f.path.clone())
    }

    /// Draw the tab. `preview` draws the model beside the list. Returns what
    /// the user asked to do with a model, if anything.
    pub fn show(&mut self, ctx: &egui::Context, look: crate::appearance::Appearance, preview: impl FnOnce(&mut egui::Ui)) -> Option<Request> {
        let mut action = None;
        if self.pending_scan {
            match self.root.clone() {
                Some(root) if root.is_dir() => self.scan(root),
                Some(root) => {
                    self.pending_scan = false;
                    self.status = format!("The default folder was not found: {}", root.display());
                    console::warn(self.status.clone());
                }
                None => self.begin_scan(None),
            }
        }
        let search_id = egui::Id::new("finder_search");

        let game = look.game_theme;
        let themed = game.is_some();
        let stellar = game == Some(crate::appearance::GameTheme::StellarBlade);
        let silver_rows = game == Some(crate::appearance::GameTheme::Remake) && look.highlight.is_none();
        let pad = if themed { (ctx.available_rect().width() * 0.025).clamp(18.0, 48.0) as i8 } else { 0 };
        let mut preview = Some(preview);
        if themed && self.preview {
            let width = ctx.available_rect().width();
            egui::SidePanel::right("re4_preview")
                .default_width(width * 0.43)
                .width_range(200.0..=(width - 380.0).max(200.0))
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(pad, pad)))
                .show(ctx, |ui| {
                    let button = ui.available_height() > 260.0;
                    if button {
                        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                            let open = egui::Button::new(egui::RichText::new("Open in Viewer").size(18.0));
                            if ui.add_enabled(self.selected.is_some(), open).clicked() {
                                action = Some(Action::Open(self.picked_paths(&self.visible())));
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), preview.take().unwrap());
                        });
                    } else {
                        preview.take().unwrap()(ui);
                    }
                });
        }
        let mut toolbar = theme::frame(ctx, egui::Frame::side_top_panel(&ctx.style()));
        if themed {
            toolbar = toolbar.inner_margin(egui::Margin { left: pad, right: 12, top: pad, bottom: 10 });
        }
        egui::TopBottomPanel::top("finder_toolbar").frame(toolbar).show(ctx, |ui| {
            theme::align_toolbar(ui);
            let scanning = self.receiver.is_some();
            let shown = self.visible().len();
            if let Some(game) = game {
                ui.horizontal(|ui| {
                    let title = if stellar {
                        egui::RichText::new("Files").color(egui::Color32::from_rgb(232, 156, 79))
                    } else if game == crate::appearance::GameTheme::Original {
                        egui::RichText::new("Files").family(egui::FontFamily::Name("original".into()))
                    } else {
                        egui::RichText::new("FILES").family(egui::FontFamily::Proportional)
                    };
                    ui.label(title.size(33.0).strong());
                    ui.label(format!("  ·  {shown} results"));
                });
                ui.separator();
            }
            ui.horizontal_wrapped(|ui| {
                if theme::primary(ui, !scanning, "Choose folder…").clicked() {
                    self.choose_root();
                }
                if ui.add_enabled(self.root.is_some() && !scanning, egui::Button::new("Rescan")).clicked() {
                    if let Some(root) = self.root.clone() {
                        self.scan(root);
                    }
                }
                if ui.add_enabled(shown > 0, egui::Button::new("Export CSV…")).clicked() {
                    self.export_csv();
                }
                ui.separator();
                ui.label("Format:");
                egui::ComboBox::from_id_salt("format").selected_text(self.format.label()).show_ui(ui, |ui| {
                    for format in self.format_options() {
                        ui.selectable_value(&mut self.format, format, format.label());
                    }
                });
                if self.format == Format::ReEngine || self.format == Format::All && !self.found_games.is_empty() {
                    ui.label("RE Engine:");
                    let selected = self.game_filter.clone().unwrap_or_else(|| "All games".to_owned());
                    egui::ComboBox::from_id_salt("re_game").selected_text(selected).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.game_filter, None, "All games");
                        for game in &self.found_games {
                            ui.selectable_value(&mut self.game_filter, Some(game.clone()), game);
                        }
                    });
                    ui.checkbox(&mut self.characters_only, "Characters only")
                        .on_hover_text("Hide stages, props, weapons and items. Characters are recognized by the folders and names RE Engine games use.");
                }
                if ui.checkbox(&mut self.preview, "Preview").changed() {
                    let selected = self.selected_path().filter(|_| self.preview);
                    self.pending_preview = selected.map(|p| (p, Instant::now()));
                }
                if scanning || !themed {
                    ui.separator();
                }
                if scanning {
                    ui.spinner();
                    ui.label(format!("Scanning: {} entries checked, {shown} found", self.scanned_count));
                } else if !themed {
                    ui.label(format!("{shown} result(s)"));
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Search:");
                let search = egui::TextEdit::singleline(&mut self.query).id(search_id)
                    .hint_text("name, folder or tag  (Ctrl+F)").desired_width(280.0)
                    .margin(egui::vec2(8.0, 0.0)).vertical_align(egui::Align::Center)
                    .min_size(egui::vec2(0.0, ui.spacing().interact_size.y));
                ui.add(search);
                if ui.add_enabled(!self.query.is_empty(), egui::Button::new("✖")).on_hover_text("Clear the search").clicked() {
                    self.query.clear();
                }
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                    ui.memory_mut(|m| m.request_focus(search_id));
                }
                ui.separator();
                self.folder_menu(ui);
                ui.separator();
                // The date columns are hidden while the preview is open, so the
                // order can always be changed here too.
                ui.label("Sort by:");
                let mut sort = None;
                egui::ComboBox::from_id_salt("sort_by").selected_text(COLUMNS.iter().find(|c| c.0 == self.sort_column).map_or("", |c| c.1)).show_ui(ui, |ui| {
                    for (column, label) in COLUMNS {
                        if ui.selectable_label(self.sort_column == column, label).clicked() {
                            sort = Some((column, self.sort_ascending));
                        }
                    }
                });
                let (arrow, hint) = if self.sort_ascending { ("⏶", "Ascending: A to Z, oldest first") } else { ("⏷", "Descending: Z to A, newest first") };
                if ui.button(arrow).on_hover_text(hint).clicked() {
                    sort = Some((self.sort_column, !self.sort_ascending));
                }
                if let Some((column, ascending)) = sort {
                    self.sort_column = column;
                    self.sort_ascending = ascending;
                    self.refresh_sort();
                }
                ui.separator();
                ui.checkbox(&mut self.favorites_only, if stellar { "Favorites only" } else { "★ Favorites only" });
                let tags = self.library.all_tags();
                if self.tag_filter.as_ref().is_some_and(|t| !tags.contains(t)) {
                    self.tag_filter = None;
                }
                ui.label("Tag:");
                egui::ComboBox::from_id_salt("tag_filter").selected_text(self.tag_filter.as_deref().unwrap_or("Any")).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.tag_filter, None, "Any");
                    for tag in tags {
                        ui.selectable_value(&mut self.tag_filter, Some(tag.clone()), tag);
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label("Root:");
                let root = self.root.as_ref().map(|p| p.display().to_string());
                ui.add(egui::Label::new(root.unwrap_or_else(|| "No folder selected".to_owned())).truncate());
            });
        });

        // A selection the filters hide must not stay actionable. Tags being
        // typed are kept until the box is left.
        let visible = self.visible();
        if self.tag_edit.is_none() && self.selected.is_some_and(|s| !visible.contains(&s)) {
            self.selected = None;
            self.pending_preview = None;
        }
        self.picked.retain(|i| visible.contains(i));
        action = action.or(self.keyboard(ctx, &visible, search_id));

        let mut footer = theme::frame(ctx, egui::Frame::side_top_panel(&ctx.style()));
        if themed {
            footer = footer.inner_margin(egui::Margin { left: pad, right: 12, top: 10, bottom: pad });
        }
        egui::TopBottomPanel::bottom("finder_actions").frame(footer).show(ctx, |ui| {
            let selected = self.selected_path();
            let picked = self.picked_paths(&visible);
            ui.horizontal_wrapped(|ui| {
                let enabled = selected.is_some();
                if ui.add_enabled(enabled, egui::Button::new("Open in viewer")).clicked() {
                    action = Some(Action::Open(picked.clone()));
                }
                let add = ui.add_enabled(enabled, egui::Button::new("Add to viewer"));
                if add.on_hover_text("Show together with what the viewer has").clicked() {
                    action = Some(Action::Add(picked.clone()));
                }
                if theme::primary(ui, enabled, "Send to Blender").clicked() {
                    action = Some(Action::SendToBlender(picked.clone()));
                }
                if ui.add_enabled(enabled, egui::Button::new("Open file location")).clicked() {
                    action = selected.clone().map(Action::ShowLocation);
                }
                if ui.add_enabled(enabled, egui::Button::new("Copy path")).clicked() {
                    action = Some(Action::CopyPath(picked.clone()));
                }
                ui.separator();
                if picked.len() > 1 {
                    ui.strong(format!("{} selected", picked.len()));
                }
                self.tag_editor(ui);
                ui.label(&self.status);
            });
        });

        if self.preview && !themed {
            egui::SidePanel::right("finder_preview")
                .resizable(true)
                .default_width(ctx.screen_rect().width() * 0.4)
                .width_range(200.0..=(ctx.screen_rect().width() - 300.0).max(200.0))
                .frame(theme::frame(ctx, egui::Frame::NONE))
                .show(ctx, |ui| {
                    theme::tag(ui, "Preview");
                    preview.take().unwrap()(ui);
                });
        }

        let mut list = theme::frame(ctx, egui::Frame::central_panel(&ctx.style()));
        if themed {
            list = list.inner_margin(egui::Margin { left: pad, right: 12, top: 4, bottom: 4 });
        }
        egui::CentralPanel::default().frame(list).show(ctx, |ui| {
            theme::tag(ui, &format!("Models · {}", self.visible().len()));
            let mut clicked_sort = None;
            // Tags may just have changed.
            let visible = self.visible();
            // Rows grow with the font size.
            let text_height = ui.text_style_height(&egui::TextStyle::Body);
            let row_height = if stellar { (text_height + 17.0).max(40.0) } else { (text_height + 10.0).max(24.0) };
            // Dates make way for the preview.
            let dates = !self.preview;
            let picked = self.picked_paths(&visible);
            let scroll_to = std::mem::take(&mut self.scroll_to_selected)
                .then(|| visible.iter().position(|&i| Some(i) == self.selected))
                .flatten();
            // Keep the scrollbar and column handles out of the preview splitter's hit area.
            let name_id = ui.id().with(("preview_name_width", stellar));
            let name_width = ui.data(|d| d.get_temp::<f32>(name_id)).unwrap_or(220.0);
            let mut budget = 0.0;
            if self.preview {
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                ui.shrink_clip_rect(ui.max_rect());
                let star = if stellar { 0.0 } else { row_height + 4.0 + ui.spacing().item_spacing.x };
                budget = (ui.available_width() - star - 2.0 * ui.spacing().item_spacing.x
                    - ui.spacing().scroll.allocated_width() - 2.0).max(0.0);
            }
            let mut table = TableBuilder::new(ui)
                .id_salt(dates)
                .striped(!themed)
                .resizable(true)
                .sense(egui::Sense::click());
            if stellar {
                table = table.id_salt(("stellar", dates));
            } else {
                table = table.column(Column::exact(row_height + 4.0));
            }
            if themed {
                table = table.cell_layout(egui::Layout::left_to_right(egui::Align::Center));
            }
            if dates {
                table = table.column(Column::initial(260.0).at_least(100.0).clip(true))
                    .column(Column::remainder().at_least(120.0).clip(true))
                    .column(Column::initial(110.0).at_least(60.0).clip(true))
                    .column(Column::initial(145.0).at_least(120.0)).column(Column::initial(145.0).at_least(120.0));
            } else {
                // egui keeps resized widths across frames. Only a trailing remainder
                // automatically follows the panel, so reserve space for Tags first.
                let scale = (budget / 280.0).min(1.0);
                let name_max = (budget - 180.0 * scale).max(100.0 * scale);
                let name = name_width.clamp(100.0 * scale, name_max);
                let path_max = (budget - name - 60.0 * scale).max(120.0 * scale);
                table = table.column(Column::initial(name).at_least(100.0 * scale).at_most(name_max).clip(true))
                    .column(Column::initial((path_max - 50.0).max(120.0 * scale)).at_least(120.0 * scale).at_most(path_max).clip(true))
                    .column(Column::remainder().at_least(60.0 * scale).clip(true));
            }
            if let Some(row) = scroll_to {
                table = table.scroll_to_row(row, None);
            }
            table
                .header(row_height + 2.0, |mut header| {
                    // The whole cell is the button, not just its text.
                    let mut sortable = |header: &mut egui_extras::TableRow<'_, '_>, column, label: &str| {
                        header.col(|ui| {
                            let arrow = match (self.sort_column == column, self.sort_ascending) {
                                (false, _) => "",
                                (true, true) => " ⏶",
                                (true, false) => " ⏷",
                            };
                            let size = egui::vec2(ui.available_width(), ui.available_height().max(row_height));
                            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
                            let visuals = ui.style().interact(&response);
                            let rect = rect.shrink2(egui::vec2(1.0, 2.0));
                            if !themed || response.hovered() {
                                ui.painter().rect(rect, visuals.corner_radius, visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
                            }
                            let font = egui::TextStyle::Button.resolve(ui.style());
                            ui.painter().with_clip_rect(rect).text(rect.left_center() + egui::vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, format!("{label}{arrow}"), font, visuals.text_color());
                            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                clicked_sort = Some(column);
                            }
                        });
                    };
                    if !stellar {
                        header.col(|ui| {
                            ui.label("★");
                        });
                    }
                    sortable(&mut header, COLUMNS[0].0, COLUMNS[0].1);
                    sortable(&mut header, COLUMNS[1].0, COLUMNS[1].1);
                    header.col(|ui| {
                        ui.label("Tags");
                    });
                    if dates {
                        sortable(&mut header, COLUMNS[2].0, COLUMNS[2].1);
                        sortable(&mut header, COLUMNS[3].0, COLUMNS[3].1);
                    }
                })
                .body(|mut body| {
                    if self.preview {
                        let width = body.widths()[usize::from(!stellar)];
                        if width != name_width {
                            ctx.data_mut(|d| d.insert_temp(name_id, width));
                            ctx.request_repaint();
                        }
                    }
                    let painter = body.ui_mut().painter().clone();
                    let half_gap = body.ui_mut().spacing().item_spacing * 0.5;
                    body.rows(row_height, visible.len(), |mut row| {
                        let index = visible[row.index()];
                        let item = &self.results[index];
                        let favorite = self.is_favorite(index);
                        let selected = self.picked.contains(&index);
                        // Reserve a layer below the labels until all column bounds are known.
                        let background = (stellar || silver_rows && selected).then(|| painter.add(egui::Shape::Noop));
                        row.set_selected(selected && !silver_rows && !stellar);
                        // Not selectable, so clicks reach the row.
                        let text = |ui: &mut egui::Ui, text: String| {
                            let mut label = egui::RichText::new(text);
                            if stellar && selected {
                                let ink = if look.highlight.is_some() {
                                    ui.visuals().selection.stroke.color
                                } else {
                                    egui::Color32::from_rgb(22, 36, 52)
                                };
                                label = label.color(ink);
                            } else if silver_rows && selected {
                                label = label.color(egui::Color32::WHITE);
                            }
                            ui.add(egui::Label::new(label).selectable(false).truncate());
                        };
                        let mut cells = egui::Rect::NOTHING;
                        if !stellar {
                            row.col(|ui| {
                                cells = ui.max_rect();
                                let star = egui::RichText::new(if favorite { "★" } else { "☆" });
                                let star = if themed && favorite { star.color(ui.visuals().selection.stroke.color) } else { star };
                                if ui.add(egui::Button::new(star).frame(false)).on_hover_text("Favorite (S)").clicked() {
                                    action = Some(Action::ToggleFavorite(index));
                                }
                            });
                        }
                        row.col(|ui| {
                            if stellar {
                                cells = ui.max_rect();
                                ui.add_space(13.0);
                            }
                            text(ui, item.name.clone());
                        });
                        row.col(|ui| text(ui, item.path.display().to_string()));
                        row.col(|ui| {
                            cells = cells.union(ui.max_rect());
                            text(ui, self.tags(index).join(", "));
                        });
                        if dates {
                            row.col(|ui| text(ui, format_time(item.modified)));
                            row.col(|ui| {
                                cells = cells.union(ui.max_rect());
                                text(ui, format_time(item.created));
                            });
                        }
                        let response = row.response();
                        if themed {
                            // Match egui_extras' gapless cell fill, clipped to the scrolling body.
                            let r = cells.expand2(half_gap);
                            let visuals = &response.ctx.style().visuals;
                            if let Some(layer) = background {
                                let shape = if stellar {
                                    theme::stellar_row(r.shrink2(egui::vec2(4.0, 3.5)), selected, response.hovered(), look.highlight)
                                } else {
                                    theme::remake_highlight(r.shrink2(egui::vec2(0.0, 1.0)), false)
                                };
                                painter.set(layer, shape);
                            } else if selected {
                                painter.rect_stroke(r, 0.0, visuals.selection.stroke, egui::StrokeKind::Inside);
                            } else {
                                painter.line_segment([r.left_bottom(), r.right_bottom()], visuals.widgets.noninteractive.bg_stroke);
                            }
                        }
                        // Right clicking inside a selection keeps all of it.
                        let mut clicked = response.clicked() || response.secondary_clicked() && !self.picked.contains(&index);
                        if response.double_clicked() {
                            action = Some(Action::Open(vec![item.path.clone()]));
                        }
                        let targets = if self.picked.contains(&index) { picked.clone() } else { vec![item.path.clone()] };
                        response.context_menu(|ui| {
                            let label = if favorite { "Remove from favorites" } else { "Add to favorites" };
                            if ui.button(label).clicked() {
                                action = Some(Action::ToggleFavorite(index));
                                ui.close_menu();
                            }
                            let mut choose = |ui: &mut egui::Ui, label: &str, chosen: Action| {
                                if ui.button(label).clicked() {
                                    action = Some(chosen);
                                    ui.close_menu();
                                }
                            };
                            choose(ui, "Open", Action::Open(targets.clone()));
                            choose(ui, "Add to viewer", Action::Add(targets.clone()));
                            choose(ui, "Send to Blender", Action::SendToBlender(targets.clone()));
                            choose(ui, "Open file location", Action::ShowLocation(item.path.clone()));
                            choose(ui, "Copy path", Action::CopyPath(targets.clone()));
                            ui.separator();
                            choose(ui, &format!("Move to {BIN}"), Action::Delete(targets.clone()));
                            choose(ui, &format!("Move folder to {BIN}"), Action::DeleteFolders(targets.clone()));
                        });
                        if std::mem::take(&mut clicked) {
                            let modifiers = response.ctx.input(|i| i.modifiers);
                            self.select(index, modifiers, &visible);
                        }
                    });
                });

            if let Some(column) = clicked_sort {
                self.set_sort(column);
            }
        });

        // Hand over a selection that has rested long enough.
        if action.is_none() {
            if let Some((path, since)) = &self.pending_preview {
                match PREVIEW_DELAY.checked_sub(since.elapsed()) {
                    Some(left) => ctx.request_repaint_after(left),
                    None => {
                        let path = path.clone();
                        self.pending_preview = None;
                        return Some(Request::Preview(path));
                    }
                }
            }
        }

        match action? {
            Action::Open(paths) => {
                self.pending_preview = None;
                return Some(Request::Open(paths));
            }
            Action::Add(paths) => return Some(Request::Add(paths)),
            Action::ToggleFavorite(index) => {
                // The whole selection follows the row that was clicked.
                let favorite = !self.is_favorite(index);
                let rows: Vec<usize> = if self.picked.contains(&index) { self.picked.iter().copied().collect() } else { vec![index] };
                for i in rows {
                    let key = self.results[i].key.clone();
                    self.library.update(&key, |mark| mark.favorite = favorite);
                }
            }
            Action::SendToBlender(path) => return Some(Request::SendToBlender(path)),
            Action::ShowLocation(path) => {
                if let Err(e) = show_in_file_manager(&path) {
                    self.status = format!("Could not open the location: {e}");
                    console::error(self.status.clone());
                }
            }
            Action::Delete(paths) => self.delete(&paths),
            Action::DeleteFolders(paths) => self.delete_folders(&paths),
            Action::CopyPath(paths) => {
                let lines: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                ctx.copy_text(lines.join("\n"));
                self.status = format!("{} path(s) copied to clipboard.", lines.len());
            }
        }
        None
    }
}

/// The folders directly inside `root`, by name.
/// Whether the file starts like an RE Engine mesh.
fn is_re_mesh(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 4];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && crate::remesh::is_mesh(&head)
}

fn subfolders(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// The first folder of `path` below `root`; empty if the file is in the root itself.
fn top_folder(root: &Path, path: &Path) -> String {
    let mut parts = path.strip_prefix(root).unwrap_or(path).components();
    let first = parts.next();
    // With nothing after it, the first part is the file's own name.
    match (first, parts.next()) {
        (Some(folder), Some(_)) => folder.as_os_str().to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

/// Whether every word of the search is in the path or in a tag.
fn matches_words(words: &[&str], path: &str, tags: &[String]) -> bool {
    words.iter().all(|word| path.contains(word) || tags.iter().any(|t| t.to_lowercase().contains(word)))
}

/// What the system calls the place deleted files go.
const BIN: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

fn confirmed(question: String) -> bool {
    let answer = rfd::MessageDialog::new()
        .set_title(format!("Move to {BIN}"))
        .set_description(question)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    answer == rfd::MessageDialogResult::Yes
}

/// The folders holding `paths`, without those already inside another one.
fn folders_of(paths: &[PathBuf]) -> Vec<PathBuf> {
    let all: BTreeSet<&Path> = paths.iter().filter_map(|p| p.parent()).collect();
    all.iter().filter(|f| !f.ancestors().skip(1).any(|a| all.contains(a))).map(|f| f.to_path_buf()).collect()
}

/// The model and the files beside it that are only part of it.
fn with_companions(path: &Path) -> Vec<PathBuf> {
    let extensions: &[&str] = match path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("uasset") => &["uexp", "ubulk", "uptnl"],
        Some("ucas") => &["utoc"],
        _ => &[],
    };
    let companions = extensions.iter().map(|e| path.with_extension(e)).filter(|p| p.is_file());
    std::iter::once(path.to_path_buf()).chain(companions).collect()
}

/// Open the containing folder, with the file selected on Windows.
fn show_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer needs the quotes around the path only, not the whole argument.
        Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn()?;
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        Command::new(opener).arg(path.parent().unwrap_or(path)).spawn()?;
    }
    Ok(())
}

fn compare_dates(a: Option<SystemTime>, b: Option<SystemTime>) -> Ordering {
    // `None` sorts before any date.
    a.cmp(&b)
}

fn format_time(time: Option<SystemTime>) -> String {
    time.map(|value| DateTime::<Local>::from(value).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "Unavailable".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_and_wait(finder: &mut Finder, root: &std::path::Path) {
        let ctx = egui::Context::default();
        finder.scan(root.to_path_buf());
        while finder.receiver.is_some() {
            finder.poll(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn deleted_models_take_their_companions_and_leave_the_list() {
        let root = std::env::temp_dir().join(format!("uemodel_delete_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for name in ["a.pskx", "b.pskx", "c.uasset", "c.ubulk", "cc.ubulk"] {
            fs::write(root.join(name), b"x").unwrap();
        }
        assert_eq!(with_companions(&root.join("c.uasset")), [root.join("c.uasset"), root.join("c.ubulk")]);
        assert_eq!(with_companions(&root.join("a.pskx")), [root.join("a.pskx")]);

        let mut finder = Finder::default();
        scan_and_wait(&mut finder, &root);
        fs::remove_file(root.join("a.pskx")).unwrap();
        // `b` could not be removed, so its row stays.
        finder.drop_missing(&[root.join("a.pskx"), root.join("b.pskx")]);
        let listed: Vec<&str> = finder.visible().iter().map(|&i| finder.results[i].name.as_str()).collect();
        assert_eq!(listed, ["b.pskx"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn folders_being_scanned_are_never_removed() {
        let root = std::env::temp_dir().join(format!("uemodel_folders_{}", std::process::id()));
        fs::create_dir_all(root.join("a/b")).unwrap();
        let paths = [root.join("a/x.pskx"), root.join("a/b/y.pskx"), root.join("a/z.pskx")];
        assert_eq!(folders_of(&paths), [root.join("a")]);

        let finder = Finder { root: Some(root.join("a")), ..Default::default() };
        assert!(finder.is_protected(&root.join("a")));
        assert!(finder.is_protected(&root));
        assert!(!finder.is_protected(&root.join("a/b")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn narrowing_the_file_list_keeps_tags_and_scrollbar_inside_the_splitter() {
        let ctx = egui::Context::default();
        let look = crate::appearance::Appearance { modern: true, ..Default::default() };
        look.apply(&ctx);
        theme::set(&ctx, true);
        let mut finder = Finder::default();
        for i in 0..100 {
            finder.results.push(FoundFile {
                name: format!("{i}.uemodel"), path: "models/character/body.uemodel".into(),
                modified: None, created: None, key: i.to_string(), searched: String::new(),
                top: String::new(), game: None, character: false,
            });
            finder.sorted_indices.push(i);
        }
        // The preview keeps its initial 600 points when the window narrows.
        for frame in 0..9 {
            let width = if frame < 2 { 1500.0 } else { 1150.0 };
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 730.0))),
                events: vec![egui::Event::PointerMoved(egui::pos2(550.0, 360.0))],
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                finder.show(ctx, look, |ui| { ui.allocate_space(ui.available_size()); });
            });
            if frame >= 5 {
                assert_eq!(output.platform_output.cursor_icon, egui::CursorIcon::ResizeHorizontal);
                let tags = output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Tags" => Some(t.pos.x),
                    _ => None,
                });
                assert!(tags.is_some_and(|x| x < 550.0 - 60.0));
            }
        }
    }

    #[test]
    fn format_menu_tracks_settings_and_validates_restored_sessions() {
        let mut finder = Finder::default();
        let mut settings = ReSettings::default();
        finder.remember("reengine", &[]);
        finder.configure_re(&settings);
        assert!(finder.format == Format::UeModel);
        finder.remember("both", &[]);
        settings.show_in_files = true;
        finder.configure_re(&settings);
        assert!(finder.format == Format::All);
        finder.format = Format::Pskx;
        for enabled in [false, true] {
            settings.show_in_files = enabled;
            finder.configure_re(&settings);
            assert!(finder.format == Format::Pskx);
        }
    }

    #[test]
    fn chosen_folder_scans_all_formats_and_deduplicates_overlapping_re_folders() {
        let root = std::env::temp_dir().join(format!("uemodel_mixed_{}", std::process::id()));
        let nested = root.join("parts");
        fs::create_dir_all(&nested).unwrap();
        for file in ["a.UEModel", "b.PSK", "c.pskx", "pl0010.MESH.32", "pl0020.mesh.bad"] {
            fs::write(nested.join(file), b"MESH....").unwrap();
        }
        fs::write(nested.join("pl0030.mesh.32"), b"fake").unwrap();
        let mut finder = Finder::default();
        scan_and_wait(&mut finder, &root);
        finder.format = Format::All;
        assert_eq!(finder.visible().len(), 3);
        assert_eq!(finder.results.len(), 3);

        for folders in [vec![], vec![nested.clone(), root.clone()]] {
            finder.configure_re(&ReSettings { show_in_files: true, folders });
            scan_and_wait(&mut finder, &root);
            finder.format = Format::ReEngine;
            let visible = finder.visible();
            assert_eq!(visible.len(), 1);
            assert_eq!(finder.results[visible[0]].top, "parts");
            finder.hidden_folders.insert("parts".into());
            assert!(finder.visible().is_empty());
            finder.hidden_folders.clear();
            finder.format = Format::UeModel;
            assert_eq!(finder.visible().len(), 1);
            finder.format = Format::Pskx;
            assert_eq!(finder.visible().len(), 2);
            assert_eq!(finder.results.len(), 4);
        }
        // A configured parent must not duplicate the chosen subfolder or add Unreal files.
        fs::write(root.join("outside.psk"), b"x").unwrap();
        fs::write(root.join("outside.uemodel"), b"x").unwrap();
        fs::write(root.join("em0001.mesh.32"), b"MESH....").unwrap();
        finder.configure_re(&ReSettings { show_in_files: true, folders: vec![root.clone()] });
        scan_and_wait(&mut finder, &nested);
        assert_eq!(finder.results.len(), 5);
        finder.format = Format::ReEngine;
        assert_eq!(finder.visible().len(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn re_meshes_from_chosen_and_configured_folders_are_named_by_game() {
        let base = std::env::temp_dir().join(format!("uemodel_finder_re_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (root, re4, re3) = (base.join("fmodel"), base.join("re4"), base.join("re3"));
        let leon = re4.join("natives/STM/_Chainsaw/Character/ch/cha0/cha000/00");
        let gun = re4.join("natives/STM/_Chainsaw/Character/wp/wp58");
        let jill = re3.join("natives/stm/escape/character/player/pl2000");
        for dir in [&root, &leon, &gun, &jill] {
            fs::create_dir_all(dir).unwrap();
        }
        let mesh = b"MESH....";
        fs::write(root.join("a.uemodel"), b"x").unwrap();
        // Non-character meshes in the chosen folder still respect the character filter.
        fs::write(root.join("stray.mesh.221108797"), mesh).unwrap();
        fs::write(leon.join("cha000_00.mesh.221108797"), mesh).unwrap();
        fs::write(gun.join("wp5826.mesh.221108797"), mesh).unwrap();
        fs::write(jill.join("pl2000.mesh.1902042334"), mesh).unwrap();
        fs::write(jill.join("em0000.mesh.5"), mesh).unwrap();
        // Named like a mesh but not one.
        fs::write(jill.join("fake.mesh.1902042334"), b"nope").unwrap();

        // Off by default: only the .uemodel is found.
        let mut finder = Finder::default();
        scan_and_wait(&mut finder, &root);
        assert_eq!(finder.visible().len(), 1);

        let mut settings = ReSettings { show_in_files: true, folders: vec![re4.clone(), re3.clone()] };
        finder.configure_re(&settings);
        assert!(finder.pending_scan);
        scan_and_wait(&mut finder, &root);
        let names = |f: &Finder| -> Vec<String> { f.visible().into_iter().map(|i| f.results[i].name.clone()).collect() };
        assert_eq!(names(&finder), ["a.uemodel"]);
        finder.format = Format::Pskx;
        assert!(finder.visible().is_empty());
        finder.format = Format::ReEngine;
        // Characters only: the weapon is left out, and the fake file is never listed.
        assert_eq!(names(&finder), ["cha000_00.mesh.RE4", "em0000.mesh.5", "pl2000.mesh.RE3"]);
        // The game menu is filled from what was found.
        assert_eq!(finder.found_games.iter().cloned().collect::<Vec<_>>(), ["RE3", "RE4", "Unknown"]);

        finder.characters_only = false;
        assert_eq!(finder.visible().len(), 5);
        finder.characters_only = true;
        finder.game_filter = Some("RE3".to_owned());
        assert_eq!(names(&finder), ["pl2000.mesh.RE3"]);

        // Turning it off again drops the game filter and the RE-only format.
        settings.show_in_files = false;
        finder.configure_re(&settings);
        assert!(finder.game_filter.is_none() && finder.format == Format::UeModel);

        // With no FModel folder at all, the RE folders still list.
        let mut only_re = Finder::default();
        only_re.configure_re(&ReSettings { show_in_files: true, folders: vec![re3] });
        only_re.format = Format::ReEngine;
        let ctx = egui::Context::default();
        only_re.begin_scan(None);
        while only_re.receiver.is_some() {
            only_re.poll(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(only_re.visible().len(), 2);
        only_re.configure_re(&ReSettings::default());
        assert!(only_re.pending_scan && only_re.visible().is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_format_menu_lists_what_the_folder_holds() {
        let root = std::env::temp_dir().join(format!("uemodel_formats_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for file in ["a.OBJ", "b.fbx", "c.ucas", "c.utoc", "not_a_mesh.uasset"] {
            fs::write(root.join(file), b"x").unwrap();
        }
        let mut finder = Finder::default();
        scan_and_wait(&mut finder, &root);
        let labels: Vec<&str> = finder.format_options().into_iter().map(Format::label).collect();
        assert_eq!(labels, [".obj", ".fbx", ".ucas", "All"]);
        // There is no .uemodel here, so the default gives way to everything.
        assert!(finder.format == Format::All);
        assert_eq!(finder.visible().len(), 3);
        // A choice the folder does have is kept.
        finder.format = Format::Obj;
        scan_and_wait(&mut finder, &root);
        assert!(finder.format == Format::Obj);
        assert_eq!(finder.visible().len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_top_folder_is_the_first_one_below_the_root() {
        let root = Path::new("/export");
        assert_eq!(top_folder(root, Path::new("/export/Game/Content/a.uemodel")), "Game");
        assert_eq!(top_folder(root, Path::new("/export/a.uemodel")), "");
    }

    #[test]
    fn every_search_word_has_to_match_the_path_or_a_tag() {
        let tags = ["Boss".to_owned()];
        assert!(matches_words(&["1053", "lobby"], "1053001/meshes/sk_1053_lobby.pskx", &[]));
        assert!(matches_words(&["lobby", "boss"], "sk_lobby.pskx", &tags));
        assert!(!matches_words(&["lobby", "head"], "sk_lobby.pskx", &tags));
        assert!(matches_words(&[], "anything", &[]));
    }
}
