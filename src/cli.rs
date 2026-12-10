use crate::config;
use crate::feed::lock;
use crate::feed::ops::{self, Authority, Zone};
use crate::feed::parse::parse;
use crate::feed::write;
use crate::feed::AgentRef;
use crate::feed::{Node, State};
use crate::identity;
use crate::skill;
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "feedr", about = "The feed rack for your herd")]
pub struct Cli {
    /// Feed file (overrides FEEDR_FEED and config)
    #[arg(long, global = true)]
    file: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List active items
    List,
    /// Show one item with its body
    Show { item: String },
    /// Claim an item: [~] + @agent tag
    Claim {
        item: String,
        /// Claiming agent as kind:session-id, e.g. claude:0198f3ab.
        /// Resolved from the environment when omitted (see `whoami`).
        #[arg(long)]
        agent: Option<String>,
    },
    /// Release a claim: clear the @agent tag and put the item back to [ ]
    Unclaim {
        item: String,
        /// Assert human authority — release someone else's claim (the sidebar
        /// and you use this; agents release only their own).
        #[arg(long)]
        as_human: bool,
    },
    /// Print the agent ref this session claims as, and where it came from
    Whoami,
    /// Add an item
    Add {
        title: String,
        /// Body/context lines
        #[arg(long)]
        body: Vec<String>,
        /// Put it in the reserved "## Agent" section (agent-initiated work)
        #[arg(long)]
        agent_owned: bool,
        /// Target a named section, creating it if missing (reserved: Agent, Done, Feed)
        #[arg(long, conflicts_with = "agent_owned")]
        section: Option<String>,
    },
    /// Mark an item awaiting review: [?]
    Review {
        item: String,
        /// Evidence line appended to the item body; repeatable. Required —
        /// a [?] without its reason is what review exists to prevent.
        #[arg(long, required = true)]
        note: Vec<String>,
    },
    /// Close an item: [x]
    Done {
        item: String,
        /// Assert human authority (the sidebar and you use this; agents must not)
        #[arg(long)]
        as_human: bool,
        /// Evidence line appended to the item body; repeatable.
        #[arg(long)]
        note: Vec<String>,
    },
    /// Archive human [x] items under "# Done"; delete agent [x] items
    Sweep,
    /// Work threads: start, report on and read them (SPEC §10)
    Thread {
        #[command(subcommand)]
        command: crate::thread::cli::ThreadCmd,
    },
    /// Manage this plugin's agent skill (its installed copies)
    Skill {
        #[command(subcommand)]
        command: SkillCmd,
    },
    /// Launch the sidebar TUI in this terminal
    Sidebar {
        /// Dock a sidebar pane into the focused herdr tab (idempotent
        /// open-or-focus), then exit
        #[arg(long, conflicts_with = "toggle")]
        dock: bool,
        /// Close the focused herdr tab's sidebar pane if it has one,
        /// otherwise dock one into it, then exit
        #[arg(long)]
        toggle: bool,
    },
    /// Launch the work threads pane in this terminal (SPEC §10.2)
    Threads,
    /// Internal: herdr-plugin.toml's `tab.created` [[events]] hook entry
    /// point (Plan 3 auto-dock). Run by scripts/on-tab-created.sh, not
    /// meant for interactive use.
    #[command(hide = true)]
    AutoDockHook {
        /// The tab that was just created. Defaults to $HERDR_TAB_ID (what
        /// herdr sets in an event hook's environment) when omitted.
        #[arg(long)]
        tab_id: Option<String>,
        /// Dock even when `[sidebar] auto_dock` is off — used by
        /// scripts/reload-feedr.sh to re-dock a sidebar it just closed.
        #[arg(long)]
        force: bool,
    },
    /// Internal: size a sidebar pane to its configured width exactly. Run by
    /// scripts/reload-feedr.sh after it swaps a fresh sidebar into place.
    #[command(hide = true)]
    FitSidebar {
        #[arg(long)]
        pane: String,
    },
    /// Internal: relaunch the sidebar and the threads pane in panes a herdr
    /// restart restored as bare shells. Run by scripts/on-startup.sh (herdr-plugin.toml's
    /// `[[startup]]` hook) and scripts/on-tab-focused.sh (its `tab.focused` hook), one
    /// at a time under scripts/revive-lock.sh; safe to run by hand.
    #[command(hide = true)]
    ReviveSidebars {
        /// Also size each relaunched sidebar (not a threads pane) to its
        /// configured width. Leave off when no client may be attached: the tab
        /// width is then herdr's headless default, not the real window's.
        #[arg(long)]
        fit: bool,
        /// Keep polling this many seconds for restored shells that are still
        /// starting up.
        #[arg(long, default_value_t = 0)]
        wait: u64,
    },
}

#[derive(Subcommand)]
enum SkillCmd {
    /// Copy the bundled skill into the agent skill directories
    Install {
        /// Refresh copies that already exist; never create one. What the
        /// plugin build step runs, so installing the plugin doesn't write
        /// into $HOME unasked.
        #[arg(long)]
        refresh_only: bool,
    },
    /// Show where the skill is installed and whether it matches this binary
    Status,
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("cannot find your home directory ($HOME is unset)"))
}

/// `feedr skill install [--refresh-only]`: install or refresh both skills
/// from this binary, printing what was done. Also run by
/// `feedr thread overseer reload`.
pub(crate) fn install_skills(refresh_only: bool) -> Result<()> {
    let home = home_dir()?;
    for action in skill::install(&home, refresh_only)? {
        match action {
            skill::Action::Wrote(p) => println!("wrote {}", p.display()),
            skill::Action::Linked { link, target } => {
                println!("linked {} -> {}", link.display(), target.display())
            }
            skill::Action::LeftAlone(p) => {
                println!("left {} alone (already a symlink)", p.display())
            }
            skill::Action::SkippedNotInstalled(p) => {
                println!(
                    "skipped {} (not installed; run without --refresh-only)",
                    p.display()
                )
            }
        }
    }
    Ok(())
}

fn run_skill(command: &SkillCmd) -> Result<()> {
    let home = home_dir()?;
    match command {
        SkillCmd::Install { refresh_only } => install_skills(*refresh_only)?,
        SkillCmd::Status => {
            let rows = skill::status(&home);
            if rows.is_empty() {
                println!("skill not installed (run `feedr skill install`)");
                return Ok(());
            }
            for row in rows {
                let installed = row.installed_version.as_deref().unwrap_or("unstamped");
                let verdict = if row.stale { "STALE" } else { "ok" };
                println!(
                    "{} — skill {installed}, binary {} [{verdict}]",
                    row.path.display(),
                    env!("CARGO_PKG_VERSION")
                );
            }
        }
    }
    Ok(())
}

/// Session ids herdr can currently see, for the `(live)` marker on a claimed
/// item (SPEC §5a). Only consulted inside herdr — outside it there's no socket
/// to answer — and any failure yields an empty set, never an error: liveness
/// is a hint, and `list` must stay usable when herdr isn't there.
fn live_sessions(
    env: &dyn identity::Env,
    herdr: &mut dyn crate::tui::socket::Herdr,
) -> HashSet<String> {
    if env.get(identity::HERDR_ENV).is_none() {
        return HashSet::new();
    }
    herdr
        .list_agents()
        .map(|agents| agents.into_iter().map(|a| a.session_id).collect())
        .unwrap_or_default()
}

/// One item's agent suffix: the tag, plus `(live)` only when herdr confirms
/// that session. Absence asserts nothing — an agent working outside herdr is
/// indistinguishable from one that's gone (SPEC §5a).
fn agent_suffix(agent: Option<&AgentRef>, live: &HashSet<String>) -> String {
    match agent {
        None => String::new(),
        Some(a) if live.contains(&a.id) => format!("  @{a} (live)"),
        Some(a) => format!("  @{a}"),
    }
}

/// One item as `list` and `show` print it: state, title, agent suffix, and
/// the Today flag — the human's focus, which agents are told to prefer.
fn item_line(it: &crate::feed::Item, live: &HashSet<String>) -> String {
    let agent = agent_suffix(it.agent.as_ref(), live);
    let today = if it.today { "  ★ Today" } else { "" };
    format!("[{}] {}{agent}{today}", it.state.to_char(), it.title)
}

pub fn run() -> Result<()> {
    let Cli { file, command } = Cli::parse();
    // Threads have their own store and lock; the feed (and --file) play no
    // part in them.
    let command = match command {
        Cmd::Thread { command } => return crate::thread::cli::run(command),
        other => other,
    };
    let path = config::resolve_feed_path(
        file,
        std::env::var_os("FEEDR_FEED")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        &config::default_config_dir(),
    );
    if let Cmd::Sidebar { dock, toggle } = &command {
        let cfg = config::load_sidebar_config(&config::default_config_dir());
        if *dock || *toggle {
            let mut runner = crate::tui::dock::HerdrCli::from_env();
            let mut client = crate::tui::socket::UnixSocketClient::from_env();
            let launch = if *toggle {
                crate::tui::dock::toggle
            } else {
                crate::tui::dock::dock
            };
            let msg = launch(&mut runner, &mut client, &cfg)?;
            println!("{msg}");
            return Ok(());
        }
        return crate::tui::run(path, cfg);
    }
    if let Cmd::Threads = &command {
        let cfg = config::load_sidebar_config(&config::default_config_dir());
        return crate::tui::threads::run(path, cfg);
    }
    if let Cmd::AutoDockHook { tab_id, force } = &command {
        let cfg = config::load_sidebar_config(&config::default_config_dir());
        if !cfg.auto_dock && !force {
            return Ok(()); // feature disabled — silent no-op, not an error
        }
        let tab_id = tab_id
            .clone()
            .or_else(|| std::env::var("HERDR_TAB_ID").ok())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("auto-dock-hook: no tab id (pass --tab-id or set HERDR_TAB_ID)")
            })?;
        let mut runner = crate::tui::dock::HerdrCli::from_env();
        let msg = crate::tui::dock::auto_dock_for_tab(
            &mut runner,
            &mut crate::tui::socket::UnixSocketClient::from_env(),
            &cfg,
            &tab_id,
        )?;
        println!("{msg}");
        return Ok(());
    }
    if let Cmd::FitSidebar { pane } = &command {
        let cfg = config::load_sidebar_config(&config::default_config_dir());
        let mut runner = crate::tui::dock::HerdrCli::from_env();
        let mut client = crate::tui::socket::UnixSocketClient::from_env();
        crate::tui::dock::fit_width(&mut runner, &mut client, &cfg, pane)?;
        return Ok(());
    }
    if let Cmd::ReviveSidebars { fit, wait } = &command {
        return revive_until_settled(*fit, *wait);
    }
    if let Cmd::Skill { command } = &command {
        return run_skill(command);
    }
    if let Cmd::Whoami = &command {
        let mut runner = crate::tui::dock::HerdrCli::from_env();
        let id = identity::resolve(None, &identity::SystemEnv, &mut runner)?;
        println!("{} (from {})", id.agent, id.source.label());
        return Ok(());
    }
    // Writers hold the feed lock from before the read until after the
    // atomic save (SPEC §6); readers don't lock.
    let _lock = match command {
        Cmd::List | Cmd::Show { .. } => None,
        _ => Some(lock::acquire(&path, lock::timeout_from_env())?),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => bail!("cannot read {}: {e}", path.display()),
    };
    let mut doc = parse(&text);

    match command {
        Cmd::List => {
            let mut herdr = crate::tui::socket::UnixSocketClient::from_env();
            let live = live_sessions(&identity::SystemEnv, &mut herdr);
            for (i, node) in doc.nodes.iter().enumerate() {
                match node {
                    Node::Heading { level: 2, text } if ops::zone_of(&doc, i) != Zone::Archive => {
                        println!("{text}:");
                    }
                    Node::Item(it) if ops::zone_of(&doc, i) != Zone::Archive => {
                        println!("{}", item_line(it, &live));
                    }
                    _ => {}
                }
            }
        }
        Cmd::Show { item } => {
            let mut herdr = crate::tui::socket::UnixSocketClient::from_env();
            let live = live_sessions(&identity::SystemEnv, &mut herdr);
            let i = ops::find(&doc, &item)?;
            if let Node::Item(it) = &doc.nodes[i] {
                println!("{}", item_line(it, &live));
                for b in &it.body {
                    println!("  {b}");
                }
            }
        }
        Cmd::Claim { item, agent } => {
            let mut runner = crate::tui::dock::HerdrCli::from_env();
            // Resolve before locating the item so an unresolvable identity
            // fails without touching the feed.
            let id = identity::resolve(agent.as_deref(), &identity::SystemEnv, &mut runner)?;
            let i = ops::find(&doc, &item)?;
            ops::claim(&mut doc, i, id.agent);
            write::save_atomic(&doc, &path)?;
        }
        Cmd::Unclaim { item, as_human } => {
            let by = if as_human {
                ops::Unclaimer::Human
            } else {
                let mut runner = crate::tui::dock::HerdrCli::from_env();
                let id = identity::resolve(None, &identity::SystemEnv, &mut runner)?;
                ops::Unclaimer::Agent(id.agent)
            };
            let i = ops::find(&doc, &item)?;
            ops::unclaim(&mut doc, i, &by)?;
            write::save_atomic(&doc, &path)?;
        }
        Cmd::Add {
            title,
            body,
            agent_owned,
            section,
        } => {
            if let Some(section) = section {
                ops::add_in_section(&mut doc, &title, &body, &section)?;
            } else {
                let zone = if agent_owned {
                    Zone::Agent
                } else {
                    Zone::Human
                };
                ops::add(&mut doc, &title, &body, zone);
            }
            write::save_atomic(&doc, &path)?;
        }
        Cmd::Review { item, note } => {
            let i = ops::find(&doc, &item)?;
            ops::set_state(&mut doc, i, State::Review, Authority::Agent)?;
            // Same document, same save: the note can't be lost by a crash
            // between the state change and the evidence.
            ops::append_note(&mut doc, i, &note);
            write::save_atomic(&doc, &path)?;
        }
        Cmd::Done {
            item,
            as_human,
            note,
        } => {
            let i = ops::find(&doc, &item)?;
            let by = if as_human {
                Authority::Human
            } else {
                Authority::Agent
            };
            ops::set_state(&mut doc, i, State::Done, by)?;
            ops::append_note(&mut doc, i, &note);
            write::save_atomic(&doc, &path)?;
        }
        Cmd::Sweep => {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            ops::sweep(&mut doc, &today);
            write::save_atomic(&doc, &path)?;
        }
        Cmd::Sidebar { .. }
        | Cmd::Threads
        | Cmd::AutoDockHook { .. }
        | Cmd::FitSidebar { .. }
        | Cmd::ReviveSidebars { .. }
        | Cmd::Whoami
        | Cmd::Thread { .. }
        | Cmd::Skill { .. } => {
            unreachable!()
        }
    }
    Ok(())
}

/// `feedr revive-sidebars`: relaunch the sidebar, the threads pane and (with
/// `[threads] overseer = true`) the overseer in panes left as bare shells,
/// polling up to `wait` seconds for shells still starting up. Also run by
/// `feedr thread overseer ensure` to launch the overseer it opened.
pub(crate) fn revive_until_settled(fit: bool, wait: u64) -> Result<()> {
    let config_dir = config::default_config_dir();
    let cfg = config::load_sidebar_config(&config_dir);
    let threads = config::load_threads_config(&config_dir);
    let overseer = threads.overseer.then(|| threads.overseer_command());
    let exe = std::env::current_exe()?;
    // The binary lives at <plugin root>/target/release/feedr.
    let plugin_root = std::env::var_os("HERDR_PLUGIN_ROOT")
        .map(std::path::PathBuf::from)
        .or_else(|| exe.ancestors().nth(3).map(std::path::Path::to_path_buf))
        .ok_or_else(|| anyhow::anyhow!("revive-sidebars: cannot locate the plugin root"))?;
    let mut runner = crate::tui::dock::HerdrCli::from_env();
    let mut client = crate::tui::socket::UnixSocketClient::from_env();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
    let mut sent = crate::tui::dock::Sent::new();
    loop {
        let (sent_now, pending) = crate::tui::dock::revive_sidebars(
            &mut runner,
            &mut client,
            &cfg,
            &plugin_root,
            &exe,
            fit,
            overseer,
            &mut sent,
            std::time::Instant::now(),
        )?;
        for pane_id in &sent_now {
            println!("relaunching pane {pane_id}");
        }
        // With a wait, a pane just typed into is checked again on the
        // next pass: it is done once it carries a feedr title (the
        // overseer: once herdr sees its agent).
        let settled = sent_now.is_empty() && pending.is_empty();
        if settled || std::time::Instant::now() >= deadline {
            for pane_id in &pending {
                println!("left pane {pane_id} alone: not an idle shell, or still starting");
            }
            println!("revive-sidebars: {} relaunched", sent.len());
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::socket::{AgentInfo, AgentStatus, FakeHerdr};

    struct Env(Vec<(&'static str, &'static str)>);
    impl identity::Env for Env {
        fn get(&self, key: &str) -> Option<String> {
            self.0
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        }
    }

    fn agent(id: &str) -> AgentRef {
        AgentRef::parse(&format!("claude:{id}")).unwrap()
    }

    #[test]
    fn a_confirmed_session_is_marked_live() {
        let live: HashSet<String> = ["sess-1".to_string()].into_iter().collect();
        assert_eq!(
            agent_suffix(Some(&agent("sess-1")), &live),
            "  @claude:sess-1 (live)"
        );
    }

    #[test]
    fn an_unconfirmed_session_gets_the_tag_but_no_claim_about_it() {
        let live: HashSet<String> = ["sess-1".to_string()].into_iter().collect();
        assert_eq!(agent_suffix(Some(&agent("gone")), &live), "  @claude:gone");
    }

    #[test]
    fn an_unclaimed_item_has_no_suffix() {
        assert_eq!(agent_suffix(None, &HashSet::new()), "");
    }

    #[test]
    fn outside_herdr_no_socket_call_is_made() {
        let mut herdr = FakeHerdr {
            agents: vec![AgentInfo {
                pane_id: "w1:p1".into(),
                kind: "claude".into(),
                session_id: "sess-1".into(),
                status: AgentStatus::Working,
            }],
            ..Default::default()
        };

        let live = live_sessions(&Env(vec![]), &mut herdr);

        assert!(live.is_empty(), "no HERDR_ENV means no socket to ask");
    }

    #[test]
    fn inside_herdr_the_live_set_comes_from_the_socket() {
        let mut herdr = FakeHerdr {
            agents: vec![AgentInfo {
                pane_id: "w1:p1".into(),
                kind: "claude".into(),
                session_id: "sess-1".into(),
                status: AgentStatus::Working,
            }],
            ..Default::default()
        };

        let live = live_sessions(&Env(vec![("HERDR_ENV", "1")]), &mut herdr);

        assert!(live.contains("sess-1"));
    }

    #[test]
    fn a_socket_failure_is_silently_no_liveness() {
        let mut herdr = FakeHerdr {
            fail: true,
            ..Default::default()
        };

        let live = live_sessions(&Env(vec![("HERDR_ENV", "1")]), &mut herdr);

        assert!(live.is_empty(), "liveness is a hint; list must still work");
    }
}
