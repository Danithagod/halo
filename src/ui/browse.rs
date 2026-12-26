//! The directory explorer: a bar with the way here, places beside it, and the list.

use std::borrow::Cow;

use rune::{
    Cursor, Drag, El, GrowthSpec, Icon, PointerEvent, ScrollSpec, Span, Tx, col, el, row, text,
};
use rune_kit::{
    ControlSize, IconButton, IconButtonVariant, Kit, Menu, MenuItem, TextInput, context_menu,
};

use crate::app::browse::{browser, columns, row_key};
use crate::app::{State, page_key, write_key};
use crate::block::browse::{Browse, Do, Naming, Sort, disk, search};
use crate::hints::sentence;
use crate::plain::shown;
use crate::terminal::Pane;
use crate::theme::{self, space};
use crate::tiling::PaneId;
use crate::ui::icons;
use crate::ui::rows::{self, ROW_H, mark, small};

const BAR_H: f32 = 34.0;
const HEAD_H: f32 = 24.0;
const PLACES_W: f32 = 148.0;
const SIZE_W: f32 = 76.0;
const TIME_W: f32 = 128.0;
const SEARCH_W: f32 = 230.0;
/// Room for a folder's name in the way here, about.
const CRUMB_CHAR: f32 = 7.5;

fn button(k: &Kit, id: PaneId, icon: &'static Icon, label: &str, what: Do, on: bool) -> El {
    let button = IconButton::new(icon)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(label)
        .on_press(move |s: &mut State, tx: &mut Tx| s.browse_do(id, what, tx))
        .build(k)
        .key(format!("browse-{label}-{id}"));
    if on {
        button.border_sides([0.0, 0.0, 1.0, 0.0], k.c.text_accent)
    } else {
        button
    }
}

/// The way here. When it is too long, its start is left out. In a room smaller than reckoned with,
/// the folders before this one are cut first, so that this one can be read.
fn crumbs(k: &Kit, id: PaneId, b: &Browse, room: f32) -> El {
    let all = b.crumbs();
    let width = |name: &str| name.chars().count() as f32 * CRUMB_CHAR + 22.0;
    let (mut used, mut from) = (0.0, all.len());
    while from > 0 {
        used += width(&all[from - 1].0);
        if used > room && from < all.len() {
            break;
        }
        from -= 1;
    }
    let last = all.len().saturating_sub(1);
    let root_is_slash = all.first().is_some_and(|(n, _)| n == "/");
    let cut = (from > 0).then(|| text("…").font(k.ty.ui).color(k.c.text_faint));
    let parts = all
        .into_iter()
        .enumerate()
        .skip(from)
        .map(|(i, (name, path))| {
            let label = name.trim_end_matches(['\\', '/']);
            let label = if label.is_empty() { &name } else { label }.to_string();
            let gives = i < last || from == last;
            let fit = move |el: El| if gives { el.shrink().min_w(0.0) } else { el };
            let part = row()
                .key(format!("crumb-{i}"))
                .role("button")
                .label(format!("Go to {label}"))
                .h(22.0)
                .px(space::S)
                .items_center()
                .hit()
                .hover_fill(k.c.surface_hover)
                .on_press(move |s: &mut State, tx: &mut Tx| s.browse_to(id, path.clone(), tx))
                .child(
                    text(label)
                        .font(k.ty.ui)
                        .color(if i == last {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .shrink()
                        .truncate(),
                );
            let step = row()
                .key(format!("step-{i}"))
                .items_center()
                .children(
                    ((i > from || from > 0) && !(i == 1 && root_is_slash))
                        .then(|| text("/").font(k.ty.ui).color(k.c.text_faint)),
                )
                .child(fit(part));
            fit(step)
        });
    row()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .clip_rounded(0.0)
        .items_center()
        .children(cut)
        .children(parts)
}

/// The field for what to look for. `width` is all the room there is, if it is `None`.
fn search_field(k: &Kit, id: PaneId, b: &Browse, active: bool, width: Option<f32>) -> El {
    let on = b.typing || !b.text.text.is_empty();
    let field = TextInput::new(&b.text)
        .plain()
        .label("Search this folder and the ones in it")
        .placeholder("Search files")
        .leading_icon(k.glyph.search)
        .leading_icon_size(14.0)
        .height(24.0)
        .width(None)
        .on_edit_opt(move |s: &mut State| s.write_field(id))
        .on_change(move |s: &mut State, tx: &mut Tx| s.written(id, tx))
        .on_focus_change(move |s: &mut State, on, tx: &mut Tx| s.write_focus(id, on, tx))
        .build(k)
        .key(write_key(id))
        .grow(1.0);
    let field = row()
        .key("search")
        .h(26.0)
        .items_center()
        .fill(k.c.bg_deep)
        .border(
            1.0,
            if active {
                k.c.border_focus
            } else {
                k.c.border_muted
            },
        )
        .child(field)
        .children(on.then(|| button(k, id, k.glyph.close, "Clear", Do::Clear, false)));
    match width {
        Some(w) => field.w(w),
        None => field.grow(1.0).flex_basis(0.0).min_w(0.0),
    }
}

fn bar(k: &Kit, id: PaneId, b: &Browse, active: bool, width: f32) -> El {
    let step = |icon, label, what: Do| {
        let step = button(k, id, icon, label, what, false);
        if b.can(what) {
            step
        } else {
            step.opacity(0.35)
        }
    };
    let roomy = width >= 380.0;
    // In a narrow pane the search takes the place of the way here while it is used.
    let wide = width >= 620.0;
    let searching = b.typing || !b.query().is_empty();
    let covers = searching && !wide;
    let mut end = row().items_center().gap(space::S);
    if roomy && !covers {
        end = end
            .child(button(
                k,
                id,
                &icons::NEW_FOLDER,
                "New folder",
                Do::Name(Naming::Folder),
                false,
            ))
            .child(button(
                k,
                id,
                &icons::HIDE,
                "Hidden files",
                Do::Hidden,
                b.shows_hidden(),
            ));
    }
    if wide {
        end = end.child(search_field(k, id, b, active, Some(SEARCH_W)).ml(space::M));
    } else if !covers {
        end = end.child(button(k, id, k.glyph.search, "Search", Do::Search, false));
    }
    row()
        .w_full()
        .h(BAR_H)
        .px(space::M)
        .gap(space::M)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .child(
            row()
                .items_center()
                .gap(space::S)
                .child(step(&icons::LEFT, "Back", Do::Back))
                .child(step(&icons::RIGHT, "Forward", Do::Forward))
                .child(step(&icons::UP, "Up", Do::Up)),
        )
        .child(if covers {
            search_field(k, id, b, active, None)
        } else {
            let taken = [140.0, 200.0, 220.0 + SEARCH_W];
            crumbs(
                k,
                id,
                b,
                width - taken[usize::from(roomy) + usize::from(wide)],
            )
        })
        .child(end)
}

fn places(k: &Kit, id: PaneId, b: &Browse, terminal: Option<String>, pad: f32) -> El {
    let place = |key: String, icon: &'static Icon, name: &str, path: std::path::PathBuf| {
        let here = b.folder() == path;
        rows::line(here, pad)
            .key(key)
            .role("button")
            .label(format!("Go to {name}"))
            .gap(space::M)
            .on_press(move |s: &mut State, tx: &mut Tx| s.browse_to(id, path.clone(), tx))
            .child(mark(
                icon,
                if here {
                    k.c.text_accent
                } else {
                    k.c.text_faint
                },
            ))
            .child(
                text(name.to_string())
                    .font(k.ty.ui)
                    .color(if here { k.c.text_base } else { k.c.text_muted })
                    .shrink()
                    .truncate(),
            )
    };
    let own = b.places().iter().map(|p| {
        let icon = match p.name.as_str() {
            _ if p.drive => &icons::DRIVE,
            "Home" => &icons::HOME,
            "Desktop" => &icons::MONITOR,
            "Downloads" => &icons::DOWNLOAD,
            "Pictures" => &icons::PICTURE,
            _ => &icons::FOLDER,
        };
        place(format!("place-{}", p.name), icon, &p.name, p.path.clone())
    });
    col()
        .key(format!("places-{id}"))
        .role("group")
        .label("Places")
        .w(PLACES_W)
        .h_full()
        .py(space::S)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_muted)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .children(terminal.map(|t| {
            place(
                "place-terminal".into(),
                &icons::TERMINAL,
                "Terminal",
                crate::block::paths::clean(t.as_ref()),
            )
        }))
        .children(own)
}

/// The titles of the columns. A press sorts by one.
fn head(k: &Kit, id: PaneId, b: &Browse, [_, size, time]: [bool; 3], pad: f32) -> El {
    let (by, down) = b.sorted();
    let title = |name: &str, sort: Sort| {
        let on = by == Some(sort);
        let arrow = match (on, down) {
            (false, _) => "",
            (true, false) => " ↑",
            (true, true) => " ↓",
        };
        row()
            .key(format!("sort-{name}"))
            .role("button")
            .label(format!("Sort by {name}"))
            .h_full()
            .items_center()
            .hit()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut State, tx: &mut Tx| s.browse_do(id, Do::Sort(sort), tx))
            .child(
                text(format!("{name}{arrow}"))
                    .font(k.ty.small)
                    .color(if on { k.c.text_muted } else { k.c.text_faint }),
            )
    };
    row()
        .w_full()
        .h(HEAD_H)
        .px(pad)
        .gap(space::L)
        .items_center()
        .child(title("Name", Sort::Name).grow(1.0))
        .children(size.then(|| title("Size", Sort::Size).w(SIZE_W).justify_end()))
        .children(time.then(|| title("Modified", Sort::Modified).w(TIME_W)))
}

fn entry(s: &State, id: PaneId, i: usize, [_, size, time]: [bool; 3]) -> El {
    let k = theme::kit();
    let Some((b, item)) = s.browser(id).and_then(|b| Some((b, b.item(i)?))) else {
        return el();
    };
    let picked = b.is_picked(&item.name);
    let quiet = item.hidden || b.is_cut(&item.name);
    let (base, way) = (search::base(&item.name), search::parent(&item.name));
    let (base, way) = (shown(base), shown(way));
    // The marks are places in the name as it is.
    let as_it_is = matches!(base, Cow::Borrowed(_));
    let marks: Vec<Span> = (b.query().marks(&base).into_iter())
        .filter(|_| as_it_is)
        .map(|r| Span::new(r.start, r.end).color(k.c.text_accent))
        .collect();
    let base = base.into_owned();
    let (name, menu) = (item.name.clone(), item.name.clone());
    let label = if item.folder { "folder" } else { "file" };
    // Of several that are picked, the one the keys are at.
    let at = i == b.cursor() && picked && b.picked() > 1;
    rows::line(picked, s.chrome.pad_x)
        .role("option")
        .label(format!("{}, {label}", item.name))
        .a11y_selected(picked)
        .border_sides(
            [0.0, 0.0, 0.0, 2.0],
            if at {
                k.c.border_focus
            } else {
                k.c.border_focus.alpha(0.0)
            },
        )
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| s.browse_drag(id, &name, d, tx))
        .on_secondary_press_local(move |s: &mut State, ev: PointerEvent, tx: &mut Tx| {
            s.open_file_menu(id, Some(&menu), ev, tx);
        })
        .child(
            row()
                .grow(1.0)
                .flex_basis(0.0)
                .min_w(0.0)
                .gap(space::M)
                .items_center()
                .child(rows::icon_of(&item.name, item.folder, false, quiet))
                .child(rows::name(base, quiet, marks))
                .children(item.link.then(|| small("→".into())))
                .children(
                    (!way.is_empty())
                        .then(|| small(way.into_owned()).shrink().min_w(0.0).truncate()),
                ),
        )
        .children(size.then(|| {
            let label = if item.folder {
                String::new()
            } else {
                disk::size_label(item.size)
            };
            row().w(SIZE_W).justify_end().child(small(label))
        }))
        .children(time.then(|| {
            row().w(TIME_W).child(small(
                item.modified.map(disk::time_label).unwrap_or_default(),
            ))
        }))
}

pub fn build(s: &State, pane: &Pane, b: &Browse) -> El {
    let k = theme::kit();
    let id = pane.id;
    let shows = columns(pane.rect[2]);
    let pad = s.chrome.pad_x;
    let width = if pane.rect[2] > 0.0 {
        pane.rect[2]
    } else {
        280.0
    };
    let rows = col()
        .key(format!("entries-{id}"))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            b.len(),
            ROW_H,
            move |s: &State, i| {
                let b = s.pane(id).and_then(browser);
                b.map_or_else(|| row_key(""), |b| b.row_key(i)).into()
            },
            move |s: &State, i| entry(s, id, i, shows),
        )
        .virtual_rows_version((id, b.version));
    let list = col()
        .key(page_key(id))
        .role("listbox")
        .label("Files")
        .w_full()
        .grow(1.0)
        .flex_basis(0.0)
        .min_h(0.0)
        .hit()
        .on_secondary_press_local(move |s: &mut State, ev: PointerEvent, tx: &mut Tx| {
            s.open_file_menu(id, None, ev, tx);
        })
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(rows);
    let empty = b.empty().map(|why| rows::nothing(why, pad));
    let foot = row().shrink().child(
        text(sentence(&b.status()))
            .font(k.ty.small)
            .color(k.c.text_faint)
            .shrink()
            .truncate(),
    );
    let main = col()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .h_full()
        .child(head(k, id, b, shows, pad))
        .children(empty)
        .child(list)
        .child(
            foot.w_full()
                .h(HEAD_H)
                .px(pad)
                .items_center()
                .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted),
        );
    let terminal = s
        .terminal()
        .map(Pane::current_dir)
        .filter(|d| !d.is_empty());
    col()
        .key(format!("browse-{id}"))
        .w_full()
        .h_full()
        .min_h(0.0)
        .on_drop_files(move |s: &mut State, files, tx| s.drop_files(id, files, tx))
        .child(bar(k, id, b, s.writes_in(id), width))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .children(shows[0].then(|| places(k, id, b, terminal, pad)))
                .child(main),
        )
}

/// The menu of an item, or of the folder.
pub fn menu(s: &State, layer: &mut Vec<El>) {
    let Some(open) = &s.file_menu else {
        return;
    };
    let Some(b) = s.browser(open.pane) else {
        return;
    };
    let id = open.pane;
    let item = |label: &str, key: &str, what: Do| {
        MenuItem::new(label)
            .key(label)
            .shortcut(key)
            .on_select_tx(move |s: &mut State, tx: &mut Tx| s.browse_do(id, what, tx))
    };
    let mut menu: Menu = context_menu("file-menu", el(), Some(open.at)).label("Files");
    let many = b.targets().len() > 1;
    if open.item && !many {
        menu = menu.item(item("Open", "Enter", Do::Open));
        if b.on_found() {
            menu = menu.item(item("Go to its folder", "Ctrl+Enter", Do::Locate));
        }
        if b.on_file() {
            menu = menu.item(item("Open in its default app", "O", Do::System));
        }
    }
    let system = if cfg!(windows) {
        "Show in Windows Explorer"
    } else {
        "Show in the file manager"
    };
    menu = menu.item(item(system, "E", Do::Reveal)).separator();
    if !many {
        menu = menu
            .item(item("Terminal here", "T", Do::Terminal))
            .item(item(
                "Terminal in a new block",
                "Shift+T",
                Do::TerminalBeside,
            ))
            .item(item("New workspace here", "W", Do::Workspace))
            .separator();
    }
    if open.item {
        menu = menu
            .item(item("Copy", "Ctrl+C", Do::Copy))
            .item(item("Cut", "Ctrl+X", Do::Cut));
    }
    if b.can(Do::Paste) {
        menu = menu.item(item("Paste", "Ctrl+V", Do::Paste));
    }
    menu = menu
        .item(item("Copy the path", "Y", Do::CopyPath))
        .separator();
    if open.item {
        if !many {
            menu = menu
                .item(item("Rename", "R", Do::Name(Naming::Rename)))
                .separator();
        }
        menu = menu.item(item("Delete", "Del", Do::Delete).danger(true));
    } else {
        menu = menu
            .item(item("New folder", "N", Do::Name(Naming::Folder)))
            .item(item("New file", "Shift+N", Do::Name(Naming::File)));
    }
    menu.min_width(264.0)
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.file_menu = None;
            s.commit_layout(tx);
        })
        .build_overlay(theme::kit(), layer);
}
