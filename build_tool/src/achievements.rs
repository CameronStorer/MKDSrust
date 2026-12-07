//! Achievements, read from the game's own save: nothing in a race is watched or changed, so they cannot affect
//! gameplay. Every achievement is a question about [`Summary`] (trophies, ranks, unlocks, missions, time trials).
//! Earned ones are remembered next to the save (`<sha1>.achievements.txt`, one `id<TAB>date` line each), so they
//! stay earned when the save is replaced or reset. The first time, everything the save already holds is recorded
//! at once (retroactively) without a pop-up per achievement.
//!
//! The Grand Prix record layout was checked against the game's own readers: `record_read_slot_entry` (record
//! `class * 8 + cup`, 0x1C bytes, bit 0 = present), `menu_has_all_gold_cup_records` (trophy byte, 0 = gold) and
//! the results screen (rank byte, 5 and up = star ranks).
use crate::mkds_save::{flag, Summary, CLASSES};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub struct Achievement {
    /// Stable: it is what the record file stores.
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// (done, goal) for this save.
    check: fn(&Summary) -> (u32, u32),
}

/// Rank index of 1 star and of 3 stars in [`crate::mkds_save::GRADES`].
const ONE_STAR: u8 = 5;
const THREE_STARS: u8 = 7;
const GOLD: u8 = 0;

fn yes(b: bool) -> (u32, u32) {
    (u32::from(b), 1)
}
fn cups(s: &Summary, class: Option<usize>, ok: impl Fn(u8, u8) -> bool) -> u32 {
    s.grand_prix.iter().filter(|r| class.is_none_or(|c| r.class == c) && ok(r.trophy, r.grade)).count() as u32
}
fn any_cup(s: &Summary, ok: impl Fn(u8, u8) -> bool) -> (u32, u32) {
    yes(cups(s, None, ok) > 0)
}
fn class_golds(s: &Summary, class: usize) -> (u32, u32) {
    (cups(s, Some(class), |t, _| t == GOLD), 8)
}
fn missions(s: &Summary, ok: impl Fn(u8, u8, u8) -> bool) -> u32 {
    s.missions.iter().filter(|&&(level, n, grade)| ok(level, n, grade)).count() as u32
}
fn secret(s: &Summary, n: u32) -> (u32, u32) {
    yes(s.flag(flag::DRY_BONES + n))
}
fn open_cups(s: &Summary) -> u32 {
    (0..CLASSES.len()).map(|c| (0..8).filter(|&cup| s.cup_unlocked(c, cup)).count() as u32).sum()
}

pub const ALL: &[Achievement] = &[
    Achievement { id: "trophy", name: "On the podium", about: "Win a trophy in a Grand Prix cup.", check: |s| any_cup(s, |t, _| t <= 2) },
    Achievement { id: "gold", name: "Gold!", about: "Win a gold trophy.", check: |s| any_cup(s, |t, _| t == GOLD) },
    Achievement { id: "gold-50cc", name: "50cc champion", about: "Gold in all eight 50cc cups.", check: |s| class_golds(s, 0) },
    Achievement { id: "gold-100cc", name: "100cc champion", about: "Gold in all eight 100cc cups.", check: |s| class_golds(s, 1) },
    Achievement { id: "gold-150cc", name: "150cc champion", about: "Gold in all eight 150cc cups.", check: |s| class_golds(s, 2) },
    Achievement { id: "gold-mirror", name: "Mirror champion", about: "Gold in all eight Mirror cups.", check: |s| class_golds(s, 3) },
    Achievement { id: "gold-all", name: "Trophy room", about: "Gold in all 32 cups.", check: |s| (cups(s, None, |t, _| t == GOLD), 32) },
    Achievement { id: "star-rank", name: "Star driver", about: "Earn a star rank in a cup.", check: |s| any_cup(s, |_, g| (ONE_STAR..=THREE_STARS).contains(&g)) },
    Achievement { id: "three-stars", name: "Three-star driver", about: "Earn a three-star rank in a cup.", check: |s| any_cup(s, |_, g| g == THREE_STARS) },
    Achievement { id: "three-stars-150cc", name: "Flawless 150cc", about: "Three stars in all eight 150cc cups.", check: |s| (cups(s, Some(2), |_, g| g == THREE_STARS), 8) },
    Achievement { id: "three-stars-all", name: "Perfectionist", about: "Three stars in all 32 cups.", check: |s| (cups(s, None, |_, g| g == THREE_STARS), 32) },
    Achievement { id: "special-cup", name: "Special delivery", about: "Open the Special Cup.", check: |s| yes((0..4).any(|c| s.cup_unlocked(c, 3))) },
    Achievement { id: "lightning-cup", name: "Lightning strikes", about: "Open the Lightning Cup.", check: |s| yes((0..4).any(|c| s.cup_unlocked(c, 7))) },
    Achievement { id: "mirror", name: "Mirror, mirror", about: "Unlock the Mirror class.", check: |s| yes(s.mirror()) },
    Achievement { id: "all-cups", name: "Every road", about: "Open every cup in every class.", check: |s| (open_cups(s), 32) },
    Achievement { id: "dry-bones", name: "Bare bones", about: "Unlock Dry Bones.", check: |s| secret(s, 0) },
    Achievement { id: "daisy", name: "Hi, I'm Daisy!", about: "Unlock Daisy.", check: |s| secret(s, 1) },
    Achievement { id: "waluigi", name: "Wah!", about: "Unlock Waluigi.", check: |s| secret(s, 2) },
    Achievement { id: "rob", name: "Robotic", about: "Unlock R.O.B.", check: |s| secret(s, 3) },
    Achievement { id: "karts", name: "Full garage", about: "Unlock every kart.", check: |s| (u32::from(s.kart_stage()) - 1, 3) },
    Achievement { id: "mission", name: "Mission accepted", about: "Finish a mission.", check: |s| yes(!s.missions.is_empty()) },
    Achievement { id: "mission-boss", name: "Boss battle", about: "Finish a boss mission (the ninth of a level).", check: |s| yes(missions(s, |_, n, _| n == 9) > 0) },
    Achievement { id: "mission-bosses", name: "Boss rush", about: "Finish all seven boss missions.", check: |s| (missions(s, |_, n, _| n == 9), 7) },
    Achievement { id: "missions-all", name: "Mission complete", about: "Finish all 63 missions.", check: |s| (s.missions.len() as u32, 63) },
    Achievement { id: "mission-stars", name: "Top agent", about: "Three stars on a mission.", check: |s| yes(missions(s, |_, _, g| g == THREE_STARS) > 0) },
    Achievement { id: "missions-all-stars", name: "Mission master", about: "Three stars on all 63 missions.", check: |s| (missions(s, |_, _, g| g == THREE_STARS), 63) },
    Achievement { id: "time-trial", name: "Against the clock", about: "Set a time trial record.", check: |s| yes(s.time_trial_courses > 0) },
    Achievement { id: "time-trials-all", name: "Every second counts", about: "Set a time trial record on all 32 courses.", check: |s| (s.time_trial_courses as u32, 32) },
    Achievement { id: "emblem", name: "Make your mark", about: "Draw your own emblem.", check: |s| yes(s.has_emblem) },
];

/// The last one: every other achievement earned.
pub const COMPLETE: Achievement = Achievement { id: "complete", name: "Mario Kart DS master", about: "Earn every other achievement.", check: |_| (0, 1) };

/// Every achievement, [`COMPLETE`] last.
pub fn all() -> impl Iterator<Item = &'static Achievement> {
    ALL.iter().chain(std::iter::once(&COMPLETE))
}

pub fn find(id: &str) -> Option<&'static Achievement> {
    all().find(|a| a.id == id)
}

/// (done, goal) for one achievement on this save, capped at the goal. [`COMPLETE`] counts the others earned.
pub fn progress(a: &Achievement, s: &Summary, earned: &Earned) -> (u32, u32) {
    if a.id == COMPLETE.id {
        let n = ALL.iter().filter(|x| earned.has(x.id) || reached(x, s)).count() as u32;
        return (n, ALL.len() as u32);
    }
    let (done, goal) = (a.check)(s);
    (done.min(goal), goal)
}

fn reached(a: &Achievement, s: &Summary) -> bool {
    let (done, goal) = (a.check)(s);
    done >= goal
}

/// Earned achievements: id -> the date it was first seen (YYYY-MM-DD).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Earned(pub BTreeMap<String, String>);

impl Earned {
    pub fn has(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }
    pub fn date(&self, id: &str) -> Option<&str> {
        self.0.get(id).map(String::as_str)
    }
    pub fn count(&self) -> usize {
        all().filter(|a| self.has(a.id)).count()
    }
}

/// `Saves/<sha1>.achievements.txt`.
pub fn record_path(saves: &Path, rom_sha1: &str) -> PathBuf {
    saves.join(format!("{rom_sha1}.achievements.txt"))
}

/// The record, or `None` when there is none yet (the next [`update`] is the first, retroactive one).
pub fn load(path: &Path) -> Option<Earned> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(Earned(
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('\t'))
            .filter(|(id, _)| find(id).is_some())
            .map(|(id, date)| (id.to_string(), date.trim().to_string()))
            .collect(),
    ))
}

fn save(path: &Path, earned: &Earned) -> Result<(), String> {
    let mut text = String::from("# MKDSrust achievements: id, then the date it was earned. Read from your save; delete this file to start over.\n");
    for a in all().filter(|a| earned.has(a.id)) {
        text += &format!("{}\t{}\n", a.id, earned.0[a.id]);
    }
    crate::mkds_save::write_atomic(path, text.as_bytes())
}

/// What [`update`] found.
pub struct Update {
    pub earned: Earned,
    /// Newly earned, in list order.
    pub new: Vec<&'static Achievement>,
    /// There was no record before: `new` holds everything the save already had.
    pub first: bool,
}

/// Adds what `summary` has earned to the record at `path` (written only when something is new).
pub fn update(path: &Path, summary: &Summary, today: &str) -> Result<Update, String> {
    let before = load(path);
    let first = before.is_none();
    let mut earned = before.unwrap_or_default();
    let mut new = Vec::new();
    for a in ALL {
        if !earned.has(a.id) && reached(a, summary) {
            earned.0.insert(a.id.to_string(), today.to_string());
            new.push(a);
        }
    }
    if !earned.has(COMPLETE.id) && ALL.iter().all(|a| earned.has(a.id)) {
        earned.0.insert(COMPLETE.id.to_string(), today.to_string());
        new.push(&COMPLETE);
    }
    if !new.is_empty() || (first && path.parent().is_some_and(Path::is_dir)) {
        save(path, &earned)?;
    }
    Ok(Update { earned, new, first })
}

/// Today's date (UTC), YYYY-MM-DD, without a calendar crate.
pub fn today() -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400) as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mkds_save::GrandPrixResult;

    fn empty() -> Summary {
        Summary { player_name: String::new(), flags: 0, blocks: Vec::new(), grand_prix: Vec::new(), missions: Vec::new(), time_trial_courses: 0, has_emblem: false }
    }
    fn cup(class: usize, cup: usize, trophy: u8, grade: u8) -> GrandPrixResult {
        GrandPrixResult { class, cup, trophy, grade, points: 40, character: 0, kart: 0, time: (0, 0, 0) }
    }
    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mkds-ach-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ids_are_unique_and_lookups_work() {
        let ids: Vec<_> = all().map(|a| a.id).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
        assert!(ids.iter().all(|id| find(id).is_some()));
    }

    #[test]
    fn a_new_save_has_nothing_and_a_full_one_everything() {
        let s = empty();
        let e = Earned::default();
        assert!(ALL.iter().all(|a| !reached(a, &s)));
        let mut full = empty();
        full.flags = crate::mkds_save::UNLOCK_ALL_FLAGS;
        full.grand_prix = (0..4).flat_map(|c| (0..8).map(move |k| cup(c, k, GOLD, THREE_STARS))).collect();
        full.missions = (0..63).map(|i| ((i / 9 + 1) as u8, (i % 9 + 1) as u8, THREE_STARS)).collect();
        full.time_trial_courses = 32;
        full.has_emblem = true;
        assert!(ALL.iter().all(|a| reached(a, &full)), "{:?}", ALL.iter().filter(|a| !reached(a, &full)).map(|a| a.id).collect::<Vec<_>>());
        assert_eq!(progress(&COMPLETE, &full, &e), (ALL.len() as u32, ALL.len() as u32));
        assert_eq!(progress(find("gold-all").unwrap(), &s, &e), (0, 32));
    }

    #[test]
    fn ranks_and_trophies_are_told_apart() {
        let mut s = empty();
        s.grand_prix = vec![cup(2, 0, 1, ONE_STAR)];
        let got = |s: &Summary, id| reached(find(id).unwrap(), s);
        assert!(got(&s, "trophy") && got(&s, "star-rank"));
        assert!(!got(&s, "gold") && !got(&s, "three-stars"));
        s.grand_prix = vec![cup(0, 0, 3, 4)];
        assert!(!got(&s, "trophy") && !got(&s, "star-rank"));
    }

    #[test]
    fn first_update_is_retroactive_then_only_new_ones() {
        let d = dir("update");
        let path = record_path(&d, "abc");
        let mut s = empty();
        s.grand_prix = vec![cup(0, 0, GOLD, 4)];
        let u = update(&path, &s, "2026-12-07").unwrap();
        assert!(u.first);
        assert_eq!(u.new.iter().map(|a| a.id).collect::<Vec<_>>(), ["trophy", "gold"]);
        let again = update(&path, &s, "2026-12-08").unwrap();
        assert!(!again.first && again.new.is_empty());
        assert_eq!(again.earned.date("gold"), Some("2026-12-07"));
        // A reset save keeps what was earned.
        let reset = update(&path, &empty(), "2026-12-09").unwrap();
        assert!(reset.earned.has("gold") && reset.new.is_empty());
        s.has_emblem = true;
        let more = update(&path, &s, "2026-12-10").unwrap();
        assert_eq!(more.new.iter().map(|a| a.id).collect::<Vec<_>>(), ["emblem"]);
        assert_eq!(load(&path).unwrap().date("emblem"), Some("2026-12-10"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_empty_save_still_starts_the_record() {
        let d = dir("empty");
        let path = record_path(&d, "abc");
        assert!(update(&path, &empty(), "2026-12-07").unwrap().first);
        assert!(!update(&path, &empty(), "2026-12-07").unwrap().first);
        let _ = std::fs::remove_dir_all(d);
    }

    /// With MKDS_TEST_ROM and MKDS_TEST_SAVES: real saves, then the same saves with every unlock set, through the
    /// real decoding.
    #[test]
    fn real_saves_and_their_unlocked_copies() {
        let (Some(rom), Some(dir)) = (std::env::var_os("MKDS_TEST_ROM"), std::env::var_os("MKDS_TEST_SAVES")) else {
            eprintln!("skipped: set MKDS_TEST_ROM and MKDS_TEST_SAVES");
            return;
        };
        let keys = crate::mkds_save::SaveKeys::from_rom_file(Path::new(&rom)).unwrap();
        let unlocks = ["special-cup", "lightning-cup", "mirror", "all-cups", "dry-bones", "daisy", "waluigi", "rob", "karts"];
        for entry in std::fs::read_dir(dir).unwrap() {
            let Ok(save) = std::fs::read(entry.unwrap().path()) else { continue };
            let Ok(before) = keys.summary(&save) else { continue };
            let after = keys.summary(&keys.unlock_all(&save).unwrap()).unwrap();
            for id in unlocks {
                assert!(reached(find(id).unwrap(), &after), "{id} after unlock_all");
            }
            let gained: Vec<_> = ALL.iter().filter(|a| reached(a, &after) && !reached(a, &before)).map(|a| a.id).collect();
            assert!(gained.iter().all(|id| unlocks.contains(id)), "unlocking gave only unlock achievements: {gained:?}");
        }
    }

    #[test]
    fn dates() {
        let t = today();
        assert_eq!(t.len(), 10);
        assert!(t.as_str() >= "2026-01-01");
    }
}
