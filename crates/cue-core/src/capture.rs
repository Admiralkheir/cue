//! Grabs the game window and prepares the frame for a vision model.

use std::fmt;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageEncoder, RgbaImage};
use xcap::Window;

/// Longest edge sent to the model. 1080p keeps text legible at a moderate token cost.
pub const MAX_LONG_EDGE: u32 = 1920;
const JPEG_QUALITY: u8 = 85;
/// Anything smaller is a tooltip, menu or palette rather than the game itself.
const MIN_WIDTH: u32 = 320;
const MIN_HEIGHT: u32 = 240;

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error(
        "Cue isn't allowed to record the screen. Turn Cue on in System Settings > Privacy & \
         Security > Screen & System Audio Recording, then quit and reopen Cue. If it's \
         already on there, remove it with − and allow it again"
    )]
    NoScreenAccess,
    #[error("no game window found; bring the game to the front and try again")]
    NoTarget,
    #[error("screen capture failed: {0}")]
    Capture(#[from] xcap::XCapError),
    #[error("couldn't encode the capture: {0}")]
    Encode(#[from] image::ImageError),
}

impl CaptureError {
    /// Names the failure for the log, without details that could describe the window.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NoScreenAccess => "no_screen_access",
            Self::NoTarget => "no_target",
            Self::Capture(_) => "capture",
            Self::Encode(_) => "encode",
        }
    }
}

/// What we know about an on-screen window when picking the capture target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub pid: u32,
    pub focused: bool,
    pub minimized: bool,
    pub width: u32,
    pub height: u32,
}

/// Picks the topmost sizeable window of the frontmost app, skipping Cue's own windows.
/// `windows` must be ordered front to back.
pub fn choose_target(windows: &[WindowInfo], own_pid: u32) -> Option<usize> {
    windows.iter().position(|window| {
        window.focused
            && !window.minimized
            && window.pid != own_pid
            && window.width >= MIN_WIDTH
            && window.height >= MIN_HEIGHT
    })
}

/// A local window identity. Never send this to a provider or save it to disk.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WindowSource {
    pid: u32,
    id: u32,
}

impl WindowSource {
    fn of(window: &Window) -> Option<Self> {
        let pid = window.pid().ok()?;
        let id = window.id().ok()?;
        (pid != 0 && id != 0).then_some(Self { pid, id })
    }
}

/// An encoded frame of the game window, ready to send to a model.
#[derive(Clone)]
pub struct Capture {
    pub source: Option<WindowSource>,
    pub app_name: String,
    pub title: String,
    pub source_width: u32,
    pub source_height: u32,
    pub frame: EncodedFrame,
}

impl fmt::Debug for Capture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Capture")
            .field("app_name", &self.app_name)
            .field("title", &self.title)
            .field("source", &(self.source_width, self.source_height))
            .field("frame", &self.frame)
            .finish()
    }
}

#[derive(Clone)]
pub struct EncodedFrame {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// Which part of this capture the player wants to share for the conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameArea {
    #[default]
    Full,
    Left,
    Center,
    Right,
    Top,
    Bottom,
}

impl EncodedFrame {
    pub const MEDIA_TYPE: &str = "image/jpeg";

    /// Crop locally before building a request. Never fall back to the original on failure.
    pub fn into_area(self, area: FrameArea) -> Result<Self, image::ImageError> {
        if area == FrameArea::Full {
            return Ok(self);
        }
        let original = image::load_from_memory_with_format(&self.jpeg, image::ImageFormat::Jpeg)?;
        let (w, h) = (original.width(), original.height());
        let (half_w, half_h) = (w.div_ceil(2), h.div_ceil(2));
        let (x, y, width, height) = match area {
            FrameArea::Full => unreachable!(),
            FrameArea::Left => (0, 0, half_w, h),
            FrameArea::Center => ((w - half_w) / 2, 0, half_w, h),
            FrameArea::Right => (w - half_w, 0, half_w, h),
            FrameArea::Top => (0, 0, w, half_h),
            FrameArea::Bottom => (0, h - half_h, w, half_h),
        };
        encode_image(original.crop_imm(x, y, width, height))
    }
}

impl fmt::Debug for EncodedFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}x{} JPEG, {} bytes",
            self.width,
            self.height,
            self.jpeg.len()
        )
    }
}

/// Captures the frontmost app's main window. Blocking; run it off the UI thread.
///
/// `frontmost_pid` is the frontmost app as the caller sees it. Pass it when you can:
/// xcap's own focus check can be stale inside a long-running macOS app.
pub fn capture_focused_window(
    own_pid: u32,
    frontmost_pid: Option<u32>,
) -> Result<Capture, CaptureError> {
    capture_focused(own_pid, frontmost_pid, false)
}

pub fn capture_focused(
    own_pid: u32,
    frontmost_pid: Option<u32>,
    performance: bool,
) -> Result<Capture, CaptureError> {
    #[cfg(target_os = "macos")]
    if !screen_access::allowed() {
        return Err(CaptureError::NoScreenAccess);
    }
    let windows = Window::all()?;
    let infos: Vec<WindowInfo> = windows
        .iter()
        .map(|window| window_info(window, frontmost_pid))
        .collect();
    let target = &windows[choose_target(&infos, own_pid).ok_or(CaptureError::NoTarget)?];
    capture_window(target, WindowSource::of(target), performance)
}

/// The overlay itself may now be focused. Never substitute another window, even
/// if it has the same title or belongs to the same application.
pub fn recapture_window(source: WindowSource, performance: bool) -> Result<Capture, CaptureError> {
    #[cfg(target_os = "macos")]
    if !screen_access::allowed() {
        return Err(CaptureError::NoScreenAccess);
    }
    let target = Window::all()?
        .into_iter()
        .find(|window| WindowSource::of(window) == Some(source))
        .ok_or(CaptureError::NoTarget)?;
    if target.is_minimized().unwrap_or(true)
        || target.width()? < MIN_WIDTH
        || target.height()? < MIN_HEIGHT
    {
        return Err(CaptureError::NoTarget);
    }
    capture_window(&target, Some(source), performance)
}

fn capture_window(
    target: &Window,
    source: Option<WindowSource>,
    performance: bool,
) -> Result<Capture, CaptureError> {
    let image = target.capture_image()?;
    if source.is_some() && WindowSource::of(target) != source {
        return Err(CaptureError::NoTarget);
    }
    let (source_width, source_height) = image.dimensions();
    Ok(Capture {
        source,
        app_name: app_name_from(target.app_name().unwrap_or_default()),
        title: target.title().unwrap_or_default(),
        source_width,
        source_height,
        frame: encode_capture(image, performance)?,
    })
}

fn encode_capture(image: RgbaImage, performance: bool) -> Result<EncodedFrame, image::ImageError> {
    encode_jpeg(image, if performance { 1280 } else { MAX_LONG_EDGE })
}

#[cfg(target_os = "macos")]
mod screen_access {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    use std::sync::atomic::{AtomicBool, Ordering};

    static ASKED: AtomicBool = AtomicBool::new(false);

    /// Whether Cue may record the screen. Without asking, macOS neither prompts nor lists
    /// Cue under Screen Recording, so the user would have no way to allow it: asking shows
    /// macOS's prompt and adds Cue to that list. Asked once per run, since after a refusal
    /// macOS answers by bringing System Settings forward, over the game.
    pub fn allowed() -> bool {
        // SAFETY: both take no arguments and only read or request this app's permission.
        unsafe {
            CGPreflightScreenCaptureAccess()
                || (!ASKED.swap(true, Ordering::Relaxed) && CGRequestScreenCaptureAccess())
        }
    }
}

/// On Windows, xcap falls back to the executable's full path when it can't read an app's
/// name, which happens for most games and Store apps. Keep only the file name: the path
/// is no use as a profile name and shouldn't reach the model, since it can hold the
/// user's name.
fn app_name_from(raw: String) -> String {
    if !raw.contains('\\') {
        return raw;
    }
    let file = raw.rsplit('\\').next().unwrap_or_default();
    // `get`, not slicing: the last four bytes of a non-ASCII name can split a character.
    let stem = match file.len().checked_sub(4) {
        Some(end)
            if file
                .get(end..)
                .is_some_and(|ext| ext.eq_ignore_ascii_case(".exe")) =>
        {
            &file[..end]
        }
        _ => file,
    };
    stem.to_owned()
}

fn window_info(window: &Window, frontmost_pid: Option<u32>) -> WindowInfo {
    let pid = window.pid().unwrap_or_default();
    WindowInfo {
        pid,
        focused: match frontmost_pid {
            Some(frontmost) => pid == frontmost,
            None => window.is_focused().unwrap_or(false),
        },
        minimized: window.is_minimized().unwrap_or(false),
        width: window.width().unwrap_or_default(),
        height: window.height().unwrap_or_default(),
    }
}

/// Shrinks the frame to fit `max_long_edge`, keeping its aspect ratio, and encodes it as JPEG.
pub fn encode_jpeg(
    image: RgbaImage,
    max_long_edge: u32,
) -> Result<EncodedFrame, image::ImageError> {
    let mut image = DynamicImage::ImageRgba8(image);
    if image.width().max(image.height()) > max_long_edge {
        image = image.resize(max_long_edge, max_long_edge, FilterType::Triangle);
    }
    encode_image(image)
}

fn encode_image(image: DynamicImage) -> Result<EncodedFrame, image::ImageError> {
    // JPEG has no alpha channel.
    let rgb = image.into_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY).write_image(
        &rgb,
        rgb.width(),
        rgb.height(),
        ExtendedColorType::Rgb8,
    )?;
    Ok(EncodedFrame {
        width: rgb.width(),
        height: rgb.height(),
        jpeg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(pid: u32, focused: bool, width: u32, height: u32) -> WindowInfo {
        WindowInfo {
            pid,
            focused,
            minimized: false,
            width,
            height,
        }
    }

    #[test]
    fn performance_limits_the_long_edge_without_upscaling() {
        for (w, h, performance, expected) in [
            (1600, 900, true, (1280, 720)),
            (900, 1600, true, (720, 1280)),
            (1600, 900, false, (1600, 900)),
            (640, 360, true, (640, 360)),
        ] {
            let frame = encode_capture(RgbaImage::new(w, h), performance).unwrap();
            assert_eq!((frame.width, frame.height), expected);
        }
    }

    #[test]
    fn picks_topmost_sizeable_window_of_the_frontmost_app() {
        let windows = [
            window(7, false, 1920, 1080),
            window(42, true, 200, 30),
            window(42, true, 1600, 900),
            window(42, true, 1280, 720),
        ];
        assert_eq!(choose_target(&windows, 1), Some(2));
    }

    #[test]
    fn skips_own_and_minimized_windows() {
        let mut minimized = window(42, true, 1600, 900);
        minimized.minimized = true;
        let windows = [window(1, true, 380, 300), minimized];
        assert_eq!(choose_target(&windows, 1), None);
    }

    #[test]
    fn keeps_only_the_executable_name_of_a_path() {
        let dota =
            r"C:\Program Files (x86)\Steam\steamapps\common\dota 2 beta\game\bin\win64\dota2.exe";
        assert_eq!(app_name_from(dota.into()), "dota2");
        assert_eq!(app_name_from(r"D:\Games\Game.EXE".into()), "Game");
        assert_eq!(app_name_from(r"C:\Tools\launcher".into()), "launcher");
        assert_eq!(app_name_from("Notepad".into()), "Notepad");
        assert_eq!(app_name_from("Hollow Knight".into()), "Hollow Knight");
        assert_eq!(app_name_from(String::new()), "");
        assert_eq!(app_name_from(r"C:\Games\ゲーム".into()), "ゲーム");
        assert_eq!(app_name_from(r"C:\Games\ゲーム.exe".into()), "ゲーム");
    }

    #[test]
    fn only_the_selected_area_is_in_the_encoded_image() {
        let image = RgbaImage::from_fn(161, 101, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let frame = encode_jpeg(image, MAX_LONG_EDGE).unwrap();
        assert_eq!(
            frame.clone().into_area(FrameArea::Full).unwrap().jpeg,
            frame.jpeg
        );
        for (area, size, center) in [
            (FrameArea::Left, (81, 101), (40, 50)),
            (FrameArea::Center, (81, 101), (80, 50)),
            (FrameArea::Right, (81, 101), (120, 50)),
            (FrameArea::Top, (161, 51), (80, 25)),
            (FrameArea::Bottom, (161, 51), (80, 75)),
        ] {
            let part = frame.clone().into_area(area).unwrap();
            assert_eq!((part.width, part.height), size);
            let decoded = image::load_from_memory(&part.jpeg).unwrap().into_rgb8();
            assert_eq!(decoded.dimensions(), size);
            let pixel = decoded.get_pixel(size.0 / 2, size.1 / 2);
            // Allow a small color error across the two JPEG encodes.
            assert!(pixel[0].abs_diff(center.0) < 6 && pixel[1].abs_diff(center.1) < 6);
        }
    }

    #[test]
    fn a_failed_crop_cannot_return_the_original_frame() {
        let frame = EncodedFrame {
            width: 100,
            height: 100,
            jpeg: vec![42],
        };
        assert!(frame.into_area(FrameArea::Center).is_err());
    }

    #[test]
    fn downscales_large_frames_to_the_long_edge() {
        let frame = encode_jpeg(RgbaImage::new(3840, 2160), MAX_LONG_EDGE).unwrap();
        assert_eq!((frame.width, frame.height), (1920, 1080));
        assert_eq!(
            &frame.jpeg[..2],
            &[0xFF, 0xD8],
            "JPEG start-of-image marker"
        );
    }

    #[test]
    fn keeps_small_frames_as_they_are() {
        let frame = encode_jpeg(RgbaImage::new(800, 600), MAX_LONG_EDGE).unwrap();
        assert_eq!((frame.width, frame.height), (800, 600));
    }
}
