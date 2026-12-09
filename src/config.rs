use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SidebarConfig {
    pub side: Side,
    /// Relative resize delta used when docking/collapsing (herdr resize
    /// amounts are proportional shares, not columns; 0.18 matches herdr-beads).
    pub width: f64,
    /// Hard cap on the docked sidebar's width, in COLUMNS (herdr resize
    /// amounts are proportional shares, not columns, so this is enforced by
    /// `dock()` querying `pane layout` after the initial fraction resize and
    /// shrinking further if needed — see src/tui/dock.rs).
    pub max_width: u16,
    /// Read for Plan 3's tab.created auto-dock hook; the TUI itself ignores it.
    pub auto_dock: bool,
    /// Exit once the sidebar is the only pane left in its tab, so herdr
    /// closes the tab (spec #22). `false` disables auto-close entirely.
    pub auto_close: bool,
    /// When auto-close leaves no other pane anywhere in herdr, stop the
    /// server so herdr quits instead of opening a fresh default workspace.
    /// Ignored when `auto_close` is off.
    pub quit_herdr_when_last: bool,
}

#[derive(serde::Deserialize, Default)]
struct SidebarToml {
    side: Option<String>,
    width: Option<f64>,
    max_width: Option<u16>,
    auto_dock: Option<bool>,
    auto_close: Option<bool>,
    quit_herdr_when_last: Option<bool>,
}

#[derive(Deserialize, Default)]
struct FileConfig {
    feed_path: Option<PathBuf>,
    #[serde(default)]
    sidebar: SidebarToml,
    #[serde(default)]
    threads: ThreadsConfig,
}

/// The `[threads]` table: settings for work threads (SPEC §10). Each thread
/// feature adds its own optional key here, never to [`SidebarConfig`].
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ThreadsConfig {
    /// Where thread files live. `FEEDR_THREADS_DIR` overrides it; the
    /// default is `<config dir>/threads`.
    pub dir: Option<PathBuf>,
    /// The human's priorities list, a markdown checklist whose items may
    /// start with a `{slug}` (SPEC §10.11). Threads only read it.
    pub priorities_path: Option<PathBuf>,
    /// `[threads.hooks]`: the Claude Code hooks (SPEC §10.5).
    #[serde(default)]
    pub hooks: ThreadHooksConfig,
    /// `[threads.github]`: the GitHub facts source (SPEC §10.3).
    #[serde(default)]
    pub github: ThreadGithubConfig,
    /// `[threads.tickets]`: the ticket-board facts source (SPEC §10.8).
    #[serde(default)]
    pub tickets: ThreadTicketsConfig,
    /// `[threads.ci]`: the CI facts source (SPEC §10.7).
    #[serde(default)]
    pub ci: ThreadCiConfig,
    /// Where the threads panel goes: `"pane"` (its own pane, `feedr
    /// threads`) or `"stacked"` (above the feed in the feed sidebar).
    /// Read through [`ThreadsConfig::placement`] (SPEC §10.13).
    pub placement: Option<String>,
    /// Where the overseer queues retro findings (SPEC §10.10); the default
    /// is `findings.md` in the threads dir.
    pub findings_queue: Option<PathBuf>,
    /// Keep one overseer pane open (SPEC §10.10): `feedr thread overseer
    /// ensure` opens it, and a herdr restart relaunches it.
    #[serde(default)]
    pub overseer: bool,
    /// The agent command the overseer pane runs; read through
    /// [`ThreadsConfig::overseer_command`]. The default is `claude`.
    pub overseer_command: Option<String>,
}

/// The `[threads.github]` table (SPEC §10.3).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ThreadGithubConfig {
    /// Search terms added to `is:pr is:open author:@me`, such as
    /// `org:<work org>`.
    pub search: Option<String>,
    /// Labels that stand for a fact, for repos whose review decision or
    /// merge state GitHub leaves empty: label name → `ci-red`,
    /// `changes-requested` or `conflicted`. Matched ignoring case.
    #[serde(default)]
    pub labels: std::collections::BTreeMap<String, LabelFact>,
}

/// The `[threads.tickets]` table (SPEC §10.8). Board, section and user
/// ids and the keychain names live here only, never in the code.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ThreadTicketsConfig {
    /// The board's REST API base URL, such as
    /// `https://board.example.com/api/1.0`.
    pub api: Option<String>,
    /// The board (project) id whose section a card counts in. Without it,
    /// a card's first section counts.
    pub project: Option<String>,
    /// Sections that count as finished, by id or name (name ignoring case).
    #[serde(default)]
    pub done_sections: Vec<String>,
    /// My user id on the board: a comment by anyone else after my newest
    /// story on a card is a comment for me.
    pub me: Option<String>,
    /// The keychain service that holds the personal token.
    pub token_service: Option<String>,
    /// The keychain account; the default is `$USER`.
    pub token_account: Option<String>,
}

/// The `[threads.ci]` table (SPEC §10.7). Every name in it (the API
/// address, pipelines, keys, the keychain service) is the user's own.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ThreadCiConfig {
    /// The REST address of the CI org's pipelines: builds are listed from
    /// `<api>/pipelines/<pipeline>/builds`. Without it the source is off.
    pub api: Option<String>,
    /// The keychain service that holds the CI token.
    pub token_service: Option<String>,
    /// My user id in CI: builds I started name it as their creator or in
    /// their `started_by_key` meta-data.
    pub me: Option<String>,
    /// The pipelines whose builds the puller lists.
    #[serde(default)]
    pub pipelines: Vec<String>,
    /// The meta-data key that names who started a build a bot ran for
    /// someone.
    pub started_by_key: Option<String>,
    /// The meta-data key that holds the URL of the PR a build opened.
    pub pr_key: Option<String>,
    /// `[threads.ci.deploy]`: which builds are deploys.
    #[serde(default)]
    pub deploy: CiDeployConfig,
}

/// The `[threads.ci.deploy]` table: a build is a deploy when any of these
/// match it (SPEC §10.7).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct CiDeployConfig {
    /// Pipelines whose every build is a deploy.
    #[serde(default)]
    pub pipelines: Vec<String>,
    /// A build whose message starts with this is a deploy.
    pub message_prefix: Option<String>,
    /// A build whose environment has this variable is a deploy; its value
    /// is the deployed item's name.
    pub item_env: Option<String>,
}

/// A fact a label can stand for (`[threads.github.labels]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LabelFact {
    CiRed,
    ChangesRequested,
    Conflicted,
}

/// Where the threads panel goes (SPEC §10.13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Its own pane (`feedr threads`); the feed sidebar starts with the
    /// feed alone.
    Pane,
    /// Above the feed in the feed sidebar pane.
    Stacked,
}

impl ThreadsConfig {
    /// The command the overseer pane runs: `[threads] overseer_command`, or
    /// `claude` when it is unset or blank.
    pub fn overseer_command(&self) -> &str {
        self.overseer_command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or("claude")
    }

    pub fn placement(&self) -> Placement {
        match self.placement.as_deref() {
            None | Some("pane") => Placement::Pane,
            Some("stacked") => Placement::Stacked,
            Some(other) => {
                eprintln!(
                    "feedr: warning: threads.placement \"{other}\" is not pane/stacked; using pane"
                );
                Placement::Pane
            }
        }
    }
}

/// The `[threads.hooks]` table (SPEC §10.5).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ThreadHooksConfig {
    /// Commands the Stop hook counts as outward actions, as word patterns
    /// (`"git push"`). Setting it replaces the defaults.
    pub outward_actions: Option<Vec<String>>,
}

pub fn default_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("herdr-feedr")
}

fn read_file_config(config_dir: &std::path::Path) -> FileConfig {
    match std::fs::read_to_string(config_dir.join("config.toml")) {
        Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
            eprintln!("feedr: warning: ignoring malformed config.toml: {e}");
            FileConfig::default()
        }),
        Err(_) => FileConfig::default(),
    }
}

pub fn load_sidebar_config(config_dir: &std::path::Path) -> SidebarConfig {
    let s = read_file_config(config_dir).sidebar;
    let side = match s.side.as_deref() {
        None | Some("left") => Side::Left,
        Some("right") => Side::Right,
        Some(other) => {
            eprintln!("feedr: warning: sidebar.side \"{other}\" is not left/right; using left");
            Side::Left
        }
    };
    // `width` is a share of the tab and `max_width` a column cap: values
    // that can't be docked to warn and fall back, like a bad `side`.
    let width = match s.width {
        None => 0.18,
        Some(w) if w > 0.0 && w <= 1.0 => w,
        Some(w) => {
            eprintln!("feedr: warning: sidebar.width {w} is not in (0, 1]; using 0.18");
            0.18
        }
    };
    let max_width = match s.max_width {
        None => 46,
        Some(0) => {
            eprintln!("feedr: warning: sidebar.max_width 0 is not a width; using 46");
            46
        }
        Some(m) => m,
    };
    SidebarConfig {
        side,
        width,
        max_width,
        auto_dock: s.auto_dock.unwrap_or(false),
        auto_close: s.auto_close.unwrap_or(true),
        quit_herdr_when_last: s.quit_herdr_when_last.unwrap_or(true),
    }
}

pub fn load_threads_config(config_dir: &std::path::Path) -> ThreadsConfig {
    let mut c = read_file_config(config_dir).threads;
    c.dir = c.dir.filter(|p| !p.as_os_str().is_empty());
    c.priorities_path = c.priorities_path.filter(|p| !p.as_os_str().is_empty());
    c.findings_queue = c.findings_queue.filter(|p| !p.as_os_str().is_empty());
    c
}

pub fn resolve_feed_path(
    cli_file: Option<PathBuf>,
    env_file: Option<PathBuf>,
    config_dir: &std::path::Path,
) -> PathBuf {
    if let Some(p) = cli_file {
        return p;
    }
    if let Some(p) = env_file {
        return p;
    }
    read_file_config(config_dir)
        .feed_path
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| config_dir.join("feed.md"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_cli_env_config_default() {
        let dir = tempfile::tempdir().unwrap();
        // Default when nothing set:
        assert_eq!(
            resolve_feed_path(None, None, dir.path()),
            dir.path().join("feed.md")
        );
        // Config file wins over default:
        std::fs::write(
            dir.path().join("config.toml"),
            "feed_path = \"/tmp/custom.md\"\n",
        )
        .unwrap();
        assert_eq!(
            resolve_feed_path(None, None, dir.path()),
            PathBuf::from("/tmp/custom.md")
        );
        // Env wins over config:
        assert_eq!(
            resolve_feed_path(None, Some("/tmp/env.md".into()), dir.path()),
            PathBuf::from("/tmp/env.md")
        );
        // CLI wins over all:
        assert_eq!(
            resolve_feed_path(
                Some("/tmp/cli.md".into()),
                Some("/tmp/env.md".into()),
                dir.path()
            ),
            PathBuf::from("/tmp/cli.md")
        );
        // Empty feed_path treated as unset:
        std::fs::write(dir.path().join("config.toml"), "feed_path = \"\"\n").unwrap();
        assert_eq!(
            resolve_feed_path(None, None, dir.path()),
            dir.path().join("feed.md")
        );
    }

    #[test]
    fn sidebar_config_defaults_and_parse() {
        let dir = tempfile::tempdir().unwrap();
        // Defaults when no config file exists:
        assert_eq!(
            load_sidebar_config(dir.path()),
            SidebarConfig {
                side: Side::Left,
                width: 0.18,
                max_width: 46,
                auto_dock: false,
                auto_close: true,
                quit_herdr_when_last: true,
            }
        );
        // Parsed values:
        std::fs::write(
            dir.path().join("config.toml"),
            "feed_path = \"/tmp/f.md\"\n\n[sidebar]\nside = \"right\"\nwidth = 0.25\nmax_width = 60\nauto_dock = true\n",
        )
        .unwrap();
        assert_eq!(
            load_sidebar_config(dir.path()),
            SidebarConfig {
                side: Side::Right,
                width: 0.25,
                max_width: 60,
                auto_dock: true,
                auto_close: true,
                quit_herdr_when_last: true,
            }
        );
        // Invalid side falls back to left:
        std::fs::write(
            dir.path().join("config.toml"),
            "[sidebar]\nside = \"top\"\n",
        )
        .unwrap();
        assert_eq!(load_sidebar_config(dir.path()).side, Side::Left);
        // Auto-close keys parse independently:
        std::fs::write(
            dir.path().join("config.toml"),
            "[sidebar]\nauto_close = false\nquit_herdr_when_last = false\n",
        )
        .unwrap();
        let c = load_sidebar_config(dir.path());
        assert!(!c.auto_close && !c.quit_herdr_when_last);
        // A wrong-typed key is rejected like the existing ones (the file is
        // ignored with a warning), so the safe defaults stand:
        std::fs::write(
            dir.path().join("config.toml"),
            "[sidebar]\nauto_close = \"no\"\n",
        )
        .unwrap();
        assert!(load_sidebar_config(dir.path()).auto_close);
        // feed_path resolution still works with [sidebar] present:
        std::fs::write(
            dir.path().join("config.toml"),
            "feed_path = \"/tmp/f.md\"\n[sidebar]\nwidth = 0.2\n",
        )
        .unwrap();
        assert_eq!(
            resolve_feed_path(None, None, dir.path()),
            PathBuf::from("/tmp/f.md")
        );
    }

    fn sidebar_from(toml: &str) -> SidebarConfig {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), toml).unwrap();
        load_sidebar_config(dir.path())
    }

    #[test]
    fn a_malformed_config_file_falls_back_to_every_default() {
        let c = sidebar_from("[sidebar\nside = \"right\"\n");
        assert_eq!(c, sidebar_from(""));
        assert_eq!(c.side, Side::Left);
    }

    #[test]
    fn a_width_outside_zero_to_one_falls_back_to_the_default() {
        // `width` is a share of the tab: 0, negative, above 1 or NaN cannot
        // be docked to.
        for bad in ["0", "0.0", "-0.2", "1.5", "nan"] {
            let c = sidebar_from(&format!("[sidebar]\nwidth = {bad}\n"));
            assert_eq!(c.width, 0.18, "width = {bad}");
        }
        assert_eq!(sidebar_from("[sidebar]\nwidth = 1.0\n").width, 1.0);
        assert_eq!(sidebar_from("[sidebar]\nwidth = 0.3\n").width, 0.3);
    }

    #[test]
    fn a_zero_max_width_falls_back_to_the_default() {
        assert_eq!(sidebar_from("[sidebar]\nmax_width = 0\n").max_width, 46);
        assert_eq!(sidebar_from("[sidebar]\nmax_width = 1\n").max_width, 1);
    }

    #[test]
    fn the_threads_table_is_read_on_its_own() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_threads_config(dir.path()), ThreadsConfig::default());
        std::fs::write(
            dir.path().join("config.toml"),
            "[sidebar]\nside = \"right\"\n[threads]\ndir = \"/tmp/t\"\n",
        )
        .unwrap();
        assert_eq!(
            load_threads_config(dir.path()).dir,
            Some(PathBuf::from("/tmp/t"))
        );
        std::fs::write(dir.path().join("config.toml"), "[threads]\ndir = \"\"\n").unwrap();
        assert_eq!(load_threads_config(dir.path()).dir, None);
    }

    #[test]
    fn the_github_table_maps_labels_to_facts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[threads.github]\nsearch = \"org:acme\"\n\
             [threads.github.labels]\n\"needs work\" = \"changes-requested\"\n\
             \"merge conflict\" = \"conflicted\"\n\"build broke\" = \"ci-red\"\n",
        )
        .unwrap();
        let g = load_threads_config(dir.path()).github;
        assert_eq!(g.search.as_deref(), Some("org:acme"));
        assert_eq!(g.labels["needs work"], LabelFact::ChangesRequested);
        assert_eq!(g.labels["merge conflict"], LabelFact::Conflicted);
        assert_eq!(g.labels["build broke"], LabelFact::CiRed);
    }

    #[test]
    fn the_ci_table_names_pipelines_keys_and_deploy_matches() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[threads.ci]\napi = \"https://ci.example.com/v2/organizations/acme\"\n\
             token_service = \"ci-token\"\nme = \"user-me\"\n\
             pipelines = [\"widget-release\"]\npr_key = \"pr-url\"\n\
             [threads.ci.deploy]\npipelines = [\"widget-release\"]\nitem_env = \"ITEM\"\n",
        )
        .unwrap();
        let c = load_threads_config(dir.path()).ci;
        assert_eq!(c.token_service.as_deref(), Some("ci-token"));
        assert_eq!(c.pipelines, ["widget-release"]);
        assert_eq!(c.deploy.pipelines, ["widget-release"]);
        assert_eq!(c.deploy.item_env.as_deref(), Some("ITEM"));
        assert_eq!(c.started_by_key, None);
    }

    #[test]
    fn threads_placement_is_pane_unless_set_to_stacked() {
        let dir = tempfile::tempdir().unwrap();
        let placement = |toml: &str| {
            std::fs::write(dir.path().join("config.toml"), toml).unwrap();
            load_threads_config(dir.path()).placement()
        };
        assert_eq!(placement(""), Placement::Pane);
        assert_eq!(
            placement("[threads]\nplacement = \"pane\"\n"),
            Placement::Pane
        );
        assert_eq!(
            placement("[threads]\nplacement = \"stacked\"\n"),
            Placement::Stacked
        );
        // An unknown value warns and falls back, like a bad sidebar.side.
        assert_eq!(
            placement("[threads]\nplacement = \"top\"\n"),
            Placement::Pane
        );
    }

    #[test]
    fn the_managed_overseer_is_off_and_runs_claude_unless_configured() {
        let dir = tempfile::tempdir().unwrap();
        let threads = |toml: &str| {
            std::fs::write(dir.path().join("config.toml"), toml).unwrap();
            load_threads_config(dir.path())
        };
        let c = threads("");
        assert!(!c.overseer);
        assert_eq!(c.overseer_command(), "claude");
        let c = threads("[threads]\noverseer = true\noverseer_command = \"my-agent --fast\"\n");
        assert!(c.overseer);
        assert_eq!(c.overseer_command(), "my-agent --fast");
        // A blank command falls back to the default.
        assert_eq!(
            threads("[threads]\noverseer_command = \"  \"\n").overseer_command(),
            "claude"
        );
    }

    #[test]
    fn a_negative_max_width_is_a_type_error_so_the_file_is_ignored() {
        let c = sidebar_from("[sidebar]\nside = \"right\"\nmax_width = -5\n");
        assert_eq!((c.side, c.max_width), (Side::Left, 46));
    }
}
