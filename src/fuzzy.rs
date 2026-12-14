//! Fuzzy matching of a typed query against file paths, in the spirit of
//! fzf: the query's characters must appear in the path in order. Matches
//! that run together, start a word, or fall inside the file name rank
//! higher, so `rdme` finds `docs/README.md` before `read/dme.md`.

/// Where a query matched a path, and how well.
#[derive(Default)]
pub struct Match {
    pub score: i64,
    /// Indices of the matched characters in the path, in order.
    pub positions: Vec<usize>,
}

const PER_CHAR: i64 = 16;
const WORD_START: i64 = 8;
const SEGMENT_START: i64 = 10;
const CAMEL: i64 = 7;
const RUN: i64 = 6;
const GAP_OPEN: i64 = 3;
const IN_NAME: i64 = 24;

/// How `query` matches `path`, or `None` when it doesn't. Whitespace in
/// the query is ignored. The match ignores case unless the query has a
/// capital letter in it.
pub fn matches(query: &str, path: &str) -> Option<Match> {
    let exact = query.chars().any(char::is_uppercase);
    let fold = |c: char| match exact {
        true => c,
        false => c.to_lowercase().next().unwrap_or(c),
    };
    let query: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(fold)
        .collect();
    if query.is_empty() {
        return Some(Match::default());
    }
    let path: Vec<char> = path.chars().collect();
    let folded: Vec<char> = path.iter().copied().map(fold).collect();
    let name_start = path.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    // On a tie the last wins: the match in the file name.
    [(0, 0), (name_start, IN_NAME)]
        .into_iter()
        .filter_map(|(from, bonus)| {
            let positions = within(&folded, &query, from)?;
            let score = score(&path, &positions) + bonus;
            Some(Match { score, positions })
        })
        .max_by_key(|found| found.score)
}

/// The positions of `query` in `path` from `from` on: the first place the
/// whole query fits, then pulled together from its end, so the match is
/// as tight as that first fit allows.
fn within(path: &[char], query: &[char], from: usize) -> Option<Vec<usize>> {
    let mut left = query.iter().peekable();
    let end = (from..path.len()).find(|&i| {
        left.next_if_eq(&&path[i]);
        left.peek().is_none()
    })?;
    let mut left = query.iter().rev().peekable();
    let mut positions: Vec<usize> = (from..=end)
        .rev()
        .filter(|&i| left.next_if_eq(&&path[i]).is_some())
        .collect();
    positions.reverse();
    Some(positions)
}

fn score(path: &[char], positions: &[usize]) -> i64 {
    let mut total = 0;
    let mut previous: Option<usize> = None;
    for &at in positions {
        total += PER_CHAR;
        total += match at.checked_sub(1).map(|i| path[i]) {
            None | Some('/') => SEGMENT_START,
            Some('_' | '-' | '.' | ' ') => WORD_START,
            Some(b) if b.is_lowercase() && path[at].is_uppercase() => CAMEL,
            _ => 0,
        };
        total += match previous.replace(at) {
            Some(p) if p + 1 == at => RUN,
            Some(p) => -GAP_OPEN - (at - p - 1).min(20) as i64,
            None => 0,
        };
    }
    // Between two equal matches, the shorter path is the likelier one.
    total - path.len() as i64 / 8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score_of(query: &str, path: &str) -> i64 {
        matches(query, path).expect("matches").score
    }

    #[test]
    fn the_query_must_appear_in_order() {
        assert!(matches("abc", "a/b/c.md").is_some());
        assert!(matches("cba", "a/b/c.md").is_none());
        assert!(matches("xyz", "notes.md").is_none());
    }

    #[test]
    fn an_empty_query_matches_everything() {
        assert_eq!(
            matches("  ", "a.md").unwrap().positions,
            Vec::<usize>::new()
        );
    }

    #[test]
    fn positions_point_at_the_matched_characters() {
        let found = matches("rdm", "docs/README.md").unwrap();
        let path: Vec<char> = "docs/README.md".chars().collect();
        let picked: String = found.positions.iter().map(|&i| path[i]).collect();
        assert_eq!(picked.to_lowercase(), "rdm");
    }

    #[test]
    fn a_match_in_the_file_name_beats_one_spread_over_folders() {
        assert!(score_of("plan", "docs/plan.md") > score_of("plan", "p/l/a/n/notes.md"));
    }

    #[test]
    fn characters_that_run_together_rank_higher() {
        assert!(score_of("join", "join-shapes.md") > score_of("join", "j-o-i-n.md"));
    }

    #[test]
    fn a_capital_letter_makes_the_match_exact() {
        assert!(matches("readme", "README.md").is_some());
        assert!(matches("README", "readme.md").is_none());
    }

    #[test]
    fn shorter_paths_win_a_tie() {
        assert!(score_of("notes", "notes.md") > score_of("notes", "archive/2024/old/notes.md"));
    }

    #[test]
    fn wide_and_accented_characters_are_matched_as_characters() {
        let found = matches("日記", "メモ/日記.md").unwrap();
        assert_eq!(found.positions, vec![3, 4]);
    }
}
