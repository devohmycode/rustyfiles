//! Resim görüntüleyici: önce kabuk küçük resmi, sonra tam görüntü (arka planda çözülür);
//! tekerlekle %10 yakınlaştırma (sığdır ve %100'de yapışır), sürükle-kaydır, çift tık sığdır,
//! düzey göstergesi, saydamlıkta damalı zemin, animasyon, EXIF katmanı, kopyala, PNG kaydet,
//! renkleri ters çevir, koyu/açık zemin.
//!
//! The picture's text ("Metni seç", "Metni kopyala"): read by Windows' own OCR engine on this PC, never sent anywhere. While "Metni seç"
//! is on, the words are outlined, a drag that starts on a word selects up to the word under the pointer (a drag elsewhere still moves
//! the picture), a double click selects a line, Ctrl+A all of it and Ctrl+C copies.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::look::decode::DecodedSource;
use rf_win::ocr::{At, OcrError, Text};
use rf_win::thumbs::Bgra;

use super::zoom;
use crate::look::viewer::{MoreItem, Prepared, Probe, ThemeChoice, Viewer};
use crate::look::config::LookSettings;
use crate::settings::LookImageTheme;
use crate::t;

/// QuickLook'un resim görüntüleyicisinin tanıdığı uzantılar.
pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jfif", "jpe", "png", "apng", "gif", "bmp", "dib", "ico", "cur", "webp", "avif", "heic", "heif", "tif", "tiff", "svg",
    "svgz", "tga", "psd", "dds", "exr", "hdr", "jxl", "qoi", "pbm", "pgm", "ppm", "pnm", "wdp", "jxr", "arw", "cr2", "cr3", "crw", "dng",
    "erf", "kdc", "mef", "mos", "mrw", "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];

/// Tam görüntünün en uzun kenarı (GPU doku sınırının altında).
const MAX_SIDE: u32 = 8192;
const RAW_PREVIEW_SIDE: u32 = 2560;

#[derive(Default)]
pub struct ImageViewer {
    view: Option<Entity<ImageView>>,
    active: Option<Rc<Cell<bool>>>,
}

impl Viewer for ImageViewer {
    fn name(&self) -> &'static str {
        "image"
    }
    fn priority(&self) -> i32 {
        0
    }
    fn can_handle(&self, f: &Probe) -> bool {
        // design files (CorelDRAW, EPS, Krita…): the picture saved inside them
        f.is_file() && (EXTENSIONS.contains(&f.ext.as_str()) || rf_win::design::sniff(&f.ext, &f.head))
    }
    fn prepare(&mut self, f: &Probe, cx: &mut App) -> Prepared {
        let name = super::file_name(&f.path);
        let raw = rf_win::look::decode::is_raw(&f.ext);
        let dims = if raw { None } else { rf_win::look::decode::dimensions(&f.path) };
        let path = f.path.clone();
        self.cleanup();
        let active = Rc::new(Cell::new(true));
        self.active = Some(active.clone());
        self.view = Some(cx.new(|cx| ImageView::new(path, dims, raw, active, cx)));
        let (w, h) = dims.map_or((800.0, 600.0), |(w, h)| (w as f32, h as f32));
        let title = match dims {
            // (a design file's picture is its preview, not the design's size)
            _ if rf_win::design::is_design_ext(&f.ext) => name,
            Some((w, h)) => format!("{w}×{h}: {name}"),
            None => name,
        };
        let mut p = Prepared::new((w.max(240.0), h.max(160.0)), title);
        p.overlay_titlebar = true;
        p.drag_by_body = false;
        p.theme = Some(match cx.global::<LookSettings>().look_image_theme {
            LookImageTheme::Dark => ThemeChoice::Dark,
            LookImageTheme::Light => ThemeChoice::Light,
        });
        p
    }
    fn render(&mut self, _window: &mut Window, _cx: &mut App) -> AnyElement {
        self.view.as_ref().map_or_else(|| div().into_any_element(), |v| v.clone().into_any_element())
    }
    fn more_menu(&self) -> Vec<MoreItem> {
        let Some(v) = self.view.clone() else { return vec![] };
        let item = |label: &'static str, f: fn(&mut ImageView, &mut Window, &mut Context<ImageView>)| {
            let v = v.clone();
            MoreItem { label: label.into(), action: Rc::new(move |window: &mut Window, cx: &mut App| v.update(cx, |iv, cx| f(iv, window, cx))) }
        };
        vec![
            item(t!("Panoya kopyala"), |v, _, cx| v.copy(cx)),
            item(t!("Metni seç"), |v, _, cx| v.toggle_text(cx)),
            item(t!("Metni kopyala"), |v, _, cx| v.copy_text(cx)),
            item(t!("PNG olarak kaydet…"), |v, _, cx| v.save_png(cx)),
            item(t!("Renkleri ters çevir"), |v, _, cx| v.toggle_invert(cx)),
            item(t!("EXIF bilgisi"), |v, _, cx| {
                v.show_exif = !v.show_exif;
                cx.notify();
            }),
            item(t!("Zemin: koyu/açık"), |_, _, cx| {
                crate::look::config::update(cx, |s| {
                    s.look_image_theme = match s.look_image_theme {
                        LookImageTheme::Dark => LookImageTheme::Light,
                        LookImageTheme::Light => LookImageTheme::Dark,
                    }
                });
                cx.notify();
            }),
        ]
    }
    /// Ctrl+C copies the selected words and Ctrl+A selects them all while "Metni seç" is on; otherwise the keys are not ours.
    fn on_key(&mut self, key: &str, mods: &Modifiers, _window: &mut Window, cx: &mut App) -> bool {
        let Some(v) = self.view.clone() else { return false };
        if !mods.control || mods.alt || mods.shift || mods.platform {
            return false;
        }
        match key {
            "c" => v.update(cx, |v, cx| v.copy_selection(cx)),
            "a" => v.update(cx, |v, cx| v.select_all_text(cx)),
            _ => false,
        }
    }
    fn cleanup(&mut self) {
        if let Some(active) = self.active.take() {
            active.set(false);
        }
        self.view = None;
    }
}

impl Drop for ImageViewer {
    fn drop(&mut self) {
        self.cleanup();
    }
}

enum State {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageAction {
    Copy,
    SavePng,
    SelectText,
    CopyText,
}

/// What OCR made of the picture.
#[derive(Default)]
enum TextState {
    #[default]
    NotRead,
    Reading,
    Read(Arc<Text>),
    NoLanguage,
    Failed,
}

/// The picture's text, read when it is first asked for ("Metni seç", "Metni kopyala").
#[derive(Default)]
struct TextLayer {
    /// "Metni seç": the words are outlined and a drag that starts on one selects.
    on: bool,
    state: TextState,
    /// The word the drag started on and the one it is at now.
    selection: Option<(At, At)>,
    selecting: bool,
    /// "Metni kopyala" was pressed before the text was read: it is copied once read.
    copy_when_read: bool,
    /// A short message ("Metin panoya kopyalandı", or why nothing was copied) stays until then.
    message_until: Option<Instant>,
    /// That message is a copy (not why nothing was copied).
    message_copied: bool,
    /// Bumped when the picture changes: a reading of the old one is dropped.
    generation: u64,
    task: Option<Task<()>>,
    message_task: Option<Task<()>>,
}

/// The line at the bottom of the picture while the text is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chip {
    Reading,
    /// How to select (the text is read and "Metni seç" is on).
    Hint,
    NoText,
    NoLanguage,
    Failed,
    Copied,
}

/// Which line to show: `on` is "Metni seç", `message` a copy's answer still on screen, `copied` whether that answer was a copy.
fn chip(on: bool, waiting_to_copy: bool, message: bool, copied: bool, state: &TextState) -> Option<Chip> {
    if message && copied {
        return Some(Chip::Copied);
    }
    if !(on || waiting_to_copy || message) {
        return None;
    }
    match state {
        TextState::NotRead | TextState::Reading => Some(Chip::Reading),
        TextState::Read(t) if t.is_empty() => Some(Chip::NoText),
        TextState::Read(_) => on.then_some(Chip::Hint),
        TextState::NoLanguage => Some(Chip::NoLanguage),
        TextState::Failed => Some(Chip::Failed),
    }
}

fn chip_text(c: Chip) -> &'static str {
    match c {
        Chip::Reading => t!("Metin okunuyor…"),
        Chip::Hint => t!("Seçmek için kelimelerin üzerinde sürükleyin · Ctrl+C kopyalar"),
        Chip::NoText => t!("Bu resimde metin bulunamadı"),
        Chip::NoLanguage => t!("Windows'ta OCR dili yüklü değil"),
        Chip::Failed => t!("Metin okunamadı"),
        Chip::Copied => t!("Metin panoya kopyalandı"),
    }
}

/// The boxes over the words of the picture shown at `origin` and `zoom`; the selected ones filled.
fn word_boxes(text: &Text, selection: Option<(At, At)>, origin: (f32, f32), zoom: f32) -> Vec<AnyElement> {
    let (fill, mark, edge) = (hsla(0.58, 0.9, 0.55, 0.38), hsla(0.58, 0.9, 0.55, 0.08), hsla(0.58, 0.9, 0.55, 0.45));
    text.words()
        .map(|(at, w)| {
            let on = selection.is_some_and(|(a, b)| Text::is_between(at, a, b));
            div()
                .absolute()
                .left(px(origin.0 + w.x * zoom - 1.0))
                .top(px(origin.1 + w.y * zoom - 1.0))
                .w(px(w.w * zoom + 2.0))
                .h(px(w.h * zoom + 2.0))
                .rounded(px(2.))
                .cursor_text()
                .when(on, |d| d.bg(fill))
                .when(!on, |d| d.bg(mark).border_1().border_color(edge))
                .into_any_element()
        })
        .collect()
}

#[derive(Default)]
struct PendingActions(Vec<ImageAction>);

impl PendingActions {
    fn push(&mut self, action: ImageAction) {
        if !self.0.contains(&action) {
            self.0.push(action);
        }
    }

    fn take(&mut self) -> Vec<ImageAction> {
        std::mem::take(&mut self.0)
    }
}

fn detail_improves(current: (u32, u32), candidate: (u32, u32)) -> bool {
    let (w, h) = current;
    let (nw, nh) = candidate;
    candidate != current && nw >= w && nh >= h && rf_win::look::decode::same_raw_aspect(current, candidate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self { len: metadata.len(), modified: metadata.modified().ok(), created: metadata.created().ok() })
    }
}

struct RawPreview {
    orientation: u8,
    size: (u32, u32),
    stamp: Option<FileStamp>,
}

pub struct ImageView {
    path: PathBuf,
    active: Rc<Cell<bool>>,
    /// Asıl boyut (döndürülmüş); yakınlaştırma buna göre.
    dims: Option<(f32, f32)>,
    thumb: Option<Arc<RenderImage>>,
    /// Each frame's delay (ms); the pixels live once, in `frames`.
    delays: Vec<u32>,
    frames: Vec<Arc<RenderImage>>,
    frame: usize,
    has_alpha: bool,
    exif: Vec<(String, String)>,
    state: State,
    /// None = sığdır.
    zoom: Option<f32>,
    offset: (f32, f32),
    drag: Option<((f32, f32), (f32, f32))>,
    label_until: Option<Instant>,
    label_task: Option<Task<()>>,
    inverted: bool,
    frames_inverted: bool,
    invert_task: Option<Task<()>>,
    invert_generation: u64,
    show_exif: bool,
    raw_detail: Option<Task<()>>,
    pending_actions: PendingActions,
    text: TextLayer,
    _tasks: Vec<Task<()>>,
}

fn render_image(b: &Bgra) -> Option<Arc<RenderImage>> {
    render_image_owned(Bgra { width: b.width, height: b.height, data: b.data.clone() })
}

/// [`render_image`] taking the pixels over (no copy: a 24 MP photo is a 96 MB buffer).
fn render_image_owned(b: Bgra) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(b.width, b.height, b.data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

/// A frame's pixels back out of the picture the GPU draws.
fn pixels_of(img: &RenderImage) -> Option<Bgra> {
    let s = img.size(0);
    Some(Bgra { width: s.width.0 as u32, height: s.height.0 as u32, data: img.as_bytes(0)?.to_vec() })
}

/// The decoded image as the view keeps it, made off the UI thread.
struct Ready {
    source: DecodedSource,
    width: u32,
    height: u32,
    exif: Vec<(String, String)>,
    has_alpha: bool,
    delays: Vec<u32>,
    frames: Vec<Arc<RenderImage>>,
}

fn ready(d: rf_win::look::decode::Decoded) -> Ready {
    let has_alpha = d.frames.first().is_some_and(|(b, _)| b.data.chunks_exact(4).any(|p| p[3] < 255));
    let delays = d.frames.iter().map(|(_, ms)| *ms).collect();
    let frames = d.frames.into_iter().filter_map(|(b, _)| render_image_owned(b)).collect();
    Ready { source: d.source, width: d.width, height: d.height, exif: d.exif, has_alpha, delays, frames }
}

fn invert_pixels(data: &mut [u8]) {
    for px in data.chunks_exact_mut(4) {
        px[0] = 255 - px[0];
        px[1] = 255 - px[1];
        px[2] = 255 - px[2];
    }
}

fn encode_png(b: Bgra, invert: bool) -> Option<Vec<u8>> {
    let mut rgba = b.data;
    if invert {
        invert_pixels(&mut rgba);
    }
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let img = image::RgbaImage::from_raw(b.width, b.height, rgba)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// The checker texture's tiles covering a picture shown at `shown` (width, height) px.
fn checker_tiles(shown: (f32, f32), dark: bool) -> Vec<AnyElement> {
    const TILE: f32 = 1024.;
    let cols = (shown.0 / TILE).ceil().clamp(1., 64.) as u32;
    let rows = (shown.1 / TILE).ceil().clamp(1., 64.) as u32;
    let tex = checker(dark);
    (0..rows)
        .flat_map(|r| (0..cols).map(move |c| (r, c)))
        .map(|(r, c)| gpui_kit::img(tex.clone()).absolute().left(px(c as f32 * TILE)).top(px(r as f32 * TILE)).w(px(TILE)).h(px(TILE)).into_any_element())
        .collect()
}

/// Damalı zemin dokusu (bir kez üretilir; pencere iş parçacığında).
fn checker(dark: bool) -> Arc<RenderImage> {
    thread_local! {
        static C: std::cell::RefCell<[Option<Arc<RenderImage>>; 2]> = const { std::cell::RefCell::new([None, None]) };
    }
    C.with(|c| {
        let mut c = c.borrow_mut();
        let slot = &mut c[dark as usize];
        slot.get_or_insert_with(|| {
            let (n, cell) = (1024u32, 8u32);
            let (a, b) = if dark { (0x2a, 0x36) } else { (0xff, 0xe6) };
            let mut data = Vec::with_capacity((n * n * 4) as usize);
            for y in 0..n {
                for x in 0..n {
                    let v = if ((x / cell) + (y / cell)) % 2 == 0 { a } else { b };
                    data.extend_from_slice(&[v, v, v, 255]);
                }
            }
            render_image(&Bgra { width: n, height: n, data }).expect("checker")
        })
        .clone()
    })
}

impl ImageView {
    fn new(path: PathBuf, dims: Option<(u32, u32)>, raw: bool, active: Rc<Cell<bool>>, cx: &mut Context<Self>) -> Self {
        let mut v = Self {
            path: path.clone(),
            active,
            dims: dims.map(|(w, h)| (w as f32, h as f32)),
            thumb: None,
            delays: Vec::new(),
            frames: Vec::new(),
            frame: 0,
            has_alpha: false,
            exif: Vec::new(),
            state: State::Loading,
            zoom: None,
            offset: (0.0, 0.0),
            drag: None,
            label_until: None,
            label_task: None,
            inverted: false,
            frames_inverted: false,
            invert_task: None,
            invert_generation: 0,
            show_exif: false,
            raw_detail: None,
            pending_actions: PendingActions::default(),
            text: TextLayer::default(),
            _tasks: Vec::new(),
        };
        // pencere kapanınca ya da başka dosyaya geçilince GPU dokuları bırakılır
        cx.on_release(|v: &mut Self, cx| {
            for img in v.frames.drain(..).chain(v.thumb.take()) {
                cx.drop_image(img, None);
            }
        })
        .detach();
        if raw {
            let load = cx.background_spawn(async move {
                let stamp = FileStamp::read(&path);
                let preview = rf_win::look::decode::decode_raw_preview(&path, RAW_PREVIEW_SIDE)?;
                if stamp != FileStamp::read(&path) {
                    return None;
                }
                let raw_preview = RawPreview { orientation: preview.orientation, size: (preview.width, preview.height), stamp };
                Some((ready(preview), raw_preview))
            });
            v._tasks.push(cx.spawn(async move |this, cx| {
                let preview = load.await;
                let _ = this.update(cx, |v, cx| {
                    if !v.active.get() {
                        return;
                    }
                    match preview {
                        Some((image, preview)) => {
                            v.loaded(Ok(image), Some(preview), cx);
                        }
                        None => v.load_with_thumbnail(true, cx),
                    }
                });
            }));
        } else {
            v.load_with_thumbnail(false, cx);
        }
        v
    }

    fn load_with_thumbnail(&mut self, raw: bool, cx: &mut Context<Self>) {
        use rf_win::look::decode::{decode_full, decode_picture};
        use rf_win::thumbs::Kind;

        // önce kabuk küçük resmi (çoğunlukla önbellekte, anında)
        let p = self.path.clone();
        let kind = if raw { Kind::ThumbnailOnly } else { Kind::Thumbnail };
        let thumb = cx.background_spawn(async move { rf_win::thumbs::get_image(&p, 256, kind).ok() });
        self._tasks.push(cx.spawn(async move |this, cx| {
            if let Some(t) = thumb.await {
                let _ = this.update(cx, |v, cx| {
                    if v.active.get() && v.frames.is_empty() {
                        v.dims.get_or_insert((t.width as f32, t.height as f32));
                        v.thumb = render_image(&t);
                        cx.notify();
                    }
                });
            }
        }));
        let path = self.path.clone();
        let decode = if raw { decode_picture } else { decode_full };
        let full = cx.background_spawn(async move { decode(&path, MAX_SIDE).map(ready) });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let r = full.await;
            let _ = this.update(cx, |v, cx| v.loaded(r, None, cx));
        }));
    }

    fn loaded(&mut self, r: anyhow::Result<Ready>, preview: Option<RawPreview>, cx: &mut Context<Self>) {
        if !self.active.get() {
            return;
        }
        match r {
            Ok(d) => {
                log::debug!("look image {} ready via {:?}", self.path.display(), d.source);
                log::debug!("look image display size: {}x{}", d.width, d.height);
                match d.source {
                    DecodedSource::WindowsCodec => crate::look::trace::mark("windows codec image"),
                    DecodedSource::EmbeddedJpeg => crate::look::trace::mark("embedded JPEG image"),
                    DecodedSource::ShellThumbnail => crate::look::trace::mark("shell photo thumbnail"),
                    _ => {}
                }
                crate::look::trace::mark(if preview.is_some() { "raw embedded preview" } else { "tam resim" });
                self.dims = Some((d.width as f32, d.height as f32));
                self.exif = d.exif;
                self.has_alpha = d.has_alpha;
                self.delays = d.delays;
                for img in std::mem::replace(&mut self.frames, d.frames) {
                    cx.drop_image(img, None);
                }
                self.frames_inverted = false;
                self.forget_text(cx);
                self.refresh_inversion(cx);
                if let Some(t) = self.thumb.take() {
                    cx.drop_image(t, None);
                }
                self.state = State::Ready;
                if self.frames.len() > 1 {
                    self.animate(cx);
                }
            }
            Err(e) => {
                log::warn!("look image {}: {e:#}", self.path.display());
                self.state = State::Failed(e.to_string());
            }
        }
        if let Some(preview) = preview {
            self.load_raw_detail(preview, cx);
        } else if self.raw_detail.is_none() {
            self.run_pending_actions(cx);
        }
        cx.notify();
    }

    fn load_raw_detail(&mut self, preview: RawPreview, cx: &mut Context<Self>) {
        let path = self.path.clone();
        self.raw_detail = Some(cx.spawn(async move |this, cx| {
            // Let the first image paint and avoid starting a full decode when stepping past this file.
            cx.background_executor().timer(Duration::from_millis(60)).await;
            if !this.read_with(cx, |v, _| v.active.get()).unwrap_or(false) {
                return;
            }
            let result = cx.background_spawn(async move {
                let before = FileStamp::read(&path);
                if preview.stamp.is_some() && preview.stamp != before {
                    anyhow::bail!("RAW file changed after the preview was loaded");
                }
                let decoded = rf_win::look::decode::decode_raw_detail(&path, MAX_SIDE, preview.orientation, preview.size)?;
                if before != FileStamp::read(&path) {
                    anyhow::bail!("RAW file changed while loading detail");
                }
                Ok(ready(decoded))
            }).await;
            let _ = this.update(cx, |v, cx| {
                if !v.active.get() {
                    return;
                }
                match result {
                    Ok(mut detail) => {
                        let frame_size = |f: &Arc<RenderImage>| {
                            let size = f.size(0);
                            (size.width.0 as u32, size.height.0 as u32)
                        };
                        if v.frames.first().zip(detail.frames.first()).is_some_and(|(preview, image)| {
                            detail_improves(frame_size(preview), frame_size(image))
                        }) {
                            if let (Some(zoom), Some((width, _))) = (v.zoom, v.dims) {
                                v.zoom = Some(zoom * width / detail.width as f32);
                            }
                            if detail.exif.is_empty() {
                                detail.exif = std::mem::take(&mut v.exif);
                            }
                            v.loaded(Ok(detail), None, cx);
                        }
                    }
                    Err(e) => log::warn!("look RAW detail {}: {e:#}", v.path.display()),
                }
                v.raw_detail = None;
                v.run_pending_actions(cx);
            });
        }));
    }

    fn run_pending_actions(&mut self, cx: &mut Context<Self>) {
        for action in self.pending_actions.take() {
            match action {
                ImageAction::Copy => self.copy(cx),
                ImageAction::SavePng => self.save_png(cx),
                ImageAction::SelectText => self.toggle_text(cx),
                ImageAction::CopyText => self.copy_text(cx),
            }
        }
    }

    fn wait_for_image(&mut self, action: ImageAction) -> bool {
        if !self.active.get() {
            return true;
        }
        if matches!(self.state, State::Loading) || self.raw_detail.is_some() {
            self.pending_actions.push(action);
            return true;
        }
        false
    }

    fn animate(&mut self, cx: &mut Context<Self>) {
        let delays: Vec<u32> = self.delays.clone();
        self._tasks.push(cx.spawn(async move |this, cx| {
            let mut i = 0usize;
            loop {
                cx.background_executor().timer(Duration::from_millis(delays[i % delays.len()].max(20) as u64)).await;
                i += 1;
                if this
                    .update(cx, |v, cx| {
                        v.frame = i % v.frames.len().max(1);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn toggle_invert(&mut self, cx: &mut Context<Self>) {
        self.inverted = !self.inverted;
        self.refresh_inversion(cx);
        cx.notify();
    }

    fn refresh_inversion(&mut self, cx: &mut Context<Self>) {
        self.invert_generation = self.invert_generation.wrapping_add(1);
        self.invert_task = None;
        if self.inverted == self.frames_inverted || self.frames.is_empty() {
            return;
        }
        let frames = self.frames.clone();
        let generation = self.invert_generation;
        let inverted = self.inverted;
        let work = cx.background_spawn(async move {
            frames.iter().map(|f| {
                let mut b = pixels_of(f)?;
                invert_pixels(&mut b.data);
                render_image_owned(b)
            }).collect::<Option<Vec<_>>>()
        });
        self.invert_task = Some(cx.spawn(async move |this, cx| {
            let turned = work.await;
            let _ = this.update(cx, |v, cx| {
                if v.active.get() && v.invert_generation == generation {
                    v.invert_task = None;
                    if let Some(turned) = turned {
                        for img in std::mem::replace(&mut v.frames, turned) {
                            cx.drop_image(img, None);
                        }
                        v.frames_inverted = inverted;
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn png_bytes(&self) -> Option<Vec<u8>> {
        let f = self.frames.get(self.frame.min(self.frames.len().saturating_sub(1)))?;
        encode_png(pixels_of(f)?, self.inverted != self.frames_inverted)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.wait_for_image(ImageAction::Copy) {
            return;
        }
        if let Some(png) = self.png_bytes() {
            cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png)));
        }
    }

    fn save_png(&mut self, cx: &mut Context<Self>) {
        if self.wait_for_image(ImageAction::SavePng) {
            return;
        }
        let Some(png) = self.png_bytes() else { return };
        let dir = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "resim".into());
        crate::look::app::png_save_started(cx);
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{stem}.png")));
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(target))) = rx.await {
                if let Err(e) = cx.background_spawn(async move { std::fs::write(target, png) }).await {
                    log::warn!("look save png: {e}");
                }
            }
            cx.update(crate::look::app::png_save_finished);
        })
        .detach();
    }

    /// "Metni seç": on (the text is read if it has not been) or off.
    fn toggle_text(&mut self, cx: &mut Context<Self>) {
        if self.wait_for_image(ImageAction::SelectText) {
            return;
        }
        self.text.on = !self.text.on;
        self.text.selection = None;
        self.text.selecting = false;
        if self.text.on {
            self.read_text(cx);
        }
        cx.notify();
    }

    /// "Metni kopyala": the selected words while "Metni seç" is on and some are selected, else all of the text.
    fn copy_text(&mut self, cx: &mut Context<Self>) {
        if self.wait_for_image(ImageAction::CopyText) {
            return;
        }
        match &self.text.state {
            TextState::Read(t) => {
                let s = match self.text.selection {
                    Some((a, b)) if self.text.on => t.between(a, b),
                    _ => t.all(),
                };
                self.put_text(s, cx);
            }
            TextState::Reading => self.text.copy_when_read = true,
            _ => {
                self.text.copy_when_read = true;
                self.read_text(cx);
            }
        }
        cx.notify();
    }

    /// Ctrl+C: the selected words. Not handled when nothing is selected.
    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let TextState::Read(t) = &self.text.state else { return false };
        let Some((a, b)) = self.text.selection.filter(|_| self.text.on) else { return false };
        let s = t.between(a, b);
        self.put_text(s, cx);
        true
    }

    /// Ctrl+A while "Metni seç" is on.
    fn select_all_text(&mut self, cx: &mut Context<Self>) -> bool {
        let TextState::Read(t) = &self.text.state else { return false };
        if !self.text.on {
            return false;
        }
        self.text.selection = t.bounds();
        cx.notify();
        true
    }

    /// The text goes to the clipboard and the line at the bottom says so for a moment. Nothing read: the line says that instead.
    fn put_text(&mut self, s: String, cx: &mut Context<Self>) {
        let copied = !s.is_empty();
        if copied {
            cx.write_to_clipboard(ClipboardItem::new_string(s));
        }
        self.show_message(copied, cx);
    }

    fn show_message(&mut self, copied: bool, cx: &mut Context<Self>) {
        const SHOWN: Duration = Duration::from_millis(1800);
        self.text.message_until = Some(Instant::now() + SHOWN);
        self.text.message_copied = copied;
        // (repainted when its time is over, so that it goes)
        self.text.message_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN + Duration::from_millis(50)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        cx.notify();
    }

    /// Reads the text of the frame on screen, off the UI thread (tens to hundreds of milliseconds).
    fn read_text(&mut self, cx: &mut Context<Self>) {
        if matches!(self.text.state, TextState::Reading | TextState::Read(_)) {
            return;
        }
        let Some(frame) = self.frames.get(self.frame.min(self.frames.len().saturating_sub(1))).cloned() else { return };
        self.text.generation = self.text.generation.wrapping_add(1);
        let generation = self.text.generation;
        self.text.state = TextState::Reading;
        let work = cx.background_spawn(async move {
            let pixels = pixels_of(&frame).ok_or_else(|| OcrError::Failed("the picture has no pixels".into()))?;
            rf_win::ocr::recognize(&pixels)
        });
        self.text.task = Some(cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                if !v.active.get() || v.text.generation != generation {
                    return;
                }
                v.text.state = match read {
                    Ok(t) => TextState::Read(Arc::new(t)),
                    Err(OcrError::NoLanguage) => TextState::NoLanguage,
                    Err(e) => {
                        log::warn!("look image {}: {e}", v.path.display());
                        TextState::Failed
                    }
                };
                if v.text.copy_when_read {
                    v.text.copy_when_read = false;
                    match &v.text.state {
                        TextState::Read(t) => {
                            let s = t.all();
                            v.put_text(s, cx);
                        }
                        _ => v.show_message(false, cx),
                    }
                }
                cx.notify();
            });
        }));
    }

    /// The picture was replaced: what was read of the old one goes (and is read again when "Metni seç" is on).
    fn forget_text(&mut self, cx: &mut Context<Self>) {
        self.text.generation = self.text.generation.wrapping_add(1);
        self.text.task = None;
        self.text.state = TextState::NotRead;
        self.text.selection = None;
        self.text.selecting = false;
        if self.text.on || self.text.copy_when_read {
            self.read_text(cx);
        }
    }

    /// The word at a point of the window while "Metni seç" is on: the one under it, or with `nearest` the nearest one.
    fn word_at(&self, pos: (f32, f32), area: (f32, f32), nearest: bool) -> Option<At> {
        let TextState::Read(t) = &self.text.state else { return None };
        if !self.text.on {
            return None;
        }
        let (z, ..) = self.layout(area)?;
        let (x, y) = ((pos.0 - self.offset.0) / z, (pos.1 - self.offset.1) / z);
        if nearest { t.nearest(x, y) } else { t.word_under(x, y, 4.0 / z) }
    }

    fn show_label(&mut self, cx: &mut Context<Self>) {
        self.label_until = Some(Instant::now() + Duration::from_millis(900));
        self.label_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(950)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    /// Şu anki ölçek, sığdırma ölçeği ve gösterilen boyut.
    fn layout(&self, area: (f32, f32)) -> Option<(f32, f32, (f32, f32))> {
        let dims = self.dims?;
        let fit = zoom::fit_zoom(dims, area);
        let z = self.zoom.unwrap_or(fit);
        Some((z, fit, (dims.0 * z, dims.1 * z)))
    }
}

fn area_of(window: &Window) -> (f32, f32) {
    let s = window.viewport_size();
    (f32::from(s.width), f32::from(s.height))
}

impl Render for ImageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let light = cx.global::<LookSettings>().look_image_theme == LookImageTheme::Light;
        let (bg, fg) = if light { (rgb(0xf3f3f3), rgb(0x1a1a1a)) } else { (rgb(0x1c1c1c), rgb(0xf0f0f0)) };
        let area = area_of(window);
        let layout = self.layout(area);
        if let Some((_, _, shown)) = layout {
            self.offset = zoom::clamp_offset(self.offset, shown, area);
        }
        let (ox, oy) = self.offset;
        let image = self.frames.get(self.frame).cloned().or_else(|| self.thumb.clone());
        let label = self.label_until.filter(|t| Instant::now() < *t).and(layout).map(|(z, ..)| format!("{:.0}%", z * 100.0));

        let mut root = div()
            .id("look-image")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(bg)
            .on_scroll(cx.listener(|v, ev: &ScrollEvent, window, cx| {
                // çentik: Windows'ta 3 satır (yumuşak kaydırma bunu parçalara bölerek gönderir);
                // dokunmatik yüzeyin piksel kaydırmasında ~100 piksel
                let dy = match ev.delta {
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 100.0,
                    ScrollDelta::Lines(l) => l.y / 3.0,
                };
                if dy == 0.0 {
                    return;
                }
                let area = area_of(window);
                let Some((z, fit, _)) = v.layout(area) else { return };
                let nz = zoom::step(z, fit, dy);
                let cursor = (f32::from(ev.position.x), f32::from(ev.position.y));
                v.offset = zoom::zoom_offset(v.offset, cursor, z, nz);
                v.zoom = if (nz - fit).abs() < 1e-6 { None } else { Some(nz) };
                v.show_label(cx);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|v, ev: &MouseDownEvent, window, cx| {
                let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                if let Some(at) = v.word_at(pos, area_of(window), false) {
                    // on a word: a selection starts (a double click takes its line) instead of a move
                    let line_end = match &v.text.state {
                        TextState::Read(t) => t.lines.get(at.0).map_or(0, |l| l.len().saturating_sub(1)),
                        _ => 0,
                    };
                    v.text.selection = Some(if ev.click_count >= 2 { ((at.0, 0), (at.0, line_end)) } else { (at, at) });
                    v.text.selecting = ev.click_count < 2;
                    cx.notify();
                    return;
                }
                if v.text.selection.take().is_some() {
                    cx.notify();
                }
                if ev.click_count == 2 {
                    v.zoom = None;
                    v.show_label(cx);
                    cx.notify();
                    return;
                }
                v.drag = Some(((f32::from(ev.position.x), f32::from(ev.position.y)), v.offset));
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _: &MouseUpEvent, _, _| {
                v.drag = None;
                v.text.selecting = false;
            }))
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, window, cx| {
                if v.text.selecting {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        v.text.selecting = false;
                        return;
                    }
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    if let (Some(at), Some((from, _))) = (v.word_at(pos, area_of(window), true), v.text.selection) {
                        if v.text.selection != Some((from, at)) {
                            v.text.selection = Some((from, at));
                            cx.notify();
                        }
                    }
                    return;
                }
                if let Some((start, from)) = v.drag {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        v.drag = None;
                        return;
                    }
                    v.offset = (from.0 + f32::from(ev.position.x) - start.0, from.1 + f32::from(ev.position.y) - start.1);
                    cx.notify();
                }
            }));

        if let (Some(img_src), Some((_, _, shown))) = (image, layout) {
            if self.has_alpha && !self.inverted {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(ox))
                        .top(px(oy))
                        .w(px(shown.0))
                        .h(px(shown.1))
                        .overflow_hidden()
                        // the 1024 px texture laid as tiles over the whole picture: placed once, a picture shown wider or taller than
                        // 1024 px had no checks on its far part (a wide transparent SVG logo, 2026-12-06)
                        .children(checker_tiles(shown, !light)),
                );
            }
            root = root.child(gpui_kit::img(img_src).absolute().left(px(ox)).top(px(oy)).w(px(shown.0)).h(px(shown.1)).object_fit(ObjectFit::Fill));
            if let (true, TextState::Read(t), Some((z, ..))) = (self.text.on, &self.text.state, layout) {
                root = root.children(word_boxes(t, self.text.selection, (ox, oy), z));
            }
        } else if let State::Failed(e) = &self.state {
            root = root.child(
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(fg)
                    .child(t!("Bu resim açılamadı"))
                    .child(div().text_xs().opacity(0.7).child(e.clone())),
            );
        }
        if let Some(l) = label {
            root = root.child(
                div().absolute().inset_0().flex().items_center().justify_center().child(
                    div().px_4().py_2().rounded(px(8.)).bg(hsla(0., 0., 0., 0.6)).text_color(white()).text_lg().child(l),
                ),
            );
        }
        let message = self.text.message_until.is_some_and(|t| Instant::now() < t);
        if let Some(c) = chip(self.text.on, self.text.copy_when_read, message, self.text.message_copied, &self.text.state) {
            root = root.child(
                div().absolute().left_0().right_0().bottom(px(16.)).flex().justify_center().child(
                    h_flex()
                        .id("look-text-chip")
                        .gap_2()
                        .pl_3()
                        .pr(px(if self.text.on { 4. } else { 12. }))
                        .py_1()
                        .rounded(px(8.))
                        .bg(hsla(0., 0., 0., 0.7))
                        .text_color(white())
                        .text_sm()
                        // (a press on the line is not the start of a move of the picture)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(chip_text(c))
                        .when(self.text.on, |d| {
                            d.child(
                                div()
                                    .id("look-text-off")
                                    .px_2()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
                                    .child("\u{2715}")
                                    .on_click(cx.listener(|v, _, _, cx| v.toggle_text(cx))),
                            )
                        }),
                ),
            );
        }
        if self.show_exif && !self.exif.is_empty() {
            root = root.child(
                v_flex()
                    .id("look-exif")
                    .absolute()
                    .left(px(12.))
                    .bottom(px(12.))
                    .max_h(px((area.1 - 80.0).max(100.0)))
                    .overflow_y_scroll()
                    .p_3()
                    .gap_0p5()
                    .rounded(px(8.))
                    .bg(hsla(0., 0., 0., 0.65))
                    .text_color(white())
                    .text_xs()
                    .children(self.exif.iter().map(|(k, v)| h_flex().gap_2().child(div().opacity(0.7).child(k.clone())).child(v.clone()))),
            );
        }
        root.when(matches!(self.state, State::Loading) && self.thumb.is_none(), |d| {
            d.child(div().absolute().inset_0().flex().items_center().justify_center().text_color(fg).opacity(0.6).child(t!("Yükleniyor…")))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rf_win::thumbs::Bgra;

    use std::sync::Arc;

    use rf_win::ocr::{Text, Word};

    use super::{Chip, FileStamp, ImageAction, PendingActions, TextState, chip, detail_improves, encode_png, invert_pixels};

    #[test]
    fn the_line_at_the_bottom_follows_the_text_being_asked_for() {
        let read = TextState::Read(Arc::new(Text { lines: vec![vec![Word { text: "a".into(), x: 0., y: 0., w: 1., h: 1. }]], spaced: true }));
        let empty = TextState::Read(Arc::new(Text::default()));
        // nothing asked: nothing shown, whatever was read before
        assert_eq!(chip(false, false, false, false, &read), None);
        assert_eq!(chip(false, false, false, false, &TextState::NotRead), None);
        // "Metni seç": reading, then how to select, or why there is nothing
        assert_eq!(chip(true, false, false, false, &TextState::Reading), Some(Chip::Reading));
        assert_eq!(chip(true, false, false, false, &read), Some(Chip::Hint));
        assert_eq!(chip(true, false, false, false, &empty), Some(Chip::NoText));
        assert_eq!(chip(true, false, false, false, &TextState::NoLanguage), Some(Chip::NoLanguage));
        assert_eq!(chip(true, false, false, false, &TextState::Failed), Some(Chip::Failed));
        // "Metni kopyala" with "Metni seç" off: reading, then the copy's answer for a moment, then nothing
        assert_eq!(chip(false, true, false, false, &TextState::Reading), Some(Chip::Reading));
        assert_eq!(chip(false, false, true, true, &read), Some(Chip::Copied));
        assert_eq!(chip(false, false, true, false, &empty), Some(Chip::NoText));
        assert_eq!(chip(false, false, true, false, &TextState::NoLanguage), Some(Chip::NoLanguage));
        // a copy made while selecting says so over the hint
        assert_eq!(chip(true, false, true, true, &read), Some(Chip::Copied));
    }

    #[test]
    fn detail_must_add_pixels_without_changing_the_crop() {
        let preview = (1616, 1080);
        assert!(detail_improves(preview, (4608, 3072)));
        assert!(!detail_improves(preview, preview));
        assert!(!detail_improves(preview, (1024, 768)));
        assert!(!detail_improves(preview, (4000, 3000)));
        assert!(!detail_improves(preview, (1080, 1616)));
        assert!(!detail_improves(preview, (4000, 960)));
    }

    #[test]
    fn repeated_actions_during_decode_are_queued_once_in_order() {
        let mut pending = PendingActions::default();
        pending.push(ImageAction::SavePng);
        pending.push(ImageAction::Copy);
        pending.push(ImageAction::SavePng);
        pending.push(ImageAction::Copy);
        assert_eq!(pending.take(), vec![ImageAction::SavePng, ImageAction::Copy]);
        assert!(pending.take().is_empty());
        pending.push(ImageAction::Copy);
        assert_eq!(pending.take(), vec![ImageAction::Copy]);
        pending.push(ImageAction::CopyText);
        pending.push(ImageAction::SelectText);
        pending.push(ImageAction::CopyText);
        assert_eq!(pending.take(), vec![ImageAction::CopyText, ImageAction::SelectText]);
    }

    #[test]
    fn inversion_preserves_alpha_and_is_reversible() {
        let original = [0, 64, 255, 118, 255, 1, 42, 254];
        let mut pixels = original;
        invert_pixels(&mut pixels);
        assert_eq!(pixels, [255, 191, 0, 118, 0, 254, 213, 254]);
        invert_pixels(&mut pixels);
        assert_eq!(pixels, original);
    }

    #[test]
    fn png_export_applies_an_inversion_that_has_not_been_rendered_yet() {
        let exported = encode_png(Bgra { width: 1, height: 1, data: vec![11, 37, 199, 127] }, true).unwrap();
        let pixels = image::load_from_memory_with_format(&exported, image::ImageFormat::Png).unwrap().into_rgba8();
        assert_eq!(pixels.as_raw(), &[56, 218, 244, 127]);
    }

    #[test]
    fn file_stamp_detects_a_raw_replaced_at_the_same_path() {
        let path = std::env::temp_dir().join(format!("rf-look-file-stamp-{}.arw", std::process::id()));
        fs::write(&path, b"initial").unwrap();
        let initial = FileStamp::read(&path);
        fs::write(&path, b"replacement").unwrap();
        let replacement = FileStamp::read(&path);
        fs::remove_file(&path).unwrap();
        assert!(initial.is_some() && replacement.is_some());
        assert_ne!(initial, replacement);
        assert!(FileStamp::read(&path).is_none());
    }
}
