//! Synchronizing the folders of the two panes: the plan of what to copy and what to send to the Recycle Bin, made by walking both
//! folders and the folders inside them. Nothing is changed here; the plan is shown first and applied by the caller.
//!
//! Three ways:
//! - [`Mode::Mirror`]: the target becomes a copy of the source. What differs is copied over, what the source lacks goes to the
//!   Recycle Bin.
//! - [`Mode::Update`]: what the target lacks, and the files that are newer in the source, are copied. Nothing goes away.
//! - [`Mode::TwoWay`]: each side gets what it lacks and the newer of two files. Two files that differ without one being newer
//!   (same time, another size or other contents), or a file facing a folder, are a [`Clash`]: they are listed and left alone.
//!
//! Items match by name as in [`crate::panecompare`] (the same [`name_key`] and time slack). Links (symbolic links, junctions)
//! are never followed nor copied: they are listed. A folder that cannot be read on either side is left out with what is in it,
//! so that a folder which could not be listed never passes for an empty one (a mirror would send the other side's whole folder
//! to the Recycle Bin).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::panecompare::{TIME_SLACK_MS, name_key};

/// How the two folders are made alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Mirror,
    Update,
    TwoWay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
    pub mode: Mode,
    /// Mirror and Update: the left folder is the source and the right one the target (the other way round when false).
    /// Two-way synchronizing has no source.
    pub to_right: bool,
    /// Read the files of the same size and time to tell whether their contents are the same.
    pub contents: bool,
}

/// One item of a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// Unix time in milliseconds; 0 = unknown.
    pub modified_ms: i64,
    /// A symbolic link or a junction.
    pub link: bool,
}

impl Node {
    pub fn of(e: &crate::Entry) -> Self {
        Node { name: e.name.to_string(), dir: e.is_dir(), size: e.size, modified_ms: e.modified_ms, link: e.link }
    }
}

/// What the plan reads the disk with.
pub trait Disk {
    /// The items of `dir`.
    fn list(&self, dir: &Path) -> io::Result<Vec<Node>>;
    /// Whether two files have the same contents; `None` when `cancelled` said yes.
    fn same(&self, a: &Path, b: &Path, cancelled: &dyn Fn() -> bool) -> io::Result<Option<bool>>;
    /// Called for every folder read (to show the plan's progress).
    fn seen(&self, _dir: &Path) {}
}

/// The plain disk.
pub struct StdDisk;

impl Disk for StdDisk {
    fn list(&self, dir: &Path) -> io::Result<Vec<Node>> {
        let mut v = Vec::new();
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            // (the entry's own facts: a link is not followed)
            let md = e.metadata()?;
            let link = md.file_type().is_symlink();
            let modified_ms = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
            v.push(Node { name: e.file_name().to_string_lossy().into_owned(), dir: md.is_dir(), size: if md.is_dir() { 0 } else { md.len() }, modified_ms, link });
        }
        Ok(v)
    }

    fn same(&self, a: &Path, b: &Path, cancelled: &dyn Fn() -> bool) -> io::Result<Option<bool>> {
        crate::panecompare::same_content(a, b, &mut |_| {}, cancelled)
    }
}

/// What a step does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// Copies the item where the target has nothing of its name.
    Copy,
    /// Sends the target's item to the Recycle Bin, then copies the source's over.
    Replace,
    /// Sends the target's item to the Recycle Bin (a mirror's target has it, the source does not).
    Recycle,
}

/// Why a step is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Why {
    /// The target has no item of that name.
    Missing,
    /// The source's file is newer.
    Newer,
    /// The source's file is older (a mirror copies it all the same).
    Older,
    /// Same time, another size.
    Differs,
    /// Same size and time, other contents.
    ContentDiffers,
    /// A file on one side, a folder on the other.
    FileAndFolder,
    /// The source has no item of that name (mirror).
    Extra,
}

/// The facts of an item that a step changes, as the plan found them: applying the plan can tell the item changed since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub dir: bool,
    pub size: u64,
    pub modified_ms: i64,
}

impl Facts {
    pub fn of(n: &Node) -> Self {
        Facts { dir: n.dir, size: n.size, modified_ms: n.modified_ms }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub op: Op,
    pub why: Why,
    /// The step writes to the right folder (copies from left to right, or recycles a right item).
    pub to_right: bool,
    /// The item's path below the left folder and below the right one. On the side that lacks it, the path it gets there: the
    /// folders above it keep that side's names ("Photos" on the left may be "photos" on the right).
    pub left: PathBuf,
    pub right: PathBuf,
    /// The copied item is a folder (Recycle: the recycled item is).
    pub dir: bool,
    /// Bytes and files the step copies (a folder: all its files); Recycle: those it sends to the Recycle Bin.
    pub bytes: u64,
    pub files: u64,
    /// The target's item that goes to the Recycle Bin (Replace, Recycle).
    pub target: Option<Facts>,
}

impl Step {
    /// The item's path below the folder the step writes to.
    pub fn target_rel(&self) -> &Path {
        if self.to_right { &self.right } else { &self.left }
    }

    /// The item's path below the folder the step copies from (Recycle: below the target).
    pub fn source_rel(&self) -> &Path {
        match (self.op, self.to_right) {
            (Op::Recycle, _) => self.target_rel(),
            (_, true) => &self.left,
            (_, false) => &self.right,
        }
    }

    /// The item to copy and the place it goes to, `left` and `right` being the two folders (Recycle: the item that goes, twice).
    pub fn paths(&self, left: &Path, right: &Path) -> (PathBuf, PathBuf) {
        let (l, r) = (left.join(&self.left), right.join(&self.right));
        match (self.op, self.to_right) {
            (Op::Recycle, true) => (r.clone(), r),
            (Op::Recycle, false) => (l.clone(), l),
            (_, true) => (l, r),
            (_, false) => (r, l),
        }
    }

    /// Whether the step still does what the preview said, given the items as they are now (`None`: not there): the item to copy is
    /// there and of the same kind, and the target is as the plan found it: nothing for a copy, the same file (size and time) or
    /// still a folder for the rest. Something changed since the preview is left alone rather than overwritten or recycled.
    pub fn still_holds(&self, source: Option<Facts>, target: Option<Facts>) -> bool {
        let source_ok = self.op == Op::Recycle || source.is_some_and(|s| s.dir == self.dir);
        let target_ok = match (self.target, target) {
            (None, None) => true,
            (Some(was), Some(now)) => was.dir == now.dir && (was.dir || (was.size == now.size && was.modified_ms == now.modified_ms)),
            _ => false,
        };
        source_ok && target_ok
    }
}

/// The copies of `steps` by the folder they go into: (that folder, the items copied into it), `left` and `right` being the two
/// folders. One copy per folder lets the copy engine work on many files at once.
pub fn copy_groups<'a>(steps: impl IntoIterator<Item = &'a Step>, left: &Path, right: &Path) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for s in steps.into_iter().filter(|s| s.op != Op::Recycle) {
        let (from, to) = s.paths(left, right);
        if let Some(dir) = to.parent() {
            groups.entry(dir.to_path_buf()).or_default().push(from);
        }
    }
    groups.into_iter().collect()
}

/// Why two items of the same name are left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClashWhy {
    /// Same time, another size: neither is newer.
    OtherSize,
    /// Same size and time, other contents.
    OtherContents,
    /// A file on one side, a folder on the other.
    FileAndFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    pub left: PathBuf,
    pub right: PathBuf,
    pub why: ClashWhy,
    /// The left item is a folder (the right one is a file then), and the other way round.
    pub left_dir: bool,
    pub right_dir: bool,
}

/// A folder or a file the plan could not read, with the error's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub right: bool,
    pub rel: PathBuf,
    pub error: String,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub clashes: Vec<Clash>,
    pub unreadable: Vec<Unreadable>,
    /// Links met (below the left folder, or the right one when only it has the item); left alone.
    pub links: Vec<PathBuf>,
    /// Files that are the same on both sides.
    pub same: usize,
    /// Update: files that are newer in the target, so stay.
    pub kept: usize,
    /// The walk was stopped: the plan is not whole.
    pub cancelled: bool,
}

/// What a set of steps copies and recycles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub to_right_files: u64,
    pub to_right_bytes: u64,
    pub to_left_files: u64,
    pub to_left_bytes: u64,
    /// Items sent to the Recycle Bin (by Recycle and Replace).
    pub recycled: u64,
}

impl Totals {
    pub fn of<'a>(steps: impl IntoIterator<Item = &'a Step>) -> Self {
        let mut t = Totals::default();
        for s in steps {
            if s.op != Op::Copy {
                t.recycled += 1;
            }
            match (s.op, s.to_right) {
                (Op::Recycle, _) => {}
                (_, true) => {
                    t.to_right_files += s.files;
                    t.to_right_bytes += s.bytes;
                }
                (_, false) => {
                    t.to_left_files += s.files;
                    t.to_left_bytes += s.bytes;
                }
            }
        }
        t
    }
}

/// Why two folders cannot be synchronized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Both panes show the same folder.
    SameFolder,
    /// One folder is inside the other: copying into it would copy it again and again.
    Nested,
}

/// Whether `left` and `right` can be synchronized (names compared as Windows does, without regard to case).
pub fn refusal(left: &Path, right: &Path) -> Option<Refusal> {
    let parts = |p: &Path| -> Vec<String> { p.components().map(|c| name_key(&c.as_os_str().to_string_lossy())).filter(|c| c != "\\" && c != "/").collect() };
    let (l, r) = (parts(left), parts(right));
    if l == r {
        return Some(Refusal::SameFolder);
    }
    let n = l.len().min(r.len());
    (l[..n] == r[..n]).then_some(Refusal::Nested)
}

/// Makes the plan that synchronizes `left` and `right` (see the module's text). `cancelled` is asked as the walk goes.
pub fn plan(left: &Path, right: &Path, opts: Options, disk: &dyn Disk, cancelled: &dyn Fn() -> bool) -> Plan {
    let mut w = Walk { roots: [left, right], opts, disk, cancelled, plan: Plan::default() };
    w.folder(Path::new(""), Path::new(""));
    w.plan
}

struct Walk<'a> {
    /// [left, right].
    roots: [&'a Path; 2],
    opts: Options,
    disk: &'a dyn Disk,
    cancelled: &'a dyn Fn() -> bool,
    plan: Plan,
}

impl Walk<'_> {
    fn stop(&mut self) -> bool {
        if !self.plan.cancelled && (self.cancelled)() {
            self.plan.cancelled = true;
        }
        self.plan.cancelled
    }

    fn list(&mut self, right: bool, rel: &Path) -> Option<Vec<Node>> {
        let dir = self.roots[right as usize].join(rel);
        self.disk.seen(&dir);
        match self.disk.list(&dir) {
            Ok(v) => Some(v),
            Err(e) => {
                self.plan.unreadable.push(Unreadable { right, rel: rel.to_path_buf(), error: e.to_string() });
                None
            }
        }
    }

    /// One folder that both sides have: `lrel` below the left folder, `rrel` below the right one.
    fn folder(&mut self, lrel: &Path, rrel: &Path) {
        if self.stop() {
            return;
        }
        // (both are read before anything is planned: a side that cannot be read must not pass for an empty one)
        let Some(l) = self.list(false, lrel) else { return };
        let Some(r) = self.list(true, rrel) else { return };
        let mut by_key: BTreeMap<String, (Option<Node>, Option<Node>)> = BTreeMap::new();
        for n in l {
            let key = name_key(&n.name);
            by_key.entry(key).or_default().0 = Some(n);
        }
        for n in r {
            let key = name_key(&n.name);
            by_key.entry(key).or_default().1 = Some(n);
        }
        for (_, pair) in by_key {
            if self.stop() {
                return;
            }
            match pair {
                (Some(l), None) => self.lone(&l, false, &lrel.join(&l.name), &rrel.join(&l.name)),
                (None, Some(r)) => self.lone(&r, true, &lrel.join(&r.name), &rrel.join(&r.name)),
                (Some(l), Some(r)) => self.pair(&l, &r, &lrel.join(&l.name), &rrel.join(&r.name)),
                (None, None) => {}
            }
        }
    }

    /// The side the items are copied from, for Mirror and Update (true: right).
    fn source_is_right(&self) -> bool {
        !self.opts.to_right
    }

    /// An item only one side has (`on_right`).
    fn lone(&mut self, n: &Node, on_right: bool, lrel: &Path, rrel: &Path) {
        if n.link {
            self.plan.links.push(if on_right { rrel } else { lrel }.to_path_buf());
            return;
        }
        let copy = match self.opts.mode {
            Mode::TwoWay => true,
            Mode::Mirror | Mode::Update => on_right == self.source_is_right(),
        };
        if copy {
            let (bytes, files) = self.measure(n, on_right, if on_right { rrel } else { lrel });
            self.push(Op::Copy, Why::Missing, !on_right, lrel, rrel, n.dir, bytes, files, None);
        } else if self.opts.mode == Mode::Mirror {
            let (bytes, files) = self.measure(n, on_right, if on_right { rrel } else { lrel });
            self.push(Op::Recycle, Why::Extra, on_right, lrel, rrel, n.dir, bytes, files, Some(Facts::of(n)));
        }
    }

    /// Two items of the same name.
    fn pair(&mut self, l: &Node, r: &Node, lrel: &Path, rrel: &Path) {
        if l.link || r.link {
            self.plan.links.push(if l.link { lrel } else { rrel }.to_path_buf());
            return;
        }
        if l.dir && r.dir {
            self.folder(lrel, rrel);
            return;
        }
        // which side is newer (Some(true): the right one), or why they differ without one being newer
        let verdict: Result<Option<bool>, ClashWhy> = if l.dir != r.dir {
            Err(ClashWhy::FileAndFolder)
        } else {
            // (an unknown time says nothing, as in the comparison: only the size is looked at then)
            let gap = if l.modified_ms != 0 && r.modified_ms != 0 { l.modified_ms - r.modified_ms } else { 0 };
            if gap > TIME_SLACK_MS {
                Ok(Some(false))
            } else if gap < -TIME_SLACK_MS {
                Ok(Some(true))
            } else if l.size != r.size {
                Err(ClashWhy::OtherSize)
            } else if self.opts.contents && l.size > 0 {
                let (a, b) = (self.roots[0].join(lrel), self.roots[1].join(rrel));
                match self.disk.same(&a, &b, self.cancelled) {
                    Ok(Some(true)) => Ok(None),
                    Ok(Some(false)) => Err(ClashWhy::OtherContents),
                    Ok(None) => {
                        self.plan.cancelled = true;
                        return;
                    }
                    Err(e) => {
                        self.plan.unreadable.push(Unreadable { right: false, rel: lrel.to_path_buf(), error: e.to_string() });
                        return;
                    }
                }
            } else {
                Ok(None)
            }
        };
        let from_right = match (self.opts.mode, verdict) {
            (_, Ok(None)) => {
                self.plan.same += 1;
                return;
            }
            (Mode::TwoWay, Ok(Some(newer_right))) => newer_right,
            (Mode::Update, Ok(Some(newer_right))) => {
                if newer_right != self.source_is_right() {
                    self.plan.kept += 1;
                    return;
                }
                newer_right
            }
            (Mode::Mirror, _) => self.source_is_right(),
            (Mode::Update | Mode::TwoWay, Err(why)) => {
                self.plan.clashes.push(Clash { left: lrel.to_path_buf(), right: rrel.to_path_buf(), why, left_dir: l.dir, right_dir: r.dir });
                return;
            }
        };
        let why = match verdict {
            Ok(Some(newer_right)) if newer_right == from_right => Why::Newer,
            Ok(_) => Why::Older,
            Err(ClashWhy::OtherSize) => Why::Differs,
            Err(ClashWhy::OtherContents) => Why::ContentDiffers,
            Err(ClashWhy::FileAndFolder) => Why::FileAndFolder,
        };
        let (src, dst) = if from_right { (r, l) } else { (l, r) };
        let (bytes, files) = self.measure(src, from_right, if from_right { rrel } else { lrel });
        self.push(Op::Replace, why, !from_right, lrel, rrel, src.dir, bytes, files, Some(Facts::of(dst)));
    }

    #[allow(clippy::too_many_arguments)]
    fn push(&mut self, op: Op, why: Why, to_right: bool, lrel: &Path, rrel: &Path, dir: bool, bytes: u64, files: u64, target: Option<Facts>) {
        self.plan.steps.push(Step { op, why, to_right, left: lrel.to_path_buf(), right: rrel.to_path_buf(), dir, bytes, files, target });
    }

    /// The bytes and files of an item: a folder's are those of all the files below it.
    fn measure(&mut self, n: &Node, on_right: bool, rel: &Path) -> (u64, u64) {
        if !n.dir {
            return (n.size, 1);
        }
        let (mut bytes, mut files) = (0, 0);
        let mut todo = vec![rel.to_path_buf()];
        while let Some(dir) = todo.pop() {
            if self.stop() {
                break;
            }
            let Some(items) = self.list(on_right, &dir) else { continue };
            for i in items {
                if i.dir && !i.link {
                    todo.push(dir.join(&i.name));
                } else {
                    bytes += i.size;
                    files += 1;
                }
            }
        }
        (bytes, files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::HashMap;

    const NEW: i64 = 1_700_000_100_000;
    const OLD: i64 = 1_700_000_000_000;

    /// A disk in memory: folders by path ("L", "L/sub"), with their items; file contents by path.
    #[derive(Default)]
    struct Fake {
        dirs: HashMap<PathBuf, Vec<Node>>,
        contents: HashMap<PathBuf, &'static str>,
        broken: Vec<PathBuf>,
    }

    impl Fake {
        fn dir(&mut self, path: &str, items: &[Node]) -> &mut Self {
            self.dirs.insert(PathBuf::from(path), items.to_vec());
            self
        }
    }

    impl Disk for Fake {
        fn list(&self, dir: &Path) -> io::Result<Vec<Node>> {
            if self.broken.iter().any(|b| b == dir) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
            }
            self.dirs.get(dir).cloned().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "gone"))
        }
        fn same(&self, a: &Path, b: &Path, _: &dyn Fn() -> bool) -> io::Result<Option<bool>> {
            Ok(Some(self.contents.get(a) == self.contents.get(b)))
        }
    }

    fn file(name: &str, size: u64, ms: i64) -> Node {
        Node { name: name.into(), dir: false, size, modified_ms: ms, link: false }
    }
    fn folder(name: &str) -> Node {
        Node { name: name.into(), dir: true, size: 0, modified_ms: OLD, link: false }
    }

    fn opts(mode: Mode) -> Options {
        Options { mode, to_right: true, contents: false }
    }

    fn run(fake: &Fake, o: Options) -> Plan {
        plan(Path::new("L"), Path::new("R"), o, fake, &|| false)
    }

    /// (op, why, to_right, path below the target) of each step.
    fn brief(p: &Plan) -> Vec<(Op, Why, bool, String)> {
        p.steps.iter().map(|s| (s.op, s.why, s.to_right, s.target_rel().to_string_lossy().replace('\\', "/"))).collect()
    }

    fn sample() -> Fake {
        let mut f = Fake::default();
        f.dir("L", &[file("a.txt", 5, NEW), file("b.txt", 3, OLD), file("old.txt", 1, OLD), folder("sub"), file("same.txt", 2, OLD)])
            .dir("L/sub", &[file("c.txt", 1, OLD)])
            .dir("R", &[file("a.txt", 4, OLD), file("x.txt", 9, OLD), file("old.txt", 1, NEW), folder("sub"), file("same.txt", 2, OLD)])
            .dir("R/sub", &[file("c.txt", 1, OLD), file("d.txt", 7, OLD)]);
        f
    }

    #[test]
    fn mirror_copies_what_differs_and_recycles_what_the_source_lacks() {
        let p = run(&sample(), opts(Mode::Mirror));
        assert_eq!(
            brief(&p),
            vec![
                (Op::Replace, Why::Newer, true, "a.txt".into()),
                (Op::Copy, Why::Missing, true, "b.txt".into()),
                (Op::Replace, Why::Older, true, "old.txt".into()),
                (Op::Recycle, Why::Extra, true, "sub/d.txt".into()),
                (Op::Recycle, Why::Extra, true, "x.txt".into()),
            ]
        );
        assert_eq!(p.same, 2);
        assert_eq!(p.steps[0].target, Some(Facts { dir: false, size: 4, modified_ms: OLD }));
        let t = Totals::of(&p.steps);
        assert_eq!((t.to_right_files, t.to_right_bytes, t.to_left_files, t.recycled), (3, 9, 0, 4));
    }

    #[test]
    fn mirror_to_the_left_takes_the_right_folder_as_source() {
        let p = run(&sample(), Options { to_right: false, ..opts(Mode::Mirror) });
        assert_eq!(
            brief(&p),
            vec![
                (Op::Replace, Why::Older, false, "a.txt".into()),
                (Op::Recycle, Why::Extra, false, "b.txt".into()),
                (Op::Replace, Why::Newer, false, "old.txt".into()),
                (Op::Copy, Why::Missing, false, "sub/d.txt".into()),
                (Op::Copy, Why::Missing, false, "x.txt".into()),
            ]
        );
    }

    #[test]
    fn update_copies_only_what_is_missing_or_newer() {
        let p = run(&sample(), opts(Mode::Update));
        assert_eq!(brief(&p), vec![(Op::Replace, Why::Newer, true, "a.txt".into()), (Op::Copy, Why::Missing, true, "b.txt".into())]);
        assert_eq!(p.kept, 1);
        assert!(p.clashes.is_empty());
    }

    #[test]
    fn two_way_copies_both_ways_and_lists_what_it_cannot_decide() {
        let mut f = sample();
        f.dir("L", &[file("a.txt", 5, NEW), file("b.txt", 3, OLD), file("old.txt", 1, OLD), folder("sub"), file("same.txt", 2, OLD), file("size.txt", 2, OLD), folder("both")])
            .dir("R", &[file("a.txt", 4, OLD), file("x.txt", 9, OLD), file("old.txt", 1, NEW), folder("sub"), file("same.txt", 2, OLD), file("size.txt", 3, OLD), file("both", 1, OLD)]);
        let p = run(&f, opts(Mode::TwoWay));
        assert_eq!(
            brief(&p),
            vec![
                (Op::Replace, Why::Newer, true, "a.txt".into()),
                (Op::Copy, Why::Missing, true, "b.txt".into()),
                (Op::Replace, Why::Newer, false, "old.txt".into()),
                (Op::Copy, Why::Missing, false, "sub/d.txt".into()),
                (Op::Copy, Why::Missing, false, "x.txt".into()),
            ]
        );
        let clashes: Vec<_> = p.clashes.iter().map(|c| (c.left.to_string_lossy().into_owned(), c.why)).collect();
        assert_eq!(clashes, vec![("both".to_string(), ClashWhy::FileAndFolder), ("size.txt".to_string(), ClashWhy::OtherSize)]);
    }

    #[test]
    fn a_folder_the_target_lacks_is_one_step_with_all_its_files() {
        let mut f = Fake::default();
        f.dir("L", &[folder("new")]).dir("L/new", &[file("a", 10, OLD), folder("in")]).dir("L/new/in", &[file("b", 5, OLD), file("c", 1, OLD)]).dir("R", &[]);
        let p = run(&f, opts(Mode::Update));
        assert_eq!(p.steps.len(), 1);
        let s = &p.steps[0];
        assert_eq!((s.op, s.dir, s.bytes, s.files), (Op::Copy, true, 16, 3));
        assert_eq!(s.right, Path::new("new"));
    }

    #[test]
    fn the_contents_are_read_only_when_asked() {
        let mut f = Fake::default();
        f.dir("L", &[file("a", 3, OLD), file("e", 0, OLD)]).dir("R", &[file("a", 3, OLD), file("e", 0, OLD)]);
        f.contents.insert(PathBuf::from("L").join("a"), "abc");
        f.contents.insert(PathBuf::from("R").join("a"), "abd");
        assert_eq!(run(&f, opts(Mode::Mirror)).same, 2);
        let p = run(&f, Options { contents: true, ..opts(Mode::Mirror) });
        assert_eq!(brief(&p), vec![(Op::Replace, Why::ContentDiffers, true, "a".into())]);
        assert_eq!(p.same, 1);
        let p = run(&f, Options { contents: true, ..opts(Mode::TwoWay) });
        assert_eq!(p.clashes.len(), 1);
        assert_eq!(p.clashes[0].why, ClashWhy::OtherContents);
    }

    #[test]
    fn a_folder_that_cannot_be_read_is_left_out_not_taken_for_empty() {
        let mut f = sample();
        f.broken.push(PathBuf::from("L").join("sub"));
        let p = run(&f, opts(Mode::Mirror));
        // R/sub/d.txt is not recycled: the left "sub" was not read
        assert!(p.steps.iter().all(|s| !s.right.starts_with("sub")));
        assert_eq!(p.unreadable.len(), 1);
        assert_eq!((p.unreadable[0].right, p.unreadable[0].rel.as_path()), (false, Path::new("sub")));
    }

    #[test]
    fn links_are_listed_and_left_alone() {
        let mut f = Fake::default();
        let mut link = folder("j");
        link.link = true;
        f.dir("L", &[link.clone(), file("a", 1, OLD)]).dir("R", &[file("a", 1, OLD)]);
        let p = run(&f, opts(Mode::Mirror));
        assert!(p.steps.is_empty());
        assert_eq!(p.links, vec![PathBuf::from("j")]);
    }

    #[test]
    fn names_meet_without_regard_to_case_and_keep_each_sides_spelling() {
        let mut f = Fake::default();
        f.dir("L", &[folder("Photos")]).dir("L/Photos", &[file("A.jpg", 2, NEW)]).dir("R", &[folder("photos")]).dir("R/photos", &[file("a.JPG", 1, OLD)]);
        let p = run(&f, opts(Mode::Mirror));
        assert_eq!(p.steps.len(), 1);
        assert_eq!(p.steps[0].left, Path::new("Photos").join("A.jpg"));
        assert_eq!(p.steps[0].right, Path::new("photos").join("a.JPG"));
    }

    #[test]
    fn a_time_within_the_slack_or_unknown_is_not_newer() {
        let mut f = Fake::default();
        f.dir("L", &[file("fat", 1, OLD + 2_000), file("unknown", 1, 0)]).dir("R", &[file("fat", 1, OLD), file("unknown", 1, NEW)]);
        let p = run(&f, opts(Mode::TwoWay));
        assert!(p.steps.is_empty());
        assert_eq!(p.same, 2);
    }

    #[test]
    fn a_cancelled_walk_says_so() {
        let calls = Cell::new(0);
        let p = plan(Path::new("L"), Path::new("R"), opts(Mode::Mirror), &sample(), &|| {
            calls.set(calls.get() + 1);
            calls.get() > 3
        });
        assert!(p.cancelled);
    }

    #[test]
    fn the_same_folder_or_one_inside_the_other_is_refused() {
        assert_eq!(refusal(Path::new("C:/Data"), Path::new("c:/data")), Some(Refusal::SameFolder));
        assert_eq!(refusal(Path::new("C:/Data"), Path::new("C:/data/Sub")), Some(Refusal::Nested));
        assert_eq!(refusal(Path::new("C:/Data/Sub"), Path::new("C:/Data")), Some(Refusal::Nested));
        assert_eq!(refusal(Path::new("C:/Data"), Path::new("C:/Data2")), None);
        assert_eq!(refusal(Path::new("C:/Data/a"), Path::new("D:/Data/a")), None);
    }

    #[test]
    fn a_step_knows_what_it_copies_where() {
        let p = run(&sample(), opts(Mode::TwoWay));
        let (l, r) = (Path::new("L"), Path::new("R"));
        // a.txt: left to right; old.txt: right to left
        assert_eq!(p.steps[0].paths(l, r), (PathBuf::from("L").join("a.txt"), PathBuf::from("R").join("a.txt")));
        assert_eq!(p.steps[2].paths(l, r), (PathBuf::from("R").join("old.txt"), PathBuf::from("L").join("old.txt")));
        let m = run(&sample(), opts(Mode::Mirror));
        let x = m.steps.iter().find(|s| s.op == Op::Recycle && s.right.ends_with("x.txt")).unwrap();
        assert_eq!(x.paths(l, r), (PathBuf::from("R").join("x.txt"), PathBuf::from("R").join("x.txt")));
        let groups = copy_groups(&p.steps, l, r);
        assert_eq!(
            groups,
            vec![
                (PathBuf::from("L"), vec![PathBuf::from("R").join("old.txt"), PathBuf::from("R").join("x.txt")]),
                (PathBuf::from("L").join("sub"), vec![PathBuf::from("R").join("sub").join("d.txt")]),
                (PathBuf::from("R"), vec![PathBuf::from("L").join("a.txt"), PathBuf::from("L").join("b.txt")]),
            ]
        );
    }

    #[test]
    fn a_step_whose_items_changed_since_the_plan_no_longer_holds() {
        let p = run(&sample(), opts(Mode::Mirror));
        let replace = &p.steps[0];
        let copy = &p.steps[1];
        let src = Some(Facts { dir: false, size: 5, modified_ms: NEW });
        let target_then = replace.target;
        assert!(replace.still_holds(src, target_then));
        assert!(!replace.still_holds(src, Some(Facts { dir: false, size: 4, modified_ms: NEW + 60_000 })), "the target was edited");
        assert!(!replace.still_holds(src, None), "the target is gone");
        assert!(!replace.still_holds(None, target_then), "the source is gone");
        assert!(copy.still_holds(Some(Facts { dir: false, size: 3, modified_ms: OLD }), None));
        assert!(!copy.still_holds(Some(Facts { dir: false, size: 3, modified_ms: OLD }), Some(Facts { dir: false, size: 1, modified_ms: OLD })), "the target has one now");
        let recycle = p.steps.iter().find(|s| s.op == Op::Recycle).unwrap();
        assert!(recycle.still_holds(None, recycle.target));
    }

    #[test]
    fn the_plain_disk_lists_a_real_folder() {
        let root = std::env::temp_dir().join(format!("rf-panesync-{}", std::process::id()));
        let (l, r) = (root.join("l"), root.join("r"));
        std::fs::create_dir_all(l.join("in")).unwrap();
        std::fs::create_dir_all(&r).unwrap();
        std::fs::write(l.join("in").join("f.txt"), "hello").unwrap();
        let p = plan(&l, &r, opts(Mode::Mirror), &StdDisk, &|| false);
        assert_eq!(p.steps.len(), 1);
        assert_eq!((p.steps[0].op, p.steps[0].dir, p.steps[0].bytes, p.steps[0].files), (Op::Copy, true, 5, 1));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
