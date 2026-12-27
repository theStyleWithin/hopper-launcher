<p align="center"><img src="docs/images/logo.png" alt="Hopper Launcher: a bunny ear and a red H, with the name hopperlauncher underneath" width="420"></p>

# Hopper Launcher

The GameHopper launchpad: a small, lightweight launcher that gathers the GameHopper apps in
one place. It runs on Linux and Windows, and there is an Android test build. It launches the apps
you have installed, downloads them from their GitHub releases when you don't, and tells you when an
update is available.

> [!WARNING]
> **Tested on Linux only, for now.** The developer has tested these apps on Linux only. On Linux,
> every app launches as it should (earlier launch problems are fixed in version 0.1.2 and later, so use
> the [latest release](../../releases/latest)). The Windows and Android versions exist but have **not** been tested by the
> developer and may have bugs.
>
> **Download at your own risk.** If you are unsure, run it in a virtual machine first.
>
> **Scan before you run.** Check every download with [VirusTotal](https://www.virustotal.com) before
> you open it, and stay safe. Windows may also show a SmartScreen warning, because the installer is
> not signed.

## What it looks like

![The launcher's main window: six app tiles, each with a version dropdown and a button. HopCast has an update waiting, so its button reads Update with Launch anyway beside it.](docs/images/launcher-main.png)

*The main window. Each app has a tile with a dropdown of the builds that suit your device and one button. Here HopCast has a newer release, so its button reads **Update**, with **Launch anyway** beside it. Anti-Social is up to date, and sudo make art has an update the user chose to skip. Drag the dots on a tile to put the apps in your own order.*

![The first-run screen asking how to treat apps you already have: auto-detect, choose myself, or keep in place, with one existing copy found.](docs/images/first-run.png)

*On first run the launcher asks whether you already have some of the apps. Your own files are never moved or deleted.*

![The Before you install panel with four short notes.](docs/images/before-you-install.png)

*Below the tiles, a short "Before you install" panel.*

![The launcher with the Internet Archive backup switched on: a list of archived files beside the app tiles, with filters and a search box.](docs/images/archive-sidebar.png)

*The Internet Archive backup, which is off by default. When it is switched on in Settings, a list of preserved files appears beside the tiles, with filters and a search box. You pick a file yourself, and it is checked and saved to your Downloads folder.*

![The launcher when an app's source is gone: the app that is not installed is replaced by a short message, the installed one keeps Launch, and the corner shows internet and GitHub status.](docs/images/when-an-app-is-gone.png)

*If an app's repository disappears and the app is not installed, its slot shows a short message instead of an install button. An app you have installed always keeps its tile and **Launch** button; it just can't update. The two small indicators in the corner show your internet and GitHub's status.*

![The launcher with a small neon-green download total on each app's tile.](docs/images/download-counts.png)

*Each tile shows how many times that app has been downloaded in total, across every version and every system, taken from GitHub's own public numbers. (These pictures use sample numbers.)*

![The launcher with the user's own picture as the background, dimmed so the solid tiles stay easy to read.](docs/images/custom-background.png)

**Glass icons (optional).** Settings → Look lets you switch to clear glass-bubble icons beside each app. The classic look stays the default.

![Glass icon look: a clear glass bubble in each app's colour beside its name.](docs/images/glass-icons.png)

*Your own picture as the background (Settings, Background). The tiles stay solid so everything stays readable, and Dim and Blur sliders let you choose how much of the picture shows. (This is a sample picture.)*

![The launcher with no internet: the installed apps still show Launch, and the corner says offline.](docs/images/offline.png)

*With no internet, nothing you already have stops working. The corner turns grey and the rest says so plainly.*

![The launcher in the Midnight and Paper (light) themes.](docs/images/themes.png)

*Three themes (Cyberpunk is the default, shown above), plus an accent colour picker. Midnight and Paper are shown here.*

These pictures use sample data. The versions and installs shown are made up for the screenshots.

## Download

### [**Download the latest release**](../../releases/latest)

The current version is **0.5.10** ([direct link](https://github.com/theStyleWithin/hopper-launcher/releases/tag/v0.5.10)).
The big link above always opens the newest release, so it stays current when new versions come out. Older
versions are on the [Releases page](../../releases). On the latest release, scroll to **Assets** and pick
the file for your system:

| System | File | Notes |
|---|---|---|
| Linux (x86_64) | `Hopper-Launcher-<version>-x86_64.AppImage` | Mark it as executable, then run it. If your system has no FUSE, run it with `--appimage-extract-and-run`. |
| Windows (64-bit) | `Hopper-Launcher-Setup-<version>-x64.exe` or `Hopper-Launcher-<version>-windows-x64.zip` | The installer sets it up; the zip is a single program you can run from anywhere. Untested by the developer. |
| Android (64-bit phones and tablets, Android 7+) | `Hopper-Launcher-<version>-android-arm64.apk` | New and never tested on a phone by the developer. Open the file to install; Android asks once to allow installs from your browser or files app. |

Every release also has checksum files: `SHA256SUMS` for Linux, `SHA256SUMS-windows` for Windows and `SHA256SUMS-android` for Android.
To check a download, run `sha256sum -c SHA256SUMS` on Linux, or
`Get-FileHash <file> -Algorithm SHA256` in Windows PowerShell and compare it with the checksum file.
Please also scan the file with [VirusTotal](https://www.virustotal.com) first (see the warning above).

## Apps

| App | What it is |
|---|---|
| Offline Waifu Life (Hopper Games) | An offline gacha sim and card collector |
| Deckpass (Hopper Games) | StreetPass for Steam Deck gamers |
| Alias Maker | Create your own custom terminal commands, with safety rails |
| Anti-Social | Social media where nobody sees your posts |
| HopCast | Bloat-free, easy livestreaming |
| HopTunes | A sleek, minimalist media player |
| HopTunes (Party Watch beta) | An experiment beside the main HopTunes: share part of your library with guests and watch together in step. A separate tile that installs the `v180beta` pre-release; it is not part of the main program |
| sudo make art | Offline, local-only design tool |
| sudo make music | Offline AI music generation |
| Malditorium | Steam ban insurance: opens PC games you already own without the Steam or GOG app running in the background |
| Offline Persona | A simple offline bio of your offline and online digital self |
| Sidequest Mail | Offline email for gamers: a private, offline-first email client that keeps your mail in an encrypted file on your own computer |
| Screech | A fake, offline livestreaming app (a joke): stream to a procedurally generated audience of yes men |
| Desktop College Dorms | Offline AI character creator and chat rooms (early release, v0.1.0) |

All of them are free to use. The launcher itself collects no data and needs no account. Each app's own
page says which systems it supports, and the launcher only shows the builds that suit your device.

## Before you install

- Install anything from gamehopper at your own risk. If you are unsure, try it in a virtual machine first.
- If you have a problem, post it in the repository of the app that is giving you trouble.
- The developer uses Linux and has tested only the Linux versions so far. Windows and Android versions are untested and may have bugs. Windows users are wanted, and your reports help.
- The apps are free. If you enjoy them, a tip of any amount is appreciated (Cash App `$Normand64`), and you can also support the developer's [Locals](https://locals.com/gamehopper). But there is no shame in freeloading.

## How it works

- `apps.json` lists the apps (name, tagline and GitHub repo). It never scans an
  account, so only apps listed there can appear.
- The launcher reads each app's latest GitHub release and shows only the builds
  that suit your device in a dropdown, best one first. Debug builds are ignored.
- Downloads are checked against the release's `SHA256SUMS` file when one is published.
- **Internet Archive backup (off by default).** As a safety net in case a repository, or GitHub itself,
  is ever unavailable, older versions of each app are kept on the developer's Internet Archive page:
  [archive.org/details/@gameh0pper](https://archive.org/details/@gameh0pper). Switch it on in Settings and a
  list appears beside the apps. You choose the file yourself; it is saved to your Downloads folder and
  checked against the archive's checksums (and the developer's `SHA256SUMS` when one is there). The launcher
  only contacts archive.org while this is switched on, and it never switches to it by itself.
- Launched apps run on their own, so closing the launcher never closes them.
- **Your own background.** In Settings, "Choose an image…" lets you use your own PNG, JPEG, WebP or GIF
  picture (under 12 MB, no SVG) behind the apps. A copy is kept inside the launcher, so it keeps working if
  the original is moved or deleted, and nothing is sent anywhere. The tiles stay solid so text stays
  readable; Dim and Blur sliders and a Remove button put you in control. Animated GIFs only move while the
  launcher is idle and in front, and rest on their first frame whenever you use the mouse or keyboard (or
  when Blur is on), so launching apps never competes with the animation. There is an "Animate the GIF"
  switch to turn it off. Desktop for now.
- **The launcher updates itself.** "Check for updates" also looks for a newer Hopper Launcher. If there is
  one, a note appears at the top with an **Update launcher** button. The Linux AppImage replaces itself in
  place (checksum checked first, never half-written) and offers to restart; on Windows it opens the new
  installer; any other copy opens the release page. While a newer launcher is waiting, the button wears a red
  "!" and "New updates ready!" shows above it, so you notice without having to check (the launcher looks by
  itself when it opens and every few hours). Settings → Hopper Launcher also has **Versions and
  rollback…** to go back to an older launcher.
- **Walls.** On wide windows (about 1700 pixels or more) the empty space beside the apps becomes two
  scrollable walls: open **issues** on the left and recent **discussions** on the right, from every app's
  repository and the launcher's own. Each item shows its repository, number, author, age and labels, you can
  filter by repository, and clicking one opens it in your browser (only pages of your own repositories ever
  open). It reads public GitHub pages when you check for updates, keeps the last reading for offline, and
  there is a switch in Settings.

  ![Wide window: issues on the left, the apps in the middle, discussions on the right.](docs/images/walls.png)
- **If GitHub's rate limit is reached.** GitHub only answers so many questions an hour without signing in. When it
  says "enough", a note appears at the top with a live countdown to the moment it resets, the launcher stops
  asking until then (every extra question would be wasted), and everything you have installed keeps
  launching. When the time is up the note says "It's safe to try again" and the launcher rechecks by itself.

  ![A note at the top counting down to the rate limit reset.](docs/images/rate-limit.png)
- **Archive status light.** While the Internet Archive backup is switched on, a third light ("Archive:
  operational / trouble") sits beside the internet and GitHub lights. When it is off the launcher doesn't
  contact archive.org at all, and the light is hidden.
- **Rollback from the Internet Archive, just this once.** If GitHub is rate limiting you when you press ⟲ to
  roll back, the launcher offers the Internet Archive instead: it lists the older versions kept there (with
  dates), checks the file against the archive's checksum, installs it and keeps your settings. It is only for
  that one rollback. No setting is changed, the backup stays switched off if it was, and the next thing the
  launcher does goes back to GitHub. (If the GitHub list fails because of the limit, the same offer appears
  there.)
- **Switching builds.** If an app comes in more than one build (for example an AppImage and an AMD AppImage),
  its dropdown lets you switch to another one. The launcher remembers which kind you chose and keeps updating
  that kind, and an AppImage's own settings folder moves along with the program so the app picks up where you
  left off. (Going back to an older version is the ⟲ button.)
- **Counts button.** "↻ Counts" next to "Check for updates" reads every app's all-time download total from
  GitHub right now, so you can watch the numbers move without checking for updates. If GitHub can't be
  reached, the last numbers stay.
- **Local profiles.** The chip under the status lights opens Profiles: a name and a picture (PNG, JPEG, GIF
  or WebP, under 4 MB) for each, and each profile keeps its own theme, accent colour, icon look and
  background, separate from the others. It is purely for fun: nothing is sent anywhere, nothing is locked,
  and your installed apps are shared by every profile. Up to 12 profiles; an existing background and
  choices move into the first profile ("Player") automatically. Under the profile chip is a small private
  note box (up to 300 characters) for a lyric, a quote or how you feel; it saves as you type, belongs to that
  profile, and only you ever see it.

  ![The profile chip with its private note box underneath.](docs/images/profile-note.png)

  ![Profiles: a list with a picture or initial for each, plus a box to add another.](docs/images/profiles.png)
- **A tile that follows one release.** An app entry can name a single release (a tag) instead of "the latest".
  That is how "HopTunes (Party Watch beta)" sits beside the normal HopTunes tile: it installs the beta
  pre-release in its own folder, so both can be installed together, and it counts only the beta's downloads.
- **Billboard quick links.** The free space at the top of the window holds quick links to pages with nothing to
  download: the HopTunes AI dev toolkit (a guide for making your own HopTunes apps) and the REE Open Source
  License. Each just opens its page in your browser.
- **Two tabs.** The apps are split into **Hopper Games** and **Hopper Tools** (the tabs sit above the tiles).
  Each app in `apps.json` has a `"tab"` (`"games"` or `"tools"`; anything else counts as tools). The launcher
  remembers which tab you were on (per profile), a small number on the other tab shows updates waiting in it,
  and dragging or arrow-key reordering works inside the tab you are looking at.
- **Pre-releases.** GitHub's "latest release" skips anything marked as a pre-release, so an app whose first
  releases are pre-releases would look empty. An entry with `"prerelease": true` follows the newest release,
  pre-releases included (drafts are skipped), and moves to newer ones by itself.
- **Pages.** When a tab's line-up grows, apps can be split into pages: each entry in `apps.json` can carry
  `"page": 2` (1 when missing), and a small pager (Previous, 1, 2 ... Next) appears under the tiles whenever a tab
  has more than one page. The launcher remembers which page you were on, per tab and per profile, and a red dot
  on a page number means an update is waiting there.
- **Rollback.** Every installed app has a small ⟲ button on its tile. It lists every version that app has
  published for your system, and you can install any of them, so you can go back if an update misbehaves.
  Your settings and data are not touched, checksums are still checked, and the launcher stops asking you to
  update until something newer than the latest release appears.
- **Look.** Settings → Look switches between the classic look (the default) and clear glass-bubble icons
  beside each app's name.
- **Download counts.** A small green number on each tile shows how many times that app has been downloaded,
  added up across every version and every system (Linux, Windows and Android all count toward one total). It
  uses GitHub's own public download numbers, so nothing is sent and nobody is identified. Checksum, debug and
  source files are not counted. It is GitHub's figure, so it includes anyone who downloaded by any means, and
  if a release file is ever deleted and re-uploaded its count starts again. The last number is kept for when
  you are offline, and there is a switch in Settings to hide it.
- **Nothing needs the internet to work.** Apps you have installed launch offline, and settings, themes and
  ordering all work. Only installing, updating and browsing the backup need a connection.
- **Status in the corner.** Two small indicators show whether you are online and whether GitHub is working
  (it reads GitHub's own status page, githubstatus.com). On by default; there is a switch in Settings.
- **If an app can no longer be delivered** (its repository is pulled, or GitHub is gone), an app you have
  installed keeps its tile and **Launch** button and simply can't update. An app you have *not* installed is
  replaced by a short message, "I'm sorry, Dave. I can't help you." The launcher is patient about this: a
  repository must be reported missing twice, at least a day apart, or GitHub must be unreachable for a full
  week while your internet works. Being offline, a short outage or a rate limit never removes anything, and
  it all comes back by itself when the source does.
- It only talks to the internet while it is open: GitHub (to read releases), githubstatus.com (for the corner
  status; can be switched off), archive.org (only if you switch the backup on) and, only when GitHub does not
  answer, a bare connection to a public DNS server (nothing is sent) to tell "you are offline" from "GitHub is down".
- How apps are installed: on Linux an AppImage is saved and made runnable; on Windows a zip is unpacked
  and an installer is handed to Windows; on Android the APK is handed to Android's own installer.
- Apps it installs live in `~/.local/share/hopper-launcher/` on Linux and `%APPDATA%\hopper-launcher\`
  on Windows. Updating or uninstalling never touches an app's own settings or data.
- Apps it starts get your system's own settings, not the launcher's. (Earlier versions passed the
  launcher's AppImage settings on, which stopped sudo make music, Alias Maker and HopCast from starting.
  That is fixed in 0.1.2.)
- Already have some of the apps? Settings, "Apps you already have", lets you
  choose: auto-detect, choose myself, or keep in place. Your own files are never
  moved or deleted.
- It checks GitHub for new releases when it opens and every 3 hours while open. When one
  appears, the button becomes Update, with Launch anyway beside it and a choice to skip that version.
- Drag the handle on a tile (or use the arrow keys) to put the apps in your own order.
- Themes: Cyberpunk, Midnight and Paper, plus an accent colour picker.
- Each app has a **Report issue** button in Settings that opens that app's own issues page.
- To use your own list, place an `apps.json` in `~/.config/hopper-launcher/` (Linux) or
  `%APPDATA%\hopper-launcher\` (Windows).

## Building

Requires Rust and the Tauri 2 system dependencies (WebKitGTK 4.1, GTK 3).

```sh
cd src-tauri
cargo test            # run the tests
cargo build --release
```

**Status**
- **Linux:** working, and tested by the developer.
- **Windows:** the installer and zip are built automatically on GitHub and compile cleanly, but have not
  been run or tested by the developer.
- **Android:** a signed APK is built by the release workflow (see `ANDROID.md`). It builds and contains the
  install and launch plugin, but it has never been run on a phone, so expect rough edges.

**Releases.** Pushing a version tag such as `v0.3.0` runs the Release workflow. It runs the tests, builds
the Linux AppImage and the Windows installer and zip, writes the checksum files, and attaches everything
to the release. See `ROADMAP.md` and `DESIGN.md` for the plans and the reasoning behind the design.

## Disclaimer

This project is independent and is not affiliated with, endorsed by, or
sponsored by any other company or product. All product names, logos and
trademarks mentioned anywhere are the property of their respective owners.
The software is provided "as is", without warranty of any kind.

## License

Hopper Launcher is released under the [REE Open Source License, Version 2.0](LICENSE) (`LicenseRef-REE-2.0`).
Read the full terms in the `LICENSE` file; the short version is in its preamble: build things, train on things.
The apps the launcher installs have their own licenses, shown in their own repositories.
