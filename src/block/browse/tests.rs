use std::fs;

use super::*;
use crate::block::project::tests::Sample;

/// A folder with `b2.txt`, `b10.txt`, `a.png`, `.env`, `sub/` and `sub/in.txt`.
fn folder(name: &str) -> Sample {
    let p = Sample::new(name);
    for entry in fs::read_dir(&p.0).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }
    fs::create_dir(p.0.join("sub")).unwrap();
    for (file, text) in [
        ("b2.txt", "22"),
        ("b10.txt", "1"),
        ("a.png", "333"),
        ("sub/in.txt", "in"),
    ] {
        fs::write(p.0.join(file), text).unwrap();
    }
    p
}

fn open(p: &Sample) -> Browse {
    CLIP.take();
    let mut b = Browse::new(&p.0.to_string_lossy(), None);
    b.poll(true);
    b
}

fn names(b: &Browse) -> Vec<&str> {
    (0..b.len())
        .map(|r| b.item(r).unwrap().name.as_str())
        .collect()
}

fn press(b: &mut Browse, key: Key, ctrl: bool, shift: bool) -> Vec<Ask> {
    let mut asks = Vec::new();
    let press = Press {
        key: &key,
        ctrl,
        alt: false,
        shift,
    };
    assert!(b.key(&press, &mut asks), "{key:?}");
    b.poll(true);
    // The read that a change asks for.
    b.poll(true);
    asks
}

fn typed(b: &mut Browse, text: &str) -> Vec<Ask> {
    press(b, Key::Text(text.into()), false, false)
}

/// Type this into the search.
fn look(b: &mut Browse, text: &str) {
    b.text = TextEdit::new(text);
    b.written(&mut Vec::new());
    b.poll(true);
}

fn select(b: &mut Browse, all: &[&str]) {
    for (i, name) in all.iter().enumerate() {
        let row = b.row_of(name).unwrap();
        b.pick(row, false, i > 0);
    }
}

fn act(b: &mut Browse, what: Do) -> Vec<Ask> {
    let mut asks = Vec::new();
    b.act(what, &mut asks);
    b.poll(true);
    b.poll(true);
    asks
}

#[test]
fn a_folder_is_listed_sorted_and_filtered() {
    let p = folder("browse-list");
    let mut b = open(&p);
    // Folders first, and numbers by their value.
    assert_eq!(names(&b), ["sub", "a.png", "b2.txt", "b10.txt"]);
    assert_eq!(b.status(), "1 folder, 3 files");
    act(&mut b, Do::Sort(Sort::Size));
    assert_eq!(names(&b), ["sub", "a.png", "b2.txt", "b10.txt"]);
    act(&mut b, Do::Sort(Sort::Size));
    assert_eq!(names(&b), ["sub", "b10.txt", "b2.txt", "a.png"]);
    act(&mut b, Do::Sort(Sort::Name));
    assert_eq!(b.sorted(), (Some(Sort::Name), false));

    // What is typed is no command: `n` would ask for a folder.
    typed(&mut b, "/");
    assert!(b.typing && b.writes());
    let mut asks = Vec::new();
    let n = Key::Text("n".into());
    let press = |key, ctrl| Press {
        key,
        ctrl,
        alt: false,
        shift: false,
    };
    assert!(!b.key(&press(&n, false), &mut asks) && asks.is_empty());
    look(&mut b, "B1");
    assert_eq!(names(&b), ["b10.txt"]);
    // The first match is the one that Enter opens.
    assert_eq!(b.targets(), [p.0.join("b10.txt")]);
    look(&mut b, "B1n");
    assert!(b.empty().unwrap().contains("B1n") && b.targets().is_empty());
    look(&mut b, "b");
    assert_eq!(b.targets(), [p.0.join("b2.txt")]);
    super::Block::key(&mut b, &press(&Key::Escape, false), &mut asks);
    assert!(!b.typing && b.text.text.is_empty());
    assert_eq!(b.len(), 4);
}

#[test]
fn a_search_goes_through_the_folders_below() {
    let p = folder("browse-search");
    let deep = p.0.join("sub").join("deep");
    fs::create_dir(&deep).unwrap();
    fs::create_dir(p.0.join("node_modules")).unwrap();
    for file in ["sub/b1.txt", "sub/deep/a b.txt", "node_modules/b0.txt"] {
        fs::write(p.0.join(file), "x").unwrap();
    }
    let way = |path: &str| path.replace('/', std::path::MAIN_SEPARATOR_STR);
    let mut b = open(&p);
    typed(&mut b, "/");
    look(&mut b, "b txt");
    // What is here is first, and hidden files stay hidden.
    let all = [
        "b2.txt",
        "b10.txt",
        "node_modules/b0.txt",
        "sub/b1.txt",
        "sub/deep/a b.txt",
        "sub/in.txt",
    ];
    assert_eq!(names(&b), all.map(way));
    assert_eq!(b.status(), "6 found, subfolders included");
    // More letters need no second look.
    let search = b.search;
    look(&mut b, "b1 txt");
    assert_eq!(names(&b), [way("b10.txt"), way("sub/b1.txt")]);
    assert!(b.complete.is_some() && b.searcher.is_none());
    look(&mut b, "b txt");
    assert_eq!(b.len(), 6);
    assert!(b.search > search);
    look(&mut b, "deep/a");
    assert_eq!(names(&b), [way("sub/deep/a b.txt")]);

    // Down is another one, which stays selected.
    look(&mut b, "txt");
    press(&mut b, Key::Down, false, false);
    let second = names(&b)[1].to_string();
    assert_eq!(b.targets(), [p.0.join(&second)]);
    // A name is only its last part.
    look(&mut b, "a b");
    let asks = act(&mut b, Do::Name(Naming::Rename));
    assert_eq!(asks, [Ask::Name(Naming::Rename, "a b.txt".into())]);
    b.named(Naming::Rename, "ab.txt");
    b.poll(true);
    b.poll(true);
    assert!(deep.join("ab.txt").is_file());
    look(&mut b, "ab.t");
    assert!(b.on_found());
    let asks = press(&mut b, Key::Enter, false, false);
    let opened = |a: &Ask| matches!(a, Ask::View { path, .. } if *path == deep.join("ab.txt"));
    assert!(asks.iter().any(opened), "{asks:?}");
    // To where it is, with the search over.
    press(&mut b, Key::Enter, true, false);
    assert_eq!(b.folder(), deep);
    assert_eq!(b.targets(), [deep.join("ab.txt")]);
    assert!(!b.typing && b.query().is_empty());
}

#[test]
fn folders_open_and_the_way_back_is_kept() {
    let p = folder("browse-go");
    let mut b = open(&p);
    // The first key only selects.
    press(&mut b, Key::Down, false, false);
    assert_eq!(b.targets(), [p.0.join("sub")]);
    press(&mut b, Key::Enter, false, false);
    assert_eq!(b.folder(), p.0.join("sub"));
    assert_eq!(names(&b), ["in.txt"]);
    assert_eq!(b.crumbs().last().unwrap().0, "sub");
    press(&mut b, Key::Backspace, false, false);
    assert_eq!(b.folder(), p.0);
    // On the folder it came out of.
    assert_eq!(b.targets(), [p.0.join("sub")]);
    typed(&mut b, "[");
    assert_eq!(b.folder(), p.0.join("sub"));
    typed(&mut b, "]");
    assert_eq!(b.folder(), p.0);
    assert!(!b.can(Do::Forward));

    select(&mut b, &["b2.txt"]);
    let asks = press(&mut b, Key::Enter, false, false);
    let view = |focus| Ask::View {
        path: p.0.join("b2.txt"),
        line: 0,
        focus,
    };
    assert!(asks.contains(&view(true)));
    assert_eq!(typed(&mut b, " "), [view(false)]);
    // Halo has nothing to show a picture with.
    select(&mut b, &["a.png"]);
    let asks = press(&mut b, Key::Enter, false, false);
    assert!(asks.contains(&Ask::System(p.0.join("a.png"))));

    b.named(Naming::GoTo, "nowhere");
    b.poll(true);
    assert!(b.empty().unwrap().contains("isn't there"));
}

#[test]
fn several_are_selected_and_none_that_cant_be_seen() {
    let p = folder("browse-pick");
    let mut b = open(&p);
    b.pick(1, false, false);
    b.pick(3, true, false);
    assert_eq!(b.targets().len(), 3);
    assert_eq!(b.status(), "3 selected, 6 B");
    b.pick(2, false, true);
    assert_eq!(b.targets(), [p.0.join("a.png"), p.0.join("b10.txt")]);
    press(&mut b, Key::Home, false, false);
    press(&mut b, Key::Down, false, true);
    assert_eq!(b.targets().len(), 2);
    press(&mut b, Key::Text("a".into()), true, false);
    assert_eq!(b.targets().len(), 4);
    // Deleting asks about what is on show only.
    look(&mut b, "b2");
    assert_eq!(
        press(&mut b, Key::Delete, false, false),
        [Ask::Delete(vec![p.0.join("b2.txt")])]
    );
}

#[test]
fn things_are_made_and_renamed_but_never_replaced() {
    let p = folder("browse-make");
    let mut b = open(&p);
    let name = |b: &mut Browse, naming, name: &str| {
        b.named(naming, name);
        b.poll(true);
        b.poll(true);
    };
    name(&mut b, Naming::Folder, "new");
    assert!(p.0.join("new").is_dir());
    assert_eq!(b.targets(), [p.0.join("new")], "it is selected");
    name(&mut b, Naming::File, "b2.txt");
    assert!(b.status().contains("already"), "{}", b.status());
    assert_eq!(fs::read_to_string(p.0.join("b2.txt")).unwrap(), "22");

    select(&mut b, &["b10.txt"]);
    act(&mut b, Do::Name(Naming::Rename));
    name(&mut b, Naming::Rename, "b2.txt");
    assert!(b.status().contains("already"), "{}", b.status());
    assert_eq!(fs::read_to_string(p.0.join("b2.txt")).unwrap(), "22");
    select(&mut b, &["b10.txt"]);
    act(&mut b, Do::Name(Naming::Rename));
    name(&mut b, Naming::Rename, "B10.txt");
    assert!(names(&b).contains(&"B10.txt"));
    // The selection moves while the name is typed.
    select(&mut b, &["B10.txt"]);
    act(&mut b, Do::Name(Naming::Rename));
    select(&mut b, &["b2.txt"]);
    name(&mut b, Naming::Rename, "ten.txt");
    assert!(p.0.join("ten.txt").exists() && p.0.join("b2.txt").exists());
    assert!(!p.0.join("B10.txt").exists());
    for bad in ["", "..", "a/b", "a\\b"] {
        assert!(disk::check_name(bad).is_err(), "{bad}");
    }
    if cfg!(windows) {
        for bad in ["a:b", "nul", "Com1.txt", "end.", "a?"] {
            assert!(disk::check_name(bad).is_err(), "{bad}");
        }
    }
    for good in [".env", "a b.txt", "console", "com10", "ünï"] {
        assert!(disk::check_name(good).is_ok(), "{good}");
    }
}

#[test]
fn copies_get_a_free_name_and_moves_stop_at_one_that_is_taken() {
    let p = folder("browse-put");
    let mut b = open(&p);
    select(&mut b, &["b2.txt", "sub"]);
    let asks = act(&mut b, Do::Copy);
    assert!(matches!(&asks[..], [Ask::Clip(t)] if t.lines().count() == 2));
    assert_eq!(act(&mut b, Do::Paste), [Ask::Paste]);
    let Ask::Clip(copied) = &asks[0] else {
        panic!("{asks:?}")
    };
    // The clipboard is what counts: something else was copied meanwhile.
    b.text("other");
    assert!(b.status().contains("No files"), "{}", b.status());
    b.text(&copied.replace('\n', "\r\n"));
    b.poll(true);
    b.poll(true);
    assert!(p.0.join("sub (2)").join("in.txt").is_file());
    assert_eq!(fs::read_to_string(p.0.join("b2 (2).txt")).unwrap(), "22");
    assert_eq!(b.targets().len(), 2, "the copies are selected");
    assert_eq!(b.status(), "copied 2 items");

    // A folder can't go into itself, copied or moved.
    let deep = p.0.join("sub").join("deep");
    fs::create_dir(&deep).unwrap();
    for moves in [true, false] {
        let done = disk::put(&[p.0.join("sub")], &deep, moves);
        assert!(done.unwrap_err().contains("into itself"));
    }

    // Cut things leave, and only once.
    select(&mut b, &["b10.txt"]);
    act(&mut b, Do::Cut);
    assert!(b.is_cut("b10.txt"));
    b.go(p.0.join("sub"));
    b.poll(true);
    b.text(&p.0.join("b10.txt").to_string_lossy());
    b.poll(true);
    assert!(!p.0.join("b10.txt").exists());
    assert_eq!(
        fs::read_to_string(p.0.join("sub").join("b10.txt")).unwrap(),
        "1"
    );
    assert!(!b.can(Do::Paste));

    fs::write(p.0.join("in.txt"), "mine").unwrap();
    let done = disk::put(&[p.0.join("in.txt")], &p.0.join("sub"), true);
    assert!(done.unwrap_err().contains("already"));
    assert_eq!(
        fs::read_to_string(p.0.join("sub").join("in.txt")).unwrap(),
        "in"
    );
    assert!(p.0.join("in.txt").exists());
}

#[test]
fn labels_are_short() {
    assert_eq!(disk::size_label(0), "0 B");
    assert_eq!(disk::size_label(999), "999 B");
    assert_eq!(disk::size_label(1536), "1.5 KB");
    assert_eq!(disk::size_label(52 * 1024 * 1024), "52 MB");
    let label = disk::time_label(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
    assert!(
        label.starts_with("2023-11-1") && label.len() == 16,
        "{label}"
    );
}

/// Uses the real recycle bin, so it only runs when asked to.
#[test]
#[ignore = "puts two small files in the recycle bin"]
fn deleted_things_go_to_the_bin() {
    let p = folder("browse-bin");
    let odd = p.0.join("it's $(odd) [1], ünï.txt");
    fs::write(&odd, "x").unwrap();
    let done = disk::bin(&[odd.clone(), p.0.join("sub")]).unwrap();
    assert_eq!(done.say, "2 items in the recycle bin");
    assert!(!odd.exists() && !p.0.join("sub").exists());
    assert!(p.0.join("b2.txt").exists());
}

#[test]
fn a_copy_that_fails_leaves_nothing_behind() {
    let p = folder("browse-part");
    let (from, to) = (p.0.join("sub"), p.0.join("to"));
    fs::create_dir(&to).unwrap();
    fs::write(from.join("a"), "a").unwrap();
    // A folder in the way of the copy's own name.
    fs::create_dir(to.join(format!("sub.{}.part", std::process::id()))).unwrap();
    assert!(disk::put(std::slice::from_ref(&from), &to, false).is_err());
    assert!(!to.join("sub").exists() && from.join("a").exists());
    fs::remove_dir(to.join(format!("sub.{}.part", std::process::id()))).unwrap();
    disk::put(&[from], &to, false).unwrap();
    let left: Vec<_> = fs::read_dir(&to).unwrap().flatten().collect();
    assert_eq!(left.len(), 1, "no part is left");
    assert!(to.join("sub").join("a").exists());
}

#[cfg(windows)]
#[test]
fn a_name_that_ends_in_a_dot_is_never_taken_for_another() {
    let p = folder("browse-dot");
    fs::write(p.0.join("a"), "plain").unwrap();
    let odd = p.0.join("a.");
    assert!(disk::rename(&odd, "b").is_err());
    assert!(disk::put(std::slice::from_ref(&odd), &p.0.join("sub"), true).is_err());
    assert!(disk::bin(&[odd]).is_err());
    assert_eq!(fs::read_to_string(p.0.join("a")).unwrap(), "plain");
}

#[test]
fn what_is_in_a_selected_folder_goes_with_it_only_once() {
    let p = folder("browse-nested");
    let mut b = open(&p);
    fs::write(p.0.join("sub").join("sub.txt"), "x").unwrap();
    look(&mut b, "sub");
    b.act(Do::All, &mut Vec::new());
    assert_eq!(b.len(), 2);
    assert_eq!(b.targets(), [p.0.join("sub")]);
}

#[test]
fn a_search_for_a_way_finds_the_same_however_it_is_typed() {
    let all = ["ui/page.rs", "app/ui/x/page.rs", "ui.rs"];
    let all = all.map(|p| p.replace('/', std::path::MAIN_SEPARATOR_STR));
    let (dir, on) = (Query::new("ui/"), Query::new("ui/p"));
    assert!(!on.narrows(&dir));
    assert!(!Query::new("app/ui/x").narrows(&Query::new("app/ui")));
    assert!(Query::new("app/uix").narrows(&Query::new("app/ui")));
    assert!(on.rank(&all[0]).is_some());
    let stars = Query::new("ui/*.rs");
    assert!(stars.rank(&all[0]).is_some());
    assert!(stars.rank(&all[2]).is_none());
}

#[test]
fn a_path_with_quotes_is_gone_to() {
    let p = folder("browse-quotes");
    let mut b = open(&p);
    b.named(Naming::GoTo, &format!("\"{}\"", p.0.join("sub").display()));
    b.poll(true);
    assert_eq!(names(&b), ["in.txt"]);
}
