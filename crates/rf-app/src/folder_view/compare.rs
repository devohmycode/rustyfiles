//! Comparing the folders of a split tab's two panes ("Panelleri karşılaştır", Shift+F2 as in Total Commander).
//!
//! Each pane of a compared tab keeps a link to the other one and works its marks out from the two listings whenever one of them
//! changed (`entries_gen`): the marks follow a copy, a delete or a visit to another folder without being asked for again. The
//! comparison is `rf_core::panecompare`. The contents check reads files, so it runs as a Status Center job ([`check_contents`]).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::Icon;
use gpui_kit::*;
use rf_core::Location;
use rf_core::panecompare::{self, ContentCheck, ContentChecks, Item, Mark, Marks};

use super::FolderView;
use crate::t;
use crate::theme::Palette;

/// The contents checks of a compared tab, shared by its two panes, with the pair of folders they were made in.
#[derive(Default)]
pub(crate) struct SharedChecks {
    /// (left folder, right folder).
    folders: Option<(PathBuf, PathBuf)>,
    map: ContentChecks,
    /// Grows with every answer added (part of the marks' cache key).
    generation: u64,
}

impl SharedChecks {
    /// The checks made in these two folders (none when they were made in others).
    fn for_folders(&self, left: &Path, right: &Path) -> Option<&ContentChecks> {
        self.folders.as_ref().filter(|(l, r)| l == left && r == right).map(|_| &self.map)
    }

    /// Adds answers found in `left` and `right`; those of another pair of folders go first.
    fn add(&mut self, left: PathBuf, right: PathBuf, answers: Vec<(String, ContentCheck)>) {
        if self.folders.as_ref().is_none_or(|(l, r)| *l != left || *r != right) {
            self.map.clear();
            self.folders = Some((left, right));
        }
        self.map.extend(answers);
        self.generation += 1;
    }
}

/// What the cached marks were worked out from: both listings' generations, the checks' generation and the two folders.
type CacheKey = (u64, u64, u64, PathBuf, PathBuf);

/// One pane's side of a comparison.
pub(crate) struct CompareLink {
    other: WeakEntity<FolderView>,
    /// This is the tab's first pane (left or top): the side it takes in the shared checks.
    left: bool,
    checks: Rc<RefCell<SharedChecks>>,
    cache: RefCell<Option<(CacheKey, Rc<Marks>)>>,
}

impl CompareLink {
    /// The links of a tab's two panes, `first` being its left (or top) pane.
    pub(crate) fn pair(first: &Entity<FolderView>, second: &Entity<FolderView>) -> (CompareLink, CompareLink) {
        let checks = Rc::new(RefCell::new(SharedChecks::default()));
        let link = |other: &Entity<FolderView>, left| CompareLink { other: other.downgrade(), left, checks: checks.clone(), cache: RefCell::new(None) };
        (link(second, true), link(first, false))
    }
}

/// The colour, the icon and the words of a mark.
fn look(mark: Mark) -> (L, Hsla, &'static str) {
    let c = |x: u32| -> Hsla { rgb(x).into() };
    match mark {
        Mark::Unique => (L::Plus, c(0x0A84FF), t!("Diğer panelde yok")),
        Mark::Newer => (L::ArrowUp, c(0x30D158), t!("Diğer paneldekinden yeni")),
        Mark::Older => (L::ArrowDown, c(0x8E8E93), t!("Diğer paneldekinden eski")),
        Mark::Differs => (L::Diff, c(0xFF9F0A), t!("Tarihi aynı, boyutu ya da türü farklı")),
        Mark::ContentDiffers => (L::FileDiff, c(0xFF453A), t!("Boyutu ve tarihi aynı, içeriği farklı")),
    }
}

/// The mark beside an item's name (`vi`: the item's place in the list, for the tooltip's id).
pub(crate) fn badge(mark: Mark, vi: usize) -> Stateful<Div> {
    let (icon, color, words) = look(mark);
    div()
        .id(("cmp", vi))
        .flex_shrink_0()
        .px_0p5()
        .child(Icon::new(icon).size(px(13.)).text_color(color))
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(words).build(w, cx))
}

/// The marks' counts for the status bar: one icon and number per kind of mark that is there; "the folders are the same" when none
/// is.
pub(crate) fn summary_chips(s: &panecompare::Summary, p: &Palette) -> Vec<AnyElement> {
    if s.total() == 0 {
        return vec![
            gpui_kit::component::h_flex()
                .gap_1()
                .items_center()
                .child(Icon::new(L::CircleCheck).size(px(12.)).text_color(rgb(0x30D158)))
                .child(t!("Klasörler aynı"))
                .into_any_element(),
        ];
    }
    [(Mark::Unique, s.unique), (Mark::Newer, s.newer), (Mark::Older, s.older), (Mark::Differs, s.differs)]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(mark, n)| {
            let (icon, color, words) = look(mark);
            let words = if mark == Mark::Differs { t!("Farklı") } else { words };
            gpui_kit::component::h_flex()
                .id(("cmp-sum", mark as usize))
                .gap_0p5()
                .items_center()
                .text_color(p.text_secondary)
                .child(Icon::new(icon).size(px(12.)).text_color(color))
                .child(n.to_string())
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(words).build(w, cx))
                .into_any_element()
        })
        .collect()
}

impl FolderView {
    /// The folder this pane compares: a plain folder, not a search, an archive or a place of the shell.
    pub(crate) fn compared_folder(&self) -> Option<&Path> {
        match self.location() {
            Location::Path(p) if !crate::archive_view::is_browsable_path(p) => Some(p),
            _ => None,
        }
    }

    pub(crate) fn is_compared(&self) -> bool {
        self.compare.is_some()
    }

    /// The marks of this pane's items while its tab is compared and both panes show a folder.
    pub(crate) fn compare_marks(&self, cx: &App) -> Option<Rc<Marks>> {
        let link = self.compare.as_ref()?;
        let other = link.other.upgrade()?;
        let other = other.read(cx);
        let (here, there) = (self.compared_folder()?, other.compared_folder()?);
        let (left_dir, right_dir) = if link.left { (here, there) } else { (there, here) };
        let checks = link.checks.borrow();
        let key: CacheKey = (self.entries_gen, other.entries_gen, checks.generation, left_dir.to_path_buf(), right_dir.to_path_buf());
        {
            let cache = link.cache.borrow();
            if let Some((k, marks)) = cache.as_ref() {
                // (while a listing is being read the last marks of the same folders stay: half a listing would mark everything
                // the other half holds as missing, and the marks would flicker at every refresh)
                if *k == key || ((self.loading || other.loading) && k.3 == key.3 && k.4 == key.4) {
                    return Some(marks.clone());
                }
            }
        }
        if self.loading || other.loading {
            return None;
        }
        let mine: Vec<Item> = self.entries.iter().map(Item::of).collect();
        let theirs: Vec<Item> = other.entries.iter().map(Item::of).collect();
        let none = ContentChecks::new();
        let known = checks.for_folders(left_dir, right_dir).unwrap_or(&none);
        let c = if link.left { panecompare::compare(&mine, &theirs, known) } else { panecompare::compare(&theirs, &mine, known) };
        let marks = Rc::new(if link.left { c.left } else { c.right });
        *link.cache.borrow_mut() = Some((key, marks.clone()));
        Some(marks)
    }

    /// The mark of entry `ei`. Only the compared folder's own items have one (the Columns view also shows other folders).
    pub(crate) fn compare_mark_of(&self, marks: &Marks, ei: u32) -> Option<Mark> {
        if self.parent_of(ei)? != self.compared_folder()? {
            return None;
        }
        marks.get(&self.entries.get(ei as usize)?.name)
    }

    /// The files Space shows side by side in DirectLook: the file under the cursor, marked as not the same, and its namesake in
    /// the other pane, the left (or top) pane's first. `None` for an item the other pane lacks, a folder on either side, or an
    /// item without a mark (the same in both: Space previews it alone, as before).
    pub(crate) fn compared_pair(&self, cx: &App) -> Option<(PathBuf, PathBuf)> {
        let link = self.compare.as_ref()?;
        let marks = self.compare_marks(cx)?;
        let ei = self.cursor_entry()?;
        if matches!(self.compare_mark_of(&marks, ei)?, Mark::Unique) {
            return None;
        }
        let mine = self.entries.get(ei as usize)?;
        let other = link.other.upgrade()?;
        let other = other.read(cx);
        let key = panecompare::name_key(&mine.name);
        let theirs = other.entries.iter().find(|e| panecompare::name_key(&e.name) == key)?;
        if mine.is_dir() || theirs.is_dir() {
            return None;
        }
        let (here, there) = (self.path_of(ei)?, other.compared_folder()?.join(&*theirs.name));
        Some(if link.left { (here, there) } else { (there, here) })
    }

    /// Selects what is worth copying to the other pane (missing there, newer here, or not the same), as Total Commander's compare
    /// does: Shift+F5 then copies it over. Nothing changes while a listing is still being read.
    pub(crate) fn select_compare_differences(&mut self, cx: &mut Context<Self>) {
        let Some(marks) = self.compare_marks(cx) else { return };
        self.selected = self.visible.iter().copied().filter(|&ei| self.compare_mark_of(&marks, ei).is_some_and(Mark::worth_copying)).collect();
        self.focus_walk = false;
        cx.notify();
    }
}

/// "İçerikleri de karşılaştır": the files of the same name, size and time in both panes are read and compared byte by byte, as a
/// Status Center job. Those that differ are marked and selected when it ends. `first` is the tab's left (or top) pane.
pub(crate) fn check_contents(first: &Entity<FolderView>, second: &Entity<FolderView>, window: &mut Window, cx: &mut App) {
    let (l, r) = (first.read(cx), second.read(cx));
    let Some(checks) = l.compare.as_ref().map(|c| c.checks.clone()) else { return };
    let (Some(left_dir), Some(right_dir)) = (l.compared_folder().map(Path::to_path_buf), r.compared_folder().map(Path::to_path_buf)) else { return };
    if l.loading || r.loading {
        return;
    }
    let pairs = {
        let none = ContentChecks::new();
        let shared = checks.borrow();
        let known = shared.for_folders(&left_dir, &right_dir).unwrap_or(&none);
        let li: Vec<Item> = l.entries.iter().map(Item::of).collect();
        let ri: Vec<Item> = r.entries.iter().map(Item::of).collect();
        panecompare::content_pairs(&li, &ri, known)
    };
    if pairs.is_empty() {
        crate::prompt::show(
            t!("Okunacak dosya yok"),
            Some(t!("İki panelde adı, boyutu ve tarihi aynı olan dosyaların hepsi zaten karşılaştırıldı ya da böyle dosya yok.").to_string()),
            None,
            vec![crate::prompt::Button::new(t!("Tamam"), crate::prompt::Kind::Primary, |_, _, _| Ok(()))],
            window,
            cx,
        );
        return;
    }
    let total_bytes: u64 = pairs.iter().map(|p| p.size).sum();
    let count = pairs.len();
    let answers: Arc<Mutex<Vec<(String, ContentCheck)>>> = Arc::default();
    let found = answers.clone();
    let (dirs_for_done, views) = ((left_dir.clone(), right_dir.clone()), (first.downgrade(), second.downgrade()));
    let id_cell = Rc::new(std::cell::Cell::new(0u64));
    let id_for_done = id_cell.clone();
    let title = format!("{} {}", t!("İçerikler karşılaştırılıyor:"), rf_core::history::display_name(&left_dir));
    let id = crate::status_center::start_with_id(
        cx,
        title,
        move |t| {
            let cancelled = || t.cancel.load(Ordering::Relaxed);
            let mut read = 0u64;
            let mut failed: Vec<(String, String)> = Vec::new();
            t.bytes.set(0, total_bytes);
            for (i, pair) in pairs.iter().enumerate() {
                (t.on_progress)(count as u32, i as u32, Some(pair.left_name.clone()));
                let progress = &mut |n: u64| {
                    read += n;
                    t.bytes.set(read, total_bytes);
                };
                match panecompare::same_content(&left_dir.join(&pair.left_name), &right_dir.join(&pair.right_name), progress, &cancelled) {
                    Ok(Some(same)) => found.lock().unwrap().push((pair.key.clone(), pair.checked(same))),
                    // (what was read before the cancel is kept: it is still true)
                    Ok(None) => return Ok(false),
                    Err(e) => failed.push((pair.left_name.clone(), e.to_string())),
                }
            }
            if let Some((name, why)) = failed.first() {
                for (n, e) in &failed {
                    log::warn!("pane compare: {n}: {e}");
                }
                let n = crate::organizer::plural(failed.len(), t!("1 dosya okunamadı"), t!("{n} dosya okunamadı"));
                anyhow::bail!("{n} · {name}: {why}");
            }
            Ok(true)
        },
        Some(Box::new(move |_ok, cx| {
            let answers = std::mem::take(&mut *answers.lock().unwrap());
            let differ = answers.iter().filter(|(_, c)| !c.same).count();
            let read = answers.len();
            checks.borrow_mut().add(dirs_for_done.0, dirs_for_done.1, answers);
            for v in [&views.0, &views.1] {
                let _ = v.update(cx, |v, cx| v.select_compare_differences(cx));
            }
            let words = format!(
                "{} · {}",
                crate::organizer::plural(read, t!("1 dosya okundu"), t!("{n} dosya okundu")),
                crate::organizer::plural(differ, t!("içeriği farklı 1 dosya"), t!("içeriği farklı {n} dosya"))
            );
            crate::status_center::set_result(cx, id_for_done.get(), Some(words), None);
        })),
    );
    id_cell.set(id);
}
