//! `feedr thread <verb>` (SPEC §10). Every v1 verb is declared here, and
//! each feature fills in its own arm.

use super::facts::{self, FactsCache};
use super::live::Live;
use super::matching::{self, IgnoreList, Owners};
use super::priorities::{self, Priorities};
use super::resolve::{self, Context};
use super::store::Store;
use super::{clock, Author, ClaimedState, Entry, Evidence, GateCheck, GateOutcome, Thread, Time};
use super::{goto, tokens};
use crate::identity;
use crate::tui::socket::UnixSocketClient;
use anyhow::{anyhow, bail, Result};
use clap::{Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum ThreadCmd {
    /// Start a thread with a one-sentence goal; prints its id
    Start {
        /// The thread's goal: one sentence naming the outcome, not the
        /// activity, in about 90 characters (two lines of a narrow sidebar).
        /// Good: "Uploads accept .zip files". Bad: "Working on the upload gate
        /// and fixing CI"
        goal: String,
        /// The state it starts in
        #[arg(long, value_enum, default_value_t = ClaimedState::AgentWorking)]
        state: ClaimedState,
        #[command(flatten)]
        narrative: Narrative,
        /// A tag such as batch:2026-12-08; repeatable
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// The thread's scratch dir
        #[arg(long)]
        scratch_dir: Option<PathBuf>,
        /// The priority slug the thread serves, from the priorities list
        #[arg(long)]
        priority: Option<String>,
        /// Report as kind:session-id (resolved like `feedr whoami` when omitted)
        #[arg(long)]
        agent: Option<String>,
    },
    /// Report a thread's state; with --batch, one entry per thread as JSON on stdin
    Report {
        /// The thread to report on
        #[arg(required_unless_present = "batch", conflicts_with = "batch")]
        id: Option<String>,
        /// The state the thread is in now
        #[arg(
            long,
            value_enum,
            required_unless_present = "batch",
            conflicts_with = "batch"
        )]
        state: Option<ClaimedState>,
        #[command(flatten)]
        narrative: Narrative,
        /// Read a JSON list of {id, state, waiting_on, progress, next, evidence}
        /// entries from stdin and report each
        #[arg(long)]
        batch: bool,
        /// Report as kind:session-id (resolved like `feedr whoami` when omitted)
        #[arg(long)]
        agent: Option<String>,
    },
    /// Add a one-line note to a thread
    Note { id: String, text: String },
    /// Set a thread's goal, tags or scratch dir (the id never changes)
    Set {
        id: String,
        field: Field,
        /// The new value; tags take any number, none to clear
        values: Vec<String>,
    },
    /// Park a thread: end work on purpose before its goal is met
    Park {
        id: String,
        #[arg(long)]
        reason: String,
    },
    /// Record that the human saw the thread's goal change (run by the
    /// threads pane when its card opens)
    #[command(hide = true)]
    Seen { id: String },
    /// Print a thread and its whole log
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// List threads (all but done ones by default)
    List {
        #[arg(long)]
        json: bool,
        /// Only threads in this state; repeatable
        #[arg(long, value_enum)]
        state: Vec<ClaimedState>,
        /// Only threads with this tag; repeatable (all must match)
        #[arg(long)]
        tag: Vec<String>,
        /// Only threads serving this priority slug
        #[arg(long)]
        priority: Option<String>,
        /// Only threads done on or after this date (YYYY-MM-DD), archived
        /// or not
        #[arg(long)]
        done_since: Option<String>,
        /// Only archived threads
        #[arg(long)]
        archived: bool,
        /// List the evidence no thread owns instead (SPEC §10.6)
        #[arg(long, conflicts_with_all = ["state", "tag", "priority", "done_since", "archived"])]
        unclaimed: bool,
    },
    /// Attach evidence to a thread; evidence another thread owns is refused
    Attach {
        id: String,
        /// pr:owner/repo#N, ticket:ID, deploy:PIPELINE/BUILD, session:KIND:ID
        /// or a PR URL; each argument may be a comma-separated list
        #[arg(required = true)]
        evidence: Vec<String>,
    },
    /// Dismiss unclaimed evidence until something new happens on it
    Dismiss { evidence: String },
    /// Record one done-gate check
    Gate {
        id: String,
        /// Which check
        #[arg(long, value_enum)]
        check: GateCheck,
        /// running when it starts; pass, fail or blocked when it ends
        #[arg(long, value_enum)]
        outcome: GateOutcome,
        /// The commit the check ran on
        #[arg(long)]
        sha: Option<String>,
        /// A hash of the uncommitted diff the check ran on
        #[arg(long)]
        diff_hash: Option<String>,
        /// The head of a lower PR in a stack that --sha contains (repeat
        /// for each)
        #[arg(long)]
        covers: Vec<String>,
        /// The check's report (required for pass and fail)
        #[arg(long)]
        report: Option<String>,
        /// Why the check is blocked (required for blocked)
        #[arg(long)]
        reason: Option<String>,
    },
    /// Confirm a thread is done (the human's word, not its agent's)
    Confirm { id: String },
    /// Mark a thread done: needs a passed gate (if it has a diff) and a confirm,
    /// and no facts that need me
    Done {
        id: String,
        /// Close it even though the facts force waiting on me (red CI,
        /// changes requested, conflicted, a ticket comment for me); the gate
        /// and the confirm are still needed
        #[arg(long)]
        force: bool,
        /// Check whether done would succeed, and write nothing: exits
        /// non-zero with the reason when it wouldn't
        #[arg(long)]
        dry_run: bool,
    },
    /// Move done and parked threads to the archive
    Archive {
        /// Archive threads that finished before this date (YYYY-MM-DD)
        #[arg(long)]
        done_before: String,
    },
    /// Re-pull one thread's facts from GitHub now
    Pull { id: String },
    /// Run the facts puller loop (started by herdr's startup hook)
    #[command(hide = true)]
    Puller {
        /// Pull once and exit
        #[arg(long)]
        once: bool,
    },
    /// Go to the thread's agent session
    Goto { id: String },
    /// Stream thread events and herdr agent status changes as NDJSON
    Watch,
    /// Claude Code hook entry points: hook JSON on stdin (SPEC §10.5)
    Hook {
        #[command(subcommand)]
        hook: HookCmd,
    },
    /// The managed overseer pane (`[threads] overseer = true`, SPEC §10.10)
    Overseer {
        #[command(subcommand)]
        command: OverseerCmd,
    },
}

#[derive(Subcommand)]
pub enum OverseerCmd {
    /// Open the overseer pane unless one labelled `feedr overseer` exists
    /// (run by herdr's startup hook)
    Ensure {
        /// Seconds to wait for a new pane's shell before typing the launch line
        #[arg(long, default_value_t = 30)]
        wait: u64,
        /// Milliseconds to wait for an idle overseer to take the reload prompt
        #[arg(long, default_value_t = 300_000)]
        timeout: u64,
    },
    /// Refresh the installed skills, then tell the running overseer to read
    /// its skill again and restart its watch
    Reload {
        /// Milliseconds to wait for the overseer to finish its turn
        #[arg(long, default_value_t = 300_000)]
        timeout: u64,
    },
}

#[derive(Subcommand)]
pub enum HookCmd {
    /// Attach the session to $FEEDR_THREAD, then tell it its threads
    SessionStart,
    /// Block a stop that leaves work unreported
    Stop,
}

/// The narrative a report carries besides its state.
#[derive(clap::Args)]
pub struct Narrative {
    /// Who the thread waits on (required for waiting-on-others)
    #[arg(long)]
    waiting_on: Option<String>,
    /// How far the work has got
    #[arg(long)]
    progress: Option<String>,
    /// The next move
    #[arg(long)]
    next: Option<String>,
    /// Evidence to attach: pr:owner/repo#N, ticket:ID, deploy:PIPELINE/BUILD,
    /// session:KIND:ID or a PR URL; repeatable, and each value may be a
    /// comma-separated list
    #[arg(long)]
    evidence: Vec<String>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Field {
    Goal,
    Tags,
    ScratchDir,
    Priority,
}

/// One entry of a `report --batch` list.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchEntry {
    id: String,
    state: ClaimedState,
    #[serde(default)]
    waiting_on: Option<String>,
    #[serde(default)]
    progress: Option<String>,
    #[serde(default)]
    next: Option<String>,
    #[serde(default)]
    evidence: Vec<String>,
}

/// One checked report, ready to append.
struct Report {
    id: String,
    state: ClaimedState,
    waiting_on: Option<String>,
    progress: Option<String>,
    next: Option<String>,
    evidence: Vec<Evidence>,
}

pub fn run(cmd: ThreadCmd) -> Result<()> {
    let store = Store::from_env();
    match cmd {
        ThreadCmd::Start {
            goal,
            state,
            narrative,
            tags,
            scratch_dir,
            priority,
            agent,
        } => {
            let goal = one_line(&goal, "goal")?;
            if let Some(p) = &priority {
                priorities::check(p)?;
            }
            let author = author(agent.as_deref(), false)?;
            let report = check_report(String::new(), state, narrative)?;
            let now = clock::now()?;
            let lock = store.lock()?;
            let id = store.new_id(&lock, &goal)?;
            let owners = owners(&store)?;
            for ev in &report.evidence {
                owners.check(ev, &id)?;
            }
            let mut t = Thread::new(id.clone(), goal, now);
            t.tags = tags;
            t.priority = priority;
            t.scratch_dir = scratch_dir;
            append_report(&mut t, report, now, &author);
            store.save(&lock, &t)?;
            drop(lock);
            println!("{id}");
            tokens::push_from_cli(&store, now);
        }
        ThreadCmd::Report {
            id,
            state,
            narrative,
            batch,
            agent,
        } => {
            let reports = if batch {
                read_batch(std::io::stdin())?
            } else {
                let (Some(id), Some(state)) = (id, state) else {
                    unreachable!("clap requires id and --state without --batch")
                };
                vec![check_report(id, state, narrative)?]
            };
            let author = author(agent.as_deref(), true)?;
            let now = clock::now()?;
            let lock = store.lock()?;
            // Load and check every thread before writing any, so a bad
            // entry fails the whole call rather than half of it.
            let mut threads = Vec::new();
            let mut owners = owners(&store)?;
            for r in &reports {
                let t = store.load(&r.id)?;
                t.ensure_open()?;
                for ev in &r.evidence {
                    owners.check(ev, &t.id)?;
                    owners.claim(ev, &t.id);
                }
                threads.push(t);
            }
            for (mut t, r) in threads.into_iter().zip(reports) {
                append_report(&mut t, r, now, &author);
                store.save(&lock, &t)?;
                println!("{}", t.id);
            }
            drop(lock);
            tokens::push_from_cli(&store, now);
        }
        ThreadCmd::Note { id, text } => {
            let text = one_line(&text, "note")?;
            let author = author(None, false)?;
            let now = clock::now()?;
            let lock = store.lock()?;
            let mut t = store.load(&id)?;
            t.push(now, &author, Entry::Note { text });
            store.save(&lock, &t)?;
        }
        ThreadCmd::Set {
            id,
            field: Field::Goal,
            values,
        } => set_goal(&store, &id, &one_line(&values.join(" "), "goal")?)?,
        ThreadCmd::Set { id, field, values } => {
            let lock = store.lock()?;
            let mut t = store.load(&id)?;
            match field {
                Field::Goal => unreachable!("set goal has its own arm"),
                Field::Tags => t.tags = values,
                Field::ScratchDir => match values.as_slice() {
                    [] => t.scratch_dir = None,
                    [dir] => t.scratch_dir = Some(PathBuf::from(dir)),
                    _ => bail!("scratch-dir takes one path"),
                },
                Field::Priority => match values.as_slice() {
                    [] => t.priority = None,
                    [slug] => {
                        priorities::check(slug)?;
                        t.priority = Some(slug.clone());
                    }
                    _ => bail!("priority takes one slug"),
                },
            }
            store.save(&lock, &t)?;
        }
        ThreadCmd::Seen { id } => {
            let now = clock::now()?;
            let lock = store.lock()?;
            let mut t = store.load(&id)?;
            if t.goal_change_unseen() {
                t.push(now, &Author::Me, Entry::GoalSeen);
                store.save(&lock, &t)?;
            }
        }
        ThreadCmd::Park { id, reason } => {
            let reason = one_line(&reason, "reason")?;
            let author = author(None, false)?;
            let now = clock::now()?;
            let lock = store.lock()?;
            let mut t = store.load(&id)?;
            t.ensure_open()?;
            t.push(
                now,
                &author,
                Entry::Report {
                    state: ClaimedState::Parked,
                    waiting_on: None,
                    progress: None,
                    next: None,
                    evidence: Vec::new(),
                    reason: Some(reason),
                },
            );
            store.save(&lock, &t)?;
            drop(lock);
            tokens::push_from_cli(&store, now);
        }
        ThreadCmd::Show { id, json } => {
            let mut t = store.load(&id)?;
            let archived = store.is_archived(&id);
            let facts = load_facts(&store);
            matching::fill_joined(std::slice::from_mut(&mut t), &store.list_all()?, &facts);
            let ctx = context(&facts)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&to_json(&t, &ctx, archived))?
                );
            } else {
                print!("{}", show_text(&t, &ctx, archived));
            }
        }
        ThreadCmd::List {
            json,
            state,
            tag,
            priority,
            done_since,
            archived,
            unclaimed,
        } => {
            if unclaimed {
                return list_unclaimed(&store, json);
            }
            let done_since = done_since
                .map(|d| parse_date(&d, "--done-since"))
                .transpose()?;
            let facts = load_facts(&store);
            let ctx = context(&facts)?;
            // --archived reads the archive only; --done-since both dirs,
            // since done threads move to the archive.
            let mut threads: Vec<(Thread, bool)> = Vec::new();
            if !archived {
                threads.extend(store.list_live()?.into_iter().map(|t| (t, false)));
            }
            if archived || done_since.is_some() {
                let (old, skipped) = store.load_archived()?;
                for (id, e) in skipped {
                    eprintln!("feedr: warning: skipping archived thread {id}: {e:#}");
                }
                threads.extend(old.into_iter().map(|t| (t, true)));
            }
            let all = store.list_all()?;
            for (t, _) in &mut threads {
                matching::fill_joined(std::slice::from_mut(t), &all, &facts);
            }
            let mut rows: Vec<(Thread, bool, resolve::Resolved)> = threads
                .into_iter()
                .map(|(t, a)| {
                    let r = resolve::resolve(&t, &ctx);
                    (t, a, r)
                })
                .filter(|(t, _, r)| {
                    let state_ok = if !state.is_empty() {
                        state.contains(&r.state)
                    } else {
                        archived || done_since.is_some() || r.state != ClaimedState::Done
                    };
                    let done_ok = done_since.is_none_or(|d| {
                        t.claim().is_some_and(|c| {
                            c.state == ClaimedState::Done && c.at.date_naive() >= d
                        })
                    });
                    state_ok
                        && done_ok
                        && tag.iter().all(|want| t.tags.contains(want))
                        && priority
                            .as_ref()
                            .is_none_or(|p| t.priority.as_ref() == Some(p))
                })
                .collect();
            // Newest activity first.
            rows.sort_by(|(a, _, _), (b, _, _)| {
                b.last_at().cmp(&a.last_at()).then(a.id.cmp(&b.id))
            });
            if json {
                let all: Vec<Value> = rows.iter().map(|(t, a, _)| to_json(t, &ctx, *a)).collect();
                println!("{}", serde_json::to_string_pretty(&all)?);
            } else {
                for (t, a, r) in &rows {
                    let mark = if *a { "  (archived)" } else { "" };
                    println!("{}  [{}]  {}{mark}", t.id, r.state, t.goal);
                }
            }
        }
        ThreadCmd::Attach { id, evidence } => {
            let evs = parse_evidence(&evidence)?;
            let author = author(None, false)?;
            let now = clock::now()?;
            let lock = store.lock()?;
            if store.is_archived(&id) {
                bail!("thread {id} is archived; archived threads take no evidence");
            }
            let mut t = store.load(&id)?;
            let mut owners = owners(&store)?;
            for ev in &evs {
                owners.check(ev, &t.id)?;
                owners.claim(ev, &t.id);
            }
            for ev in evs {
                if !t.evidence.iter().any(|a| a.evidence == ev) {
                    t.attach(ev.clone(), now, &author);
                    t.push(
                        now,
                        &author,
                        Entry::Attach {
                            evidence: ev.clone(),
                        },
                    );
                }
                // A session attached from inside herdr runs in this pane:
                // after /clear the new session attaches itself this way,
                // whoever its identity still resolves to.
                if let Evidence::Session(s) = &ev {
                    t.record_pane(s, super::current_pane().as_deref());
                }
            }
            store.save(&lock, &t)?;
            drop(lock);
            tokens::push_from_cli(&store, now);
        }
        ThreadCmd::Dismiss { evidence } => {
            let ev: Evidence = evidence.parse()?;
            if !matching::ownable(&ev) {
                bail!("{ev} is a session; only a PR, ticket or deploy can be dismissed");
            }
            let author = author(None, false)?;
            let now = clock::now()?;
            let lock = store.lock()?;
            if let Some((owner, _)) = owners(&store)?.owner(&ev) {
                bail!("{ev} belongs to thread {owner}; only unclaimed evidence can be dismissed");
            }
            let facts = load_facts(&store);
            let mut list = IgnoreList::load(store.dir())?;
            list.dismiss(&ev, facts.get(&ev), now, &author);
            list.save(&lock, store.dir())?;
        }
        ThreadCmd::Gate {
            id,
            check,
            outcome,
            sha,
            diff_hash,
            covers,
            report,
            reason,
        } => {
            let args = super::gate::GateArgs {
                check,
                outcome,
                sha,
                diff_hash,
                covers,
                report,
                reason,
            };
            super::gate::record(&store, &id, args, &author(None, false)?)?;
            tokens::push_from_cli(&store, clock::now()?);
        }
        ThreadCmd::Confirm { id } => {
            let facts = load_facts(&store);
            let ctx = gate_context(&facts)?;
            super::gate::confirm(&store, &id, &ctx, &author(None, false)?)?;
            tokens::push_from_cli(&store, ctx.now);
        }
        ThreadCmd::Done { id, force, dry_run } => {
            let facts = load_facts(&store);
            let ctx = gate_context(&facts)?;
            super::gate::done(&store, &id, &ctx, &author(None, false)?, force, dry_run)?;
            if !dry_run {
                tokens::push_from_cli(&store, ctx.now);
            }
        }
        ThreadCmd::Archive { done_before } => {
            let before = parse_date(&done_before, "--done-before")?;
            let lock = store.lock()?;
            let moved = store.archive_finished(&lock, |at| at.date_naive() < before)?;
            drop(lock);
            for id in moved {
                println!("{id}");
            }
        }
        ThreadCmd::Pull { id } => {
            let p = super::puller::pull_thread(&store, &id, clock::now()?)?;
            let parts: Vec<String> = [(p.prs, "PR"), (p.tickets, "ticket"), (p.deploys, "deploy")]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, what)| match n {
                    1 => format!("1 {what}"),
                    n => format!("{n} {what}s"),
                })
                .collect();
            match (p.held, parts.is_empty()) {
                (0, _) => println!("{id}: nothing to pull"),
                (_, true) => println!("{id}: pulled nothing"),
                _ => println!("{id}: pulled {}", parts.join(", ")),
            }
        }
        ThreadCmd::Puller { once } => super::puller::run(&store, once)?,
        ThreadCmd::Goto { id } => {
            let t = store.load(&id)?;
            let mut herdr = UnixSocketClient::from_env();
            let live = Live::query(&mut herdr, clock::now()?);
            println!("{}", goto::goto(&t, live.as_ref(), &mut herdr)?);
        }
        ThreadCmd::Watch => super::watch::run(&store)?,
        ThreadCmd::Overseer {
            command: OverseerCmd::Ensure { wait, timeout },
        } => {
            let threads = crate::config::load_threads_config(&crate::config::default_config_dir());
            if !threads.overseer {
                println!("overseer is off: set `[threads] overseer = true` to keep one open");
                return Ok(());
            }
            // The threads dir when it exists, else HOME.
            let cwd = Some(store.dir().to_path_buf())
                .filter(|d| d.is_dir())
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("/"));
            let mut runner = crate::tui::dock::HerdrCli::from_env();
            let ensured = super::overseer::ensure(
                &mut runner,
                &cwd,
                &mut super::overseer::watch_running_below,
                timeout,
            )?;
            println!("{ensured}");
            if matches!(ensured, super::overseer::Ensured::Opened(_)) {
                crate::cli::revive_until_settled(false, wait)?;
            }
        }
        ThreadCmd::Overseer {
            command: OverseerCmd::Reload { timeout },
        } => {
            crate::cli::install_skills(false)?;
            let mut runner = crate::tui::dock::HerdrCli::from_env();
            let pane_id = super::overseer::reload(&mut runner, timeout)?;
            println!("reloaded overseer in pane {pane_id}");
        }
        ThreadCmd::Hook { hook } => match hook {
            HookCmd::SessionStart => super::hooks::session_start(&store, std::io::stdin())?,
            HookCmd::Stop => super::hooks::stop(&store, std::io::stdin())?,
        },
    }
    Ok(())
}

/// `set <id> goal`: change the goal and log the old and new goal (SPEC
/// §10.1). The same goal writes nothing.
fn set_goal(store: &Store, id: &str, to: &str) -> Result<()> {
    let by = author(None, false)?;
    let now = clock::now()?;
    let lock = store.lock()?;
    let mut t = store.load(id)?;
    t.ensure_open()?;
    if t.goal == to {
        return Ok(());
    }
    let from = std::mem::replace(&mut t.goal, to.to_string());
    t.push(
        now,
        &by,
        Entry::Goal {
            from,
            to: to.to_string(),
        },
    );
    store.save(&lock, &t)
}

/// The facts cache; one that doesn't read is warned about and treated as
/// empty, so a bad cache never hides the threads.
fn load_facts(store: &Store) -> FactsCache {
    FactsCache::load(store.dir()).unwrap_or_else(|e| {
        eprintln!("feedr: warning: {e:#}");
        FactsCache::default()
    })
}

/// Who owns what, across live and archived threads and the facts cache.
fn owners(store: &Store) -> Result<Owners> {
    Ok(Owners::of(&store.list_all()?, &load_facts(store)))
}

/// `list --unclaimed`: the evidence no thread owns and no dismissal hides.
fn list_unclaimed(store: &Store, json: bool) -> Result<()> {
    let facts = load_facts(store);
    let owners = Owners::of(&store.list_all()?, &facts);
    let ignored = IgnoreList::load(store.dir())?;
    let rows = matching::unclaimed(&owners, &facts, &ignored);
    if json {
        let all: Vec<Value> = rows
            .iter()
            .map(|u| {
                json!({
                    "ref": u.evidence,
                    "title": u.entry.title,
                    "url": u.entry.url,
                    "source": u.entry.source,
                    "updated_at": u.entry.updated_at,
                    "resurfaced": u.resurfaced,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&all)?);
    } else {
        for u in &rows {
            let title = u.entry.title.as_deref().unwrap_or("");
            let new = if u.resurfaced { "  (new activity)" } else { "" };
            println!("{}  {title}{new}", u.evidence);
        }
    }
    Ok(())
}

/// What the resolver needs, with herdr's agents when herdr answers.
fn context(facts: &FactsCache) -> Result<Context<'_>> {
    let now = clock::now()?;
    Ok(Context {
        now,
        facts,
        live: Live::query(&mut UnixSocketClient::from_env(), now),
    })
}

/// Who is writing. With `required`, an unresolved identity is an error, as
/// for `feedr claim`; otherwise it falls back to the human, `me`.
fn author(flag: Option<&str>, required: bool) -> Result<Author> {
    let mut runner = crate::tui::dock::HerdrCli::from_env();
    match identity::resolve(flag, &identity::SystemEnv, &mut runner) {
        Ok(id) => Ok(Author::Session(id.agent)),
        Err(e) if required || flag.is_some() => Err(e),
        Err(_) => Ok(Author::Me),
    }
}

fn parse_date(s: &str, flag: &str) -> Result<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
        .map_err(|_| anyhow!("{flag} takes a date as YYYY-MM-DD, got \"{s}\""))
}

fn one_line(s: &str, what: &str) -> Result<String> {
    let s = s.trim();
    if s.is_empty() {
        bail!("the {what} is empty");
    }
    if s.contains('\n') {
        bail!("the {what} must be one line");
    }
    Ok(s.to_string())
}

/// Parse evidence arguments. Each argument is one item or a comma-separated
/// list; items are trimmed and empty ones dropped. No evidence form, PR URLs
/// included, contains a comma.
fn parse_evidence(args: &[String]) -> Result<Vec<Evidence>> {
    args.iter()
        .flat_map(|a| a.split(','))
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::parse)
        .collect()
}

fn check_report(id: String, state: ClaimedState, n: Narrative) -> Result<Report> {
    match state {
        ClaimedState::Parked => bail!("park a thread with `feedr thread park <id> --reason …`"),
        ClaimedState::Done => bail!("a thread becomes done through `feedr thread done <id>`"),
        ClaimedState::WaitingOnOthers if n.waiting_on.is_none() => {
            bail!("waiting-on-others needs --waiting-on (who it waits on)")
        }
        _ => {}
    }
    let evidence = parse_evidence(&n.evidence)?;
    Ok(Report {
        id,
        state,
        waiting_on: n.waiting_on,
        progress: n.progress,
        next: n.next,
        evidence,
    })
}

/// What `confirm` and `done` check the gate against: the facts, not
/// herdr.
fn gate_context(facts: &FactsCache) -> Result<Context<'_>> {
    Ok(Context {
        now: clock::now()?,
        facts,
        live: None,
    })
}

fn read_batch(input: impl std::io::Read) -> Result<Vec<Report>> {
    let entries: Vec<BatchEntry> = serde_json::from_reader(input)
        .map_err(|e| anyhow!("report --batch reads a JSON list of entries on stdin: {e}"))?;
    if entries.is_empty() {
        bail!("report --batch got no entries");
    }
    // Each entry loads its thread on its own, so a second entry for one
    // thread would overwrite the first.
    let mut ids = std::collections::HashSet::new();
    if let Some(e) = entries.iter().find(|e| !ids.insert(e.id.as_str())) {
        bail!(
            "report --batch names thread {} twice; give each thread one entry",
            e.id
        );
    }
    entries
        .into_iter()
        .map(|e| {
            check_report(
                e.id,
                e.state,
                Narrative {
                    waiting_on: e.waiting_on,
                    progress: e.progress,
                    next: e.next,
                    evidence: e.evidence,
                },
            )
        })
        .collect()
}

/// Log `r` on `t` and attach its evidence, plus the reporting session.
fn append_report(t: &mut Thread, r: Report, now: Time, author: &Author) {
    if let Author::Session(a) = author {
        t.attach(Evidence::Session(a.clone()), now, author);
        t.record_pane(a, super::current_pane().as_deref());
    }
    for ev in &r.evidence {
        t.attach(ev.clone(), now, author);
    }
    t.push(
        now,
        author,
        Entry::Report {
            state: r.state,
            waiting_on: r.waiting_on,
            progress: r.progress,
            next: r.next,
            evidence: r.evidence,
            reason: None,
        },
    );
}

/// A thread as `show --json` and `list --json` print it. These field names
/// are a contract for scripts and the overseer (SPEC §10.1).
fn to_json(t: &Thread, ctx: &Context, archived: bool) -> Value {
    let r = resolve::resolve(t, ctx);
    let c = t.claim();
    json!({
        "id": t.id,
        "goal": t.goal,
        "first_goal": t.first_goal(),
        "goal_change_unseen": t.goal_change_unseen(),
        "state": r.state,
        "claimed_state": c.as_ref().map(|c| c.state),
        "waiting_on": c.as_ref().and_then(|c| c.waiting_on.clone()),
        "progress": c.as_ref().and_then(|c| c.progress.clone()),
        "next": c.as_ref().and_then(|c| c.next.clone()),
        "last_report": c.as_ref().map(|c| json!({"at": c.at, "by": c.by})),
        "park_reason": c.as_ref().and_then(|c| c.park_reason.clone()),
        "reasons": r.reasons,
        "stale": r.stale,
        "unverified": r.unverified,
        "facts": facts_json(t, ctx.facts),
        "gate": super::gate::latest(t),
        "evidence": t.evidence,
        "tags": t.tags,
        "priority": t.priority,
        "scratch_dir": t.scratch_dir,
        "created_at": t.created_at,
        "archived": archived,
        "log": t.log,
    })
}

/// The cache entries for a thread's evidence, keyed by evidence.
fn facts_json(t: &Thread, cache: &FactsCache) -> Value {
    let map: serde_json::Map<String, Value> = facts::checkable(t)
        .filter_map(|ev| {
            let e = cache.get(ev)?;
            Some((ev.to_string(), serde_json::to_value(e).ok()?))
        })
        .collect();
    Value::Object(map)
}

fn show_text(t: &Thread, ctx: &Context, archived: bool) -> String {
    use std::fmt::Write as _;
    let r = resolve::resolve(t, ctx);
    let c = t.claim();
    let mut out = String::new();
    let _ = writeln!(out, "{} — {}", t.id, t.goal);
    if t.goal_changed() {
        let _ = writeln!(out, "first goal: {}", t.first_goal());
    }
    if t.goal_change_unseen() {
        let _ = writeln!(out, "goal changed, not seen yet");
    }
    let _ = writeln!(out, "state: {}", r.state);
    if archived {
        let _ = writeln!(out, "archived");
    }
    if !r.reasons.is_empty() {
        let rs: Vec<String> = r
            .reasons
            .iter()
            .map(|x| serde_json::to_value(x).unwrap_or_default())
            .map(|v| v.as_str().unwrap_or_default().to_string())
            .collect();
        let _ = writeln!(out, "forced by: {}", rs.join(", "));
    }
    for st in &r.stale {
        let _ = writeln!(out, "stale: {}", st.why);
    }
    if r.unverified {
        let why = if facts::checkable(t).next().is_none() {
            "no evidence to check"
        } else {
            "nothing can check its evidence"
        };
        let _ = writeln!(out, "unverified: {why}");
    }
    if let Some(c) = &c {
        for (label, v) in [
            ("waiting on", &c.waiting_on),
            ("progress", &c.progress),
            ("next", &c.next),
            ("parked because", &c.park_reason),
        ] {
            if let Some(v) = v {
                let _ = writeln!(out, "{label}: {v}");
            }
        }
        let _ = writeln!(out, "last report: {} by {}", c.at.to_rfc3339(), c.by);
    }
    if !t.tags.is_empty() {
        let _ = writeln!(out, "tags: {}", t.tags.join(", "));
    }
    if let Some(p) = &t.priority {
        let list = Priorities::read_or_empty(priorities::configured_path().as_deref());
        let _ = writeln!(out, "priority: {}", list.describe(p));
    }
    if let Some(d) = &t.scratch_dir {
        let _ = writeln!(out, "scratch dir: {}", d.display());
    }
    if !t.evidence.is_empty() {
        let evs: Vec<String> = t.evidence.iter().map(|a| a.evidence.to_string()).collect();
        let _ = writeln!(out, "evidence: {}", evs.join(", "));
    }
    let fl = facts::lines(t, ctx.facts);
    if !fl.is_empty() {
        let _ = writeln!(out, "facts:");
        for (mark, text) in fl {
            let _ = writeln!(out, "  {} {text}", mark.glyph());
        }
    }
    if let Some(g) = super::gate::latest(t) {
        let mut head = format!("gate: {}", g.status.as_str());
        if g.failed_rounds > 0 {
            head.push_str(&format!(" · failed rounds: {}", g.failed_rounds));
        }
        if !g.current {
            head.push_str(" · before the newest report");
        }
        let _ = writeln!(out, "{head}");
        for c in &g.checks {
            let _ = writeln!(out, "  {}", c.text());
        }
    }
    let _ = writeln!(out, "\nlog:");
    for e in &t.log {
        let Some(s) = e.known() else {
            let _ = writeln!(out, "  {e:?}");
            continue;
        };
        let _ = writeln!(
            out,
            "  {} {} {}",
            s.at.to_rfc3339(),
            s.by,
            entry_text(&s.entry)
        );
    }
    out
}

fn entry_text(e: &Entry) -> String {
    match e {
        Entry::Report {
            state,
            waiting_on,
            progress,
            next,
            evidence,
            reason,
        } => {
            let mut parts = vec![format!("report {state}")];
            for (label, v) in [
                ("waiting on", waiting_on),
                ("progress", progress),
                ("next", next),
                ("reason", reason),
            ] {
                if let Some(v) = v {
                    parts.push(format!("{label}: {v}"));
                }
            }
            if !evidence.is_empty() {
                let evs: Vec<String> = evidence.iter().map(Evidence::to_string).collect();
                parts.push(format!("evidence: {}", evs.join(", ")));
            }
            parts.join(" · ")
        }
        Entry::Note { text } => format!("note: {text}"),
        Entry::Attach { evidence } => format!("attach {evidence}"),
        Entry::Dismiss { evidence } => format!("dismiss {evidence}"),
        Entry::Gate {
            check,
            outcome,
            sha,
            diff_hash,
            report,
            reason,
            ..
        } => format!(
            "gate {}",
            super::gate::check_text(
                *check,
                *outcome,
                sha.as_deref(),
                diff_hash.as_deref(),
                report.as_deref(),
                reason.as_deref(),
            )
        ),
        Entry::Confirm => "confirm".to_string(),
        Entry::Steer { text } => format!("steer: {text}"),
        Entry::Goal { from, to } => format!("goal: \"{from}\" → \"{to}\""),
        Entry::GoalSeen => "goal change seen".to_string(),
    }
}
