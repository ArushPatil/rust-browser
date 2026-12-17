# NEXT

Last updated: 2026-12-17 (UTC), round 6 on branch `browser-ui`: hardening, low memory,
crash recovery, Firefox-style privacy, Google search. The browser runs only on the system
webview (Edge's WebView2 on Windows, WebKit on macOS).

## Polish round 2 (Dec 18)

- No white flash: tab views and the interface paint the Windows theme's colour
  (`engine_system::set_dark_theme`, from winit's theme, updated on ThemeChanged) before
  their page draws; `close_tab` shows the next tab before dropping the old one, and
  `show_only` shows before it hides.
- Safari's one-bar layout: `State.compact` (fewer than 2 tabs) makes the interface 52 px
  (`ui::COMPACT_HEIGHT`); the lights and + move into the toolbar. The self-test checks
  the page's top edge with one and two tabs.
- Focus timer (`focus.rs`): menu of lengths or pomodoro, plan kept in `focus.json`
  (the person's choice wins over the policy's default length). Self-test step "the
  Focus timer's menu starts a pomodoro", screenshot 9-focus-menu.
- New icon (`res/icon.ico`, `res/oxide-1024.png`, drawn by a script outside the repo);
  the program is `oxide.exe`.

## Oxide round (2026-12-18): Apple-style interface, YouTube ads, suggestions

Done:
- Name Oxide, copper-oxide blue icon (`res/oxide-1024.png`, `res/icon.ico`).
- One bar at the top: the Windows title bar is gone (`merge_title_bar` subclass); the
  tab strip has Apple's three window buttons, drags the window, double-click maximizes,
  edges resize.
- Interface (`apps/browser/src/ui/chrome.html`), modelled on Safari and Apple's Liquid
  Glass guidance: Safari-style centred tabs with hover close, the address field shows
  only the site name with a lock (or "Not Secure") until clicked, a loading sheen along
  its bottom edge, chevron back/forward. The mode switch is a glass capsule whose thumb
  is moved by a spring (stretches with speed, can be dragged and thrown, arrow keys
  work). Tabs grow in and collapse out. All motion is transform and opacity only,
  driven by sampled springs (`linear()` easings), and the animation loop stops when
  still. Reduced motion, reduced transparency and high contrast are honoured.
- Internal pages (new tab, stopped site, Bank) got the same glass highlight and a spring
  entrance; more room under the mode description.
- YouTube: ad data removed from the player responses and ad boxes hidden
  (`apps/browser/src/youtube.js`). Can't be checked against real ads in CI.
- Address suggestions: bookmarks, history (`history.json` in the data folder) and
  Google's suggestions, with inline completion. `RUST_BROWSER_SUGGEST=0` turns off the
  Google requests.
- Memory: hidden tabs suspend after 30 s and sleep after 20 min (10 s and 10 min under
  6.5 GB); the interface drops to low memory while the window is covered.
- Self-test: new steps for suggestions, YouTube and the mode switch's glass (frame gaps,
  stretch, loop stopping); the memory-hog step also counts the page's own tab stopping.
- Open: on the 1.5 GB run the memory-hog page's tab shows as crashed but the browser's
  crash counter doesn't go up (it probably takes the hidden-window path in
  `Running::recover`); the self-test now checks the tab itself. Worth a look.
- Runs 50157132038 (106583f) and 50159826240 (bf79758): all 27 normal checks and 7
  low-memory checks pass (Bank's
  site check skips when the bank's site doesn't answer the CI machine).
- Arush's measurement, same 3 tabs: Chrome 37 processes 1,739 MB; Brave 21, 1,019 MB;
  this browser 25, 605.5 MB.

## Round 6 (2026-12-17): make it robust, test everything, hand over a build

Done:
- Google is the default search engine (policy `search_engine` can pick Bing or DuckDuckGo).
- Bookmarks (Ctrl+D, star in the address field, tiles on the new tab page), lock or
  "Not secure" in the address field, a page explaining why a site was stopped.
- Window icon, version info in the exe, panic logging, error box, log rotation
  (`browser.previous.log`), `--startup-time`.
- Low memory: `--memory-cap-mb N` caps the browser with a Windows job object. Under 6.5 GB
  usable, hidden tabs suspend after 30 s and sleep after 10 min, and memory is checked
  every second (5 s otherwise). At 90% of the PC's memory or of the cap, a third of the
  background tabs sleep (least used first, every mode but Bank); at 96%, all of them.
  Before a tab opens or wakes, the browser reckons what one more page costs and puts
  enough of the least used tabs to sleep to stay under 85%; a picked tab then waits (1.5 s
  at most) for that memory to actually come back before it wakes, so its page has room.
  A new tab asked for then shows in the tab strip at once, asleep, and loads the same way.
- Engine watchdog (`crates/engine-system/src/hang.rs`): WebView2 calls that wait on
  Edge's browser process are marked; if one waits 20 s, Edge's processes are ended so
  the window unfreezes and the engine restarts with every tab kept. The 1.5 GB self-test
  caught a real freeze like this after a page used up all memory.
- Crash recovery: a crashed page reloads by itself once a minute (not when memory is
  nearly full); a hidden one reopens when picked. If Edge's browser process stops, the
  interface and every shared mode restart with all tabs kept (asleep, reopening when
  picked; a tab whose address wasn't known yet comes back as a new tab); sealed modes
  restart on their own. After three restarts in a minute the
  browser closes with an error; after a second restart, the page showing stays closed.
- Privacy: strict tracking prevention (balanced in Bank unless the policy says),
  tracker parameters stripped from addresses, Global Privacy Control (Sec-GPC header and
  `navigator.globalPrivacyControl`), HTTPS first with an offer of the http version when a
  site has no working https. Policy section `privacy` sets each.
- Wake timing: the self-test times each sleeping tab from the pick to its page fully
  loaded (8 in the normal run, every sleeping one of 41 on 1.5 GB) and fails if slow.
- Self-test: 24 checks (privacy, https-first and Edge-engine-restart added) and a
  `--low-memory` run (7 checks under a 1.5 GB cap). Both run in CI on Windows. A
  self-test watchdog ends a run whose main loop stands still 90 s, or that doesn't close
  30 s after its report, with exit code 3 and the step it was on.
- Open: on the 1.5 GB run, the start tab (tab 1) has no engine info by the end, so it
  can't sleep and comes back as a new tab after an engine restart. It sits on the new tab
  page in that test, so nothing is lost there, but the cause isn't found.

- Name and icon: see the Oxide round above (`%LOCALAPPDATA%\Oxide`; an old
  RustBrowser folder is moved over on first start).

Measured on the GitHub Windows runner (run 50129137758, b8d9745; all 31 checks pass):
- Startup: ready in 0.9 s warm; 7.5 s on a fresh VM's first WebView2 start.
- 20 busy tabs: 1199 MiB; after they sleep 147 MiB; after closing 148 MiB (started 124).
  Idle CPU with 20 busy pages hidden: 1.2% of one core.
- Waking a sleeping tab: median 185 ms, slowest 222 ms (8 tabs).
- Edge's engine killed: interface and page back in 0.75 s with all tabs.
- 1.5 GB budget: 40 heavy tabs (48 MB each) opened with 0 crashes, peak 90% of the
  budget; all 40 sleeping tabs woke at their pages, median 274 ms, slowest 338 ms. A page
  eating all memory was stopped and memory went back to 32%. Engine killed: back in
  0.56 s with all 41 tabs.

Not checked: a real PC's startup and memory, Windows Hello, Bank sites from India
(hdfc.bank.in doesn't answer GitHub's runners), encrypted DNS (not done), extensions in
the policy file.

## Round 5 plan (agreed 2026-12-17)

1. Mode switch with four modes, Bank sealed. **Done (stage 1, below).**
2. Rust traffic check: lookalike and punycode domains, block downgrades to http, Bank's
   allowed list. **Done (stage 2, below).**
3. Bank mode on Windows: hidden from screen capture (SetWindowDisplayAffinity) and
   unlocked with Windows Hello.
4. Signed local activity log in Bank mode; one policy file for every mode's rules.
5. Later, not started: the admin server (web console and log collection, run by the bank).

## Stage 1: modes

Each mode is a "space" in `apps/browser/src/app.rs`: its own engine and tab list. One shows;
the others are hidden and keep running (their pages can still open or close tabs). The
last tab of Focus, Bank or Private closes that mode and goes back to Everyday; the last
Everyday tab closes the window.

- **Everyday**: the interface's WebView2 environment and profile
  (`%LOCALAPPDATA%\Oxide\WebView2`). Ad blocking, tab sleep (30 s suspend, 20 min
  close), SmartScreen, password saving, and extensions: each unpacked extension folder in
  `%LOCALAPPDATA%\Oxide\Extensions` is loaded at start (WebView2's
  AddBrowserExtension; a broken one is logged and skipped).
- **Focus**: shares Everyday's environment and profile on purpose, so you stay signed in
  to work sites, but has its own tabs. Entering Focus starts a 50 minute session
  (`RUST_BROWSER_FOCUS_MINUTES`) that blocks `site_guard::DISTRACTING_SITES` plus
  `RUST_BROWSER_FOCUS_BLOCK`; the toolbar shows minutes left with End/Start. Tabs suspend
  after 30 s and close after 10 min unused. Tabs on the same site get the same colour bar.
  Note: this is the one mode without separate storage; say if Focus should be sealed too.
- **Bank**: its own WebView2 environment in `%LOCALAPPDATA%\Oxide\Sealed\Bank-<pid>`,
  InPrivate (cookies and storage in memory only), no extensions, no password saving or
  autofill, no SmartScreen (the allowed list does that job, and bank addresses don't go to
  Microsoft), background networking off, no tab suspend or close. Only
  `site_guard::BANK_SITES` (every `*.bank.in`, the big Indian banks, NPCI, Razorpay, Paytm,
  PhonePe, BillDesk, PayU, CCAvenue, Cashfree, PayPal, Stripe, Visa, Mastercard, the
  income tax site) plus `RUST_BROWSER_BANK_SITES` open as pages; anything else is stopped
  before it loads and the toolbar offers "Open in Everyday". Only top-level pages are
  checked, so 3-D Secure frames inside a bank page still work (stage 2 adds more). On
  Windows, anything copied while Bank shows is cleared after 30 s, on leaving Bank and on
  quitting (if nothing newer was copied). The folder is deleted when Bank closes; anything
  left (a crash) goes at next start.
- **Private**: like Bank's sealing (own environment in `Sealed\Private-<pid>`, InPrivate,
  deleted on close) but any site, SmartScreen on. Ctrl+Shift+N.
- Ad and tracker blocking runs in every mode.
- macOS: modes work. Bank and Private each keep one in-memory WebKit store shared by
  their tabs (nothing on disk); the clipboard isn't cleared yet. Ad requests are blocked
  by a WebKit content rule list made from the same lists (content-filter's
  `webkit_rules`), compiled once per list version. Gaps: no find bar or print, no tab
  suspend (tabs still sleep), no Global Privacy Control header (WebKit can't add request
  headers; the script signal is there), app unsigned and not notarized.

## Stage 2: traffic check

Every page address in every mode goes through `Rules::check` (apps/browser/src/modes.rs)
before WebView2 loads it; the rules live in `crates/site-guard` (pure Rust, tested).

- **Lookalike sites** (`site_guard::find_lookalike`): names that mix alphabets in one
  label (Latin with Cyrillic, Greek or Armenian), names that read as a protected site once
  lookalike letters, accents, digits and `rn`/`vv` are mapped (`аррӏе.com`, `paypa1.com`,
  `rnicrosoft.com`), one-letter typos of protected names 6 letters or longer
  (`hdfcbnak.com`), a protected brand with a bait word (`kotak-netbanking.com`), and a
  protected domain at the front of another site (`kotak.com.verify-now.in`). Protected
  sites are `BANK_SITES` plus `PROTECTED_SITES` (Google, Microsoft, Apple, Amazon,
  Flipkart, Meta, GitHub, Zerodha, Groww, UIDAI and others). Short names skip the typo
  check because they have real neighbours (kotak and kodak). The page is stopped with a
  notice; outside Bank mode "Open anyway" lets that host through for the rest of the run.
- **https downgrades**: a host seen over https this run and then asked for over plain
  http is stopped (local addresses like a router are left alone), with "Open anyway". A
  bank or protected site asked for over http is quietly loaded over https instead. Bank
  mode opens nothing over plain http. Server redirects go through the same check.
- **Bank's list**: checked after the two above, so a lookalike is named as one even in
  Bank mode, and Bank never offers "Open anyway" or "Open in Everyday" for a lookalike.
- Only page loads (top-level navigations) are checked. Frames inside a page (3-D Secure,
  payment widgets) and the page's own requests aren't, so card payments keep working;
  the ad blocker still filters requests.

## Stage 3: Windows protection for Bank mode

- **Screen capture**: while Bank mode is showing, the window gets
  `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` (`platform::hide_from_capture`), so
  screenshots, the Snipping Tool, screen recorders and screen sharing in Teams, Zoom or
  AnyDesk see nothing there (Windows 10 2004 or later; older Windows falls back to
  `WDA_MONITOR`, which shows black). It goes back to normal when another mode shows.
  WebView2 draws in child windows of the main window, which the setting covers; this
  needs checking on a real PC.
- **Windows Hello**: opening Bank mode asks Windows Hello (face, fingerprint or PIN)
  through `IUserConsentVerifierInterop::RequestVerificationForWindowAsync`
  (`platform::verify_user`). The answer comes back on another thread and wakes the
  window. Bank mode stays unlocked while it is open and for 5 minutes after you switch
  away; after that, or once it closes, it asks again. `RUST_BROWSER_BANK_HELLO`: `ask`
  (default: when Hello isn't set up, Bank opens with a notice), `require` (Bank stays
  shut until Hello is set up), `off`. Stage 4's policy file will carry this setting.
- macOS: Bank asks Touch ID (or the Mac's password) through LocalAuthentication, and
  the window is kept out of capture with `NSWindow.sharingType = none`, which some
  macOS 15 capture tools (ScreenCaptureKit) may ignore. Neither is tested on a real Mac.

## Stage 4: signed Bank activity log and one policy file

- **Activity log** (apps/browser/src/activity.rs): Bank mode writes
  `%LOCALAPPDATA%\Oxide\Logs\bank-activity.log`, one line per event: log opened
  (with the policy file and its SHA-256), unlocked or refused (and how), Bank opened,
  shown (screen capture blocked or not), left, closed and wiped, each page opened or
  stopped (host only, never the full address), clipboard cleared. Each line is
  `<Ed25519 signature> <json>`; the JSON holds the previous line's signature and a running
  number, so an edited, removed or reordered line is caught. The key is made on first use
  and sealed with DPAPI (`bank-log.key`, only this Windows user can unseal it); the public
  key is `bank-log.pub`. If the key can't be unsealed (copied to another PC), a new key
  starts a new log and the old one is kept as `bank-activity.<time>.log`.
  Check it with `oxide.exe --verify-log` (or `--verify-log <file>`). On macOS the key
  is a plain file for now (Keychain later).
- **Policy file** (apps/browser/src/policy.rs, example in `policy.example.json`): the
  first found of `RUST_BROWSER_POLICY`, `%ProgramData%\Oxide\policy.json` (whole
  PC, admin only), `%LOCALAPPDATA%\Oxide\policy.json`. It sets: Everyday's tab
  sleep; Focus on or off, extra blocked sites, minutes; Bank on or off, Windows Hello
  (`ask`/`require`/`off`), unlock minutes, extra sites or `only_these_sites` (a bank can
  limit Bank mode to its own sites), screen-capture hiding, clipboard seconds, the
  activity log; Private on or off; whether warnings offer "Open anyway". Unknown or
  misspelt settings make the file invalid: it is ignored with a notice and the usual
  rules apply. What the file leaves out falls back to the `RUST_BROWSER_*` settings.
  Not in the policy yet: extensions on or off, the lookalike check's protected list.
  The admin server will hand out this file and collect the logs; not started.

### Edge diagnostic data

Every mode starts WebView2 with `--disable-domain-reliability --no-pings`; Bank and Private
add `--disable-background-networking`. What still goes to Microsoft: Windows diagnostic
data at the level set in Windows (WebView2 has no switch of its own; a bank can set it
with the `DiagnosticData` group policy), WebView2 runtime updates through Edge Update, and
SmartScreen address checks in Everyday, Focus and Private.

## Why Servo is gone

Arush tried the Servo build on Windows and found it buggy and heavy on memory and CPU
(handoff/BUGS.md, handoff/QOL.md on `handoff/tests-2026-12-17`). Most of those bugs were
Servo's own: icons drawn as squares (no CSS `mask-image`), SVG errors, no `<video>`, private
memory growing to 7 GB, and only 37% of memory returned after closing tabs (WebView2: 86%).
WebView2 is also what banks and other enterprise sites are tested against, it follows the
machine's certificates and group policies, and Microsoft keeps it patched. So the shell
stays Rust and Edge draws the pages. `apps/spike` and `crates/engine-servo` are deleted;
they are in git history (commit 71aedab and earlier) if ever needed.

## How the browser saves memory and CPU now

- One WebView2 environment for the whole window: the toolbar and every tab share one
  browser process and its GPU, network and renderer processes, instead of each tab
  starting its own. The profile lives in the data folder (`%LOCALAPPDATA%\Oxide\WebView2`).
- A tab you switch away from is hidden and told to use little memory (WebView2's low
  memory target), so its renderer trims caches straight away.
- After 30 seconds hidden it is suspended: its scripts and timers stop and it uses no CPU
  (`RUST_BROWSER_SUSPEND_SECONDS`). Tabs playing audio are left alone. Showing the tab
  resumes it instantly, with the page as it was.
- After 20 minutes unused the tab's page is closed and its processes exit
  (`RUST_BROWSER_SLEEP_MINUTES`, 0 turns it off; 2 minutes when the machine is above 85%
  memory use). The tab stays in the strip, dimmed, and reloads when picked.
- Closing a tab closes its WebView2 controller, so its renderer process exits.
- Minimizing or covering the window hides the page, so nothing is drawn or animated.
- Every 5 minutes the log gets a `Memory:` line with the total private memory and working
  set of the browser and all its WebView2 processes, and the tab count.
- Release build: thin LTO, one codegen unit, symbols stripped, panic=abort. The Windows
  release build opens no console window and logs to `%LOCALAPPDATA%\Oxide\browser.log`.

## What else changed in round 4

- Sign-in pop-ups (Google, Microsoft, bank logins) open as real tabs that keep their link
  to the page that opened them, so `window.opener` works and the login can finish. Closing
  that tab goes back to the tab that opened it.
- A page calling `window.close()` closes its tab.
- Full screen video: the page gets the whole window and the toolbar hides; Esc, switching
  or closing tabs leaves full screen.
- A crashed or hung page shows "Page crashed, press reload" on its tab.
- Right-click menu, Ctrl+F find, printing (Ctrl+P) and downloads are WebView2's own, as
  in Edge. The muda menu from round 3 is gone.
- Ad blocking: unchanged rules (Brave's adblock-rust, EasyList + EasyPrivacy). WebView2
  requests are blocked before they go out; the site's hiding rules now apply as soon as
  the page is parsed (DOMContentLoaded), so ads don't flash in first.
- The filter lists download through the system TLS stack (SChannel on Windows,
  Security.framework on macOS), so a company's own certificates are trusted. This also
  removes aws-lc and the NASM/clang build needs; the browser builds with plain MSVC.
- Searches use Google.
- Removed: the engine button, engine dots, `sites/webview2-sites.txt`, the LLVM step and
  the 15 to 40 minute Servo build. A clean build now takes a few minutes.

## Checked so far

- Linux: `cargo test`, `cargo clippy --all-targets -D warnings`, `cargo fmt` pass.
- Windows target (`x86_64-pc-windows-msvc`), cross-checked from Linux: clippy passes for
  the whole workspace. CI builds and tests on real Windows and macOS.
- Not run yet on a real Windows desktop. Nothing in this round has been seen on screen.

## What to test on Windows (round 5 stages 1 to 4 first)

000. Log and policy: open Bank, visit a bank and a blocked site, close Bank, then run
     `oxide.exe --verify-log` (all lines good). Change a host in
     `%LOCALAPPDATA%\Oxide\Logs\bank-activity.log` and run it again (caught).
     Copy `policy.example.json` to `%LOCALAPPDATA%\Oxide\policy.json` and restart:
     Private is refused, Bank needs Windows Hello and opens only Kotak and Razorpay, and
     lookalike warnings have no "Open anyway".
00. Bank protection: open Bank mode (Windows Hello asks; cancel it and Bank stays shut,
    confirm and it opens). Take a screenshot with Win+Shift+S and share the screen in a
    Teams or Zoom call: Bank's window should be missing or black, other modes normal.
    Switch to Everyday and back within 5 minutes (no prompt), after 5 minutes (prompt).
0. Traffic check: open `hdfcbnak.com` and `kotak-netbanking.com` (stopped, "Open anyway"
   works), `http://www.kotak.com` (loads as https), and in Bank mode `http://` anything.

1. The mode switch: Focus, Bank, Private each open with their own new tab page; the
   Everyday tabs are still there when you switch back.
2. Bank: type youtube.com (stopped, notice, "Open in Everyday" works); open a bank from the
   page; copy text, wait 30 s, paste elsewhere (empty). Close Bank's last tab, then check
   `%LOCALAPPDATA%\Oxide\Sealed` is empty after a few seconds.
3. Private: sign in somewhere, close Private, open it again: signed out.
4. Focus: youtube.com is stopped; End lets it through; two tabs of one site share a colour.
5. Put an unpacked extension (a folder with manifest.json) in
   `%LOCALAPPDATA%\Oxide\Extensions` and restart: it works in Everyday, not in Bank.

## What to test on Windows (round 4)

1. Download `browser-windows` from the latest Actions run on `browser-ui` and run
   `oxide.exe`.
2. Everyday sites, a bank or company sign-in, YouTube full screen, a Google sign-in pop-up.
3. Memory: open 10 tabs, note Task Manager's "Oxide" group (or the `Memory:` log
   lines), close 9, wait a minute, note again. Then leave 10 tabs open for 5 minutes and
   check that background tabs show as suspended in Task Manager's Efficiency column.
4. Idle CPU with a few tabs open and the window minimized: should be near 0%.

## Next steps

1. Fix what the Windows test turns up, then merge `browser-ui` into `main`.
2. Downloads list and history in the toolbar (WebView2 does the downloads already).
3. Settings page instead of environment variables; per-site permissions.
4. Enterprise: read WebView2 policies, an MSI installer, auto-update.

## Step 1 results (Servo vs WebView2, kept for the record)

### Windows results (laptop, release build, one run each)

Memory test, `--release`, default `--settle` (10 s). Files in `spike-results/`.

| engine | one_tab | all_tabs (10) | after_close_settled | returned_fraction |
|---|---|---|---|---|
| servo | 184.1 MiB | 880.6 MiB | 619.8 MiB | 0.37 |
| system (WebView2) | 224.6 MiB | 1075.2 MiB | 347.0 MiB | 0.86 |

- Servo kept about 260 MiB of the roughly 700 MiB the extra tabs used. WebView2 gave back about 86% of its extra memory.
- Single runs. The JSON shows all 10 sites loaded `complete` in both runs. Rerun with `--settle 30` to see whether the Servo figure falls.
- Side-by-side checks (F1/F2): not run yet.

### Windows sites test (Servo) (release, 30 sites)

Results in `spike-results/sites-1797494600.csv` and `.json`; screenshots in `spike-results/screens-1797494600/`; thumbnail sheet `spike-results/contact-sheet.png`.

- Outcome: all 30 reported `complete`, but 7 screenshots timed out (BBC, Guardian, Reuters, CodePen, IKEA India, Reddit, Netflix). `complete` alone does not mean the page worked.
- `looks_right` (suggested from thumbnails, to be checked at full size): yes 16, partly 3 (Amazon India, Flipkart, X), no 4 (Stack Overflow security check, Figma error page, YouTube blank, Spotify blank), blank 7 (no screenshot).

