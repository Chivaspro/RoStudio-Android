//! User-configurable application appearance: persistent image/video backgrounds,
//! background opacity/dimming, fit mode, and per-frame background presentation.
//!
//! Theme colours and widget/button styling remain owned by `theme.rs`; this
//! module only paints behind the existing UI so control geometry and styles
//! are unchanged.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundKind {
    #[default]
    None,
    Image,
    Video,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundFit {
    #[default]
    Cover,
    Contain,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub background_kind: BackgroundKind,
    pub background_path: String,
    /// Alpha of the selected image/video background (0.15–1.0).
    pub background_opacity: f32,
    /// Black overlay applied above the image/video (0.0–0.85).
    pub background_dim: f32,
    pub background_fit: BackgroundFit,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            background_kind: BackgroundKind::None,
            background_path: String::new(),
            background_opacity: 0.82,
            background_dim: 0.32,
            background_fit: BackgroundFit::Cover,
        }
    }
}

impl AppearanceSettings {
    fn sanitize(mut self) -> Self {
        self.background_opacity = if self.background_opacity.is_finite() {
            self.background_opacity.clamp(0.15, 1.0)
        } else {
            0.82
        };
        self.background_dim = if self.background_dim.is_finite() {
            self.background_dim.clamp(0.0, 0.85)
        } else {
            0.32
        };
        if self.background_path.trim().is_empty() {
            self.background_path.clear();
            self.background_kind = BackgroundKind::None;
        }
        self
    }
}

fn settings_path() -> PathBuf {
    rustudio_core::paths::config()
        .join("rustudio")
        .join("appearance.json")
}

fn background_dir() -> PathBuf {
    rustudio_core::paths::config()
        .join("rustudio")
        .join("backgrounds")
}

fn read_settings() -> AppearanceSettings {
    std::fs::read(settings_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<AppearanceSettings>(&bytes).ok())
        .unwrap_or_default()
        .sanitize()
}

fn store() -> &'static RwLock<AppearanceSettings> {
    static STORE: OnceLock<RwLock<AppearanceSettings>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(read_settings()))
}

/// Reloads the persisted settings once during app startup.
pub fn init() {
    if let Ok(mut current) = store().write() {
        *current = read_settings();
    }
    stop_video_runtime();
}

pub fn current() -> AppearanceSettings {
    store().read().map(|s| s.clone()).unwrap_or_default()
}

pub fn update(next: AppearanceSettings) -> Result<(), String> {
    let next = next.sanitize();
    let path = settings_path();
    let parent = path.parent().ok_or("Appearance settings path has no parent directory")?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Could not create appearance settings folder: {e}"))?;
    let bytes = serde_json::to_vec_pretty(&next)
        .map_err(|e| format!("Could not serialize appearance settings: {e}"))?;
    std::fs::write(&path, bytes)
        .map_err(|e| format!("Could not save appearance settings: {e}"))?;
    if let Ok(mut current) = store().write() {
        *current = next;
    }
    Ok(())
}

pub fn clear_background() -> Result<(), String> {
    let mut settings = current();
    settings.background_kind = BackgroundKind::None;
    settings.background_path.clear();
    update(settings)?;
    stop_video_runtime();
    Ok(())
}

/// Copies a selected asset into RoStudio's own settings folder so it remains
/// available after the original file is moved or deleted.
pub fn import_background(path: &Path, kind: BackgroundKind) -> Result<AppearanceSettings, String> {
    if !path.is_file() {
        return Err(format!("Background file does not exist: {}", path.display()));
    }
    let metadata = std::fs::metadata(path)
        .map_err(|e| format!("Could not inspect background file: {e}"))?;
    let max_bytes = if kind == BackgroundKind::Video { 512 * 1024 * 1024 } else { 64 * 1024 * 1024 };
    if metadata.len() > max_bytes {
        return Err(format!("Background file is too large (maximum {} MB).", max_bytes / (1024 * 1024)));
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match kind {
        BackgroundKind::None => return Err("Choose an image or video background.".into()),
        BackgroundKind::Image => {
            if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tga") {
                return Err("Image backgrounds support PNG, JPG, WEBP, BMP, and TGA files.".into());
            }
            let decoded = image::open(path)
                .map_err(|e| format!("Could not decode background image: {e}"))?;
            let (w, h) = (decoded.width(), decoded.height());
            if w == 0 || h == 0 || w > 8192 || h > 8192 || (w as u64 * h as u64) > 32_000_000 {
                return Err("Image dimensions are too large for a background (maximum 8192 px per side / 32 MP).".into());
            }
        }
        BackgroundKind::Video => {
            if !matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "mkv" | "webm" | "3gp" | "avi") {
                return Err("Video backgrounds support MP4, M4V, MOV, MKV, WEBM, 3GP, and AVI files.".into());
            }
            validate_video_file(path)?;
        }
    }

    let dir = background_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create background folder '{}': {e}", dir.display()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("System clock error: {e}"))?
        .as_millis();
    let dest = dir.join(format!("background-{stamp}.{ext}"));
    std::fs::copy(path, &dest)
        .map_err(|e| format!("Could not copy background asset into RoStudio: {e}"))?;

    let mut settings = current();
    settings.background_kind = kind;
    settings.background_path = dest.to_string_lossy().into_owned();
    update(settings.clone())?;
    stop_video_runtime();
    Ok(settings)
}

fn validate_video_file(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        // Android's MediaMetadataRetriever / MediaCodec path validates the
        // selected file when playback starts. The Android framework supports
        // the common MP4/M4V/MOV/3GP containers on supported devices.
        let _ = path;
        return Ok(());
    }
    #[cfg(not(target_os = "android"))]
    {
        if let Some((w, h)) = ffprobe_dimensions(path) {
            if w > 0 && h > 0 && w <= 16384 && h <= 16384 {
                let ffmpeg_available = std::process::Command::new("ffmpeg")
                    .arg("-version")
                    .output()
                    .is_ok_and(|output| output.status.success());
                if ffmpeg_available {
                    return Ok(());
                }
            }
        }
        if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("webm")) {
            if let Ok(bytes) = std::fs::read(path) {
                let track = rustudio_engine::runtime::domains::media::video::demux(std::sync::Arc::new(bytes))
                    .ok_or_else(|| "Could not read a supported VP8/VP9 WebM video stream.".to_string())?;
                if !rustudio_engine::runtime::domains::media::video::decoder_available() {
                    return Err("WebM playback needs the system libvpx decoder. Install FFmpeg (with ffprobe) or libvpx, then try again.".into());
                }
                let mut decoder = rustudio_engine::runtime::domains::media::video::Decoder::new(std::sync::Arc::new(track))
                    .ok_or_else(|| "The WebM decoder is unavailable on this device.".to_string())?;
                if decoder.frame_at(0.0).is_some() {
                    return Ok(());
                }
            }
        }
        Err("Video backgrounds need FFmpeg/ffprobe on desktop. A VP8/VP9 WebM can also use system libvpx.".into())
    }
}

#[cfg(not(target_os = "android"))]
fn ffprobe_dimensions(path: &Path) -> Option<(u32, u32)> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height",
            "-of", "csv=s=x:p=0",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let (w, h) = text.trim().split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[derive(Clone)]
struct VideoFrame {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

#[cfg(not(target_os = "android"))]
struct VideoRuntime {
    path: String,
    receiver: std::sync::mpsc::Receiver<VideoFrame>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "android")]
struct VideoRuntime {
    path: String,
    receiver: std::sync::mpsc::Receiver<VideoFrame>,
}

fn video_runtime() -> &'static Mutex<Option<VideoRuntime>> {
    static RUNTIME: OnceLock<Mutex<Option<VideoRuntime>>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(None))
}

#[cfg(target_os = "android")]
fn android_frame_sender() -> &'static Mutex<Option<std::sync::mpsc::SyncSender<VideoFrame>>> {
    static SENDER: OnceLock<Mutex<Option<std::sync::mpsc::SyncSender<VideoFrame>>>> = OnceLock::new();
    SENDER.get_or_init(|| Mutex::new(None))
}

/// Called by the Android MediaMetadataRetriever callback. The byte buffer is
/// copied into a one-frame channel; stale frames are dropped rather than queued.
#[cfg(target_os = "android")]
pub fn push_android_video_frame(width: u32, height: u32, rgba: Vec<u8>) {
    let expected = width as usize * height as usize * 4;
    if width == 0 || height == 0 || expected != rgba.len() || expected > 1280 * 1280 * 4 {
        return;
    }
    if let Ok(sender) = android_frame_sender().lock() {
        if let Some(sender) = sender.as_ref() {
            let _ = sender.try_send(VideoFrame { width: width as usize, height: height as usize, rgba });
        }
    }
}

fn stop_video_runtime() {
    let old = video_runtime().lock().ok().and_then(|mut runtime| runtime.take());
    if let Some(mut old) = old {
        #[cfg(not(target_os = "android"))]
        {
            old.stop.store(true, std::sync::atomic::Ordering::Release);
            if let Some(thread) = old.thread.take() {
                let _ = thread.join();
            }
        }
        #[cfg(target_os = "android")]
        {
            if let Ok(mut sender) = android_frame_sender().lock() {
                *sender = None;
            }
            let _ = crate::android::jni::stop_background_video();
        }
    }
}

fn ensure_video_runtime(path: &str) {
    let already_running = video_runtime()
        .lock()
        .ok()
        .and_then(|runtime| runtime.as_ref().map(|runtime| runtime.path == path))
        .unwrap_or(false);
    if already_running {
        return;
    }
    stop_video_runtime();
    let (sender, receiver) = std::sync::mpsc::sync_channel::<VideoFrame>(1);

    #[cfg(target_os = "android")]
    {
        if let Ok(mut target) = android_frame_sender().lock() {
            *target = Some(sender);
        }
        if let Err(error) = crate::android::jni::start_background_video(path) {
            if let Ok(mut target) = android_frame_sender().lock() {
                *target = None;
            }
            log::warn!("Could not start Android video background: {error}");
            return;
        }
        if let Ok(mut runtime) = video_runtime().lock() {
            *runtime = Some(VideoRuntime { path: path.to_string(), receiver });
        }
    }

    #[cfg(not(target_os = "android"))]
    {
        let path_buf = PathBuf::from(path);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("rostudio-background-video".into())
            .spawn(move || video_worker(path_buf, sender, thread_stop));
        match thread {
            Ok(thread) => {
                if let Ok(mut runtime) = video_runtime().lock() {
                    *runtime = Some(VideoRuntime { path: path.to_string(), receiver, stop, thread: Some(thread) });
                }
            }
            Err(error) => log::warn!("Could not start video background worker: {error}"),
        }
    }
}

#[derive(Clone)]
struct CachedTexture {
    key: String,
    texture: egui::TextureHandle,
}

fn upload_texture(ctx: &egui::Context, key: &str, frame: VideoFrame) -> egui::TextureHandle {
    let image = egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
    let id = egui::Id::new("rostudio_appearance_background_texture");
    let cached = ctx.data_mut(|data| data.get_temp::<CachedTexture>(id));
    if let Some(mut cached) = cached {
        if cached.key == key {
            cached.texture.set(image, egui::TextureOptions::LINEAR);
            let texture = cached.texture.clone();
            ctx.data_mut(|data| data.insert_temp(id, cached));
            return texture;
        }
    }
    let texture = ctx.load_texture(key.to_string(), image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|data| data.insert_temp(id, CachedTexture { key: key.to_string(), texture: texture.clone() }));
    texture
}

fn load_image_texture(ctx: &egui::Context, path: &str) -> Option<egui::TextureHandle> {
    let path_buf = PathBuf::from(path);
    let modified = std::fs::metadata(&path_buf).ok()?.modified().ok()?;
    let key = format!("appearance-image:{}:{:?}", path, modified);
    let id = egui::Id::new("rostudio_appearance_background_texture");
    if let Some(cached) = ctx.data_mut(|data| data.get_temp::<CachedTexture>(id)) {
        if cached.key == key {
            return Some(cached.texture);
        }
    }
    let rgba = image::open(&path_buf).ok()?.to_rgba8();
    let width = rgba.width() as usize;
    let height = rgba.height() as usize;
    let frame = VideoFrame { width, height, rgba: rgba.into_raw() };
    Some(upload_texture(ctx, &key, frame))
}

fn fitted_rect(view: egui::Rect, width: usize, height: usize, fit: BackgroundFit) -> egui::Rect {
    if width == 0 || height == 0 || view.width() <= 0.0 || view.height() <= 0.0 {
        return view;
    }
    let sx = view.width() / width as f32;
    let sy = view.height() / height as f32;
    let scale = match fit {
        BackgroundFit::Cover => sx.max(sy),
        BackgroundFit::Contain => sx.min(sy),
    };
    let size = egui::vec2(width as f32 * scale, height as f32 * scale);
    egui::Rect::from_center_size(view.center(), size)
}

/// Paints the active XML gradient or a user-selected image/video behind the
/// existing editor UI. Call once near the beginning of every UI frame.
pub fn paint_background(ctx: &egui::Context) {
    let view = ctx.content_rect();
    if !view.is_positive() {
        return;
    }
    let settings = current();
    let painter = ctx.layer_painter(egui::LayerId::background());
    let gradient = crate::studio_ui::theme::active_gradient();
    if let Some(gradient) = gradient {
        paint_gradient(&painter, view, gradient);
    } else {
        painter.rect_filled(view, 0.0, crate::studio_ui::theme::current().canvas);
    }

    let texture = match settings.background_kind {
        BackgroundKind::None => None,
        BackgroundKind::Image => load_image_texture(ctx, &settings.background_path),
        BackgroundKind::Video => {
            ensure_video_runtime(&settings.background_path);
            let mut latest = None;
            if let Ok(runtime) = video_runtime().lock() {
                if let Some(runtime) = runtime.as_ref() {
                    while let Ok(frame) = runtime.receiver.try_recv() {
                        latest = Some(frame);
                    }
                }
            }
            latest.map(|frame| upload_texture(ctx, &format!("appearance-video:{}", settings.background_path), frame))
                .or_else(|| {
                    let id = egui::Id::new("rostudio_appearance_background_texture");
                    ctx.data_mut(|data| data.get_temp::<CachedTexture>(id))
                        .filter(|cached| cached.key.starts_with("appearance-video:"))
                        .map(|cached| cached.texture)
                })
        }
    };

    if let Some(texture) = texture {
        let size = texture.size();
        let dest = fitted_rect(view, size[0], size[1], settings.background_fit);
        let alpha = (settings.background_opacity * 255.0).round().clamp(0.0, 255.0) as u8;
        painter.image(
            texture.id(),
            dest,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::from_white_alpha(alpha),
        );
        let dim = (settings.background_dim * 255.0).round().clamp(0.0, 255.0) as u8;
        if dim > 0 {
            painter.rect_filled(view, 0.0, egui::Color32::from_black_alpha(dim));
        }
    }

    if settings.background_kind == BackgroundKind::Video {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
}

fn paint_gradient(painter: &egui::Painter, rect: egui::Rect, gradient: crate::studio_ui::theme::ThemeGradient) {
    let radians = (gradient.angle_degrees as f32).to_radians();
    let dir = egui::vec2(radians.cos(), radians.sin());
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let projections = corners.map(|p| p.to_vec2().dot(dir));
    let min = projections.iter().copied().fold(f32::INFINITY, f32::min);
    let max = projections.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let span = (max - min).max(0.001);
    let color_at = |t: f32| {
        let t = t.clamp(0.0, 1.0);
        let a = gradient.from;
        let b = gradient.to;
        egui::Color32::from_rgba_unmultiplied(
            (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8,
            (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8,
            (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8,
            (a.a() as f32 + (b.a() as f32 - a.a() as f32) * t).round() as u8,
        )
    };
    let mut mesh = egui::Mesh::default();
    for (index, pos) in corners.into_iter().enumerate() {
        let t = (projections[index] - min) / span;
        mesh.vertices.push(egui::epaint::Vertex::untextured(pos, color_at(t)));
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(not(target_os = "android"))]
fn video_worker(
    path: PathBuf,
    sender: std::sync::mpsc::SyncSender<VideoFrame>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    if run_ffmpeg_video(&path, &sender, &stop) {
        return;
    }
    #[cfg(unix)]
    {
        let Ok(bytes) = std::fs::read(&path) else { return };
        let Some(track) = rustudio_engine::runtime::domains::media::video::demux(std::sync::Arc::new(bytes)) else { return };
        let duration = track.len;
        let Some(mut decoder) = rustudio_engine::runtime::domains::media::video::Decoder::new(std::sync::Arc::new(track)) else { return };
        if duration <= 0.0 { return; }
        let started = std::time::Instant::now();
        let mut last_t = -1.0;
        while !stop.load(std::sync::atomic::Ordering::Acquire) {
            let t = started.elapsed().as_secs_f64() % duration;
            if let Some(frame) = decoder.frame_at(t) {
                if (frame.t - last_t).abs() > 0.0001 {
                    last_t = frame.t;
                    let (w, h, rgba) = rustudio_engine::runtime::domains::media::video::fit(frame, 1280);
                    let _ = sender.try_send(VideoFrame { width: w as usize, height: h as usize, rgba });
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(24));
        }
    }
}

#[cfg(not(target_os = "android"))]
fn run_ffmpeg_video(
    path: &Path,
    sender: &std::sync::mpsc::SyncSender<VideoFrame>,
    stop: &std::sync::atomic::AtomicBool,
) -> bool {
    use std::io::Read;
    use std::process::Stdio;
    let Some((source_w, source_h)) = ffprobe_dimensions(path) else { return false };
    let max_side = 1280.0f64;
    let scale = (max_side / source_w.max(source_h) as f64).min(1.0);
    let width = ((source_w as f64 * scale).round() as usize).max(2) & !1;
    let height = ((source_h as f64 * scale).round() as usize).max(2) & !1;
    let mut child = match std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-re", "-stream_loop", "-1", "-i"])
        .arg(path)
        .args(["-an", "-vf"])
        .arg(format!("scale={width}:{height}:flags=bicubic"))
        .args(["-r", "24", "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let frame_len = width.saturating_mul(height).saturating_mul(4);
    let mut frame = vec![0u8; frame_len];
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        if stdout.read_exact(&mut frame).is_err() {
            break;
        }
        let _ = sender.try_send(VideoFrame { width, height, rgba: frame.clone() });
    }
    let _ = child.kill();
    let _ = child.wait();
    true
}
