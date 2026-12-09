//! The GitHub facts source (SPEC §10.3): pure functions from a GraphQL
//! response to facts-cache entries, and the queries that fetch them. The
//! IO (running `gh`) is in [`super`].

use crate::config::LabelFact;
use crate::thread::facts::{CiStatus, Fact, FactEntry, PrState, ReviewDecision};
use crate::thread::{Evidence, Time};
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SOURCE: &str = "github";

/// Label name → the fact it stands for (`[threads.github.labels]`).
pub type LabelMap = BTreeMap<String, LabelFact>;

/// The fields every query asks of a PR.
const PR_FIELDS: &str = "fragment pr on PullRequest { \
  number url title state isDraft updatedAt headRefOid headRefName \
  repository { nameWithOwner } \
  labels(first: 30) { nodes { name } } \
  reviewDecision mergeable mergeStateStatus \
  reviewRequests(first: 10) { nodes { requestedReviewer { \
    ... on User { login } ... on Team { slug } ... on Bot { login } } } } \
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } }";

/// The search the puller runs every 2 minutes: my open PRs, plus `extra`
/// terms from config (`org:…`).
pub fn search_terms(extra: Option<&str>) -> String {
    let mut q = "is:pr is:open author:@me".to_string();
    if let Some(x) = extra.map(str::trim).filter(|x| !x.is_empty()) {
        q.push(' ');
        q.push_str(x);
    }
    q
}

/// One search for my open PRs. Its one variable is `q`.
pub fn search_query() -> String {
    format!(
        "query($q: String!) {{ search(query: $q, type: ISSUE, first: 100) {{ \
         nodes {{ ...pr }} }} }} {PR_FIELDS}"
    )
}

/// A GraphQL variable: `gh api graphql` takes strings with `-f`, numbers
/// with `-F`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Var {
    Str(String, String),
    Int(String, u64),
}

/// A query for these PRs by number (a re-pull of one thread), and its
/// variables. Repos and numbers go in variables, never the query text.
pub fn prs_query(prs: &[(&str, u64)]) -> (String, Vec<Var>) {
    let mut params = Vec::new();
    let mut body = String::new();
    let mut vars = Vec::new();
    for (i, (repo, number)) in prs.iter().enumerate() {
        let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
        params.push(format!("$o{i}: String!, $r{i}: String!, $n{i}: Int!"));
        body.push_str(&format!(
            "p{i}: repository(owner: $o{i}, name: $r{i}) {{ pullRequest(number: $n{i}) {{ ...pr }} }} "
        ));
        vars.push(Var::Str(format!("o{i}"), owner.to_string()));
        vars.push(Var::Str(format!("r{i}"), name.to_string()));
        vars.push(Var::Int(format!("n{i}"), *number));
    }
    (
        format!("query({}) {{ {body}}} {PR_FIELDS}", params.join(", ")),
        vars,
    )
}

/// The entries a search response holds, one per PR.
pub fn search_facts(
    resp: &Value,
    now: Time,
    labels: &LabelMap,
) -> Result<Vec<(Evidence, FactEntry)>> {
    let Some(nodes) = resp.pointer("/data/search/nodes").and_then(Value::as_array) else {
        bail!("GitHub search failed: {}", errors(resp));
    };
    Ok(nodes
        .iter()
        .filter_map(|n| pr_entry(n, now, labels))
        .collect())
}

/// The entries a [`prs_query`] response holds. A PR GitHub can't find is
/// left out.
pub fn prs_facts(resp: &Value, now: Time, labels: &LabelMap) -> Result<Vec<(Evidence, FactEntry)>> {
    let Some(data) = resp.get("data").and_then(Value::as_object) else {
        bail!("GitHub PR lookup failed: {}", errors(resp));
    };
    Ok(data
        .values()
        .filter_map(|repo| repo.get("pullRequest"))
        .filter_map(|n| pr_entry(n, now, labels))
        .collect())
}

fn errors(resp: &Value) -> String {
    let msgs: Vec<&str> = resp
        .get("errors")
        .and_then(Value::as_array)
        .map(|es| es.iter().filter_map(|e| e["message"].as_str()).collect())
        .unwrap_or_default();
    if msgs.is_empty() {
        "no data in the response".into()
    } else {
        msgs.join("; ")
    }
}

/// One PR node → its evidence and facts. `None` for a node that isn't a
/// PR (a search can return issues' empty fragments).
fn pr_entry(n: &Value, now: Time, labels: &LabelMap) -> Option<(Evidence, FactEntry)> {
    let repo = n.pointer("/repository/nameWithOwner")?.as_str()?;
    let number = n.get("number")?.as_u64()?;
    let ev = Evidence::Pr {
        repo: repo.to_string(),
        number,
    };
    let label_facts: Vec<LabelFact> = n
        .pointer("/labels/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| l["name"].as_str())
        .filter_map(|name| {
            labels
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, f)| *f)
        })
        .collect();
    let has = |f: LabelFact| label_facts.contains(&f);

    let mut facts = Vec::new();
    let state = match n["state"].as_str() {
        Some("MERGED") => PrState::Merged,
        Some("CLOSED") => PrState::Closed,
        _ => PrState::Open,
    };
    facts.push(Fact::Pr {
        state,
        draft: n["isDraft"].as_bool().unwrap_or(false),
    });

    let rollup = n
        .pointer("/commits/nodes/0/commit/statusCheckRollup/state")
        .and_then(Value::as_str);
    let ci = if has(LabelFact::CiRed) {
        Some(CiStatus::Red)
    } else {
        match rollup {
            Some("SUCCESS") => Some(CiStatus::Green),
            Some("FAILURE" | "ERROR") => Some(CiStatus::Red),
            Some("PENDING" | "EXPECTED") => Some(CiStatus::Pending),
            _ => None,
        }
    };
    if let Some(status) = ci {
        facts.push(Fact::Ci { status });
    }

    let decision = if has(LabelFact::ChangesRequested) {
        Some(ReviewDecision::ChangesRequested)
    } else {
        match n["reviewDecision"].as_str() {
            Some("APPROVED") => Some(ReviewDecision::Approved),
            Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
            _ => None,
        }
    };
    let requested: Vec<String> = n
        .pointer("/reviewRequests/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let who = &r["requestedReviewer"];
            who["login"]
                .as_str()
                .or_else(|| who["slug"].as_str())
                .map(|s| format!("@{s}"))
        })
        .collect();
    if decision.is_some() || !requested.is_empty() {
        facts.push(Fact::Review {
            decision,
            requested,
        });
    }

    // GitHub often answers UNKNOWN on a first read; then only a label says.
    let conflicted = if has(LabelFact::Conflicted) {
        Some(true)
    } else {
        match (n["mergeable"].as_str(), n["mergeStateStatus"].as_str()) {
            (Some("CONFLICTING"), _) | (_, Some("DIRTY")) => Some(true),
            (Some("MERGEABLE"), _) => Some(false),
            _ => None,
        }
    };
    if state == PrState::Open {
        if let Some(conflicted) = conflicted {
            facts.push(Fact::Merge { conflicted });
        }
    }

    if let Some(sha) = n["headRefOid"].as_str() {
        facts.push(Fact::Head {
            sha: sha.to_string(),
        });
    }

    if let Some(name) = n["headRefName"].as_str() {
        facts.push(Fact::Branch {
            name: name.to_string(),
        });
    }

    let updated_at = n["updatedAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
    Some((
        ev,
        FactEntry {
            source: SOURCE.to_string(),
            fetched_at: now,
            url: n["url"].as_str().map(str::to_string),
            title: n["title"].as_str().map(str::to_string),
            updated_at,
            facts,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Time {
        chrono::DateTime::parse_from_rfc3339("2026-12-09T10:00:00+11:00").unwrap()
    }

    fn fixture(name: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/thread/puller/fixtures")
            .join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn facts_of<'a>(entries: &'a [(Evidence, FactEntry)], ev: &str) -> &'a [Fact] {
        &entries
            .iter()
            .find(|(e, _)| e.to_string() == ev)
            .unwrap_or_else(|| panic!("no entry for {ev}"))
            .1
            .facts
    }

    #[test]
    fn a_search_gives_one_entry_per_pr_with_its_facts() {
        let entries = search_facts(&fixture("search.json"), now(), &LabelMap::new()).unwrap();
        assert_eq!(entries.len(), 3);

        let (ev, e) = &entries[0];
        assert_eq!(ev.to_string(), "pr:acme/widgets#12");
        assert_eq!(e.source, "github");
        assert_eq!(e.fetched_at, now());
        assert_eq!(
            e.url.as_deref(),
            Some("https://github.com/acme/widgets/pull/12")
        );
        assert_eq!(e.title.as_deref(), Some("Add retry to the upload client"));
        assert_eq!(
            e.updated_at.map(|t| t.to_rfc3339()),
            Some("2026-12-08T22:15:00+00:00".into())
        );
        assert_eq!(
            e.facts,
            [
                Fact::Pr {
                    state: PrState::Open,
                    draft: true
                },
                Fact::Ci {
                    status: CiStatus::Red
                },
                Fact::Merge { conflicted: true },
                Fact::Head {
                    sha: "a1b2c3d".into()
                },
                Fact::Branch {
                    name: "add-retry".into()
                },
            ]
        );

        assert_eq!(
            facts_of(&entries, "pr:acme/widgets#15"),
            [
                Fact::Pr {
                    state: PrState::Open,
                    draft: false
                },
                Fact::Ci {
                    status: CiStatus::Green
                },
                Fact::Review {
                    decision: Some(ReviewDecision::ChangesRequested),
                    requested: vec![]
                },
                Fact::Merge { conflicted: false },
                Fact::Head {
                    sha: "d4e5f6a".into()
                },
            ]
        );
        assert_eq!(
            facts_of(&entries, "pr:acme/gears#18"),
            [
                Fact::Pr {
                    state: PrState::Open,
                    draft: false
                },
                Fact::Ci {
                    status: CiStatus::Pending
                },
                Fact::Review {
                    decision: Some(ReviewDecision::ReviewRequired),
                    requested: vec!["@octo-reviewer".into(), "@core-team".into()]
                },
                Fact::Head {
                    sha: "0f1e2d3".into()
                },
            ]
        );
    }

    #[test]
    fn a_pr_names_its_head_branch_for_matching() {
        let entries = search_facts(&fixture("search.json"), now(), &LabelMap::new()).unwrap();
        assert!(
            facts_of(&entries, "pr:acme/widgets#12").contains(&Fact::Branch {
                name: "add-retry".into()
            })
        );
        assert!(search_query().contains("headRefName"));
    }

    #[test]
    fn mapped_labels_stand_for_facts_github_leaves_empty() {
        let labels: LabelMap = [
            ("Needs Changes".to_string(), LabelFact::ChangesRequested),
            ("merge-conflict".to_string(), LabelFact::Conflicted),
        ]
        .into();
        let entries = search_facts(&fixture("search.json"), now(), &labels).unwrap();
        // #18 carries both labels; GitHub gave no review decision changes
        // and an UNKNOWN merge state.
        let facts = facts_of(&entries, "pr:acme/gears#18");
        assert!(
            facts.contains(&Fact::Merge { conflicted: true }),
            "{facts:?}"
        );
        assert!(
            facts.contains(&Fact::Review {
                decision: Some(ReviewDecision::ChangesRequested),
                requested: vec!["@octo-reviewer".into(), "@core-team".into()]
            }),
            "{facts:?}"
        );
    }

    #[test]
    fn a_pr_lookup_reads_each_aliased_pr_and_skips_missing_ones() {
        let entries = prs_facts(&fixture("prs.json"), now(), &LabelMap::new()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0.to_string(), "pr:acme/widgets#9");
        assert_eq!(
            entries[0].1.facts,
            [
                Fact::Pr {
                    state: PrState::Merged,
                    draft: false
                },
                Fact::Ci {
                    status: CiStatus::Green
                },
                Fact::Review {
                    decision: Some(ReviewDecision::Approved),
                    requested: vec![]
                },
                Fact::Head {
                    sha: "9a8b7c6".into()
                },
            ]
        );
    }

    #[test]
    fn a_response_with_only_errors_fails_with_their_messages() {
        let resp = serde_json::json!({"errors": [{"message": "API rate limit exceeded"}]});
        let e = search_facts(&resp, now(), &LabelMap::new()).unwrap_err();
        assert!(e.to_string().contains("API rate limit exceeded"), "{e}");
    }

    #[test]
    fn a_lookup_query_passes_repos_and_numbers_as_variables() {
        let (q, vars) = prs_query(&[("acme/widgets", 12), ("acme/gears", 3)]);
        assert!(q.contains("p1: repository(owner: $o1, name: $r1)"), "{q}");
        assert!(!q.contains("acme"), "values stay out of the query text");
        assert_eq!(vars[3], Var::Str("o1".into(), "acme".into()));
        assert_eq!(vars[5], Var::Int("n1".into(), 3));
    }

    #[test]
    fn search_terms_add_the_configured_scope() {
        assert_eq!(search_terms(None), "is:pr is:open author:@me");
        assert_eq!(
            search_terms(Some(" org:acme ")),
            "is:pr is:open author:@me org:acme"
        );
    }
}
