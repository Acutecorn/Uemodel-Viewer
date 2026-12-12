//! An in-app log, so errors can be read (and copied) without a terminal.

use chrono::Local;
use eframe::egui;
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Info,
    Warning,
    Error,
}

struct Entry {
    time: String,
    level: Level,
    message: String,
}

impl Entry {
    fn line(&self) -> String {
        let tag = match self.level {
            Level::Info => "INFO ",
            Level::Warning => "WARN ",
            Level::Error => "ERROR",
        };
        format!("{} {tag} {}", self.time, self.message)
    }
}

const LIMIT: usize = 2000;

struct Log {
    entries: Vec<Entry>,
    /// Errors that arrived since the console was last shown.
    unseen_errors: usize,
}

static LOG: Mutex<Log> = Mutex::new(Log { entries: Vec::new(), unseen_errors: 0 });

fn push(level: Level, message: String) {
    let Ok(mut log) = LOG.lock() else { return };
    // Also to the terminal, for debug builds.
    eprintln!("{message}");
    if log.entries.len() >= LIMIT {
        log.entries.remove(0);
    }
    log.unseen_errors += usize::from(level == Level::Error);
    log.entries.push(Entry { time: Local::now().format("%H:%M:%S").to_string(), level, message });
}

pub fn info(message: impl Into<String>) {
    push(Level::Info, message.into());
}
pub fn warn(message: impl Into<String>) {
    push(Level::Warning, message.into());
}
pub fn error(message: impl Into<String>) {
    push(Level::Error, message.into());
}

pub fn unseen_errors() -> usize {
    LOG.lock().map_or(0, |log| log.unseen_errors)
}

pub fn show(ui: &mut egui::Ui) {
    let Ok(mut log) = LOG.lock() else { return };
    log.unseen_errors = 0;
    ui.horizontal(|ui| {
        ui.strong("Console");
        if ui.button("Copy all").clicked() {
            ui.ctx().copy_text(log.entries.iter().map(Entry::line).collect::<Vec<_>>().join("\n"));
        }
        if ui.button("Clear").clicked() {
            log.entries.clear();
        }
    });
    ui.separator();
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both().auto_shrink(false).stick_to_bottom(true).show_rows(ui, height, log.entries.len(), |ui, rows| {
        for entry in &log.entries[rows] {
            let color = match entry.level {
                Level::Info => ui.visuals().text_color(),
                Level::Warning => ui.visuals().warn_fg_color,
                Level::Error => ui.visuals().error_fg_color,
            };
            let text = egui::RichText::new(entry.line()).monospace().color(color);
            ui.add(egui::Label::new(text).extend());
        }
    });
}
