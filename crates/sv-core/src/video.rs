//! Video files. They are played with libmpv, which is loaded when first needed: on
//! Windows `libmpv-2.dll` next to `superview.exe`. Without it SuperView still runs; videos
//! then show as files that cannot be played.
//!
//! Frames are drawn by mpv into memory (its "software" renderer), so the window's own
//! graphics are never shared with it. mpv plays the sound itself.

use crate::decode::Bitmap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// File name endings of the video files SuperView lists.
pub const EXTENSIONS: [&str; 31] = [
    "mp4", "m4v", "mov", "qt", "avi", "mkv", "webm", "wmv", "asf", "flv", "f4v", "mpg", "mpeg", "mpe", "m1v", "m2v",
    "vob", "ts", "mts", "m2ts", "3gp", "3g2", "ogv", "divx", "xvid", "rm", "rmvb", "mxf", "dv", "y4m", "mjpeg",
];

/// True when the file name looks like a video.
pub fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// The name of the library file, for messages.
pub const LIBRARY_NAME: &str = if cfg!(windows) { "libmpv-2.dll" } else { "libmpv.so.2" };

// ----- the library ----------------------------------------------------------------------

type Handle = *mut c_void;
type RenderContext = *mut c_void;

#[repr(C)]
struct Event {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_NONE: c_int = 0;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_PLAYBACK_RESTART: c_int = 21;
const PARAM_INVALID: c_int = 0;
const PARAM_API_TYPE: c_int = 1;
const PARAM_SW_SIZE: c_int = 17;
const PARAM_SW_FORMAT: c_int = 18;
const PARAM_SW_STRIDE: c_int = 19;
const PARAM_SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;

/// The few libmpv functions SuperView uses.
struct Lib {
    _library: libloading::Library,
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    terminate_destroy: unsafe extern "C" fn(Handle),
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *mut Event,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    render_create: unsafe extern "C" fn(*mut RenderContext, Handle, *mut RenderParam) -> c_int,
    render_set_update_callback: unsafe extern "C" fn(RenderContext, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    render_update: unsafe extern "C" fn(RenderContext) -> u64,
    render_render: unsafe extern "C" fn(RenderContext, *mut RenderParam) -> c_int,
    render_free: unsafe extern "C" fn(RenderContext),
}

// The functions are plain C functions of a library that stays loaded.
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

fn load() -> Result<Lib, String> {
    // Next to the program first, then wherever the system looks for libraries.
    let beside = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()));
    let names: &[&str] = if cfg!(windows) { &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"] } else { &["libmpv.so.2", "libmpv.so.1", "libmpv.so"] };
    let mut library = None;
    for name in names {
        let candidates = beside.iter().map(|dir| dir.join(name).into_os_string()).chain([std::ffi::OsString::from(name)]);
        for candidate in candidates {
            // Loading a library runs its start-up code; libmpv's only sets itself up.
            if let Ok(found) = unsafe { libloading::Library::new(&candidate) } {
                library = Some(found);
                break;
            }
        }
        if library.is_some() {
            break;
        }
    }
    let library = library.ok_or_else(|| format!("Video playback needs {LIBRARY_NAME} next to superview.exe."))?;
    macro_rules! symbol {
        ($name:literal) => {
            *unsafe { library.get($name) }.map_err(|e| format!("{LIBRARY_NAME} is not usable: {e}"))?
        };
    }
    Ok(Lib {
        create: symbol!(b"mpv_create\0"),
        initialize: symbol!(b"mpv_initialize\0"),
        terminate_destroy: symbol!(b"mpv_terminate_destroy\0"),
        set_option_string: symbol!(b"mpv_set_option_string\0"),
        set_property_string: symbol!(b"mpv_set_property_string\0"),
        get_property: symbol!(b"mpv_get_property\0"),
        command: symbol!(b"mpv_command\0"),
        wait_event: symbol!(b"mpv_wait_event\0"),
        error_string: symbol!(b"mpv_error_string\0"),
        render_create: symbol!(b"mpv_render_context_create\0"),
        render_set_update_callback: symbol!(b"mpv_render_context_set_update_callback\0"),
        render_update: symbol!(b"mpv_render_context_update\0"),
        render_render: symbol!(b"mpv_render_context_render\0"),
        render_free: symbol!(b"mpv_render_context_free\0"),
        _library: library,
    })
}

fn lib() -> Result<&'static Lib, String> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// Whether videos can be played; the error says why not.
pub fn available() -> Result<(), String> {
    lib().map(|_| ())
}

fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

// ----- playing ------------------------------------------------------------------------

/// Called by mpv, from its own thread, when a new frame can be drawn.
type UpdateCallback = Box<dyn Fn() + Send + Sync>;

unsafe extern "C" fn on_update(data: *mut c_void) {
    let callback = unsafe { &*(data as *const UpdateCallback) };
    callback();
}

/// One open video file.
pub struct Player {
    lib: &'static Lib,
    handle: Handle,
    render: RenderContext,
    /// Kept alive for as long as mpv may call it.
    _callback: Option<Box<UpdateCallback>>,
    /// Where frames are drawn; reused between frames.
    buffer: Vec<u8>,
}

// libmpv handles may be used from any thread.
unsafe impl Send for Player {}

/// What a player reports when asked.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Status {
    /// Seconds from the start.
    pub position: f64,
    /// Seconds, when known.
    pub duration: Option<f64>,
    pub paused: bool,
    /// Played to the end (the last frame stays on screen).
    pub ended: bool,
    pub volume: f64,
    pub muted: bool,
    /// Size of the picture, once known.
    pub width: u32,
    pub height: u32,
}

impl Player {
    /// Open `path`. `options` are mpv options such as `("pause", "yes")`. `on_frame` is
    /// called from mpv's thread whenever a new frame is ready to draw.
    pub fn open(path: &Path, options: &[(&str, &str)], on_frame: Option<UpdateCallback>) -> Result<Player, String> {
        let lib = lib()?;
        let handle = unsafe { (lib.create)() };
        if handle.is_null() {
            return Err("mpv could not start".to_string());
        }
        let mut player = Player { lib, handle, render: std::ptr::null_mut(), _callback: None, buffer: Vec::new() };
        let base = [
            ("vo", "libmpv"),
            // Stay on the last frame at the end instead of closing the file.
            ("keep-open", "yes"),
            ("idle", "yes"),
            ("osc", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("terminal", "no"),
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("hwdec", "auto-copy-safe"),
        ];
        for (name, value) in base.iter().chain(options) {
            unsafe { (lib.set_option_string)(handle, c(name).as_ptr(), c(value).as_ptr()) };
        }
        player.check(unsafe { (lib.initialize)(handle) })?;

        let api = c("sw");
        let mut params = [
            RenderParam { kind: PARAM_API_TYPE, data: api.as_ptr() as *mut c_void },
            RenderParam { kind: PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        let mut render: RenderContext = std::ptr::null_mut();
        let code = unsafe { (lib.render_create)(&mut render, handle, params.as_mut_ptr()) };
        player.check(code)?;
        player.render = render;
        if let Some(callback) = on_frame {
            let callback = Box::new(callback);
            let data = &*callback as *const UpdateCallback as *mut c_void;
            unsafe { (lib.render_set_update_callback)(player.render, Some(on_update), data) };
            player._callback = Some(callback);
        }
        let file = path.to_string_lossy();
        player.command(&["loadfile", &file])?;
        Ok(player)
    }

    fn check(&self, code: c_int) -> Result<(), String> {
        if code >= 0 {
            return Ok(());
        }
        let text = unsafe { CStr::from_ptr((self.lib.error_string)(code)) };
        Err(text.to_string_lossy().into_owned())
    }

    /// Run an mpv command, e.g. `["seek", "5", "relative"]`.
    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        let owned: Vec<CString> = args.iter().map(|a| c(a)).collect();
        let mut pointers: Vec<*const c_char> = owned.iter().map(|a| a.as_ptr()).collect();
        pointers.push(std::ptr::null());
        self.check(unsafe { (self.lib.command)(self.handle, pointers.as_ptr()) })
    }

    /// Set an mpv property, e.g. `("pause", "yes")`.
    pub fn set(&self, name: &str, value: &str) {
        unsafe { (self.lib.set_property_string)(self.handle, c(name).as_ptr(), c(value).as_ptr()) };
    }

    fn get_f64(&self, name: &str) -> Option<f64> {
        let mut value = 0.0_f64;
        let code = unsafe { (self.lib.get_property)(self.handle, c(name).as_ptr(), FORMAT_DOUBLE, &mut value as *mut f64 as *mut c_void) };
        (code >= 0).then_some(value)
    }

    fn get_flag(&self, name: &str) -> bool {
        let mut value: c_int = 0;
        let code = unsafe { (self.lib.get_property)(self.handle, c(name).as_ptr(), FORMAT_FLAG, &mut value as *mut c_int as *mut c_void) };
        code >= 0 && value != 0
    }

    pub fn status(&self) -> Status {
        Status {
            position: self.get_f64("time-pos").unwrap_or(0.0),
            duration: self.get_f64("duration").filter(|d| *d > 0.0),
            paused: self.get_flag("pause"),
            ended: self.get_flag("eof-reached"),
            volume: self.get_f64("volume").unwrap_or(100.0),
            muted: self.get_flag("mute"),
            width: self.get_f64("dwidth").unwrap_or(0.0) as u32,
            height: self.get_f64("dheight").unwrap_or(0.0) as u32,
        }
    }

    /// The error that ended the file, if opening or decoding it failed. Also clears
    /// mpv's queue of events.
    pub fn failure(&self) -> Option<String> {
        let mut failure = None;
        loop {
            let event = unsafe { &*(self.lib.wait_event)(self.handle, 0.0) };
            match event.event_id {
                EVENT_NONE | EVENT_SHUTDOWN => break,
                EVENT_END_FILE if !event.data.is_null() => {
                    // mpv_event_end_file: reason (int), error (int), ...
                    let error = unsafe { *(event.data as *const c_int).add(1) };
                    if error < 0 {
                        failure = self.check(error).err();
                    }
                }
                _ => {}
            }
        }
        failure
    }

    /// Whether a new frame is waiting to be drawn.
    pub fn frame_ready(&self) -> bool {
        unsafe { (self.lib.render_update)(self.render) & UPDATE_FRAME != 0 }
    }

    /// Draw the current frame at `width` × `height` (black bars keep its shape).
    pub fn render(&mut self, width: u32, height: u32) -> Option<Bitmap> {
        if width == 0 || height == 0 {
            return None;
        }
        // Each row a multiple of 64 bytes, which mpv draws fastest.
        let stride = (width as usize * 4).div_ceil(64) * 64;
        self.buffer.resize(stride * height as usize, 0);
        let mut size = [width as c_int, height as c_int];
        let format = c("rgb0");
        let mut stride_value = stride;
        let mut params = [
            RenderParam { kind: PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            RenderParam { kind: PARAM_SW_FORMAT, data: format.as_ptr() as *mut c_void },
            RenderParam { kind: PARAM_SW_STRIDE, data: &mut stride_value as *mut usize as *mut c_void },
            RenderParam { kind: PARAM_SW_POINTER, data: self.buffer.as_mut_ptr() as *mut c_void },
            RenderParam { kind: PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        if unsafe { (self.lib.render_render)(self.render, params.as_mut_ptr()) } < 0 {
            return None;
        }
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for row in self.buffer.chunks_exact(stride).take(height as usize) {
            for pixel in row[..width as usize * 4].chunks_exact(4) {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        Some(Bitmap { width, height, rgba })
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            if !self.render.is_null() {
                (self.lib.render_free)(self.render);
            }
            (self.lib.terminate_destroy)(self.handle);
        }
    }
}

/// Fit `width` × `height` inside `max_side`, keeping the shape.
pub fn fit(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    if longest <= max_side {
        return (width.max(1), height.max(1));
    }
    let scale = max_side as f64 / longest as f64;
    (((width as f64 * scale).round() as u32).max(1), ((height as f64 * scale).round() as u32).max(1))
}

// ----- thumbnails ---------------------------------------------------------------------

/// A still from about a tenth into the video, at most `max_side` on its longer side,
/// with a play sign and the running time drawn on it.
pub fn thumbnail(path: &Path, max_side: u32) -> Result<Bitmap, String> {
    let mut player = Player::open(path, &[("pause", "yes"), ("start", "10%"), ("audio", "no"), ("hr-seek", "yes"), ("hwdec", "no")], None)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    // Wait until the seek to the start position has finished.
    loop {
        if Instant::now() > deadline {
            return Err("the video did not open in time".to_string());
        }
        let event = unsafe { &*(player.lib.wait_event)(player.handle, 0.1) };
        match event.event_id {
            EVENT_PLAYBACK_RESTART => break,
            EVENT_END_FILE if !event.data.is_null() => {
                let error = unsafe { *(event.data as *const c_int).add(1) };
                player.check(error)?;
                return Err("the video could not be read".to_string());
            }
            _ => {}
        }
    }
    while !player.frame_ready() {
        if Instant::now() > deadline {
            return Err("the video showed no picture in time".to_string());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = player.status();
    let (width, height) = fit(status.width.max(1), status.height.max(1), max_side);
    let mut bitmap = player.render(width, height).ok_or("the video could not be drawn")?;
    mark_as_video(&mut bitmap, status.duration);
    Ok(bitmap)
}

/// `1:05`, `12:30` or `1:02:03`.
pub fn time_text(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Draw a round play sign in the middle and the running time in the lower right corner.
fn mark_as_video(bitmap: &mut Bitmap, duration: Option<f64>) {
    let (w, h) = (bitmap.width as i64, bitmap.height as i64);
    let mut blend = |x: i64, y: i64, color: [u8; 3], alpha: f32| {
        if x < 0 || y < 0 || x >= w || y >= h {
            return;
        }
        let i = ((y * w + x) * 4) as usize;
        for (c, value) in color.iter().enumerate() {
            let old = bitmap.rgba[i + c] as f32;
            bitmap.rgba[i + c] = (old + (*value as f32 - old) * alpha).round() as u8;
        }
    };

    // The play sign: a dark disc with a white triangle.
    let radius = (w.min(h) as f32 * 0.16).max(8.0);
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let r = radius.ceil() as i64;
    for y in (cy as i64 - r)..=(cy as i64 + r) {
        for x in (cx as i64 - r)..=(cx as i64 + r) {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let distance = (dx * dx + dy * dy).sqrt();
            let edge = (radius - distance).clamp(0.0, 1.0);
            if edge <= 0.0 {
                continue;
            }
            blend(x, y, [0, 0, 0], 0.55 * edge);
            // The triangle points right, its centre a little right of the disc's.
            let (tx, ty) = (dx + radius * 0.1, dy);
            let size = radius * 0.45;
            if tx > -size && tx < size && ty.abs() < (size - tx) * 0.58 {
                blend(x, y, [255, 255, 255], 0.95 * edge);
            }
        }
    }

    // The running time, in a small built-in figure set.
    let Some(duration) = duration else { return };
    let text = time_text(duration);
    let scale = ((h as f32 / 90.0).round() as i64).clamp(1, 3);
    let glyph_w = 4 * scale;
    let text_w = text.len() as i64 * glyph_w - scale;
    let pad = 3 * scale;
    let (x0, y0) = (w - text_w - pad * 2 - 2 * scale, h - 7 * scale - pad * 2 - 2 * scale);
    for y in y0..y0 + 7 * scale + pad * 2 {
        for x in x0..x0 + text_w + pad * 2 {
            blend(x, y, [0, 0, 0], 0.65);
        }
    }
    for (i, ch) in text.chars().enumerate() {
        let Some(rows) = glyph(ch) else { continue };
        for (row, bits) in rows.iter().enumerate() {
            for column in 0..3 {
                if bits & (0b100 >> column) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let x = x0 + pad + i as i64 * glyph_w + column * scale + sx;
                        let y = y0 + pad + row as i64 * scale + sy;
                        blend(x, y, [255, 255, 255], 1.0);
                    }
                }
            }
        }
    }
}

/// Figures three dots wide and seven high, one row per number, high bit on the left.
fn glyph(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b001, 0b111, 0b100, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b001, 0b111, 0b001, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b101, 0b111, 0b001, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b100, 0b111, 0b001, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b100, 0b111, 0b101, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b010, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b101, 0b111, 0b101, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b101, 0b111, 0b001, 0b001, 0b111],
        ':' => [0b000, 0b010, 0b010, 0b000, 0b010, 0b010, 0b000],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_names_and_times() {
        assert!(is_video(Path::new("a/b/Holiday.MP4")));
        assert!(is_video(Path::new("clip.mkv")));
        assert!(!is_video(Path::new("photo.jpg")));
        assert!(!is_video(Path::new("noext")));
        assert_eq!(time_text(5.4), "0:05");
        assert_eq!(time_text(754.0), "12:34");
        assert_eq!(time_text(3723.0), "1:02:03");
        assert_eq!(fit(1920, 1080, 256), (256, 144));
        assert_eq!(fit(100, 50, 256), (100, 50));
    }

    #[test]
    fn marking_stays_inside_the_picture() {
        for (w, h) in [(1, 1), (16, 9), (256, 144), (90, 256)] {
            let mut bitmap = Bitmap { width: w, height: h, rgba: vec![100; (w * h * 4) as usize] };
            mark_as_video(&mut bitmap, Some(3723.0));
            assert_eq!(bitmap.rgba.len(), (w * h * 4) as usize);
        }
    }
}
