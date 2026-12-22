//! Settings › Right-click menu › "Context menu options": the commands of both right-click menus, each with its switch, in a list the
//! user puts in order by dragging, with lines, submenus and actions of their own (`menu_layout` keeps the list and makes the menu
//! follow it).

use gpui_kit::assets::IconName as L;
use gpui_kit::component::input::InputState;
use gpui_kit::component::{Icon, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::i18n::tx;
use crate::menu_layout::{self as layout, LINE, MORE, SUBMENU, Spot, Which};
use crate::quick_commands::{self, QuickCommand};
use crate::settings::{self, MenuRow, RowShow, Settings};
use crate::settings_view::{button, collecting, expander, found_mark, icon_button, menu_button, note_setting, switch};
use crate::t;
use crate::theme::{self, Palette};

/// Which of the two menus the list shows.
struct Shown(Which);
impl Global for Shown {}

/// A row being dragged. Its id is looked at again where it is dropped: the list may have changed under the drag.
#[derive(Clone)]
struct RowDrag {
    which: Which,
    from: Spot,
    id: String,
    title: SharedString,
}

impl Render for RowDrag {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        div().px_3().py_1p5().rounded(theme::RADIUS).bg(p.card_bg).border_1().border_color(p.accent).text_sm().text_color(p.text).shadow_md().child(self.title.clone())
    }
}

fn change(cx: &mut App, which: Which, f: impl FnOnce(&mut Vec<MenuRow>)) {
    settings::update(cx, |s| layout::edit(&mut s.menu, which, f));
}

fn shown(cx: &App) -> Which {
    cx.try_global::<Shown>().map_or(Which::Items, |s| s.0)
}

/// The command `title` was picked in the settings' search: the list shows the menu that has it.
pub(crate) fn show_menu_with(title: &str, cx: &mut App) {
    let menu = &cx.global::<Settings>().menu;
    let has = |which: Which| layout::rows(menu, which).iter().flat_map(|r| std::iter::once(r).chain(&r.rows)).any(|r| layout::name(r, which) == Some(title));
    let now = shown(cx);
    if let Some(w) = [Which::Items, Which::Background].into_iter().find(|&w| has(w))
        && !has(now)
    {
        cx.set_global(Shown(w));
    }
}

pub(crate) fn card(p: &Palette, s: &Settings, cx: &mut App) -> AnyElement {
    let which = shown(cx);
    let rows = layout::rows(&s.menu, which);
    let reset = layout::changed(&s.menu).then(|| button("menu-arrange-reset", p, t!("Sıfırla"), reset_menus));
    let pp = *p;
    // (the search looks through both menus, whichever is shown)
    let searched = collecting().then(|| [Which::Items, Which::Background].map(|w| (w, layout::rows(&s.menu, w))));
    expander(
        "ctx",
        p,
        L::SquareMenu,
        t!("Bağlam menüsü seçenekleri"),
        Some(t!("Menüde hangi komutların görüneceği")),
        reset,
        move || {
            if let Some(menus) = searched {
                note_commands(&menus);
                return Vec::new();
            }
            list(&pp, which, rows)
        },
        cx,
    )
}

fn note_commands(menus: &[(Which, Vec<MenuRow>)]) {
    let mut noted = std::collections::HashSet::new();
    for (which, rows) in menus {
        for r in rows.iter().flat_map(|r| std::iter::once(r).chain(&r.rows)) {
            if let Some(name) = layout::name(r, *which).filter(|n| noted.insert(n.to_string())) {
                note_setting(name, None);
            }
        }
    }
}

/// Asks first when actions the user wrote would go with the arrangement.
fn reset_menus(window: &mut Window, cx: &mut App) {
    let reset = |cx: &mut App| settings::update(cx, |s| layout::reset(&mut s.menu));
    if !layout::has_actions(&cx.global::<Settings>().menu) {
        return reset(cx);
    }
    crate::prompt::show(
        t!("Menüler ilk haline dönsün mü?"),
        Some(t!("Eklediğiniz kendi eylemleriniz de silinir.").to_string()),
        None,
        vec![
            crate::prompt::Button::new(t!("Sıfırla"), crate::prompt::Kind::Danger, move |_, _, cx| {
                reset(cx);
                Ok(())
            }),
            crate::prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

fn list(p: &Palette, which: Which, rows: Vec<MenuRow>) -> Vec<AnyElement> {
    let submenus: Vec<(usize, String)> = rows.iter().enumerate().filter(|(_, r)| r.id == SUBMENU).map(|(i, r)| (i, r.label.clone())).collect();
    let mut out = vec![head(p, which)];
    for (i, r) in rows.iter().enumerate() {
        out.extend(row(p, which, Spot::top(i), r, rows.len(), &submenus));
        if r.id == SUBMENU {
            for (c, child) in r.rows.iter().enumerate() {
                out.extend(row(p, which, Spot::within(i, c), child, r.rows.len(), &submenus));
            }
            out.push(end(p, which, Spot::within(i, r.rows.len()), t!("Bu alt menüye eklemek için komutu buraya bırakın")));
        }
    }
    out.push(end(p, which, Spot::top(rows.len()), t!("Menünün sonuna taşımak için buraya bırakın")));
    out
}

/// The two menus to choose from, and what can be added.
fn head(p: &Palette, which: Which) -> AnyElement {
    let tab = |id: &'static str, w: Which, label: &'static str| {
        div()
            .when(w == which, |d| d.rounded(theme::RADIUS_SM).border_1().border_color(p.accent))
            .child(button(id, p, label, move |window, cx| {
                cx.set_global(Shown(w));
                window.refresh();
            }))
    };
    h_flex()
        .px_4()
        .py_2()
        .gap_2()
        .flex_wrap()
        .items_center()
        .child(tab("menu-arrange-items", Which::Items, t!("Dosyalar ve klasörler")))
        .child(tab("menu-arrange-background", Which::Background, t!("Klasörün boş alanı")))
        .child(div().flex_1())
        .child(menu_button("menu-arrange-add", p, t!("Ekle"), move |cx| {
            let ic = MenuIcon::Lucide;
            vec![
                Item::action(t!("Eylem…"), ic(L::Play), move |w, cx| action_dialog(which, None, w, cx)),
                Item::sub(t!("Program komutu"), ic(L::AppWindow), programs(which, cx)),
                Item::action(t!("Ayraç"), ic(L::Minus), move |_, cx| change(cx, which, |r| layout::add_line(r, Spot::top(0)))),
                Item::action(t!("Yeni alt menü…"), ic(L::Menu), move |w, cx| name_dialog(which, None, None, w, cx)),
            ]
        }))
        .child(div().w_full().text_xs().text_color(p.text_secondary).child(t!("Komutları sürükleyerek sıralayın. Değişiklikler bir sonraki sağ tıkta geçerlidir.")))
        .into_any_element()
}

/// The commands of other programs that can be given a place: those seen in this menu since rustyfiles started.
fn programs(which: Which, cx: &mut App) -> Vec<Item> {
    let list = layout::programs_to_place(&cx.global::<Settings>().menu, which);
    if list.is_empty() {
        return vec![Item::action(t!("Önce bu sağ tık menüsünü bir kez açın"), MenuIcon::None, |_, _| {}).enabled(false)];
    }
    list.into_iter()
        .map(|(id, label)| Item::action(label.clone(), MenuIcon::Lucide(L::AppWindow), move |_, cx| change(cx, which, |rows| layout::add_program(rows, &id, &label))))
        .collect()
}

/// A number for a row's ids: no two rows of the list have the same.
fn key(s: Spot) -> usize {
    s.row * 1000 + s.child.map_or(0, |c| c + 1)
}

fn accept(d: Stateful<Div>, p: &Palette, which: Which, to: Spot) -> Stateful<Div> {
    let accent = p.accent;
    // (the line shows where the row will stand; none where it cannot go)
    d.drag_over::<RowDrag>(move |s, d: &RowDrag, _, _| {
        let fits = d.which == which && (to.child.is_none() || (d.id != SUBMENU && d.id != MORE));
        if fits { s.border_t_2().border_color(accent) } else { s }
    })
    .on_drop(move |d: &RowDrag, _, cx| {
        if d.which != which {
            return;
        }
        let d = d.clone();
        change(cx, which, move |rows| {
            if layout::at(rows, d.from).is_some_and(|r| r.id == d.id) {
                layout::move_before(rows, d.from, to);
            }
        });
    })
}

/// The place after the last row of the menu or of a submenu.
fn end(p: &Palette, which: Which, at: Spot, text: &'static str) -> AnyElement {
    let d = div()
        .id(("menu-arrange-end", key(at)))
        .mx_4()
        .when(at.child.is_some(), |d| d.ml(px(56.)))
        .px_2()
        .py_1()
        .text_xs()
        .text_color(p.text_tertiary)
        .child(text);
    accept(d, p, which, at).into_any_element()
}

/// None: a command this version does not know, which stays in the settings file and out of the list.
fn row(p: &Palette, which: Which, at: Spot, r: &MenuRow, count: usize, submenus: &[(usize, String)]) -> Option<AnyElement> {
    let k = key(at);
    let is_line = r.id == LINE;
    let title: SharedString = if is_line { t!("Ayraç").into() } else { layout::name(r, which)?.to_string().into() };
    let mark = (!is_line).then(|| title.clone());
    let drag = RowDrag { which, from: at, id: r.id.clone(), title: title.clone() };
    let words = if is_line {
        h_flex().flex_1().child(div().flex_1().h(px(1.)).bg(p.border))
    } else {
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .items_center()
            .text_sm()
            .when(r.show == RowShow::Never, |d| d.text_color(p.text_tertiary))
            .when(layout::is_program(r), |d| d.child(Icon::new(L::AppWindow).size(px(14.)).text_color(p.text_secondary)))
            .when(layout::is_action(r), |d| d.child(Icon::new(L::Play).size(px(14.)).text_color(p.text_secondary)))
            .when(r.id == SUBMENU, |d| d.child(Icon::new(L::Menu).size(px(14.)).text_color(p.text_secondary)))
            .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(title))
            .when(r.show == RowShow::Shift, |d| {
                d.child(
                    div()
                        .id(("menu-arrange-shift", k))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Shift+sağ tık ya da Shift+F10 ile gelir, ya da \"Sağ tık menüsünde her zaman tüm komutlar\" açıkken")).build(w, cx))
                        .child(t!("Shift ile")),
                )
            })
    };
    let control = if is_line {
        icon_button(("menu-arrange-remove", k), p, L::X, t!("Kaldır"), move |_, cx| change(cx, which, |rows| layout::remove(rows, at)))
    } else {
        let on = r.show != RowShow::Never;
        let (r, submenus) = (r.clone(), submenus.to_vec());
        h_flex()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .child(switch(("menu-arrange-switch", k), p, on, move |_, cx| settings::update(cx, |s| layout::switch(&mut s.menu, which, at, !on))))
            .child(more_button(k, p, move || row_menu(which, at, &r, count, &submenus)))
            .into_any_element()
    };
    let d = h_flex()
        .id(("menu-arrange", k))
        .mx_4()
        .when(at.child.is_some(), |d| d.ml(px(56.)))
        .px_2()
        .min_h(px(if is_line { 32. } else { 40. }))
        .gap_3()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .hover(|s| s.bg(p.hover))
        .on_drag(drag, |d: &RowDrag, _, _, cx| cx.new(|_| d.clone()))
        .child(Icon::new(L::Grip).size(px(14.)).text_color(p.text_tertiary))
        .child(words)
        .child(control);
    let d = match &mark {
        Some(t) => found_mark(t, p, d),
        None => d,
    };
    Some(accept(d, p, which, at).into_any_element())
}

/// The ⋯ at the end of a row, whose menu opens under it.
fn more_button(k: usize, p: &Palette, items: impl Fn() -> Vec<Item> + 'static) -> AnyElement {
    let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let seen = bounds.clone();
    div()
        .relative()
        .child(canvas(move |b, _, _| seen.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
        .child(icon_button(("menu-arrange-more", k), p, L::Ellipsis, t!("Diğer"), move |window, cx| {
            let b = bounds.get();
            fluent_menu::show(Menu { quick: Vec::new(), items: items() }, point(b.left(), b.bottom() + px(4.)), window, cx);
        }))
        .into_any_element()
}

/// What a row's ⋯ offers: showing it with Shift only, and every move the mouse can make, for those who use the keyboard.
fn row_menu(which: Which, at: Spot, r: &MenuRow, count: usize, submenus: &[(usize, String)]) -> Vec<Item> {
    let ic = MenuIcon::Lucide;
    let shift = r.show == RowShow::Shift;
    let with_shift = Item::action(t!("Yalnızca Shift ile göster"), MenuIcon::None, move |_, cx| {
        change(cx, which, |rows| {
            if let Some(r) = layout::at_mut(rows, at) {
                r.show = if shift { RowShow::Always } else { RowShow::Shift };
            }
        })
    });
    let mut v = vec![with_shift.checked(shift), Item::Separator];
    let here = at.child.unwrap_or(at.row);
    let to = move |i: usize| if at.child.is_some() { Spot::within(at.row, i) } else { Spot::top(i) };
    if here > 0 {
        v.push(Item::action(t!("Yukarı taşı"), ic(L::ArrowUp), move |_, cx| change(cx, which, |rows| {
            layout::move_before(rows, at, to(here - 1));
        })));
    }
    if here + 1 < count {
        v.push(Item::action(t!("Aşağı taşı"), ic(L::ArrowDown), move |_, cx| change(cx, which, |rows| {
            layout::move_before(rows, at, to(here + 2));
        })));
    }
    v.push(Item::action(t!("Üstüne ayraç ekle"), ic(L::Minus), move |_, cx| change(cx, which, |rows| layout::add_line(rows, at))));
    if at.child.is_some() {
        v.push(Item::action(t!("Alt menüden çıkar"), ic(L::CornerUpLeft), move |_, cx| change(cx, which, |rows| {
            layout::move_before(rows, at, Spot::top(at.row + 1));
        })));
    } else if layout::fits_submenu(r) {
        let mut subs: Vec<Item> = submenus
            .iter()
            .map(|(i, name)| {
                let i = *i;
                Item::action(name.clone(), ic(L::Menu), move |_, cx| change(cx, which, |rows| {
                    let end = rows.get(i).map_or(0, |r| r.rows.len());
                    layout::move_before(rows, at, Spot::within(i, end));
                }))
            })
            .collect();
        if !subs.is_empty() {
            subs.push(Item::Separator);
        }
        let id = r.id.clone();
        subs.push(Item::action(t!("Yeni alt menü…"), ic(L::Plus), move |w, cx| name_dialog(which, Some((at.row, id.clone())), None, w, cx)));
        v.push(Item::sub(t!("Alt menüye taşı"), ic(L::CornerDownRight), subs));
    }
    if layout::is_action(r) {
        v.push(Item::Separator);
        let r = r.clone();
        v.push(Item::action(t!("Düzenle…"), ic(L::Pencil), move |w, cx| action_dialog(which, Some((at, r.clone())), w, cx)));
        v.push(Item::action(t!("Bu eylemi sil"), ic(L::Trash), move |_, cx| change(cx, which, |rows| layout::remove(rows, at))));
    }
    if layout::is_program(r) {
        v.push(Item::Separator);
        v.push(Item::action(t!("Diğer seçeneklere geri koy"), ic(L::X), move |_, cx| change(cx, which, |rows| layout::remove(rows, at))));
    }
    if r.id == SUBMENU {
        v.push(Item::Separator);
        let label = r.label.clone();
        v.push(Item::action(t!("Alt menüyü yeniden adlandır…"), ic(L::Pencil), move |w, cx| name_dialog(which, None, Some((at.row, label.clone())), w, cx)));
        v.push(Item::action(t!("Alt menüyü kaldır, komutları kalsın"), ic(L::X), move |_, cx| change(cx, which, |rows| layout::remove(rows, at))));
    }
    v
}

/// Why an action cannot be saved as it is typed, if it cannot.
fn action_problem(which: Which, program: &str, arguments: &str, icon: &str) -> Option<String> {
    if !quick_commands::valid_program(program) {
        return Some(tx("Programın adını veya tam yolunu girin.", "Enter a program name or absolute path.").into());
    }
    if which == Which::Background && ["{selection}", "%sel%"].iter().any(|s| arguments.contains(s)) {
        return Some(t!("Klasörün boş alanında seçili dosya yoktur: {selection} yerine {folder} kullanın.").into());
    }
    if let Err(e) = crate::program_launch::split_arguments(arguments) {
        return Some(e.to_string());
    }
    if !icon.is_empty() && !std::path::Path::new(&rf_settings::quick_command::expand_path(icon)).is_absolute() {
        return Some(tx("Simge dosyasının tam yolunu girin.", "Enter the full path to an icon file.").into());
    }
    None
}

/// The form of an action of the user's own: a new one, or the one that stands at `current`.
fn action_dialog(which: Which, current: Option<(Spot, MenuRow)>, window: &mut Window, cx: &mut App) {
    let row = current.as_ref().map(|c| c.1.clone()).unwrap_or_default();
    let command = row.command.clone().unwrap_or(QuickCommand {
        label: String::new(),
        program: String::new(),
        // (what a new action is nearly always for: the files, or the folder)
        arguments: if which == Which::Items { "{selection}" } else { "{folder}" }.into(),
        icon: None,
        tooltip: String::new(),
        in_menu: false,
    });
    let mut field = |value: String, hint: &'static str| cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(hint));
    let name = field(row.label.clone(), t!("Boşsa programın adı"));
    let program = field(command.program, r"C:\Tools\tool.exe");
    let args = field(command.arguments, "--input {selection}");
    let kinds = field(row.extensions.clone(), t!("png, jpg (boşsa her şey)"));
    let icon = field(command.icon.unwrap_or_default(), tx("Program simgesini kullan", "Use the program's icon"));
    let error: Entity<Option<String>> = cx.new(|_| None);
    let first = std::cell::Cell::new(true);
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            name.focus_handle(cx).focus(window, cx);
        }
        let p = Palette::for_window(window);
        let (program_to, icon_to) = (program.clone(), icon.clone());
        let browse_program = button("menu-action-program", &p, tx("Gözat…", "Browse…"), move |w, cx| {
            quick_commands::pick_file(program_to.clone(), t!("Program seçin"), t!("Programlar"), "*.exe;*.bat;*.cmd;*.com;*.lnk", w, cx)
        });
        let browse_icon = button("menu-action-icon", &p, tx("Gözat…", "Browse…"), move |w, cx| quick_commands::pick_icon(icon_to.clone(), w, cx));
        let beside = |input: &Entity<InputState>, b: AnyElement| h_flex().items_center().gap_2().child(div().flex_1().min_w_0().child(crate::text_menu::input(input))).child(b);
        let (name_in, program_in, args_in, kinds_in, icon_in) = (name.clone(), program.clone(), args.clone(), kinds.clone(), icon.clone());
        let (err, current) = (error.clone(), current.clone());
        dialog
            .title(t!("Sağ tık menüsü eylemi"))
            .bg(p.card_bg)
            .width(px(500.))
            .show_cancel(true)
            .child(
                v_flex()
                    .gap_2()
                    .child(t!("Ad"))
                    .child(crate::text_menu::input(&name))
                    .child(tx("Program yolu veya PATH üzerindeki adı", "Program path or name on PATH"))
                    .child(beside(&program, browse_program))
                    .child(tx("Bağımsız değişkenler (isteğe bağlı)", "Arguments (optional)"))
                    .child(crate::text_menu::input(&args))
                    .child(div().text_sm().child(tx(
                        "{folder} açık klasörü, {selection} seçilen her yolu ayrı bir bağımsız değişken olarak ekler.",
                        "{folder} passes the current folder. {selection} passes each selected path as a separate argument.",
                    )))
                    .when(which == Which::Items, |d| d.child(t!("Yalnızca bu uzantılar için (isteğe bağlı)")).child(crate::text_menu::input(&kinds)))
                    .child(tx("Simge (isteğe bağlı)", "Icon (optional)"))
                    .child(beside(&icon, browse_icon))
                    .children(error.read(cx).clone().map(|msg| div().text_color(rgb(0xd84949)).child(msg))),
            )
            .on_ok(move |_, _, cx| {
                let text = |i: &Entity<InputState>, cx: &App| i.read(cx).value().trim().to_owned();
                let program = text(&program_in, cx).trim_matches('"').to_owned();
                let icon = text(&icon_in, cx).trim_matches('"').to_owned();
                let arguments = text(&args_in, cx);
                if let Some(message) = action_problem(which, &program, &arguments, &icon) {
                    err.update(cx, |e, cx| {
                        *e = Some(message);
                        cx.notify();
                    });
                    cx.refresh_windows();
                    return false;
                }
                let command = QuickCommand { label: String::new(), program, arguments, icon: (!icon.is_empty()).then_some(icon), tooltip: String::new(), in_menu: false };
                let label = Some(text(&name_in, cx)).filter(|n| !n.is_empty()).unwrap_or_else(|| command.name().to_owned());
                let kinds = crate::settings_view::normalize_exts(&text(&kinds_in, cx));
                let current = current.clone();
                change(cx, which, move |rows| match current {
                    Some((at, old)) => {
                        // (the list may have changed under the dialog)
                        if let Some(r) = layout::at_mut(rows, at).filter(|r| r.id == old.id) {
                            (r.label, r.extensions, r.command) = (label, kinds, Some(command));
                        }
                    }
                    None => layout::add_action(rows, label, kinds, command),
                });
                true
            })
    });
}

/// Asks for a submenu's name: of a new one (with the command at `with` moved into it), or of the one at `rename`.
fn name_dialog(which: Which, with: Option<(usize, String)>, rename: Option<(usize, String)>, window: &mut Window, cx: &mut App) {
    let title = if rename.is_some() { t!("Alt menüyü yeniden adlandır") } else { t!("Yeni alt menü") };
    let initial = rename.as_ref().map(|r| r.1.clone()).unwrap_or_default();
    crate::prompt::show(
        title,
        None,
        Some((initial, t!("Alt menünün adı").to_string())),
        vec![
            crate::prompt::Button::new(t!("Kaydet"), crate::prompt::Kind::Primary, move |value, _, cx| {
                let name = value.unwrap_or_default().trim().to_string();
                if name.is_empty() {
                    return Err(t!("Bir ad yazın").to_string());
                }
                change(cx, which, |rows| match (&rename, &with) {
                    (Some((i, _)), _) => {
                        if let Some(r) = rows.get_mut(*i).filter(|r| r.id == SUBMENU) {
                            r.label = name;
                        }
                    }
                    (None, Some((i, id))) if rows.get(*i).is_some_and(|r| r.id == *id) => {
                        layout::add_submenu(rows, *i, &name);
                        layout::move_before(rows, Spot::top(i + 1), Spot::within(*i, 0));
                    }
                    _ => layout::add_submenu(rows, 0, &name),
                });
                Ok(())
            }),
            crate::prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::{Which, action_problem};

    #[test]
    fn an_action_is_checked_before_it_is_saved() {
        let ok = |which, program: &str, args: &str, icon: &str| action_problem(which, program, args, icon).is_none();
        assert!(ok(Which::Items, r"C:\Tools\a b.exe", "--in {selection}", ""));
        assert!(ok(Which::Items, "notepad", "", r"%SystemRoot%\notepad.exe"));
        assert!(ok(Which::Background, "notepad", "{folder}", ""));
        assert!(!ok(Which::Background, "notepad", "{selection}", ""), "nothing is selected there");
        assert!(!ok(Which::Items, "", "", ""));
        assert!(!ok(Which::Items, r"tools\tool.exe", "", ""));
        assert!(!ok(Which::Items, "notepad", "", "icon.ico"));
    }
}
