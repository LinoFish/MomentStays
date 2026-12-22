//! The scan-inspection cache rules of the Apple app (port of the decisions
//! `SourceInspectionCache` in `apple/macos/Sources/ConversionService.swift`
//! made between its file reads).
//!
//! The cache keeps, per selected file, the file version it inspected, one
//! neutral parse (a private snapshot or the parse error) and one scan row
//! per conversion direction. Reading versions (`lstat`), listing folders,
//! parsing, writing and removing snapshots stay on the platform; these are
//! the rules it applies to what it read:
//!
//! * what a stored version is compared with, and when a stored listing,
//!   folder inventory or Live Photo movie selection may be reused
//!   (`stamps`, `extensions`),
//! * which cached entries a scan evicts (`evict_unselected`: every entry
//!   outside a completed selection; a cancelled selection evicts nothing and
//!   answers no rows),
//! * per file, before anything is read (`entry`): a file without a version
//!   is dropped; an entry whose version differs is replaced (its snapshot
//!   removed); an image over [`burst::MAX_IMAGE`] with a burst filename is
//!   answered with the limited row and never parsed; the Apple pair
//!   direction (`to-android`) checks the sibling movies first,
//! * where the row comes from (`projection`): a stored row of this
//!   direction is a hit (for `to-android` only while the sibling versions are
//!   unchanged, otherwise that row is dropped); `to-android` otherwise runs
//!   the pair validation; every other direction reads the source and reuses
//!   the one neutral parse (its error, or its snapshot, parsing again when
//!   the snapshot is gone): `to-apple` answers the neutral row, the transfer
//!   directions validate the parsed photo,
//! * after the row (`finish`): the capture-time facts are read once per
//!   entry, the Honor private HDR preflight once per entry and only for an
//!   Honor private HDR row.

const TO_APPLE: &str = "to-apple";
const TO_ANDROID: &str = "to-android";

pub const STILL_EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "heic", "heif"];
pub const MOVIE_EXTENSIONS: [&str; 2] = ["mov", "mp4"];

/// Where the neutral (direction-independent) parse of an entry stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Neutral {
    None,
    Error,
    Snapshot,
}

/// Facts about one selected file before it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryFacts {
    /// `lstat` found a regular file.
    pub version_present: bool,
    /// A cached entry exists and its version equals the current one.
    pub entry_matches: bool,
    /// The file is larger than [`burst::MAX_IMAGE`].
    pub over_limit: bool,
    /// The filename is a burst candidate (`burst-filename`); only asked when
    /// `over_limit`.
    pub burst_candidate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryAction {
    /// No version: drop the entry (and its snapshot), answer no row.
    Missing,
    /// Answer the limited (unparsed) row and store it for the direction.
    Limited,
    /// Go on to `projection`.
    Inspect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryPlan {
    pub action: EntryAction,
    /// Replace the cached entry with an empty one for the current version,
    /// removing the old entry's snapshot.
    pub replace: bool,
    /// List the sibling movies and compare them with the entry's stored
    /// pair versions before `projection`.
    pub check_pair: bool,
}

pub fn entry(direction: &str, f: EntryFacts) -> EntryPlan {
    if !f.version_present {
        return EntryPlan {
            action: EntryAction::Missing,
            replace: false,
            check_pair: false,
        };
    }
    let replace = !f.entry_matches;
    if f.over_limit && f.burst_candidate {
        return EntryPlan {
            action: EntryAction::Limited,
            replace,
            check_pair: false,
        };
    }
    EntryPlan {
        action: EntryAction::Inspect,
        replace,
        check_pair: direction == TO_ANDROID,
    }
}

/// Facts at the start of `projection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionFacts {
    /// The sibling movies' versions differ from the entry's stored ones
    /// (always for an entry that stored none). Only for `check_pair`.
    pub pair_changed: bool,
    /// The entry stores a row for this direction.
    pub cached: bool,
    pub neutral: Neutral,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The stored row (a projection hit), rebased.
    Cached,
    /// The Apple pair validation (`AndroidExport.scanFile`).
    PairValidation,
    /// Read the source bytes; the neutral parse is `neutral`.
    Read,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeutralUse {
    /// Parse the bytes, store the neutral row and the snapshot or error.
    Parse,
    /// Answer the stored parse error.
    StoredError,
    /// Decode the stored snapshot; parse again when it cannot be read.
    SnapshotElseParse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowFrom {
    Cached,
    PairValidation,
    /// The neutral row (`NativeBatch.scanFile`) stored by the parse.
    NeutralRow,
    /// The transfer validation (`AndroidTransfer.scanFile`) of the parse.
    TransferValidation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionPlan {
    /// Drop the stored `to-android` row and store the current pair versions.
    pub reset_pair: bool,
    pub source: Source,
    /// Only for `Source::Read`.
    pub neutral: Option<NeutralUse>,
    pub row: RowFrom,
}

pub fn projection(direction: &str, check_pair: bool, f: ProjectionFacts) -> ProjectionPlan {
    let reset_pair = check_pair && f.pair_changed;
    let cached = f.cached && !reset_pair;
    if cached {
        return ProjectionPlan {
            reset_pair,
            source: Source::Cached,
            neutral: None,
            row: RowFrom::Cached,
        };
    }
    if direction == TO_ANDROID {
        return ProjectionPlan {
            reset_pair,
            source: Source::PairValidation,
            neutral: None,
            row: RowFrom::PairValidation,
        };
    }
    let neutral = match f.neutral {
        Neutral::None => NeutralUse::Parse,
        Neutral::Error => NeutralUse::StoredError,
        Neutral::Snapshot => NeutralUse::SnapshotElseParse,
    };
    ProjectionPlan {
        reset_pair,
        source: Source::Read,
        neutral: Some(neutral),
        row: if direction == TO_APPLE {
            RowFrom::NeutralRow
        } else {
            RowFrom::TransferValidation
        },
    }
}

/// Whether `projection` can be reached with these facts. A neutral parse
/// always stores the `to-apple` row and nothing removes it before the entry
/// is replaced, so `to-apple` never reads a source whose parse is done;
/// only `to-android` checks the pair, and only a checked pair changes.
pub fn reachable(direction: &str, check_pair: bool, f: ProjectionFacts) -> bool {
    if check_pair != (direction == TO_ANDROID) || (!check_pair && f.pair_changed) {
        return false;
    }
    !(direction == TO_APPLE && !f.cached && f.neutral != Neutral::None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinishFacts {
    pub time_checked: bool,
    pub honor_private_hdr: bool,
    pub hdr_checked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinishPlan {
    pub check_time: bool,
    pub preflight_hdr: bool,
}

pub fn finish(f: FinishFacts) -> FinishPlan {
    FinishPlan {
        check_time: !f.time_checked,
        preflight_hdr: f.honor_private_hdr && !f.hdr_checked,
    }
}

/// A completed selection evicts every entry outside it; a cancelled one
/// evicts nothing.
pub fn evict_unselected(cancelled: bool) -> bool {
    !cancelled
}

/// Whether recorded stamps validate a stored listing, inventory or
/// selection: same count, each equal (absent versions equal each other),
/// and, when `require_present`, none absent.
pub fn stamps_valid(
    require_present: bool,
    recorded: &[Option<&str>],
    current: &[Option<&str>],
) -> bool {
    recorded.len() == current.len()
        && recorded.iter().zip(current).all(|(a, b)| a == b)
        && (!require_present || recorded.iter().all(Option::is_some))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::decisions::settings::DIRECTIONS;

    const BOOLS: [bool; 2] = [false, true];

    fn facts(present: bool, matches: bool, over: bool, burst: bool) -> EntryFacts {
        EntryFacts {
            version_present: present,
            entry_matches: matches,
            over_limit: over,
            burst_candidate: burst,
        }
    }

    #[test]
    fn missing_version_drops_the_entry() {
        for d in DIRECTIONS {
            for m in BOOLS {
                for o in BOOLS {
                    for b in BOOLS {
                        let p = entry(d, facts(false, m, o, b));
                        assert_eq!(p.action, EntryAction::Missing);
                        assert!(!p.replace && !p.check_pair);
                    }
                }
            }
        }
    }

    #[test]
    fn changed_version_replaces_and_large_bursts_are_limited() {
        let p = entry(TO_APPLE, facts(true, false, true, true));
        assert_eq!(
            (p.action, p.replace, p.check_pair),
            (EntryAction::Limited, true, false)
        );
        let p = entry(TO_ANDROID, facts(true, true, true, false));
        assert_eq!(
            (p.action, p.replace, p.check_pair),
            (EntryAction::Inspect, false, true)
        );
        let p = entry(TO_ANDROID, facts(true, true, false, true));
        assert_eq!(p.action, EntryAction::Inspect);
        assert!(!entry("android-to-android", facts(true, true, false, false)).check_pair);
    }

    #[test]
    fn pair_change_drops_the_android_row() {
        let f = ProjectionFacts {
            pair_changed: true,
            cached: true,
            neutral: Neutral::Snapshot,
        };
        let p = projection(TO_ANDROID, true, f);
        assert!(p.reset_pair);
        assert_eq!(p.source, Source::PairValidation);
        let p = projection(
            TO_ANDROID,
            true,
            ProjectionFacts {
                pair_changed: false,
                ..f
            },
        );
        assert_eq!((p.reset_pair, p.source), (false, Source::Cached));
    }

    #[test]
    fn neutral_parse_is_shared_by_directions() {
        let none = ProjectionFacts {
            pair_changed: false,
            cached: false,
            neutral: Neutral::None,
        };
        let p = projection(TO_APPLE, false, none);
        assert_eq!(
            (p.source, p.neutral, p.row),
            (Source::Read, Some(NeutralUse::Parse), RowFrom::NeutralRow)
        );
        for d in ["android-to-android", "honor-to-google"] {
            let p = projection(
                d,
                false,
                ProjectionFacts {
                    neutral: Neutral::Snapshot,
                    ..none
                },
            );
            assert_eq!(p.neutral, Some(NeutralUse::SnapshotElseParse));
            assert_eq!(p.row, RowFrom::TransferValidation);
            let p = projection(
                d,
                false,
                ProjectionFacts {
                    neutral: Neutral::Error,
                    ..none
                },
            );
            assert_eq!(p.neutral, Some(NeutralUse::StoredError));
        }
        assert!(!reachable(
            TO_APPLE,
            false,
            ProjectionFacts {
                neutral: Neutral::Error,
                ..none
            }
        ));
    }

    #[test]
    fn finish_checks_once() {
        let p = finish(FinishFacts {
            time_checked: false,
            honor_private_hdr: false,
            hdr_checked: false,
        });
        assert!(p.check_time && !p.preflight_hdr);
        let p = finish(FinishFacts {
            time_checked: true,
            honor_private_hdr: true,
            hdr_checked: false,
        });
        assert!(!p.check_time && p.preflight_hdr);
        assert!(!evict_unselected(true) && evict_unselected(false));
    }

    #[test]
    fn stamps() {
        assert!(stamps_valid(false, &[None, Some("a")], &[None, Some("a")]));
        assert!(!stamps_valid(true, &[None, Some("a")], &[None, Some("a")]));
        assert!(!stamps_valid(false, &[Some("a")], &[Some("b")]));
        assert!(!stamps_valid(false, &[Some("a")], &[Some("a"), Some("b")]));
        assert!(stamps_valid(true, &[], &[]));
    }
}
