//! Mods for the European version (AMCP). Mods are made against the USA version's files. Both versions carry the same
//! files, every language's included (`Menu_us.carc` next to `Menu_fr.carc`, `Menu_ge.carc` and so on); of the 606,
//! only `data/Boot/builddate.bin` differs (checked 2026-12-16). The versions differ in code, not data. [`adapt`] turns
//! a USA mod into what applies to the European files, and says what it left out:
//!
//! - a whole-file patch applies where the European file is the USA file (`usa_files.tsv` holds the USA files' sizes
//!   and SHA-256 prefixes, no game data), and is left out where it differs;
//! - an archive patch (format 3) carries each member's source hash, so it applies to every member that matches, in
//!   the English archive and, for a `_us` archive, in each European language's archive too (a changed picture that
//!   all the languages share reaches them all); members that differ are left out;
//! - an added file applies unless the European version already has a file at that path.

use super::{Entry, Manifest, MemberPatch, archive_delta, hash};
use std::collections::BTreeMap;

/// The USA version's files: `path<TAB>size<TAB>first 32 hex digits of the SHA-256`, one per line.
const USA_FILES: &str = include_str!("usa_files.tsv");

/// The European languages' suffixes next to the USA (English) `_us` files.
pub const LANGUAGES: [&str; 4] = ["es", "fr", "ge", "it"];

/// Whether `card` is the European version (game code AMCP).
pub fn is_europe(card: &[u8]) -> bool {
    card.get(0x0C..0x10) == Some(b"AMCP")
}

fn usa_files() -> BTreeMap<&'static str, (u64, &'static str)> {
    USA_FILES
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let path = parts.next()?;
            let size = parts.next()?.parse().ok()?;
            Some((path, (size, parts.next()?)))
        })
        .collect()
}

/// Whether the European file at `path` is the USA file at the same path.
pub fn same_as_usa(path: &str, european: &[u8]) -> bool {
    usa_files()
        .get(path)
        .is_some_and(|&(size, prefix)| size == european.len() as u64 && hash(european).starts_with(prefix))
}

/// `Menu_us.carc` -> the European languages' `Menu_fr.carc`, ... that exist in `originals`.
fn language_variants<'a>(path: &str, originals: &'a BTreeMap<String, Vec<u8>>) -> Vec<&'a str> {
    let Some(at) = path.rfind("_us.") else {
        return Vec::new();
    };
    LANGUAGES
        .iter()
        .filter_map(|l| {
            let other = format!("{}_{l}{}", &path[..at], &path[at + 3..]);
            originals.get_key_value(&other).map(|(k, _)| k.as_str())
        })
        .collect()
}

pub struct Adapted {
    /// The mod as it applies to the European files (only the entries that apply).
    pub manifest: Manifest,
    /// One line per change that was left out or carried over to another language.
    pub notes: Vec<String>,
}

/// The parts of a USA-made mod that apply to the European `originals` (path -> bytes).
pub fn adapt(m: &Manifest, originals: &BTreeMap<String, Vec<u8>>) -> Adapted {
    let mut files = BTreeMap::new();
    let mut notes = Vec::new();
    for (target, entry) in &m.files {
        match entry {
            Entry::Add(_) => {
                if originals.contains_key(target) {
                    notes.push(format!("{target}: the European version already has this file, so the mod's new file is left out"));
                } else {
                    files.insert(target.clone(), entry.clone());
                }
            }
            Entry::Patch(_) => match originals.get(target) {
                Some(bytes) if same_as_usa(target, bytes) => {
                    files.insert(target.clone(), entry.clone());
                }
                Some(_) => notes.push(format!("{target}: the European file differs from the USA one, so this change is left out")),
                None => notes.push(format!("{target}: not in the European version, so this change is left out")),
            },
            Entry::Archive(a) => {
                let Some(bytes) = originals.get(target) else {
                    notes.push(format!("{target}: not in the European version, so this change is left out"));
                    continue;
                };
                let matching = |bytes: &[u8]| -> BTreeMap<String, MemberPatch> {
                    a.archive
                        .iter()
                        .filter(|(path, member)| {
                            archive_delta::member_sha256(bytes, path).as_deref() == Some(member.source_sha256.as_str())
                        })
                        .map(|(p, member)| (p.clone(), member.clone()))
                        .collect()
                };
                let here = matching(bytes);
                for path in a.archive.keys().filter(|p| !here.contains_key(*p)) {
                    notes.push(format!("{target}/{path}: differs in the European version, so this change is left out"));
                }
                if !here.is_empty() {
                    files.insert(target.clone(), Entry::Archive(super::Archive { archive: here }));
                }
                for other in language_variants(target, originals) {
                    // a mod that patches a language file directly wins over a carried-over copy
                    if m.files.contains_key(other) {
                        continue;
                    }
                    let there = matching(&originals[other]);
                    if !there.is_empty() {
                        notes.push(format!("{other}: {} of the mod's changes to {target} carried over", there.len()));
                        files.insert(other.to_string(), Entry::Archive(super::Archive { archive: there }));
                    }
                }
            }
        }
    }
    Adapted {
        manifest: Manifest { files, ..m.clone() },
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usa_table_is_well_formed() {
        let files = usa_files();
        assert_eq!(files.len(), USA_FILES.lines().count());
        for (path, (_, prefix)) in files {
            assert!(path.starts_with("data/") || !path.contains('\\'), "{path}");
            assert!(prefix.len() == 32 && prefix.bytes().all(|b| b.is_ascii_hexdigit()), "{path}");
        }
    }

    #[test]
    fn language_files_map_to_their_european_variants() {
        let originals: BTreeMap<String, Vec<u8>> = ["data/Scene/Menu_us.carc", "data/Scene/Menu_fr.carc", "data/Scene/Menu_it.carc", "data/Scene/Menu.carc"]
            .into_iter()
            .map(|p| (p.to_string(), Vec::new()))
            .collect();
        assert_eq!(language_variants("data/Scene/Menu_us.carc", &originals), ["data/Scene/Menu_fr.carc", "data/Scene/Menu_it.carc"]);
        assert!(language_variants("data/Scene/Menu.carc", &originals).is_empty());
    }
}
