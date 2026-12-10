// PROTOTYPE — throwaway. Three variants of the feedr sidebar as a native Herdr app mod.
//   A  own column (cloned layout "feedr-a")      props {variant:"A"}
//   B  sections inside Herdr's sidebar ("feedr-b") props {variant:"B", part:"feed"|"threads"}
//   C  floating window on the shipped main layout  (mod.open feedr-proto)
// Reads the real feed and `feedr thread list --json`, read-only. Clicks change memory only.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { exec, readTextFile, watchFolder, theme, props, run, home, checking, terminals, agents, nextCommand, closeOverlay } from "herdr";

const VARIANTS = [["A", "Own column", "feedr-a"], ["B", "In Herdr's sidebar", "feedr-b"], ["C", "Floating window", "main"]];
const GROUPS = [["waiting-on-me", "Needs you", "blocked"], ["ready-to-close", "Ready to close", "done"],
  ["waiting-on-others", "Waiting on others", "ansi3"], ["agent-working", "Agent working", "working"], ["parked", "Parked", "dim"]];
const NEXT = { " ": "~", "~": "x", "x": " ", "X": " ", "?": "x" };

function parseFeed(text) {
  const items = []; let section = "";
  for (const line of (text ?? "").split(/\r?\n/)) {
    if (/^# Done\b/.test(line)) break;
    const h = line.match(/^## +(.*)$/); if (h) { section = h[1].trim(); continue; }
    const m = line.match(/^- \[(.)\] (.*)$/);
    if (m) {
      let title = m[2]; const agent = title.match(/@agent\(([^)]*)\)/)?.[1] ?? null; const today = /@today\b/.test(title);
      title = title.replace(/\s*@\w+(\([^)]*\))?/g, "").trim();
      items.push({ state: m[1], title, section, agent, today, body: 0 });
    } else if (/^(  |\t)\S/.test(line) && items.length) items[items.length - 1].body++;
  }
  return items;
}
const age = (iso) => { if (!iso) return ""; const s = (Date.now() - Date.parse(iso)) / 1000;
  return s < 90 ? "now" : s < 3600 ? `${Math.round(s / 60)}m` : s < 86400 ? `${Math.round(s / 3600)}h` : s < 1209600 ? `${Math.round(s / 86400)}d` : `${Math.round(s / 604800)}w`; };

export default class FeedrProto extends View {
  init(_p, cx) {
    const p = props() ?? {};
    this.variant = p.variant ?? "C"; this.part = p.part ?? null; this.overlay = p.overlay ?? null;
    this.items = []; this.threads = []; this.view = "feed"; this.stacked = false; this.at = 0; this.open = null; this.note = "loading…";
    this.h = cx.focus_handle();
    if (checking()) return;
    const dir = `${home()}/Library/Application Support/herdr-feedr`;
    const load = async (cx) => {
      try { this.items = parseFeed(await readTextFile(`${dir}/feed.md`));
        // DEMO: the real feed has no claimed item right now, so fake a claim on the in-progress ones.
        if (!this.items.some(i => i.agent)) this.items.filter(i => i.state === "~").forEach((i, n) => { i.agent = "claude:demo-0198f3ab-" + n; }); } catch (e) { this.note = String(e); }
      try { const r = await exec("feedr", ["thread", "list", "--json"]); this.threads = JSON.parse(r.stdout); this.note = ""; } catch (e) { this.note = "feedr: " + String(e); }
      cx.notify();
    };
    cx.spawn(async (cx) => { await load(cx); for (;;) { await watchFolder(dir); await load(cx); } });
    cx.spawn(async (cx) => { for (;;) { const c = await nextCommand(); if (c === "focus") this.h.focus(); cx.notify(); } });
  }

  // --- behaviour -----------------------------------------------------------
  go(step) {
    const i = VARIANTS.findIndex(v => v[0] === this.variant), next = VARIANTS[(i + step + VARIANTS.length) % VARIANTS.length];
    if (this.overlay) closeOverlay(this.overlay);
    run("layout.switch", { name: next[2] });
    if (next[0] === "C") run("mod.open", { name: "feedr-proto" });
  }
  // DEMO link: a claim carries a session id; nothing on this host maps that to a terminal yet
  // (its own ticket). Here a claimed item is pinned to one of the live terminals by hash.
  link(item) {
    const live = terminals().filter(t => (t.state ?? "live") === "live"); if (!item.agent || !live.length) return null;
    let n = 0; for (const c of item.agent) n = (n * 31 + c.charCodeAt(0)) >>> 0;
    const term = live[n % live.length]; const a = agents().find(a => a.address === term.address);
    return { address: term.address, status: a?.status ?? "idle" };
  }
  rows() { // the keyboard list for the current view
    if (this.view === "feed") { const today = this.items.filter(i => i.today && !/x/i.test(i.state)); return [...today, ...this.items.filter(i => !today.includes(i))]; }
    return GROUPS.flatMap(([k]) => this.threads.filter(t => t.state === k));
  }
  key(e, cx) {
    const rows = this.rows(), k = e.key, cur = rows[this.at];
    if (k === "j" || k === "down") this.at = Math.min(rows.length - 1, this.at + 1);
    else if (k === "k" || k === "up") this.at = Math.max(0, this.at - 1);
    else if (k === "t" || k === "tab") { this.view = this.view === "feed" ? "threads" : "feed"; this.at = 0; this.open = null; }
    else if (k === "space" && cur && this.view === "feed") cur.state = NEXT[cur.state] ?? " ";
    else if (k === "enter" && cur) this.open = this.open === cur ? null : cur;
    else if (k === "g" && cur && this.view === "feed") { const l = this.link(cur); if (l) run("pane.focus", { terminal: l.address }); }
    else if (k === "left") return this.go(-1); else if (k === "right") return this.go(1);
    else if (k === "escape") { if (this.open) this.open = null; else if (this.overlay) return closeOverlay(this.overlay); else run("pane.go", { direction: "right" }); }
    cx.notify();
  }

  // --- pieces --------------------------------------------------------------
  item(t, it, { boxes, section }) {
    const sel = this.h.is_focused() && this.view === "feed" && this.rows()[this.at] === it, done = /x/i.test(it.state), l = this.link(it);
    const mark = boxes
      ? div().flex_none().w(22).text_color(it.state === "?" ? t.blocked : it.state === "~" ? t.working : t.dim).child(`[${it.state}]`)
      : h_flex().flex_none().size(14).mt(2).rounded_full().border(1).border_color(it.state === "?" ? t.blocked : it.state === "~" ? t.working : t.input)
          .items_center().justify_center().text_size(9).when(it.state !== " ", el => el.child(it.state === "~" ? "•" : it.state === "?" ? "?" : "✓"));
    return v_flex().id(`it-${this.items.indexOf(it)}-${this.part}`).when(this.variant === "A" && !it.today, el => el.mx(6)).px(8).py(3).rounded(6).when(sel, el => el.bg(t.selected)).hover(s => s.bg(t.hover)).cursor_pointer()
      .on_click((_e, cx) => { this.h.focus(); this.view = "feed"; this.at = this.rows().indexOf(it); this.open = this.open === it ? null : it; cx.notify(); })
      .child(h_flex().gap(7).items_start()
        .child(mark.id(`ck-${this.items.indexOf(it)}-${this.part}`).on_click((_e, cx) => { it.state = NEXT[it.state] ?? " "; cx.stop_propagation(); cx.notify(); }))
        .child(div().flex_1().min_w(0).when(this.open !== it, el => el.truncate()).text_color(done ? t.dim : t.foreground).child(it.title)))
      .when(section && it.section, el => el.child(div().pl(boxes ? 29 : 21).text_size(11).text_color(t.dim).child(it.section)))
      .when(Boolean(it.agent), el => el.child(h_flex().id(`ag-${this.items.indexOf(it)}-${this.part}`).pl(boxes ? 29 : 21).gap(5).items_center().text_size(11).text_color(t.muted)
        .hover(s => s.text_color(t.foreground)).on_click((_e, cx) => { if (l) run("pane.focus", { terminal: l.address }); cx.stop_propagation(); })
        .child(div().size(6).rounded_full().bg(l ? t[l.status] ?? t.idle : t.unknown))
        .child(div().truncate().child(l ? `${(it.agent ?? "").split(":")[0]} · ${l.status} · ${l.address} (demo link)` : `${(it.agent ?? "").split(":")[0]} · session closed · click to resume`))))
      .when(this.open === it, el => el.child(div().pl(boxes ? 29 : 21).pt(2).text_size(11).text_color(t.dim)
        .child(`${it.body} body lines · ⏎ would open the edit dialog`)));
  }
  today(t, opts) {
    const list = this.items.filter(i => i.today && !/x/i.test(i.state)); if (!list.length) return null;
    // A: a plain group like the others (rows line up); over the cap of three, the label turns red.
    if (this.variant === "A") return v_flex().mx(6).pb(4).border_b(1).border_color(t.border)
      .child(div().px(8).pb(2).text_size(11).font_medium().text_color(list.length > 3 ? t.blocked : t.accent).child(list.length > 3 ? "★ Today · over 3" : "★ Today"))
      .children(list.map(i => this.item(t, i, { ...opts, section: true })));
    return v_flex().mx(6).mb(6).p(4).rounded(8).border(1).border_color(list.length > 3 ? t.blocked : t.border)
      .child(div().px(8).pb(2).text_size(11).font_medium().text_color(t.accent).child("★ Today"))
      .children(list.map(i => this.item(t, i, { ...opts, section: true })));
  }
  feed(t, opts, limit) {
    const rest = this.items.filter(i => !(i.today && !/x/i.test(i.state))), shown = limit ? rest.filter(i => i.state !== " ").concat(rest.filter(i => i.state === " ")).slice(0, limit) : rest;
    const out = []; let last = null;
    for (const i of shown) { if (!limit && i.section !== last) { last = i.section; out.push(div().px(8).pt(8).pb(2).text_size(11).font_medium().text_color(t.dim).child(i.section || "Feed")); } out.push(this.item(t, i, opts)); }
    if (limit && rest.length > limit) out.push(div().px(8).py(3).text_size(11).text_color(t.dim).child(`+ ${rest.length - limit} more`));
    return out;
  }
  thread(t, th, color, { lines }) {
    const sel = this.h.is_focused() && this.view === "threads" && this.rows()[this.at] === th, open = this.open === th;
    const why = th.goal_change_unseen ? "goal changed" : th.reasons?.length ? th.reasons.join(" · ") : th.stale?.length ? "⚠ stale" : th.waiting_on ? `→ ${th.waiting_on}` : th.park_reason ?? "";
    return h_flex().id(`th-${th.id}-${this.part}`).mx(6).gap(8).rounded(6).when(sel, el => el.bg(t.selected)).hover(s => s.bg(t.hover)).cursor_pointer()
      .on_click((_e, cx) => { this.h.focus(); this.view = "threads"; this.at = this.rows().indexOf(th); this.open = open ? null : th; cx.notify(); })
      .child(div().flex_none().w(3).h(lines === 1 && !open ? 14 : 30).rounded(2).bg(color))
      .child(v_flex().flex_1().min_w(0).py(3)
        .child(h_flex().gap(6).child(div().flex_1().min_w(0).when(!open, el => el.truncate()).child(th.goal)).child(div().flex_none().text_size(11).text_color(t.dim).child(age(th.last_report?.at))))
        .when(lines > 1 && Boolean(why) && !open, el => el.child(div().truncate().text_size(11).text_color(t.muted).child(why)))
        .when(open, el => el.children([["Next", th.next], ["Progress", th.progress], ["Waiting on", th.waiting_on], ["Sessions", (th.evidence ?? []).map(e => e.ref).join(", ")]]
          .filter(([, v]) => v).map(([k, v]) => div().text_size(11).text_color(t.muted).child(`${k}: ${v}`)))));
  }
  threadGroups(t, opts, only) {
    return GROUPS.filter(([k]) => !only || only.includes(k)).flatMap(([k, label, c]) => {
      const list = this.threads.filter(x => x.state === k); if (!list.length) return [];
      return [h_flex().px(8).pt(8).pb(2).gap(6).text_size(11).font_medium().text_color(t[c]).child(label).child(div().text_color(t.dim).child(String(list.length))),
        ...list.map(th => this.thread(t, th, t[c], opts))];
    });
  }
  switcher(t) { // not part of the design: the prototype's variant bar
    const v = VARIANTS.find(v => v[0] === this.variant);
    return h_flex().flex_none().m(6).px(4).h(24).rounded(12).bg(t.accent).text_color(t.accent_foreground).text_size(11).items_center().justify_between()
      .child(div().id(`pv-${this.part}`).px(6).cursor_pointer().on_click(() => this.go(-1)).child("‹"))
      .child(div().truncate().child(`PROTOTYPE ${v[0]} · ${v[1]}`))
      .child(div().id(`nx-${this.part}`).px(6).cursor_pointer().on_click(() => this.go(1)).child("›"));
  }
  heading(t, title, count, extra) {
    return h_flex().h(30).flex_none().px(8).mx(this.variant === "A" ? 6 : 8).gap(6).items_center().text_size(11.5).font_medium().text_color(t.dim).child(title)
      .child(div().opacity(0.8).child(String(count))).when(Boolean(extra), el => el.child(div().text_color(t.blocked).child(extra ?? "")));
  }
  root(t) { return v_flex().id(`root-${this.part}`).size_full().text_size(13).text_color(t.foreground).track_focus(this.h).on_key_down((e, cx) => this.key(e, cx)); }
  scroll(id) { return v_flex().id(id).flex_1().min_h(0).overflow_y_scrollbar(); }

  // --- the three variants --------------------------------------------------
  render() {
    const t = theme(), needs = this.threads.filter(x => x.state === "waiting-on-me").length, open = this.items.filter(i => !/x/i.test(i.state)).length;
    if (this.variant === "A") { // the chosen one: own column, app-style rows. Two arrangements to compare: stacked or tabs.
      const btn = (id, glyph, tip, act) => h_flex().id(id).size(26).flex_none().items_center().justify_center().rounded(7).text_color(t.dim)
        .hover(s => s.bg(t.hover).text_color(t.foreground)).cursor_pointer().tooltip(tip).on_click(act).child(svg(`mods/workspace-chrome/${glyph}.svg`).size(15).flex_none());
      const tools = h_flex().flex_none().gap(1)
        .child(btn("a-add", "plus", "New item (a)", () => {}))
        .child(btn("a-arr", "layers", this.stacked ? "Show Feed and Threads as tabs" : "Stack Threads over Feed", (_e, cx) => { this.stacked = !this.stacked; cx.notify(); }))
        .child(btn("a-hide", "panel-right", "Hide feedr (cmd-j)", () => run("layout.hide", { id: "feedr" })));
      const tab = (id, label) => div().id(`tab-${id}`).px(8).py(3).rounded(6).cursor_pointer().when(this.view === id, el => el.bg(t.selected)).text_color(this.view === id ? t.foreground : t.dim)
        .on_click((_e, cx) => { this.view = id; this.at = 0; cx.notify(); }).child(label);
      const top = h_flex().flex_none().h(46).pl(8).pr(6).gap(4).items_center().justify_between().text_size(12);
      const feedList = () => this.scroll("a-feed").child(this.today(t, { boxes: false }) ?? div()).children(this.feed(t, { boxes: false }));
      const body = this.stacked
        ? [top.child(div().px(8).font_medium().text_color(t.dim).text_size(11.5).child("feedr")).child(tools),
           // Threads that need a human sit on top, always in view; the rest of the groups stay one key away (t).
           v_flex().flex_none().max_h(300).min_h(0).child(this.heading(t, "Threads", this.threads.length, needs ? `${needs} need you` : ""))
             .child(v_flex().id("a-th-stack").min_h(0).overflow_y_scrollbar().children(this.threadGroups(t, { lines: 1 }, ["waiting-on-me", "ready-to-close"]))),
           div().flex_none().h(1).mt(6).bg(t.border),
           this.heading(t, "Feed", open), feedList()]
        : [top.child(h_flex().gap(2).child(tab("feed", `Feed ${open}`)).child(tab("threads", `Threads ${this.threads.length}`))
             .when(needs > 0, el => el.child(div().pl(4).text_color(t.blocked).text_size(11).child(`${needs} need you`)))).child(tools),
           this.view === "feed" ? feedList() : this.scroll("a-threads").children(this.threadGroups(t, { lines: 2 }))];
      return this.root(t).bg(t.chrome).children(body)
        .when(Boolean(this.note), el => el.child(div().flex_none().px(10).text_size(10.5).text_color(t.blocked).child(this.note)))
        .child(this.switcher(t));
    }
    if (this.variant === "B") { // app conventions: two more sections under Spaces and Agents, one line per row, round marks
      if (this.part === "threads") return this.root(t).border_t(1).border_color(t.border)
        .child(this.heading(t, "Threads", this.threads.length, needs ? `${needs} need you` : ""))
        .child(this.scroll("b-threads").children(this.threadGroups(t, { lines: 1 }, ["waiting-on-me", "ready-to-close", "waiting-on-others"])))
        .child(this.switcher(t));
      return this.root(t).border_t(1).border_color(t.border)
        .child(this.heading(t, "Feed", open))
        .child(this.scroll("b-feed").child(this.today(t, { boxes: false }) ?? div()).children(this.feed(t, { boxes: false }, 8)));
    }
    // C: no layout change at all. A kept floating window over the shipped main layout: feed left, threads right.
    return this.root(t).p(6).child(h_flex().flex_1().min_h(0).gap(6)
        .child(v_flex().w(300).h_full().flex_none().min_h(0).child(this.heading(t, "Feed", open)).child(this.scroll("c-feed").child(this.today(t, { boxes: false }) ?? div()).children(this.feed(t, { boxes: false }))))
        .child(div().w(1).flex_none().bg(t.border))
        .child(v_flex().flex_1().h_full().min_w(0).min_h(0).child(this.heading(t, "Threads", this.threads.length, needs ? `${needs} need you` : "")).child(this.scroll("c-threads").children(this.threadGroups(t, { lines: 2 })))))
      .child(this.switcher(t));
  }
}
