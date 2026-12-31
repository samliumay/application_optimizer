//! Which browser searches a round runs (`_discover_round`'s plan, as a pure function).
//!
//! Every search on a signed-in site costs a browser session, so only LinkedIn's Easy Apply searches
//! all run each round; Kariyer.net and the sign-in portals take turns through their lists. One round
//! counter is kept in the autopilot settings (`discover_index`): in round `r` a list that takes `k`
//! searches per round runs its items `r·k .. r·k+k` (wrapping round), so every list goes through all
//! of its items, whatever the other lists' lengths.

use serde_json::{Map, Value};

use giga_core::pyjson::str_or_empty;
use giga_jobs::portals::{SIGN_IN_PORTALS, searched};

/// `KARIYER_SEARCHES_PER_ROUND`: every browser search costs a session, so Kariyer.net searches take turns.
pub const KARIYER_SEARCHES_PER_ROUND: usize = 2;
/// Indeed searches per round (each one is a browser session, like Kariyer.net's).
pub const INDEED_SEARCHES_PER_ROUND: usize = 2;
/// Searches per round on each opt-in sign-in portal (XING, StepStone, Yenibiriş, ...).
pub const OTHER_SITE_SEARCHES_PER_ROUND: usize = 1;

/// A round's searches and how far the round counter moves.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchPlan<'a> {
    /// In the order they run: LinkedIn, Kariyer.net, then the sign-in portals.
    pub searches: Vec<&'a Map<String, Value>>,
    /// Added to `discover_index`: 1 when any list took turns, else 0.
    pub advance: i64,
}

/// Round `round`'s `per_round` items of `list`: from `round * per_round`, wrapping round (never the
/// same item twice in one round).
fn take_turns<'a>(list: &[&'a Map<String, Value>], round: i64, per_round: usize) -> Vec<&'a Map<String, Value>> {
    if list.is_empty() {
        return Vec::new();
    }
    let len = list.len() as i64;
    let first = round.wrapping_mul(per_round as i64);
    (0..list.len().min(per_round)).map(|i| list[first.wrapping_add(i as i64).rem_euclid(len) as usize]).collect()
}

/// The searches of one round from all `queries` (`{"portal", "name", "url"}`), the user's `sources`
/// (empty: all; opt-in sites only when named) and the round counter `round`.
pub fn plan_searches<'a>(queries: &'a [Map<String, Value>], sources: &[String], round: i64) -> SearchPlan<'a> {
    let portal_of = |q: &Map<String, Value>| str_or_empty(q.get("portal"));
    let wanted: Vec<&Map<String, Value>> = queries.iter().filter(|q| searched(&portal_of(q), sources)).collect();
    let of = |portal: &str| -> Vec<&'a Map<String, Value>> {
        wanted.iter().copied().filter(|q| portal_of(q) == portal).collect()
    };
    let mut searches = of("linkedin");
    let kariyer = take_turns(&of("kariyer"), round, KARIYER_SEARCHES_PER_ROUND);
    let mut took_turns = !kariyer.is_empty();
    searches.extend(kariyer);
    for site in &SIGN_IN_PORTALS {
        let per_round = if site.portal == "indeed" { INDEED_SEARCHES_PER_ROUND } else { OTHER_SITE_SEARCHES_PER_ROUND };
        let turns = take_turns(&of(site.portal), round, per_round);
        took_turns |= !turns.is_empty();
        searches.extend(turns);
    }
    SearchPlan { searches, advance: i64::from(took_turns) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn q(portal: &str, name: &str) -> Map<String, Value> {
        json!({"portal": portal, "name": name}).as_object().unwrap().clone()
    }

    fn names(plan: &SearchPlan<'_>) -> Vec<String> {
        plan.searches.iter().map(|q| str_or_empty(q.get("name"))).collect()
    }

    #[test]
    fn linkedin_all_others_take_turns() {
        let queries = vec![
            q("kariyer", "K0"),
            q("linkedin", "L0"),
            q("kariyer", "K1"),
            q("kariyer", "K2"),
            q("linkedin", "L1"),
            q("indeed", "I0"),
            q("xing", "X0"),
        ];
        let all: Vec<String> = Vec::new();
        let plan = plan_searches(&queries, &all, 0);
        assert_eq!(names(&plan), ["L0", "L1", "K0", "K1", "I0"], "XING is opt-in");
        assert_eq!(plan.advance, 1);
        // Round 1: Kariyer.net goes on from K2 and wraps; Indeed has one search, so it repeats.
        assert_eq!(names(&plan_searches(&queries, &all, 1)), ["L0", "L1", "K2", "K0", "I0"]);
        assert_eq!(names(&plan_searches(&queries, &all, -1)), ["L0", "L1", "K1", "K2", "I0"]);
    }

    /// The review's case: Indeed (two per round) next to XING (one per round, four titles). Every
    /// XING title comes up within four rounds, and every Indeed one within two.
    #[test]
    fn every_list_goes_through_all_its_items() {
        let mut queries: Vec<Map<String, Value>> = (0..4).map(|i| q("xing", &format!("X{i}"))).collect();
        queries.extend((0..3).map(|i| q("indeed", &format!("I{i}"))));
        let picked = vec!["xing".to_string(), "indeed".to_string()];
        let mut seen = std::collections::BTreeSet::new();
        for round in 0..4 {
            let plan = plan_searches(&queries, &picked, round);
            assert_eq!(plan.advance, 1);
            let n = names(&plan);
            assert_eq!(n.iter().filter(|x| x.starts_with('I')).count(), 2, "{n:?}");
            assert_ne!(n[0], n[1], "never the same search twice in a round: {n:?}");
            seen.extend(n);
        }
        let want: Vec<String> = ["I0", "I1", "I2", "X0", "X1", "X2", "X3"].iter().map(|s| s.to_string()).collect();
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), want);
        // A huge counter does not overflow.
        assert_eq!(plan_searches(&queries, &picked, i64::MAX).searches.len(), 3);
    }

    #[test]
    fn sources_pick_and_opt_in_sites_need_a_name() {
        let queries =
            vec![q("linkedin", "L0"), q("xing", "X0"), q("xing", "X1"), q("wellfound", "W0"), q("kariyer", "K0")];
        let picked = vec!["xing".to_string(), "kariyer".to_string()];
        let plan = plan_searches(&queries, &picked, 1);
        assert_eq!(names(&plan), ["K0", "X1"]);
        assert_eq!(plan.advance, 1);
        assert_eq!(plan_searches(&[q("linkedin", "L0")], &[], 3).advance, 0, "LinkedIn alone takes no turns");
    }

    #[test]
    fn nothing_to_search() {
        let plan = plan_searches(&[], &[], 5);
        assert!(plan.searches.is_empty());
        assert_eq!(plan.advance, 0);
        let odd = vec![json!({"name": "no portal"}).as_object().unwrap().clone()];
        assert!(plan_searches(&odd, &[], 0).searches.is_empty());
    }
}
