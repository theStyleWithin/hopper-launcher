const { invoke } = window.__TAURI__.core;

const OS_NAME = { linux: "Linux", windows: "Windows", android: "Android", macos: "macOS" };
const KIND = { appimage: "AppImage", deb: ".deb", rpm: ".rpm", installer: "Installer", msi: "MSI", portable: "Portable", exe: ".exe", zip: "Zip", apk: "APK" };

const $ = (id) => document.getElementById(id);
const root = document.documentElement;
let device = null;
let apps = [];
let settings = null;
let releases = {}; // app id -> { tag, builds, error }
const busy = new Set();
const norm = (v) => (v || "").replace(/^v/i, "");

function say(text, isErr = false) {
  $("msg").textContent = text || "";
  $("msg").className = isErr ? "err" : "";
}

function el(tag, props = {}, ...kids) {
  const e = Object.assign(document.createElement(tag), props);
  kids.forEach((k) => e.append(k));
  return e;
}

function button(label, cls, onclick, disabled = false) {
  return el("button", { className: cls, textContent: label, onclick, disabled, type: "button" });
}

// ---------- device bar ----------

function renderDevice() {
  const os = OS_NAME[device.os] || device.os;
  const bits = [device.arch];
  if (device.ram_gb) bits.push(device.ram_gb + " GB RAM");
  if (device.gpus.length) bits.push(device.gpus.join(" + ") + " graphics");
  $("devname").textContent = "Detected: " + os;
  $("devspec").textContent = bits.join(" · ");
}

// ---------- tabs: Hopper Games and Hopper Tools ----------

const appTab = (a) => (a.tab === "games" ? "games" : "tools");
function currentTab() {
  const saved = store.get("tab");
  if (saved === "games" || saved === "tools") return saved;
  return apps.some((a) => appTab(a) === "games") ? "games" : "tools"; // first time: games, once there are any
}
const appPage = (a) => Math.max(1, Number.isInteger(a.page) ? a.page : 1);
const tabApps = (t = currentTab()) => apps.filter((a) => appTab(a) === t);
const pageCount = (t = currentTab()) => Math.max(1, ...tabApps(t).map(appPage));
function currentPage() {
  const n = parseInt(store.get("page_" + currentTab()) || "1", 10);
  return Math.min(Math.max(1, n || 1), pageCount());
}
const visibleApps = () => tabApps().filter((a) => appPage(a) === currentPage());

function renderPager() {
  const box = $("pager");
  const total = pageCount(), now = currentPage();
  box.hidden = total <= 1;
  if (total <= 1) { box.replaceChildren(); return; }
  const mk = (label, page, extra = {}) => { const b = el("button", { type: "button", textContent: label, ...extra }); b.onclick = () => setPage(page); return b; };
  const kids = [mk("‹ Previous", now - 1, { disabled: now <= 1 })];
  for (let p = 1; p <= total; p++) {
    const b = mk(String(p), p);
    if (p === now) b.setAttribute("aria-current", "page");
    b.setAttribute("aria-label", `Page ${p}`);
    // a red dot on a page you are not looking at when an update is waiting on it
    if (p !== now && tabApps().some((a) => appPage(a) === p && updatePrompt(a))) b.append(el("i", { className: "pdot" }));
    kids.push(b);
  }
  kids.push(mk("Next ›", now + 1, { disabled: now >= total }), el("span", { className: "pinfo", textContent: `Page ${now} of ${total}` }));
  box.replaceChildren(...kids);
}

function setPage(p) {
  store.set("page_" + currentTab(), String(p));
  render();
  window.scrollTo({ top: 0 });
}

function renderTabs() {
  const now = currentTab();
  document.querySelectorAll("#tabs [data-tab]").forEach((b) => {
    const t = b.dataset.tab;
    const on = t === now;
    b.setAttribute("aria-selected", String(on));
    b.tabIndex = on ? 0 : -1;
    // a small number on a tab you are not looking at, so an update waiting in it is never missed
    const waiting = apps.filter((a) => appTab(a) === t && updatePrompt(a)).length;
    const dot = b.querySelector(".tabdot");
    dot.hidden = on || !waiting;
    dot.textContent = waiting ? String(waiting) : "";
    b.title = waiting && !on ? `${waiting} update${waiting > 1 ? "s" : ""} waiting in this tab` : "";
  });
  $("grid").setAttribute("role", "tabpanel");
  $("grid").setAttribute("aria-labelledby", "tab-" + now);
}

function setTab(t) {
  store.set("tab", t);
  render();
  document.getElementById("tab-" + t)?.focus();
}
$("tabs").addEventListener("click", (e) => { const b = e.target.closest("[data-tab]"); if (b) setTab(b.dataset.tab); });
$("tabs").addEventListener("keydown", (e) => {
  if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
  e.preventDefault();
  setTab(currentTab() === "games" ? "tools" : "games");
});

function renderSummary() {
  const shown = visibleApps();
  if (!shown.length || Object.keys(releases).length < apps.length) {
    $("devnote").textContent = "";
    return;
  }
  if (lastNetwork?.internet === "offline") {
    $("devnote").textContent = "Offline · what you already have still works";
    return;
  }
  const n = shown.filter((a) => (releases[a.id]?.builds || []).length || a.installed).length;
  $("devnote").textContent = n + " of " + shown.length + " apps here have a build for this device";
}

// ---------- tiles ----------

/** A newer release exists than the one installed. */
function updateAvailable(app) {
  const latest = releases[app.id]?.tag;
  return !!(app.installed && latest && app.version && norm(latest) !== norm(app.version));
}

/** The user chose to skip exactly this release. A newer one brings the prompt back. */
function updateSkipped(app) {
  const latest = releases[app.id]?.tag;
  return !!(latest && app.ignored_version && norm(app.ignored_version) === norm(latest));
}

/** Show the Update prompt: newer release, and not skipped. */
function updatePrompt(app) {
  return updateAvailable(app) && !updateSkipped(app);
}

// Simple original line symbols, one per app, drawn inside the glass bubble (Look: Glass icons).
const ICON_PATHS = {
  "hop-tunes": '<path d="M9 18V6l10-2v12"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="16.5" cy="16" r="2.5"/>',
  "hopcast": '<circle cx="12" cy="12" r="2"/><path d="M7.8 7.8a6 6 0 0 0 0 8.4M16.2 7.8a6 6 0 0 1 0 8.4M4.9 4.9a10 10 0 0 0 0 14.2M19.1 4.9a10 10 0 0 1 0 14.2"/>',
  "alias-maker": '<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M7 9l3 3-3 3M12 15h5"/>',
  "anti-social": '<circle cx="12" cy="12" r="9"/><path d="M5.6 5.6l12.8 12.8"/>',
  "sudo-make-art": '<path d="M12 3a9 9 0 1 0 0 18c1.5 0 2-1 1.6-2.2-.5-1.3.4-2.3 1.7-2.3H17a4 4 0 0 0 4-4C21 6.6 17 3 12 3z"/><circle cx="7.5" cy="11" r="1"/><circle cx="10.5" cy="7.5" r="1"/><circle cx="15.5" cy="7.5" r="1"/>',
  "sudo-make-music": '<path d="M4 12v0M8 8v8M12 5v14M16 8v8M20 11v2"/>',
};

/** A clear glass bubble holding the app's symbol (or its first letter), tinted with the app's own colour. */
function glassIcon(app) {
  const bubble = el("span", { className: "gico" });
  bubble.setAttribute("aria-hidden", "true");
  const paths = ICON_PATHS[app.id];
  if (paths) {
    bubble.innerHTML = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${paths}</svg>`;
  } else {
    bubble.append(el("b", { textContent: (app.name || "?").trim().charAt(0).toUpperCase() }));
  }
  return bubble;
}

/** In the slot of an app that can no longer be fetched (and is not installed): a short message instead. */
function goneTile(app) {
  const t = el("section", { className: "tile gone off" }, el("p", { textContent: "I'm sorry, Dave. I can't help you." }));
  t.dataset.id = app.id;
  t.title = `${app.name} is no longer available`;
  t.setAttribute("aria-label", `${app.name} is no longer available. I'm sorry, Dave. I can't help you.`);
  return t;
}

// Builds of one app can differ in more than the file type (an AppImage and an AMD AppImage, say). The kind of
// build the user installed is remembered, and updates stay on it.
const variantKey = (name) => String(name || "").toLowerCase().replace(/v?\d+(\.\d+)*/g, "").replace(/[-_.\s]+/g, "-");
const currentBuild = (app) => app.build || (app.path ? app.path.split(/[\\/]/).pop() : "");
const sameBuild = (app, builds) => builds.find((b) => variantKey(b.file) === variantKey(currentBuild(app))) || builds[0];
const buildLabel = (b, all) => KIND[b.kind] + (all.filter((x) => x.kind === b.kind).length > 1 ? `: ${b.file}` : "");

function tile(app) {
  const rel = releases[app.id];
  // Only an app the user does NOT have is replaced. An installed app always keeps its tile and Launch button.
  if (rel?.source === "gone" && !app.installed) return goneTile(app);
  const working = busy.has(app.id);
  const os = OS_NAME[device.os] || device.os;
  const builds = rel?.builds || [];
  const latest = rel?.tag;
  const prompt = updatePrompt(app);
  const skipped = updateAvailable(app) && updateSkipped(app);
  const inPlace = settings?.existing_mode === "in_place";
  const untested = (app.untested_on || []).includes(device.os) ? " · untested" : "";

  const t = el("section", { className: "tile" });
  t.dataset.id = app.id;
  if (app.accent) t.style.setProperty("--a", app.accent);

  const grip = el("button", { className: "grip", type: "button", title: "Drag to move, or use the arrow keys" });
  grip.setAttribute("aria-label", `Move ${app.name}. Drag it, or press the arrow keys.`);
  const glass = look === "glass";
  const top = el("div", { className: "top" }, grip, ...(glass ? [glassIcon(app)] : []), el("div", { className: "titles" }, el("h2", { textContent: app.name, title: app.name }), el("div", { className: "tag", textContent: app.tagline, title: app.tagline })));
  if (app.installed) {
    const word = app.adopted ? "Forget" : "Uninstall";
    // In the glass look the label is a compact cross (so full names still fit); the words are still there for hover and screen readers.
    const x = button(glass ? "✕" : word, "x", () => uninstall(app), working);
    if (glass) { x.title = word; x.setAttribute("aria-label", `${word} ${app.name}`); }
    const hist = button("⟲", "x", () => openRollback(app), working);
    hist.title = "Versions and rollback: go back to an older version";
    hist.setAttribute("aria-label", `Versions and rollback for ${app.name}`);
    if (app.release_tag) top.append(x); else top.append(hist, x);
  }

  const sel = el("select");
  sel.setAttribute("aria-label", "Version");
  const btns = el("div", { className: "btns" });

  if (app.installed) {
    const mine = app.adopted ? "Your copy" : "Installed";
    const ver = app.version ? ` · ${app.version}` : "";
    const getUpdate = () => (app.adopted && inPlace
      ? invoke("open_repo", { id: app.id }).catch((e) => say(String(e), true))
      : update(app, sameBuild(app, builds).file));
    const canUpdate = !!builds.length || (app.adopted && inPlace);
    if (prompt && canUpdate) {
      // A new release: the main button becomes Update, running what is installed stays one click away.
      sel.add(new Option(`Update available · ${latest}`, "update"));
      const same = builds.length ? sameBuild(app, builds) : null;
      builds.filter((b) => b !== same).forEach((b) => sel.add(new Option(`Update and switch to ${buildLabel(b, builds)}`, "switch:" + b.file)));
      sel.add(new Option(`Skip ${latest} (stop asking)`, "skip"));
      sel.onchange = async () => {
        if (sel.value.startsWith("switch:")) {
          const file = sel.value.slice(7);
          sel.value = "update";
          if (confirm(`Update ${app.name} to ${latest} and switch to ${buildLabel(builds.find((b) => b.file === file), builds)}? Its settings and data are kept.`)) await update(app, file);
          return;
        }
        if (sel.value !== "skip") return;
        try { await invoke("skip_update", { id: app.id, tag: latest }); say(`Skipped ${latest}. You will be asked again when a newer release appears.`); }
        catch (e) { say(String(e), true); }
        await loadApps();
      };
      sel.disabled = working;
      btns.append(button(working ? "Updating…" : app.adopted && inPlace ? "Get update" : "Update", "go", getUpdate, working));
      btns.append(button("Launch anyway", "go alt", () => launch(app), working));
    } else if (skipped && canUpdate) {
      // The user already said no to this release: Launch stays the main button, and they can change their mind.
      sel.add(new Option(`${mine}${ver} (skipped ${latest})`, "keep"));
      sel.add(new Option(`Update to ${latest}`, "update"));
      builds.filter((b) => b !== sameBuild(app, builds)).forEach((b) => sel.add(new Option(`Update and switch to ${buildLabel(b, builds)}`, "switch:" + b.file)));
      sel.onchange = () => {
        if (sel.value === "update") getUpdate();
        else if (sel.value.startsWith("switch:")) { const f = sel.value.slice(7); sel.value = "keep"; if (confirm(`Update ${app.name} to ${latest} and switch to ${buildLabel(builds.find((b) => b.file === f), builds)}? Its settings and data are kept.`)) update(app, f); }
      };
      sel.disabled = working;
      btns.append(button("Launch", "go", () => launch(app), working));
    } else {
      // If the source is gone or failing, say so quietly: the app still launches, it just cannot update.
      const noUpdates = rel && (rel.source === "gone" || rel.source === "trouble");
      const label = noUpdates ? `${app.version || mine} · can't update` : mine + ver;
      sel.add(new Option(prompt ? `Update available · ${latest}` : label, "keep"));
      if (noUpdates) sel.title = "This app's source is not available right now, so it can't be updated. It still launches.";
      sel.disabled = true;
      // Several builds of the very version that is installed: offer to switch between them.
      const here = currentBuild(app);
      if (!noUpdates && !app.adopted && !prompt && builds.length > 1 && latest === app.version) {
        const now = builds.find((b) => b.file === here) || sameBuild(app, builds);
        sel.options[0].text = `${label} · ${buildLabel(now, builds)}`;
        builds.filter((b) => b !== now).forEach((b) => sel.add(new Option(`Switch to ${buildLabel(b, builds)}`, "switch:" + b.file)));
        sel.disabled = working;
        sel.title = "Switch this app to a different build. Its settings and data are kept.";
        sel.onchange = async () => {
          if (!sel.value.startsWith("switch:")) return;
          const file = sel.value.slice(7);
          sel.value = "keep";
          if (confirm(`Switch ${app.name} to ${buildLabel(builds.find((b) => b.file === file), builds)}? Its settings and data are kept.`)) await install(app, file, app.version);
        };
      }
      btns.append(button("Launch", "go", () => launch(app), working));
    }
  } else if (builds.length) {
    builds.forEach((b, i) => sel.add(new Option((i === 0 ? "Recommended: " : "") + KIND[b.kind] + untested, b.file)));
    sel.disabled = working;
    btns.append(button(working ? "Installing…" : "Install", "go", () => install(app, sel.value), working));
  } else {
    t.classList.add("off");
    const limited = rel?.error === "Rate limit reached";
    const why = rel?.source === "offline" ? "You're offline" : rel?.source === "trouble" ? "Can't reach GitHub right now" : limited ? "Waiting for GitHub (see top)" : rel?.error;
    sel.add(new Option(why ? why : rel ? `No ${os} build yet` : "Checking GitHub…"));
    sel.disabled = true;
    btns.append(button(rel ? "Unavailable" : "Please wait", "go", null, true));
  }

  t.append(top, el("div", { className: "row" }, sel, btns));
  const c = counts[app.id];
  if (settings?.show_downloads && c) {
    // One exact total per app: every version and every system (Linux, Windows, Android ...) added together.
    const n = c.downloads.toLocaleString();
    const chip = el("span", { className: "dl", textContent: "▼ " + n });
    chip.title = `Downloaded ${n} times in total, across every version and system, according to GitHub.` + (c.at ? ` Read ${new Date(c.at * 1000).toLocaleString()}.` : "");
    chip.setAttribute("aria-label", `${n} downloads in total`);
    t.append(chip);
  }
  return t;
}

function render() {
  if (dragging) return; // never rebuild the tiles under the user's pointer
  const shown = visibleApps();
  const kids = shown.map(tile);
  if (!shown.length) {
    const games = currentTab() === "games";
    kids.push(el("div", { className: "tabempty" },
      el("b", { textContent: games ? "The first Hopper game is on its way" : "No tools here yet" }),
      el("span", { textContent: games ? "When it is ready it will show up in this tab." : "Apps that belong here will show up in this tab." })));
  }
  $("grid").replaceChildren(...kids);
  renderTabs();
  renderPager();
  renderSummary();
  syncStatsButton();
}

// ---------- actions ----------

async function loadApps() {
  apps = await invoke("list_apps");
  render();
}

async function install(app, file, tag = null, fromArchive = false) {
  busy.add(app.id);
  say(`Downloading ${app.name}${tag ? " " + tag : ""}${fromArchive ? " from the Internet Archive" : ""}…`);
  render();
  try {
    const r = fromArchive ? await invoke("install_from_archive", { id: app.id, file }) : await invoke("install_app", { id: app.id, file, tag });
    const via = fromArchive ? " from the Internet Archive (one time; the launcher is back on GitHub)" : "";
    if (r.handed_off) say(`${app.name} ${r.tag}: opened its installer. Finish the setup there.`);
    else say(`${app.name} ${r.tag} installed${via}` + (r.verified ? " (checksum verified)" : " (no checksum was published)"));
  } catch (e) {
    say(String(e), true);
  } finally {
    busy.delete(app.id);
    await loadApps();
  }
}

async function update(app, file) {
  if (app.adopted && !confirm(`You are using your own copy of ${app.name}:\n${app.path}\n\nDownload the new version into the launcher's folder and switch to it? Your file stays where it is.`)) return;
  await install(app, file);
}

// ---------- versions and rollback ----------

const versionsDialog = $("versions");
versionsDialog.addEventListener("cancel", (e) => { e.preventDefault(); versionsDialog.close(); });

/** What the versions dialog needs to know about the app (or the launcher itself) it is showing. */
function appVersions(app) {
  return {
    title: `${app.name}: versions`,
    note: "If an update misbehaves, pick an older version to go back to it. Your settings and data are not touched. The launcher won't ask you to update again until something newer than the latest release appears.",
    current: app.version,
    load: () => invoke("list_versions", { id: app.id }),
    busy: () => busy.has(app.id),
    install: (file, tag) => install(app, file, tag),
    name: app.name,
    fallback: app.archive ? () => openVersions(archiveVersions(app)) : null,
  };
}

/** The same list, read from the Internet Archive, for ONE rollback. Nothing is switched on or remembered. */
function archiveVersions(app) {
  return {
    title: `${app.name}: versions (Internet Archive)`,
    note: "This is a one-time use of the Internet Archive for this rollback. No setting is changed: afterwards the launcher goes straight back to GitHub. The file is checked against the archive's checksum, and your settings and data are kept.",
    current: app.version,
    load: () => invoke("archive_versions", { id: app.id }),
    busy: () => busy.has(app.id),
    install: (file) => install(app, file, null, true),
    name: app.name,
    fallback: null,
  };
}

/** The ⟲ button. If GitHub is rate limiting right now, offer the Internet Archive for this one rollback. */
async function openRollback(app) {
  let limit = null;
  try { const s = await invoke("rate_limit_status"); if (s.reset_at) limit = s; } catch (e) {}
  if (!limit || !app.archive) { openVersions(appVersions(app)); return; }
  const mins = Math.max(1, Math.ceil((limit.reset_at - limit.now) / 60));
  const sheet = el("div", { className: "sheet" });
  sheet.append(el("h2", { id: "versions-title", textContent: `${app.name}: roll back` }));
  sheet.append(el("p", { textContent: `GitHub is rate limiting you right now (it resets in about ${mins} minute${mins > 1 ? "s" : ""}), so its list of older versions may not load. If you need to roll back immediately, you can get the older version from the Internet Archive instead. That is for this one rollback only: nothing is switched on, and the launcher goes back to GitHub afterwards.` }));
  sheet.append(el("div", { className: "foot pbtns" },
    button("Wait and use GitHub", "ghost", () => openVersions(appVersions(app))),
    button("Use the Internet Archive this once", "go alt", () => openVersions(archiveVersions(app))),
    button("Cancel", "ghost", () => versionsDialog.close())));
  versionsDialog.replaceChildren(sheet);
  if (!versionsDialog.open) versionsDialog.showModal();
}

/** Lists every published version that has a build for this device, so the user can go back to one. */
async function openVersions(t) {
  const sheet = el("div", { className: "sheet" });
  sheet.append(el("h2", { id: "versions-title", textContent: t.title }));
  sheet.append(el("p", { textContent: t.note }));
  const body = el("div", { className: "vlist" }, el("p", { textContent: "Loading versions…" }));
  sheet.append(body, el("div", { className: "foot" }, button("Close", "ghost", () => versionsDialog.close())));
  versionsDialog.replaceChildren(sheet);
  if (!versionsDialog.open) versionsDialog.showModal();
  try {
    const list = await t.load();
    if (!list.length) { body.replaceChildren(el("p", { textContent: "No published versions for this device were found." })); return; }
    body.replaceChildren(...list.map((v) => {
      const here = t.current === v.tag;
      const meta = [v.date, v.prerelease ? "pre-release" : null, here ? "installed now" : null].filter(Boolean).join(" · ");
      const pick = el("select");
      pick.setAttribute("aria-label", `Build of ${v.tag}`);
      v.builds.forEach((b, i) => pick.add(new Option((i === 0 ? "Recommended: " : "") + KIND[b.kind], b.file)));
      const go = button(here ? "Reinstall" : "Install this version", "go alt", async () => {
        const msg = here ? `Reinstall ${t.name} ${v.tag}?` : `Switch ${t.name} to ${v.tag}? Your settings and data are kept.`;
        if (!confirm(msg)) return;
        versionsDialog.close();
        await t.install(pick.value, v.tag);
      }, t.busy());
      return el("div", { className: "vrow" },
        el("div", { className: "vname" }, el("b", { textContent: v.tag }), el("span", { textContent: meta })),
        pick, go);
    }));
  } catch (e) {
    body.replaceChildren(el("p", { className: "bgwarn", textContent: String(e) }));
    if (t.fallback && /rate limit/i.test(String(e))) {
      body.append(el("p", { textContent: "GitHub is rate limiting you, but the Internet Archive keeps older versions too. You can use it for this one rollback; nothing is switched on or remembered." }),
        button("Use the Internet Archive this once", "go alt", () => t.fallback()));
    }
  }
}

async function launch(app) {
  try {
    await invoke("launch_app", { id: app.id });
    say(`${app.name} launched. You can close the launcher; the app keeps running on its own.`);
  } catch (e) {
    say(String(e), true);
  }
}

async function uninstall(app) {
  const warn = device.os === "android"
    ? `Remove ${app.name}? Android will ask you to confirm.`
    : app.adopted
    ? `Stop using your copy of ${app.name} in the launcher? Your file is not deleted.`
    : app.folder
      ? `Uninstall ${app.name}? This deletes its program folder, including any settings stored inside it.`
      : `Uninstall ${app.name}? Your settings and data are kept.`;
  if (!confirm(warn)) return;
  try {
    await invoke("uninstall_app", { id: app.id });
    say(app.adopted ? `${app.name} forgotten. Your file was left alone.` : `${app.name} uninstalled`);
  } catch (e) {
    say(String(e), true);
  }
  await loadApps();
  renderSettings();
}

let lastNetwork = null; // what the corner indicator last learned: { internet, github }
const counts = {};       // app id -> { downloads, at }: the last download total GitHub (or the saved copy) gave

function rememberCounts(list) {
  list.forEach((r) => { if (r.downloads != null) counts[r.id] = { downloads: r.downloads, at: r.downloads_at }; });
}

const GH_LABEL = { none: ["ok", "operational"], minor: ["warn", "minor issues"], major: ["bad", "outage"], critical: ["bad", "outage"], maintenance: ["warn", "maintenance"], unknown: ["off", "unknown"] };

/** Look at the internet and GitHub's status. Nothing waits for this and nothing needs it to succeed. */
async function updateStatus() {
  try {
    lastNetwork = await invoke("network_status");
  } catch (e) {
    lastNetwork = null;
  }
  renderStatus();
}

function renderStatus() {
  const box = $("netstatus");
  const n = lastNetwork;
  if (!n || n.internet === "off") { box.hidden = true; return; }
  box.hidden = false;
  const net = $("pill-net"), gh = $("pill-gh");
  const online = n.internet === "online";
  net.className = "pill " + (online ? "ok" : "off");
  net.querySelector("b").textContent = online ? "Internet: online" : "Internet: offline";
  net.title = online ? "Your internet connection works." : "No internet connection. Everything you already have still works.";
  const [tone, word] = GH_LABEL[n.github.indicator] || GH_LABEL.unknown;
  gh.className = "pill " + tone;
  gh.querySelector("b").textContent = "GitHub: " + word;
  gh.title = (n.github.description || "GitHub's status") + " (click to open githubstatus.com)";
  // The Internet Archive, shown only while its backup is switched on (so nothing is contacted otherwise).
  const ia = $("pill-ia");
  const a = n.archive || { indicator: "off" };
  ia.hidden = a.indicator === "off";
  if (!ia.hidden) {
    const tone = a.indicator === "none" ? ["ok", "operational"] : a.indicator === "major" ? ["bad", "trouble"] : ["off", "unknown"];
    ia.className = "pill " + tone[0];
    ia.querySelector("b").textContent = "Archive: " + tone[1];
    ia.title = (a.description || "The Internet Archive") + " (click to open the developer's Internet Archive page)";
  }
}
$("pill-ia").onclick = (e) => { e.preventDefault(); invoke("open_archive_profile").catch((err) => say(String(err), true)); };
$("pill-gh").onclick = (e) => { e.preventDefault(); invoke("open_github_status_page").catch((err) => say(String(err), true)); };
window.addEventListener("online", updateStatus);
window.addEventListener("offline", updateStatus);
setInterval(updateStatus, 5 * 60 * 1000); // a quick look every five minutes while open

const CHECK_EVERY = 3 * 60 * 60 * 1000; // look for new releases every 3 hours while the launcher is open
let lastCheck = Date.now();

async function refresh() {
  lastCheck = Date.now();
  $("refresh").disabled = true;
  releases = {};
  render();
  say("Checking GitHub…");
  updateStatus(); // runs alongside; the tiles do not wait for it
  const selfCheck = checkLauncher(); // the launcher looks for its own update too
  loadWalls(true);                   // and the walls of issues and discussions
  try {
    const found = await invoke("check_releases");
    rememberCounts(found);
    found.forEach((r) => (releases[r.id] = r));
    const updates = apps.filter(updatePrompt).length;
    const failed = Object.values(releases).filter((r) => r.error && r.error !== "No release published yet").length;
    const offline = lastNetwork?.internet === "offline";
    const me = await selfCheck;
    const note = me?.newer ? ` · Hopper Launcher ${me.latest} is available` : "";
    say((offline ? "You're offline. Everything you already have still works." : failed ? "Some apps could not be checked right now." : updates ? `${updates} update${updates > 1 ? "s" : ""} available` : "Everything is up to date") + note, !!failed);
  } catch (e) {
    say(String(e), true);
  } finally {
    $("refresh").disabled = false;
    render();
    checkRate();
  }
}

// ---------- the launcher updating itself ----------

let launcherInfo = null;   // what the last check learned: { current, latest, newer, builds, mode, error }
let launcherVersion = null;
let selfSkipped = null;    // a launcher release the user said "not now" to, for this session
try { window.__TAURI__.app.getVersion().then((v) => { launcherVersion = "v" + v; }).catch(() => {}); } catch (e) {}

async function checkLauncher() {
  try { launcherInfo = await invoke("check_launcher"); } catch (e) { launcherInfo = null; }
  renderSelfNote();
  return launcherInfo;
}

/** The "!" on the button and the words above it stay until the launcher is updated, even if the note is dismissed. */
function renderUpdateHint() {
  const on = !!launcherInfo?.newer;
  $("upd-badge").hidden = !on;
  const label = $("upd-label");
  label.textContent = on ? "New updates ready!" : "\u00a0";
  label.classList.toggle("hint", on);
  const b = $("refresh");
  b.setAttribute("aria-label", on ? `Check for updates. Hopper Launcher ${launcherInfo.latest} is ready to install.` : "Check for updates");
  b.title = on ? `Hopper Launcher ${launcherInfo.latest} is ready. Open Settings → Hopper Launcher to update.` : "";
}

function renderSelfNote() {
  renderUpdateHint();
  const box = $("selfnote");
  const i = launcherInfo;
  if (!i || !i.newer || selfSkipped === i.latest) { box.hidden = true; return; }
  box.hidden = false;
  box.replaceChildren(
    el("span", { textContent: `Hopper Launcher ${i.latest} is available (you have ${i.current}).` }),
    el("div", { className: "pbtns" },
      button(i.mode === "manual" ? "Open release page" : "Update launcher", "go", () => updateLauncher(i)),
      button("Not now", "ghost", () => { selfSkipped = i.latest; renderSelfNote(); })));
}

/** Update to the newest release, picking the right build for how this copy was installed. */
async function updateLauncher(i) {
  if (i.mode === "manual") { invoke("open_launcher_releases").catch((e) => say(String(e), true)); return; }
  const want = i.mode === "appimage" ? (b) => b.kind === "appimage" : (b) => ["installer", "msi"].includes(b.kind);
  const build = i.builds.find(want);
  if (!build) { say("No matching launcher build was found in the latest release.", true); return; }
  if (!confirm(`Update Hopper Launcher to ${i.latest}? Your apps and settings are not touched.`)) return;
  await installLauncher(build.file, null);
}

async function installLauncher(file, tag) {
  say(`Downloading Hopper Launcher${tag ? " " + tag : ""}…`);
  try {
    const r = await invoke("install_launcher", { file, tag: tag || null });
    launcherInfo = null;
    renderSelfNote();
    if (r.restart) {
      if (confirm(`Hopper Launcher ${r.tag} is installed. Restart now to use it? (Apps you launched keep running.)`)) await invoke("restart_launcher");
      else say(`Hopper Launcher ${r.tag} is installed. It starts next time you open the launcher.`);
    } else if (r.handed_off) {
      say(`Hopper Launcher ${r.tag}: its installer opened. Close the launcher and finish the setup there.`);
    }
  } catch (e) {
    say(String(e), true);
  }
}

function launcherVersions() {
  const manual = launcherInfo?.mode === "manual";
  return {
    title: "Hopper Launcher: versions",
    note: manual
      ? "This copy of the launcher can't replace itself, so installing a version here isn't available. Use the release page to download the one you want."
      : "Go back to an older launcher, or reinstall the current one. Your apps, profiles and settings are not touched.",
    current: launcherInfo?.current || launcherVersion,
    load: () => invoke("launcher_versions"),
    busy: () => !!manual,
    install: (file, tag) => installLauncher(file, tag),
    name: "Hopper Launcher",
  };
}

// ---------- GitHub's rate limit: a countdown, then "safe to try again" ----------

const rate = { reset: 0, skew: 0, was: false, done: "", timer: null };

function clock(ms) {
  const t = Math.max(0, Math.ceil(ms / 1000));
  const h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), s = t % 60;
  return h ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}` : `${m}:${String(s).padStart(2, "0")}`;
}

async function checkRate() {
  try {
    const s = await invoke("rate_limit_status");
    rate.skew = s.now * 1000 - Date.now();
    rate.reset = s.reset_at ? s.reset_at * 1000 : 0;
  } catch (e) { /* no news is no limit */ }
  renderRate();
}

function renderRate() {
  const box = $("ratenote");
  const left = rate.reset ? rate.reset - (Date.now() + rate.skew) : 0;
  if (left > 0) {
    if (!rate.was) { rate.was = true; rate.done = ""; }
    box.className = "selfnote ratenote";
    box.hidden = false;
    const when = new Date(rate.reset).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
    box.replaceChildren(
      el("div", { className: "what" },
        el("span", {}, "GitHub's rate limit is reached. It resets in ", el("span", { className: "count", textContent: clock(left) }), ` (about ${when}).`),
        el("small", { textContent: "Updates, download counts and the walls are paused until then. Everything you have installed still launches, and the launcher will check again by itself." })));
    if (!rate.timer) rate.timer = setInterval(renderRate, 1000);
    return;
  }
  if (rate.timer) { clearInterval(rate.timer); rate.timer = null; }
  if (rate.was) {
    // The wait is over: say so, and look again right away.
    rate.was = false;
    rate.reset = 0;
    rate.done = "GitHub's rate limit has reset. It's safe to try again. Checking now…";
    say("GitHub's rate limit has reset. It's safe to try again.");
    refresh().then(() => { rate.done = rate.reset ? "" : "GitHub's rate limit has reset and everything was rechecked. It's safe to try again."; renderRate(); });
  }
  if (rate.done) {
    box.className = "selfnote ratenote ok";
    box.hidden = false;
    box.replaceChildren(
      el("div", { className: "what" }, el("span", { textContent: rate.done })),
      el("div", { className: "pbtns" }, button("Dismiss", "ghost", () => { rate.done = ""; renderRate(); })));
  } else {
    box.hidden = true;
  }
}

// ---------- refreshing the download totals ----------

function syncStatsButton() {
  $("refresh-stats").hidden = !settings?.show_downloads;
}

async function refreshCounts() {
  const b = $("refresh-stats");
  const started = Math.floor(Date.now() / 1000) - 5;
  b.disabled = true;
  say("Reading download totals from GitHub…");
  try {
    const list = await invoke("refresh_downloads");
    list.forEach((r) => { if (r.downloads != null) counts[r.id] = { downloads: r.downloads, at: r.at }; });
    const fresh = list.filter((r) => r.at != null && r.at >= started).length;
    say(fresh ? `Download totals refreshed at ${new Date().toLocaleTimeString()}.` : "Couldn't reach GitHub, so the last numbers are still showing.", !fresh);
  } catch (e) {
    say(String(e), true);
  } finally {
    b.disabled = false;
    render();
    checkRate();
  }
}
$("refresh-stats").onclick = refreshCounts;

// ---------- local profiles ----------

let profiles = { active: "default", profiles: [] };
const avatarUrls = new Map(); // profile id -> picture address
const profilesDialog = $("profiles");
profilesDialog.addEventListener("cancel", (e) => { e.preventDefault(); profilesDialog.close(); });
let editingProfile = null;
let profileMsg = "";

async function loadAvatar(p) {
  if (!p.avatar_mime) return null;
  if (avatarUrls.has(p.id)) return avatarUrls.get(p.id);
  try {
    const bytes = await invoke("read_profile_avatar", { id: p.id });
    const url = URL.createObjectURL(new Blob([bytes], { type: p.avatar_mime }));
    avatarUrls.set(p.id, url);
    return url;
  } catch (e) { return null; }
}
function forgetAvatar(id) {
  const u = avatarUrls.get(id);
  if (u) URL.revokeObjectURL(u);
  avatarUrls.delete(id);
}
/** A round picture, or the first letter of the name until (or unless) a picture is there. */
function avatarEl(p, big = false) {
  const a = el("span", { className: "avatar" + (big ? " big" : ""), textContent: (p.name || "?").trim().charAt(0).toUpperCase() });
  a.setAttribute("aria-hidden", "true");
  if (p.avatar_mime) loadAvatar(p).then((url) => { if (url) { a.textContent = ""; a.append(el("img", { src: url, alt: "" })); } });
  return a;
}

function renderChip() {
  const chip = $("profile-chip");
  const p = profiles.profiles.find((x) => x.id === profiles.active);
  chip.hidden = !p;
  if (!p) return;
  chip.replaceChildren(avatarEl(p), el("span", { textContent: p.name }));
  chip.setAttribute("aria-label", `Profile: ${p.name}. Open profiles.`);
  // The private note under the picture. Never overwrite what is being typed; reload it when the profile changes.
  const box = $("profile-note");
  box.hidden = false;
  if (box.dataset.id !== p.id || document.activeElement !== box) { box.value = p.note || ""; box.dataset.id = p.id; }
}

let noteTimer = null;
$("profile-note").addEventListener("input", (e) => {
  const box = e.target;
  const id = box.dataset.id, text = box.value;
  const mine = profiles.profiles.find((x) => x.id === id);
  if (mine) mine.note = text;
  clearTimeout(noteTimer);
  noteTimer = setTimeout(() => invoke("set_profile_note", { id, text }).catch((err) => say(String(err), true)), 400);
});
// Leaving the window straight after typing still saves it.
addEventListener("blur", () => { const box = $("profile-note"); if (noteTimer && box.dataset.id) { clearTimeout(noteTimer); noteTimer = null; invoke("set_profile_note", { id: box.dataset.id, text: box.value }).catch(() => {}); } });

/** Re-read everything that belongs to the profile now in use. */
async function afterSwitch() {
  applyPrefs();
  settings = await invoke("get_settings");
  await applyWallpaper();
  renderChip();
  render();
  renderWalls();
  if (dialog.open) renderSettings();
}

async function useProfile(id) {
  try {
    profiles = await invoke("switch_profile", { id });
    profileId = profiles.active;
    try { localStorage.setItem("active_profile", profileId); } catch (e) {}
    await afterSwitch();
    renderProfiles();
  } catch (e) { profileMsg = String(e); renderProfiles(); }
}

async function profileAction(fn) {
  try {
    profiles = await fn();
    profileMsg = "";
    if (profiles.active !== profileId) {
      profileId = profiles.active;
      try { localStorage.setItem("active_profile", profileId); } catch (e) {}
      await afterSwitch();
    }
  } catch (e) { profileMsg = String(e); }
  renderChip();
  renderProfiles();
}

function renderProfiles() {
  const sheet = el("div", { className: "sheet" });
  sheet.append(el("h2", { id: "profiles-title", textContent: "Profiles" }));
  sheet.append(el("p", { textContent: "Local profiles are just for you: a name, a picture, and your own theme, accent colour, icon look and background. Nothing is sent anywhere, and your apps are shared by every profile." }));
  if (profileMsg) sheet.append(el("p", { className: "bgwarn", textContent: profileMsg }));
  profiles.profiles.forEach((p) => {
    const row = el("div", { className: "prow" });
    const mine = p.id === profiles.active;
    const name = el("div", { className: "pname" }, el("span", { textContent: p.name }), ...(mine ? [el("small", { textContent: "in use" })] : []));
    const btns = el("div", { className: "pbtns" });
    if (!mine) btns.append(button("Use", "go alt", () => useProfile(p.id)));
    btns.append(button(editingProfile === p.id ? "Done" : "Edit", "ghost", () => { editingProfile = editingProfile === p.id ? null : p.id; profileMsg = ""; renderProfiles(); }));
    row.append(avatarEl(p, true), name, btns);
    if (editingProfile === p.id) {
      const box = el("div", { className: "pedit" });
      const input = el("input", { type: "text", value: p.name, maxLength: 24 });
      input.setAttribute("aria-label", "Profile name");
      const rename = () => profileAction(() => invoke("rename_profile", { id: p.id, name: input.value }));
      input.onkeydown = (e) => { if (e.key === "Enter") rename(); };
      const actions = el("div", { className: "pbtns" },
        button("Save name", "go alt", rename),
        button(p.avatar_mime ? "Change picture…" : "Choose a picture…", "ghost", async () => {
          try {
            const path = await window.__TAURI__.dialog.open({ multiple: false, directory: false, title: "Choose a profile picture", filters: [{ name: "Pictures", extensions: ["png", "jpg", "jpeg", "gif", "webp"] }] });
            if (!path) return;
            forgetAvatar(p.id);
            await profileAction(() => invoke("set_profile_avatar", { id: p.id, path }));
          } catch (e) { profileMsg = String(e); renderProfiles(); }
        }));
      if (p.avatar_mime) actions.append(button("Remove picture", "ghost", () => { forgetAvatar(p.id); return profileAction(() => invoke("clear_profile_avatar", { id: p.id })); }));
      if (profiles.profiles.length > 1) actions.append(button("Delete profile", "ghost", () => {
        if (!confirm(`Delete the profile "${p.name}"? Its picture and background are removed. Your apps are not affected.`)) return;
        forgetAvatar(p.id);
        editingProfile = null;
        return profileAction(() => invoke("delete_profile", { id: p.id }));
      }));
      box.append(input, actions);
      row.append(box);
    }
    sheet.append(row);
  });
  const add = el("div", { className: "padd" });
  const nameBox = el("input", { type: "text", placeholder: "New profile name", maxLength: 24 });
  nameBox.setAttribute("aria-label", "New profile name");
  const create = () => { const n = nameBox.value; nameBox.value = ""; return profileAction(() => invoke("create_profile", { name: n })); };
  nameBox.onkeydown = (e) => { if (e.key === "Enter") create(); };
  add.append(nameBox, button("Add profile", "go alt", create));
  sheet.append(add, el("div", { className: "foot" }, button("Close", "ghost", () => profilesDialog.close())));
  profilesDialog.replaceChildren(sheet);
}

function openProfiles() {
  editingProfile = null;
  profileMsg = "";
  renderProfiles();
  if (!profilesDialog.open) profilesDialog.showModal();
}
$("profile-chip").onclick = openProfiles;

// ---------- the walls: issues and discussions ----------

let walls = { issues: [], discussions: [] };
const wallFilter = { issues: "all", discussions: "all" };
let wallsRead = false; // true once a reading (even a failed one) has come back

function ago(iso) {
  const t = Date.parse(iso);
  if (!t) return "";
  const m = Math.max(0, Math.round((Date.now() - t) / 60000));
  if (m < 1) return "just now";
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} h ago`;
  const d = Math.round(h / 24);
  if (d < 60) return `${d} d ago`;
  return new Date(t).toLocaleDateString();
}

const WALL_KINDS = {
  issues: { box: "wall-issues", title: "Issues", empty: "No open issues. Nice and quiet.", noun: "open" },
  discussions: { box: "wall-discussions", title: "Discussions", empty: "No discussions yet.", noun: "recent" },
};

function renderWall(kind) {
  const meta = WALL_KINDS[kind];
  const box = $(meta.box);
  if (!settings?.show_walls || device?.os === "android") { box.hidden = true; box.replaceChildren(); return; }
  box.hidden = false;
  const list = walls[kind] || [];
  const accentOf = (id) => apps.find((a) => a.id === id)?.accent;
  const pick = wallFilter[kind] !== "all" && list.some((w) => w.id === wallFilter[kind]) ? wallFilter[kind] : "all";
  const shown = list
    .filter((w) => pick === "all" || w.id === pick)
    .flatMap((w) => w.items.map((it) => ({ ...it, repoId: w.id, repoName: w.name })))
    .sort((a, b) => (Date.parse(b.when) || 0) - (Date.parse(a.when) || 0))
    .slice(0, 100);

  const total = list.reduce((n, w) => n + w.items.length, 0);
  const filter = el("select");
  filter.setAttribute("aria-label", `Show ${meta.title.toLowerCase()} from`);
  filter.add(new Option("All repositories", "all"));
  list.forEach((w) => filter.add(new Option(`${w.name} (${w.items.length})`, w.id)));
  filter.value = pick;
  filter.onchange = () => { wallFilter[kind] = filter.value; renderWall(kind); };

  const stale = list.some((w) => w.at != null && !w.fresh);
  const times = list.map((w) => w.at).filter(Boolean);
  const newest = times.length ? Math.max(...times) : null;
  const stamp = el("div", { className: "stamp" + (stale ? " warn" : ""),
    textContent: !wallsRead && !newest ? "Reading GitHub…" : stale ? `Offline: showing what was read ${ago(new Date(newest * 1000).toISOString())}` : newest ? `Read ${ago(new Date(newest * 1000).toISOString())}` : "" });

  const head = el("header", {}, el("h2", { id: meta.box + "-title" }, el("span", { textContent: meta.title }), el("small", { textContent: `${total} ${meta.noun}` })), filter, stamp);

  const body = el("div", { className: "wlist", tabIndex: 0 });
  body.setAttribute("role", "list");
  body.setAttribute("aria-label", `${meta.title} from your repositories`);
  if (!shown.length) {
    const notes = list.filter((w) => w.note && (pick === "all" || w.id === pick)).map((w) => `${w.name}: ${w.note}`);
    body.append(el("div", { className: "wempty", textContent: wallsRead || newest ? meta.empty : "Reading GitHub…" }));
    if (kind === "discussions" && notes.length === list.length && list.length) body.firstChild.textContent = "No discussions to show: they are not turned on for these repositories.";
  }
  shown.forEach((it) => {
    const b = el("button", { type: "button", className: "witem", title: it.title });
    b.setAttribute("role", "listitem");
    const a = accentOf(it.repoId);
    if (a) b.style.setProperty("--a", a);
    const bits = [it.number != null ? `#${it.number}` : null, it.author, ago(it.when), it.comments ? `${it.comments} comment${it.comments > 1 ? "s" : ""}` : null].filter(Boolean).join(" · ");
    b.append(el("span", { className: "chip", textContent: it.repoName }), el("span", { className: "wtitle", textContent: it.title }), el("span", { className: "wmeta", textContent: bits + (it.labels?.length ? " · " + it.labels.slice(0, 2).join(", ") : "") }));
    b.onclick = () => invoke("open_link", { url: it.url }).catch((e) => say(String(e), true));
    body.append(b);
  });
  box.replaceChildren(head, body);
}

function renderWalls() { renderWall("issues"); renderWall("discussions"); }

/** Show what was saved straight away, then (when asked) read GitHub again. */
async function loadWalls(read) {
  if (!settings?.show_walls) { renderWalls(); return; }
  try { walls = await invoke("saved_walls"); } catch (e) {}
  renderWalls();
  if (!read) return;
  try { walls = await invoke("wall_items"); } catch (e) {}
  wallsRead = true;
  renderWalls();
}

$("toolkit").onclick = () => invoke("open_toolkit").catch((e) => say(String(e), true));
$("license").onclick = () => invoke("open_license").catch((e) => say(String(e), true));

// ---------- reordering ----------

let dragging = null;

async function saveOrder() {
  try {
    await invoke("set_app_order", { order: apps.map((a) => a.id) });
    settings = await invoke("get_settings");
  } catch (e) {
    say(String(e), true);
  }
}

/** Moves one app a place earlier (-1) or later (+1), for keyboard users. */
function moveApp(id, delta) {
  const vis = visibleApps();
  const vi = vis.findIndex((a) => a.id === id), vj = vi + delta;
  if (vi < 0 || vj < 0 || vj >= vis.length) return;
  const i = apps.indexOf(vis[vi]), j = apps.indexOf(vis[vj]);
  [apps[i], apps[j]] = [apps[j], apps[i]];
  render();
  $("grid").querySelector(`[data-id="${id}"] .grip`)?.focus();
  saveOrder();
}

$("grid").addEventListener("keydown", (e) => {
  const grip = e.target.closest?.(".grip");
  if (!grip) return;
  const id = grip.closest(".tile").dataset.id;
  if (e.key === "ArrowLeft" || e.key === "ArrowUp") { e.preventDefault(); moveApp(id, -1); }
  else if (e.key === "ArrowRight" || e.key === "ArrowDown") { e.preventDefault(); moveApp(id, 1); }
});

// Pointer events work the same for a mouse and for a finger on a phone.
$("grid").addEventListener("pointerdown", (e) => {
  const grip = e.target.closest(".grip");
  if (!grip || e.button > 0) return;
  e.preventDefault();
  const tile = grip.closest(".tile");
  const grid = $("grid");
  dragging = tile;
  tile.classList.add("dragging");

  const move = (ev) => {
    const edge = 48; // scroll the page when dragging near its top or bottom edge
    if (ev.clientY < edge) window.scrollBy(0, -16);
    else if (ev.clientY > innerHeight - edge) window.scrollBy(0, 16);
    const over = document.elementsFromPoint(ev.clientX, ev.clientY).find((n) => n.classList?.contains("tile") && n !== tile);
    if (!over) return;
    const kids = [...grid.children];
    if (kids.indexOf(tile) < kids.indexOf(over)) over.after(tile);
    else over.before(tile);
  };
  const end = () => {
    document.removeEventListener("pointermove", move);
    document.removeEventListener("pointerup", end);
    document.removeEventListener("pointercancel", end);
    tile.classList.remove("dragging");
    dragging = null;
    // Only the tiles on screen were moved: put them back into the places the visible apps already held.
    const ids = [...grid.children].map((t) => t.dataset.id).filter(Boolean);
    const slots = apps.map((a, i) => (ids.includes(a.id) ? i : -1)).filter((i) => i >= 0);
    const ordered = ids.map((id) => apps.find((a) => a.id === id));
    slots.forEach((slot, k) => { apps[slot] = ordered[k]; });
    saveOrder();
  };
  document.addEventListener("pointermove", move);
  document.addEventListener("pointerup", end);
  document.addEventListener("pointercancel", end);
});

/** Looks for new releases without clearing the screen, and says so when one appears. */
async function quietCheck() {
  if (!device || busy.size || Date.now() - lastCheck < CHECK_EVERY) return;
  lastCheck = Date.now();
  updateStatus();
  checkLauncher();
  loadWalls(true);
  const before = Object.fromEntries(Object.entries(releases).map(([id, r]) => [id, r.tag]));
  try {
    const found = await invoke("check_releases");
    rememberCounts(found);
    found.forEach((r) => {
      if (!r.error || !releases[r.id]?.tag) releases[r.id] = r; // a failed check keeps the last good answer
    });
    const fresh = apps.filter((a) => before[a.id] && releases[a.id]?.tag !== before[a.id] && updatePrompt(a));
    if (fresh.length) say(`New release: ${fresh.map((a) => `${a.name} ${releases[a.id].tag}`).join(", ")}`);
    render();
    checkRate();
  } catch (e) {
    /* offline: try again at the next tick */
  }
}

// ---------- background picture ----------

let wallpaperUrl = null; // what is shown while the window is busy: the finished picture (or, for a GIF, the GIF itself)
let stillUrl = null;     // a GIF's first frame, shown whenever the animation should rest
let wallSource = null;   // the decoded picture, kept so a new blur is quick
let wallBlur = 0;
let blurTimer = null;
let bgMessage = "";      // shown inside Settings, where the user is looking

function setWallpaperLook(dim, blur) {
  root.style.setProperty("--bg-dim", String(dim / 100));
  if (blur !== wallBlur) {
    wallBlur = blur;
    clearTimeout(blurTimer);
    blurTimer = setTimeout(rebuildWallpaper, 120); // while a slider is dragged, only the last value is worked out
  }
}

/** The picture as the browser can draw it (an ImageBitmap, or an <img> where that is not available). */
async function decodePicture(blob) {
  try { if (window.createImageBitmap) return await createImageBitmap(blob); } catch (e) { /* fall through */ }
  const url = URL.createObjectURL(blob);
  try {
    return await new Promise((resolve, reject) => { const i = new Image(); i.onload = () => resolve(i); i.onerror = reject; i.src = url; });
  } finally { URL.revokeObjectURL(url); }
}

/**
 * The picture worked out once, at the size of the screen, with the blur already in it. Scrolling then only moves
 * a small ready-made picture instead of re-scaling a huge one and re-blurring it on every frame.
 * Returns an address for it, or null when the browser cannot do it (the plain picture is used then).
 */
async function paintWallpaper(blur) {
  try {
    const src = wallSource;
    if (!src) return null;
    const sw = src.naturalWidth || src.width, sh = src.naturalHeight || src.height;
    const scale = Math.min(1, Math.min(2560, Math.ceil(innerWidth * Math.min(devicePixelRatio || 1, 2))) / sw);
    const w = Math.max(16, Math.round(sw * scale)), h = Math.max(16, Math.round(sh * scale));
    const out = document.createElement("canvas");
    out.width = w; out.height = h;
    const ctx = out.getContext("2d");
    ctx.imageSmoothingQuality = "high";
    ctx.fillStyle = "#000";
    ctx.fillRect(0, 0, w, h);
    if (blur > 0) {
      // blur by going small and coming back: soft, and costs nothing while scrolling
      const f = 1 + blur * 0.6;
      const small = document.createElement("canvas");
      small.width = Math.max(8, Math.round(w / f)); small.height = Math.max(8, Math.round(h / f));
      const sctx = small.getContext("2d");
      sctx.imageSmoothingQuality = "high";
      sctx.drawImage(src, 0, 0, small.width, small.height);
      ctx.drawImage(small, 0, 0, w, h);
    } else {
      ctx.drawImage(src, 0, 0, w, h);
    }
    const blob = await new Promise((r) => out.toBlob(r, "image/jpeg", 0.88));
    return blob ? URL.createObjectURL(blob) : null;
  } catch (e) { return null; }
}

/** Work the picture out again for the current blur (the slider moved). */
async function rebuildWallpaper() {
  if (!wallSource) return;
  const url = await paintWallpaper(wallBlur);
  if (!url) { $("wallpaper").style.filter = wallBlur > 0 ? `blur(${wallBlur}px)` : "none"; return; }
  $("wallpaper").style.filter = "none";
  const gif = settings?.bg_mime === "image/gif";
  const old = gif ? stillUrl : wallpaperUrl;
  if (gif) stillUrl = url; else wallpaperUrl = url;
  if (old) URL.revokeObjectURL(old);
  updateWallpaperMotion();
}

// An animated background only moves when the launcher is quiet: window in front, nobody touching the mouse or
// keyboard for a few seconds, no blur (blurring moving pictures is the costly part), and the person hasn't asked
// their system for less motion. The moment anything is touched it rests on its first frame, so clicking and
// launching never compete with the animation.
const IDLE_MS = 3000;
let userBusy = false;
let idleTimer = null;
function animationAllowed() {
  return store.get("animate_bg") !== "off" && !userBusy && document.visibilityState === "visible" && document.hasFocus()
    && !(wallBlur > 0) && !matchMedia("(prefers-reduced-motion: reduce)").matches;
}
function updateWallpaperMotion() {
  const layer = $("wallpaper");
  if (!wallpaperUrl) return;
  const src = stillUrl && !animationAllowed() ? stillUrl : wallpaperUrl;
  const css = `url("${src}")`;
  if (layer.style.backgroundImage !== css) layer.style.backgroundImage = css;
}
function touched() {
  if (!stillUrl) return;
  if (!userBusy) { userBusy = true; updateWallpaperMotion(); }
  clearTimeout(idleTimer);
  idleTimer = setTimeout(() => { userBusy = false; updateWallpaperMotion(); }, IDLE_MS);
}
for (const ev of ["pointermove", "pointerdown", "keydown", "wheel"]) addEventListener(ev, touched, { passive: true });
for (const ev of ["focus", "blur"]) addEventListener(ev, updateWallpaperMotion);
document.addEventListener("visibilitychange", updateWallpaperMotion);

/** Show (or remove) the user's own picture behind everything. Desktop only for now. */
async function applyWallpaper() {
  const layer = $("wallpaper");
  if (!settings?.bg_has || device?.os === "android") {
    layer.classList.remove("on");
    layer.style.backgroundImage = "";
    for (const u of [wallpaperUrl, stillUrl]) if (u) URL.revokeObjectURL(u);
    wallpaperUrl = stillUrl = null;
    wallSource?.close?.();
    wallSource = null;
    return;
  }
  try {
    const bytes = await invoke("read_background"); // raw bytes, so even a big picture stays quick
    const blob = new Blob([bytes], { type: settings.bg_mime || "image/png" });
    for (const u of [wallpaperUrl, stillUrl]) if (u) URL.revokeObjectURL(u);
    wallpaperUrl = stillUrl = null;
    wallSource?.close?.();
    wallSource = await decodePicture(blob).catch(() => null);
    wallBlur = settings.bg_blur;
    root.style.setProperty("--bg-dim", String(settings.bg_dim / 100));
    const made = await paintWallpaper(wallBlur);
    layer.style.filter = made || wallBlur === 0 ? "none" : `blur(${wallBlur}px)`;
    if (settings.bg_mime === "image/gif") {
      wallpaperUrl = URL.createObjectURL(blob); // the animation itself, only shown when the window is quiet
      stillUrl = made;
    } else {
      wallpaperUrl = made || URL.createObjectURL(blob);
    }
    updateWallpaperMotion();
    layer.classList.add("on");
  } catch (e) {
    layer.classList.remove("on");
    bgMessage = String(e);
  }
}

async function chooseBackground() {
  const path = await window.__TAURI__.dialog.open({
    multiple: false, directory: false, title: "Choose a background picture",
    filters: [{ name: "Pictures", extensions: ["png", "jpg", "jpeg", "gif", "webp"] }],
  });
  if (!path) return;
  try {
    settings = await invoke("set_background", { path });
    bgMessage = "";
    await applyWallpaper();
  } catch (e) {
    bgMessage = String(e); // for example "That picture is 20 MB. Please choose one under 12 MB."
  }
  renderSettings();
}

async function removeBackground() {
  try { settings = await invoke("clear_background"); bgMessage = ""; } catch (e) { bgMessage = String(e); }
  await applyWallpaper();
  renderSettings();
}

function slider(label, max, value, unit, onLive, onSave) {
  const out = el("span", { textContent: value + unit });
  const input = el("input", { type: "range", min: 0, max, step: 1, value });
  input.setAttribute("aria-label", label);
  input.oninput = () => { out.textContent = input.value + unit; onLive(+input.value); }; // moves live
  input.onchange = () => onSave(+input.value);                                           // saved when let go
  return el("label", { className: "range" }, el("span", { textContent: label }), input, out);
}

// ---------- Internet Archive backup ----------

const archiveState = { items: null, error: null, app: "all", system: "mine", search: "", extras: false, note: "", noteIsError: false };
const archiveSaved = new Set();
let archiveStarted = false;

function fmtSize(bytes) {
  if (!bytes) return "size unknown";
  if (bytes < 1048576) return Math.max(1, Math.round(bytes / 1024)) + " KB";
  if (bytes < 1073741824) return (bytes / 1048576).toFixed(1) + " MB";
  return (bytes / 1073741824).toFixed(2) + " GB";
}
function fmtDate(secs) {
  return secs ? new Date(secs * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" }) : "date unknown";
}

/** Show or hide the sidebar to match the setting. Nothing is fetched while it is off. */
async function applyArchive() {
  const on = !!settings?.archive_enabled;
  $("layout").classList.toggle("with-archive", on);
  $("archive").hidden = !on;
  if (!on) return;
  renderArchive();
  if (!archiveStarted) {
    archiveStarted = true;
    widenForArchive();
    loadArchive();
  }
}
// Switching it off and on again asks the archive afresh.
function resetArchive() { archiveStarted = false; archiveState.items = null; archiveState.error = null; }

/** Make the window wide enough for the list to sit beside the tiles (desktop only). */
async function widenForArchive() {
  if (device?.os === "android" || window.innerWidth >= 1240) return;
  try {
    const { getCurrentWindow } = window.__TAURI__.window;
    const { LogicalSize } = window.__TAURI__.dpi;
    await getCurrentWindow().setSize(new LogicalSize(1320, Math.max(window.innerHeight, 800)));
  } catch (e) { /* the list simply moves below the tiles when the window stays narrow */ }
}

async function loadArchive() {
  archiveState.items = null;
  archiveState.error = null;
  renderArchive();
  try {
    archiveState.items = await invoke("archive_list");
  } catch (e) {
    archiveState.error = friendlyArchive(String(e));
  }
  renderArchive();
}

/** "Could not reach" almost always means the user is offline, and that is not a problem. */
function friendlyArchive(message) {
  return /could not reach/i.test(message) ? "Can't reach the Internet Archive right now (are you offline?). Everything else still works." : message;
}

function archiveVisible(file, item) {
  const s = archiveState;
  if (s.app !== "all" && item.app_id !== s.app) return false;
  if (s.search && !file.name.toLowerCase().includes(s.search.toLowerCase())) return false;
  if (!s.extras && (file.group !== "program" || file.debug)) return false;
  if (s.system === "mine" && file.group === "program" && (file.os !== device.os || (file.arch !== "any" && file.arch !== device.arch))) return false;
  return true;
}

function renderArchive() {
  const box = $("archive");
  if (box.hidden) return;
  const s = archiveState;
  const head = el("div", { className: "head" }, el("h2", { id: "archive-title", textContent: "Internet Archive backup" }));
  const profile = el("a", { href: "#", textContent: "archive.org/details/@gameh0pper" });
  profile.onclick = (e) => { e.preventDefault(); invoke("open_archive_profile").catch((err) => say(String(err), true)); };
  head.append(el("div", { className: "cap" }, document.createTextNode("Older versions, kept as a safety net. Use the tiles first. These backups come from the developer's page on the Internet Archive: "), profile));

  const appSel = el("select"); appSel.setAttribute("aria-label", "App");
  appSel.add(new Option("All apps", "all"));
  (s.items || []).forEach((i) => appSel.add(new Option(i.app_name, i.app_id)));
  appSel.value = s.app;
  appSel.onchange = () => { s.app = appSel.value; renderArchive(); };
  const sysSel = el("select"); sysSel.setAttribute("aria-label", "System");
  sysSel.add(new Option("My system", "mine")); sysSel.add(new Option("All systems", "all"));
  sysSel.value = s.system;
  sysSel.onchange = () => { s.system = sysSel.value; renderArchive(); };
  const search = el("input", { type: "search", placeholder: "Search file names, e.g. 1.2.0", value: s.search });
  search.setAttribute("aria-label", "Search file names");
  search.oninput = () => {
    s.search = search.value;
    renderArchive();
    // the sidebar was rebuilt, so put the cursor back in the new box, at the end of what was typed
    const again = $("archive").querySelector("input[type=search]");
    if (again) { again.focus(); again.setSelectionRange(again.value.length, again.value.length); }
  };
  const extras = el("input", { type: "checkbox", checked: s.extras });
  extras.onchange = () => { s.extras = extras.checked; renderArchive(); };
  const filters = el("div", { className: "filters" }, el("div", { className: "two" }, appSel, sysSel), search,
    el("label", { className: "opt" }, extras, document.createTextNode("Also show debug, source and packaging files")));

  const refresh = button("Refresh", "", () => loadArchive());
  const list = el("div", { className: "list" });
  let shown = 0, total = 0;
  if (s.items === null && !s.error) {
    list.append(el("div", { className: "note", textContent: "Asking the Internet Archive…" }));
  } else if (s.error) {
    list.append(el("div", { className: "note", textContent: friendlyArchive(s.error) }));
  } else {
    s.items.forEach((item) => {
      total += item.files.length;
      if (s.app !== "all" && item.app_id !== s.app) return;
      const files = item.files.filter((f) => archiveVisible(f, item));
      shown += files.length;
      list.append(el("div", { className: "grp" }, document.createTextNode(item.app_name), el("span", { textContent: item.error ? "" : `${files.length} file${files.length === 1 ? "" : "s"}` })));
      if (item.error) list.append(el("div", { className: "note", textContent: friendlyArchive(item.error) }));
      else if (!files.length) list.append(el("div", { className: "note", textContent: item.files.length ? "Nothing matches these filters." : "No files uploaded yet." }));
      files.forEach((f) => list.append(archiveRow(item, f)));
    });
  }
  const count = el("div", { className: "count" }, el("span", { textContent: s.items ? `Showing ${shown} of ${total} files · newest first` : "" }), refresh);
  const status = el("div", { className: "status", textContent: s.note, hidden: !s.note });
  if (s.noteIsError) status.style.color = "var(--warn)";
  const foot = el("div", { className: "foot", textContent: "Downloads go to your Downloads folder and are checked against the archive's checksums." });
  box.replaceChildren(head, filters, count, status, list, foot);
}

function archiveRow(item, f) {
  const row = el("div", { className: "arow" });
  const name = el("b", { textContent: f.name, title: f.name });
  const bits = [f.version ? "v" + f.version : null, f.kind, fmtSize(f.size), fmtDate(f.mtime)].filter(Boolean);
  const meta = el("small", { textContent: bits.join(" · "), title: bits.join(" · ") });
  const btn = el("button", { type: "button", textContent: archiveSaved.has(f.name) ? "Saved ✓" : "Download" });
  btn.dataset.file = f.name;
  btn.onclick = () => archiveDownload(item, f, btn);
  row.append(name, meta, btn);
  return row;
}

/** Shows the result right in the sidebar, where the user is looking. */
function archiveNote(text, isErr = false) {
  archiveState.note = text;
  archiveState.noteIsError = isErr;
  const status = $("archive").querySelector(".status");
  if (status) { status.textContent = text; status.hidden = false; status.style.color = isErr ? "var(--warn)" : ""; }
  say(text, isErr);
}

async function archiveDownload(item, f, btn) {
  btn.disabled = true;
  btn.textContent = "0%";
  archiveNote(`Downloading ${f.name}…`);
  try {
    const r = await invoke("archive_download", { id: item.app_id, file: f.name });
    archiveSaved.add(f.name);
    const checks = r.verified.length ? "Checked: " + r.verified.join(" and ") + "." : "No checksum was available to check it.";
    archiveNote(r.handed_off ? `${f.name} downloaded. Android's installer opened. ${checks}` : `Saved to ${r.path}. ${checks}`);
    btn.textContent = "Saved ✓";
  } catch (e) {
    archiveNote(String(e), true);
    btn.textContent = "Download";
  } finally {
    btn.disabled = false;
  }
}

// Progress arrives as events while a file downloads.
try {
  window.__TAURI__.event.listen("archive-progress", (e) => {
    const { file, done, total } = e.payload;
    const btn = [...document.querySelectorAll("#archive .arow button")].find((b) => b.dataset.file === file);
    if (btn && total) btn.textContent = Math.min(100, Math.floor((done / total) * 100)) + "%";
  });
} catch (e) { /* no progress numbers; the download still works */ }

// ---------- settings ----------

const MODES = [
  ["auto", "Auto-detect", "Look in the usual folders for apps you already have, and ask before using each one."],
  ["manual", "Choose myself", "Never search. Point the launcher at each app you already have, one by one."],
  ["in_place", "Keep in place", "Use apps you already have right where they are. The launcher never downloads its own copy of them, so you update those yourself."],
];
let found = null; // null = not scanned yet
let welcome = false;

const dialog = $("settings");
const pickFile = (title) => window.__TAURI__.dialog.open({ multiple: false, directory: false, title });
const pickFolder = (title) => window.__TAURI__.dialog.open({ multiple: false, directory: true, title });

function openSettings(isWelcome = false) {
  welcome = isWelcome;
  found = null;
  renderSettings();
  if (!dialog.open) dialog.showModal();
  if (settings.scanning) scan();
}

async function closeSettings() {
  dialog.close();
  if (welcome) {
    welcome = false;
    await invoke("finish_first_run");
  }
}

async function scan() {
  found = null;
  renderSettings();
  try {
    found = await invoke("scan_existing");
  } catch (e) {
    say(String(e), true);
    found = [];
  }
  renderSettings();
}

async function adopt(id, path) {
  try {
    await invoke("adopt_app", { id, path });
    say("Using your copy. It stays where it is.");
  } catch (e) {
    say(String(e), true);
  }
  await loadApps();
  if (found) found = found.filter((c) => c.app_id !== id);
  renderSettings();
}

async function choose(app) {
  const path = await pickFile(`Choose your existing copy of ${app.name}`);
  if (path) await adopt(app.id, path);
}

async function setMode(mode, searchFolders) {
  settings = await invoke("set_existing_mode", { mode, searchFolders });
  found = null;
  render();
  renderSettings();
  if (settings.scanning) scan();
}

function renderSettings() {
  if (!settings) return;
  const sheet = el("div", { className: "sheet" });
  sheet.append(el("h2", { id: "settings-title", textContent: welcome ? "Do you already have some of these apps?" : "Settings" }));
  const phone = device.os === "android";
  if (!phone) sheet.append(el("p", { textContent: "If you installed any of these apps before using the launcher, choose how it should treat them. Your files are never moved or deleted." }));
  if (phone) sheet.append(el("p", { textContent: "On Android, apps you install here are managed by Android itself, so there is nothing to set up." }));
  if (!phone) sheet.append(el("h3", { textContent: "Apps you already have" }));
  if (!phone) MODES.forEach(([value, title, desc]) => {
    const radio = el("input", { type: "radio", name: "mode", value, checked: settings.existing_mode === value });
    radio.onchange = () => setMode(value, settings.search_folders);
    sheet.append(el("label", { className: "choice" }, radio, el("b", { textContent: title }), el("span", { textContent: desc })));
  });
  if (!phone && settings.existing_mode === "in_place") {
    const box = el("input", { type: "checkbox", checked: settings.search_folders });
    box.onchange = () => setMode("in_place", box.checked);
    sheet.append(el("label", { className: "sub" }, box, document.createTextNode("Also search the usual folders for them")));
  }

  if (!phone && settings.scanning) {
    sheet.append(el("h3", { textContent: "Found on this computer" }));
    const rows = el("div", { className: "rows" });
    if (found === null) rows.append(el("div", {}, el("span", { className: "empty", textContent: "Searching…" })));
    else if (!found.length) rows.append(el("div", {}, el("span", { className: "empty", textContent: "Nothing new found. Apps you have elsewhere can be added below." })));
    else found.forEach((c) => rows.append(el("div", {},
      el("div", { className: "main" }, el("b", { textContent: c.app_name + (c.version ? " " + c.version : "") }), el("small", { textContent: c.path })),
      el("div", { className: "acts" }, button("Use this", "go", () => adopt(c.app_id, c.path))))));
    sheet.append(rows);

    sheet.append(el("h3", { textContent: "Folders searched" }));
    const fr = el("div", { className: "rows" });
    settings.folders.forEach((f) => fr.append(el("div", {},
      el("div", { className: "main" }, el("small", { textContent: f.path + (f.exists ? "" : "  (not found)") })),
      el("div", { className: "acts" }, f.custom ? button("Remove", "ghost", async () => { settings = await invoke("remove_scan_folder", { path: f.path }); scan(); }) : el("span")))));
    fr.append(el("div", {}, el("span", { className: "empty", textContent: "Keep your apps somewhere else?" }),
      el("div", { className: "acts" }, button("Add folder…", "ghost", async () => {
        const dir = await pickFolder("Add a folder to search");
        if (dir) { settings = await invoke("add_scan_folder", { path: dir }); scan(); }
      }))));
    sheet.append(fr);
  }

  sheet.append(el("h3", { textContent: "Look" }));
  [["classic", "Classic", "The look it has always had: clean text tiles."],
   ["glass", "Glass icons", "A clear glass bubble icon beside each app's name, tinted with that app's colour."]].forEach(([value, title, text]) => {
    const radio = el("input", { type: "radio", name: "look", value, checked: look === value });
    radio.onchange = () => setLook(value);
    sheet.append(el("label", { className: "choice" }, radio, el("b", { textContent: title }), el("span", { textContent: text })));
  });

  if (!phone) {
    sheet.append(el("h3", { textContent: "Background" }));
    sheet.append(el("p", { textContent: settings.bg_has
      ? "Showing your own picture behind the apps. The tiles stay solid so everything stays easy to read."
      : "No picture chosen, so the plain theme background is used. You can use your own PNG, JPEG, GIF or WebP picture (under 12 MB; GIFs animate). A copy is kept inside the launcher, so it keeps working if the original moves." }));
    const row = el("div", { className: "bgrow" }, button(settings.bg_has ? "Choose a different image…" : "Choose an image…", "ghost", chooseBackground));
    if (settings.bg_has) row.append(button("Remove", "ghost", removeBackground));
    sheet.append(row);
    if (bgMessage) sheet.append(el("p", { className: "bgwarn", textContent: bgMessage }));
    if (settings.bg_has && settings.bg_mime === "image/gif") {
      const anim = el("input", { type: "checkbox", checked: store.get("animate_bg") !== "off" });
      anim.onchange = () => { store.set("animate_bg", anim.checked ? "on" : "off"); updateWallpaperMotion(); };
      sheet.append(el("label", { className: "choice" }, anim, el("b", { textContent: "Animate the GIF" }), el("span", { textContent: "To stay light on your PC it only moves when the launcher is idle and in front, rests on its first frame whenever you move the mouse or type, and stays still when Blur is on." })));
    }
    if (settings.bg_has) {
      const save = async (dim, blur) => { try { settings = await invoke("set_background_look", { dim, blur }); } catch (e) { bgMessage = String(e); } };
      sheet.append(slider("Dim", 90, settings.bg_dim, "%", (v) => setWallpaperLook(v, settings.bg_blur), (v) => save(v, settings.bg_blur)));
      sheet.append(slider("Blur", 20, settings.bg_blur, " px", (v) => setWallpaperLook(settings.bg_dim, v), (v) => save(settings.bg_dim, v).then(updateWallpaperMotion)));
    }
  }

  sheet.append(el("h3", { textContent: "Issues and discussions" }));
  const wallBox = el("input", { type: "checkbox", checked: settings.show_walls });
  wallBox.onchange = async () => {
    try { settings = await invoke("set_show_walls", { enabled: wallBox.checked }); } catch (e) { say(String(e), true); }
    if (settings.show_walls) loadWalls(true); else { walls = { issues: [], discussions: [] }; renderWalls(); }
    renderSettings();
  };
  sheet.append(el("label", { className: "choice" }, wallBox, el("b", { textContent: "Show the issues and discussions walls" }),
    el("span", { textContent: "On wide windows (about 1700 pixels or more) the empty space beside the apps shows open issues on the left and recent discussions on the right, from every repository in the list and the launcher itself. It reads only public GitHub pages, when you check for updates, and keeps the last reading for offline. Clicking an item opens it in your browser." })));

  sheet.append(el("h3", { textContent: "Download counts" }));
  const countBox = el("input", { type: "checkbox", checked: settings.show_downloads });
  countBox.onchange = async () => {
    try { settings = await invoke("set_show_downloads", { enabled: countBox.checked }); } catch (e) { say(String(e), true); }
    if (settings.show_downloads) refresh(); else render();
    renderSettings();
  };
  sheet.append(el("label", { className: "choice" }, countBox, el("b", { textContent: "Show how many times each app has been downloaded" }),
    el("span", { textContent: "On by default. A small green number on each app's tile: the total for that app across every version and system, from GitHub's own public numbers. Nothing is sent and nobody is identified." })));

  sheet.append(el("h3", { textContent: "Status in the corner" }));
  const statusBox = el("input", { type: "checkbox", checked: settings.show_status });
  statusBox.onchange = async () => {
    try { settings = await invoke("set_show_status", { enabled: statusBox.checked }); } catch (e) { say(String(e), true); }
    if (settings.show_status) updateStatus(); else { lastNetwork = null; renderStatus(); }
    renderSettings();
  };
  sheet.append(el("label", { className: "choice" }, statusBox, el("b", { textContent: "Show whether you are online and whether GitHub is working" }),
    el("span", { textContent: "On by default. Two small indicators in the top-right corner. It reads GitHub's own status page (githubstatus.com). Nothing in the launcher needs the internet, so being offline only turns the indicator grey." })));

  sheet.append(el("h3", { textContent: "Internet Archive backup" }));
  const archiveBox = el("input", { type: "checkbox", checked: settings.archive_enabled });
  archiveBox.onchange = async () => {
    try {
      settings = await invoke("set_archive_enabled", { enabled: archiveBox.checked });
    } catch (e) { say(String(e), true); }
    if (!settings.archive_enabled) resetArchive();
    applyArchive();
    renderSettings();
  };
  sheet.append(el("label", { className: "choice" }, archiveBox, el("b", { textContent: "Show the Internet Archive backup" }),
    el("span", { textContent: "Off by default. A safety net of older versions kept on the Internet Archive, in case a repository or GitHub itself is ever unavailable. When it is on, a list appears beside the apps and you pick a file yourself. The launcher only contacts archive.org while it is on." })));

  sheet.append(el("h3", { textContent: "Hopper Launcher" }));
  const cur = launcherInfo?.current || launcherVersion || "this version";
  sheet.append(el("p", { textContent: launcherInfo?.newer ? `You have ${cur}. ${launcherInfo.latest} is available.` : launcherInfo?.latest ? `You have ${cur}, which is the newest.` : `You have ${cur}. "Check for updates" at the top also looks for a new launcher.` }));
  const lrow = el("div", { className: "bgrow" },
    button("Check for a launcher update", "ghost", async () => { await checkLauncher(); renderSettings(); }),
    button("Versions and rollback…", "ghost", () => openVersions(launcherVersions())));
  if (launcherInfo?.newer) lrow.prepend(button(launcherInfo.mode === "manual" ? "Open release page" : "Update launcher", "go alt", () => updateLauncher(launcherInfo)));
  sheet.append(lrow);

  sheet.append(el("h3", { textContent: "Your apps" }));
  if (settings.custom_order) {
    sheet.append(button("Reset the order to alphabetical", "ghost", async () => {
      try {
        await invoke("reset_app_order");
        settings = await invoke("get_settings");
        await loadApps();
      } catch (e) { say(String(e), true); }
      renderSettings();
    }));
  }
  const list = el("div", { className: "rows" });
  apps.forEach((a) => {
    const state = !a.installed ? "Not set up" : a.adopted ? "Your copy" : "Installed by the launcher";
    const acts = el("div", { className: "acts" });
    acts.append(button("Report issue", "ghost", () => invoke("open_issues", { id: a.id }).catch((e) => say(String(e), true))));
    if (a.adopted) acts.append(button("Forget", "ghost", () => uninstall(a)));
    const own = a.installed && !a.adopted;
    if (!phone) {
      const use = button(a.adopted ? "Change…" : "Use an existing install…", "ghost", () => choose(a), own);
      if (own) use.title = "Uninstall the launcher's copy first";
      acts.append(use);
    }
    list.append(el("div", {}, el("div", { className: "main" }, el("b", { textContent: a.name }), el("small", { textContent: a.adopted ? a.path : state })), acts));
  });
  sheet.append(list);

  sheet.append(el("div", { className: "foot" }, button(welcome ? "Continue" : "Done", "go", closeSettings)));
  dialog.replaceChildren(sheet);
}

dialog.addEventListener("cancel", (e) => { e.preventDefault(); closeSettings(); });
$("open-settings").onclick = () => openSettings(false);

// ---------- theme and accent ----------

function lum(hex) {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((v) => (v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}
const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((m, n) => n - m); return (x + 0.05) / (y + 0.05); };
const toHex = (rgb) => "#" + rgb.match(/\d+/g).slice(0, 3).map((n) => (+n).toString(16).padStart(2, "0")).join("");
let profileId = (() => { try { return localStorage.getItem("active_profile") || "default"; } catch (e) { return "default"; } })();
// Each profile keeps its own theme, accent, icon look and animation choice. Choices saved before profiles
// existed belong to the first profile ("default").
const store = {
  key: (k) => `p:${profileId}:${k}`,
  get: (k) => { try { const v = localStorage.getItem(store.key(k)); return v === null && profileId === "default" ? localStorage.getItem(k) : v; } catch (e) { return null; } },
  set: (k, v) => { try { localStorage.setItem(store.key(k), v); if (profileId === "default") localStorage.removeItem(k); } catch (e) {} },
  del: (k) => { try { localStorage.removeItem(store.key(k)); if (profileId === "default") localStorage.removeItem(k); } catch (e) {} },
};

function syncPicker() {
  const v = getComputedStyle(root).getPropertyValue("--accent").trim();
  if (/^#[0-9a-f]{6}$/i.test(v)) $("accent").value = v;
}
function checkContrast() {
  const accent = getComputedStyle(root).getPropertyValue("--accent").trim();
  const bg = toHex(getComputedStyle(document.body).backgroundColor);
  $("hint").textContent = /^#[0-9a-f]{6}$/i.test(accent) && ratio(accent, bg) < 3
    ? "This accent is hard to see on this theme. Try a lighter or darker colour." : "";
}
function setAccent(hex, save) {
  root.style.setProperty("--accent", hex);
  root.style.setProperty("--accent-ink", lum(hex) > 0.4 ? "#00141a" : "#ffffff");
  $("accent").value = hex;
  if (save) store.set("accent", hex);
  checkContrast();
}

$("theme").onchange = (e) => {
  root.dataset.theme = e.target.value;
  store.set("theme", e.target.value);
  if (!store.get("accent")) syncPicker();
  checkContrast();
};
$("accent").oninput = (e) => setAccent(e.target.value, true);
$("reset").onclick = () => {
  root.style.removeProperty("--accent");
  root.style.removeProperty("--accent-ink");
  store.del("accent");
  syncPicker();
  checkContrast();
};
$("refresh").onclick = refresh;

// ---------- look: classic or glass icons ----------

let look = store.get("look") === "glass" ? "glass" : "classic"; // classic stays the default
document.body.dataset.look = look;

function setLook(value) {
  look = value;
  store.set("look", value);
  document.body.dataset.look = value;
  render();
  renderSettings();
}

// ---------- start ----------

function applyPrefs() {
  const t = store.get("theme");
  const theme = t && [...$("theme").options].some((o) => o.value === t) ? t : "cyberpunk";
  root.dataset.theme = theme;
  $("theme").value = theme;
  const a = store.get("accent");
  if (/^#[0-9a-f]{6}$/i.test(a || "")) setAccent(a, false);
  else { root.style.removeProperty("--accent"); root.style.removeProperty("--accent-ink"); syncPicker(); }
  look = store.get("look") === "glass" ? "glass" : "classic"; // classic stays the default
  document.body.dataset.look = look;
  checkContrast();
}
applyPrefs();

document.addEventListener("visibilitychange", () => {
  if (document.hidden) return;
  if (device?.os === "android") loadApps().catch(() => {});
  quietCheck(); // a laptop that slept may have missed a few hours
});
setInterval(quietCheck, 15 * 60 * 1000); // wakes up four times an hour, but only asks GitHub every 3 hours

(async () => {
  try {
    device = await invoke("get_device");
    renderDevice();
    profiles = await invoke("list_profiles");
    if (profiles.active !== profileId) {
      profileId = profiles.active;
      try { localStorage.setItem("active_profile", profileId); } catch (e) {}
      applyPrefs();
    }
    renderChip();
    settings = await invoke("get_settings");
    await loadApps();
    applyArchive();
    loadWalls(false);
    applyWallpaper();
    updateStatus();
    if (settings.first_run && device.os !== "android") openSettings(true);
    await refresh();
  } catch (e) {
    say(String(e), true);
  }
})();
