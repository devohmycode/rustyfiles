//! Smart folders: a search kept under a name ("Videos over 1 GB": `kind:video size:>1GB`), shown in the sidebar and searched again
//! each time it is opened, and while it is open whenever the name index changes, so it always lists what is on the disk now. Kept
//! in the settings; shared with the macOS app.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::history::Location;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartFolder {
    pub name: String,
    /// Where it searches; empty: every drive the name index covers (a search started on Home).
    #[serde(default)]
    pub root: PathBuf,
    /// The search text, as typed in the search box (`kind:`, `ext:`, `size:`, `modified:` words included).
    pub query: String,
}

impl SmartFolder {
    pub fn location(&self) -> Location {
        Location::Search { root: self.root.clone(), query: self.query.clone() }
    }

    /// Whether `loc` is this smart folder's search.
    pub fn is(&self, loc: &Location) -> bool {
        matches!(loc, Location::Search { root, query } if *root == self.root && *query == self.query)
    }
}

/// The smart folder whose search `loc` is, by its place in `list`.
pub fn find(list: &[SmartFolder], loc: &Location) -> Option<usize> {
    list.iter().position(|f| f.is(loc))
}

/// The name offered for a new smart folder: the search text, cut at a word near 40 characters.
pub fn suggested_name(query: &str) -> String {
    const MAX: usize = 40;
    let q = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if q.chars().count() <= MAX {
        return q;
    }
    let mut out = String::new();
    for word in q.split(' ') {
        if out.chars().count() + word.chars().count() + 1 > MAX {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() { q.chars().take(MAX).collect() } else { out }
}

/// Why a name cannot be given to the smart folder at `except` (`None`: a new one): it is empty, or another one has it (case
/// ignored, as two sidebar rows of the same name could not be told apart).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadName {
    Empty,
    Taken,
}

pub fn check_name(list: &[SmartFolder], name: &str, except: Option<usize>) -> Result<String, BadName> {
    let name = name.trim();
    if name.is_empty() {
        return Err(BadName::Empty);
    }
    let lower = name.to_lowercase();
    if list.iter().enumerate().any(|(i, f)| Some(i) != except && f.name.to_lowercase() == lower) {
        return Err(BadName::Taken);
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, root: &str, query: &str) -> SmartFolder {
        SmartFolder { name: name.into(), root: PathBuf::from(root), query: query.into() }
    }

    #[test]
    fn a_smart_folder_is_its_search() {
        let list = [folder("Vidéos", "", "kind:video size:>1GB"), folder("PDF", "D:\\Docs", "ext:pdf modified:thisweek")];
        assert_eq!(list[1].location(), Location::Search { root: PathBuf::from("D:\\Docs"), query: "ext:pdf modified:thisweek".into() });
        assert_eq!(find(&list, &list[0].location()), Some(0));
        assert_eq!(find(&list, &list[1].location()), Some(1));
        // the same text in another folder is another search
        assert_eq!(find(&list, &Location::Search { root: PathBuf::from("C:\\"), query: "ext:pdf modified:thisweek".into() }), None);
        assert_eq!(find(&list, &Location::Path(PathBuf::from("D:\\Docs"))), None);
    }

    #[test]
    fn names_are_offered_from_the_search_and_checked_against_the_others() {
        assert_eq!(suggested_name("  kind:video   size:>1GB "), "kind:video size:>1GB");
        let long = "rapport annuel des ventes de la société pour l'année deux mille vingt-six";
        let s = suggested_name(long);
        assert!(s.chars().count() <= 40 && long.starts_with(&s), "{s}");
        assert_eq!(suggested_name(&"x".repeat(50)).chars().count(), 40);
        let list = [folder("Vidéos", "", "kind:video"), folder("PDF", "", "ext:pdf")];
        assert_eq!(check_name(&list, "  Musique ", None), Ok("Musique".into()));
        assert_eq!(check_name(&list, "   ", None), Err(BadName::Empty));
        assert_eq!(check_name(&list, "vidéos", None), Err(BadName::Taken));
        // renaming one to its own name (or its own name in other letters) is allowed
        assert_eq!(check_name(&list, "VIDÉOS", Some(0)), Ok("VIDÉOS".into()));
        assert_eq!(check_name(&list, "pdf", Some(0)), Err(BadName::Taken));
    }

    #[test]
    fn the_settings_keep_it_and_an_old_entry_without_a_folder_reads() {
        let f = folder("Vidéos", "C:\\", "kind:video");
        let back: SmartFolder = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(back, f);
        let no_root: SmartFolder = serde_json::from_str(r#"{"name":"a","query":"b"}"#).unwrap();
        assert_eq!(no_root.root, PathBuf::new());
    }
}
