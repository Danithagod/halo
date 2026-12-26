//! Finding files by name, in a folder and in all the folders in it.

use std::collections::VecDeque;
use std::ops::Range;
use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR, Path, PathBuf};
use std::time::{Duration, Instant};

use super::disk::{self, Item};

/// Files shown at most. Who gets more types another letter.
pub const FOUND_MAX: usize = 1000;
/// How often what was found so far is shown.
const EVERY: Duration = Duration::from_millis(80);
/// Folders full of files nobody made by hand. They are looked through last.
const LAST: [&str; 6] = [
    ".git",
    "node_modules",
    "target",
    "__pycache__",
    "venv",
    "vendor",
];

/// What is looked for: words that all have to be in the path, one of them in the name. A word may
/// have `*` and `?` in it, and is then the whole name, or be a piece of a path, like `ui/page`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    words: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let text = text.to_lowercase().replace(['/', '\\'], MAIN_SEPARATOR_STR);
        Self {
            words: text.split_whitespace().map(String::from).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Whether everything this finds was found by `wider` already.
    pub fn narrows(&self, wider: &Query) -> bool {
        let same = self.words.len() == wider.words.len() && !wider.is_empty();
        let more = |new: &str, old: &str| {
            // A way has to go on into the name, so it finds other things with each folder in it.
            let on = |at: usize| !is_way(old) || !is_way(&new[at + old.len()..]);
            !is_pattern(new)
                && is_way(new) == is_way(old)
                && !old.ends_with(MAIN_SEPARATOR)
                && new.rfind(old).is_some_and(on)
        };
        let mut both = self.words.iter().zip(&wider.words);
        same && both.all(|(new, old)| new == old || more(new, old))
    }

    /// How well a path fits, less being better. `None` when it doesn't.
    pub fn rank(&self, path: &str) -> Option<usize> {
        let path = path.to_lowercase();
        let name = base(&path);
        let mut rank = 0;
        let mut named = false;
        for word in &self.words {
            let fits = if is_way(word) && is_pattern(word) {
                let below = format!("*{MAIN_SEPARATOR}{word}");
                (fits(word, &path) || fits(&below, &path)).then_some(1)
            } else if is_way(word) {
                // It has to go on into the name.
                let end = path.rfind(word.as_str()).map(|at| at + word.len());
                end.filter(|end| *end > path.len() - name.len()).map(|_| 1)
            } else if is_pattern(word) {
                fits(word, name).then_some(0)
            } else {
                name.find(word.as_str()).map(|at| match at {
                    0 if name.len() == word.len() => 0,
                    0 => 1,
                    _ if !name[..at].ends_with(char::is_alphanumeric) => 2,
                    _ => 3,
                })
            };
            named |= fits.is_some();
            rank += match fits {
                Some(n) => n,
                None if path.contains(word.as_str()) => 4,
                None => return None,
            };
        }
        named.then_some(rank)
    }

    /// The parts of a name that were looked for.
    pub fn marks(&self, name: &str) -> Vec<Range<usize>> {
        let lower = name.to_lowercase();
        let mut out: Vec<Range<usize>> = (self.words.iter())
            .map(|w| base(w))
            .filter(|w| !w.is_empty())
            .filter_map(|w| lower.find(w).map(|at| at..at + w.len()))
            // A letter may take more or less room in lowercase.
            .filter(|r| lower.len() == name.len() && name.get(r.clone()).is_some())
            .collect();
        out.sort_by_key(|r| r.start);
        out.dedup_by(|b, a| {
            let touch = b.start <= a.end;
            if touch {
                a.end = a.end.max(b.end);
            }
            touch
        });
        out
    }
}

/// Whether a word is a piece of a path, like `ui/page`.
fn is_way(word: &str) -> bool {
    word.contains(MAIN_SEPARATOR)
}

fn is_pattern(word: &str) -> bool {
    word.contains(['*', '?'])
}

/// Whether all of `name` is what `pattern` says.
fn fits(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j) = (0, 0);
    // Where to go on when it turns out that the last star stood for more.
    let mut star = None;
    while j < n.len() {
        match p.get(i) {
            Some('*') => {
                star = Some((i, j));
                i += 1;
            }
            Some(c) if *c == '?' || *c == n[j] => (i, j) = (i + 1, j + 1),
            _ => {
                let Some((at, from)) = star else { return false };
                star = Some((at, from + 1));
                (i, j) = (at + 1, from + 1);
            }
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// The name at the end of a path.
pub fn base(path: &str) -> &str {
    path.rsplit(MAIN_SEPARATOR).next().unwrap_or(path)
}

/// The folders before it, or nothing.
pub fn parent(path: &str) -> &str {
    path.rsplit_once(MAIN_SEPARATOR).map_or("", |(p, _)| p)
}

pub fn depth(path: &str) -> usize {
    path.matches(MAIN_SEPARATOR).count()
}

/// Look through the folders in `folder`, the near ones first. What is in `folder` itself is known
/// already. Items are named by their path from there. Returns whether there was more than fits.
pub fn walk(
    folder: &Path,
    query: &Query,
    hidden: bool,
    stop: &dyn Fn() -> bool,
    found: &dyn Fn(Vec<Item>),
) -> bool {
    let mut next = VecDeque::from([(folder.to_path_buf(), String::new())]);
    let mut last: VecDeque<(PathBuf, String)> = VecDeque::new();
    let (mut batch, mut count, mut sent) = (Vec::new(), 0, Instant::now());
    while let Some((folder, way)) = next.pop_front().or_else(|| last.pop_front()) {
        if stop() {
            return false;
        }
        // A folder that can't be read has nothing to show.
        for mut item in disk::read(&folder).unwrap_or_default() {
            if item.hidden && !hidden {
                continue;
            }
            let path = format!("{way}{}", item.name);
            // A link could lead back here.
            if item.folder && !item.link {
                let to = (folder.join(&item.name), format!("{path}{MAIN_SEPARATOR}"));
                if LAST.contains(&item.name.as_str()) {
                    last.push_back(to);
                } else {
                    next.push_back(to);
                }
            }
            if way.is_empty() || query.rank(&path).is_none() {
                continue;
            }
            if count == FOUND_MAX {
                found(batch);
                return true;
            }
            count += 1;
            item.name = path;
            batch.push(item);
        }
        if !batch.is_empty() && sent.elapsed() >= EVERY {
            found(std::mem::take(&mut batch));
            sent = Instant::now();
        }
    }
    found(batch);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank(query: &str, path: &str) -> Option<usize> {
        Query::new(query).rank(&path.replace('/', std::path::MAIN_SEPARATOR_STR))
    }

    #[test]
    fn better_names_come_first() {
        let ranks: Vec<_> = ["main", "main.rs", "to_main.rs", "domain.rs"]
            .map(|n| rank("MAIN", n).unwrap())
            .into();
        assert!(ranks.is_sorted() && ranks[0] < ranks[3], "{ranks:?}");
        assert_eq!(rank("main", "other.rs"), None);
        // Words may be anywhere on the way, but one is the name's.
        assert!(rank("ui rs", "src/ui/page.rs").is_some());
        assert!(rank("ui/page", "src/ui/page.rs").is_some());
        assert_eq!(rank("ui/page", "src/ui/old/page.rs"), None);
        assert_eq!(rank("src/ui", "src/ui/page.rs"), None);
        assert!(rank("ui/", "src/ui/page.rs").is_none());
        assert_eq!(rank("src ui", "src/ui/page.rs"), None);
        assert_eq!(rank("ui zz", "src/ui/page.rs"), None);
    }

    #[test]
    fn stars_stand_for_anything() {
        assert!(rank("*.rs", "src/a.rs").is_some());
        assert_eq!(rank("*.rs", "src/a.rst"), None);
        assert!(rank("a?c*", "abcdef").is_some());
        assert!(fits("*a*b", "xaabab") && !fits("*a*b", "xaaba"));
        assert!(fits("*", "") && !fits("?", ""));
    }

    #[test]
    fn what_was_looked_for_is_marked() {
        assert_eq!(Query::new("in ma s").marks("Main.rs"), [0..4, 6..7]);
        assert_eq!(Query::new("a s").marks("a.rs"), [0..1, 3..4]);
        assert!(Query::new("i").marks("İi").is_empty());
    }

    #[test]
    fn more_letters_narrow_it_down() {
        let q = Query::new;
        assert!(q("main").narrows(&q("mai")));
        assert!(!q("mai").narrows(&q("main")));
        // Another word could be the one in the name.
        assert!(!q("src m").narrows(&q("src")));
        assert!(!q("m*").narrows(&q("m")) && !q("m").narrows(&q("")));
    }
}
