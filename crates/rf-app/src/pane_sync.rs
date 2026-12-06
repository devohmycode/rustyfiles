//! "Panelleri eşitle": what synchronizing the two panes' folders would copy and send to the Recycle Bin, shown as a layer over
//! the window before anything is done. The plan is `rf_core::panesync`; it is made off the UI thread and made again whenever the
//! way (mirror, update, two-way), the direction or the contents check changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::organize::summary::show_path;
use rf_core::panesync::{self, ClashWhy, Disk, Mode, Node, Op, Options, Plan, Refusal, Step, Totals, Why};

use crate::t;
use crate::theme::{self, Palette};

// ------------------------------------------------------------------ the layer

struct Host(Option<(AnyWindowHandle, Entity<SyncView>, Option<FocusHandle>)>);
impl Global for Host {}

/// Opens the preview of synchronizing `left` with `right` over `window`.
pub fn open(left: PathBuf, right: PathBuf, window: &mut Window, cx: &mut App) {
    if is_open(window, cx) {
        close(window, cx);
    }
    let restore = window.focused(cx);
    let view = cx.new(|cx| SyncView::new(left, right, cx));
    let focus = view.read(cx).focus.clone();
    window.focus(&focus, cx);
    cx.set_global(Host(Some((window.window_handle(), view, restore))));
    window.refresh();
}

/// Takes the layer away (from the view's own handlers too: it never updates the view, which is being updated then).
fn close(window: &mut Window, cx: &mut App) {
    let Some(Some((_, _, restore))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return };
    cx.set_global(Host(None));
    if let Some(f) = restore {
        window.focus(&f, cx);
    }
    window.refresh();
}

/// The layer to paint over the window (the workspace puts it last), if one is open in it.
pub fn overlay(window: &Window, cx: &App) -> Option<AnyElement> {
    let (handle, view, _) = cx.try_global::<Host>()?.0.as_ref()?;
    (*handle == window.window_handle()).then(|| view.clone().into_any_element())
}

pub fn is_open(window: &Window, cx: &App) -> bool {
    cx.try_global::<Host>().and_then(|h| h.0.as_ref()).is_some_and(|(handle, _, _)| *handle == window.window_handle())
}

// ------------------------------------------------------------------ reading the folders

/// The disk as the folder list reads it (links told apart, long paths, a silent network server said at once).
struct AppDisk {
    /// Folders read so far, for the progress line.
    folders: Arc<AtomicUsize>,
}

impl Disk for AppDisk {
    fn list(&self, dir: &Path) -> std::io::Result<Vec<Node>> {
        let mut v = Vec::new();
        rf_win::listing::list_dir(dir, 1024, &|| false, &mut |batch| v.extend(batch.iter().map(Node::of))).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(v)
    }

    fn same(&self, a: &Path, b: &Path, cancelled: &dyn Fn() -> bool) -> std::io::Result<Option<bool>> {
        rf_core::panecompare::same_content(a, b, &mut |_| {}, cancelled)
    }

    fn seen(&self, _: &Path) {
        self.folders.fetch_add(1, Ordering::Relaxed);
    }
}

// ------------------------------------------------------------------ the view

enum State {
    Refused(Refusal),
    Scanning { folders: Arc<AtomicUsize> },
    Ready { plan: Plan, checked: Vec<bool> },
}

pub struct SyncView {
    left: PathBuf,
    right: PathBuf,
    opts: Options,
    state: State,
    focus: FocusHandle,
    /// The row the keyboard is on.
    cursor: usize,
    scroll: UniformListScrollHandle,
    /// The running scan's: set when another one starts or the layer goes away.
    cancel: Arc<AtomicBool>,
    _task: Option<Task<()>>,
}

impl Drop for SyncView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl SyncView {
    fn new(left: PathBuf, right: PathBuf, cx: &mut Context<Self>) -> Self {
        // (an update is the way that loses nothing: it is what the preview starts with)
        let opts = Options { mode: Mode::Update, to_right: true, contents: false };
        let mut v = SyncView {
            left,
            right,
            opts,
            state: State::Scanning { folders: Arc::default() },
            focus: cx.focus_handle(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            cancel: Arc::default(),
            _task: None,
        };
        v.scan(cx);
        v
    }

    /// Makes the plan again with the current options (the scan before it, if still running, stops).
    fn scan(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(r) = panesync::refusal(&self.left, &self.right) {
            self.state = State::Refused(r);
            self._task = None;
            cx.notify();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let folders = Arc::new(AtomicUsize::new(0));
        self.state = State::Scanning { folders: folders.clone() };
        self.cursor = 0;
        let (left, right, opts) = (self.left.clone(), self.right.clone(), self.opts);
        let disk = AppDisk { folders };
        let flag = cancel.clone();
        let plan = cx.background_spawn(async move { panesync::plan(&left, &right, opts, &disk, &|| flag.load(Ordering::Relaxed)) });
        self._task = Some(cx.spawn(async move |this, cx| {
            // the count of folders read goes up while the plan is made
            let mut plan = std::pin::pin!(plan);
            let plan = loop {
                let tick = cx.background_executor().timer(Duration::from_millis(200));
                match futures::future::select(plan, std::pin::pin!(tick)).await {
                    futures::future::Either::Left((plan, _)) => break plan,
                    futures::future::Either::Right((_, rest)) => {
                        plan = rest;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }
            };
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = this.update(cx, |v, cx| {
                // (a clash is shown, never ticked: there is nothing to do with it)
                let checked = vec![true; plan.steps.len()];
                v.state = State::Ready { plan, checked };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn set_options(&mut self, opts: Options, cx: &mut Context<Self>) {
        if opts != self.opts {
            self.opts = opts;
            self.scan(cx);
        }
    }

    fn rows(&self) -> usize {
        match &self.state {
            State::Ready { plan, .. } => plan.steps.len() + plan.clashes.len(),
            _ => 0,
        }
    }

    fn picked(&self) -> Vec<&Step> {
        match &self.state {
            State::Ready { plan, checked } => plan.steps.iter().zip(checked).filter(|(_, on)| **on).map(|(s, _)| s).collect(),
            _ => Vec::new(),
        }
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if let State::Ready { checked, .. } = &mut self.state
            && let Some(c) = checked.get_mut(i)
        {
            *c = !*c;
            cx.notify();
        }
    }

    fn set_all(&mut self, on: bool, cx: &mut Context<Self>) {
        if let State::Ready { checked, .. } = &mut self.state {
            checked.iter_mut().for_each(|c| *c = on);
            cx.notify();
        }
    }

    fn move_cursor(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.rows();
        if n == 0 {
            return;
        }
        self.cursor = (self.cursor as isize + by).clamp(0, n as isize - 1) as usize;
        self.scroll.scroll_to_item(self.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" => close(window, cx),
            "down" => self.move_cursor(1, cx),
            "up" => self.move_cursor(-1, cx),
            "pagedown" => self.move_cursor(10, cx),
            "pageup" => self.move_cursor(-10, cx),
            "space" if self.focus.is_focused(window) => self.toggle(self.cursor, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

// ------------------------------------------------------------------ words

fn why_words(w: Why) -> &'static str {
    match w {
        Why::Missing => t!("Hedefte yok"),
        Why::Newer => t!("Daha yeni"),
        Why::Older => t!("Daha eski"),
        Why::Differs => t!("Boyutu farklı"),
        Why::ContentDiffers => t!("İçeriği farklı"),
        Why::FileAndFolder => t!("Biri dosya, biri klasör"),
        Why::Extra => t!("Kaynakta yok"),
    }
}

fn clash_words(w: ClashWhy) -> &'static str {
    match w {
        ClashWhy::OtherSize => t!("Tarihi aynı, boyutu farklı"),
        ClashWhy::OtherContents => t!("Boyutu ve tarihi aynı, içeriği farklı"),
        ClashWhy::FileAndFolder => t!("Biri dosya, biri klasör"),
    }
}

/// What the way does, in a sentence.
fn mode_words(o: Options) -> &'static str {
    match (o.mode, o.to_right) {
        (Mode::Mirror, true) => t!("Sağdaki klasör soldakinin aynısı olur: farklı olan kopyalanır, solda olmayan Geri Dönüşüm Kutusu'na gider."),
        (Mode::Mirror, false) => t!("Soldaki klasör sağdakinin aynısı olur: farklı olan kopyalanır, sağda olmayan Geri Dönüşüm Kutusu'na gider."),
        (Mode::Update, true) => t!("Sağda olmayanlar ve solda daha yeni olan dosyalar sağa kopyalanır. Hiçbir şey silinmez."),
        (Mode::Update, false) => t!("Solda olmayanlar ve sağda daha yeni olan dosyalar sola kopyalanır. Hiçbir şey silinmez."),
        (Mode::TwoWay, _) => t!("İki taraf da eksiğini ve daha yeni olanı alır. Hangisinin yeni olduğu belli olmayan dosyalara dokunulmaz."),
    }
}

/// "a, b, c +4"
fn some_names(paths: impl Iterator<Item = String>, total: usize) -> String {
    let mut s = paths.take(3).collect::<Vec<_>>().join(", ");
    if total > 3 {
        s.push_str(&format!(" +{}", total - 3));
    }
    s
}

/// The notes under the list: what is left alone and what could not be read.
fn notes(plan: &Plan) -> Vec<String> {
    let mut v = Vec::new();
    if !plan.clashes.is_empty() {
        v.push(crate::organizer::plural(plan.clashes.len(), t!("1 öğeye dokunulmayacak: hangisinin yeni olduğu belli değil"), t!("{n} öğeye dokunulmayacak: hangisinin yeni olduğu belli değil")));
    }
    if plan.kept > 0 {
        v.push(crate::organizer::plural(plan.kept, t!("Hedefte daha yeni olan 1 dosya olduğu gibi kalır"), t!("Hedefte daha yeni olan {n} dosya olduğu gibi kalır")));
    }
    if !plan.links.is_empty() {
        v.push(format!("{}: {}", t!("Bağlantılara dokunulmaz"), some_names(plan.links.iter().map(|p| p.display().to_string()), plan.links.len())));
    }
    for u in plan.unreadable.iter().take(3) {
        let side = if u.right { t!("Sağ") } else { t!("Sol") };
        let path = if u.rel.as_os_str().is_empty() { String::new() } else { format!(" {}", u.rel.display()) };
        v.push(format!("{} ({side}{path}): {}", t!("Okunamadı"), crate::i18n::td(&u.error)));
    }
    if plan.unreadable.len() > 3 {
        v.push(format!("+{}", plan.unreadable.len() - 3));
    }
    v
}

/// "3 dosya · 12 MB"
fn files_and_bytes(files: u64, bytes: u64) -> String {
    format!("{} · {}", crate::organizer::plural(files as usize, t!("1 dosya"), t!("{n} dosya")), rf_core::format::size(bytes))
}

// ------------------------------------------------------------------ painting

fn checkbox_box(on: bool, p: &Palette) -> Div {
    div()
        .size(px(16.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(if on { p.accent } else { p.text_tertiary })
        .when(on, |d| d.bg(p.accent))
        .when(on, |d| d.child(Icon::new(L::Check).size(px(12.)).text_color(p.accent_text)))
}

fn button(id: &'static str, label: &'static str, primary: bool, enabled: bool, p: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(32.))
        .px_4()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .tab_index(0)
        .when(primary, |d| d.bg(p.accent).text_color(p.accent_text))
        .when(!primary, |d| d.bg(p.hover).border_1().border_color(p.border))
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.85)))
        .when(!enabled, |d| d.opacity(0.45))
        .child(label)
}

/// One side of a row: the item's name and the folder it is in below the compared folder, or nothing when that side lacks it.
/// `gone`: the item goes to the Recycle Bin.
fn side(rel: Option<&Path>, dir: bool, gone: bool, p: &Palette) -> Div {
    let Some(rel) = rel else { return div().flex_1().min_w_0() };
    let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = rel.parent().map(|d| d.display().to_string()).unwrap_or_default();
    v_flex()
        .flex_1()
        .min_w_0()
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .text_sm()
                .when(gone, |d| d.text_color(p.danger))
                .child(Icon::new(if dir { L::Folder } else { L::File }).size(px(13.)).flex_shrink_0().text_color(if gone { p.danger } else { p.text_tertiary }))
                .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name)),
        )
        .when(!folder.is_empty(), |d| d.child(div().text_xs().text_color(p.text_tertiary).overflow_hidden().text_ellipsis().whitespace_nowrap().child(folder)))
}

/// The row of a step: left side, what happens, right side, why, how much.
fn step_row(s: &Step, on: bool, at_cursor: bool, i: usize, p: &Palette) -> Stateful<Div> {
    // which sides have the item now, and which one loses it
    let (left_has, right_has) = match (s.op, s.to_right) {
        (Op::Copy, true) => (true, false),
        (Op::Copy, false) => (false, true),
        (Op::Replace, _) => (true, true),
        (Op::Recycle, true) => (false, true),
        (Op::Recycle, false) => (true, false),
    };
    let left_gone = s.op != Op::Copy && !s.to_right;
    let right_gone = s.op != Op::Copy && s.to_right;
    // (a replaced item may be a folder facing a file: each side shows its own kind)
    let target_dir = s.target.map_or(s.dir, |f| f.dir);
    let (left_dir, right_dir) = match s.op {
        Op::Recycle => (s.dir, s.dir),
        _ if s.to_right => (s.dir, target_dir),
        _ => (target_dir, s.dir),
    };
    let (icon, color) = match (s.op, s.to_right) {
        (Op::Recycle, _) => (L::Trash, p.danger),
        (_, true) => (L::ArrowRight, p.accent),
        (_, false) => (L::ArrowLeft, p.accent),
    };
    let amount = match s.op {
        Op::Recycle if !s.dir => rf_core::format::size(s.bytes),
        _ if s.dir => files_and_bytes(s.files, s.bytes),
        _ => rf_core::format::size(s.bytes),
    };
    h_flex()
        .id(("sync-row", i))
        .w_full()
        .h(px(44.))
        .px_3()
        .gap_3()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .cursor_pointer()
        .when(at_cursor, |d| d.bg(p.hover))
        .when(!on, |d| d.opacity(0.5))
        .child(checkbox_box(on, p))
        .child(side(left_has.then_some(s.left.as_path()), left_dir, left_gone, p))
        .child(Icon::new(icon).size(px(14.)).flex_shrink_0().text_color(color))
        .child(side(right_has.then_some(s.right.as_path()), right_dir, right_gone, p))
        .child(div().w(px(130.)).flex_shrink_0().text_xs().text_color(p.text_secondary).overflow_hidden().text_ellipsis().whitespace_nowrap().child(why_words(s.why)))
        .child(div().w(px(110.)).flex_shrink_0().text_xs().text_color(p.text_secondary).text_right().overflow_hidden().text_ellipsis().whitespace_nowrap().child(amount))
}

/// The colour of what is left alone (the comparison's "differs" orange).
fn warning() -> Hsla {
    rgb(0xFF9F0A).into()
}

/// The row of a clash: both sides, a warning, and why it is left alone.
fn clash_row(c: &panesync::Clash, at_cursor: bool, i: usize, p: &Palette) -> Stateful<Div> {
    h_flex()
        .id(("sync-row", i))
        .w_full()
        .h(px(44.))
        .px_3()
        .gap_3()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .when(at_cursor, |d| d.bg(p.hover))
        .child(div().size(px(16.)).flex_shrink_0().flex().items_center().justify_center().child(Icon::new(L::TriangleAlert).size(px(13.)).text_color(warning())))
        .child(side(Some(&c.left), c.left_dir, false, p))
        .child(Icon::new(L::EqualNot).size(px(14.)).flex_shrink_0().text_color(p.text_tertiary))
        .child(side(Some(&c.right), c.right_dir, false, p))
        .child(div().w(px(130.)).flex_shrink_0().text_xs().text_color(warning()).overflow_hidden().text_ellipsis().whitespace_nowrap().child(clash_words(c.why)))
        .child(div().w(px(110.)).flex_shrink_0().text_xs().text_color(p.text_tertiary).text_right().child(t!("Dokunulmaz")))
}

/// A choice among the ways (a segment of the bar above the list).
fn segment(id: &'static str, label: &'static str, on: bool, p: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .cursor_pointer()
        .tab_index(0)
        .when(on, |d| d.bg(p.card_bg).text_color(p.text).shadow_sm())
        .when(!on, |d| d.text_color(p.text_secondary).hover(|s| s.text_color(p.text)))
        .child(label)
}

impl Render for SyncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let home = crate::organizer::home();
        let o = self.opts;

        let header = h_flex()
            .px_4()
            .py_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(p.divider)
            .child(Icon::new(L::FolderSync).size(px(18.)).text_color(p.text_secondary))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Panelleri eşitle")))
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(show_path(&self.left, home.as_deref())))
                            .child(Icon::new(if o.mode == Mode::TwoWay { L::ArrowLeftRight } else if o.to_right { L::ArrowRight } else { L::ArrowLeft }).size(px(12.)).flex_shrink_0())
                            .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(show_path(&self.right, home.as_deref()))),
                    ),
            )
            .child(
                div()
                    .id("sync-close")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::RADIUS_SM)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .tab_index(0)
                    .child(Icon::new(L::X).size(px(14.)))
                    .on_click(cx.listener(|_, _, window, cx| close(window, cx))),
            );

        let modes = h_flex()
            .p_0p5()
            .gap_0p5()
            .rounded(theme::RADIUS_SM)
            .bg(p.hover)
            .child(segment("sync-mirror", t!("Ayna"), o.mode == Mode::Mirror, &p).on_click(cx.listener(move |this, _, _, cx| this.set_options(Options { mode: Mode::Mirror, ..o }, cx))))
            .child(segment("sync-update", t!("Güncelle"), o.mode == Mode::Update, &p).on_click(cx.listener(move |this, _, _, cx| this.set_options(Options { mode: Mode::Update, ..o }, cx))))
            .child(segment("sync-twoway", t!("İki yönlü"), o.mode == Mode::TwoWay, &p).on_click(cx.listener(move |this, _, _, cx| this.set_options(Options { mode: Mode::TwoWay, ..o }, cx))));
        let direction = (o.mode != Mode::TwoWay).then(|| {
            div()
                .id("sync-direction")
                .px_2()
                .py_1()
                .rounded(theme::RADIUS_SM)
                .text_sm()
                .cursor_pointer()
                .tab_index(0)
                .hover(|s| s.bg(p.hover))
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(Icon::new(if o.to_right { L::ArrowRight } else { L::ArrowLeft }).size(px(14.)).text_color(p.accent))
                        .child(if o.to_right { t!("Soldan sağa") } else { t!("Sağdan sola") }),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.set_options(Options { to_right: !o.to_right, ..o }, cx)))
        });
        let contents = div()
            .id("sync-contents")
            .px_2()
            .py_1()
            .rounded(theme::RADIUS_SM)
            .text_sm()
            .cursor_pointer()
            .tab_index(0)
            .hover(|s| s.bg(p.hover))
            .child(h_flex().gap_2().items_center().child(checkbox_box(o.contents, &p)).child(t!("İçerikleri de karşılaştır")))
            .on_click(cx.listener(move |this, _, _, cx| this.set_options(Options { contents: !o.contents, ..o }, cx)));
        let options = v_flex()
            .px_4()
            .py_2()
            .gap_1p5()
            .border_b_1()
            .border_color(p.divider)
            .child(h_flex().gap_2().items_center().flex_wrap().child(modes).children(direction).child(div().flex_1()).child(contents))
            .child(div().text_xs().text_color(p.text_secondary).child(mode_words(o)));

        let rows = self.rows();
        let body: AnyElement = match &self.state {
            State::Refused(r) => {
                let words = match r {
                    Refusal::SameFolder => t!("İki panel aynı klasörü gösteriyor."),
                    Refusal::Nested => t!("Klasörlerden biri ötekinin içinde: biri ötekine kopyalanırsa kendi içine de kopyalanır."),
                };
                div().flex_1().flex().items_center().justify_center().px_6().text_sm().text_color(p.danger).child(words).into_any_element()
            }
            State::Scanning { folders } => {
                let n = folders.load(Ordering::Relaxed);
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .text_sm()
                    .text_color(p.text_secondary)
                    .child(t!("Klasörler okunuyor…"))
                    .when(n > 0, |d| d.child(div().text_xs().child(crate::organizer::plural(n, t!("1 klasör okundu"), t!("{n} klasör okundu")))))
                    .into_any_element()
            }
            State::Ready { .. } if rows == 0 => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .text_sm()
                .text_color(p.text_secondary)
                .child(Icon::new(L::CircleCheck).size(px(20.)).text_color(rgb(0x30D158)))
                .child(t!("Yapılacak bir şey yok"))
                .into_any_element(),
            State::Ready { .. } => {
                let list = uniform_list(
                    "sync-rows",
                    rows,
                    cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                        let p = Palette::for_window(window);
                        let State::Ready { plan, checked } = &this.state else { return Vec::new() };
                        let steps = plan.steps.len();
                        range
                            .map(|i| {
                                if i < steps {
                                    step_row(&plan.steps[i], checked[i], i == this.cursor, i, &p)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.cursor = i;
                                            this.toggle(i, cx);
                                        }))
                                        .into_any_element()
                                } else {
                                    clash_row(&plan.clashes[i - steps], i == this.cursor, i, &p).into_any_element()
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .p_1p5();
                v_flex().flex_1().min_h_0().child(list).into_any_element()
            }
        };

        let note_lines = match &self.state {
            State::Ready { plan, .. } => notes(plan),
            _ => Vec::new(),
        };
        let notes_box = (!note_lines.is_empty()).then(|| {
            v_flex()
                .max_h(px(96.))
                .overflow_hidden()
                .px_4()
                .py_2()
                .gap_0p5()
                .bg(warning().opacity(0.10))
                .text_xs()
                .text_color(p.text_secondary)
                .children(note_lines.into_iter().take(5).map(|n| h_flex().gap_1().items_start().child(Icon::new(L::TriangleAlert).size(px(12.)).flex_shrink_0().text_color(warning())).child(div().child(n))))
        });

        let (total, picked) = match &self.state {
            State::Ready { plan, checked } => (plan.steps.len(), checked.iter().filter(|c| **c).count()),
            _ => (0, 0),
        };
        let totals = Totals::of(self.picked());
        let mut amounts: Vec<AnyElement> = Vec::new();
        let amount = |icon: L, color: Hsla, words: String| h_flex().gap_1().items_center().child(Icon::new(icon).size(px(12.)).text_color(color)).child(words).into_any_element();
        if totals.to_right_files > 0 {
            amounts.push(amount(L::ArrowRight, p.accent, files_and_bytes(totals.to_right_files, totals.to_right_bytes)));
        }
        if totals.to_left_files > 0 {
            amounts.push(amount(L::ArrowLeft, p.accent, files_and_bytes(totals.to_left_files, totals.to_left_bytes)));
        }
        if totals.recycled > 0 {
            amounts.push(amount(L::Trash, p.danger, crate::i18n::items(totals.recycled as usize)));
        }
        let all_on = total > 0 && picked == total;
        let footer = h_flex()
            .px_4()
            .py_3()
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(p.divider)
            .text_sm()
            .text_color(p.text_secondary)
            .when(total > 0, |d| d.child(format!("{picked} / {total} {}", t!("seçili"))))
            .children(amounts)
            .when(total > 1, |d| {
                d.child(
                    div()
                        .id("sync-all")
                        .px_2()
                        .py_1()
                        .rounded(theme::RADIUS_SM)
                        .text_color(p.accent)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .tab_index(0)
                        .child(if all_on { t!("Hiçbirini seçme") } else { t!("Tümünü seç") })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_all(!all_on, cx))),
                )
            })
            .child(div().flex_1())
            .child(button("sync-cancel", t!("Kapat"), false, true, &p).on_click(cx.listener(|_, _, window, cx| close(window, cx))));

        div()
            .id("pane-sync")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.35))
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.on_key(ev, window, cx)))
            .child(
                v_flex()
                    .w(px(900.))
                    .max_w(relative(0.95))
                    .h(px(600.))
                    .max_h(relative(0.9))
                    .rounded(theme::RADIUS)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .overflow_hidden()
                    .text_color(p.text)
                    .child(header)
                    .child(options)
                    .child(body)
                    .children(notes_box)
                    .child(footer)
                    .with_animation("pane-sync-in", Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()), |el, t| el.opacity(t).mt(px(10. * (1. - t)))),
            )
    }
}
