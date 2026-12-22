//! "Prepare for email" from the right-click menu: smaller JPEG copies of the marked
//! pictures (or the one under the mouse) in a `_email` folder next to them.

use super::*;
use std::sync::atomic::Ordering;
use sv_core::email;
use sv_core::thumbs::BuildProgress;

/// A run of "Prepare for email" in the background.
pub struct EmailJob {
    progress: Arc<BuildProgress>,
    /// Where the copies go (the `_email` folder of the first picture).
    folder: PathBuf,
    /// The first failure, once the run is over.
    failure: Arc<Mutex<Option<(PathBuf, String)>>>,
    /// The `_email` folders written to, to show them in the thumbnails.
    parents: Vec<PathBuf>,
}

impl App {
    pub(super) fn start_email_job(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, now: f64) {
        if self.email_job.is_some() {
            self.say("Pictures are already being prepared for email".to_string(), now);
            return;
        }
        // Pictures only: videos and files SuperView cannot read are left out.
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| sv_core::decode::is_supported(p)).collect();
        let Some(folder) = paths.first().and_then(|p| email::output_path(p)).and_then(|p| p.parent().map(Path::to_path_buf)) else {
            self.say("No pictures to prepare for email".to_string(), now);
            return;
        };
        let mut parents: Vec<PathBuf> = paths.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        parents.dedup();
        let progress = Arc::new(BuildProgress::default());
        let failure = Arc::new(Mutex::new(None));
        self.email_job = Some(EmailJob { progress: progress.clone(), folder, failure: failure.clone(), parents });
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let failures = email::prepare_all(&paths, &progress);
            *failure.lock().unwrap() = failures.into_iter().next();
            // Seen by `email_job_panel` as the end.
            progress.total.store(usize::MAX, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    /// Progress at the bottom right, with a Stop button; the result at the top right.
    pub(super) fn email_job_panel(&mut self, ctx: &egui::Context, now: f64) {
        let Some(job) = &self.email_job else { return };
        let progress = job.progress.clone();
        let (total, done, made) =
            (progress.total.load(Ordering::Relaxed), progress.done.load(Ordering::Relaxed), progress.made.load(Ordering::Relaxed));
        if total == usize::MAX {
            let job = self.email_job.take().expect("checked above");
            let mut text = format!("{} ready for email in {}", plural(made, "picture", "pictures"), email::FOLDER);
            if let Some((path, error)) = job.failure.lock().unwrap().take() {
                text.push_str(&format!(" ({} failed: {}: {error})", done - made, file_name(&path)));
            }
            if progress.stop.load(Ordering::Relaxed) {
                text.push_str(", stopped");
            }
            self.notice = Some((text, now + 5.0));
            self.say(format!("Saved in {}", job.folder.display()), now);
            // The new `_email` folder shows among the subfolders.
            if self.dir.as_ref().is_some_and(|d| job.parents.contains(d)) {
                self.subdirs = self.dir.as_deref().map(|d| browser::subfolders(d, self.show_hidden)).unwrap_or_default();
                self.tree.refresh();
            }
            return;
        }
        egui::Area::new(egui::Id::unique("email_job")).anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0)).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(280.0);
                ui.label(format!("Preparing for email: {done} / {total}"));
                ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32));
                if ui.button("Stop").clicked() {
                    progress.stop.store(true, Ordering::Relaxed);
                }
            });
        });
        ctx.request_repaint_after_secs(0.2);
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
