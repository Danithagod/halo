//! The window that installs and removes Halo.

use rune::{Anim, Cx, El, Tx, col, el, icon, row, text};
use rune_kit::shell::WindowTitlebar;
use rune_kit::{Button, ButtonSkin, ButtonVariant, Checkbox};

use crate::setup::{Job, Setup, Step};
use crate::theme::{self, space};
use crate::ui::footer::fit_start;
use crate::ui::icons;

/// How much of a folder's name fits beside its button.
const FOLDER_CELLS: usize = 48;

/// What the window says under its title.
fn words(s: &Setup) -> String {
    let version = env!("CARGO_PKG_VERSION");
    match (&s.step, s.job) {
        (Step::Failed(_), Job::Install) => "Halo was not installed.".into(),
        (Step::Failed(_), Job::Remove) => "Halo was not removed.".into(),
        (Step::Working, _) if s.running => {
            "Closing Halo first. This can take a few seconds.".into()
        }
        (Step::Working, Job::Install) => "Copying files. A slow disk takes longer.".into(),
        (Step::Working, Job::Remove) => "Removing files.".into(),
        (Step::Done, _) => "Installed. Halo is in the Start menu.".into(),
        (Step::Ready, Job::Install) if s.there => {
            format!("Version {version} replaces the one in this folder.")
        }
        (Step::Ready, Job::Install) => format!("Version {version}, for your account only."),
        (Step::Ready, Job::Remove) => {
            "Removes Halo from this computer. Your settings, session and notes stay.".into()
        }
    }
}

/// The folder as one line has room for it.
fn short_folder(s: &Setup) -> String {
    fit_start(&s.folder.to_string_lossy(), FOLDER_CELLS)
}

/// What to know before saying yes, and whether it is a reason not to.
fn warning(s: &Setup) -> Option<(String, bool)> {
    // A long folder has no place to break the line at.
    let short = |why: &str| match s.folder.to_str() {
        Some(folder) if !folder.is_empty() => why.replace(folder, &short_folder(s)),
        _ => why.to_owned(),
    };
    match &s.step {
        Step::Failed(why) => Some((short(why), true)),
        Step::Ready => match &s.problem {
            Some(problem) => Some((short(problem), true)),
            None if s.running => Some((
                "Halo is running. This closes it and ends everything in its terminals.".into(),
                false,
            )),
            None => None,
        },
        _ => None,
    }
}

fn button(label: &str, key: &str, variant: ButtonVariant) -> Button {
    Button::new(label)
        .variant(variant)
        .shortcut(key)
        .skin_with(|skin| ButtonSkin {
            sheen: None,
            shadows: Vec::new(),
            ..skin
        })
}

/// The buttons for where things are.
fn buttons(s: &Setup) -> El {
    let k = theme::kit();
    let (no, yes) = match (&s.step, s.job) {
        (Step::Ready, Job::Install) if s.there => (Some("Cancel"), Some("Update")),
        (Step::Ready, Job::Install) => (Some("Cancel"), Some("Install")),
        (Step::Ready, Job::Remove) => (Some("Cancel"), Some("Remove")),
        (Step::Working, _) => (None, None),
        (Step::Done, _) => (Some("Close"), Some("Open Halo")),
        (Step::Failed(_), _) => (None, Some("Close")),
    };
    let no = no.map(|label| {
        button(label, "Esc", ButtonVariant::Ghost)
            .on_press(|s: &mut Setup, tx: &mut Tx| s.no(tx))
            .build(k)
            .key("no")
    });
    let yes = yes.map(|label| {
        button(label, "Enter", ButtonVariant::Contrast)
            .disabled(s.step == Step::Ready && s.problem.is_some())
            .on_press(|s: &mut Setup, tx: &mut Tx| s.yes(tx))
            .build(k)
            .key("yes")
    });
    row()
        .w_full()
        .gap(space::M)
        .justify_end()
        .children(no.into_iter().chain(yes))
}

/// The folder, and the button that changes it.
fn folder(s: &Setup) -> El {
    let k = theme::kit();
    let line = row()
        .w_full()
        .gap(space::M)
        .items_center()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .px(space::L)
                .py(space::M)
                .fill(theme::term().bg)
                .border(1.0, k.c.border_muted)
                .child(text(short_folder(s)).font(k.ty.ui).color(k.c.text_base)),
        )
        .children((s.job == Job::Install).then(|| {
            Button::new("Change")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut Setup, tx: &mut Tx| s.choose_folder(tx))
                .build(k)
                .key("change")
        }));
    col()
        .w_full()
        .gap(space::S)
        .child(text("Folder").font(k.ty.small).color(k.c.text_muted))
        .child(line)
}

pub fn view(s: &Setup, cx: &mut Cx<Setup>) -> El {
    let k = theme::kit();
    cx.caption_color(k.c.icon_base);
    let bar = WindowTitlebar::from_insets(cx.chrome_insets())
        .height(theme::TITLEBAR_H)
        .leading_padding(theme::GAP)
        .trailing_padding(theme::GAP)
        .fill(k.c.bg_deep)
        .build(k);

    let line = |t: String, color| text(t).font(k.ty.ui).color(color).wrap().w_full();
    let head = row()
        .w_full()
        .gap(space::XL)
        .items_center()
        .child(icon(&icons::MARK, 48.0).color(k.c.text_base).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(space::S)
                .child(text("Halo").font(k.ty.ui_medium).color(k.c.text_base))
                .child(line(words(s), k.c.text_muted)),
        );
    let warning = warning(s).map(|(what, bad)| {
        let color = if bad { k.c.danger.fg } else { k.c.warning.fg };
        line(what, color).key("warning")
    });
    let ready = s.step == Step::Ready;
    let desktop = (ready && s.job == Job::Install).then(|| {
        Checkbox::new(s.desktop)
            .label("Put Halo on the desktop too")
            .on_toggle(|s: &mut Setup| s.desktop = !s.desktop)
            .build(k)
            .key("desktop")
    });
    col()
        .key("setup")
        .w_full()
        .h_full()
        .fill(k.c.bg_deep)
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
        .child(bar)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .px(space::XXL)
                .pb(space::XXL)
                .gap(space::XXL)
                .child(head)
                .children(ready.then(|| folder(s)))
                .children(desktop)
                .children(warning)
                .child(el().grow(1.0))
                .child(buttons(s)),
        )
}
