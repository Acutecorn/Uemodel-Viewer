//! The "Files" tab: find `.uemodel` files under a folder.

use chrono::{DateTime, Local};
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use std::{
    cmp::Ordering,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::SystemTime,
};
use walkdir::WalkDir;

struct FoundFile {
    name: String,
    path: PathBuf,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

enum ScanMessage {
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
    Open(PathBuf),
    SendToBlender(PathBuf),
}

enum Action {
    Open(PathBuf),
    SendToBlender(PathBuf),
    ShowLocation(PathBuf),
    CopyPath(PathBuf),
}

pub struct Finder {
    root: Option<PathBuf>,
    results: Vec<FoundFile>,
    sorted_indices: Vec<usize>,
    sort_column: SortColumn,
    sort_ascending: bool,
    selected: Option<usize>,
    scanned_count: usize,
    /// `Some` while a scan is running.
    receiver: Option<Receiver<ScanMessage>>,
    status: String,
}

impl Default for Finder {
    fn default() -> Self {
        Self {
            root: None,
            results: Vec::new(),
            sorted_indices: Vec::new(),
            sort_column: SortColumn::Name,
            sort_ascending: true,
            selected: None,
            scanned_count: 0,
            receiver: None,
            status: "Choose a folder to begin.".to_owned(),
        }
    }
}

impl Finder {
    fn choose_root(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.scan(path);
        }
    }

    pub fn scan(&mut self, root: PathBuf) {
        self.root = Some(root.clone());
        self.results.clear();
        self.sorted_indices.clear();
        self.selected = None;
        self.scanned_count = 0;
        self.status = "Scanning…".to_owned();

        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);

        thread::spawn(move || {
            let mut scanned = 0usize;
            for entry in WalkDir::new(&root).follow_links(false).into_iter().filter_map(Result::ok) {
                scanned += 1;
                let path = entry.path();
                if entry.file_type().is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("uemodel")) {
                    let metadata = fs::metadata(path).ok();
                    let found = FoundFile {
                        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                        path: path.to_path_buf(),
                        modified: metadata.as_ref().and_then(|m| m.modified().ok()),
                        created: metadata.as_ref().and_then(|m| m.created().ok()),
                    };
                    if tx.send(ScanMessage::Found(found)).is_err() {
                        return;
                    }
                }
                if scanned % 128 == 0 && tx.send(ScanMessage::Progress(scanned)).is_err() {
                    return;
                }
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
                Ok(ScanMessage::Found(item)) => {
                    self.sorted_indices.push(self.results.len());
                    self.results.push(item);
                }
                Err(TryRecvError::Empty) => break,
                Ok(ScanMessage::Finished) | Err(TryRecvError::Disconnected) => {
                    self.receiver = None;
                    self.refresh_sort();
                    self.status = format!(
                        "Finished. Found {} .uemodel file(s) in {} scanned entries.",
                        self.results.len(),
                        self.scanned_count
                    );
                    break;
                }
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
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

    fn export_csv(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("uemodel_files.csv")
            .add_filter("CSV file", &["csv"])
            .save_file()
        else {
            return;
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut writer = csv::Writer::from_path(&path)?;
            writer.write_record(["Name", "Path", "Modified date", "Created date"])?;
            for item in &self.results {
                writer.write_record([
                    item.name.as_str(),
                    item.path.to_string_lossy().as_ref(),
                    format_time(item.modified).as_str(),
                    format_time(item.created).as_str(),
                ])?;
            }
            writer.flush()?;
            Ok(())
        })();
        self.status = match result {
            Ok(()) => format!("Exported {} result(s) to {}.", self.results.len(), path.display()),
            Err(error) => format!("CSV export failed: {error}"),
        };
    }

    fn selected_path(&self) -> Option<PathBuf> {
        self.selected.and_then(|i| self.results.get(i)).map(|f| f.path.clone())
    }

    /// Draw the tab. Returns what the user asked to do with a model, if anything.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Request> {
        let mut action = None;

        egui::TopBottomPanel::top("finder_toolbar").show(ctx, |ui| {
            let scanning = self.receiver.is_some();
            ui.horizontal(|ui| {
                if ui.add_enabled(!scanning, egui::Button::new("Choose folder…")).clicked() {
                    self.choose_root();
                }
                if ui.add_enabled(self.root.is_some() && !scanning, egui::Button::new("Rescan")).clicked() {
                    if let Some(root) = self.root.clone() {
                        self.scan(root);
                    }
                }
                if ui.add_enabled(!self.results.is_empty(), egui::Button::new("Export CSV…")).clicked() {
                    self.export_csv();
                }
                ui.separator();
                if scanning {
                    ui.spinner();
                    ui.label(format!("Scanning: {} entries checked, {} found", self.scanned_count, self.results.len()));
                } else {
                    ui.label(format!("{} result(s)", self.results.len()));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Root:");
                let root = self.root.as_ref().map(|p| p.display().to_string());
                ui.add(egui::Label::new(root.unwrap_or_else(|| "No folder selected".to_owned())).truncate());
            });
        });

        egui::TopBottomPanel::bottom("finder_actions").show(ctx, |ui| {
            let selected = self.selected_path();
            ui.horizontal(|ui| {
                let enabled = selected.is_some();
                if ui.add_enabled(enabled, egui::Button::new("Open in viewer")).clicked() {
                    action = selected.clone().map(Action::Open);
                }
                if ui.add_enabled(enabled, egui::Button::new("Send to Blender")).clicked() {
                    action = selected.clone().map(Action::SendToBlender);
                }
                if ui.add_enabled(enabled, egui::Button::new("Open file location")).clicked() {
                    action = selected.clone().map(Action::ShowLocation);
                }
                if ui.add_enabled(enabled, egui::Button::new("Copy path")).clicked() {
                    action = selected.clone().map(Action::CopyPath);
                }
                ui.separator();
                ui.label(&self.status);
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let mut clicked_sort = None;
            TableBuilder::new(ui)
                .striped(true)
                .resizable(true)
                .sense(egui::Sense::click())
                .column(Column::initial(280.0).at_least(100.0).clip(true))
                .column(Column::remainder().at_least(200.0).clip(true))
                .column(Column::initial(145.0).at_least(120.0))
                .column(Column::initial(145.0).at_least(120.0))
                .header(26.0, |mut header| {
                    for (column, label) in COLUMNS {
                        header.col(|ui| {
                            let arrow = match (self.sort_column == column, self.sort_ascending) {
                                (false, _) => "",
                                (true, true) => " ⏶",
                                (true, false) => " ⏷",
                            };
                            if ui.button(format!("{label}{arrow}")).clicked() {
                                clicked_sort = Some(column);
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(24.0, self.sorted_indices.len(), |mut row| {
                        let index = self.sorted_indices[row.index()];
                        let item = &self.results[index];
                        row.set_selected(self.selected == Some(index));
                        for text in [item.name.clone(), item.path.display().to_string(), format_time(item.modified), format_time(item.created)] {
                            // Not selectable, so clicks reach the row.
                            row.col(|ui| {
                                ui.add(egui::Label::new(text).selectable(false).truncate());
                            });
                        }
                        let response = row.response();
                        if response.clicked() || response.secondary_clicked() {
                            self.selected = Some(index);
                        }
                        if response.double_clicked() {
                            action = Some(Action::Open(item.path.clone()));
                        }
                        response.context_menu(|ui| {
                            let mut choose = |ui: &mut egui::Ui, label, chosen: fn(PathBuf) -> Action| {
                                if ui.button(label).clicked() {
                                    action = Some(chosen(item.path.clone()));
                                    ui.close_menu();
                                }
                            };
                            choose(ui, "Open", Action::Open);
                            choose(ui, "Send to Blender", Action::SendToBlender);
                            choose(ui, "Open file location", Action::ShowLocation);
                            choose(ui, "Copy path", Action::CopyPath);
                        });
                    });
                });

            if let Some(column) = clicked_sort {
                self.set_sort(column);
            }
        });

        match action? {
            Action::Open(path) => return Some(Request::Open(path)),
            Action::SendToBlender(path) => return Some(Request::SendToBlender(path)),
            Action::ShowLocation(path) => {
                if let Err(e) = show_in_file_manager(&path) {
                    self.status = format!("Could not open the location: {e}");
                }
            }
            Action::CopyPath(path) => {
                ctx.copy_text(path.display().to_string());
                self.status = "Path copied to clipboard.".to_owned();
            }
        }
        None
    }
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
