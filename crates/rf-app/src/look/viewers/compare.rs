//! Two files side by side (Space on two selected files): text and code line by line with their
//! differences, pictures under a curtain, one over the other or as their difference, other files
//! as bytes from the first byte that differs. Everything is read and compared off the UI thread.

use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::filediff::{self, LineDiff, RowKind};
use rf_win::thumbs::Bgra;

use crate::look::config::LookSettings;
use crate::look::viewer::{Prepared, Probe, Viewer, looks_like_text};
use crate::settings::LookImageTheme;
use crate::t;
use crate::theme::{self, Palette};

/// Texts are compared line by line up to this size each; bigger files are compared as bytes.
const TEXT_MAX: u64 = 16 << 20;
/// Pictures are compared at most this many pixels a side: three of them (two and their
/// difference) are held at once, and at the image viewer's 8192 that is over 700 MB.
const PICTURE_SIDE: u32 = 4096;
/// A line is drawn up to this many characters.
const LINE_CUT: usize = 4000;
/// Bytes rows shown around a difference.
const BYTE_ROWS: u64 = 64;
/// Rows above the difference in that window.
const ROWS_BEFORE: u64 = 4;
const ROW: usize = 16;

pub struct CompareViewer {
    left: PathBuf,
    right: PathBuf,
    view: Option<Entity<CompareView>>,
}

/// The viewer for two files and what the window needs to show it.
pub(crate) fn open(left: &Path, right: &Path, cx: &mut App) -> (Box<dyn Viewer>, Prepared) {
    let mut v = CompareViewer { left: left.to_path_buf(), right: right.to_path_buf(), view: None };
    let prepared = v.prepare_pair(cx);
    (Box::new(v), prepared)
}

impl CompareViewer {
    fn prepare_pair(&mut self, cx: &mut App) -> Prepared {
        self.cleanup();
        let (left, right) = (self.left.clone(), self.right.clone());
        let title = format!("{}  ↔  {}", super::file_name(&left), super::file_name(&right));
        self.view = Some(cx.new(|cx| CompareView::new(left, right, cx)));
        let mut p = Prepared::new((1200.0, 760.0), title);
        p.fit_ratio = 0.9;
        // a drag over a picture moves the curtain; the file of the window is not dragged out
        p.drag_by_body = false;
        p
    }
}

impl Viewer for CompareViewer {
    fn name(&self) -> &'static str {
        "compare"
    }
    fn priority(&self) -> i32 {
        i32::MIN
    }
    /// Never picked for one file: the window makes it for two (`LookWindow::set_pair`).
    fn can_handle(&self, _f: &Probe) -> bool {
        false
    }
    fn prepare(&mut self, _f: &Probe, cx: &mut App) -> Prepared {
        self.prepare_pair(cx)
    }
    fn render(&mut self, _window: &mut Window, _cx: &mut App) -> AnyElement {
        self.view.as_ref().map_or_else(|| div().into_any_element(), |v| v.clone().into_any_element())
    }
    fn on_key(&mut self, key: &str, mods: &Modifiers, _window: &mut Window, cx: &mut App) -> bool {
        if mods.control || mods.alt || mods.shift || mods.platform {
            return false;
        }
        self.view.as_ref().is_some_and(|v| v.update(cx, |v, cx| v.key(key, cx)))
    }
    fn cleanup(&mut self) {
        self.view = None;
    }
}

/// One side of a text comparison: the text and where each line is in it.
struct Side {
    text: String,
    lines: Vec<Range<usize>>,
    encoding: &'static str,
}

impl Side {
    fn read(path: &Path) -> std::io::Result<Side> {
        let bytes = std::fs::read(path)?;
        let (text, encoding) = rf_core::textload::detect_and_decode(&bytes);
        let base = text.as_ptr() as usize;
        let lines = filediff::split_lines(&text)
            .iter()
            .map(|l| {
                let start = l.as_ptr() as usize - base;
                start..start + l.len()
            })
            .collect();
        Ok(Side { text, lines, encoding })
    }

    fn all(&self) -> Vec<&str> {
        self.lines.iter().map(|r| &self.text[r.clone()]).collect()
    }

    fn line(&self, i: u32) -> &str {
        self.lines.get(i as usize).map_or("", |r| &self.text[r.clone()])
    }
}

struct Texts {
    left: Side,
    right: Side,
    diff: LineDiff,
    /// The two files hold the same bytes.
    identical: bool,
    /// The longest line (characters, as drawn): how far the view scrolls sideways.
    cols: usize,
}

struct Picture {
    image: Arc<RenderImage>,
    /// As decoded (at most `PICTURE_SIDE` a side).
    shown: (u32, u32),
    /// The picture's own size.
    size: (u32, u32),
}

struct Pictures {
    left: Picture,
    right: Picture,
    /// Where they differ, and how many pixels: only for two pictures of the same size.
    difference: Option<(Arc<RenderImage>, u64)>,
    identical: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PictureMode {
    Curtain,
    Overlay,
    Difference,
}

impl PictureMode {
    const ALL: [PictureMode; 3] = [PictureMode::Curtain, PictureMode::Overlay, PictureMode::Difference];

    fn label(self) -> &'static str {
        match self {
            PictureMode::Curtain => t!("Perde"),
            PictureMode::Overlay => t!("Üst üste bindir"),
            PictureMode::Difference => t!("Fark"),
        }
    }
}

/// Two files as bytes, around the difference being looked at.
struct Bytes {
    sizes: (u64, u64),
    /// The difference shown; `None`: the files are the same.
    at: Option<u64>,
    /// The first byte of the rows shown, and those rows of each file.
    start: u64,
    left: Vec<u8>,
    right: Vec<u8>,
    /// The next difference is being looked for.
    busy: bool,
    /// Nothing differs after the one shown.
    last: bool,
}

enum State {
    Loading,
    Failed(String),
    Text(Box<Texts>),
    Pictures(Box<Pictures>),
    Bytes(Box<Bytes>),
}

/// What the background work hands back (pictures still as pixels: they become images here).
enum Loaded {
    Failed(String),
    Text(Box<Texts>),
    Pictures { left: (Bgra, (u32, u32)), right: (Bgra, (u32, u32)), difference: Option<(Bgra, u64)>, identical: bool },
    Bytes(Box<Bytes>),
}

pub struct CompareView {
    left: PathBuf,
    right: PathBuf,
    state: State,
    /// Tells the background work that its result is no longer wanted (the window moved on).
    cancelled: Arc<AtomicBool>,
    _task: Option<Task<()>>,
    // text
    scroll: UniformListScrollHandle,
    byte_scroll: UniformListScrollHandle,
    hunk: Option<usize>,
    hoff: f32,
    view_w: Rc<Cell<f32>>,
    // pictures
    mode: PictureMode,
    /// Where the curtain is, or how much the right picture shows through, from 0 to 1.
    split: f32,
    opacity: f32,
    area: Rc<Cell<Bounds<Pixels>>>,
    /// Where the pictures were drawn last (relative to `area`): x, y, width, height.
    placed: Option<(f32, f32, f32, f32)>,
}

impl CompareView {
    fn new(left: PathBuf, right: PathBuf, cx: &mut Context<Self>) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        cx.on_release(|v: &mut Self, cx| {
            v.cancelled.store(true, Ordering::Relaxed);
            // the GPU's copies go with the view
            if let State::Pictures(p) = std::mem::replace(&mut v.state, State::Loading) {
                let p = *p;
                for img in [Some(p.left.image), Some(p.right.image), p.difference.map(|d| d.0)].into_iter().flatten() {
                    cx.drop_image(img, None);
                }
            }
        })
        .detach();
        let (l, r, c) = (left.clone(), right.clone(), cancelled.clone());
        let work = cx.background_spawn(async move { load(&l, &r, &c) });
        let task = cx.spawn(async move |this, cx| {
            let loaded = work.await;
            let _ = this.update(cx, |v, cx| v.loaded(loaded, cx));
        });
        Self {
            left,
            right,
            state: State::Loading,
            cancelled,
            _task: Some(task),
            scroll: UniformListScrollHandle::new(),
            byte_scroll: UniformListScrollHandle::new(),
            hunk: None,
            hoff: 0.0,
            view_w: Rc::new(Cell::new(0.0)),
            mode: PictureMode::Curtain,
            split: 0.5,
            opacity: 0.5,
            area: Rc::new(Cell::new(Bounds::default())),
            placed: None,
        }
    }

    fn loaded(&mut self, loaded: Option<Loaded>, cx: &mut Context<Self>) {
        let Some(loaded) = loaded else { return };
        self.state = match loaded {
            Loaded::Failed(e) => State::Failed(e),
            Loaded::Text(t) => {
                // opened at the first change
                if let Some(&row) = t.diff.hunks.first() {
                    self.hunk = Some(0);
                    self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                }
                State::Text(t)
            }
            Loaded::Pictures { left, right, difference, identical } => {
                let picture = |(b, size): (Bgra, (u32, u32))| {
                    let shown = (b.width, b.height);
                    image_of(b).map(|image| Picture { image, shown, size })
                };
                match (picture(left), picture(right)) {
                    (Some(left), Some(right)) => {
                        let difference = difference.and_then(|(b, n)| image_of(b).map(|i| (i, n)));
                        State::Pictures(Box::new(Pictures { left, right, difference, identical }))
                    }
                    _ => State::Failed(t!("Bu dosyalar karşılaştırılamadı").into()),
                }
            }
            Loaded::Bytes(b) => State::Bytes(b),
        };
        cx.notify();
    }

    /// An arrow key. Every arrow is taken: in rustyfiles it would move the list's selection, and
    /// the window would leave the comparison for that one file.
    fn key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !matches!(key, "up" | "down" | "left" | "right") {
            return false;
        }
        if let State::Text(t) = &self.state {
            let n = t.diff.hunks.len();
            if n > 0 {
                let next = match (self.hunk, key) {
                    (None, _) => 0,
                    (Some(h), "down") => (h + 1).min(n - 1),
                    (Some(h), "up") => h.saturating_sub(1),
                    (Some(h), _) => h,
                };
                self.hunk = Some(next);
                self.scroll.scroll_to_item(t.diff.hunks[next], ScrollStrategy::Center);
            }
        } else if matches!(self.state, State::Bytes(_)) {
            match key {
                "down" => self.next_difference(cx),
                "up" => self.first_difference(cx),
                _ => {}
            }
        } else if matches!(self.state, State::Pictures(_)) {
            let i = PictureMode::ALL.iter().position(|m| *m == self.mode).unwrap_or(0);
            let n = PictureMode::ALL.len();
            let to = match key {
                "right" => (i + 1) % n,
                "left" => (i + n - 1) % n,
                _ => i,
            };
            self.mode = PictureMode::ALL[to];
        }
        cx.notify();
        true
    }

    fn next_difference(&mut self, cx: &mut Context<Self>) {
        let State::Bytes(b) = &mut self.state else { return };
        let Some(at) = b.at else { return };
        if b.busy || b.last {
            return;
        }
        b.busy = true;
        let (l, r, c) = (self.left.clone(), self.right.clone(), self.cancelled.clone());
        let work = cx.background_spawn(async move { next_window(&l, &r, at, &c) });
        self._task = Some(cx.spawn(async move |this, cx| {
            let r = work.await;
            let _ = this.update(cx, |v, cx| {
                if let State::Bytes(b) = &mut v.state {
                    b.busy = false;
                    match r {
                        Ok(Some((start, left, right, at))) => {
                            (b.start, b.left, b.right, b.at) = (start, left, right, Some(at));
                            v.byte_scroll.scroll_to_item(0, ScrollStrategy::Top);
                        }
                        Ok(None) => b.last = true,
                        Err(e) => log::warn!("look compare: next difference: {e}"),
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn first_difference(&mut self, cx: &mut Context<Self>) {
        let State::Bytes(b) = &mut self.state else { return };
        if b.busy || b.at.is_none() {
            return;
        }
        b.busy = true;
        let (l, r, c) = (self.left.clone(), self.right.clone(), self.cancelled.clone());
        let work = cx.background_spawn(async move { load_bytes(&l, &r, &c) });
        self._task = Some(cx.spawn(async move |this, cx| {
            let loaded = work.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(Loaded::Bytes(b)) = loaded {
                    v.state = State::Bytes(b);
                    v.byte_scroll.scroll_to_item(0, ScrollStrategy::Top);
                } else if let State::Bytes(b) = &mut v.state {
                    b.busy = false;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The pointer moved over the pictures: the curtain (or the right picture's opacity) follows it.
    fn pointer(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((x, _, w, _)) = self.placed else { return };
        if w <= 0.0 {
            return;
        }
        let origin = self.area.get().origin;
        let f = ((f32::from(at.x - origin.x) - x) / w).clamp(0.0, 1.0);
        match self.mode {
            PictureMode::Curtain => self.split = f,
            PictureMode::Overlay => self.opacity = f,
            PictureMode::Difference => return,
        }
        cx.notify();
    }
}

fn image_of(b: Bgra) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(b.width, b.height, b.data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Picture,
    Text,
    Bytes,
}

fn kind_of(probe: &Probe) -> Kind {
    use super::image::ImageViewer;
    if ImageViewer::default().can_handle(probe) {
        return Kind::Picture;
    }
    let size = std::fs::metadata(&probe.path).map_or(u64::MAX, |m| m.len());
    if size <= TEXT_MAX && looks_like_text(&probe.head) { Kind::Text } else { Kind::Bytes }
}

/// Reads and compares the two files (the background executor). `None` when given up.
fn load(left: &Path, right: &Path, cancelled: &AtomicBool) -> Option<Loaded> {
    let (pl, pr) = (Probe::read(left), Probe::read(right));
    if pl.is_dir || pr.is_dir {
        return Some(Loaded::Failed(t!("Klasörler burada karşılaştırılmaz").into()));
    }
    for p in [&pl, &pr] {
        if !p.exists {
            return Some(Loaded::Failed(format!("{}: {}", super::file_name(&p.path), t!("dosya yok"))));
        }
    }
    let r = match (kind_of(&pl), kind_of(&pr)) {
        (Kind::Text, Kind::Text) => load_text(left, right, cancelled),
        (Kind::Picture, Kind::Picture) => match load_pictures(&pl, &pr, cancelled) {
            Some(p) => Some(p),
            // a picture the decoders cannot read is still a file: its bytes are compared
            None if !cancelled.load(Ordering::Relaxed) => load_bytes(left, right, cancelled),
            None => None,
        },
        _ => load_bytes(left, right, cancelled),
    };
    if cancelled.load(Ordering::Relaxed) { None } else { r }
}

fn failed(e: impl std::fmt::Display) -> Loaded {
    Loaded::Failed(format!("{}: {e}", t!("Bu dosyalar karşılaştırılamadı")))
}

fn load_text(left: &Path, right: &Path, cancelled: &AtomicBool) -> Option<Loaded> {
    let (l, r) = match (Side::read(left), Side::read(right)) {
        (Ok(l), Ok(r)) => (l, r),
        (Err(e), _) | (_, Err(e)) => return Some(failed(e)),
    };
    let diff = filediff::diff_lines(&l.all(), &r.all(), &|| cancelled.load(Ordering::Relaxed))?;
    let identical = diff.is_same() && same_bytes(left, right, cancelled).unwrap_or(false);
    let width = |s: &Side| s.lines.iter().map(|r| s.text[r.clone()].chars().count()).max().unwrap_or(0);
    let cols = width(&l).max(width(&r)).min(LINE_CUT);
    Some(Loaded::Text(Box::new(Texts { left: l, right: r, diff, identical, cols })))
}

fn same_bytes(left: &Path, right: &Path, cancelled: &AtomicBool) -> std::io::Result<bool> {
    if std::fs::metadata(left)?.len() != std::fs::metadata(right)?.len() {
        return Ok(false);
    }
    let first = filediff::first_difference(&mut File::open(left)?, &mut File::open(right)?, &|| cancelled.load(Ordering::Relaxed))?;
    Ok(first.is_none())
}

fn load_pictures(left: &Probe, right: &Probe, cancelled: &AtomicBool) -> Option<Loaded> {
    use rf_win::look::decode::{decode_full, decode_picture, is_raw};
    let decode = |p: &Probe| {
        let d = if is_raw(&p.ext) { decode_picture(&p.path, PICTURE_SIDE) } else { decode_full(&p.path, PICTURE_SIDE) };
        match d {
            Ok(d) => {
                let size = (d.width, d.height);
                d.frames.into_iter().next().map(|(b, _)| (b, size))
            }
            Err(e) => {
                log::debug!("look compare: {}: {e:#}", p.path.display());
                None
            }
        }
    };
    let l = decode(left)?;
    if cancelled.load(Ordering::Relaxed) {
        return None;
    }
    let r = decode(right)?;
    let difference = difference(&l.0, &r.0);
    let identical = same_bytes(&left.path, &right.path, cancelled).unwrap_or(false);
    Some(Loaded::Pictures { left: l, right: r, difference, identical })
}

/// Where two pictures of the same size differ: the left picture dimmed to grey, each pixel that
/// differs in magenta (brighter where it differs more), and how many differ. `None` for two
/// sizes. Pixels are BGRA.
pub(crate) fn difference(a: &Bgra, b: &Bgra) -> Option<(Bgra, u64)> {
    if (a.width, a.height) != (b.width, b.height) || a.data.len() != b.data.len() {
        return None;
    }
    let mut data = Vec::with_capacity(a.data.len());
    let mut differing = 0u64;
    for (pa, pb) in a.data.chunks_exact(4).zip(b.data.chunks_exact(4)) {
        let d = pa.iter().zip(pb).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        if d == 0 {
            // (Rec. 601 weights on B, G, R)
            let grey = ((pa[0] as u32 * 29 + pa[1] as u32 * 150 + pa[2] as u32 * 77) >> 10) as u8;
            data.extend_from_slice(&[grey, grey, grey, 255]);
        } else {
            differing += 1;
            let s = (96 + d as u32 * 2).min(255) as u8;
            data.extend_from_slice(&[s, 0, s, 255]);
        }
    }
    Some((Bgra { width: a.width, height: a.height, data }, differing))
}

type ByteWindow = (u64, Vec<u8>, Vec<u8>, u64);

/// The difference after the one at `at`, with the rows around it.
fn next_window(left: &Path, right: &Path, at: u64, cancelled: &AtomicBool) -> std::io::Result<Option<ByteWindow>> {
    let next = filediff::next_difference(&mut File::open(left)?, &mut File::open(right)?, at, &|| cancelled.load(Ordering::Relaxed))?;
    next.map(|n| window_at(left, right, n)).transpose()
}

/// The rows of each file around the difference at `at`: (first byte shown, left, right, `at`).
fn window_at(left: &Path, right: &Path, at: u64) -> std::io::Result<ByteWindow> {
    let start = (at / ROW as u64).saturating_sub(ROWS_BEFORE) * ROW as u64;
    let read = |p: &Path| -> std::io::Result<Vec<u8>> {
        let mut f = File::open(p)?;
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.take(BYTE_ROWS * ROW as u64).read_to_end(&mut buf)?;
        Ok(buf)
    };
    Ok((start, read(left)?, read(right)?, at))
}

fn load_bytes(left: &Path, right: &Path, cancelled: &AtomicBool) -> Option<Loaded> {
    let work = || -> std::io::Result<Loaded> {
        let sizes = (std::fs::metadata(left)?.len(), std::fs::metadata(right)?.len());
        let first = filediff::first_difference(&mut File::open(left)?, &mut File::open(right)?, &|| cancelled.load(Ordering::Relaxed))?;
        let (start, l, r) = match first {
            Some(at) => {
                let (s, l, r, _) = window_at(left, right, at)?;
                (s, l, r)
            }
            None => (0, Vec::new(), Vec::new()),
        };
        Ok(Loaded::Bytes(Box::new(Bytes { sizes, at: first, start, left: l, right: r, busy: false, last: false })))
    };
    match work() {
        Ok(l) => Some(l),
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => None,
        Err(e) => Some(failed(e)),
    }
}

/// One row of bytes as hex ("00 01 … 07  08 … 0F") and as characters, each with the ranges of
/// the bytes that differ from `other` (a byte past `other`'s end differs). Pure.
pub(crate) fn hex_row(bytes: &[u8], other: &[u8]) -> (String, Vec<Range<usize>>, String, Vec<Range<usize>>) {
    let mut hex = String::with_capacity(ROW * 3 + 1);
    let (mut hex_marks, mut text_marks) = (Vec::new(), Vec::new());
    let mut text = String::with_capacity(ROW * 2);
    for i in 0..ROW {
        if i == 8 {
            hex.push(' ');
        }
        let Some(&b) = bytes.get(i) else {
            hex.push_str("   ");
            continue;
        };
        let differs = other.get(i) != Some(&b);
        let at = hex.len();
        hex.push_str(&format!("{b:02X} "));
        let t = text.len();
        text.push(if (0x20..0x7f).contains(&b) { b as char } else { '·' });
        if differs {
            hex_marks.push(at..at + 2);
            text_marks.push(t..text.len());
        }
    }
    let trimmed = hex.trim_end().len();
    hex.truncate(trimmed);
    (hex, hex_marks, text, text_marks)
}

fn mark(color: Hsla) -> HighlightStyle {
    HighlightStyle { background_color: Some(color), ..Default::default() }
}

/// Red-ish and green-ish washes for what one side has and the other has not, a stronger one for
/// the part of a changed line that changed.
#[derive(Clone, Copy)]
struct Washes {
    removed: Hsla,
    added: Hsla,
    removed_strong: Hsla,
    added_strong: Hsla,
    empty: Hsla,
}

impl Washes {
    fn of(p: &Palette) -> Washes {
        let a = if p.dark { 0.22 } else { 0.16 };
        Washes {
            removed: hsla(0.0, 0.75, 0.55, a),
            added: hsla(0.36, 0.6, 0.45, a),
            removed_strong: hsla(0.0, 0.85, 0.55, a * 2.4),
            added_strong: hsla(0.36, 0.7, 0.45, a * 2.4),
            empty: p.hover,
        }
    }
}

/// A line as drawn: tabs as four spaces, cut when very long; `span` follows.
fn shown_line(line: &str, span: Option<Range<usize>>) -> (String, Option<Range<usize>>) {
    let mut line = line;
    if line.chars().count() > LINE_CUT {
        let cut = line.char_indices().nth(LINE_CUT).map_or(line.len(), |(i, _)| i);
        line = &line[..cut];
    }
    let span = span.map(|r| r.start.min(line.len())..r.end.min(line.len()));
    let (text, spans) = super::text::expand_tabs(line, &span.into_iter().map(|r| (r, 0)).collect::<Vec<_>>());
    (text, spans.into_iter().next().map(|(r, _)| r))
}

fn tool_button(id: &'static str, icon: L, tip: SharedString, enabled: bool, p: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .when(enabled, |d| d.hover(|s| s.bg(p.hover)).active(|s| s.bg(p.pressed)))
        .when(!enabled, |d| d.opacity(0.4))
        .child(Icon::new(icon).size(px(15.)))
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
}

fn bar(p: &Palette) -> Div {
    h_flex().px_3().h(px(38.)).flex_shrink_0().gap_3().items_center().border_b_1().border_color(p.divider).text_sm()
}

impl CompareView {
    fn render_text(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let State::Text(t) = &self.state else { return div().into_any_element() };
        let s = cx.global::<LookSettings>();
        let font_size = s.look_text_font_size.clamp(6.0, 72.0);
        let font: SharedString = if s.look_text_font.trim().is_empty() { "Cascadia Mono".into() } else { s.look_text_font.clone().into() };
        let row_h = px((font_size * 1.45).round());
        let lines = t.left.lines.len().max(t.right.lines.len()).max(1);
        let digits = (lines as f64).log10().floor() as usize + 1;
        let gutter = font_size * 0.62 * digits.max(3) as f32 + 14.0;
        let char_w = font_size * 0.6;
        let half_w = (self.view_w.get() - 1.0) / 2.0;
        let max_off = (t.cols as f32 * char_w + gutter + 24.0 - half_w).max(0.0);
        self.hoff = self.hoff.clamp(0.0, max_off);
        let hunks = t.diff.hunks.len();
        let summary = if t.identical {
            t!("Dosyalar aynı").to_string()
        } else if t.diff.is_same() {
            t!("Metin aynı; dosyalar yalnız satır sonlarında ya da kodlamada ayrılıyor").to_string()
        } else {
            t!("{n} değişiklik · +{added} −{removed} satır")
                .replace("{n}", &hunks.to_string())
                .replace("{added}", &t.diff.added.to_string())
                .replace("{removed}", &t.diff.removed.to_string())
        };
        let at = self.hunk.map(|h| format!("{} / {hunks}", h + 1));
        let coarse = t.diff.coarse;
        let names = |path: &Path, side: &Side| {
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .px_3()
                .child(div().min_w_0().truncate().child(super::file_name(path)))
                .child(div().flex_shrink_0().text_color(p.text_tertiary).child(side.encoding))
        };
        let head = h_flex()
            .h(px(28.))
            .flex_shrink_0()
            .items_center()
            .border_b_1()
            .border_color(p.divider)
            .text_xs()
            .text_color(p.text_secondary)
            .child(names(&self.left, &t.left))
            .child(div().w(px(1.)).h_full().bg(p.divider))
            .child(names(&self.right, &t.right));
        let top = bar(p)
            .child(div().flex_1().min_w_0().truncate().text_color(p.text_secondary).child(summary))
            .when(coarse, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .child(t!("Çok fazla fark var: ortadaki bölüm satır satır eşlenmedi")),
                )
            })
            .when_some(at, |d, at| d.child(div().flex_shrink_0().text_xs().text_color(p.text_tertiary).child(at)))
            .child(tool_button("cmp-prev", L::ChevronUp, t!("Önceki değişiklik (↑)").into(), hunks > 0, p).on_click(cx.listener(|v, _, _, cx| {
                v.key("up", cx);
            })))
            .child(tool_button("cmp-next", L::ChevronDown, t!("Sonraki değişiklik (↓)").into(), hunks > 0, p).on_click(cx.listener(|v, _, _, cx| {
                v.key("down", cx);
            })));
        let rows = t.diff.rows.len();
        let w = Washes::of(p);
        let (text_c, num_c, accent) = (p.text, p.text_tertiary, p.accent);
        let vw = self.view_w.clone();
        let hoff = self.hoff;
        let list = uniform_list("compare-rows", rows, cx.processor(move |this, range: Range<usize>, _window, _cx| {
            let State::Text(t) = &this.state else { return Vec::new() };
            // the rows of the change the arrows went to, marked at the edge
            let current = this.hunk.and_then(|h| {
                let start = *t.diff.hunks.get(h)?;
                let end = t.diff.rows[start..].iter().position(|r| r.kind == RowKind::Same).map_or(t.diff.rows.len(), |n| start + n);
                Some(start..end)
            });
            range
                .map(|i| {
                    let row = t.diff.rows[i];
                    let (lt, rt) = (row.left.map(|n| t.left.line(n)), row.right.map(|n| t.right.line(n)));
                    let spans = match (row.kind, lt, rt) {
                        (RowKind::Changed, Some(a), Some(b)) => {
                            let (x, y) = filediff::changed_span(a, b);
                            (Some(x), Some(y))
                        }
                        _ => (None, None),
                    };
                    let (bg_l, bg_r, strong_l, strong_r) = match row.kind {
                        RowKind::Same => (None, None, None, None),
                        RowKind::Changed => (Some(w.removed), Some(w.added), Some(w.removed_strong), Some(w.added_strong)),
                        RowKind::Removed => (Some(w.removed), Some(w.empty), None, None),
                        RowKind::Added => (Some(w.empty), Some(w.added), None, None),
                    };
                    let half = |number: Option<u32>, line: Option<&str>, span: Option<Range<usize>>, bg: Option<Hsla>, strong: Option<Hsla>| {
                        let (text, span) = shown_line(line.unwrap_or(""), span);
                        let highlights: Vec<(Range<usize>, HighlightStyle)> = match (span, strong) {
                            (Some(r), Some(c)) if !r.is_empty() => vec![(r, mark(c))],
                            _ => Vec::new(),
                        };
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .when_some(bg, |d, bg| d.bg(bg))
                            .child(
                                div()
                                    .w(px(gutter))
                                    .flex_shrink_0()
                                    .pr_3()
                                    .text_right()
                                    .text_color(num_c)
                                    .child(number.map(|n| (n + 1).to_string()).unwrap_or_default()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_color(text_c)
                                    .child(div().whitespace_nowrap().ml(px(-hoff)).child(StyledText::new(text).with_highlights(highlights))),
                            )
                    };
                    let marked = current.as_ref().is_some_and(|r| r.contains(&i));
                    h_flex()
                        .w_full()
                        .h(row_h)
                        .child(div().w(px(3.)).h_full().flex_shrink_0().when(marked, |d| d.bg(accent)))
                        .child(half(row.left, lt, spans.0, bg_l, strong_l))
                        .child(div().w(px(1.)).h_full().flex_shrink_0().bg(num_c).opacity(0.35))
                        .child(half(row.right, rt, spans.1, bg_r, strong_r))
                        .into_any_element()
                })
                .collect()
        }))
        .track_scroll(&self.scroll)
        .flex_1();
        v_flex()
            .size_full()
            .bg(p.content_bg)
            .child(top)
            .child(head)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .font_family(font)
                    .text_size(px(font_size))
                    .line_height(row_h)
                    // Shift+wheel or a sideways swipe scrolls long lines on both sides together
                    .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                        let d = ev.delta.pixel_delta(row_h);
                        let sideways = if ev.modifiers.shift { f32::from(d.y) } else { f32::from(d.x) };
                        if sideways != 0.0 {
                            this.hoff = (this.hoff - sideways).clamp(0.0, max_off);
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }))
                    .child(canvas(move |b, _, _| vw.set(f32::from(b.size.width)), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
                    .child(v_flex().size_full().child(list)),
            )
            .into_any_element()
    }

    fn render_pictures(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let State::Pictures(pics) = &self.state else { return div().into_any_element() };
        let light = cx.global::<LookSettings>().look_image_theme == LookImageTheme::Light;
        let (bg, fg) = if light { (rgb(0xf3f3f3), rgb(0x1a1a1a)) } else { (rgb(0x1c1c1c), rgb(0xf0f0f0)) };
        let size = |pic: &Picture| format!("{}×{}", pic.size.0, pic.size.1);
        let status = if pics.identical {
            t!("Dosyalar aynı").to_string()
        } else {
            match &pics.difference {
                Some((_, 0)) => t!("Pikseller aynı").to_string(),
                Some((_, n)) => {
                    let total = (pics.left.shown.0 as u64 * pics.left.shown.1 as u64).max(1);
                    t!("{n} piksel farklı (%{p})").replace("{n}", &n.to_string()).replace("{p}", &format!("{:.2}", *n as f64 * 100.0 / total as f64))
                }
                None => format!("{} · {}", t!("Boyutlar farklı"), format_args!("{}  ↔  {}", size(&pics.left), size(&pics.right))),
            }
        };
        let hint = match self.mode {
            PictureMode::Curtain | PictureMode::Overlay => Some(t!("İşaretçiyi resmin üstünde gezdirin")),
            PictureMode::Difference if pics.difference.is_none() => Some(t!("Fark yalnız aynı boyuttaki resimlerde gösterilir")),
            PictureMode::Difference => None,
        };
        let mode = self.mode;
        let modes = h_flex().gap_1().flex_shrink_0().children(PictureMode::ALL.iter().enumerate().map(|(i, m)| {
            let m = *m;
            div()
                .id(("cmp-mode", i))
                .px_2p5()
                .py_1()
                .rounded(theme::RADIUS_SM)
                .when(m == mode, |d| d.bg(p.selection))
                .hover(|s| s.bg(p.hover))
                .child(m.label())
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.mode = m;
                    cx.notify();
                }))
        }));
        let top = bar(p)
            .child(modes)
            .child(div().flex_1().min_w_0().truncate().text_color(p.text_secondary).child(status))
            .when_some(hint, |d, h| d.child(div().flex_shrink_0().text_xs().text_color(p.text_tertiary).child(h)));

        // The left picture fitted to the room (never enlarged); the right one in the same place,
        // scaled into it: one picture saved at two sizes lines up.
        let area = self.area.get();
        let (aw, ah) = (f32::from(area.size.width) - 24.0, f32::from(area.size.height) - 24.0);
        let (lw, lh) = (pics.left.shown.0 as f32, pics.left.shown.1 as f32);
        let placed = (aw > 0.0 && ah > 0.0).then(|| {
            let s = (aw / lw.max(1.0)).min(ah / lh.max(1.0)).min(1.0);
            let (w, h) = ((lw * s).round(), (lh * s).round());
            (((aw + 24.0 - w) / 2.0).round(), ((ah + 24.0 - h) / 2.0).round(), w, h)
        });
        self.placed = placed;
        let seen = self.area.clone();
        let me = cx.entity();
        let mut stage = div()
            .id("cmp-pictures")
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .bg(bg)
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| v.pointer(ev.position, cx)))
            .child(
                canvas(
                    move |b, _, cx| {
                        if seen.get() != b {
                            seen.set(b);
                            // the pictures were placed for the old room: once more
                            me.update(cx, |_, cx| cx.notify());
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        if let Some((x, y, w, h)) = placed {
            let left = pics.left.image.clone();
            let right = pics.right.image.clone();
            let at = |i: Arc<RenderImage>| gpui_kit::img(i).absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h));
            stage = match self.mode {
                PictureMode::Curtain => {
                    let cut = (w * self.split).round();
                    stage
                        .child(at(right).object_fit(ObjectFit::Contain))
                        .child(
                            div()
                                .absolute()
                                .left(px(x))
                                .top(px(y))
                                .w(px(cut))
                                .h(px(h))
                                .overflow_hidden()
                                .child(gpui_kit::img(left).absolute().left_0().top_0().w(px(w)).h(px(h)).object_fit(ObjectFit::Fill)),
                        )
                        .child(div().absolute().left(px(x + cut - 1.0)).top(px(y)).w(px(2.)).h(px(h)).bg(white()).shadow_md())
                }
                PictureMode::Overlay => stage
                    .child(at(left).object_fit(ObjectFit::Fill))
                    .child(div().absolute().inset_0().opacity(self.opacity).child(at(right).object_fit(ObjectFit::Contain))),
                PictureMode::Difference => match &pics.difference {
                    Some((d, _)) => stage.child(at(d.clone()).object_fit(ObjectFit::Fill)),
                    None => stage.child(
                        div().absolute().inset_0().flex().items_center().justify_center().text_color(fg).opacity(0.7).child(format!(
                            "{}  ↔  {}",
                            size(&pics.left),
                            size(&pics.right)
                        )),
                    ),
                },
            };
            // which file is where
            let badge = |name: String| div().px_2().py_0p5().rounded(px(6.)).bg(hsla(0., 0., 0., 0.6)).text_color(white()).text_xs().max_w(px(360.)).truncate().child(name);
            stage = stage
                .child(div().absolute().left(px(12.)).bottom(px(10.)).child(badge(super::file_name(&self.left))))
                .child(div().absolute().right(px(12.)).bottom(px(10.)).child(badge(super::file_name(&self.right))));
        }
        v_flex().size_full().bg(p.content_bg).child(top).child(stage).into_any_element()
    }

    fn render_bytes(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let State::Bytes(b) = &self.state else { return div().into_any_element() };
        let sizes = format!("{}  ↔  {}", rf_core::format::size(b.sizes.0), rf_core::format::size(b.sizes.1));
        let status = match b.at {
            None => format!("{} · {}", t!("Dosyalar aynı"), rf_core::format::size(b.sizes.0)),
            Some(at) => format!("{} · {sizes}", t!("Fark: {at}. bayt (0x{hex})").replace("{at}", &at.to_string()).replace("{hex}", &format!("{at:X}"))),
        };
        let has = b.at.is_some();
        let top = bar(p)
            .child(div().flex_1().min_w_0().truncate().text_color(p.text_secondary).child(status))
            .when(b.busy, |d| d.child(Icon::new(L::LoaderCircle).size(px(14.)).text_color(p.text_tertiary)))
            .when(b.last, |d| d.child(div().flex_shrink_0().text_xs().text_color(p.text_tertiary).child(t!("Başka fark yok"))))
            .child(tool_button("cmp-first", L::ChevronsUp, t!("İlk fark (↑)").into(), has, p).on_click(cx.listener(|v, _, _, cx| v.first_difference(cx))))
            .child(
                tool_button("cmp-next-byte", L::ChevronDown, t!("Sonraki fark (↓)").into(), has && !b.last, p)
                    .on_click(cx.listener(|v, _, _, cx| v.next_difference(cx))),
            );
        let mono = || div().font_family("Cascadia Mono").text_size(px(13.));
        let (text_c, dim_c, faint_c) = (p.text, p.text_secondary, p.text_tertiary);
        let w = Washes::of(p);
        let names = h_flex()
            .px_4()
            .h(px(28.))
            .flex_shrink_0()
            .gap_6()
            .items_center()
            .border_b_1()
            .border_color(p.divider)
            .text_xs()
            .text_color(dim_c)
            .child(mono().w(px(76.)).text_color(faint_c).child(t!("Ofset")))
            .child(div().w(px(540.)).truncate().child(super::file_name(&self.left)))
            .child(div().flex_1().min_w_0().truncate().child(super::file_name(&self.right)));
        let rows = b.left.len().max(b.right.len()).div_ceil(ROW);
        let list = uniform_list("compare-bytes", rows, cx.processor(move |this, range: Range<usize>, _window, _cx| {
            let State::Bytes(b) = &this.state else { return Vec::new() };
            range
                .map(|r| {
                    let slice = |v: &[u8]| v[(r * ROW).min(v.len())..((r + 1) * ROW).min(v.len())].to_vec();
                    let (l, rr) = (slice(&b.left), slice(&b.right));
                    let side = |mine: &[u8], other: &[u8], wash: Hsla| {
                        let (hex, hm, text, tm) = hex_row(mine, other);
                        let hl = hm.into_iter().map(|r| (r, mark(wash))).collect::<Vec<_>>();
                        let tl = tm.into_iter().map(|r| (r, mark(wash))).collect::<Vec<_>>();
                        h_flex()
                            .gap_4()
                            .child(mono().w(px(400.)).text_color(text_c).child(StyledText::new(hex).with_highlights(hl)))
                            .child(mono().w(px(124.)).text_color(dim_c).child(StyledText::new(text).with_highlights(tl)))
                    };
                    h_flex()
                        .px_4()
                        .h(px(22.))
                        .gap_6()
                        .items_center()
                        .child(mono().w(px(76.)).text_color(faint_c).child(format!("{:08X}", b.start + (r * ROW) as u64)))
                        .child(side(&l, &rr, w.removed_strong))
                        .child(side(&rr, &l, w.added_strong))
                        .into_any_element()
                })
                .collect()
        }))
        .track_scroll(&self.byte_scroll)
        .flex_1();
        v_flex().size_full().bg(p.content_bg).child(top).when(has, |d| d.child(names).child(list)).into_any_element()
    }
}

impl Render for CompareView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        match &self.state {
            State::Loading => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .bg(p.content_bg)
                .child(Icon::new(L::LoaderCircle).size(px(20.)).text_color(p.text_secondary))
                .child(div().text_sm().text_color(p.text_secondary).child(t!("Karşılaştırılıyor…")))
                .into_any_element(),
            State::Failed(e) => div().size_full().p_4().bg(p.content_bg).text_color(p.danger).child(e.clone()).into_any_element(),
            State::Text(_) => self.render_text(&p, cx),
            State::Pictures(_) => self.render_pictures(&p, cx),
            State::Bytes(_) => self.render_bytes(&p, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use rf_win::thumbs::Bgra;

    use super::{difference, hex_row, shown_line};

    #[test]
    fn hex_rows_mark_the_bytes_that_differ() {
        let (hex, marks, text, text_marks) = hex_row(b"abcdefghij", b"abXdefghiJ");
        assert_eq!(hex, "61 62 63 64 65 66 67 68  69 6A");
        assert_eq!(marks.iter().map(|r| &hex[r.clone()]).collect::<Vec<_>>(), ["63", "6A"]);
        assert_eq!(text, "abcdefghij");
        assert_eq!(text_marks.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(), ["c", "j"]);
        // past the other file's end every byte differs; a control byte is a dot
        let (hex, marks, text, _) = hex_row(&[0x41, 0x00], &[0x41]);
        assert_eq!(hex, "41 00");
        assert_eq!(marks, [3..5]);
        assert_eq!(text, "A·");
        assert!(hex_row(&[], &[1, 2]).1.is_empty());
    }

    #[test]
    fn the_difference_of_two_pictures() {
        let a = Bgra { width: 2, height: 1, data: vec![10, 20, 30, 255, 0, 0, 0, 255] };
        let mut b = Bgra { width: 2, height: 1, data: a.data.clone() };
        let (same, n) = difference(&a, &b).unwrap();
        assert_eq!(n, 0);
        assert_eq!(same.data[3], 255);
        assert_eq!(same.data[0], same.data[1], "an equal pixel is grey");
        b.data[4] = 100;
        let (d, n) = difference(&a, &b).unwrap();
        assert_eq!(n, 1);
        assert_eq!(&d.data[4..8], &[255, 0, 255, 255], "a pixel that differs much is bright magenta");
        let other = Bgra { width: 1, height: 2, data: a.data.clone() };
        assert!(difference(&a, &other).is_none(), "two sizes have no difference picture");
    }

    #[test]
    fn a_shown_line_keeps_its_changed_part_after_tabs() {
        let (line, span) = shown_line("\tx = 1", Some(5..6));
        assert_eq!(line, "    x = 1");
        assert_eq!(&line[span.unwrap()], "1");
        let long = "é".repeat(super::LINE_CUT + 10);
        let (line, span) = shown_line(&long, Some(0..long.len()));
        assert_eq!(line.chars().count(), super::LINE_CUT);
        assert_eq!(span.unwrap(), 0..line.len());
    }
}
