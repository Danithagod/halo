//! The settings page and the list of keys.

use std::cell::RefCell;
use std::num::NonZeroU16;
use std::rc::Rc;

use rune::{El, GridRow, ScrollSpec, TextStyle, Tx, col, el, grid, icon, row, text};
use rune_kit::shell::{Sidebar, SidebarRow};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, NumberField,
    PopupItem, PopupList, SegmentedControl, TextInput,
};

use crate::app::{KEYS_INPUT_KEY, State};
use crate::config::settings::{GROUPS, KEYS, Kind, PROMPT, Setting, THEME, When};
use crate::config::{Config, Value};
use crate::hints::key;
use crate::palette::Action;
use crate::prompt::{self, STYLES};
use crate::terminal::grid_rows::RowStore;
use crate::theme::{self, LOOKS, space};
use crate::ui::icons;
use crate::ui::keys::{boxes, foot, hint};
use crate::ui::palette::search_card;

const LIST: &str = "keys-list";
/// The width of the text and number fields.
const FIELD_W: f32 = 200.0;
/// The width of the list of sections.
const SECTIONS_W: f32 = 168.0;
/// The width of the names in a list to pick from.
const NAMES_W: f32 = 120.0;
/// How big the window is at most, and the room around it when there is less.
const SIZE: [f32; 2] = [1000.0, 720.0];
const AROUND: [f32; 2] = [64.0, 88.0];

/// The control that changes a setting.
fn control(s: &State, k: &Kit, setting: &'static Setting) -> El {
    let Some(page) = &s.settings else { return el() };
    let (key, label) = (setting.key, setting.label);
    let id = format!("set-{key}");
    match &setting.kind {
        Kind::Switch(field) => {
            let on = *(field.get)(&s.config);
            // The kit's switch is round, whatever its theme says.
            SegmentedControl::new(&["off", "on"], Some(usize::from(on)))
                .key(id)
                .label(label)
                .flat()
                .fit()
                .on_pick(move |s: &mut State, i, tx| {
                    s.change(key, &Value::Bool(i == 1));
                    s.commit_layout(tx);
                })
                .build(k)
        }
        Kind::Choice { field, of } => {
            let now = (field.get)(&s.config);
            let of: &'static [&'static str] = of;
            let drawn: Vec<_> = of.iter().map(|c| icons::choice(key, c)).collect();
            SegmentedControl::new(of, of.iter().position(|c| c == now))
                .icons(&drawn)
                .key(id)
                .label(label)
                .flat()
                .fit()
                .on_pick(move |s: &mut State, i, tx| {
                    s.change(key, &Value::Str(of[i].to_string()));
                    s.commit_layout(tx);
                })
                .build(k)
        }
        Kind::Size { min, max, step, .. } => {
            let Some(state) = page.numbers.get(key) else {
                return el();
            };
            NumberField::new(state)
                .label(label)
                .range(f64::from(*min)..=f64::from(*max))
                .step(f64::from(*step))
                .allow_empty(false)
                .stepper(true)
                .width(Some(FIELD_W))
                .on_edit_opt(move |s: &mut State| s.settings.as_mut()?.numbers.get_mut(key))
                .on_commit_tx(move |s: &mut State, n, tx| {
                    if let Some(n) = n {
                        s.change(key, &Value::Float(n));
                        s.commit_layout(tx);
                    }
                })
                .build(k)
        }
        Kind::Count {
            min,
            max,
            step,
            unit,
            ..
        } => {
            let Some(state) = page.numbers.get(key) else {
                return el();
            };
            NumberField::new(state)
                .label(label)
                .range(*min as f64..=*max as f64)
                .step(*step as f64)
                .integer()
                .allow_empty(false)
                .suffix(*unit)
                .stepper(true)
                .width(Some(FIELD_W))
                .on_edit_opt(move |s: &mut State| s.settings.as_mut()?.numbers.get_mut(key))
                .on_commit_tx(move |s: &mut State, n, tx| {
                    if let Some(n) = n {
                        s.change(key, &Value::Int(n as i64));
                        s.commit_layout(tx);
                    }
                })
                .build(k)
        }
        Kind::Text { empty, .. } => {
            let Some(edit) = page.texts.get(key) else {
                return el();
            };
            TextInput::new(edit)
                .label(label)
                .placeholder(*empty)
                .width(Some(FIELD_W))
                .invalid(page.trouble.contains_key(key))
                .on_edit_opt(move |s: &mut State| s.settings.as_mut()?.texts.get_mut(key))
                .on_submit(move |s: &mut State, tx: &mut Tx| {
                    s.take_text(key);
                    s.commit_layout(tx);
                })
                .on_blur(move |s: &mut State, tx: &mut Tx| {
                    s.take_text(key);
                    tx.instant();
                })
                .build(k)
        }
    }
}

/// One of a list to pick from: its name, what it looks like, and a mark if it is the one in use.
fn pick_row(k: &Kit, key: String, title: &'static str, on: bool, action: Action, look: El) -> El {
    let mark = icon(&icons::CHECK, 14.0)
        .color(if on {
            k.c.text_accent
        } else {
            k.c.text_accent.alpha(0.0)
        })
        .a11y_hidden();
    row()
        .key(key)
        .role("radio")
        .label(title)
        .a11y_selected(on)
        .w_full()
        .py(space::S)
        .gap(space::L)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .hit()
        .focusable(true)
        .hover_fill(k.c.surface_hover)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.run_action(action, tx);
        })
        .child(row().w(10.0).h_full())
        .child(
            text(title)
                .font(k.ty.ui)
                .color(if on { k.c.text_accent } else { k.c.text_base })
                .w(NAMES_W),
        )
        .child(look.grow(1.0).flex_basis(0.0).min_w(0.0))
        .child(row().w(26.0).child(mark))
}

fn pick_list(key: &'static str, label: &'static str, rows: impl Iterator<Item = El>) -> El {
    col()
        .key(key)
        .role("radiogroup")
        .label(label)
        .w_full()
        .pt(space::M)
        .children(rows)
}

/// The start of a row's look: a piece of a terminal in the colors of a theme.
fn strip(t: &theme::TermColors) -> El {
    col().px(space::L).py(space::M).fill(t.bg).justify_center()
}

/// Every theme, one below the other, with a line of a terminal in its colors.
fn themes(s: &State, k: &Kit) -> El {
    let rows = LOOKS.iter().enumerate().map(|(i, look)| {
        let t = theme::term_of(i);
        let word = |of: &str, color| {
            text(of.to_string())
                .font(k.ty.small)
                .color(color)
                .a11y_hidden()
        };
        let line = row()
            .gap(space::M)
            .items_center()
            .child(word("~/halo", t.indexed[4]))
            .child(word("❯", t.indexed[5]))
            .child(word("cargo test", t.fg))
            .child(word("ok", t.indexed[2]))
            .child(el().grow(1.0))
            .children((1..7).map(|c| el().w(14.0).h(10.0).fill(t.indexed[c]).a11y_hidden()));
        pick_row(
            k,
            format!("theme-{}", look.name),
            look.title,
            s.config.theme == look.name,
            Action::Theme(i),
            strip(t).child(line),
        )
    });
    pick_list("themes", "Theme", rows)
}

/// How wide a sample of a prompt is.
const SAMPLE_COLS: NonZeroU16 = NonZeroU16::new(64).unwrap();

/// A sample of every style of prompt, and what it was drawn for.
struct Samples {
    look: usize,
    style: TextStyle,
    cell_w: f32,
    rows: Vec<Vec<Rc<GridRow>>>,
}

impl Samples {
    fn new(look: usize, style: TextStyle, cell_w: f32) -> Self {
        let rows = STYLES.iter().map(|prompt| {
            let sample = prompt::sample(prompt.name);
            let lines = NonZeroU16::new(sample.lines().count() as u16).unwrap_or(NonZeroU16::MIN);
            let mut screen = vt100::Parser::new(lines, SAMPLE_COLS, 0);
            screen.process(sample.as_bytes());
            let mut rows = RowStore::new();
            rows.sync(screen.screen_mut(), style, cell_w, None, None);
            rows.handles()
        });
        Self {
            look,
            style,
            cell_w,
            rows: rows.collect(),
        }
    }
}

/// The rows of the sample of `STYLES[index]`. They are made once for a theme and text size: the
/// same rows again cost nothing to draw.
fn sample_rows(s: &State, index: usize) -> Vec<Rc<GridRow>> {
    thread_local! {
        static SAMPLES: RefCell<Option<Samples>> = const { RefCell::new(None) };
    }
    let (look, style, cell_w) = (theme::now(), s.term_style, s.cell_w);
    SAMPLES.with_borrow_mut(|kept| {
        kept.take_if(|k| (k.look, k.style, k.cell_w) != (look, style, cell_w));
        let samples = kept.get_or_insert_with(|| Samples::new(look, style, cell_w));
        samples.rows[index].clone()
    })
}

/// A prompt with a command typed at it, drawn as the terminal draws it.
fn prompt_look(s: &State, index: usize) -> El {
    let rows = sample_rows(s, index);
    let (w, h) = (s.cell_w.max(1.0), s.cell_h.max(1.0));
    let height = h * rows.len() as f32;
    strip(theme::term())
        .clip_rounded(0.0)
        .child(grid(SAMPLE_COLS.get(), w, h, rows).h(height).a11y_hidden())
}

/// Every style of prompt.
fn prompts(s: &State, k: &Kit) -> El {
    let rows = STYLES.iter().enumerate().map(|(i, style)| {
        pick_row(
            k,
            format!("prompt-{}", style.name),
            style.title,
            s.config.prompt == style.name,
            Action::Prompt(i),
            prompt_look(s, i),
        )
    });
    let note = if s.config.shell_integration {
        "Open terminals change at their next prompt. cmd changes in new panes, and shows no branch."
    } else {
        "These need shell integration, which is off in the section Shell."
    };
    let color = if s.config.shell_integration {
        k.c.text_faint
    } else {
        k.c.warning.fg
    };
    col()
        .w_full()
        .child(pick_list("prompts", "Prompt", rows))
        .child(
            text(note)
                .font(k.ty.small)
                .color(color)
                .wrap()
                .py(space::L)
                .px(space::L),
        )
}

/// The start of a line for something that isn't a setting.
fn plain_row(k: &Kit, name: &'static str, about: &'static str) -> El {
    row()
        .w_full()
        .min_h(52.0)
        .gap(space::L)
        .items_center()
        .child(
            icon(&icons::KEYBOARD, 16.0)
                .color(k.c.icon_muted)
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(name).font(k.ty.ui).color(k.c.text_base))
                .child(
                    text(about)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .truncate(),
                ),
        )
}

fn setting_row(s: &State, k: &Kit, setting: &'static Setting, defaults: &Config) -> El {
    let trouble = s.settings.as_ref().and_then(|p| p.trouble.get(setting.key));
    let about = match (trouble, setting.when) {
        (Some(why), _) => text(why.clone()).color(k.c.danger.fg),
        (None, When::Now) => text(setting.about).color(k.c.text_faint),
        (None, When::NewPanes) => {
            text(format!("{}. For new panes", setting.about)).color(k.c.text_faint)
        }
        (None, When::Restart) => {
            text(format!("{}. After a restart", setting.about)).color(k.c.text_faint)
        }
    };
    let mut words = col()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .gap(space::S)
        .child(text(setting.label).font(k.ty.ui).color(k.c.text_base))
        .child(about.font(k.ty.small).truncate());
    words = words.shrink();
    let same = setting.same(&s.config, defaults);
    let mut line = row()
        .key(format!("row-{}", setting.key))
        .w_full()
        .min_h(52.0)
        .gap(space::L)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_muted)
        .children(icons::setting(setting.key).map(|i| {
            // Changed settings stand out.
            let color = if same {
                k.c.icon_muted
            } else {
                k.c.text_accent
            };
            icon(i, 16.0).color(color).a11y_hidden()
        }))
        .child(words);
    if !same {
        line = line.child(
            IconButton::new(&icons::RESET)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .label("Reset")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.reset(setting);
                    s.commit_layout(tx);
                })
                .build(k)
                .help("Back to the default")
                .key(format!("reset-{}", setting.key)),
        );
    }
    line.child(control(s, k, setting))
}

pub fn dialog(s: &State, [w, h]: [f32; 2], layer: &mut Vec<El>) {
    if s.settings.is_none() {
        return;
    }
    let k = theme::kit();
    let defaults = Config::default();
    let open = s.settings_section.min(GROUPS.len() - 1);
    let mut sections = Sidebar::new().label("Sections").header_padding(0.0, 0.0);
    for (i, (title, _)) in GROUPS.iter().enumerate() {
        sections = sections.child(
            SidebarRow::new(*title)
                .icon(icons::section(title))
                .selected(i == open)
                .height(30.0)
                .on_select(move |s: &mut State, tx: &mut Tx| {
                    s.settings_section = i;
                    s.commit_layout(tx);
                })
                .build(k)
                .key(format!("section-{i}")),
        );
    }
    let (title, list) = GROUPS[open];
    let rows = list.iter().map(|setting| match setting.key {
        THEME => themes(s, k),
        PROMPT => prompts(s, k),
        _ => setting_row(s, k, setting, &defaults),
    });
    let button = |label: &str, icon, action: Action| {
        Button::new(label)
            .icon(icon)
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.run_action(action, tx);
            })
            .build(k)
            .key(format!("settings-{}", action.name()))
    };
    let all_keys = (title == KEYS).then(|| {
        plain_row(k, "Every action", "See its keys, and change them").child(button(
            "Change keys",
            &icons::KEYBOARD,
            Action::Keys,
        ))
    });
    // Keyed by its section, so another one starts at its top.
    let page = col()
        .key(format!("settings-page-{open}"))
        .role("group")
        .label(title)
        .h_full()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .px(space::XL)
                .pb(space::XL)
                .children(rows)
                .children(all_keys),
        );
    let body = row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
        .child(
            col()
                .w(SECTIONS_W)
                .h_full()
                .pt(space::M)
                .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_muted)
                .child(sections.build(k)),
        )
        .child(page);
    Dialog::new("settings-card", "Settings")
        .open(true)
        .width((w - AROUND[0]).clamp(480.0, SIZE[0]))
        .height((h - AROUND[1]).clamp(320.0, SIZE[1]))
        .body_padded(false)
        .body_scrollable(false)
        .header_action(button("Open file", &icons::FILE, Action::SettingsFile))
        .child(body)
        .on_close_tx(|s: &mut State, tx: &mut Tx| s.close_settings(tx))
        .build(k, layer);
}

/// What there is to do or to know while keys are recorded.
fn recording(s: &State, k: &Kit, record: &crate::app::Record) -> El {
    let leader = s.keymap.leader.shown(s.keymap.leader);
    let (line, faint) = match (&record.taken, record.trouble) {
        (Some((chord, other)), _) => (
            format!("{} is “{}”", chord.shown(s.keymap.leader), other.label()),
            "Enter gives the keys away".to_string(),
        ),
        (None, Some(why)) => (why.to_string(), String::new()),
        (None, None) if record.leader => (format!("{leader} …"), "Now the key after it".into()),
        (None, None) => (
            format!("Press the new keys for “{}”", record.action.label()),
            format!("Any keys with Ctrl or Alt, or {leader} and then one more"),
        ),
    };
    let bad = record.taken.is_some() || record.trouble.is_some();
    col()
        .key("keys-record")
        .role("status")
        .w_full()
        .h(96.0)
        .px(space::XL)
        .gap(space::M)
        .justify_center()
        .items_start()
        .child(
            text(line)
                .font(k.ty.ui)
                .color(if bad { k.c.warning.fg } else { k.c.text_base })
                .truncate(),
        )
        .child(text(faint).font(k.ty.small).color(k.c.text_faint))
}

/// The card that lists every action with its keys.
pub fn keys(s: &State, win_w: f32, win_h: f32) -> Option<El> {
    let open = s.keys.as_ref()?;
    let k = theme::kit();
    let (total, selected) = (open.matches.len(), open.selected);
    if let Some(record) = &open.record {
        let hints = row().gap(space::XL);
        let hints = match record.taken {
            Some(_) => hints.child(hint(&key("Enter", "take them"))),
            None => hints,
        };
        return Some(search_card(
            "keys",
            "Keys",
            [win_w, win_h],
            text(record.action.label())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .px(space::L)
                .grow(1.0),
            String::new(),
            recording(s, k, record),
            hints.child(hint(&key("Esc", "cancel"))),
            |s, tx| s.close_keys(tx),
        ));
    }
    let (actions, keymap) = (open.matches.clone(), Rc::clone(&s.keymap));
    let input = TextInput::new(&open.query)
        .plain()
        .label("Keys")
        .placeholder("Name of an action, or its keys")
        .leading_icon(k.glyph.search)
        .active_descendant((total > 0).then(|| format!("{LIST}-option-{selected}")))
        .on_edit_opt(|s: &mut State| s.keys.as_mut().map(|k| &mut k.query))
        .on_change(|s: &mut State, tx: &mut Tx| {
            if let Some(keys) = &mut s.keys {
                keys.selected = 0;
            }
            s.list_keys();
            tx.instant();
        })
        .build(k);
    let list = PopupList::new(LIST, KEYS_INPUT_KEY)
        .label("Keys")
        .max_height(396.0)
        .row_radius(0.0)
        .empty_message("No matching action")
        // Only the rows on screen are made.
        .from_count_keyed(
            total,
            |i| i.to_string(),
            move |i| {
                let chords = keymap.chords(actions[i]).take(3);
                let keys = chords.map(|b| boxes(&b.chord.shown(keymap.leader)));
                let mut end = row().gap(space::L).items_center();
                if keymap.changed(actions[i]) {
                    end = end.child(text("changed").font(k.ty.small).color(k.c.text_base));
                }
                PopupItem::new(i.to_string(), actions[i].label()).trailing(end.children(keys))
            },
        )
        .active((total > 0).then_some(selected))
        .on_active(|s: &mut State, i| {
            if let Some(keys) = &mut s.keys {
                keys.selected = i;
            }
        })
        .on_choose(|s: &mut State, id, tx| {
            if let (Ok(i), Some(keys)) = (id.parse(), &mut s.keys) {
                keys.selected = i;
                s.record_keys(tx);
            }
        })
        .build_list(k);
    Some(search_card(
        "keys",
        "Keys",
        [win_w, win_h],
        input.key(KEYS_INPUT_KEY).grow(1.0),
        format!("{}/{total}", if total == 0 { 0 } else { selected + 1 }),
        list,
        foot([
            key("Enter", "new keys"),
            key("Del", "no keys"),
            key("Ctrl+Del", "reset"),
            key("Esc", "close"),
        ]),
        |s, tx| s.close_keys(tx),
    ))
}
