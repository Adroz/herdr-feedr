//! The ticket-board facts source (SPEC §10.8): a pure function from the
//! board's REST responses for one card (the task, and its stories) to a
//! facts-cache entry, and below it the thin IO that reads the token from
//! the keychain and runs `curl`.

use super::rest;
use crate::config::{self, ThreadTicketsConfig};
use crate::thread::facts::{Fact, FactEntry, FactsCache};
use crate::thread::store::Store;
use crate::thread::{Evidence, Time};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;

pub const SOURCE: &str = "tickets";

/// The task fields and story fields the source reads.
const TASK_FIELDS: &str = "name,permalink_url,completed,modified_at,\
memberships.project.gid,memberships.section.gid,memberships.section.name";
const STORY_FIELDS: &str = "resource_subtype,created_at,created_by.gid,created_by.name";

/// One full pull: fetch each live thread's cards and replace the source's
/// entries. A card that fails is left out and its error recorded; the
/// cards that worked are still written.
pub fn pull(store: &Store, now: Time) -> Result<usize> {
    let cfg = config::load_threads_config(&config::default_config_dir()).tickets;
    let token = match token(&cfg) {
        Ok(t) => t,
        Err(why) => {
            return FactsCache::update(store.dir(), |c| c.source_unverified(SOURCE, why.into()))
                .map(|_| 0)
        }
    };
    let ids = held_ids(store)?;
    let (entries, failed) = fetch_cards(&cfg, &token, &ids, now);
    let n = entries.len();
    FactsCache::update(store.dir(), |c| {
        c.replace_source(SOURCE, entries, now);
        if !failed.is_empty() {
            c.source_failed(SOURCE, failed.join("; "));
        }
    })?;
    match failed.first() {
        Some(e) => bail!("ticket board: {e}"),
        None => Ok(n),
    }
}

/// Re-pull these cards only (`feedr thread pull`), merging their entries.
/// Returns how many the board answered for; without config or a token,
/// nothing is fetched and that is 0.
pub fn pull_cards(store: &Store, ids: &[String], now: Time) -> Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let cfg = config::load_threads_config(&config::default_config_dir()).tickets;
    let Ok(token) = token(&cfg) else {
        return Ok(0);
    };
    let (entries, failed) = fetch_cards(&cfg, &token, ids, now);
    let n = entries.len();
    FactsCache::update(store.dir(), |c| c.merge(entries))?;
    match failed.first() {
        Some(e) => bail!("ticket board: {e}"),
        None => Ok(n),
    }
}

/// Every card a live thread holds, attached or owned by a join.
fn held_ids(store: &Store) -> Result<Vec<String>> {
    let cache = FactsCache::load(store.dir())?;
    let mut live = store.list_live()?;
    crate::thread::matching::fill_joined(&mut live, &store.list_all()?, &cache);
    let mut ids: Vec<String> = live
        .iter()
        .flat_map(|t| {
            crate::thread::facts::checkable(t)
                .cloned()
                .collect::<Vec<_>>()
        })
        .filter_map(|ev| match ev {
            Evidence::Ticket { id } => Some(id),
            _ => None,
        })
        .collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Fetch each card: the entries that read, and why each other one failed.
fn fetch_cards(
    cfg: &ThreadTicketsConfig,
    token: &str,
    ids: &[String],
    now: Time,
) -> (Vec<(Evidence, FactEntry)>, Vec<String>) {
    let api = cfg.api.as_deref().unwrap_or_default().trim_end_matches('/');
    let mut entries = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        let got = fetch_card(api, id, token)
            .and_then(|(task, stories)| ticket_entry(id, &task, &stories, cfg, now));
        match got {
            Ok(e) => entries.push(e),
            Err(e) => failed.push(format!("{e:#}")),
        }
    }
    (entries, failed)
}

/// The personal token from the keychain, or why there is none.
fn token(cfg: &ThreadTicketsConfig) -> std::result::Result<String, &'static str> {
    let (Some(_), Some(service)) = (cfg.api.as_deref(), cfg.token_service.as_deref()) else {
        return Err("no ticket-board config");
    };
    rest::keychain_token(service, cfg.token_account.as_deref()).ok_or("no token in the keychain")
}

/// The task and stories responses for card `id`.
fn fetch_card(api: &str, id: &str, token: &str) -> Result<(Value, Value)> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("ticket {id}: not a card id");
    }
    let task = get(&format!("{api}/tasks/{id}?opt_fields={TASK_FIELDS}"), token)?;
    let stories = get(
        &format!("{api}/tasks/{id}/stories?opt_fields={STORY_FIELDS}"),
        token,
    )?;
    Ok((task, stories))
}

/// GET `url` with the token. The board answers errors as JSON too, so any
/// JSON body is the response; [`ticket_entry`] reads its errors.
fn get(url: &str, token: &str) -> Result<Value> {
    let resp = rest::get(url, token)?;
    serde_json::from_str(&resp.body)
        .map_err(|_| anyhow!("ticket board answered {url} with HTTP {}", resp.status))
}

/// One card's entry, from its task and stories responses. The card's
/// section is its evidence state: on the configured board (else its first
/// board), finished when the section is in `done_sections` or the card is
/// completed. A comment by anyone but me after my newest story is a
/// comment for me; without `me` set, no comment counts.
pub fn ticket_entry(
    id: &str,
    task: &Value,
    stories: &Value,
    cfg: &ThreadTicketsConfig,
    now: Time,
) -> Result<(Evidence, FactEntry)> {
    let Some(task) = task.get("data").filter(|d| d.is_object()) else {
        bail!("ticket {id}: {}", errors(task));
    };
    let Some(stories) = stories.get("data").and_then(Value::as_array) else {
        bail!("ticket {id} stories: {}", errors(stories));
    };
    let mut facts = Vec::new();
    if let Some(section) = section_of(task, cfg.project.as_deref()) {
        let name = section["name"].as_str().unwrap_or_default();
        let gid = section["gid"].as_str().unwrap_or_default();
        let done = task["completed"].as_bool().unwrap_or(false)
            || cfg
                .done_sections
                .iter()
                .any(|d| d == gid || d.eq_ignore_ascii_case(name));
        facts.push(Fact::Section {
            name: name.to_string(),
            done,
        });
    }
    if let Some(me) = cfg.me.as_deref() {
        if let Some(f) = comment_for(me, stories) {
            facts.push(f);
        }
    }
    let text = |k: &str| task[k].as_str().map(str::to_string);
    Ok((
        Evidence::Ticket { id: id.to_string() },
        FactEntry {
            source: SOURCE.to_string(),
            fetched_at: now,
            url: text("permalink_url"),
            title: text("name"),
            updated_at: task["modified_at"].as_str().and_then(time),
            facts,
        },
    ))
}

/// The card's section on `project`, else on its first board.
fn section_of<'a>(task: &'a Value, project: Option<&str>) -> Option<&'a Value> {
    let ms = task["memberships"].as_array()?;
    let m = match project {
        Some(p) => ms
            .iter()
            .find(|m| m["project"]["gid"].as_str() == Some(p))?,
        None => ms.first()?,
    };
    m.get("section").filter(|s| s.is_object())
}

/// The newest comment by someone else after my newest story, if any.
fn comment_for(me: &str, stories: &[Value]) -> Option<Fact> {
    let by_me = |s: &&Value| s["created_by"]["gid"].as_str() == Some(me);
    let at = |s: &Value| s["created_at"].as_str().and_then(time);
    let mine = stories.iter().filter(by_me).filter_map(at).max();
    stories
        .iter()
        .filter(|s| s["resource_subtype"].as_str() == Some("comment_added"))
        .filter(|s| !by_me(s))
        .filter_map(|s| Some((at(s)?, s)))
        .filter(|(when, _)| mine.is_none_or(|m| *when > m))
        .max_by_key(|(when, _)| *when)
        .map(|(when, s)| Fact::CommentForMe {
            by: s["created_by"]["name"]
                .as_str()
                .or(s["created_by"]["gid"].as_str())
                .unwrap_or("someone")
                .to_string(),
            at: when,
        })
}

fn time(s: &str) -> Option<Time> {
    chrono::DateTime::parse_from_rfc3339(s).ok()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Time {
        chrono::DateTime::parse_from_rfc3339("2026-12-09T10:00:00+11:00").unwrap()
    }

    fn t(s: &str) -> Time {
        chrono::DateTime::parse_from_rfc3339(s).unwrap()
    }

    fn fixture(name: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/thread/puller/fixtures")
            .join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn cfg() -> ThreadTicketsConfig {
        ThreadTicketsConfig {
            project: Some("900".into()),
            done_sections: vec!["Done".into(), "905".into()],
            me: Some("42".into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_card_reads_as_its_section_on_the_configured_board_and_a_comment_for_me() {
        let (ev, e) = ticket_entry(
            "1200",
            &fixture("ticket_task.json"),
            &fixture("ticket_stories.json"),
            &cfg(),
            now(),
        )
        .unwrap();
        assert_eq!(ev.to_string(), "ticket:1200");
        assert_eq!(e.source, "tickets");
        assert_eq!(e.fetched_at, now());
        assert_eq!(e.title.as_deref(), Some("Add a retry to the widget upload"));
        assert_eq!(
            e.url.as_deref(),
            Some("https://board.example.com/0/900/1200")
        );
        assert_eq!(e.updated_at, Some(t("2026-12-08T23:00:00Z")));
        assert_eq!(
            e.facts,
            vec![
                Fact::Section {
                    name: "In review".into(),
                    done: false
                },
                Fact::CommentForMe {
                    by: "Ben Lead".into(),
                    at: t("2026-12-08T22:30:00Z"),
                },
            ]
        );
    }

    #[test]
    fn a_done_section_or_a_completed_card_is_finished() {
        let mut task = fixture("ticket_task.json");
        let stories = serde_json::json!({"data": []});
        let mut c = cfg();
        c.done_sections = vec!["in REVIEW".into()];
        let (_, e) = ticket_entry("1200", &task, &stories, &c, now()).unwrap();
        assert_eq!(
            e.facts,
            vec![Fact::Section {
                name: "In review".into(),
                done: true
            }],
            "a done section matches by name, ignoring case"
        );

        task["data"]["completed"] = true.into();
        let (_, e) = ticket_entry("1200", &task, &stories, &cfg(), now()).unwrap();
        assert!(matches!(e.facts[0], Fact::Section { done: true, .. }));

        // Without a board in config, the first board's section counts.
        let c = ThreadTicketsConfig::default();
        let (_, e) = ticket_entry("1200", &task, &stories, &c, now()).unwrap();
        assert!(matches!(&e.facts[0], Fact::Section { name, .. } if name == "Backlog"));
    }

    #[test]
    fn my_newer_story_answers_the_comments_before_it() {
        let mut stories = fixture("ticket_stories.json");
        stories["data"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "resource_subtype": "comment_added",
                "created_at": "2026-12-08T22:45:00.000Z",
                "created_by": {"gid": "42", "name": "Me"},
            }));
        let task = fixture("ticket_task.json");
        let (_, e) = ticket_entry("1200", &task, &stories, &cfg(), now()).unwrap();
        assert!(
            !e.facts
                .iter()
                .any(|f| matches!(f, Fact::CommentForMe { .. })),
            "{:?}",
            e.facts
        );

        // Without my id, no comment can be for me.
        let mut c = cfg();
        c.me = None;
        let stories = fixture("ticket_stories.json");
        let (_, e) = ticket_entry("1200", &task, &stories, &c, now()).unwrap();
        assert_eq!(e.facts.len(), 1);
    }

    #[test]
    fn an_error_response_fails_with_its_messages() {
        let err = ticket_entry(
            "1299",
            &fixture("ticket_error.json"),
            &fixture("ticket_error.json"),
            &cfg(),
            now(),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "ticket 1299: task: Not a recognized ID: 1299"
        );
    }
}
