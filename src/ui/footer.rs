//! The line at the bottom of the window. Where you are is at the left, or for a moment what just
//! happened. The keys that are of use now are at the right, a few at a time.

use std::borrow::Cow;

use rune::{Color, El, col, el, row, text};

use crate::app::{State, Target, Toast};
use crate::block::repo::Branch;
use crate::block::{fit, text_width};
use crate::hints::{Hint, key, sentence};
use crate::palette::Action;
use crate::terminal::short_cwd;
use crate::theme::{self, space};
use crate::ui::keys::{boxes, boxes_w, hint, hint_w, words_w};
use crate::ui::side_tabs::MARK;

/// Keys of a pane that the footer shows, before the one for all of them.
const KEYS_MAX: usize = 3;
/// Letters of a folder and of a branch.
const FOLDER_MAX: usize = 44;
const BRANCH_MAX: usize = 24;

/// What there is to say now.
#[derive(Default)]
struct Now {
    /// In place of where you are.
    message: Option<Cow<'static, str>>,
    /// The key that does what the message says.
    by: Option<&'static str>,
    /// Beside where you are.
    note: &'static str,
    keys: Vec<Hint>,
    /// What is typed doesn't go to the pane.
    held: bool,
}

fn now(s: &State) -> Now {
    let held = |message: Option<Cow<'static, str>>, keys: Vec<Hint>| Now {
        message,
        keys,
        held: true,
        ..Now::default()
    };
    let opens = |what: String| Now {
        message: Some(what.into()),
        by: Some("Ctrl+Click"),
        ..Now::default()
    };
    if s.move_mode {
        return held(
            Some("Send this pane to a workspace".into()),
            vec![key("1–9", "which one"), key("Esc", "cancel")],
        );
    }
    if let Some(drag) = s.pane_drag {
        let message = match drag.target {
            Some(Target::Workspace(i)) => {
                let name = s.workspaces.get(i).map_or("", |w| w.name.as_str());
                format!("Moves the pane to {name}").into()
            }
            Some(Target::Pane { side: None, .. }) => "Swaps the two panes".into(),
            Some(Target::Pane { .. }) => "Splits this pane".into(),
            None => "Drop on an edge to split, in the middle to swap, on a tab to move".into(),
        };
        return held(Some(message), Vec::new());
    }
    if s.leader {
        return held(Some("Press a key".into()), vec![key("Esc", "cancel")]);
    }
    if s.find.is_some() {
        return Now {
            keys: vec![
                key("Enter", "next"),
                key("Shift+Enter", "previous"),
                key("Esc", "close"),
            ],
            ..Now::default()
        };
    }
    if let Some(url) = s.hovered_url() {
        return opens(crate::terminal::links::told(url));
    }
    if let Some(file) = s.hovered_file() {
        return opens(crate::plain::shown(&file).to_string());
    }
    if let Some(mut hints) = s.block_hints() {
        hints.keys.truncate(KEYS_MAX);
        hints.keys.extend(s.keymap.keys_window("all keys"));
        return Now {
            note: hints.note,
            keys: hints.keys,
            ..Now::default()
        };
    }
    let mut keys = Vec::new();
    if s.ws().is_some_and(|w| w.zoomed.is_some()) {
        keys.push(Hint {
            keys: s.keymap.hint(Action::Zoom).into(),
            does: "show all panes".into(),
        });
    }
    keys.extend(s.keymap.normal.iter().cloned());
    Now {
        keys,
        ..Now::default()
    }
}

/// What just happened, unless there is something more important to say. A program can bring that
/// up, but not in place of where a link really leads.
fn news(s: &State) -> Option<&Toast> {
    s.toast.as_ref().filter(|_| s.hovered_url().is_none())
}

/// The message in the footer.
#[cfg(test)]
pub fn says(s: &State) -> String {
    let message = || now(s).message.unwrap_or_default().into_owned();
    news(s).map_or_else(message, |t| t.text.clone())
}

/// A branch: its name, a mark when something was changed, and how far it is from the server's.
pub fn branch(b: &Branch, color: Color) -> El {
    let k = theme::kit();
    let small = |t: String| text(t).font(k.ty.small).color(color);
    let away = |n: usize, sign| (n > 0).then(|| small(format!("{sign}{n}")));
    row()
        .items_center()
        .gap(space::M)
        .child(small(fit(&b.name, BRANCH_MAX)))
        .children(b.changed.then(|| el().size(4.0, 4.0).fill(k.c.warning.fg)))
        .children(away(b.ahead, "↑"))
        .children(away(b.behind, "↓"))
}

fn branch_w(b: &Branch) -> f32 {
    let away = |n: usize| {
        if n > 0 {
            words_w(&format!("↑{n}")) + space::M
        } else {
            0.0
        }
    };
    let mark = if b.changed { 4.0 + space::M } else { 0.0 };
    words_w(&fit(&b.name, BRANCH_MAX)) + mark + away(b.ahead) + away(b.behind)
}

/// Where you are, and how wide that is.
fn place(s: &State, note: &str) -> (El, f32) {
    let k = theme::kit();
    let mut parts = row().items_center().gap(space::M);
    let mut width = 0.0;
    let mut add = |part: El, w: f32| {
        parts = std::mem::replace(&mut parts, row()).child(part);
        width += w + space::M;
    };
    let mut say = |words: String, color: Color| {
        let w = words_w(&words);
        add(text(words).font(k.ty.small).color(color), w);
    };
    // Tabs say this, where there are any.
    if !s.chrome.command_bar && s.workspaces.len() > 1 {
        say(
            format!("{}/{}", s.active_ws + 1, s.workspaces.len()),
            k.c.text_faint,
        );
    }
    let here = s.here();
    if let Some(pane) = here {
        let folder = short_cwd(crate::app::branches::folder_of(pane));
        say(fit_start(&folder, FOLDER_MAX), k.c.text_muted);
    }
    if !note.is_empty() {
        say(note.into(), k.c.text_faint);
    }
    if !s.parked.is_empty() {
        say(format!("{} parked", s.parked.len()), k.c.text_faint);
    }
    if let Some(now) = s.meters.now {
        say(format!("cpu {}%", now.processor), k.c.text_faint);
        say(format!("mem {}%", now.memory), k.c.text_faint);
    }
    if let Some(b) = here.and_then(|p| s.branch_of(p)) {
        add(branch(b, k.c.text_faint), branch_w(b));
    }
    (parts, width)
}

/// `path` cut at its start, as its end says more.
pub fn fit_start(path: &str, max: usize) -> String {
    if text_width(path) <= max {
        return path.into();
    }
    let mut chars: Vec<char> = path.chars().rev().collect();
    while !chars.is_empty() && text_width(&chars.iter().collect::<String>()) >= max {
        chars.pop();
    }
    chars.push('…');
    chars.into_iter().rev().collect()
}

/// How many of `keys` fit into `room`. The last one, for all keys, is the last to go.
fn fitting(keys: Vec<Hint>, room: f32) -> Vec<Hint> {
    let mut left = room;
    let mut fits = |hint: &Hint| {
        left -= hint_w(hint) + space::XL;
        left >= 0.0
    };
    let mut keys = keys;
    let Some(last) = keys.pop().filter(|k| fits(k)) else {
        return Vec::new();
    };
    let shown = keys.iter().take_while(|k| fits(k)).count();
    keys.truncate(shown);
    keys.push(last);
    keys
}

/// With the footer hidden, it is only there while it has something to say.
pub fn overlay(s: &State, win_w: f32) -> Option<El> {
    let says = s.toast.is_some()
        || s.leader
        || s.move_mode
        || s.pane_drag.is_some()
        || s.hovered_url().is_some();
    let k = theme::kit();
    (says && !s.chrome.status_rail).then(|| {
        el().key("footer-over")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .fill(k.c.bg_deep)
            .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
            .child(bar(s, win_w))
    })
}

pub fn bar(s: &State, win_w: f32) -> El {
    let k = theme::kit();
    let now = now(s);
    let news = news(s);
    let by = now.by.filter(|_| news.is_none());
    let next = news.and_then(|n| n.next.as_ref());
    let news = news.map(|n| Cow::Owned(n.text.clone()));
    let pad = theme::GAP + s.chrome.pad_x;
    let room = win_w - 2.0 * pad - space::XL;
    let (left, width) = match news.or(now.message) {
        Some(message) => {
            let mut width = words_w(&message);
            let mut line = row().items_center().gap(space::M).w_full().min_w(0.0);
            if now.held {
                line = line.child(el().size(MARK, MARK).fill(k.c.border_focus));
                width += MARK + space::M;
            }
            if let Some(by) = by {
                line = line.child(boxes(by));
                width += hint_w(&key(by, ""));
            }
            let words = text(sentence(&message))
                .key("footer-says")
                .font(k.ty.small)
                .color(k.c.text_base)
                .shrink()
                .min_w(0.0)
                .truncate();
            line = line.child(words);
            if let Some(next) = next {
                line = line.child(hint(next).pl(space::M));
                width += 2.0 * space::M + hint_w(next);
            }
            (line, width)
        }
        None => place(s, now.note),
    };
    let keys = fitting(now.keys, room - width);
    row()
        .key("footer")
        .role("status")
        .w_full()
        .h(s.chrome.status_h)
        // In line with what is in the panes.
        .px(pad)
        .gap(space::XL)
        .items_center()
        .child(
            row()
                .key("footer-place")
                .grow(1.0)
                .flex_basis(0.0)
                .min_w(0.0)
                .items_center()
                .child(left),
        )
        .child(
            row()
                .key("footer-keys")
                .gap(space::XL)
                .items_center()
                .children(keys.iter().map(hint)),
        )
}

/// What the leader is for, above the footer until a key is pressed.
pub fn commands(s: &State) -> Option<El> {
    if !s.leader {
        return None;
    }
    let k = theme::kit();
    let columns = s.keymap.after.iter().map(|(name, hints)| {
        let keys_w = hints.iter().map(boxes_w).fold(0.0, f32::max).ceil();
        let rows = hints.iter().map(|h| {
            row()
                .h(24.0)
                .gap(space::L)
                .items_center()
                .child(row().w(keys_w).child(boxes(&h.keys)))
                .child(text(h.sentence()).font(k.ty.small).color(k.c.text_muted))
        });
        col()
            .child(
                text(*name)
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .pb(space::S),
            )
            .children(rows)
    });
    Some(
        row()
            .key("leader-keys")
            .role("group")
            .label("Keys after the leader")
            .pin(None, None, Some(theme::GAP), Some(s.chrome.status_h + 1.0))
            .px(space::XL)
            .py(space::L)
            .gap(space::XXL)
            .items_start()
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_strong)
            .children(columns),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_leave_from_the_end_and_the_last_one_stays() {
        let all = || {
            vec![
                key("Enter", "open"),
                key("Space", "preview"),
                key("/", "search"),
                key("F1", "all keys"),
            ]
        };
        let count = |room| fitting(all(), room).len();
        assert_eq!(count(1000.0), 4);
        assert_eq!(count(10.0), 0);
        let one = hint_w(&key("F1", "all keys")) + space::XL;
        assert_eq!(fitting(all(), one + 0.1), [key("F1", "all keys")]);
        let two = one + hint_w(&key("Enter", "open")) + space::XL;
        assert_eq!(
            fitting(all(), two + 0.1),
            [key("Enter", "open"), key("F1", "all keys")]
        );
    }

    #[test]
    fn a_long_path_keeps_its_end() {
        assert_eq!(fit_start("~/a/b", 10), "~/a/b");
        assert_eq!(fit_start("~/documents/github/halo", 12), "…github/halo");
        assert_eq!(text_width(&fit_start(&"日本".repeat(20), 11)), 11);
    }
}
