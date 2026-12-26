//! The design rules, as far as a test can see them in the code of the interface.

use std::path::Path;

/// Every line of code in this folder that isn't a comment, with where it is. This file, which
/// has to name what it forbids, is left out.
fn lines() -> Vec<(String, String)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
    let mut all = Vec::new();
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "rules.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if !line.starts_with("//") {
                all.push((format!("{name}:{}", i + 1), line.to_string()));
            }
        }
    }
    assert!(all.len() > 3000, "{} lines", all.len());
    all
}

fn none(what: &str, is_wrong: impl Fn(&str) -> bool) {
    let wrong = lines().into_iter().filter(|(_, line)| is_wrong(line));
    let wrong: Vec<_> = wrong.map(|(at, line)| format!("{at}  {line}")).collect();
    assert!(wrong.is_empty(), "{what}:\n{}", wrong.join("\n"));
}

/// Whether one of `calls` is given a number that isn't nothing.
fn has_number(line: &str, calls: &[&str]) -> bool {
    calls.iter().any(|call| {
        line.split(call).skip(1).any(|rest| {
            let first = rest.chars().next();
            first.is_some_and(|c| c.is_ascii_digit()) && !rest.starts_with("0.0)")
        })
    })
}

#[test]
fn space_comes_in_five_steps() {
    let calls = [
        ".p(", ".px(", ".py(", ".pt(", ".pb(", ".pl(", ".pr(", ".m(", ".ml(", ".mr(", ".mt(",
        ".mb(", ".gap(",
    ];
    none("not a step of `theme::space`", |line| {
        has_number(line, &calls)
    });
}

#[test]
fn all_is_flat_and_square() {
    let calls = [".rounded(", "radius(", ".clip_rounded(", ".blur("];
    none("round or blurred", |line| {
        has_number(line, &calls) || line.contains(".shadow(") || line.contains("gradient")
    });
}

#[test]
fn colors_come_from_the_theme() {
    none("a color of its own", |line| {
        line.contains("Color::srgb") || line.contains("Color::p3") || line.contains("0x")
    });
}

#[test]
fn keys_are_words_in_boxes() {
    none("a sign in place of the word Enter", |line| {
        line.contains('↵')
    });
}

#[test]
fn space_is_laid_out_and_not_typed() {
    none("several spaces in a text", |line| {
        // What is between the quotes of a line.
        let texts = line.split('"').skip(1).step_by(2);
        texts.into_iter().any(|t| t.trim().contains("  "))
    });
}
