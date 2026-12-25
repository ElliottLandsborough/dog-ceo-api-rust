//! Which real breed a missing breed name most likely meant, for `/stats`.
//!
//! When a breed route answers 404, the name asked for is matched against the
//! breeds that exist, and the count goes to the breed it looked like, such as
//! `germanshepherd` counting towards `german/shepherd`. `/stats` lists only
//! real breed paths taken from the manifest, never the name as sent, so
//! nothing a client types can appear on the public page. Names that look like
//! no breed are only counted, as `unrecognised_breed_names`.
//!
//! The rules come from the 404s in HEALTH.md, where most misses were real
//! breeds written another way:
//! - run together: `germanshepherd`, `bloodhound`, `cockerspaniel`
//! - the sub-breed alone: `basset`, `afghan`
//! - main and sub-breed swapped: `bichon/frise`, `shepherd/german`
//! - a sub-breed of one breed asked for under another: `spaniel/springer`
//! - typos: `leonberger`, `huskey`
//! - extra words around a breed: `siberianhusky`, `shibainu`
//!
//! It is a best guess for spotting common mistakes, not a promise that the
//! client meant that breed. Every counter is created at startup, one per real
//! breed and breed pair, so memory is fixed and recording takes no lock.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use ahash::AHashMap;
use serde::Serialize;

/// Longest name matched, the same limit as a breed route segment. Anything
/// longer is counted as unrecognised without being compared.
const MAX_NAME_LEN: usize = 64;

/// Shortest main breed name looked for inside a longer name (rule 3 of
/// [`NearMisses::match_name`]). Shorter names such as `pug` or `mix` occur by
/// chance inside too many words.
const MIN_CONTAINED_LEN: usize = 4;

/// One real breed that missing names looked like, and how many requests.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct NearMiss {
    /// The breed's path, as in the API's URLs: `husky` or `hound/basset`.
    pub looked_like: String,
    pub requests: u64,
}

/// Counters for every real breed and breed pair, plus the tables used to
/// match a missing name to one of them.
pub struct NearMisses {
    /// Each target's path (`husky`, `hound/basset`); its counter has the same index.
    targets: Vec<String>,
    counters: Box<[AtomicU64]>,
    /// Names that look like no breed.
    unrecognised: AtomicU64,
    /// Every main breed, with its sub-breeds.
    breeds: BTreeMap<String, Vec<String>>,
    /// Target index of each main breed (`husky`) and pair (`hound/basset`).
    target_index: AHashMap<String, usize>,
    /// Other ways of writing a breed, run together: `bloodhound`,
    /// `houndblood` and `blood` for `hound/blood`, besides every main breed's
    /// own name. A spelling two breeds could share (such as `english`, a
    /// sub-breed of several) is left out rather than guessed.
    spellings: AHashMap<String, usize>,
}

impl NearMisses {
    /// Builds the counters and tables from the breeds the API serves.
    pub fn new(breeds: &BTreeMap<String, Vec<String>>) -> Self {
        let mut targets = Vec::new();
        let mut target_index = AHashMap::new();
        for (main, subs) in breeds {
            target_index.insert(main.clone(), targets.len());
            targets.push(main.clone());
            for sub in subs {
                let pair = format!("{main}/{sub}");
                target_index.insert(pair.clone(), targets.len());
                targets.push(pair);
            }
        }

        // Main breed names first: they always win over a derived spelling.
        let mut spellings: AHashMap<String, usize> = breeds
            .keys()
            .map(|main| (main.clone(), target_index[main]))
            .collect();
        // Derived spellings, with `None` marking one two breeds share.
        let mut derived: AHashMap<String, Option<usize>> = AHashMap::new();
        for (main, subs) in breeds {
            for sub in subs {
                let target = target_index[&format!("{main}/{sub}")];
                for spelling in [format!("{sub}{main}"), format!("{main}{sub}"), sub.clone()] {
                    derived
                        .entry(spelling)
                        .and_modify(|existing| {
                            if *existing != Some(target) {
                                *existing = None;
                            }
                        })
                        .or_insert(Some(target));
                }
            }
        }
        for (spelling, target) in derived {
            if let Some(target) = target {
                spellings.entry(spelling).or_insert(target);
            }
        }

        Self {
            counters: targets.iter().map(|_| AtomicU64::new(0)).collect(),
            targets,
            unrecognised: AtomicU64::new(0),
            breeds: breeds.clone(),
            target_index,
            spellings,
        }
    }

    /// Records a missing main breed name, as sent (any case, maybe invalid).
    pub fn record_name(&self, name: &str) {
        let target = clean(name).and_then(|name| self.match_name(&name));
        self.count(target);
    }

    /// Records a missing main breed and sub-breed pair, as sent.
    pub fn record_pair(&self, main: &str, sub: &str) {
        let target = match (clean(main), clean(sub)) {
            (Some(main), Some(sub)) => self.match_pair(&main, &sub),
            // Only one part is usable: match it alone.
            (Some(name), None) | (None, Some(name)) => self.match_name(&name),
            (None, None) => None,
        };
        self.count(target);
    }

    /// The breeds that missing names looked like, most requested first (then
    /// by path), and how many names looked like none.
    pub fn snapshot(&self) -> (Vec<NearMiss>, u64) {
        let mut near_misses: Vec<NearMiss> = self
            .targets
            .iter()
            .zip(self.counters.iter())
            .map(|(target, counter)| NearMiss {
                looked_like: target.clone(),
                requests: counter.load(Ordering::Relaxed),
            })
            .filter(|near_miss| near_miss.requests > 0)
            .collect();
        near_misses.sort_by(|a, b| {
            b.requests
                .cmp(&a.requests)
                .then_with(|| a.looked_like.cmp(&b.looked_like))
        });
        (near_misses, self.unrecognised.load(Ordering::Relaxed))
    }

    fn count(&self, target: Option<usize>) {
        match target {
            Some(index) => &self.counters[index],
            None => &self.unrecognised,
        }
        .fetch_add(1, Ordering::Relaxed);
    }

    /// Matches one cleaned name, trying in order:
    /// 1. a known spelling (`husky`, `bloodhound`, `basset`);
    /// 2. the single closest known spelling within a few typos (`leonberger`);
    /// 3. the longest main breed name inside it (`siberianhusky` → `husky`).
    fn match_name(&self, name: &str) -> Option<usize> {
        if let Some(&target) = self.spellings.get(name) {
            return Some(target);
        }
        if let Some(target) = closest(name, self.spellings.iter().map(|(s, &t)| (s.as_str(), t))) {
            return Some(target);
        }
        let mut contained: Vec<&String> = self
            .breeds
            .keys()
            .filter(|main| main.len() >= MIN_CONTAINED_LEN && name.contains(main.as_str()))
            .collect();
        contained.sort_by_key(|main| std::cmp::Reverse(main.len()));
        match contained.as_slice() {
            [] => None,
            // Two different breeds of the same, longest length: too unsure.
            [first, second, ..] if first.len() == second.len() => None,
            [first, ..] => Some(self.target_index[*first]),
        }
    }

    /// Matches a cleaned main and sub-breed pair, trying in order:
    /// 1. the pair swapped (`frise/bichon` for `bichon/frise`);
    /// 2. the two run together, either way round (`bullterrier` for `terrier/bull`);
    /// 3. a real main breed with a typo in its sub-breed (`hound/afgan`);
    /// 4. a real sub-breed under a main breed with a typo (`huond/afghan`);
    /// 5. the sub-breed's name alone, then the main breed's, as known spellings
    ///    only (`springer` for `spaniel/springer`, `hound` for `hound/xyz`). No
    ///    typos here: with two names to try, a typo match is too often wrong
    ///    (`cane/corso` would become `dane`).
    fn match_pair(&self, main: &str, sub: &str) -> Option<usize> {
        if let Some(&target) = self.target_index.get(&format!("{sub}/{main}")) {
            return Some(target);
        }
        for joined in [format!("{sub}{main}"), format!("{main}{sub}")] {
            if let Some(&target) = self.spellings.get(&joined) {
                return Some(target);
            }
        }
        if let Some(subs) = self.breeds.get(main) {
            let candidates = subs
                .iter()
                .map(|s| (s.as_str(), self.target_index[&format!("{main}/{s}")]));
            if let Some(target) = closest(sub, candidates) {
                return Some(target);
            }
        } else {
            let candidates = self
                .breeds
                .iter()
                .filter(|(_, subs)| subs.iter().any(|s| s == sub))
                .map(|(m, _)| (m.as_str(), self.target_index[&format!("{m}/{sub}")]));
            if let Some(target) = closest(main, candidates) {
                return Some(target);
            }
        }
        self.spellings
            .get(sub)
            .or_else(|| self.spellings.get(main))
            .copied()
    }
}

/// Lowercases a name and drops the separators people put in breed names
/// (`golden-retriever`, `shiba_inu`, `bull dog`). Returns `None` for a name
/// with any other character, or none left, or longer than [`MAX_NAME_LEN`].
fn clean(name: &str) -> Option<String> {
    if name.len() > MAX_NAME_LEN {
        return None;
    }
    let mut cleaned = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            'a'..='z' | 'A'..='Z' => cleaned.push(c.to_ascii_lowercase()),
            '-' | '_' | ' ' => {}
            _ => return None,
        }
    }
    (!cleaned.is_empty()).then_some(cleaned)
}

/// How many typos to allow: one in a short name, two in a longer one.
fn typo_allowance(name: &str) -> usize {
    if name.len() <= 5 { 1 } else { 2 }
}

/// The target of the single candidate closest to `name` within its typo
/// allowance. `None` if none is close enough, or if candidates for two
/// different targets are equally close.
fn closest<'a>(name: &str, candidates: impl Iterator<Item = (&'a str, usize)>) -> Option<usize> {
    let allowance = typo_allowance(name);
    let mut best: Option<(usize, usize)> = None; // (distance, target)
    let mut tied = false;
    for (candidate, target) in candidates {
        // Lengths further apart than the allowance can never be close enough.
        if candidate.len().abs_diff(name.len()) > allowance {
            continue;
        }
        let distance = edit_distance(name, candidate);
        if distance > allowance {
            continue;
        }
        match best {
            Some((best_distance, best_target)) if distance == best_distance => {
                tied |= target != best_target;
            }
            Some((best_distance, _)) if distance > best_distance => {}
            _ => {
                best = Some((distance, target));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(_, target)| target)
}

/// The number of single-letter insertions, deletions or substitutions that
/// turn `a` into `b` (Levenshtein distance). Both are short ASCII names.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few real breeds, enough for every rule.
    fn near_misses() -> NearMisses {
        let breeds: BTreeMap<String, Vec<String>> = [
            ("bullterrier", vec!["staffordshire"]),
            ("frise", vec!["bichon"]),
            ("german", vec!["shepherd"]),
            ("hound", vec!["afghan", "basset", "blood", "english"]),
            ("husky", vec![]),
            ("labrador", vec![]),
            ("leonberg", vec![]),
            ("setter", vec!["english", "irish"]),
            ("shiba", vec![]),
            ("spaniel", vec!["cocker", "irish"]),
            ("springer", vec!["english"]),
            ("terrier", vec!["scottish"]),
        ]
        .into_iter()
        .map(|(main, subs)| {
            (
                main.to_string(),
                subs.into_iter().map(String::from).collect(),
            )
        })
        .collect();
        NearMisses::new(&breeds)
    }

    fn looked_like(near_misses: &NearMisses) -> Vec<(String, u64)> {
        let (list, _) = near_misses.snapshot();
        list.into_iter()
            .map(|n| (n.looked_like, n.requests))
            .collect()
    }

    #[test]
    fn matches_single_names() {
        for (name, expected) in [
            ("husky", Some("husky")),
            ("HUSKY", Some("husky")),
            ("germanshepherd", Some("german/shepherd")),
            ("bloodhound", Some("hound/blood")),
            ("bassethound", Some("hound/basset")),
            ("cockerspaniel", Some("spaniel/cocker")),
            ("basset", Some("hound/basset")),
            ("golden-retriever", None),
            ("german-shepherd", Some("german/shepherd")),
            ("shiba_inu", Some("shiba")),
            ("leonberger", Some("leonberg")),
            ("huskey", Some("husky")),
            ("siberianhusky", Some("husky")),
            ("scottishterrier", Some("terrier/scottish")),
            ("pharaohhound", Some("hound")),
            // A sub-breed of more than one breed is not guessed.
            ("english", None),
            ("irish", None),
            ("cat", None),
            ("collie(rough)", None),
            ("", None),
        ] {
            let target = clean(name).and_then(|n| near_misses().match_name(&n));
            let found = target.map(|t| near_misses().targets[t].clone());
            assert_eq!(found.as_deref(), expected, "{name}");
        }
    }

    #[test]
    fn matches_pairs() {
        for ((main, sub), expected) in [
            (("bichon", "frise"), Some("frise/bichon")),
            (("shepherd", "german"), Some("german/shepherd")),
            (("terrier", "bull"), Some("bullterrier")),
            (("hound", "afgan"), Some("hound/afghan")),
            (("huond", "afghan"), Some("hound/afghan")),
            (("spaniel", "springer"), Some("springer")),
            (("retriever", "labrador"), Some("labrador")),
            (("hound", "xyz"), Some("hound")),
            (("hound-x", "afghan"), Some("hound/afghan")),
            // No typo guesses in the last rule: "husk" is one letter from
            // "husky", but as half of a pair it is too unsure.
            (("husk", "corso"), None),
            (("cane", "corso"), None),
        ] {
            let target = match (clean(main), clean(sub)) {
                (Some(m), Some(s)) => near_misses().match_pair(&m, &s),
                _ => None,
            };
            let found = target.map(|t| near_misses().targets[t].clone());
            assert_eq!(found.as_deref(), expected, "{main}/{sub}");
        }
    }

    #[test]
    fn counts_and_sorts_by_requests() {
        let near_misses = near_misses();
        near_misses.record_name("germanshepherd");
        near_misses.record_name("GermanShepherd");
        near_misses.record_name("huskey");
        near_misses.record_pair("bichon", "frise");
        near_misses.record_pair("bichon", "frise");
        near_misses.record_name("cat");
        near_misses.record_name("<script>");
        near_misses.record_pair("$$$", "%%%");
        near_misses.record_name(&"a".repeat(1000));

        assert_eq!(
            looked_like(&near_misses),
            vec![
                ("frise/bichon".to_string(), 2),
                ("german/shepherd".to_string(), 2),
                ("husky".to_string(), 1),
            ]
        );
        assert_eq!(near_misses.snapshot().1, 4);
    }

    #[test]
    fn a_pair_with_one_unusable_part_matches_the_other() {
        let near_misses = near_misses();
        near_misses.record_pair("hound!", "basset");
        assert_eq!(
            looked_like(&near_misses),
            vec![("hound/basset".to_string(), 1)]
        );
    }

    #[test]
    fn edit_distance_counts_single_letter_changes() {
        assert_eq!(edit_distance("husky", "husky"), 0);
        assert_eq!(edit_distance("huskey", "husky"), 1);
        assert_eq!(edit_distance("leonberger", "leonberg"), 2);
        assert_eq!(edit_distance("", "pug"), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
    }

    #[test]
    fn closest_refuses_ties_between_breeds() {
        // "bat" is one letter from both "cat" and "rat".
        let candidates = [("cat", 0), ("rat", 1)];
        assert_eq!(closest("bat", candidates.into_iter()), None);
        assert_eq!(closest("cot", candidates.into_iter()), Some(0));
        // Two spellings of the same breed at the same distance are fine.
        assert_eq!(
            closest("bat", [("cat", 0), ("rat", 0)].into_iter()),
            Some(0)
        );
    }
}
