//! USA-made mods on the European version: what applies, what is carried over to the other languages, what is left out.
#![cfg(feature = "diff")]
mod common;
use common::*;
use mkds_builder::{
    dsfiles,
    modpkg::{self, Entry, europe, overlay},
};
use std::collections::BTreeMap;

#[test]
fn archive_changes_reach_every_language_where_the_member_matches() {
    let picture = b"RGCN shared picture".to_vec();
    let english_usa = b"MESGbmg1 USA English".to_vec();
    let english_eu = b"MESGbmg1 UK English".to_vec();
    let french = b"MESGbmg1 Francais".to_vec();
    let archive = |text: &[u8]| dsfiles::lz77_compress(&narc(&[("pic.nclr", picture.clone()), ("text.bmg", text.to_vec())]));
    let originals: BTreeMap<String, Vec<u8>> = [
        ("data/Menu_us.carc", archive(&english_eu)),
        ("data/Menu_fr.carc", archive(&french)),
        ("data/Menu.carc", archive(b"MESGbmg1 none")),
    ]
    .into_iter()
    .map(|(p, b)| (p.to_string(), b))
    .collect();
    let contents = package(
        "test.europe",
        "data/Menu_us.carc",
        &[("pic.nclr", &picture, b"RGCN modded picture"), ("text.bmg", &english_usa, b"MESGbmg1 modded")],
    );
    let m = manifest(&contents);

    let adapted = europe::adapt(&m, &originals);
    let members = |path: &str| match &adapted.manifest.files[path] {
        Entry::Archive(a) => a.archive.keys().cloned().collect::<Vec<_>>(),
        _ => panic!(),
    };
    assert_eq!(members("data/Menu_us.carc"), ["pic.nclr"]);
    assert_eq!(members("data/Menu_fr.carc"), ["pic.nclr"]);
    assert!(!adapted.manifest.files.contains_key("data/Menu.carc"));
    assert!(adapted.notes.iter().any(|n| n.starts_with("data/Menu_us.carc/text.bmg: differs")));

    let changes = overlay::stage(&adapted.manifest, &contents, &originals, &originals, None).unwrap();
    for path in ["data/Menu_us.carc", "data/Menu_fr.carc"] {
        assert_eq!(member(&changes[path], "pic.nclr"), b"RGCN modded picture");
    }
    assert_eq!(member(&changes["data/Menu_us.carc"], "text.bmg"), english_eu);
    assert_eq!(member(&changes["data/Menu_fr.carc"], "text.bmg"), french);
}

#[test]
fn whole_file_patches_apply_only_to_files_the_usa_list_vouches_for() {
    let originals: BTreeMap<String, Vec<u8>> =
        [("data/unknown.bin".to_string(), b"European bytes".to_vec())].into_iter().collect();
    let manifest = serde_json::json!({"format":1,"type":"other","id":"test.patch","name":"Patch","version":"1.0.0","author":"Test","game":"AMCE",
        "files":{"data/unknown.bin":{"patch":"p.bsdiff"},"data/missing.bin":{"patch":"q.bsdiff"},"data/new.bmg":{"add":"files/new.bmg"}}});
    let m = modpkg::Manifest::parse(&serde_json::to_vec(&manifest).unwrap()).unwrap();
    let adapted = europe::adapt(&m, &originals);
    assert_eq!(adapted.manifest.files.keys().collect::<Vec<_>>(), ["data/new.bmg"]);
    assert_eq!(adapted.notes.len(), 2);
}
