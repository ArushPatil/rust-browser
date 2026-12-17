# Rust Browser: quality-of-life, speed and smoothness test

Date: 2026-12-17 (UTC times in the log are `Z`). Build: release `browser.exe` from `C:\rb` (branch `browser-ui`), pid 23892, started 09:22Z.
Scope: how easy, smooth and quick it is to use day to day. Not a full bug hunt (see `BUGS.md` for that).
Status: partial. Working time not measured (an earlier estimate of 25 minutes was wrong and has been removed). Items marked NOT TESTED were not reached.

## How this was tested
- Background control (no screen takeover) for tab switching, address-bar text, back, reload. Page-area clicks, scrolling and key presses were refused in the background, so full screen control was requested and approved for the rest.
- Timings come from screenshot timing (rough, about 1–3 s of error from my own round trips) and from log request windows (`C:\rb\target\browser-release-run.log`, UTC). The log has no "page finished" marker, so exact load times are not measured.
- No sign-in, no forms submitted, no credentials. A sign-in popup on Times of India was closed with its X, not clicked.

## Speed and load times

| Action | What happened | Approx. time |
|---|---|---|
| Open a Wikipedia page (typed URL + Enter) | First screenshot was blank; full page on the next screenshot | about 3–5 s |
| Open example.com | Loaded on the first screenshot after Enter | about 2–3 s |
| Times of India weather (via search) | Blank white for a few seconds, then content; ads pushed the layout down as they loaded | about 5–6 s to paint, layout still moving after |
| Ad page (Orchids school) | Log: requests from 10:00:00Z to about 10:00:03Z | about 3 s of network activity |
| Switch to an already open tab (Hacker News) | Immediate | under 1 s (not timed precisely) |
| New tab (Ctrl+T) | Immediate, with the new-tab page | under 1 s |
| Scroll Wikipedia 10 ticks | Smooth on screenshot; sticky sidebar and images stayed in place | not timed |

Note: I could not measure a true load time for any page. Adding "navigation started" and "page finished" lines to the log would fix this; see the list at the end.

## Resources during the run (browser pid 23892)

| Time (Z) | CPU seconds total | Private MB | Working set MB | Threads | Handles | Free RAM GB |
|---|---|---|---|---|---|---|
| 09:58:38 | 3349 | 6330 | - | 191 | - | - |
| 09:58:57 | 3407 | 6434 | - | 193 | - | - |
| ~10:00 (earlier pass) | - | 6339 | 3197 | 213 | 5058 | 2.94 |
| 10:00:24 | 3618 | 7063 | 3904 | 211 | 5659 | 2.42 |

- Private memory went from 6.3 GB to 7.1 GB in about 2 minutes, with the tabs only being used lightly. It keeps growing. This is the main quality problem: a long session will run out of RAM.
- CPU: about 2.5 cores busy during the two minutes of page loads (58 s of CPU in 19 s wall time on the Wikipedia load plus scroll). The browser is heavy while loading, and a light page still seems to cost a lot.
- The browser is one process with about 211 threads. Chrome in an earlier run used 13 processes and 321 threads for 5 tabs, so the thread count is not out of line. The memory is.

## Usability: what works

- Tab switching by clicking a tab: works.
- Address bar: typing a URL and pressing Enter loads it (example.com, Wikipedia, Times of India via search).
- Back (Alt+Left): works.
- Scrolling: smooth, page content and sticky elements behave.
- Images on news and wiki pages: load (Wikipedia images, Times of India city cards, ad images).
- New tab page: shows the search box and "Pages open in Servo. Sites that need it open in the system engine." This is the only place the engine choice is explained.

## Usability: what does not work or is awkward

1. **Address bar not updated on tab switch.** Switching to the Hacker News tab left the address bar showing `ndtv.com`. (New finding.)
2. **New tab shows the previous tab's URL, selected.** Reproduced again with Ctrl+T this pass (previous URL was the Wikipedia Rust page). Bug 4 in BUGS.md.
3. **Typing into the address bar can silently fail.** Once, text typed after a click went nowhere: the field stayed empty and nothing loaded. Once it worked after clicking the search box on the new-tab page first. Focus is unreliable after switching tabs or opening a tab.
4. **Ctrl+F does nothing visible.** No find bar appeared; the typed text went to the page, and its space character scrolled it. (Confirms earlier finding.)
5. **Zoom shortcuts do nothing.** Ctrl+= and Ctrl+- produced no visible change on Wikipedia. Unconfirmed whether zoom exists at all.
6. **Right-click shows no context menu.** Right-click on a link gave no menu (no copy, open in new tab). Could not tell if the page or the browser should show it.
7. **Clicks on ads can navigate away.** The close X on a popup (Times of India) left the page and opened an ad page (Orchids school). Pressing back returned to the weather page only partly. Popups overlap the ads; this is a page problem, but the browser makes it easy to land on an ad.
8. **Layout jumps while the page loads.** Times of India moved down by about 80 px as ads loaded, so clicks can land on the wrong thing.
9. **Search from the new-tab page is unclear.** Typing a search and pressing Enter ended on a DuckDuckGo redirect link (`duckduckgo.com/l/?uddg=...`) and then the first result's page, not a results page. I could not tell whether the results page showed briefly. Needs a retest.
10. **Icons on pages still show as solid squares.** Wikipedia (Contents section markers, Read/Edit icons, "60 languages" icon) shows solid black or blue squares. Same mask-image problem as BUGS.md bug 1.

## Not tested (yet)
- Real per-page load times (needs log instrumentation, see below).
- Text selection and copy (triple-click and Ctrl+C; I could not read the clipboard).
- Keyboard-only use of the page (Tab through links, Enter to follow).
- Tab overflow: 15+ tabs in the strip make the tab titles unreadable (only dots). Not measured.
- Window resize and maximize responsiveness.
- Dark mode, mobile width.
- Long-session behaviour beyond about 30 minutes.
- Chrome comparison for the same actions (the earlier Chrome comparison used another site set).

## What the stronger model should do next
1. Add log lines for "navigation started" (with URL) and "page finished" (with URL), so load times can be read from the log.
2. Fix the address bar: update it on tab switch, and keep focus after Ctrl+T.
3. Look into the mask-image gap (BUGS.md bug 1); it is the most visible polish problem.
4. Trace the private-memory growth with a fixed script: open 5 pages, close them, wait 60 s, and sample. Record whether memory returns.
5. Fix zoom and find-in-page, or confirm they are not implemented.
