//! Work on whole folders from the thumbnail view: deleting them (after asking) and making
//! their thumbnails ahead of time.

use super::*;
use std::sync::atomic::Ordering;
use sv_core::thumbs::{self, BuildProgress};

impl App {
    /// Start "Create thumbnails" for `folders` and everything below them.
    pub(super) fn start_thumb_job(&mut self, ctx: &egui::Context, folders: Vec<PathBuf>, now: f64) {
        if self.thumb_job.is_some() {
            self.say("Thumbnails are already being made".to_string(), now);
            return;
        }
        let Some(store) = self.thumbs.store() else {
            self.say("There is no place to keep thumbnails".to_string(), now);
            return;
        };
        let progress = Arc::new(BuildProgress::default());
        self.thumb_job = Some(progress.clone());
        let (show_videos, show_hidden) = (self.settings.show_videos, self.show_hidden);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let entries: Vec<Entry> = folders
                .iter()
                .flat_map(|folder| folder::list(folder, true))
                .filter(|e| (show_hidden || !e.hidden) && (show_videos || !sv_core::video::is_video(&e.path)))
                .collect();
            thumbs::build_cache(&store, &folders, &entries, &progress);
            // Seen by `thumb_job_panel` as the end.
            progress.total.store(usize::MAX, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    /// Progress of "Create thumbnails", at the bottom right, with a Stop button.
    pub(super) fn thumb_job_panel(&mut self, ctx: &egui::Context, now: f64) {
        let Some(progress) = self.thumb_job.clone() else { return };
        let (total, done, made) =
            (progress.total.load(Ordering::Relaxed), progress.done.load(Ordering::Relaxed), progress.made.load(Ordering::Relaxed));
        if total == usize::MAX {
            self.thumb_job = None;
            let stopped = progress.stop.load(Ordering::Relaxed);
            let text = match (stopped, made) {
                (true, _) => format!("Thumbnails stopped: {made} made"),
                (false, 0) => "All thumbnails were already there".to_string(),
                (false, _) => format!("Thumbnails ready: {made} made, {} already there", done.saturating_sub(made)),
            };
            self.say(text, now);
            return;
        }
        egui::Area::new(egui::Id::unique("thumb_job")).anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0)).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(280.0);
                if total == 0 {
                    ui.label("Creating thumbnails: looking for pictures…");
                } else {
                    ui.label(format!("Creating thumbnails: {done} / {total}"));
                    ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32));
                }
                if ui.button("Stop").clicked() {
                    progress.stop.store(true, Ordering::Relaxed);
                }
            });
        });
        ctx.request_repaint_after_secs(0.2);
    }

    /// "Move these folders to the Recycle Bin?" Enter or Yes deletes, Esc or No does not.
    pub(super) fn confirm_delete_window(&mut self, ctx: &egui::Context, now: f64) {
        let Some(folders) = self.confirm_delete.clone() else { return };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("confirm_delete")).show(ctx, |ui| {
            ui.set_width(420.0);
            let what = match folders.as_slice() {
                [one] => format!("the folder \"{}\"", file_name(one)),
                many => format!("{} folders", many.len()),
            };
            ui.heading("Delete folders");
            ui.label(format!("Move {what} to the Recycle Bin, with everything in it?"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Yes, delete").clicked() {
                    answer = Some(true);
                }
                if ui.button("No").clicked() {
                    answer = Some(false);
                }
            });
            ui.input(|i| {
                if i.key_pressed(egui::Key::Enter) {
                    answer = Some(true);
                } else if i.key_pressed(egui::Key::Escape) {
                    answer = Some(false);
                }
            });
        });
        let Some(yes) = answer else { return };
        self.confirm_delete = None;
        if !yes {
            return;
        }
        let mut deleted = 0;
        let mut problem = None;
        for folder in &folders {
            match fileops::recycle(folder) {
                Ok(()) => deleted += 1,
                Err(e) => problem = Some(format!("Could not delete {}: {e}", file_name(folder))),
            }
        }
        self.grid.folders_marked.clear();
        self.grid.folder_selected = None;
        self.tree.refresh();
        self.subdirs = self.dir.as_deref().map(|d| browser::subfolders(d, self.show_hidden)).unwrap_or_default();
        self.relist = true;
        let text = problem.unwrap_or_else(|| match deleted {
            1 => format!("Moved to Recycle Bin: {}", file_name(&folders[0])),
            n => format!("Moved {n} folders to the Recycle Bin"),
        });
        self.say(text, now);
    }
}
