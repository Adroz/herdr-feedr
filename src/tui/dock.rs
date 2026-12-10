use crate::config::{Side, SidebarConfig};
use crate::tui::socket::{result_entries, Herdr};
use anyhow::{Context, Result};
use serde_json::Value;

/// Terminal title the running sidebar sets so the launcher can find its pane
/// in `pane list` output (the herdr-beads OSC-marker discovery pattern).
pub const PANE_TITLE_MARKER: &str = "feedr-sidebar";
/// The threads pane's terminal title (`feedr threads`, SPEC §10.2). It
/// differs from the sidebar's so `--dock` never mistakes one for the other.
pub const THREADS_TITLE_MARKER: &str = "feedr-threads";

/// Shell-out seam for the herdr CLI so tests fake it.
pub trait Runner {
    /// Run `herdr <args>`, returning stdout; Err on spawn failure or non-zero exit.
    fn run(&mut self, args: &[&str]) -> Result<String>;
}

pub struct HerdrCli {
    pub bin: String,
}

impl HerdrCli {
    pub fn from_env() -> Self {
        HerdrCli {
            bin: crate::tui::socket::herdr_bin_from_env(),
        }
    }
}

impl Runner for HerdrCli {
    fn run(&mut self, args: &[&str]) -> Result<String> {
        let out = std::process::Command::new(&self.bin)
            .args(args)
            .output()
            .with_context(|| format!("cannot run {}", self.bin))?;
        if !out.status.success() {
            anyhow::bail!(
                "herdr {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Idempotent dock launcher (spec §3, beads pattern). A sidebar is per tab,
/// and the tab is the focused pane's (`pane list` marks exactly one pane
/// focused, so this holds when run from a plugin action or keybinding too):
/// a sidebar pane already open in that tab → focus it (reopen ≡ focus,
/// which also recovers after a herdr server restart); otherwise split beside
/// the focused pane → swap-walk to the edge → shrink. A sidebar in another
/// tab is never focused or moved: focusing it would switch the visible tab.
pub fn dock(runner: &mut dyn Runner, herdr: &mut dyn Herdr, cfg: &SidebarConfig) -> Result<String> {
    let list = runner.run(&["pane", "list"])?;
    let focused = FocusedTab::from_list(&list)
        .context("no focused pane found in `herdr pane list` to dock the sidebar beside")?;
    if let Some(pane_id) = &focused.sidebar {
        herdr.focus_pane(pane_id)?;
        return Ok(format!("focused existing sidebar pane {pane_id}"));
    }
    let pane_id = open_split_dock(runner, cfg, &focused.pane_id, false)?;
    size_sidebar(runner, herdr, cfg, &pane_id);
    Ok(format!("opened sidebar pane {pane_id}"))
}

/// The `toggle-feedr` action: close the focused tab's sidebar pane if it has
/// one, otherwise `dock()` one into it. Sidebars in other tabs are left alone.
pub fn toggle(
    runner: &mut dyn Runner,
    herdr: &mut dyn Herdr,
    cfg: &SidebarConfig,
) -> Result<String> {
    let list = runner.run(&["pane", "list"])?;
    let focused = FocusedTab::from_list(&list)
        .context("no focused pane found in `herdr pane list` to toggle the sidebar in")?;
    if let Some(pane_id) = &focused.sidebar {
        runner.run(&["plugin", "pane", "close", pane_id])?;
        return Ok(format!("closed sidebar pane {pane_id}"));
    }
    let pane_id = open_split_dock(runner, cfg, &focused.pane_id, false)?;
    size_sidebar(runner, herdr, cfg, &pane_id);
    Ok(format!("opened sidebar pane {pane_id}"))
}

/// The focused pane and the sidebar pane in the same tab, if any, from one
/// `pane list`.
struct FocusedTab {
    pane_id: String,
    sidebar: Option<String>,
}

impl FocusedTab {
    fn from_list(pane_list_stdout: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(pane_list_stdout).ok()?;
        let result = v.get("result").unwrap_or(&v);
        let entries = result_entries(result);
        let focused = entries
            .iter()
            .find(|e| e.get("focused").and_then(Value::as_bool) == Some(true))?;
        let pane_id = focused.get("pane_id")?.as_str()?.to_string();
        let tab = focused.get("tab_id").and_then(Value::as_str);
        let sidebar = entries
            .iter()
            .filter(|e| e.get("tab_id").and_then(Value::as_str) == tab)
            .find_map(|e| sidebar_pane_id(e));
        Some(FocusedTab { pane_id, sidebar })
    }
}

/// Plan 3: idempotent auto-dock for herdr-plugin.toml's `tab.created`
/// `[[events]]` hook. Scoped to the ONE tab named by `tab_id` (the just-
/// created tab, per herdr's `HERDR_TAB_ID` event-hook context — see
/// scripts/on-tab-created.sh) — a sidebar pane open in some OTHER tab does
/// not satisfy this (as for the open-feedr action's `dock()`). A pane already docked in this tab is left alone
/// (no-op — this fires unattended, so it deliberately does not steal focus
/// the way the user-initiated `dock()`/`herdr.focus_pane` path does).
pub fn auto_dock_for_tab(
    runner: &mut dyn Runner,
    herdr: &mut dyn Herdr,
    cfg: &SidebarConfig,
    tab_id: &str,
) -> Result<String> {
    let list = runner.run(&["pane", "list"])?;
    let v: Value = serde_json::from_str(&list).unwrap_or(Value::Null);
    let result = v.get("result").unwrap_or(&v);
    let entries = result_entries(result);

    if let Some(pane_id) = entries
        .iter()
        .find_map(|e| sidebar_pane_id_in_tab(e, tab_id))
    {
        return Ok(format!(
            "tab {tab_id} already has sidebar pane {pane_id}; no-op"
        ));
    }

    // A pane already in the new tab to split beside (herdr's tab.create
    // always spawns an initial shell pane — verified via socket.rs's
    // create_tab/UnixSocketClient tests, which resolve exactly this way).
    let target_pane = entries
        .iter()
        .find_map(|e| {
            (e.get("tab_id").and_then(|t| t.as_str()) == Some(tab_id))
                .then(|| e.get("pane_id")?.as_str().map(str::to_string))
                .flatten()
        })
        .with_context(|| format!("no pane found in tab {tab_id} to dock the sidebar beside"))?;

    // This hook fires unattended on every new tab, so it must not yank
    // focus away from wherever the user (or another agent) already is (SPEC
    // §3). `--no-focus` isn't enough: the swap-walk focuses the pane it
    // swaps from and activates that pane's tab (herdr 0.9.3), so put focus
    // back on the pane that held it before we started — success or not.
    let previously_focused = focused_pane_id(&list);
    let docked = open_split_dock(runner, cfg, &target_pane, true)
        .inspect(|pane_id| size_sidebar(runner, herdr, cfg, pane_id));
    if let Some(prev) = &previously_focused {
        // Best-effort: a failed restore must not mask the dock's own result.
        let _ = herdr.focus_pane(prev);
    }
    let pane_id = docked?;
    Ok(format!(
        "auto-docked sidebar pane {pane_id} in tab {tab_id}"
    ))
}

/// The labels herdr gives the plugin's panes: herdr-plugin.toml's
/// `[[panes]] title`. herdr's session file keeps them (with the pane's cwd)
/// across a restart. Each with the `feedr` subcommand that runs in it.
const REVIVED_PANES: &[(&str, &str)] = &[("feedr", "sidebar"), ("feedr threads", "threads")];

/// Shells a restored pane may be sitting in (argv0 may carry a login `-`).
const SHELLS: &[&str] = &["zsh", "bash", "fish", "sh", "dash", "ksh", "nu"];

/// How long a pane we typed the `exec` into may stay an idle shell before
/// the line is typed again, and how many times a pane is typed into at most.
const RESEND_AFTER: std::time::Duration = std::time::Duration::from_secs(3);
const MAX_SENDS: u32 = 4;

/// Panes `revive_sidebars` has typed the `exec` into: when, and how often.
pub type Sent = std::collections::HashMap<String, (std::time::Instant, u32)>;

/// Relaunch the sidebar, and the threads pane, in every pane a herdr
/// restart left as a bare shell.
///
/// herdr's session file records a plugin pane as only `{cwd, label}` — not
/// its command — so after a server restart each plugin pane comes back as
/// a shell in the plugin root, still labelled `feedr` or `feedr threads`
/// (docs/herdr-api.md). Such a pane is recognised by exactly that: the
/// label, the plugin-root cwd, no feedr title, and nothing but an idle
/// shell in the foreground (so we never type into an editor or a running
/// command). The label's subcommand is exec'd into the shell, keeping the
/// pane's id and its slot in the layout; nothing is focused or moved.
///
/// A line typed into a shell that is still starting up can vanish without
/// a trace, so a pane stays a candidate until it carries a feedr title.
/// `sent` holds the panes already typed into. One that is still an idle
/// shell `RESEND_AFTER` later is typed into again, unless its screen shows
/// the line: an echoed line is queued behind the shell's rc files, and a
/// second copy would be typed into the running pane.
///
/// Returns `(sent_now, pending)` pane ids; `pending` are candidates left
/// alone this pass (foreground isn't an idle shell, or the `exec` is still
/// on its way). `fit` sizes relaunched sidebars only.
#[allow(clippy::too_many_arguments)]
pub fn revive_sidebars(
    runner: &mut dyn Runner,
    herdr: &mut dyn Herdr,
    cfg: &SidebarConfig,
    plugin_root: &std::path::Path,
    exe: &std::path::Path,
    fit: bool,
    overseer: Option<&str>,
    sent: &mut Sent,
    now: std::time::Instant,
) -> Result<(Vec<String>, Vec<String>)> {
    let list = runner.run(&["pane", "list"])?;
    let v: Value = serde_json::from_str(&list).unwrap_or(Value::Null);
    let result = v.get("result").unwrap_or(&v);
    // (pane id, line to type, is a sidebar)
    let candidates: Vec<(String, String, bool)> = result_entries(result)
        .into_iter()
        .filter(|e| !has_feedr_title(e))
        .filter_map(|e| {
            let pane_id = e.get("pane_id")?.as_str()?.to_string();
            let label = e.get("label")?.as_str()?;
            if label == crate::thread::overseer::LABEL {
                // The overseer's cwd is wherever it was opened. A pane herdr
                // already sees an agent in is running.
                let command = overseer?;
                if e.get("agent").is_some_and(|a| !a.is_null()) {
                    return None;
                }
                let resume = crate::thread::overseer::resume_id(e, command);
                let line = crate::thread::overseer::launch_line(command, resume);
                return Some((pane_id, line, false));
            }
            let in_root = e
                .get("cwd")
                .and_then(Value::as_str)
                .is_some_and(|cwd| same_dir(std::path::Path::new(cwd), plugin_root));
            let (_, sub) = REVIVED_PANES.iter().find(|(l, _)| *l == label)?;
            // Leading space keeps the line out of shell history where the
            // shell is set up for that; single quotes survive a path with spaces.
            in_root.then(|| {
                (
                    pane_id,
                    format!(" exec '{}' {sub}", exe.display()),
                    *sub == "sidebar",
                )
            })
        })
        .collect();

    let (mut sent_now, mut pending) = (Vec::new(), Vec::new());
    for (pane_id, exec_cmd, is_sidebar) in candidates {
        let idle = runner
            .run(&["pane", "process-info", "--pane", &pane_id])
            .is_ok_and(|out| is_idle_shell(&out));
        if !idle {
            pending.push(pane_id);
            continue;
        }
        // `Some(true)` when the screen shows the `exec` line, `None` when it
        // can't be read.
        let mut on_screen = || {
            runner
                .run(&["pane", "read", "--source", "recent-unwrapped", &pane_id])
                .ok()
                .map(|screen| screen.contains(exec_cmd.trim_start()))
        };
        let sends = match sent.get(&pane_id) {
            // Another run (the startup hook, or an earlier tab.focused hook)
            // may have typed the line already: it is queued if it shows.
            None if on_screen() == Some(true) => {
                pending.push(pane_id);
                continue;
            }
            None => 0,
            Some(&(at, n)) => {
                // A failed read counts as "the line is there": never retype blind.
                if n >= MAX_SENDS
                    || now.duration_since(at) < RESEND_AFTER
                    || on_screen().unwrap_or(true)
                {
                    pending.push(pane_id);
                    continue;
                }
                n
            }
        };
        runner.run(&["pane", "run", &pane_id, &exec_cmd])?;
        sent.insert(pane_id.clone(), (now, sends + 1));
        if fit && is_sidebar {
            // Best-effort, like every other sizing path.
            let _ = fit_width(runner, herdr, cfg, &pane_id);
        }
        sent_now.push(pane_id);
    }
    Ok((sent_now, pending))
}

/// True when the pane's title is a running feedr pane's marker.
fn has_feedr_title(e: &Value) -> bool {
    e.get("terminal_title_stripped")
        .or_else(|| e.get("terminal_title"))
        .and_then(Value::as_str)
        .is_some_and(|t| t == PANE_TITLE_MARKER || t == THREADS_TITLE_MARKER)
}

fn same_dir(a: &std::path::Path, b: &std::path::Path) -> bool {
    let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// True when `pane process-info` shows the pane's own shell, and only it, in
/// the foreground.
fn is_idle_shell(process_info_stdout: &str) -> bool {
    let v: Value = serde_json::from_str(process_info_stdout).unwrap_or(Value::Null);
    let Some(info) = v.pointer("/result/process_info") else {
        return false;
    };
    let Some([only]) = info
        .get("foreground_processes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return false;
    };
    let is_pane_shell = only.get("pid").is_some() && only.get("pid") == info.get("shell_pid");
    let name = only.get("name").and_then(Value::as_str).unwrap_or("");
    is_pane_shell && SHELLS.contains(&name.trim_start_matches('-'))
}

/// herdr-feedr's own plugin id / pane entrypoint (herdr-plugin.toml) — the
/// preferred dock path runs the sidebar this way rather than by execing a
/// bare `feedr` (Task: `feedr` is not on PATH, so the old `pane split` +
/// `send-text "exec feedr sidebar"` path spawned a shell that died
/// instantly and the pane closed under it).
const PLUGIN_ID: &str = "herdr-feedr";
const PLUGIN_ENTRYPOINT: &str = "feedr-sidebar";

/// Shared tail of both dock paths above: open the sidebar pane beside
/// `target_pane` — PREFERRED via `herdr plugin pane open`, which launches
/// the entrypoint from the installed plugin's own root regardless of PATH;
/// FALLBACK (when `plugin pane open` errors — e.g. this binary invoked
/// outside an installed plugin, or the plugin isn't registered) via `pane
/// split` + `send-text` execing *this running binary's absolute path*
/// (`std::env::current_exe()`) instead of a bare `feedr` — then swap-walk it
/// to `cfg.side`'s edge and shrink it to `cfg.width`. Returns the new pane's
/// id.
fn open_split_dock(
    runner: &mut dyn Runner,
    cfg: &SidebarConfig,
    target_pane: &str,
    no_focus: bool,
) -> Result<String> {
    let pane_id = match open_via_plugin_pane(runner, target_pane, no_focus) {
        Ok(pane_id) => pane_id,
        Err(_plugin_pane_open_err) => open_via_split_fallback(runner, target_pane, no_focus)?,
    };
    if cfg.side == Side::Left {
        for _ in 0..6 {
            let Ok(out) = runner.run(&[
                "pane",
                "neighbor",
                "--direction",
                "left",
                "--pane",
                &pane_id,
            ]) else {
                break; // at the left edge
            };
            // herdr focuses a swap's SOURCE pane (verified live, 0.9.3).
            // Swapping from the neighbor's side leaves focus on the work
            // pane, not the freshly docked sidebar; the `--pane` form is the
            // fallback when the neighbor's id can't be read.
            let neighbor = crate::tui::socket::find_string_field(
                &serde_json::from_str::<Value>(&out).unwrap_or(Value::Null),
                "neighbor_pane_id",
            );
            let swapped = match &neighbor {
                Some(n) => runner.run(&[
                    "pane",
                    "swap",
                    "--source-pane",
                    n,
                    "--target-pane",
                    &pane_id,
                ]),
                None => runner.run(&["pane", "swap", "--direction", "left", "--pane", &pane_id]),
            };
            if swapped.is_err() {
                break;
            }
        }
    }
    let dir = match cfg.side {
        Side::Left => "left",
        Side::Right => "right",
    };
    let amount = format!("{}", cfg.width);
    runner.run(&[
        "pane",
        "resize",
        "--direction",
        dir,
        "--amount",
        &amount,
        "--pane",
        &pane_id,
    ])?;
    Ok(pane_id)
}

/// PREFERRED path: `herdr plugin pane open` — verified live against herdr
/// 0.9.0 with herdr-feedr installed as a local plugin (`herdr plugin pane
/// open --plugin herdr-feedr --entrypoint feedr-sidebar --placement split
/// --direction right --target-pane <PANE_ID>`). Its JSON result nests the
/// new pane under `result.plugin_pane.pane.pane_id` (not flat like `pane
/// split`'s), so this reuses the same structural `find_string_field` search
/// as the fallback below rather than assuming a shape.
fn open_via_plugin_pane(
    runner: &mut dyn Runner,
    target_pane: &str,
    no_focus: bool,
) -> Result<String> {
    let mut args = vec![
        "plugin",
        "pane",
        "open",
        "--plugin",
        PLUGIN_ID,
        "--entrypoint",
        PLUGIN_ENTRYPOINT,
        "--placement",
        "split",
        "--direction",
        "right",
        "--target-pane",
        target_pane,
    ];
    if no_focus {
        args.push("--no-focus");
    }
    let out = runner.run(&args)?;
    crate::tui::socket::find_string_field(
        &serde_json::from_str::<Value>(&out).unwrap_or(Value::Null),
        "pane_id",
    )
    .context("no pane_id in `herdr plugin pane open` output")
}

/// FALLBACK path, used when `open_via_plugin_pane` errors (e.g. this binary
/// run outside an installed plugin, or the plugin isn't registered):
/// `pane.split` spawns a plain shell (no command param in 0.9.0) and splits
/// only right/down, so split right then exec the sidebar into the new shell
/// by its *absolute path* — `feedr` alone is not guaranteed to be on PATH in
/// that shell, which is exactly what made this path silently die before
/// (the shell exited instantly and the pane closed under it).
fn open_via_split_fallback(
    runner: &mut dyn Runner,
    target_pane: &str,
    no_focus: bool,
) -> Result<String> {
    let mut split_args = vec![
        "pane",
        "split",
        "--pane",
        target_pane,
        "--direction",
        "right",
    ];
    if no_focus {
        split_args.push("--no-focus");
    }
    let out = runner.run(&split_args)?;
    let pane_id = crate::tui::socket::find_string_field(
        &serde_json::from_str::<Value>(&out).unwrap_or(Value::Null),
        "pane_id",
    )
    .context("no pane_id in `herdr pane split` output")?;
    let exe = std::env::current_exe().context("cannot resolve this binary's own path")?;
    // Single-quoted so a path containing spaces still execs correctly;
    // `exe` is our own resolved path, not untrusted input.
    let exec_cmd = format!("exec '{}' sidebar\n", exe.display());
    // `herdr pane send-text --help` (0.9.0): positional `<PANE_ID> <TEXT>`,
    // not the --pane/--text flags the plan assumed — adapted here.
    if let Err(e) = runner.run(&["pane", "send-text", &pane_id, &exec_cmd]) {
        // Best-effort cleanup: the split succeeded but the pane never got the
        // sidebar exec'd into it, so it's an orphan empty shell pane. Ignore
        // the close result (nothing more useful to do if it fails too) and
        // propagate the original error.
        let _ = runner.run(&["pane", "close", &pane_id]);
        return Err(e);
    }
    Ok(pane_id)
}

/// The currently-focused pane's id, if any — the target the user-initiated
/// `dock()` path splits beside (unlike `auto_dock_for_tab`, which already
/// knows its target: the lone pane in the just-created tab).
fn focused_pane_id(pane_list_stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(pane_list_stdout).ok()?;
    let result = v.get("result").unwrap_or(&v);
    result_entries(result).into_iter().find_map(|e| {
        if e.get("focused")?.as_bool()? {
            e.get("pane_id")?.as_str().map(str::to_string)
        } else {
            None
        }
    })
}

/// A pane entry's id, if its title is exactly the running sidebar's marker.
/// Exact match, not `contains` — the running sidebar sets its title to
/// exactly PANE_TITLE_MARKER (mod.rs's SetTitle call), so an exact check
/// can't be fooled by e.g. an editor session on a file named
/// "feedr-sidebar-notes.md" (Task 13 review rider).
fn sidebar_pane_id(e: &Value) -> Option<String> {
    let title = e
        .get("terminal_title_stripped")
        .or_else(|| e.get("terminal_title"))?
        .as_str()?;
    if title == PANE_TITLE_MARKER {
        Some(e.get("pane_id")?.as_str()?.to_string())
    } else {
        None
    }
}

/// Same match as `sidebar_pane_id`, additionally scoped to one tab (Plan 3's
/// per-tab auto-dock idempotency check).
fn sidebar_pane_id_in_tab(e: &Value, tab_id: &str) -> Option<String> {
    if e.get("tab_id").and_then(|t| t.as_str()) != Some(tab_id) {
        return None;
    }
    sidebar_pane_id(e)
}

/// Bound on repeated-resize loops (both directions of the «/» toggle):
/// verified against a live `herdr pane resize --help` (0.9.0) — resize
/// amounts are relative proportional shares, not columns, and there is no
/// "resize to minimum" verb, so driving a pane to herdr's own minimum width
/// means repeating the same delta until herdr itself reports no more room.
/// Six matches the existing swap-walk bound in `dock()` (a workspace won't
/// realistically have more splits than that to cross).
const MAX_COLLAPSE_STEPS: u32 = 6;

/// A left-edge pane's movable edge is its right one: shrinking it means
/// resizing left; a right-edge pane shrinks by resizing right.
fn collapse_direction(side: Side) -> &'static str {
    match side {
        Side::Left => "left",
        Side::Right => "right",
    }
}

/// `herdr pane resize`'s JSON result carries `"changed": bool` (verified via
/// `herdr api schema --json`'s `PaneResizeResult`) — `false` (or a
/// `"reason":"unchanged"`) means the pane was already at herdr's own
/// minimum/edge and this call was a no-op. Missing/unparsable output is
/// treated the same as `false`: stop rather than loop on a response we can't
/// actually confirm changed anything.
fn resize_changed(out: &str) -> bool {
    serde_json::from_str::<Value>(out)
        .ok()
        .and_then(|v| v.get("result").unwrap_or(&v).get("changed")?.as_bool())
        .unwrap_or(false)
}

/// The sidebar's intended column width: its `cfg.width` share of the tab,
/// capped at `cfg.max_width`.
fn target_width(cfg: &SidebarConfig, area_width: u64) -> u64 {
    let share = (cfg.width * area_width as f64).round() as u64;
    share.min(u64::from(cfg.max_width)).max(1)
}

/// Columns the absorbing side of the top split must keep — never squeeze
/// the user's work panes to nothing to make room for the sidebar.
const MIN_OTHER_WIDTH: u64 = 10;

/// Size the sidebar to `target_width`: the exact fit when herdr's layout API
/// answers, else the older delta-resize clamp (best-effort either way —
/// sizing never fails a dock).
fn size_sidebar(
    runner: &mut dyn Runner,
    herdr: &mut dyn Herdr,
    cfg: &SidebarConfig,
    pane_id: &str,
) {
    let Ok(layout_out) = runner.run(&["pane", "layout", "--pane", pane_id]) else {
        return;
    };
    if fit_from_layout(herdr, cfg, pane_id, &layout_out).is_err() {
        clamp_max_width(runner, cfg, pane_id, Some(layout_out));
    }
}

/// Set the sidebar pane to exactly `target_width` columns via
/// `layout.set_split_ratio` (see `plan_fit`). `pane resize` can't do this:
/// its amount is a share of whichever split it lands on, which for a
/// sidebar nested inside another pane's subtree is not the tab's width.
pub fn fit_width(
    runner: &mut dyn Runner,
    herdr: &mut dyn Herdr,
    cfg: &SidebarConfig,
    pane_id: &str,
) -> Result<()> {
    let layout_out = runner.run(&["pane", "layout", "--pane", pane_id])?;
    fit_from_layout(herdr, cfg, pane_id, &layout_out)
}

/// `fit_width` from an already-read `pane layout --pane <id>` response.
fn fit_from_layout(
    herdr: &mut dyn Herdr,
    cfg: &SidebarConfig,
    pane_id: &str,
    layout_out: &str,
) -> Result<()> {
    let (_, area_width) =
        layout_widths(layout_out, pane_id).context("unreadable `pane layout` output")?;
    let tab_id = crate::tui::socket::find_string_field(
        &serde_json::from_str::<Value>(layout_out).unwrap_or(Value::Null),
        "tab_id",
    )
    .context("no tab_id in `pane layout` output")?;
    let root = herdr.layout_export(&tab_id)?;
    let plan = plan_fit(&root, pane_id, target_width(cfg, area_width), area_width)
        .context("sidebar is not in a side-by-side split")?;
    for (path, ratio) in plan {
        herdr.set_split_ratio(&tab_id, &path, ratio)?;
    }
    Ok(())
}

/// Split ratios that make `pane_id` exactly `target` columns wide in the
/// `layout.export` tree `root` (tab `area_width` wide), as `(path, ratio)`.
///
/// Every pane beside the sidebar on the way up keeps its width: each
/// side-by-side split between the sidebar and the topmost one grows (or
/// shrinks) by the sidebar's delta, and the topmost side-by-side split —
/// whose width is fixed — hands that delta to its other side. Stacked
/// (`down`) splits pass width straight through and are left alone. `None`
/// when the pane isn't in the tree or shares no side-by-side split.
///
/// Widths are modelled as `round(width * ratio)` for the first child; each
/// ratio is nudged a quarter-column past the exact boundary so herdr lands
/// on the intended column whether it rounds or floors.
pub fn plan_fit(
    root: &Value,
    pane_id: &str,
    target: u64,
    area_width: u64,
) -> Option<Vec<(Vec<bool>, f64)>> {
    // (node, took_second) for every split from the root down to the pane.
    fn find<'a>(node: &'a Value, pane_id: &str, path: &mut Vec<(&'a Value, bool)>) -> bool {
        match node.get("type").and_then(Value::as_str) {
            Some("pane") => node.get("pane_id").and_then(Value::as_str) == Some(pane_id),
            Some("split") => {
                for (key, second) in [("first", false), ("second", true)] {
                    path.push((node, second));
                    if node
                        .get(key)
                        .is_some_and(|child| find(child, pane_id, path))
                    {
                        return true;
                    }
                    path.pop();
                }
                false
            }
            _ => false,
        }
    }
    let mut chain = Vec::new();
    if !find(root, pane_id, &mut chain) {
        return None;
    }

    // Width of each split on the chain, and of the child the chain enters.
    struct Step {
        index: usize,
        second: bool,
        width: u64,
        child: u64,
    }
    let mut steps = Vec::new();
    let mut width = area_width;
    for (index, (node, second)) in chain.iter().enumerate() {
        let side_by_side = node.get("direction").and_then(Value::as_str) == Some("right");
        let child = if side_by_side {
            let ratio = node.get("ratio").and_then(Value::as_f64)?;
            let first = ((width as f64 * ratio).round() as u64).min(width);
            if *second {
                width - first
            } else {
                first
            }
        } else {
            width
        };
        if side_by_side {
            steps.push(Step {
                index,
                second: *second,
                width,
                child,
            });
        }
        width = child;
    }
    let (top, inner) = steps.split_first()?;

    // Room the inner splits' other sides keep; the top split absorbs the rest.
    let kept: u64 = inner.iter().map(|s| s.width - s.child).sum();
    let max_target = top.width.checked_sub(MIN_OTHER_WIDTH + kept)?;
    let mut need = target.min(max_target).max(1);

    let path_to = |index: usize| -> Vec<bool> { chain[..index].iter().map(|(_, s)| *s).collect() };
    let ratio_for = |first: u64, total: u64| (first as f64 + 0.25) / total as f64;
    let mut plan = Vec::new();
    for step in inner.iter().rev() {
        let other = step.width - step.child;
        let total = need + other;
        let first = if step.second { other } else { need };
        plan.push((path_to(step.index), ratio_for(first, total)));
        need = total;
    }
    let first = if top.second { top.width - need } else { need };
    plan.push((path_to(top.index), ratio_for(first, top.width)));
    Some(plan)
}

/// Bound on the max-width clamp loop, mirroring `MAX_COLLAPSE_STEPS`'s
/// rationale: `pane resize --amount` is a proportional share, not columns,
/// and there is no "resize to exact width" verb, so hitting `cfg.max_width`
/// means repeating a recomputed delta until `pane layout` reports we're
/// within budget (or herdr reports no more room to give).
const MAX_CLAMP_STEPS: u32 = 6;

/// The tab's total column width and the named pane's own rect width, read
/// from a live `herdr pane layout --pane <id>` response (verified against
/// herdr 0.9.0: `{"layout":{"area":{"width":N,...},"panes":[{"pane_id":...,
/// "rect":{"width":N,...}},...]}}`, optionally wrapped in `"result"` like
/// every other herdr CLI response this module parses). `None` on any
/// unexpected shape — the caller treats that as "stop clamping", never as a
/// dock failure.
fn layout_widths(layout_out: &str, pane_id: &str) -> Option<(u64, u64)> {
    let v: Value = serde_json::from_str(layout_out).ok()?;
    let root = v.get("result").unwrap_or(&v);
    let layout = root.get("layout")?;
    let area_width = layout.get("area")?.get("width")?.as_u64()?;
    let pane_width = layout
        .get("panes")?
        .as_array()?
        .iter()
        .find(|p| p.get("pane_id").and_then(|id| id.as_str()) == Some(pane_id))?
        .get("rect")?
        .get("width")?
        .as_u64()?;
    Some((pane_width, area_width))
}

/// Post-dock clamp (spec: sidebar docks at a PROPORTIONAL `cfg.width` share,
/// which on a wide monitor can be far more columns than wanted): after
/// `open_split_dock`'s fraction resize, repeatedly query `pane layout` for
/// the new pane's actual column width and, while it exceeds `cfg.max_width`,
/// issue one more `pane resize` toward `cfg.side`'s edge with a delta
/// recomputed from the fresh layout each iteration (`(width - max_width) /
/// area_width`, converting the columns-over-budget back into the
/// proportional share `pane resize` actually accepts). Best-effort and
/// bounded by `MAX_CLAMP_STEPS`: a layout parse failure, an unchanged
/// resize, or a resize error just stops the loop — this must never fail the
/// dock itself, only leave the pane wider than requested.
///
/// `first_layout`, when given, stands in for the first iteration's read.
fn clamp_max_width(
    runner: &mut dyn Runner,
    cfg: &SidebarConfig,
    pane_id: &str,
    mut first_layout: Option<String>,
) {
    let dir = collapse_direction(cfg.side);
    for _ in 0..MAX_CLAMP_STEPS {
        let layout_out = match first_layout.take() {
            Some(out) => out,
            None => match runner.run(&["pane", "layout", "--pane", pane_id]) {
                Ok(out) => out,
                Err(_) => return,
            },
        };
        let (pane_width, area_width) = match layout_widths(&layout_out, pane_id) {
            Some(widths) => widths,
            None => return,
        };
        let max_width = u64::from(cfg.max_width);
        if pane_width <= max_width || area_width == 0 {
            return;
        }
        let amount = (pane_width - max_width) as f64 / area_width as f64;
        let amount = format!("{amount}");
        match runner.run(&[
            "pane",
            "resize",
            "--direction",
            dir,
            "--amount",
            &amount,
            "--pane",
            pane_id,
        ]) {
            Ok(out) if resize_changed(&out) => continue,
            _ => return,
        }
    }
}

/// Shrink the pane toward `cfg.side`'s edge, repeating the same relative
/// delta (bounded by `MAX_COLLAPSE_STEPS`) until herdr reports no more
/// change (at its minimum width) or a resize call errors. Returns the number
/// of resizes that actually changed the pane's width — the caller must save
/// this so `expand_pane` can undo exactly that many steps later, rather than
/// approximating with a single fixed-count inverse (Plan 3b: the old
/// one-shot `resize_for_collapse` left the pane visibly still wide).
pub fn collapse_pane(runner: &mut dyn Runner, cfg: &SidebarConfig, pane_id: &str) -> usize {
    let dir = collapse_direction(cfg.side);
    let amount = format!("{}", cfg.width);
    let mut applied = 0usize;
    for _ in 0..MAX_COLLAPSE_STEPS {
        match runner.run(&[
            "pane",
            "resize",
            "--direction",
            dir,
            "--amount",
            &amount,
            "--pane",
            pane_id,
        ]) {
            Ok(out) if resize_changed(&out) => applied += 1,
            _ => break,
        }
    }
    applied
}

/// Inverse of `collapse_pane`: resize the opposite direction exactly `steps`
/// times (the count `collapse_pane` actually applied — not the bound, and
/// not a single guess), restoring the pane to its pre-collapse width.
/// Best-effort: an error mid-sequence just stops early, matching the
/// existing "the rendered rail still toggles without herdr" degrade policy.
pub fn expand_pane(runner: &mut dyn Runner, cfg: &SidebarConfig, pane_id: &str, steps: usize) {
    let dir = collapse_direction(match cfg.side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
    });
    let amount = format!("{}", cfg.width);
    for _ in 0..steps {
        if runner
            .run(&[
                "pane",
                "resize",
                "--direction",
                dir,
                "--amount",
                &amount,
                "--pane",
                pane_id,
            ])
            .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Side, SidebarConfig};
    use crate::tui::socket::FakeHerdr;

    fn cfg(side: Side) -> SidebarConfig {
        SidebarConfig {
            side,
            width: 0.18,
            max_width: 46,
            auto_dock: false,
            auto_close: true,
            quit_herdr_when_last: true,
        }
    }

    struct FakeRunner {
        calls: Vec<String>,
        responses: std::collections::VecDeque<anyhow::Result<String>>,
    }

    impl FakeRunner {
        fn new(responses: Vec<anyhow::Result<String>>) -> Self {
            FakeRunner {
                calls: Vec::new(),
                responses: responses.into(),
            }
        }
    }

    impl Runner for FakeRunner {
        fn run(&mut self, args: &[&str]) -> anyhow::Result<String> {
            self.calls.push(args.join(" "));
            self.responses.pop_front().unwrap_or(Ok(String::new()))
        }
    }

    fn restored_list() -> &'static str {
        r#"{"id":"cli:pane:list","result":{"panes":[
            {"pane_id":"w1:p1","label":"feedr","cwd":"/plug","terminal_title_stripped":"me@host:/plug"},
            {"pane_id":"w1:p2","label":"feedr","cwd":"/plug","terminal_title_stripped":"feedr-sidebar"},
            {"pane_id":"w1:p3","cwd":"/plug","terminal_title_stripped":"me@host:/plug"},
            {"pane_id":"w1:p4","label":"feedr","cwd":"/elsewhere","terminal_title_stripped":"zsh"},
            {"pane_id":"w1:p5","label":"feedr","cwd":"/plug","terminal_title_stripped":"vim"},
            {"pane_id":"w1:p6","label":"feedr threads","cwd":"/plug","terminal_title_stripped":"me@host:/plug"},
            {"pane_id":"w1:p7","label":"feedr threads","cwd":"/plug","terminal_title_stripped":"feedr-threads"}]}}"#
    }

    fn proc_info(name: &str, pid: u64, shell_pid: u64) -> String {
        format!(
            r#"{{"result":{{"process_info":{{"foreground_processes":[{{"name":"{name}","pid":{pid}}}],"shell_pid":{shell_pid}}}}}}}"#
        )
    }

    fn revive(
        runner: &mut FakeRunner,
        sent: &mut Sent,
        now: std::time::Instant,
    ) -> (Vec<String>, Vec<String>) {
        revive_sidebars(
            runner,
            &mut FakeHerdr::default(),
            &cfg(Side::Left),
            std::path::Path::new("/plug"),
            std::path::Path::new("/plug/target/release/feedr"),
            false,
            None,
            sent,
            now,
        )
        .unwrap()
    }

    #[test]
    fn revive_execs_sidebar_only_into_restored_idle_shell_panes() {
        // p1: restored shell -> relaunched. p2: live sidebar, p3: unlabelled,
        // p4: other cwd -> never probed. p5: vim in the foreground -> left alone.
        // p6: restored threads pane -> relaunched as threads. p7: live threads pane.
        let mut runner = FakeRunner::new(vec![
            Ok(restored_list().into()),
            Ok(proc_info("-zsh", 7, 7)),
            Ok("me@host /plug % ".into()), // pane read p1
            Ok(String::new()),             // pane run p1
            Ok(proc_info("vim", 9, 8)),
            Ok(proc_info("zsh", 11, 11)),
            Ok("me@host /plug % ".into()), // pane read p6
            Ok(String::new()),             // pane run p6
        ]);
        let mut sent = Sent::new();
        let (sent_now, pending) = revive(&mut runner, &mut sent, std::time::Instant::now());
        assert_eq!(sent_now, ["w1:p1", "w1:p6"]);
        assert_eq!(pending, ["w1:p5"]);
        assert_eq!(
            runner.calls,
            [
                "pane list",
                "pane process-info --pane w1:p1",
                "pane read --source recent-unwrapped w1:p1",
                "pane run w1:p1  exec '/plug/target/release/feedr' sidebar",
                "pane process-info --pane w1:p5",
                "pane process-info --pane w1:p6",
                "pane read --source recent-unwrapped w1:p6",
                "pane run w1:p6  exec '/plug/target/release/feedr' threads",
            ]
        );
    }

    /// A second pass over p1, typed into `ago` earlier and still an idle
    /// shell, whose screen reads `screen`.
    fn second_pass(ago: u64, sends: u32, screen: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
        let now = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let then = now - std::time::Duration::from_secs(ago);
        let mut sent = Sent::from([("w1:p1".to_string(), (then, sends))]);
        let mut runner = FakeRunner::new(vec![
            Ok(restored_list().into()),
            Ok(proc_info("-zsh", 7, 7)),
            Ok(screen.into()), // pane read p1, when it gets that far
        ]);
        let (sent_now, pending) = revive(&mut runner, &mut sent, now);
        (sent_now, pending, runner.calls)
    }

    #[test]
    fn revive_types_again_into_a_shell_that_lost_the_line() {
        let (sent_now, _, calls) = second_pass(5, 1, "me@host /plug % ");
        assert_eq!(sent_now, ["w1:p1"]);
        assert!(calls.contains(&"pane read --source recent-unwrapped w1:p1".to_string()));
        assert_eq!(
            calls.iter().filter(|c| c.starts_with("pane run")).count(),
            1
        );
    }

    #[test]
    fn revive_leaves_a_line_another_run_typed() {
        // A fresh run (empty `sent`) over a shell whose screen already shows
        // the line, typed by an earlier hook run and queued behind rc files.
        let mut runner = FakeRunner::new(vec![
            Ok(restored_list().into()),
            Ok(proc_info("-zsh", 7, 7)),
            Ok(" exec '/plug/target/release/feedr' sidebar".into()),
            Ok(proc_info("vim", 9, 8)),
            Ok(proc_info("zsh", 11, 11)),
            Ok(" exec '/plug/target/release/feedr' threads".into()),
        ]);
        let mut sent = Sent::new();
        let (sent_now, pending) = revive(&mut runner, &mut sent, std::time::Instant::now());
        assert!(sent_now.is_empty());
        assert_eq!(pending, ["w1:p1", "w1:p5", "w1:p6"]);
        assert!(!runner.calls.iter().any(|c| c.starts_with("pane run")));
    }

    #[test]
    fn revive_types_into_a_fresh_shell_whose_screen_cannot_be_read() {
        let mut runner = FakeRunner::new(vec![
            Ok(restored_list().into()),
            Ok(proc_info("-zsh", 7, 7)),
            Err(anyhow::anyhow!("pane read failed")),
            Ok(String::new()), // pane run p1
            Ok(proc_info("vim", 9, 8)),
        ]);
        let mut sent = Sent::new();
        let (sent_now, _) = revive(&mut runner, &mut sent, std::time::Instant::now());
        assert_eq!(sent_now, ["w1:p1"]);
    }

    #[test]
    fn revive_never_types_twice_while_the_line_is_queued_or_fresh() {
        // Echoed: the shell will reach it once its rc files finish.
        let (sent_now, pending, _) =
            second_pass(5, 1, " exec '/plug/target/release/feedr' sidebar");
        assert!(sent_now.is_empty());
        assert_eq!(pending[0], "w1:p1");
        // Typed a moment ago: the screen isn't even read.
        let (sent_now, _, calls) = second_pass(1, 1, "");
        assert!(sent_now.is_empty());
        assert!(!calls.iter().any(|c| c.starts_with("pane read")));
        // Out of attempts.
        let (sent_now, _, _) = second_pass(5, MAX_SENDS, "");
        assert!(sent_now.is_empty());
    }

    /// A restored session: an overseer pane herdr kept a Claude session id
    /// for (p8, cwd is wherever the overseer ran), one it has none for (p9),
    /// and one whose agent is running (p10).
    fn overseer_list() -> &'static str {
        r#"{"result":{"panes":[
            {"pane_id":"w1:p8","label":"feedr overseer","cwd":"/home/me/threads","agent":null,
             "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"abc-123"}},
            {"pane_id":"w1:p9","label":"feedr overseer","cwd":"/home/me","agent":null,"agent_session":null},
            {"pane_id":"w1:p10","label":"feedr overseer","cwd":"/home/me","agent":"claude",
             "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"live-1"}}]}}"#
    }

    fn revive_overseer(
        runner: &mut FakeRunner,
        overseer: Option<&str>,
    ) -> (Vec<String>, Vec<String>) {
        revive_sidebars(
            runner,
            &mut FakeHerdr::default(),
            &cfg(Side::Left),
            std::path::Path::new("/plug"),
            std::path::Path::new("/plug/target/release/feedr"),
            false,
            overseer,
            &mut Sent::new(),
            std::time::Instant::now(),
        )
        .unwrap()
    }

    #[test]
    fn revive_resumes_a_restored_overseer_or_starts_a_fresh_one() {
        let mut runner = FakeRunner::new(vec![
            Ok(overseer_list().into()),
            Ok(proc_info("-zsh", 7, 7)),
            Ok("me@host ~/threads % ".into()), // pane read p8
            Ok(String::new()),                 // pane run p8
            Ok(proc_info("zsh", 9, 9)),
            Ok("me@host ~ % ".into()), // pane read p9
            Ok(String::new()),         // pane run p9
        ]);
        let (sent_now, pending) = revive_overseer(&mut runner, Some("claude"));
        assert_eq!(sent_now, ["w1:p8", "w1:p9"]);
        assert!(
            pending.is_empty(),
            "a pane running its agent is done, not pending"
        );
        let runs: Vec<&String> = runner
            .calls
            .iter()
            .filter(|c| c.starts_with("pane run"))
            .collect();
        assert_eq!(
            runs,
            [
                &format!(
                    "pane run w1:p8  exec claude --resume 'abc-123' '{}'",
                    crate::thread::overseer::RESTART_PROMPT
                ),
                &format!(
                    "pane run w1:p9  exec claude '{}'",
                    crate::thread::overseer::START_PROMPT
                ),
            ]
        );
        assert!(
            !runner.calls.iter().any(|c| c.contains("w1:p10")),
            "a live agent is never probed"
        );
    }

    #[test]
    fn revive_leaves_overseer_panes_alone_when_the_overseer_is_off() {
        let mut runner = FakeRunner::new(vec![Ok(overseer_list().into())]);
        let (sent_now, pending) = revive_overseer(&mut runner, None);
        assert!(sent_now.is_empty() && pending.is_empty());
        assert_eq!(runner.calls, ["pane list"]);
    }

    #[test]
    fn revive_starts_a_fresh_overseer_when_the_saved_session_is_another_agents() {
        // The session herdr kept is a claude one; the configured command isn't
        // claude, so `--resume` would mean nothing to it.
        let mut runner = FakeRunner::new(vec![
            Ok(overseer_list().into()),
            Ok(proc_info("-zsh", 7, 7)),
            Ok(String::new()),
            Ok(String::new()),
            Ok(proc_info("vim", 9, 8)),
        ]);
        let (sent_now, pending) = revive_overseer(&mut runner, Some("my-agent --fast"));
        assert_eq!(sent_now, ["w1:p8"]);
        assert_eq!(pending, ["w1:p9"]);
        assert!(runner.calls.contains(&format!(
            "pane run w1:p8  exec my-agent --fast '{}'",
            crate::thread::overseer::START_PROMPT
        )));
    }

    #[test]
    fn idle_shell_requires_the_panes_own_shell_alone_in_the_foreground() {
        assert!(is_idle_shell(&proc_info("zsh", 5, 5)));
        assert!(is_idle_shell(&proc_info("-bash", 5, 5)));
        assert!(!is_idle_shell(&proc_info("feedr", 5, 5))); // exec'd sidebar
        assert!(!is_idle_shell(&proc_info("zsh", 6, 5))); // a subshell, not the pane's
        assert!(!is_idle_shell("not json"));
        let two = r#"{"result":{"process_info":{"foreground_processes":[{"name":"zsh","pid":5},{"name":"git","pid":6}],"shell_pid":5}}}"#;
        assert!(!is_idle_shell(two));
    }

    #[test]
    fn dock_focuses_the_sidebar_already_in_the_focused_tab() {
        let list = r#"{"id":"cli:pane:list","result":{"panes":[
            {"pane_id":"w1:p8","tab_id":"w1:t5","terminal_title_stripped":"feedr-sidebar"},
            {"pane_id":"w1:p2","tab_id":"w1:t1","terminal_title_stripped":"vim","focused":true},
            {"pane_id":"w1:p3","tab_id":"w1:t1","terminal_title_stripped":"feedr-sidebar"}]}}"#;
        let mut runner = FakeRunner::new(vec![Ok(list.into())]);
        let mut herdr = FakeHerdr::default();
        let msg = dock(&mut runner, &mut herdr, &cfg(Side::Left)).unwrap();
        assert!(msg.contains("focused"));
        assert_eq!(herdr.log.borrow().as_slice(), ["focus_pane w1:p3"]);
        assert_eq!(runner.calls, ["pane list"]); // idempotent: nothing opened
    }

    /// A sidebar is per tab: one open only in another tab is neither
    /// focused nor moved; the focused tab gets its own.
    #[test]
    fn dock_opens_a_sidebar_in_the_focused_tab_when_only_another_tab_has_one() {
        let list = r#"{"id":"cli:pane:list","result":{"panes":[
            {"pane_id":"w1:p8","tab_id":"w1:t5","terminal_title_stripped":"feedr-sidebar"},
            {"pane_id":"w1:p78","tab_id":"w1:t1","terminal_title_stripped":"vim","focused":true}]}}"#;
        let opened = r#"{"id":"cli:plugin","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![Ok(list.into()), Ok(opened.into())]);
        let mut herdr = FakeHerdr::default();
        let msg = dock(&mut runner, &mut herdr, &cfg(Side::Right)).unwrap();
        assert!(msg.contains("opened sidebar pane w1:p9"), "got: {msg}");
        assert!(herdr.log.borrow().is_empty(), "nothing focused");
        assert_eq!(
            runner.calls[1],
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p78"
        );
    }

    /// A pane found via `focused: true` in `pane list`, to split beside.
    fn focused_list() -> &'static str {
        r#"{"id":"cli:pane:list","result":{"panes":[
            {"pane_id":"w1:p1","terminal_title_stripped":"vim","focused":true}]}}"#
    }

    #[test]
    fn dock_opens_via_plugin_pane_swap_walks_left_and_resizes() {
        let opened = r#"{"id":"cli:plugin","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(focused_list().into()),
            Ok(opened.into()),
            Ok(String::new()),                   // neighbor 1: one exists
            Ok(String::new()),                   // swap 1
            Err(anyhow::anyhow!("no neighbor")), // neighbor 2: at the edge
        ]);
        let mut herdr = FakeHerdr::default();
        let msg = dock(&mut runner, &mut herdr, &cfg(Side::Left)).unwrap();
        assert!(msg.contains("opened sidebar pane w1:p9"));
        assert_eq!(
            runner.calls,
            [
                "pane list",
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p1",
                "pane neighbor --direction left --pane w1:p9",
                "pane swap --direction left --pane w1:p9",
                "pane neighbor --direction left --pane w1:p9",
                "pane resize --direction left --amount 0.18 --pane w1:p9",
                // Clamp check: FakeRunner has no more responses queued, so
                // this call gets an empty string back, which fails to parse
                // as layout JSON — the clamp best-effort stops there.
                "pane layout --pane w1:p9",
            ]
        );
        assert!(herdr.log.borrow().is_empty());
    }

    #[test]
    fn dock_right_side_skips_swap_walk() {
        let opened = r#"{"id":"cli:plugin","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![Ok(focused_list().into()), Ok(opened.into())]);
        let mut herdr = FakeHerdr::default();
        dock(&mut runner, &mut herdr, &cfg(Side::Right)).unwrap();
        assert_eq!(
            runner.calls,
            [
                "pane list",
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p1",
                "pane resize --direction right --amount 0.18 --pane w1:p9",
                "pane layout --pane w1:p9", // clamp check; no response queued, stops
            ]
        );
    }

    /// A `pane layout` response shaped like real herdr 0.9.0: the tab's
    /// total column width and one pane's rect width, both under `result` per
    /// this module's usual response-parsing convention.
    fn layout_json(pane_id: &str, pane_width: u64, area_width: u64) -> String {
        format!(
            r#"{{"id":"cli:pane:layout","result":{{"layout":{{"area":{{"width":{area_width},"height":40}},
            "panes":[{{"pane_id":"{pane_id}","rect":{{"width":{pane_width},"height":40}}}}]}}}}}}"#
        )
    }

    #[test]
    fn dock_clamps_the_new_pane_when_layout_reports_wider_than_max_width() {
        let opened = r#"{"id":"cli:plugin","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(focused_list().into()),
            Ok(opened.into()),
            Ok(String::new()),                 // initial fraction resize (0.18)
            Ok(layout_json("w1:p9", 64, 180)), // wider than max_width (46)
            changed(true),                     // clamp resize takes effect
            Ok(layout_json("w1:p9", 46, 180)), // now at max_width: stop
        ]);
        let mut herdr = FakeHerdr::default();
        dock(&mut runner, &mut herdr, &cfg(Side::Right)).unwrap();
        assert_eq!(
            runner.calls,
            [
                "pane list",
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p1",
                "pane resize --direction right --amount 0.18 --pane w1:p9",
                "pane layout --pane w1:p9",
                // (64 - 46) / 180 == 0.1
                "pane resize --direction right --amount 0.1 --pane w1:p9",
                "pane layout --pane w1:p9",
            ]
        );
    }

    #[test]
    fn dock_skips_clamp_when_already_within_max_width() {
        let opened = r#"{"id":"cli:plugin","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(focused_list().into()),
            Ok(opened.into()),
            Ok(String::new()),                 // initial fraction resize (0.18)
            Ok(layout_json("w1:p9", 40, 180)), // already within max_width
        ]);
        let mut herdr = FakeHerdr::default();
        dock(&mut runner, &mut herdr, &cfg(Side::Right)).unwrap();
        assert_eq!(
            runner.calls,
            [
                "pane list",
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p1",
                "pane resize --direction right --amount 0.18 --pane w1:p9",
                "pane layout --pane w1:p9",
            ]
        );
    }

    #[test]
    fn dock_stops_clamping_on_unparsable_layout_without_failing_the_dock() {
        // Best-effort: a layout response we can't parse must not fail dock()
        // itself, only skip the clamp.
        let opened = r#"{"id":"cli:plugin","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(focused_list().into()),
            Ok(opened.into()),
            Ok(String::new()), // initial fraction resize (0.18)
            Ok("not json".into()),
        ]);
        let mut herdr = FakeHerdr::default();
        let msg = dock(&mut runner, &mut herdr, &cfg(Side::Right)).unwrap();
        assert!(msg.contains("opened sidebar pane w1:p9"), "got: {msg}");
        assert_eq!(
            runner.calls,
            [
                "pane list",
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p1",
                "pane resize --direction right --amount 0.18 --pane w1:p9",
                "pane layout --pane w1:p9",
            ]
        );
    }

    #[test]
    fn dock_errors_when_no_pane_is_focused() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p1","terminal_title_stripped":"vim"}]}}"#;
        let mut runner = FakeRunner::new(vec![Ok(list.into())]);
        let mut herdr = FakeHerdr::default();
        let err = dock(&mut runner, &mut herdr, &cfg(Side::Left)).unwrap_err();
        assert!(err.to_string().contains("focused"), "got: {err}");
        assert_eq!(runner.calls, ["pane list"]); // nothing opened
    }

    /// Real herdr 0.9.0 nests the new pane's id under
    /// `result.plugin_pane.pane.pane_id` (captured live against an installed
    /// herdr-feedr plugin), unlike `pane split`'s flat `result.pane_id` — the
    /// structural `find_string_field` search handles both without caring.
    #[test]
    fn open_via_plugin_pane_parses_the_real_nested_pane_id_shape() {
        let out = r#"{"id":"cli:plugin","result":{"plugin_pane":{"entrypoint":"feedr-sidebar",
            "pane":{"pane_id":"w3:pF","tab_id":"w3:t6"},"plugin_id":"herdr-feedr"},
            "type":"plugin_pane_opened"}}"#;
        let mut runner = FakeRunner::new(vec![Ok(out.into())]);
        let pane_id = open_via_plugin_pane(&mut runner, "w3:pB", false).unwrap();
        assert_eq!(pane_id, "w3:pF");
        assert_eq!(
            runner.calls,
            [
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
              --placement split --direction right --target-pane w3:pB"
            ]
        );
    }

    #[test]
    fn dock_falls_back_to_absolute_path_exec_when_plugin_pane_open_fails() {
        let split = r#"{"id":"y","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(focused_list().into()),
            Err(anyhow::anyhow!("plugin herdr-feedr not found")),
            Ok(split.into()),
            Ok(String::new()),                   // send-text
            Err(anyhow::anyhow!("no neighbor")), // edge (single split)
        ]);
        let mut herdr = FakeHerdr::default();
        let msg = dock(&mut runner, &mut herdr, &cfg(Side::Left)).unwrap();
        assert!(msg.contains("opened sidebar pane w1:p9"), "got: {msg}");
        let exe = std::env::current_exe().unwrap();
        let expected_exec = format!("exec '{}' sidebar\n", exe.display());
        assert_eq!(
            runner.calls,
            [
                "pane list".to_string(),
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p1"
                    .to_string(),
                "pane split --pane w1:p1 --direction right".to_string(),
                format!("pane send-text w1:p9 {expected_exec}"),
                "pane neighbor --direction left --pane w1:p9".to_string(),
                "pane resize --direction left --amount 0.18 --pane w1:p9".to_string(),
                "pane layout --pane w1:p9".to_string(), // clamp check; no response queued, stops
            ]
        );
    }

    #[test]
    fn sidebar_lookup_requires_exact_marker_match() {
        // A pane titled by e.g. an editor session on a file whose name
        // happens to contain the marker string must NOT be mistaken for the
        // running sidebar (rider on Task 13 review). Put the false-positive
        // candidate first so a `.contains()`-based match would pick it.
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p1","terminal_title_stripped":"vim feedr-sidebar-notes.md","focused":true},
            {"pane_id":"w1:p2","terminal_title_stripped":"feedr-sidebar"}]}}"#;
        let focused = FocusedTab::from_list(list).unwrap();
        assert_eq!(focused.sidebar, Some("w1:p2".to_string()));
    }

    // --- Plan 3: auto_dock_for_tab (tab.created event hook) ----------------

    #[test]
    fn auto_dock_for_tab_is_a_noop_when_this_tab_already_has_a_sidebar_pane() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p1","tab_id":"w1:t2","terminal_title_stripped":"feedr-sidebar"},
            {"pane_id":"w1:p2","tab_id":"w1:t9","terminal_title_stripped":"vim"}]}}"#;
        let mut runner = FakeRunner::new(vec![Ok(list.into())]);
        let msg = auto_dock_for_tab(
            &mut runner,
            &mut FakeHerdr::default(),
            &cfg(Side::Left),
            "w1:t2",
        )
        .unwrap();
        assert!(msg.contains("no-op"), "got: {msg}");
        assert_eq!(runner.calls, ["pane list"]); // nothing opened, nothing focused
    }

    /// A sidebar pane open in a DIFFERENT tab must not satisfy this tab's
    /// idempotency check — auto-dock is scoped per-tab, unlike `dock()`.
    #[test]
    fn auto_dock_for_tab_docks_even_when_another_tab_already_has_a_sidebar_pane() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p1","tab_id":"w1:t2","terminal_title_stripped":"feedr-sidebar"},
            {"pane_id":"w1:p9","tab_id":"w1:t9","terminal_title_stripped":"vim"}]}}"#;
        let opened = r#"{"id":"y","result":{"pane_id":"w1:p10"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(list.into()),
            Ok(opened.into()),
            Err(anyhow::anyhow!("no neighbor")), // neighbor: at the edge (single-pane new tab)
        ]);
        let msg = auto_dock_for_tab(
            &mut runner,
            &mut FakeHerdr::default(),
            &cfg(Side::Left),
            "w1:t9",
        )
        .unwrap();
        assert!(msg.contains("auto-docked"), "got: {msg}");
        assert_eq!(
            runner.calls,
            [
                "pane list",
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p9 --no-focus",
                "pane neighbor --direction left --pane w1:p10",
                "pane resize --direction left --amount 0.18 --pane w1:p10",
                "pane layout --pane w1:p10", // max-width clamp
            ]
        );
    }

    /// herdr focuses a swap's source pane, so the walk swaps FROM the
    /// neighbor: the work pane keeps focus, not the new sidebar. A real
    /// layout then drives the max-width clamp (106 → 46 cols of 332).
    #[test]
    fn auto_dock_swaps_from_the_neighbor_and_clamps_width() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p9","tab_id":"w1:t9","terminal_title_stripped":"vim"}]}}"#;
        let opened = r#"{"id":"y","result":{"pane_id":"w1:p10"}}"#;
        let neighbor = r#"{"result":{"neighbor":{"neighbor_pane_id":"w1:p9","pane_id":"w1:p10"}}}"#;
        let layout = r#"{"result":{"layout":{"area":{"width":332},"panes":[
            {"pane_id":"w1:p10","rect":{"width":106}},
            {"pane_id":"w1:p9","rect":{"width":226}}]}}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(list.into()),
            Ok(opened.into()),
            Ok(neighbor.into()),
            Ok(String::new()),                   // swap
            Err(anyhow::anyhow!("no neighbor")), // now at the edge
            Ok(String::new()),                   // resize
            Ok(layout.into()),
        ]);
        auto_dock_for_tab(
            &mut runner,
            &mut FakeHerdr::default(),
            &cfg(Side::Left),
            "w1:t9",
        )
        .unwrap();
        assert_eq!(
            runner.calls[3],
            "pane swap --source-pane w1:p9 --target-pane w1:p10"
        );
        assert!(
            runner.calls[7].starts_with("pane resize --direction left --amount 0.1807"),
            "clamp resize missing: {:?}",
            runner.calls
        );
    }

    /// The hook fires unattended, and the swap-walk focuses (and activates
    /// the tab of) whichever pane it swaps from. SPEC §3: the sidebar never
    /// steals focus, so the user lands back on the pane they were in.
    #[test]
    fn auto_dock_ends_with_focus_back_on_the_originally_focused_pane() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w2:p5","tab_id":"w2:t1","terminal_title_stripped":"vim","focused":true},
            {"pane_id":"w1:p9","tab_id":"w1:t9","terminal_title_stripped":"zsh","focused":false}]}}"#;
        let opened = r#"{"id":"y","result":{"pane_id":"w1:p10"}}"#;
        let neighbor = r#"{"result":{"neighbor":{"neighbor_pane_id":"w1:p9","pane_id":"w1:p10"}}}"#;
        let layout = r#"{"result":{"layout":{"tab_id":"w1:t9","area":{"width":332},"panes":[
            {"pane_id":"w1:p10","rect":{"width":106}},
            {"pane_id":"w1:p9","rect":{"width":226}}]}}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(list.into()),
            Ok(opened.into()),
            Ok(neighbor.into()),
            Ok(String::new()),                   // swap: herdr focuses w1:p9
            Err(anyhow::anyhow!("no neighbor")), // now at the edge
            Ok(String::new()),                   // resize
            Ok(layout.into()),
        ]);
        let mut herdr = FakeHerdr {
            layout: Some(split("right", 0.32, pane("w1:p10"), pane("w1:p9"))),
            ..FakeHerdr::default()
        };
        auto_dock_for_tab(&mut runner, &mut herdr, &cfg(Side::Left), "w1:t9").unwrap();
        assert_eq!(
            herdr.log.borrow().last().map(String::as_str),
            Some("focus_pane w2:p5"),
            "herdr calls: {:?}",
            herdr.log.borrow()
        );
    }

    /// Even when docking fails part-way, whatever herdr call moved focus
    /// before the failure is undone.
    #[test]
    fn auto_dock_restores_focus_even_when_the_dock_fails() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w2:p5","tab_id":"w2:t1","terminal_title_stripped":"vim","focused":true},
            {"pane_id":"w1:p9","tab_id":"w1:t9","terminal_title_stripped":"zsh"}]}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(list.into()),
            Err(anyhow::anyhow!("plugin herdr-feedr not found")),
            Err(anyhow::anyhow!("split failed")),
        ]);
        let mut herdr = FakeHerdr::default();
        let err =
            auto_dock_for_tab(&mut runner, &mut herdr, &cfg(Side::Left), "w1:t9").unwrap_err();
        assert!(err.to_string().contains("split failed"), "got: {err}");
        assert_eq!(herdr.log.borrow().as_slice(), ["focus_pane w2:p5"]);
    }

    #[test]
    fn auto_dock_for_tab_falls_back_to_absolute_path_exec_when_plugin_pane_open_fails() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p9","tab_id":"w1:t9","terminal_title_stripped":"vim"}]}}"#;
        let split = r#"{"id":"y","result":{"pane_id":"w1:p10"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(list.into()),
            Err(anyhow::anyhow!("plugin herdr-feedr not found")),
            Ok(split.into()),
            Ok(String::new()),                   // send-text
            Err(anyhow::anyhow!("no neighbor")), // edge (single-pane new tab)
        ]);
        let msg = auto_dock_for_tab(
            &mut runner,
            &mut FakeHerdr::default(),
            &cfg(Side::Left),
            "w1:t9",
        )
        .unwrap();
        assert!(msg.contains("auto-docked"), "got: {msg}");
        let exe = std::env::current_exe().unwrap();
        let expected_exec = format!("exec '{}' sidebar\n", exe.display());
        assert_eq!(
            runner.calls,
            [
                "pane list".to_string(),
                "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
                 --placement split --direction right --target-pane w1:p9 --no-focus"
                    .to_string(),
                "pane split --pane w1:p9 --direction right --no-focus".to_string(),
                format!("pane send-text w1:p10 {expected_exec}"),
                "pane neighbor --direction left --pane w1:p10".to_string(),
                "pane resize --direction left --amount 0.18 --pane w1:p10".to_string(),
                "pane layout --pane w1:p10".to_string(), // max-width clamp
            ]
        );
    }

    #[test]
    fn auto_dock_for_tab_errors_when_the_tab_has_no_panes() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p1","tab_id":"w1:t2","terminal_title_stripped":"vim"}]}}"#;
        let mut runner = FakeRunner::new(vec![Ok(list.into())]);
        let err = auto_dock_for_tab(
            &mut runner,
            &mut FakeHerdr::default(),
            &cfg(Side::Left),
            "w1:t9",
        )
        .unwrap_err();
        assert!(err.to_string().contains("w1:t9"), "got: {err}");
    }

    #[test]
    fn dock_closes_orphan_pane_when_fallback_send_text_fails() {
        // Plugin pane open fails (falls back to split), the split succeeds,
        // but the exec into it fails too: the orphan empty shell pane must
        // still be cleaned up.
        let split = r#"{"id":"cli:pane:split","result":{"pane_id":"w1:p9"}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(focused_list().into()),
            Err(anyhow::anyhow!("plugin herdr-feedr not found")),
            Ok(split.into()),
            Err(anyhow::anyhow!("send-text failed")),
            Ok(String::new()), // pane close — result ignored
        ]);
        let mut herdr = FakeHerdr::default();
        let result = dock(&mut runner, &mut herdr, &cfg(Side::Left));
        assert!(result.is_err());
        assert_eq!(runner.calls.len(), 5);
        assert_eq!(runner.calls[0], "pane list");
        assert_eq!(
            runner.calls[1],
            "plugin pane open --plugin herdr-feedr --entrypoint feedr-sidebar \
             --placement split --direction right --target-pane w1:p1"
        );
        assert_eq!(runner.calls[2], "pane split --pane w1:p1 --direction right");
        assert!(
            runner.calls[3].starts_with("pane send-text w1:p9 exec '")
                && runner.calls[3].ends_with("sidebar\n"),
            "got: {}",
            runner.calls[3]
        );
        assert_eq!(runner.calls[4], "pane close w1:p9");
    }

    #[test]
    fn dock_errors_when_both_plugin_pane_open_and_fallback_split_fail() {
        let mut runner = FakeRunner::new(vec![
            Ok(focused_list().into()),
            Err(anyhow::anyhow!("plugin herdr-feedr not found")),
            Err(anyhow::anyhow!("split failed")),
        ]);
        let mut herdr = FakeHerdr::default();
        let err = dock(&mut runner, &mut herdr, &cfg(Side::Left)).unwrap_err();
        assert!(err.to_string().contains("split failed"), "got: {err}");
    }

    fn changed(v: bool) -> anyhow::Result<String> {
        Ok(format!(r#"{{"result":{{"changed":{v}}}}}"#))
    }

    #[test]
    fn collapse_pane_resizes_until_herdr_reports_no_change() {
        // Two real shrinks, then herdr reports the pane is already at its
        // minimum — the loop must stop there, not keep spinning to the bound.
        let mut r = FakeRunner::new(vec![changed(true), changed(true), changed(false)]);
        let applied = collapse_pane(&mut r, &cfg(Side::Left), "w1:p3");
        assert_eq!(applied, 2, "only the two changed resizes count");
        assert_eq!(
            r.calls,
            vec!["pane resize --direction left --amount 0.18 --pane w1:p3"; 3]
        );
    }

    #[test]
    fn collapse_pane_stops_at_the_bound_when_herdr_keeps_reporting_changed() {
        // Pathological herdr that always reports "changed": true — the loop
        // must still stop after MAX_COLLAPSE_STEPS, never spin forever.
        let mut r = FakeRunner::new((0..10).map(|_| changed(true)).collect());
        let applied = collapse_pane(&mut r, &cfg(Side::Left), "w1:p3");
        assert_eq!(applied, MAX_COLLAPSE_STEPS as usize);
        assert_eq!(r.calls.len(), MAX_COLLAPSE_STEPS as usize);
    }

    #[test]
    fn collapse_pane_stops_on_error() {
        let mut r = FakeRunner::new(vec![
            changed(true),
            changed(true),
            Err(anyhow::anyhow!("herdr socket unavailable")),
        ]);
        let applied = collapse_pane(&mut r, &cfg(Side::Left), "w1:p3");
        assert_eq!(applied, 2);
        assert_eq!(r.calls.len(), 3);
    }

    #[test]
    fn collapse_pane_direction_by_side() {
        let mut r = FakeRunner::new(vec![changed(false)]);
        collapse_pane(&mut r, &cfg(Side::Left), "w1:p3");
        assert_eq!(
            r.calls,
            ["pane resize --direction left --amount 0.18 --pane w1:p3"]
        );

        let mut r = FakeRunner::new(vec![changed(false)]);
        collapse_pane(&mut r, &cfg(Side::Right), "w1:p3");
        assert_eq!(
            r.calls,
            ["pane resize --direction right --amount 0.18 --pane w1:p3"]
        );
    }

    #[test]
    fn expand_pane_applies_exactly_the_given_count_in_the_inverse_direction() {
        let mut r = FakeRunner::new((0..3).map(|_| Ok(String::new())).collect());
        expand_pane(&mut r, &cfg(Side::Left), "w1:p3", 3);
        assert_eq!(
            r.calls,
            vec!["pane resize --direction right --amount 0.18 --pane w1:p3"; 3]
        );

        let mut r = FakeRunner::new((0..2).map(|_| Ok(String::new())).collect());
        expand_pane(&mut r, &cfg(Side::Right), "w1:p3", 2);
        assert_eq!(
            r.calls,
            vec!["pane resize --direction left --amount 0.18 --pane w1:p3"; 2]
        );
    }

    #[test]
    fn expand_pane_zero_steps_calls_herdr_nothing() {
        let mut r = FakeRunner::new(vec![]);
        expand_pane(&mut r, &cfg(Side::Left), "w1:p3", 0);
        assert!(r.calls.is_empty());
    }

    #[test]
    fn expand_pane_stops_early_on_error() {
        let mut r = FakeRunner::new(vec![Ok(String::new()), Err(anyhow::anyhow!("boom"))]);
        // Asked for 5 but only 2 responses queued; FakeRunner returns Ok("")
        // once responses run out, so scope the assertion to what we scripted.
        expand_pane(&mut r, &cfg(Side::Left), "w1:p3", 2);
        assert_eq!(r.calls.len(), 2, "stops as soon as a resize call errors");
    }

    fn pane(id: &str) -> Value {
        serde_json::json!({"type": "pane", "pane_id": id})
    }

    fn split(direction: &str, ratio: f64, first: Value, second: Value) -> Value {
        serde_json::json!({"type": "split", "direction": direction, "ratio": ratio,
            "first": first, "second": second})
    }

    /// Width of `pane_id` under herdr's `round(width * ratio)` model, after
    /// applying `plan` — the check every plan_fit test cares about.
    fn widths_after(root: &Value, plan: &[(Vec<bool>, f64)], area: u64) -> Vec<(String, u64)> {
        fn walk(
            node: &Value,
            path: &mut Vec<bool>,
            plan: &[(Vec<bool>, f64)],
            w: u64,
            out: &mut Vec<(String, u64)>,
        ) {
            if node["type"] == "pane" {
                out.push((node["pane_id"].as_str().unwrap().into(), w));
                return;
            }
            let ratio = plan
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| node["ratio"].as_f64().unwrap());
            let (a, b) = if node["direction"] == "right" {
                let first = (w as f64 * ratio).round() as u64;
                (first, w - first)
            } else {
                (w, w)
            };
            path.push(false);
            walk(&node["first"], path, plan, a, out);
            path.pop();
            path.push(true);
            walk(&node["second"], path, plan, b, out);
            path.pop();
        }
        let mut out = Vec::new();
        walk(root, &mut Vec::new(), plan, area, &mut out);
        out
    }

    #[test]
    fn target_width_is_the_share_capped_at_max_width() {
        assert_eq!(target_width(&cfg(Side::Left), 332), 46); // 60 → capped
        assert_eq!(target_width(&cfg(Side::Left), 200), 36); // 0.18 × 200
    }

    /// A sidebar docked into a fresh tab: one root split, sidebar first.
    #[test]
    fn plan_fit_sizes_a_root_level_sidebar() {
        let root = split("right", 0.32, pane("sb"), pane("work"));
        let plan = plan_fit(&root, "sb", 46, 332).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].0, Vec::<bool>::new());
        assert_eq!(
            widths_after(&root, &plan, 332),
            [("sb".into(), 46), ("work".into(), 286)]
        );
    }

    /// The live shape that came back 22 cols wide: re-docking split the
    /// tab's first pane, nesting the sidebar beside it. The fit widens the
    /// sidebar, keeps its neighbor's width, and takes the columns from the
    /// far side of the root split.
    #[test]
    fn plan_fit_keeps_a_nested_sidebars_neighbor_width() {
        let root = split(
            "right",
            0.20786516,
            split("right", 0.32, pane("sb"), pane("p7")),
            split("right", 0.16906475, pane("p8"), pane("p1A")),
        );
        let before = widths_after(&root, &[], 332);
        assert_eq!(before[0], ("sb".into(), 22));
        let plan = plan_fit(&root, "sb", 46, 332).unwrap();
        let after = widths_after(&root, &plan, 332);
        assert_eq!(after[0], ("sb".into(), 46));
        assert_eq!(
            after[1], before[1],
            "the sidebar's neighbor keeps its width"
        );
        assert_eq!(after.iter().map(|(_, w)| w).sum::<u64>(), 332);
    }

    /// A sidebar on the SECOND side of a split, inside a stacked (down)
    /// split: stacked splits pass width through untouched.
    #[test]
    fn plan_fit_handles_second_side_and_stacked_splits() {
        let root = split(
            "right",
            0.6,
            pane("work"),
            split("down", 0.5, pane("sb"), pane("below")),
        );
        let plan = plan_fit(&root, "sb", 46, 300).unwrap();
        assert_eq!(plan.len(), 1, "only the side-by-side split changes");
        let after = widths_after(&root, &plan, 300);
        assert_eq!(
            after,
            [
                ("work".into(), 254),
                ("sb".into(), 46),
                ("below".into(), 46)
            ]
        );
    }

    #[test]
    fn plan_fit_never_squeezes_the_work_side_below_its_floor() {
        let root = split("right", 0.5, pane("sb"), pane("work"));
        let plan = plan_fit(&root, "sb", 46, 40).unwrap();
        let after = widths_after(&root, &plan, 40);
        assert_eq!(after[1], ("work".into(), MIN_OTHER_WIDTH));
    }

    #[test]
    fn plan_fit_declines_without_a_side_by_side_split() {
        assert!(plan_fit(&pane("sb"), "sb", 46, 332).is_none());
        let stacked = split("down", 0.5, pane("sb"), pane("work"));
        assert!(plan_fit(&stacked, "sb", 46, 332).is_none());
        let root = split("right", 0.5, pane("a"), pane("b"));
        assert!(plan_fit(&root, "missing", 46, 332).is_none());
    }

    /// When herdr's layout API answers, docking sets exact ratios instead of
    /// falling back to the delta-resize clamp.
    #[test]
    fn auto_dock_fits_width_through_the_layout_api() {
        let list = r#"{"id":"x","result":{"panes":[
            {"pane_id":"w1:p9","tab_id":"w1:t9","terminal_title_stripped":"vim"}]}}"#;
        let opened = r#"{"id":"y","result":{"pane_id":"w1:p10"}}"#;
        let layout = r#"{"result":{"layout":{"tab_id":"w1:t9","area":{"width":332},"panes":[
            {"pane_id":"w1:p10","rect":{"width":106}},
            {"pane_id":"w1:p9","rect":{"width":226}}]}}}"#;
        let mut runner = FakeRunner::new(vec![
            Ok(list.into()),
            Ok(opened.into()),
            Err(anyhow::anyhow!("no neighbor")),
            Ok(String::new()), // resize
            Ok(layout.into()),
        ]);
        let mut herdr = FakeHerdr {
            layout: Some(split("right", 0.32, pane("w1:p10"), pane("w1:p9"))),
            ..FakeHerdr::default()
        };
        auto_dock_for_tab(&mut runner, &mut herdr, &cfg(Side::Left), "w1:t9").unwrap();
        assert_eq!(runner.calls.last().unwrap(), "pane layout --pane w1:p10");
        assert_eq!(
            herdr.log.borrow().as_slice(),
            ["set_split_ratio w1:t9 [] 0.1393"]
        );
    }
}
