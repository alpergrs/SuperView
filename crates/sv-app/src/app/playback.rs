//! Playing video files in the viewer: the picture, the control bar at the bottom and the
//! keys that steer playback.

use super::*;
use sv_core::video::{self, Player, Status};

/// The video on screen.
pub struct VideoView {
    pub path: PathBuf,
    player: Option<Player>,
    /// Why it cannot be played.
    pub error: Option<String>,
    texture: Option<egui::TextureHandle>,
    /// Pixel size of the last frame drawn into `texture`.
    drawn: (u32, u32),
    /// As of the last frame.
    pub status: Status,
    /// When the mouse last moved; the control bar shows for a while after.
    last_motion: f64,
}

/// How long the control bar stays after the mouse stops moving.
const BAR_LINGER: f64 = 2.5;
/// Seconds that Left and Right jump.
const JUMP: f64 = 5.0;

impl App {
    /// Whether the viewer is showing a video now.
    pub(super) fn current_is_video(&self) -> bool {
        self.pasted.is_none() && self.current_path().is_some_and(|p| video::is_video(p))
    }

    /// Open or close the player to match what is on screen.
    pub(super) fn sync_video(&mut self, ctx: &egui::Context, now: f64) {
        let wanted = (self.mode == Mode::Viewer && self.current_is_video()).then(|| self.current_path().cloned()).flatten();
        match (&self.video, wanted) {
            (Some(view), Some(path)) if view.path == path => {}
            (_, None) => self.video = None,
            (_, Some(path)) => {
                // Close the old one first: two players would play two sounds.
                self.video = None;
                // Each video starts upright; R, L, H and V turn it as they do a picture.
                self.view.reset_orientation();
                let repaint = ctx.clone();
                let on_frame: Box<dyn Fn() + Send + Sync> = Box::new(move || repaint.request_repaint());
                let volume = format!("{:.0}", self.video_volume);
                let options = [("pause", "no"), ("volume", volume.as_str()), ("mute", if self.video_muted { "yes" } else { "no" })];
                let (player, error) = match Player::open(&path, &options, Some(on_frame)) {
                    Ok(player) => (Some(player), None),
                    Err(e) => (None, Some(e)),
                };
                self.video = Some(VideoView {
                    path,
                    player,
                    error,
                    texture: None,
                    drawn: (0, 0),
                    status: Status::default(),
                    last_motion: now,
                });
            }
        }
    }

    /// Close the player if it has `path` open, so the file is free to be deleted,
    /// renamed or moved.
    pub(super) fn release_video(&mut self, paths: &[PathBuf]) {
        if self.video.as_ref().is_some_and(|v| paths.contains(&v.path)) {
            self.video = None;
        }
    }

    /// Keys that steer a playing video. Returns true when the key was used.
    pub(super) fn video_key(&mut self, key: egui::Key, ctx: &egui::Context, now: f64) -> bool {
        if self.mode != Mode::Viewer {
            return false;
        }
        let Some(view) = &self.video else { return false };
        let path = view.path.clone();
        if key == egui::Key::V {
            // Back to the thumbnails, and the video to the program Windows plays it with.
            self.set_mode(ctx, Mode::Browser);
            match open_with_default_app(&path) {
                Ok(()) => self.say(format!("Opened in the default player: {}", file_name(&path)), now),
                Err(e) => self.say(format!("Could not open {}: {e}", file_name(&path)), now),
            }
            return true;
        }
        let Some(player) = &view.player else { return false };
        let status = view.status;
        match key {
            // During a slideshow Space stops the slideshow instead.
            egui::Key::Space if self.slideshow_due.is_none() => toggle_pause(player, status),
            egui::Key::ArrowLeft => seek_by(player, -JUMP),
            egui::Key::ArrowRight => seek_by(player, JUMP),
            egui::Key::ArrowUp => set_volume(player, status.volume + 5.0),
            egui::Key::ArrowDown => set_volume(player, status.volume - 5.0),
            egui::Key::M => player.set("mute", if status.muted { "no" } else { "yes" }),
            _ => return false,
        }
        if let Some(view) = &mut self.video {
            view.last_motion = now;
        }
        true
    }

    /// Draw the video and its controls into `canvas`.
    pub(super) fn video_canvas(&mut self, ui: &mut egui::Ui, canvas: Rect, now: f64) {
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(canvas);
        let mut remember = None;
        let Some(view) = &mut self.video else { return };
        if ctx.input(|i| i.pointer.is_moving()) {
            view.last_motion = now;
        }
        if let Some(player) = &mut view.player {
            if let Some(failure) = player.failure() {
                view.error = Some(failure);
            }
            view.status = player.status();
            let status = view.status;
            remember = Some((status.volume, status.muted));
            if status.width > 0 && status.height > 0 {
                // Turned a quarter, the video is as wide as it was high.
                let shown = self.view.shown_size(status.width, status.height);
                let scale = (canvas.width() / shown.x).min(canvas.height() / shown.y);
                let rect = Rect::from_center_size(canvas.center(), shown * scale);
                let upright = vec2(status.width as f32, status.height as f32) * scale;
                // Drawn upright at the size it is shown, so mpv does the scaling, and
                // never larger than 4K; the turn happens when it is put on screen.
                let ppp = ctx.pixels_per_point();
                let pixels = video::fit((upright.x * ppp).round() as u32, (upright.y * ppp).round() as u32, 3840);
                if player.frame_ready() || view.drawn != pixels || view.texture.is_none() {
                    if let Some(frame) = player.render(pixels.0, pixels.1) {
                        let image = egui::ColorImage::from_rgba_unmultiplied([frame.width as usize, frame.height as usize], &frame.rgba);
                        match &mut view.texture {
                            Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                            None => view.texture = Some(ctx.load_texture("video", image, egui::TextureOptions::LINEAR)),
                        }
                        view.drawn = pixels;
                    }
                }
                if let Some(texture) = &view.texture {
                    paint_image(&painter, rect, texture.id(), self.view.uvs());
                }
            } else if view.error.is_none() {
                badge(&painter, canvas.left_top() + vec2(10.0, 10.0), Align2::LEFT_TOP, "Opening video…");
            }
            if !status.paused && !status.ended {
                // Keeps the time on the bar moving between frames.
                ctx.request_repaint_after_secs(0.25);
            }
        }
        if let Some(error) = &view.error {
            let text = format!("Cannot play {}\n{error}", file_name(&view.path));
            painter.text(canvas.center(), Align2::CENTER_CENTER, text, FontId::proportional(16.0), ui.visuals().text_color());
        }
        // The next video starts as loud as this one.
        if let Some((volume, muted)) = remember {
            self.video_volume = volume;
            self.video_muted = muted;
        }
        self.video_bar(ui, canvas, now);
    }

    /// Play / pause, the time, the position bar and the sound, at the bottom of the
    /// picture. It shows while the mouse moves, while paused, and while the mouse is on it.
    fn video_bar(&mut self, ui: &mut egui::Ui, canvas: Rect, now: f64) {
        const MARGIN: f32 = 15.0;
        const HEIGHT: f32 = 56.0;
        let Some(view) = &mut self.video else { return };
        let Some(player) = &view.player else { return };
        let status = view.status;
        let width = (canvas.width() - 2.0 * MARGIN).min(980.0);
        if width < 260.0 {
            return;
        }
        let bar = Rect::from_center_size(egui::pos2(canvas.center().x, canvas.bottom() - MARGIN - HEIGHT / 2.0), vec2(width, HEIGHT));
        let over_bar = ui.ctx().pointer_hover_pos().is_some_and(|p| bar.contains(p));
        let since_motion = now - view.last_motion;
        if !(status.paused || status.ended || over_bar || since_motion < BAR_LINGER) {
            return;
        }
        if since_motion < BAR_LINGER {
            ui.ctx().request_repaint_after_secs((BAR_LINGER - since_motion) as f32 + 0.05);
        }
        let painter = ui.painter_at(canvas);
        painter.rect_filled(bar, HEIGHT / 2.0, Color32::from_black_alpha(185));
        let white = Color32::WHITE;
        let dim = Color32::from_white_alpha(90);
        let mut x = bar.left() + 10.0;
        let centre_y = bar.center().y;

        // Play / pause.
        let button = Rect::from_center_size(egui::pos2(x + 20.0, centre_y), vec2(40.0, 40.0));
        let response = ui.interact(button, ui.scope_id().with("video_play"), Sense::click());
        let fill = if response.hovered() { Color32::from_white_alpha(70) } else { Color32::from_white_alpha(26) };
        painter.circle_filled(button.center(), 20.0, fill);
        let c = button.center();
        if status.paused || status.ended {
            let points = vec![c + vec2(-6.0, -10.0), c + vec2(11.0, 0.0), c + vec2(-6.0, 10.0)];
            painter.add(egui::Shape::convex_polygon(points, white, egui::Stroke::NONE));
        } else {
            for dx in [-5.5, 5.5] {
                painter.rect_filled(Rect::from_center_size(c + vec2(dx, 0.0), vec2(5.0, 20.0)), 1.5, white);
            }
        }
        let tip = if status.paused || status.ended { "Play  (Space)" } else { "Pause  (Space)" };
        if response.on_hover_text(tip).clicked() {
            toggle_pause(player, status);
        }
        x += 52.0;

        // The time.
        let time = match status.duration {
            Some(duration) => format!("{} / {}", video::time_text(status.position), video::time_text(duration)),
            None => video::time_text(status.position),
        };
        let galley = painter.layout_no_wrap(time, FontId::proportional(17.0), white);
        painter.galley(egui::pos2(x, centre_y - galley.size().y / 2.0), galley.clone(), white);
        x += galley.size().x + 16.0;

        // The sound, at the right end.
        let volume_width = 100.0;
        let volume_track = Rect::from_min_max(egui::pos2(bar.right() - 22.0 - volume_width, centre_y - 12.0), egui::pos2(bar.right() - 22.0, centre_y + 12.0));
        let speaker = Rect::from_center_size(egui::pos2(volume_track.left() - 24.0, centre_y), vec2(32.0, 32.0));

        // The position bar between the time and the sound.
        let seek_track = Rect::from_min_max(egui::pos2(x, centre_y - 12.0), egui::pos2(speaker.left() - 14.0, centre_y + 12.0));
        if let Some(duration) = status.duration {
            let fraction = (status.position / duration).clamp(0.0, 1.0) as f32;
            if let Some(chosen) = track(ui, &painter, seek_track, fraction, "video_seek", white, dim) {
                let _ = player.command(&["seek", &format!("{:.3}", chosen as f64 * duration), "absolute"]);
            }
        }

        let response = ui.interact(speaker, ui.scope_id().with("video_mute"), Sense::click());
        paint_speaker(&painter, speaker.center(), if response.hovered() { white } else { Color32::from_white_alpha(220) }, status.muted);
        if response.on_hover_text(if status.muted { "Sound on  (M)" } else { "Mute  (M)" }).clicked() {
            player.set("mute", if status.muted { "no" } else { "yes" });
        }
        let level = if status.muted { 0.0 } else { (status.volume / 100.0).clamp(0.0, 1.0) as f32 };
        if let Some(chosen) = track(ui, &painter, volume_track, level, "video_volume", white, dim) {
            set_volume(player, chosen as f64 * 100.0);
            if status.muted {
                player.set("mute", "no");
            }
        }
    }
}

/// A thin bar filled up to `fraction`, which can be clicked or dragged. Returns the new
/// fraction while it is being used.
fn track(ui: &egui::Ui, painter: &egui::Painter, area: Rect, fraction: f32, id: &str, fill: Color32, empty: Color32) -> Option<f32> {
    let response = ui.interact(area, ui.scope_id().with(id), Sense::click_and_drag());
    let line = Rect::from_center_size(area.center(), vec2(area.width(), if response.hovered() || response.dragged() { 8.0 } else { 6.0 }));
    painter.rect_filled(line, 4.0, empty);
    let done = Rect::from_min_max(line.min, egui::pos2(line.left() + line.width() * fraction, line.bottom()));
    painter.rect_filled(done, 4.0, fill);
    painter.circle_filled(egui::pos2(done.right(), line.center().y), 7.0, fill);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() || response.dragged() {
        let pointer = response.interact_pointer_pos()?;
        return Some(((pointer.x - area.left()) / area.width()).clamp(0.0, 1.0));
    }
    None
}

/// A loudspeaker, with sound waves, or crossed out when muted.
fn paint_speaker(painter: &egui::Painter, c: egui::Pos2, ink: Color32, muted: bool) {
    let body = vec![c + vec2(-11.0, -4.0), c + vec2(-6.0, -4.0), c + vec2(0.0, -10.0), c + vec2(0.0, 10.0), c + vec2(-6.0, 4.0), c + vec2(-11.0, 4.0)];
    painter.add(egui::Shape::convex_polygon(body, ink, egui::Stroke::NONE));
    let stroke = egui::Stroke::new(2.2, ink);
    if muted {
        painter.line_segment([c + vec2(4.0, -5.0), c + vec2(13.0, 5.0)], stroke);
        painter.line_segment([c + vec2(13.0, -5.0), c + vec2(4.0, 5.0)], stroke);
    } else {
        for radius in [6.0_f32, 11.0] {
            let points: Vec<egui::Pos2> = (-4..=4).map(|i| {
                let angle = i as f32 * 0.17;
                c + vec2(radius * angle.cos(), radius * angle.sin())
            }).collect();
            painter.add(egui::Shape::line(points, stroke));
        }
    }
}

fn toggle_pause(player: &Player, status: Status) {
    if status.ended {
        let _ = player.command(&["seek", "0", "absolute"]);
        player.set("pause", "no");
    } else {
        player.set("pause", if status.paused { "no" } else { "yes" });
    }
}

fn seek_by(player: &Player, seconds: f64) {
    let _ = player.command(&["seek", &format!("{seconds}"), "relative"]);
}

fn set_volume(player: &Player, volume: f64) {
    player.set("volume", &format!("{:.0}", volume.clamp(0.0, 100.0)));
}

/// Open a file with the program Windows has for it (on other systems, the desktop's).
pub(super) fn open_with_default_app(path: &Path) -> std::io::Result<()> {
    let program = if cfg!(windows) { "explorer.exe" } else { "xdg-open" };
    std::process::Command::new(program).arg(path).spawn().map(|_| ())
}
