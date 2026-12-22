//! The right-click menu as the user arranged it: the order of its commands, which of them show, lines, and submenus of their own.
//!
//! `ctx_menu` makes the menu's rows as it always did, and [`arrange`] puts them in the user's order as a last step. A row is known
//! by its name ([`Known::labels`]), as `ctx_menu::own_access_keys` knows it: the code that makes the menu then needs no ids, and a
//! change there stays a change there. A test reads that code and fails when a command of it is missing here.
//!
//! The commands of other programs (7-Zip, an editor) come from Windows a moment after the menu opens. One the user placed has a row
//! that waits, greyed, so that the menu does not move under the pointer when they come ([`take_programs`], [`fill`]).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use crate::fluent_menu::{Item, MenuIcon, Pending, Sub};
use crate::quick_commands::QuickCommand;
use crate::settings::{MenuPrefs, MenuRow, RowShow};
use gpui_kit::assets::IconName as L;

/// Which of the two menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// Files and folders.
    Items,
    /// The empty space of a folder.
    Background,
}

/// The id of a line between commands.
pub const LINE: &str = "-";
/// The id of a submenu of the user's own.
pub const SUBMENU: &str = "submenu";
/// "Show more options": its rows come late and join the first level of the menu, so it stays out of submenus.
pub const MORE: &str = "more";

/// What the id of a program's command begins with; its plain name follows (`ctx_menu::command_key`), the same for every file.
const PROGRAM: &str = "program:";
/// What the id of an action of the user's own begins with; a number follows.
const ACTION: &str = "action:";
/// Stands where a shortcut would in a row that waits for its command, and tells it from the others.
const WAITING: &str = "…";

/// How a command's row is named.
enum Label {
    /// The Turkish text of a `t!`.
    Text(&'static str),
    /// The Turkish text the name begins with ("Undo: Delete").
    Start(&'static str),
    /// The same in every language. ("Git" is also Turkish for "Go", which `t!` would give.)
    Same(&'static str),
}
use Label::{Same, Start, Text};

pub struct Known {
    pub id: &'static str,
    /// The first one names the command in Settings.
    labels: &'static [Label],
    /// Shown with Shift only until the user says otherwise, as in the built-in menu.
    seldom: bool,
    /// Its switch under "Context menu options" ([`SWITCHES`]). One switch can be for several commands.
    switch: Option<&'static str>,
}

type Get = fn(&MenuPrefs) -> bool;
type Set = fn(&mut MenuPrefs, bool);

macro_rules! switches {
    ($($name:ident),* $(,)?) => { &[$((stringify!($name), |m| m.$name, |m, on| m.$name = on)),*] };
}

/// The switches of "Context menu options": their name in `MenuPrefs`, how each is read and how it is set.
const SWITCHES: &[(&str, Get, Set)] = switches![
    open, open_in_new_tab, open_in_background_tab, open_in_new_window, copy_path, create_shortcut, pin, compress, convert, tags, select,
    shelf, terminal, send_to, print, move_to, git_menu, properties, refresh, show_hidden,
];

const fn row(id: &'static str, labels: &'static [Label]) -> Known {
    Known { id, labels, seldom: false, switch: None }
}
const fn seldom(id: &'static str, labels: &'static [Label]) -> Known {
    Known { id, labels, seldom: true, switch: None }
}
const fn switched(id: &'static str, labels: &'static [Label], switch: &'static str) -> Known {
    Known { id, labels, seldom: false, switch: Some(switch) }
}
const fn line() -> Known {
    row(LINE, &[])
}

/// The menu of files and folders, in its built-in order.
const ITEMS: &[Known] = &[
    switched("open", &[Text("Aç")], "open"),
    row("open_location", &[Text("Dosya konumunu aç")]),
    switched("open_tab", &[Text("Yeni sekmede aç")], "open_in_new_tab"),
    switched("open_background_tab", &[Text("Yeni sekmede arka planda aç")], "open_in_background_tab"),
    row("run_as_admin", &[Text("Yönetici olarak çalıştır")]),
    row("install", &[Text("Kur"), Text("Onar"), Text("Programı kaldır")]),
    row("mount", &[Text("Bağla")]),
    row("rotate", &[Text("Sola döndür"), Text("Sağa döndür")]),
    row("wallpaper", &[Text("Masaüstü arka planı yap")]),
    row("install_font", &[Text("Yazı tipini yükle")]),
    switched("print", &[Text("Yazdır")], "print"),
    switched("extract", &[Text("Çıkar")], "compress"),
    switched("open_window", &[Text("Yeni pencerede aç")], "open_in_new_window"),
    row("open_other_pane", &[Text("Diğer panelde aç")]),
    row("open_with", &[Text("Şununla aç")]),
    row("paste", &[Text("Yapıştır")]),
    switched("send_to", &[Text("Gönder")], "send_to"),
    line(),
    switched("copy_path", &[Text("Öğe yolunu kopyala")], "copy_path"),
    switched("copy_name", &[Text("Adı kopyala")], "copy_path"),
    seldom("duplicate", &[Text("Çoğalt")]),
    seldom("lockers", &[Text("Kullanan programlar")]),
    seldom("delete_forever", &[Text("Kalıcı olarak sil")]),
    Known { id: "create_shortcut", labels: &[Text("Kısayol oluştur")], seldom: true, switch: Some("create_shortcut") },
    // (the built-in menu shows it without Shift when several items are selected, issue 3041: shown, so that nobody loses it)
    row("folder_with_selection", &[Text("Seçimle klasör oluştur")]),
    seldom("disk_usage", &[Text("Disk kullanımını göster")]),
    switched("pin", &[Text("Kenar çubuğuna sabitle")], "pin"),
    seldom("drive_place", &[Text("Sürücüler bölümüne ekle"), Text("Sürücüler bölümünden kaldır")]),
    row("add_to_group", &[Text("Gruba ekle")]),
    row("remove_from_group", &[Start("Gruptan kaldır")]),
    seldom("alias", &[Start("Takma ad ver"), Start("Takma adı düzenle")]),
    seldom("no_index", &[Text("Aramada dizine alma")]),
    row("flatten", &[Text("Klasörü düzleştir")]),
    line(),
    switched("compress", &[Text("Sıkıştır")], "compress"),
    switched("convert", &[Text("Dönüştür")], "convert"),
    row("hyperdownload", &[Text("HyperDownload ile indir")]),
    row("untag", &[Text("Etiketi kaldır")]),
    switched("tags", &[Text("Etiketler")], "tags"),
    switched("select", &[Text("Seç")], "select"),
    Known { id: "shelf", labels: &[Text("Rafa ekle")], seldom: true, switch: Some("shelf") },
    row("ferry", &[Text("Ferry ile gönder")]),
    row("bulk_rename", &[Text("Toplu yeniden adlandır…")]),
    switched("move_to", &[Text("Klasöre taşı")], "move_to"),
    row("copy_to_pane", &[Text("Diğer panele kopyala")]),
    line(),
    switched("terminal", &[Text("Terminalde aç")], "terminal"),
    row("inalterm", &[Text("inalterm'de aç")]),
    row("forget_recent", &[Text("Son kullanılanlardan kaldır")]),
    line(),
    row(MORE, &[Text("Diğer seçenekleri göster")]),
    switched("properties", &[Text("Özellikler")], "properties"),
];

/// The menu of a folder's empty space, in its built-in order.
const BACKGROUND: &[Known] = &[
    row("layout", &[Text("Sayfa düzeni")]),
    row("sort", &[Text("Sırala")]),
    row("group", &[Text("Gruplandır")]),
    switched("refresh", &[Text("Yenile")], "refresh"),
    switched("select", &[Text("Seç")], "select"),
    line(),
    row("undo", &[Start("Geri al")]),
    row("redo", &[Start("Yinele")]),
    row("new", &[Text("Yeni")]),
    row("paste_shortcut", &[Text("Kısayol yapıştır")]),
    row("download_link", &[Text("Bağlantıdan indir…")]),
    row("pin", &[Text("Kenar çubuğuna sabitle")]),
    row("copy_path", &[Text("Yolu kopyala")]),
    row("copy_name", &[Text("Adı kopyala")]),
    row("disk_usage", &[Text("Disk kullanımını göster")]),
    switched("show_hidden", &[Text("Gizli öğeleri göster")], "show_hidden"),
    line(),
    switched("terminal", &[Text("Terminalde aç")], "terminal"),
    switched("inalterm", &[Text("inalterm'de aç")], "terminal"),
    row("organize", &[Text("Klasörü düzenle")]),
    switched("git", &[Same("Git")], "git_menu"),
    line(),
    row(MORE, &[Text("Diğer seçenekleri göster")]),
];

fn known(which: Which) -> &'static [Known] {
    match which {
        Which::Items => ITEMS,
        Which::Background => BACKGROUND,
    }
}

fn saved(m: &MenuPrefs, which: Which) -> &[MenuRow] {
    match which {
        Which::Items => &m.items_layout,
        Which::Background => &m.background_layout,
    }
}

/// The user arranged the menus. Both are written down from the first change on, since a switch can be for commands of both.
pub fn arranged(m: &MenuPrefs) -> bool {
    !m.items_layout.is_empty() || !m.background_layout.is_empty()
}

fn plain(id: &str, show: RowShow) -> MenuRow {
    MenuRow { id: id.into(), show, ..MenuRow::default() }
}

fn usual(k: &Known) -> RowShow {
    if k.seldom { RowShow::Shift } else { RowShow::Always }
}

/// The rows as they are kept, a switched command's switch not looked at. A command the arrangement does not have (a newer version's)
/// stands behind the one it follows in the built-in menu.
fn kept(m: &MenuPrefs, which: Which) -> Vec<MenuRow> {
    let list = known(which);
    let mut out = saved(m, which).to_vec();
    if out.is_empty() {
        return list.iter().map(|k| plain(k.id, usual(k))).collect();
    }
    let mut before: Option<&str> = None;
    for k in list.iter().filter(|k| k.id != LINE) {
        if !out.iter().any(|r| r.id == k.id || r.rows.iter().any(|c| c.id == k.id)) {
            let at = before.and_then(|b| out.iter().position(|r| r.id == b || r.rows.iter().any(|c| c.id == b))).map_or(0, |i| i + 1);
            out.insert(at, plain(k.id, usual(k)));
        }
        before = Some(k.id);
    }
    out
}

/// Whether one of the commands of the switch `key` is not hidden in these rows.
fn any_shown(rows: &[MenuRow], which: Which, key: &str) -> bool {
    let of = |id: &str| known(which).iter().any(|k| k.id == id && k.switch == Some(key));
    rows.iter().flat_map(|r| std::iter::once(r).chain(&r.rows)).any(|r| r.show != RowShow::Never && of(&r.id))
}

/// The menu's rows as Settings lists them: the user's arrangement, or the built-in one.
///
/// The commands' switches in the settings file (one can be for several commands) and the arrangement say the same thing. A command
/// whose switch is off is hidden. Hiding the last command of a switch turns it off ([`edit`]), so a switch that is on over hidden
/// commands only was turned on in the file: they show again.
pub fn rows(m: &MenuPrefs, which: Which) -> Vec<MenuRow> {
    let mut out = kept(m, which);
    let other = match which {
        Which::Items => Which::Background,
        Which::Background => Which::Items,
    };
    let others = kept(m, other);
    for &(key, get, _) in SWITCHES {
        let on = get(m);
        if on && (any_shown(&out, which, key) || any_shown(&others, other, key)) {
            continue;
        }
        for k in known(which).iter().filter(|k| k.switch == Some(key)) {
            for r in out.iter_mut().flat_map(|r| if r.id == k.id { vec![r] } else { r.rows.iter_mut().filter(|c| c.id == k.id).collect() }) {
                r.show = if on { usual(k) } else { RowShow::Never };
            }
        }
    }
    out
}

/// What a row is called in Settings. None: a command this version does not know.
pub fn name(r: &MenuRow, which: Which) -> Option<&str> {
    if r.id == SUBMENU || is_program(r) || is_action(r) {
        return Some(&r.label);
    }
    known(which).iter().find(|k| k.id == r.id).and_then(|k| k.labels.first()).map(|l| match *l {
        Text(s) | Start(s) => crate::i18n::t(s),
        Same(s) => s,
    })
}

/// A command of another program, placed by the user.
pub fn is_program(r: &MenuRow) -> bool {
    r.id.starts_with(PROGRAM)
}

/// An action of the user's own.
pub fn is_action(r: &MenuRow) -> bool {
    r.id.starts_with(ACTION)
}

fn shows(show: RowShow, extended: bool) -> bool {
    match show {
        RowShow::Always => true,
        RowShow::Shift => extended,
        RowShow::Never => false,
    }
}

/// The switches `ctx_menu` makes the menu by: the user's own, or, for an arranged menu, on for each command it shows. (A command
/// that will not show is not made at all where making it costs something: Print asks Windows about each file.)
pub fn switches(m: &MenuPrefs, which: Which, extended: bool) -> MenuPrefs {
    let mut out = m.clone();
    if !arranged(m) {
        return out;
    }
    let rows = rows(m, which);
    let on = |id: &str| {
        rows.iter().filter(|r| shows(r.show, extended)).any(|r| r.id == id || r.rows.iter().any(|c| c.id == id && shows(c.show, extended)))
    };
    out.select = on("select");
    out.pin = on("pin");
    match which {
        Which::Items => {
            out.open = on("open");
            out.open_in_new_tab = on("open_tab");
            out.open_in_background_tab = on("open_background_tab");
            out.open_in_new_window = on("open_window");
            out.copy_path = on("copy_path") || on("copy_name");
            out.create_shortcut = on("create_shortcut");
            out.compress = on("compress") || on("extract");
            out.convert = on("convert");
            out.tags = on("tags");
            out.shelf = on("shelf");
            out.terminal = on("terminal");
            out.send_to = on("send_to");
            out.print = on("print");
            out.move_to = on("move_to");
            out.properties = on("properties");
        }
        Which::Background => {
            out.refresh = on("refresh");
            out.show_hidden = on("show_hidden");
            out.terminal = on("terminal") || on("inalterm");
            out.git_menu = on("git");
        }
    }
    out
}

fn id_of(it: &Item, which: Which) -> Option<&'static str> {
    // (Georgian has one word for "Open" and "Open with": the submenu is told by what fills it)
    if let Item::Sub { items: crate::fluent_menu::Sub::Pending { key: "openwith", .. }, .. } = it {
        return Some("open_with");
    }
    let title = match it {
        Item::Action { label, .. } | Item::Sub { label, .. } => label,
        Item::Pair { left, .. } => &left.label,
        Item::Separator => return None,
    };
    let find = |fits: &dyn Fn(&Label) -> bool| known(which).iter().find(|k| k.labels.iter().any(fits)).map(|k| k.id);
    find(&|l| match *l {
        Text(s) | Start(s) => crate::i18n::t(s) == title.as_ref(),
        Same(s) => s == title.as_ref(),
    })
    .or_else(|| find(&|l| matches!(*l, Start(s) if title.starts_with(crate::i18n::t(s)))))
}

/// Puts the menu's rows, and the user's `own` actions (by id, see [`actions`]), in the user's order. An untouched menu comes back as
/// it is.
pub fn arrange(items: Vec<Item>, own: Vec<(String, Item)>, m: &MenuPrefs, which: Which, extended: bool) -> Vec<Item> {
    if !arranged(m) {
        return items;
    }
    let mut made: HashMap<String, Vec<Item>> = own.into_iter().map(|(id, it)| (id, vec![it])).collect();
    let mut unknown = Vec::new();
    for it in items {
        match id_of(&it, which) {
            Some(id) => made.entry(id.to_string()).or_default().push(it),
            None if matches!(it, Item::Separator) => {}
            None => unknown.push(it),
        }
    }
    let mut out = Vec::new();
    for r in rows(m, which).iter().filter(|r| shows(r.show, extended)) {
        match r.id.as_str() {
            _ if is_program(r) => out.push(waiting(r)),
            LINE => out.push(Item::Separator),
            SUBMENU => {
                let mut inside = Vec::new();
                for c in r.rows.iter().filter(|c| shows(c.show, extended)) {
                    if c.id == LINE {
                        inside.push(Item::Separator);
                    } else if is_program(c) {
                        inside.push(waiting(c));
                    } else {
                        inside.extend(made.remove(c.id.as_str()).unwrap_or_default());
                    }
                }
                let inside = crate::fluent_menu::without_stray_separators(inside);
                if !inside.is_empty() {
                    out.push(Item::sub(r.label.clone(), MenuIcon::Lucide(L::Menu), inside));
                }
            }
            id => out.extend(made.remove(id).unwrap_or_default()),
        }
    }
    // a command missing from the lists above is still a command: at the end rather than lost
    out.extend(unknown);
    crate::fluent_menu::without_stray_separators(out)
}

/// The sidebar's and Home's names for commands the menu of files and folders calls something else.
const PLACE_NAMES: &[(&str, &str)] = &[("Yolu kopyala", "copy_path"), ("Terminalde yönetici olarak aç", "terminal")];

/// The menu of a folder in the sidebar (Home's cards have it too) without the commands the user hid in the menu of files and folders.
/// Its order stays its own, since half of its commands are its own. One kept for Shift stays: Shift opens Windows' menu there, and
/// the command could not be reached.
pub fn without_hidden(items: Vec<Item>, m: &MenuPrefs) -> Vec<Item> {
    let rows = rows(m, Which::Items);
    let hidden = |id: &str| {
        rows.iter().any(|r| (r.id == id && r.show == RowShow::Never) || r.rows.iter().any(|c| c.id == id && (r.show == RowShow::Never || c.show == RowShow::Never)))
    };
    let named = |it: &Item| {
        let title = crate::ctx_menu::item_title(it)?;
        PLACE_NAMES.iter().find(|(name, _)| crate::i18n::t(name) == title).map(|(_, id)| *id).or_else(|| id_of(it, Which::Items))
    };
    crate::fluent_menu::without_stray_separators(items.into_iter().filter(|it| !named(it).is_some_and(hidden)).collect())
}

// ---------------------------------------------------------------- the commands of other programs

thread_local! {
    /// The programs' commands seen in each menu since rustyfiles started: their name as listed, by plain name.
    static SEEN: RefCell<[BTreeMap<String, String>; 2]> = const { RefCell::new([BTreeMap::new(), BTreeMap::new()]) };
}

fn waiting(r: &MenuRow) -> Item {
    Item::action(r.label.clone(), MenuIcon::None, |_, _| {}).enabled(false).hint(WAITING)
}

/// The programs' commands placed in a menu, wherever they stand in it.
fn placed(rows: &[MenuRow]) -> impl Iterator<Item = &MenuRow> {
    rows.iter().flat_map(|r| std::iter::once(r).chain(&r.rows)).filter(|r| is_program(r))
}

/// Takes the commands the user placed out of the rows of "Show more options" (`more`), by the name their waiting row has. One that is
/// hidden, or kept for Shift, is taken out all the same: it has no waiting row, and shows nowhere.
pub fn take_programs(more: Pending, m: &MenuPrefs, which: Which, names: &[String]) -> (Pending, HashMap<String, Vec<Item>>) {
    let mut taken: HashMap<String, Vec<Item>> = HashMap::new();
    let Pending::Ready(all) = &more else { return (more, taken) };
    let mut left = Vec::with_capacity(all.len());
    for it in all.iter() {
        let Some(title) = crate::ctx_menu::item_title(it).filter(|t| !t.trim().is_empty()) else {
            left.push(it.clone());
            continue;
        };
        let (key, shown) = crate::ctx_menu::command_key(&title, names);
        let row = placed(saved(m, which)).find(|r| r.id.strip_prefix(PROGRAM) == Some(key.as_str()));
        match row {
            Some(r) => taken.entry(r.label.clone()).or_default().push(it.clone()),
            None => left.push(it.clone()),
        }
        SEEN.with(|s| {
            s.borrow_mut()[which as usize].entry(key).or_insert(shown);
        });
    }
    if taken.is_empty() {
        return (more, taken);
    }
    (Pending::Ready(Rc::new(crate::fluent_menu::without_stray_separators(left))), taken)
}

/// The menu with its waiting rows replaced by the commands that came. None: no row waits.
pub fn fill(rows: &[Item], came: &HashMap<String, Vec<Item>>) -> Option<Vec<Item>> {
    let mut any = false;
    let mut out = Vec::with_capacity(rows.len());
    for it in rows {
        match it {
            Item::Action { label, enabled: false, hint: Some(h), .. } if h.as_ref() == WAITING => {
                any = true;
                out.extend(came.get(label.as_ref()).into_iter().flatten().cloned());
            }
            Item::Sub { label, icon, items: Sub::Items(inside), .. } => match fill(inside, came) {
                Some(inside) => {
                    any = true;
                    if !inside.is_empty() {
                        out.push(Item::sub(label.clone(), icon.clone(), inside));
                    }
                }
                None => out.push(it.clone()),
            },
            _ => out.push(it.clone()),
        }
    }
    any.then(|| crate::fluent_menu::without_stray_separators(out))
}

/// The programs' commands seen in this menu that have no place of their own in it yet: (id, name).
pub fn programs_to_place(m: &MenuPrefs, which: Which) -> Vec<(String, String)> {
    let seen = SEEN.with(|s| s.borrow()[which as usize].clone());
    seen.into_iter()
        .map(|(key, shown)| (format!("{PROGRAM}{key}"), shown))
        .filter(|(id, _)| !placed(saved(m, which)).any(|r| r.id == *id))
        .collect()
}

/// Gives a program's command a place, at the top of the menu.
pub fn add_program(rows: &mut Vec<MenuRow>, id: &str, label: &str) {
    if !placed(rows).any(|r| r.id == id) {
        rows.insert(0, MenuRow { id: id.into(), label: label.into(), ..MenuRow::default() });
    }
}

// ---------------------------------------------------------------- the user's own actions

fn is_for(r: &MenuRow, items: &[std::path::PathBuf]) -> bool {
    let mut kinds = r.extensions.split(';').filter(|e| !e.is_empty()).peekable();
    if kinds.peek().is_none() {
        return true;
    }
    let kinds: Vec<&str> = kinds.collect();
    items.iter().all(|p| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        kinds.iter().any(|k| name.ends_with(k))
    })
}

/// The user's own actions of a menu that are for these items: (id, name, what it starts). All the items have to be of its kinds.
pub fn actions(m: &MenuPrefs, which: Which, items: &[std::path::PathBuf]) -> Vec<(String, String, QuickCommand)> {
    saved(m, which)
        .iter()
        .flat_map(|r| std::iter::once(r).chain(&r.rows))
        .filter(|r| is_action(r) && is_for(r, items))
        .filter_map(|r| Some((r.id.clone(), r.label.clone(), r.command.clone()?)))
        .collect()
}

/// Whether a reset would take actions of the user's own away.
pub fn has_actions(m: &MenuPrefs) -> bool {
    [&m.items_layout, &m.background_layout].into_iter().flatten().flat_map(|r| std::iter::once(r).chain(&r.rows)).any(is_action)
}

/// Adds an action at the top of the menu.
pub fn add_action(rows: &mut Vec<MenuRow>, label: String, extensions: String, command: QuickCommand) {
    let last = rows.iter().flat_map(|r| std::iter::once(r).chain(&r.rows)).filter_map(|r| r.id.strip_prefix(ACTION)?.parse::<u64>().ok()).max().unwrap_or(0);
    rows.insert(0, MenuRow { id: format!("{ACTION}{}", last + 1), label, extensions, command: Some(command), ..MenuRow::default() });
}

// ---------------------------------------------------------------- changes made in Settings

/// A place in the list: a row, or a row of the submenu that stands there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub row: usize,
    pub child: Option<usize>,
}

impl Spot {
    pub fn top(row: usize) -> Self {
        Self { row, child: None }
    }
    pub fn within(row: usize, child: usize) -> Self {
        Self { row, child: Some(child) }
    }
}

pub fn at(rows: &[MenuRow], s: Spot) -> Option<&MenuRow> {
    let r = rows.get(s.row)?;
    s.child.map_or(Some(r), |c| r.rows.get(c))
}

pub fn at_mut(rows: &mut [MenuRow], s: Spot) -> Option<&mut MenuRow> {
    let r = rows.get_mut(s.row)?;
    match s.child {
        Some(c) => r.rows.get_mut(c),
        None => Some(r),
    }
}

/// Whether a row may stand in a submenu of the user's own.
pub fn fits_submenu(r: &MenuRow) -> bool {
    r.id != SUBMENU && r.id != MORE
}

/// Moves the row at `from` to stand before the one at `to` (one past the last: at the end). False: it cannot go there.
pub fn move_before(rows: &mut Vec<MenuRow>, from: Spot, mut to: Spot) -> bool {
    let Some(moved) = at(rows, from) else { return false };
    let fits = match to.child {
        Some(c) => fits_submenu(moved) && rows.get(to.row).is_some_and(|r| r.id == SUBMENU && c <= r.rows.len()),
        None => to.row <= rows.len(),
    };
    if !fits || from == to {
        return false;
    }
    let moved = match from.child {
        Some(c) => {
            if let (true, Some(t)) = (to.row == from.row, to.child.as_mut())
                && *t > c
            {
                *t -= 1;
            }
            rows[from.row].rows.remove(c)
        }
        None => {
            if to.row > from.row {
                to.row -= 1;
            }
            rows.remove(from.row)
        }
    };
    match to.child {
        Some(c) => rows[to.row].rows.insert(c, moved),
        None => rows.insert(to.row, moved),
    }
    true
}

/// Takes a line or an action of the user's own away, or a program's command (it is under "Show more options" again), or a submenu,
/// whose rows then stand in its place. Commands of rustyfiles are hidden, not taken away.
pub fn remove(rows: &mut Vec<MenuRow>, s: Spot) {
    match (at(rows, s).map(|r| if is_program(r) || is_action(r) { LINE } else { r.id.as_str() }), s.child) {
        (Some(LINE), Some(c)) => {
            rows[s.row].rows.remove(c);
        }
        (Some(LINE), None) => {
            rows.remove(s.row);
        }
        (Some(SUBMENU), None) => {
            let inside = rows.remove(s.row).rows;
            rows.splice(s.row..s.row, inside);
        }
        _ => {}
    }
}

/// Puts a line before the row at `s`.
pub fn add_line(rows: &mut Vec<MenuRow>, s: Spot) {
    let new = plain(LINE, RowShow::Always);
    match s.child {
        Some(c) => {
            if let Some(r) = rows.get_mut(s.row).filter(|r| c <= r.rows.len()) {
                r.rows.insert(c, new);
            }
        }
        None if s.row <= rows.len() => rows.insert(s.row, new),
        None => {}
    }
}

/// Makes a submenu before row `row`.
pub fn add_submenu(rows: &mut Vec<MenuRow>, row: usize, label: &str) {
    if row <= rows.len() {
        rows.insert(row, MenuRow { id: SUBMENU.into(), label: label.into(), ..MenuRow::default() });
    }
}

/// Changes one of the menus. The first change writes both down as they stand ([`arranged`]).
pub fn edit(m: &mut MenuPrefs, which: Which, change: impl FnOnce(&mut Vec<MenuRow>)) {
    let (mut items, mut background) = (rows(m, Which::Items), rows(m, Which::Background));
    match which {
        Which::Items => change(&mut items),
        Which::Background => change(&mut background),
    }
    // the switches follow, for what else reads them (the classic menu, the desktop's)
    for &(key, _, set) in SWITCHES {
        set(m, any_shown(&items, Which::Items, key) || any_shown(&background, Which::Background, key));
    }
    m.items_layout = items;
    m.background_layout = background;
}

/// Turns the command at `s` on or off. In a menu nobody arranged, a switch that is for this command alone is all that changes: the
/// menu stays the built-in one, its variants beside "Open" included.
pub fn switch(m: &mut MenuPrefs, which: Which, s: Spot, on: bool) {
    let rows = rows(m, which);
    let Some(r) = at(&rows, s) else { return };
    let known_row = known(which).iter().find(|k| k.id == r.id);
    if !arranged(m)
        && let Some(key) = known_row.and_then(|k| k.switch)
        && ITEMS.iter().chain(BACKGROUND).filter(|k| k.switch == Some(key)).count() == 1
        && let Some((_, _, set)) = SWITCHES.iter().find(|(name, _, _)| *name == key)
    {
        return set(m, on);
    }
    let show = if on { known_row.map_or(RowShow::Always, usual) } else { RowShow::Never };
    edit(m, which, |rows| {
        if let Some(r) = at_mut(rows, s) {
            r.show = show;
        }
    });
}

/// Both menus as rustyfiles makes them, the switches of their commands included (hiding a command here turned them off).
pub fn reset(m: &mut MenuPrefs) {
    let own = MenuPrefs::default();
    m.items_layout.clear();
    m.background_layout.clear();
    for (_, get, set) in SWITCHES {
        set(m, get(&own));
    }
}

/// The menus differ from rustyfiles' own, by an arrangement or by an old switch: there is something to reset.
pub fn changed(m: &MenuPrefs) -> bool {
    let mut own = m.clone();
    reset(&mut own);
    own != *m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (most tests have no action of the user's own)
    fn arrange(items: Vec<Item>, m: &MenuPrefs, which: Which, extended: bool) -> Vec<Item> {
        super::arrange(items, Vec::new(), m, which, extended)
    }

    fn command() -> QuickCommand {
        QuickCommand { label: String::new(), program: "tool.exe".into(), arguments: "{selection}".into(), icon: None, tooltip: String::new(), in_menu: false }
    }

    fn action(tr: &'static str) -> Item {
        Item::action(crate::i18n::t(tr), MenuIcon::None, |_, _| {})
    }

    fn titles(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .map(|it| match it {
                Item::Action { label, .. } => label.to_string(),
                Item::Sub { label, items: crate::fluent_menu::Sub::Items(v), .. } => format!("{label}{:?}", titles(v)),
                Item::Sub { label, .. } => label.to_string(),
                Item::Pair { left, .. } => left.label.to_string(),
                Item::Separator => LINE.into(),
            })
            .collect()
    }

    fn ids(rows: &[MenuRow]) -> Vec<&str> {
        rows.iter().map(|r| r.id.as_str()).collect()
    }

    fn list(ids: &[&str]) -> Vec<MenuRow> {
        ids.iter().map(|id| plain(id, RowShow::Always)).collect()
    }

    fn tr(s: &'static str) -> String {
        crate::i18n::t(s).to_string()
    }

    /// Both menus arranged, the items' one as `items` with every other command hidden.
    fn only(mut items: Vec<MenuRow>) -> MenuPrefs {
        let named: Vec<String> = items.iter().flat_map(|r| std::iter::once(r.id.clone()).chain(r.rows.iter().map(|c| c.id.clone()))).collect();
        items.extend(ITEMS.iter().filter(|k| k.id != LINE && !named.iter().any(|n| n == k.id)).map(|k| plain(k.id, RowShow::Never)));
        let mut m = MenuPrefs::default();
        edit(&mut m, Which::Items, |rows| *rows = items);
        m
    }

    #[test]
    fn an_untouched_menu_stays_as_it_is() {
        let m = MenuPrefs::default();
        let menu = vec![action("Seç"), Item::Separator, Item::Separator, action("Aç")];
        assert_eq!(titles(&arrange(menu.clone(), &m, Which::Items, false)), titles(&menu));
        assert_eq!(switches(&m, Which::Items, false), m);
    }

    #[test]
    fn the_first_change_keeps_what_the_switches_said() {
        let mut m = MenuPrefs { tags: false, shelf: false, ..MenuPrefs::default() };
        edit(&mut m, Which::Items, |_| {});
        assert!(arranged(&m) && !m.background_layout.is_empty());
        let show = |id: &str| m.items_layout.iter().find(|r| r.id == id).map(|r| r.show);
        assert_eq!(show("open"), Some(RowShow::Always));
        assert_eq!(show("tags"), Some(RowShow::Never));
        assert_eq!(show("shelf"), Some(RowShow::Never));
        assert_eq!(show("print"), Some(RowShow::Never));
        assert_eq!(show("duplicate"), Some(RowShow::Shift));
        // and what the menu is made by stays the same without Shift
        assert!(switches(&m, Which::Items, false).open_in_new_tab);
        assert!(!switches(&m, Which::Items, true).tags);
        assert!(!switches(&m, Which::Items, false).create_shortcut);
        assert!(switches(&m, Which::Items, true).create_shortcut);
        // a reset brings the old switches back as well, and leaves the menu's other settings alone
        m.quick_as_rows = true;
        reset(&mut m);
        assert_eq!(m, MenuPrefs { quick_as_rows: true, ..MenuPrefs::default() });
        assert!(!changed(&m) && changed(&MenuPrefs { tags: false, ..MenuPrefs::default() }));
    }

    #[test]
    fn rows_follow_the_order_and_show_when_asked() {
        let mut rows = list(&["tags", LINE, "open"]);
        rows.push(plain("duplicate", RowShow::Shift));
        let m = only(rows);
        let menu = || vec![action("Aç"), Item::Separator, action("Çoğalt"), action("Sıkıştır"), action("Etiketler")];
        assert_eq!(titles(&arrange(menu(), &m, Which::Items, false)), [tr("Etiketler"), LINE.into(), tr("Aç")]);
        assert_eq!(titles(&arrange(menu(), &m, Which::Items, true)), [tr("Etiketler"), LINE.into(), tr("Aç"), tr("Çoğalt")]);
        // a command that does not fit the selection leaves no line behind
        assert_eq!(titles(&arrange(vec![action("Aç")], &m, Which::Items, false)), [tr("Aç")]);
    }

    #[test]
    fn submenus_hold_commands_and_go_when_empty() {
        let mut rows = list(&["open"]);
        add_submenu(&mut rows, 0, "Mine");
        rows[0].rows = list(&["tags", LINE, "convert"]);
        let mut m = only(rows);
        let shown = titles(&arrange(vec![action("Aç"), action("Etiketler")], &m, Which::Items, false));
        assert_eq!(shown, [format!("Mine{:?}", [tr("Etiketler")]), tr("Aç")]);
        assert_eq!(titles(&arrange(vec![action("Aç")], &m, Which::Items, false)), [tr("Aç")]);
        assert!(switches(&m, Which::Items, false).convert);
        m.items_layout[0].show = RowShow::Never;
        assert!(!switches(&m, Which::Items, false).convert);
    }

    #[test]
    fn a_new_command_stands_where_it_was_built_and_an_unknown_one_is_kept() {
        let mut m = MenuPrefs { items_layout: list(&["from_the_future", "tags", "open", SUBMENU]), ..MenuPrefs::default() };
        m.items_layout[3].rows = list(&["compress"]);
        let r = rows(&m, Which::Items);
        let pos = |id: &str| ids(&r).iter().position(|x| *x == id).unwrap();
        assert_eq!(r[0].id, "from_the_future");
        assert_eq!(pos("open_location"), pos("open") + 1);
        // its neighbour is in a submenu: behind that submenu
        assert_eq!(pos("convert"), pos(SUBMENU) + 1);
        assert_eq!(rows(&MenuPrefs { items_layout: r.clone(), ..MenuPrefs::default() }, Which::Items), r);
        let menu = vec![action("Aç"), Item::action("brand new", MenuIcon::None, |_, _| {})];
        assert_eq!(titles(&arrange(menu, &m, Which::Items, false)), [tr("Aç"), "brand new".into()]);
    }

    #[test]
    fn rows_move_both_ways_and_in_and_out_of_submenus() {
        let mut r = list(&["a", "b", SUBMENU, "c"]);
        r[2].rows = list(&["x", "y"]);
        assert!(move_before(&mut r, Spot::top(0), Spot::top(2)));
        assert_eq!(ids(&r), ["b", "a", SUBMENU, "c"]);
        assert!(move_before(&mut r, Spot::top(3), Spot::top(0)));
        assert_eq!(ids(&r), ["c", "b", "a", SUBMENU]);
        // into the submenu below it, whose own place moves up
        assert!(move_before(&mut r, Spot::top(0), Spot::within(3, 2)));
        assert_eq!(ids(&r), ["b", "a", SUBMENU]);
        assert_eq!(ids(&r[2].rows), ["x", "y", "c"]);
        assert!(move_before(&mut r, Spot::within(2, 0), Spot::within(2, 3)));
        assert_eq!(ids(&r[2].rows), ["y", "c", "x"]);
        assert!(move_before(&mut r, Spot::within(2, 1), Spot::top(3)));
        assert_eq!(ids(&r), ["b", "a", SUBMENU, "c"]);
        // no submenu in a submenu, "Show more options" in none, and nothing past the end
        assert!(!move_before(&mut r, Spot::top(2), Spot::within(2, 0)));
        r.push(plain(MORE, RowShow::Always));
        assert!(!move_before(&mut r, Spot::top(4), Spot::within(2, 0)));
        assert!(!move_before(&mut r, Spot::top(9), Spot::top(0)));
        assert!(!move_before(&mut r, Spot::top(0), Spot::top(9)));
    }

    #[test]
    fn a_removed_submenu_leaves_its_commands() {
        let mut r = list(&["a", SUBMENU, LINE]);
        r[1].rows = list(&["x", "y"]);
        remove(&mut r, Spot::top(0));
        assert_eq!(ids(&r), ["a", SUBMENU, LINE]);
        remove(&mut r, Spot::top(1));
        assert_eq!(ids(&r), ["a", "x", "y", LINE]);
        remove(&mut r, Spot::top(3));
        assert_eq!(ids(&r), ["a", "x", "y"]);
        add_line(&mut r, Spot::top(1));
        assert_eq!(ids(&r), ["a", LINE, "x", "y"]);
    }

    /// Every name of a list leads back to its own command (two commands with one name in the language shown would be taken for one).
    #[test]
    fn every_command_is_told_by_its_name() {
        for which in [Which::Items, Which::Background] {
            let mut seen = std::collections::HashSet::new();
            for k in known(which).iter().filter(|k| k.id != LINE) {
                assert!(seen.insert(k.id), "{} is listed twice", k.id);
                for l in k.labels {
                    let shown = match *l {
                        Text(s) => crate::i18n::t(s).to_string(),
                        Start(s) => format!("{}: x", crate::i18n::t(s)),
                        Same(s) => s.to_string(),
                    };
                    assert_eq!(id_of(&Item::action(shown.clone(), MenuIcon::None, |_, _| {}), which), Some(k.id), "{shown}");
                }
            }
        }
    }

    #[test]
    fn a_placed_program_command_leaves_show_more_options() {
        let mut rows = list(&["open"]);
        add_submenu(&mut rows, 0, "Mine");
        rows[0].rows = vec![plain("tags", RowShow::Always)];
        add_program(&mut rows, "program:7-zip", "7-Zip");
        add_program(&mut rows, "program:7-zip", "7-Zip");
        add_program(&mut rows, "program:compress to", "Compress to …");
        assert_eq!(ids(&rows), ["program:compress to", "program:7-zip", SUBMENU, "open"]);
        assert!(move_before(&mut rows, Spot::top(1), Spot::within(2, 1)));
        let m = only(rows);
        let own = |s: &str| Item::action(s.to_string(), MenuIcon::None, |_, _| {});
        // before Windows answers: greyed rows in their places
        let menu = arrange(vec![action("Aç")], &m, Which::Items, false);
        assert_eq!(titles(&menu), ["Compress to …".into(), format!("Mine{:?}", ["7-Zip"]), tr("Aç")]);
        assert!(matches!(menu[0], Item::Action { enabled: false, .. }));
        // after: the commands, and the rest under "Show more options"
        let more = Pending::Ready(Rc::new(vec![own("&7-Zip"), Item::Separator, own("Compress to Song"), own("Hashes")]));
        let (more, came) = take_programs(more, &m, Which::Items, &["Song".to_string()]);
        let Pending::Ready(left) = more else { panic!("the rest is gone") };
        assert_eq!(titles(&left), ["Hashes"]);
        let full = fill(&menu, &came).unwrap();
        assert_eq!(titles(&full), ["Compress to Song".into(), format!("Mine{:?}", ["&7-Zip"]), tr("Aç")]);
        assert!(matches!(full[0], Item::Action { enabled: true, .. }));
        assert!(fill(&full, &came).is_none(), "nothing waits any more");
        // nothing came for this file: the rows go, and the submenu that held nothing else
        assert_eq!(titles(&fill(&menu, &HashMap::new()).unwrap()), [tr("Aç")]);
        // and Settings offers what has no place yet
        assert_eq!(programs_to_place(&m, Which::Items), [("program:hashes".to_string(), "Hashes".to_string())]);
        assert!(programs_to_place(&m, Which::Background).is_empty());
    }

    #[test]
    fn a_hidden_program_command_shows_nowhere_and_a_removed_one_is_back() {
        let mut m = MenuPrefs::default();
        edit(&mut m, Which::Items, |rows| {
            add_program(rows, "program:7-zip", "7-Zip");
            rows[0].show = RowShow::Never;
        });
        let more = || Pending::Ready(Rc::new(vec![Item::action("7-Zip", MenuIcon::None, |_, _| {})]));
        let left = |m: &MenuPrefs| match take_programs(more(), m, Which::Items, &[]).0 {
            Pending::Ready(v) => v.len(),
            Pending::Failed => panic!("failed"),
        };
        assert_eq!(titles(&arrange(vec![action("Aç")], &m, Which::Items, true)), [tr("Aç")]);
        assert_eq!(left(&m), 0);
        edit(&mut m, Which::Items, |rows| remove(rows, Spot::top(0)));
        assert_eq!(left(&m), 1);
    }

    #[test]
    fn own_actions_stand_where_they_were_put_and_show_for_their_kinds() {
        let mut rows = list(&["open"]);
        add_submenu(&mut rows, 0, "Mine");
        add_action(&mut rows, "Shrink".into(), ".png;.tar.gz".into(), command());
        assert!(move_before(&mut rows, Spot::top(0), Spot::within(1, 0)));
        add_action(&mut rows, "Edit".into(), String::new(), command());
        assert_eq!((rows[0].id.as_str(), rows[1].rows[0].id.as_str()), ("action:2", "action:1"));
        let mut m = only(rows);
        assert!(has_actions(&m) && !has_actions(&MenuPrefs::default()));
        let names = |m: &MenuPrefs, files: &[&str]| {
            let files: Vec<std::path::PathBuf> = files.iter().map(|f| std::path::Path::new("C:/x").join(f)).collect();
            actions(m, Which::Items, &files).into_iter().map(|a| a.1).collect::<Vec<_>>()
        };
        assert_eq!(names(&m, &["A.PNG", "b.tar.gz"]), ["Edit", "Shrink"]);
        assert_eq!(names(&m, &["a.png", "b.txt"]), ["Edit"]);
        assert!(actions(&m, Which::Background, &[]).is_empty());
        let own = vec![("action:1".to_string(), Item::action("Shrink", MenuIcon::None, |_, _| {}))];
        let shown = titles(&super::arrange(vec![action("Aç")], own, &m, Which::Items, false));
        assert_eq!(shown, [format!("Mine{:?}", ["Shrink"]), tr("Aç")]);
        remove(&mut m.items_layout, Spot::within(1, 0));
        remove(&mut m.items_layout, Spot::top(0));
        assert!(!has_actions(&m));
    }

    /// The settings file has the commands' switches and the arrangement: a change in one shows in the other.
    #[test]
    fn the_switches_and_the_arrangement_say_the_same() {
        fn show(m: &MenuPrefs, which: Which, id: &str) -> RowShow {
            rows(m, which).iter().find(|r| r.id == id).unwrap().show
        }
        fn put(m: &mut MenuPrefs, id: &'static str, show: RowShow) {
            edit(m, Which::Items, |rows| rows.iter_mut().find(|r| r.id == id).unwrap().show = show);
        }
        // before and after the first arrangement, a switch hides and shows its command
        for first in [false, true] {
            let mut m = MenuPrefs::default();
            if first {
                edit(&mut m, Which::Items, |_| {});
                assert_eq!(MenuPrefs { items_layout: Vec::new(), background_layout: Vec::new(), ..m.clone() }, MenuPrefs::default(), "no switch moved");
            }
            m.open = false;
            m.print = true;
            assert_eq!((show(&m, Which::Items, "open"), show(&m, Which::Items, "print")), (RowShow::Never, RowShow::Always));
        }
        // the arrangement moves the switch, and the switch brings the command back
        let mut m = MenuPrefs::default();
        put(&mut m, "open", RowShow::Never);
        put(&mut m, "shelf", RowShow::Never);
        put(&mut m, "print", RowShow::Shift);
        assert!(!m.open && !m.shelf && m.print);
        m.open = true;
        m.shelf = true;
        assert_eq!((show(&m, Which::Items, "open"), show(&m, Which::Items, "shelf")), (RowShow::Always, RowShow::Shift));
        // a switch for two commands is on while one of them shows, and that one alone shows
        put(&mut m, "extract", RowShow::Never);
        assert!(m.compress);
        assert_eq!((show(&m, Which::Items, "extract"), show(&m, Which::Items, "compress")), (RowShow::Never, RowShow::Always));
        put(&mut m, "compress", RowShow::Never);
        assert!(!m.compress);
        put(&mut m, "extract", RowShow::Always);
        assert!(m.compress);
        assert_eq!(show(&m, Which::Items, "compress"), RowShow::Never);
        // one for both menus too
        put(&mut m, "select", RowShow::Never);
        assert!(m.select);
        assert_eq!((show(&m, Which::Items, "select"), show(&m, Which::Background, "select")), (RowShow::Never, RowShow::Always));
        m.select = false;
        assert_eq!(show(&m, Which::Background, "select"), RowShow::Never);
    }

    #[test]
    fn a_switch_alone_does_not_arrange_the_menu() {
        let spot = |m: &MenuPrefs, id: &str| Spot::top(rows(m, Which::Items).iter().position(|r| r.id == id).unwrap());
        let mut m = MenuPrefs::default();
        let at_print = spot(&m, "print");
        switch(&mut m, Which::Items, at_print, true);
        let at_shelf = spot(&m, "shelf");
        switch(&mut m, Which::Items, at_shelf, false);
        assert_eq!(m, MenuPrefs { print: true, shelf: false, ..MenuPrefs::default() });
        switch(&mut m, Which::Items, at_shelf, true);
        assert_eq!(rows(&m, Which::Items)[at_shelf.row].show, RowShow::Shift, "back as it was");
        // one that shares its switch, and one that has none, can only be hidden by an arrangement
        let at_extract = spot(&m, "extract");
        switch(&mut m, Which::Items, at_extract, false);
        assert!(arranged(&m) && m.compress);
        let at_lockers = spot(&m, "lockers");
        switch(&mut m, Which::Items, at_lockers, false);
        assert_eq!(rows(&m, Which::Items)[at_lockers.row].show, RowShow::Never);
        switch(&mut m, Which::Items, at_lockers, true);
        assert_eq!(rows(&m, Which::Items)[at_lockers.row].show, RowShow::Shift);
    }

    #[test]
    fn a_hidden_command_is_hidden_in_the_sidebar_too() {
        let menu = || {
            let names = ["Aç", "Yeni sekmede aç", "Kenar çubuğundan kaldır", "Sürücüler bölümüne ekle", "Yolu kopyala", "Terminalde aç", "Terminalde yönetici olarak aç"];
            let mut v: Vec<Item> = names.into_iter().map(action).collect();
            v.insert(2, Item::Separator);
            v
        };
        let mut m = MenuPrefs::default();
        assert_eq!(titles(&without_hidden(menu(), &m)), titles(&menu()));
        // arranged with nothing hidden: all of it, also what the other menu shows with Shift only
        edit(&mut m, Which::Items, |_| {});
        assert_eq!(titles(&without_hidden(menu(), &m)), titles(&menu()));
        edit(&mut m, Which::Items, |rows| {
            for r in rows.iter_mut().filter(|r| ["open", "open_tab", "pin", "copy_path"].contains(&r.id.as_str())) {
                r.show = RowShow::Never;
            }
            // in a hidden submenu
            add_submenu(rows, 0, "Mine");
            rows[0].show = RowShow::Never;
            let at = rows.iter().position(|r| r.id == "terminal").unwrap();
            assert!(move_before(rows, Spot::top(at), Spot::within(0, 0)));
        });
        // (a pinned folder can still be taken off the sidebar)
        assert_eq!(titles(&without_hidden(menu(), &m)), [tr("Kenar çubuğundan kaldır"), tr("Sürücüler bölümüne ekle")]);
    }

    #[test]
    fn open_with_is_told_from_open_by_its_rows() {
        let it = Item::Sub {
            hint: None,
            mnemonic: None,
            label: tr("Aç").into(),
            icon: MenuIcon::None,
            items: crate::fluent_menu::Sub::Pending { key: "openwith", fallback: None },
            click: None,
        };
        assert_eq!(id_of(&it, Which::Items), Some("open_with"));
        assert_eq!(id_of(&action("Aç"), Which::Items), Some("open"));
    }

    /// Reads the code that makes the menus: a command added there (by a merge, most likely) has to be added here.
    #[test]
    fn every_command_of_the_menus_is_listed() {
        let src = include_str!("ctx_menu.rs").replace("\r\n", "\n");
        let part = |from: &str, to: &str| {
            let a = src.find(from).unwrap_or_else(|| panic!("{from} is gone"));
            let b = a + src[a..].find(to).unwrap_or_else(|| panic!("{to} is gone"));
            &src[a..b]
        };
        let menus = [
            (Which::Items, part("    fn items_menu(", "\n    }\n")),
            (Which::Background, part("    fn background_menu(", "\n    }\n")),
        ];
        for (which, code) in menus {
            let mut found = 0;
            for start in ["Item::action(", "Item::sub(", "Item::sub_click(", "Item::Sub {"] {
                for (i, _) in code.match_indices(start) {
                    let rest = code[i + start.len()..].trim_start();
                    // the label comes first, or after `label:`
                    let rest = if start.ends_with('{') { rest.split_once("label:").map_or("", |(_, r)| r.trim_start()) } else { rest };
                    let Some(text) = rest.strip_prefix("t!(\"").and_then(|r| r.split_once('"')).map(|(t, _)| t) else { continue };
                    // (the rows inside the Git submenu)
                    if ["Git deposu başlat", "Depoyu klonla…"].contains(&text) {
                        continue;
                    }
                    found += 1;
                    let listed = known(which).iter().any(|k| k.labels.iter().any(|l| matches!(*l, Text(s) | Start(s) if s == text)));
                    assert!(listed, "{text:?} of {which:?} is missing from menu_layout");
                }
            }
            assert!(found > 12, "{which:?}: only {found} commands read");
        }
    }
}
