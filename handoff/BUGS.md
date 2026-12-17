# Rust Browser: bug and performance list (handover)

Date: 2026-12-17. Build: release `browser.exe` from `C:\rb` (branch `browser-ui`), run as pid 23892.
Machine: Windows 11, 16 GB RAM. Other apps running at the same time (Defender ~400 MB, Claude desktop, Explorer, WebView2 processes shared with other apps).
Log: `C:\rb\target\browser-release-run.log` (about 54,000 lines at the end of this pass).

## How this was tested (and what was not)

- Done by hand, through the desktop, on real sites, in one release window with up to 13 tabs:
  - Everyday sites: Wikipedia (Honda Accord, Rust, Servo, Firefox), GitHub (home, login, servo repo), YouTube (logged out, video page), BBC News, DuckDuckGo (web and Images), Reddit r/rust, Amazon.in, Flipkart, Booking.com, Allrecipes, ESPN (redirects to espn.in), Weather.com, Google Maps, NDTV, Hacker News, Stack Overflow, MDN SVG docs, crates.io, docs.rs (tokio), lobste.rs, example.com, amayama.com (Cloudflare challenge, from earlier).
  - Browser controls: New tab (Ctrl+T and the "+" button), Ctrl+L, Ctrl+W, F5, Alt+Left (back), Ctrl+Tab, Tab focus, click into fields.
- Done: memory, threads, handles and CPU sampled with PowerShell at several points, including an idle sample one minute later.
- Done earlier: Chrome comparison with a separate Chrome window (temp profile), same five sites, 60 s settle, then closed.
- Not done yet: the full hour of testing requested (time spent was not measured; an earlier "roughly 45 minutes" estimate was unverified and has been removed). Still missing: sign-up forms, downloads, dark mode, mobile viewport, a long soak (1 h+), zoom, Ctrl+F with a visible text field, dragging, right-click menu, text selection and copy, side-by-side Chrome check for most items.
- No credentials entered, no forms submitted, no sign-in, no purchases. Login popups were closed or left alone.
- Note: earlier, stray keystrokes went into File Explorer and changed its selection (no files were changed). The clipboard holds `https://example.com`.

## Bugs (most important first)

### 1. Icons drawn as blank squares on many pages (most common visible problem)
- Symptom: icons show as a solid colored box with no glyph. Seen on:
  - MDN (SVG docs): the top nav items (HTML, CSS, JavaScript, Web APIs, All, Learn, Tools), the Theme and language selectors, the Filter field, the "(external)" link markers.
  - crates.io: the GitHub-login icon and the search-button icon are white boxes; the stat blocks show grey boxes.
  - Allrecipes: the header search button is an empty orange box (no magnifier); a blank box sits next to "Sweepstakes".
  - Booking.com: the destination, date and guest fields have no pin, calendar or person icons.
- Works on: Google Maps (menu, Saved, Recents, search, directions icons all render), docs.rs (Search, Settings, Help, Summary render), Flipkart (category icons render, Edge engine), Wikipedia, BBC.
- Likely cause (not yet proven): the engine does not support CSS `mask-image`. The log has `Unsupported property declaration: 'mask-image'` 803 times (was 603 earlier). In the built-in browser, the MDN page has 7 elements using `mask-image` with SVG sources, and crates.io has 52 elements using `mask-image` with `data:image/svg+xml` sources. Those are the icons that show as squares. Checking the source of the other icons (Booking, Allrecipes) is still to do.
- Next step: check whether a `mask-image` fix or a Servo patch exists upstream; test a tiny page with one masked icon to confirm.

### 2. Tab strip never shows site icons (favicons)
- Symptom: every tab shows the same small orange or blue dot. Wikipedia, Hacker News (orange Y), crates.io and Stack Overflow all show the dot, not their own icons.
- Evidence: the log has `GET .../favicon.ico` followed by `got 200` for duckduckgo.com, amayama.com, en.wikipedia.org. So the fetch works; the tab does not draw it.
- Likely area: tab UI in `apps/browser` (`ui.rs` / `app.rs`); favicon probably not passed from the engine to the tab.

### 3. SVG parse errors (logs, and some icons)
- Symptom: DuckDuckGo result icons show grey placeholder circles.
- Evidence: 266 log lines `Error when parsing SVG data: ... default namespace ... already defined` (net::image_cache), up from 114. The SVG has a duplicate `xmlns`.
- Not yet confirmed: which icons are missing on screen. Likely overlaps with bug 1.
- Likely area: SVG handling in `net::image_cache` (Servo). Could be a Servo bug to report or patch.

### 4. New tab shows the previous tab's URL, selected (confirmed twice)
- Symptom: the "+" button opened a New tab whose address bar showed the previous tab's URL (`https://www.flipkart.com/`), highlighted. Earlier, Ctrl+T did the same with the DuckDuckGo URL.
- Expected: empty address bar, focused.
- Note: one later Ctrl+T opened a blank New tab with an empty address bar, so it is not every time. Repeat before filing.

### 5. Ctrl+T ignored on some pages (Edge-engine pages, possibly)
- Symptom: Ctrl+T did nothing on Stack Overflow and on Flipkart (the Flipkart login popup had focus). Typed text went nowhere visible. The "+" button and Ctrl+T both worked on Servo pages (Wikipedia, Booking, Maps, NDTV).
- Both failing pages showed the "Edge" engine pill. Two data points only.
- Likely area: keyboard shortcuts are not forwarded from the system WebView2 engine to the shell. Test with more Edge-engine pages (Amazon, YouTube).

### 6. Ctrl+L and address focus unreliable on some pages
- Symptom: on the YouTube page, Ctrl+L and typing did not change the address; Ctrl+A selected the page text instead. Clicking the address bar worked on a second try (the first click was refused because the pointer had moved).
- Likely the same focus problem as bug 5 (page keeps keyboard focus).

### 7. Engine routing is silent
- Symptom: the pill says "Servo" or "Edge" with no explanation. amazon.in, Flipkart, Stack Overflow and YouTube (on one visit) went to Edge; Wikipedia, MDN, crates.io, Booking, Maps, NDTV went to Servo. A tab can switch engines (YouTube was Edge on one visit).
- Expected: a tooltip or a setting that explains the routing, and that a switch keeps the page state.

### 8. Bot-check and tracking query stays in the address bar (Reddit, Booking)
- Symptom: after Reddit's JS challenge, the address bar keeps `?solution=...&js_challenge=1&jsc_token=...`. Booking.com keeps `?chal_t=...&force_referer=...`.
- Expected: clean URL after the challenge, or at least a consistent display.

### 9. Weather.com fails to load
- Symptom: the page redirects to `weather.com/en-IN/...` and shows "This page couldn't load" with a "Sign in to The Weather Company" box. Reload gives the same error; the URL changes to `/today` but still fails.
- Not checked: whether Chrome shows the same page in the same region (may need sign-in). The network log shows ad and tracker requests returning 200/302, so the failure is not a simple network block. Check the log for the page's JS errors.

### 10. Cloudflare verification loop (amayama.com)
- Symptom (earlier runs, still reproducing): "Performing security verification" with a "Verify you are human" checkbox. Each click reloads the challenge and asks again. The address bar keeps the challenge query (`?__cf_chl_...`).
- Evidence: 401 responses from `challenges.cloudflare.com/cdn-cgi/challenge-platform/...`; 403 responses from `amayama.com/en/find?...` and `/en/suggest?...`; one websocket `ResetWithoutClosingHandshake`; cf_clearance lines.
- Known related error: 6 WebGL `InvalidValue` at `script/dom/webgl/webglrenderingcontext.rs:3996`.
- Next step: compare with Chrome on the same page.

### 11. GitHub home: main area stayed blank (earlier, unconfirmed)
- Symptom: header and footer loaded, but the main hero was blank with a loading bar for about 13 s.
- Evidence: images and CSS loaded (`got 200`). Not confirmed as our bug; could be slow JS. Retest with a longer wait.

### 12. YouTube home is empty when logged out (earlier, unconfirmed)
- Symptom: shows "Try searching to get started" and no videos. Compare with Chrome logged out before calling it a bug.

### 13. Find-in-page (Ctrl+F) not checked this pass
- Earlier: no find bar appeared on Wikipedia. Not re-tested.

### 14. BBC doubled-URL font request
- Symptom: BBC requests `https://www.bbc.com/https://static.files.bbci.co.uk/.../Freight_Disp_Light.woff2`, which returns 404. The headline font falls back.
- Likely: a URL resolution bug (absolute URL joined onto the page base).

### 15. Log noise
- 103 `unknown completed load PageSource(...)` warnings (document_loader).
- 3068+ `Unsupported property declaration` warnings from CSS (mask-image 803, text-overflow 261, mask-size 202, -moz-osx-font-smoothing 139, appearance 106, scroll-behavior 98, mask-position 96, mask-repeat 92). Many are harmless, but they hide real errors.
- Invalid media rules (`forced-colors`, `-moz-min-device-pixel-ratio`) also appear: these are CSS warnings, not failures.

### 16. Zoom shortcut not verified
- Test Ctrl+= and Ctrl+- in the browser itself (the test tool rejected the key names).

## Performance and memory

### Memory grows with tabs, and does not fall at rest (new, important)
Private memory of pid 23892 at each point (same process, the same run):

| When | Tabs | Private MB | Working set MB | Threads | Handles |
|---|---|---|---|---|---|
| Earlier, 5 tabs | 5 | 1316 | 1262 | 86 | 1978 |
| After closing 2 tabs | 3 | 1078 | 1045 | 80 | - |
| 13 tabs, after loading Maps, Booking, NDTV, Weather | 13 | 4136 | 3356 | 227 | 4288 |
| Same, 1 minute later, no new page | 13 | 4414 | 3612 | 216 | 4125 |

- Free RAM fell from about 5–6 GB to 3.1–3.2 GB during this run.
- Memory kept rising after the last page load, while nothing new was opened. It did not come back at rest. Threads went down a little.
- Reading: the cost per tab is high on heavy pages (Maps, Booking, NDTV, Weather), and closed tabs do not return all of it (see below).

### Chrome comparison (earlier, one run, five sites, 60 s settle)
| | Our browser (1 process) | Chrome (13 processes, temp profile) |
|---|---|---|
| Private memory | 1316 MB | 548 MB |
| Working set | 1262 MB | 1063 MB (counts shared memory several times) |
| Threads | 86 | 321 across 13 processes |
| Handles | 1978 | 6154 across 13 processes |

- Caveats: one run, not averaged. Chrome's tabs may be lighter. Different site mix possible.
- Reading: on this set, our browser used about 2.4× the private memory of Chrome. Chrome uses more threads and handles overall, spread over many processes. Ours is one process with many threads.
- The 13-tab number above has no Chrome comparison yet. Do that with the same sites before drawing a conclusion.

### Tab close releases only part of the memory
- Earlier: closing 2 of 5 tabs released about 240 MB private. Expected more for heavy shopping and social pages.

### Earlier measurements (`C:\rb\spike-results\`)
- 10 tabs, Servo: all tabs open 923 MB; after closing 650 MB; 37% returned.
- 10 tabs, WebView2: all tabs open 1075 MiB (28 processes); after closing 347 MiB (7 processes); 86% returned.
- Reading: Servo is lighter at peak but keeps more memory after tabs close. WebView2 is heavier at peak but releases more.

### Rendering warnings
- 46 × `Missing optimized shader source` (webrender, composite and clip shaders). The renderer falls back to slower shaders. Frame-rate impact not measured.

### WebGL errors
- 6 × `InvalidValue` at `webglrenderingcontext.rs:3996` (amayama).
- 1 × `InvalidOperation` at `webglrenderingcontext.rs:4192` (time 09:43Z, the page not confirmed). The debug build crashed on WebGL before; the release build has not.

### System load while testing
- CPU 17–42% earlier; 33% during the 13-tab sample. Free RAM 3.1–6 GB.
- Memory Compression (~900 MB earlier), MsMpEng (Defender, ~400 MB), and Claude desktop were the big non-browser processes. 46 `msedgewebview2` processes were running, shared with other apps, so their memory cannot all be attributed to our browser.

## Images and icons: what loaded

- Loaded OK: Wikipedia infobox logo and language icon; Reddit ad and thumbnails; Amazon.in banners and tiles; Flipkart banners and category icons; BBC news photos; Allrecipes article photos (`got 200` for `/thmb/` images and fonts); ESPN headlines and photos; NDTV news photos; DuckDuckGo Images thumbnails; GitHub CSS, webp and gradient images; Google Maps tiles and icons; docs.rs icons; YouTube video playback (lyric subtitles displayed).
- Failed or missing:
  - Tab favicons not drawn (bug 2).
  - Blank-square icons on MDN, crates.io, Allrecipes search, Booking search fields (bug 1).
  - DuckDuckGo SVG icons (bug 3).
  - BBC headline font (bug 14).
  - DuckDuckGo favicon proxy 404 for servo.org, oclock.io, amayama.net (site-side, not confirmed as ours).
  - `https://example.com/favicon.ico` 404 (correct: example.com has none).
  - Weather.com page content (bug 9).
- HTTP status totals so far: mostly 200s; 403s from amayama.com; 401s from Cloudflare challenge; a few 404s. Full totals not recounted this pass.

## Video, audio and login

- YouTube video (Rick Astley, 4K): the video ran in the Edge engine, frames advanced, and the subtitles appeared. Audio not heard, so audio is unverified.
- GitHub login: the page renders in full (logo, heading, fields, button). Tab moves focus from username to password. No credentials typed.
- Login and sign-in popups seen on Booking, Flipkart, Weather.com, and Stack Overflow's cookie banner. All were left alone or closed with the X; none signed in.

## Stability

- Log: 0 `panic` lines. The 4 "crash" matches are a news headline about a jet crash, not browser crashes.
- Earlier crash (Servo WebGL debug assertion, `webgl_thread.rs:755`) happened only in the debug build. The release build did not hit it in this run.

## Still to test (for the stronger model)

- Sign-up forms (no credentials entered).
- Downloads (needs permission each time).
- Captcha flows other than Cloudflare.
- Ctrl+F with a visible text field; zoom; dark mode; mobile viewport.
- Dragging, right-click menu, text selection and copy.
- Long soak: 1 h+ with 10+ tabs, memory over time, and whether memory comes back after closing heavy tabs.
- Engine switching: whether a page keeps its state when it moves between Servo and WebView2.
- Side-by-side Chrome check for each icon, favicon and page item above before filing.
