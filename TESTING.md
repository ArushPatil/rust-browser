# Oxide: testing guide

## Run it

1. Unzip `Oxide-windows.zip` anywhere and double-click `oxide.exe`. Nothing
   needs installing: Windows 10 and 11 already have Edge's WebView2 engine, which the
   browser uses to draw pages.
2. If Windows SmartScreen says "Windows protected your PC", choose More info, then Run
   anyway (the exe isn't code-signed yet).

## Run it on a Mac

1. Download `Oxide-mac.zip` from the repository's Releases page (the "Oxide test
   build"). It runs on Apple silicon and Intel Macs with macOS 11 or later.
2. Double-click the zip, then drag `Oxide.app` from the `Oxide` folder into
   Applications.
3. Open it. The app isn't notarized by Apple yet, so the first time macOS says it can't
   check it. Open System Settings, Privacy & Security, scroll down and choose Open
   Anyway next to the line about Oxide, then confirm. On macOS 14 and older,
   Control-click the app and choose Open instead. You only do this once. (In Terminal,
   `xattr -dr com.apple.quarantine /Applications/Oxide.app` does the same.)
4. Oxide uses Safari's engine (WebKit), which every Mac already has, so nothing else
   needs installing.

What's different on the Mac:

- Shortcuts use ⌘ in place of Ctrl, and Safari's ⌘[ and ⌘] go back and forward
  (⇧⌘[ and ⇧⌘] switch tabs). ⌘Q quits, ⌘H hides, ⌘M minimizes, ⌃⌘F is full screen.
- Bank mode asks for Touch ID (or your Mac's password) in place of Windows Hello. Its
  cookies and storage stay in memory, shared only by Bank's tabs, and are gone when you
  leave Bank, so you sign in to your bank each time.
- Ads are blocked the same way as on Windows, from the same lists. On the very first
  launch the lists download and WebKit compiles them, so ads can show for the first
  minute or so.
- Bank mode asks macOS to keep its window out of screenshots and screen sharing. Older
  capture tools honour that; some newer ones on macOS 15 may still see the window, so
  please check with a screenshot (⇧⌘4, then Space, then click the window) and with a
  call's screen share.
- There's no find bar (⌘F) or print (⌘P) yet, and tabs sleep but don't suspend in
  between, because WebKit has no suspend switch.
- Files: the log is `~/Library/Application Support/Oxide/browser.log`; a whole-machine
  policy goes in `/Library/Application Support/Oxide/policy.json`.

Please check these by hand, because the build machine can't: dragging the window by
its bar, Touch ID when Bank opens, and a YouTube video with no ads.

To run the self-test on a Mac, open Terminal and run:

    /Applications/Oxide.app/Contents/MacOS/oxide --self-test ~/Desktop/oxide-report.json

## Check it on your PC first (about 4 minutes)

Open a terminal in the folder and run:

    oxide.exe --self-test

A window opens and the browser tests itself: bookmarks, 20 busy tabs, tab suspend and
sleep, memory coming back, quick open and close, pop-ups, a download, the lookalike and
https checks, link tracker removal, every mode, Bank's sealed storage and screen-capture
hiding, the signed log, and Edge's engine being stopped and restarted. It uses a
throwaway profile, so your own tabs and sign-ins are untouched. When it closes, read
`selftest-report.json` beside the exe (`"passed": true` means every check passed). Some
checks need the internet; offline they show as skipped.

To see how it copes on a small laptop, run:

    oxide.exe --self-test lowmem-report.json --low-memory

This gives the browser only 1.5 GB of memory (like a 4 GB laptop once Windows has its
share), opens 40 heavy tabs, runs a page that eats all the memory it can, and stops
Edge's engine. Read `lowmem-report.json` afterwards. `--memory-cap-mb 2048` (or any
number) runs the normal browser under a cap of your choosing.

## Modes

- **Everyday**: the normal browser, with ad and tracker blocking.
- **Focus**: blocks distracting sites for 50 minutes; tabs sleep sooner.
- **Bank**: asks for Windows Hello, opens only banks and payment sites, is hidden from
  screenshots and screen sharing, clears the clipboard 30 s after a copy, and deletes
  everything when closed.
- **Private** (Ctrl+Shift+N): nothing is saved; each session starts fresh.

## Everyday features

- Search goes to Google. Settings can pick Bing or DuckDuckGo (a company's policy file
  can fix the choice).
- The ⋯ button at the right end of the toolbar opens History, Bookmarks, Downloads and
  Settings. History groups pages by day, searches them, and forgets one page, the last
  hour, today or everything. Downloads has Show in folder and Open. Settings has the
  search engine, suggestions while typing, reopening last session's tabs, ad blocking,
  and locking in by default when a Focus session starts. Escape or Done closes it.
- The address field shows a lock on encrypted (https) sites and "Not secure" on http ones.
- The star in the address field, or Ctrl+D, bookmarks a page; bookmarks show as tiles on
  the new tab page. Bank and Private keep no bookmarks.
- Downloads go to your Downloads folder, with Edge's download panel.
- Ads and trackers are blocked; unused tabs sleep to give memory back.

## Privacy (much of it borrowed from Firefox)

- Edge's strict tracking prevention in Everyday, Focus and Private (balanced in Bank, so
  bank and payment pages aren't broken by it). If a site misbehaves, the policy file's
  `privacy.tracking_prevention` can be set to `balanced`.
- Click trackers (`utm_...`, `fbclid`, `gclid` and similar) are removed from addresses
  before the page loads.
- Every site is told "don't sell or share my data" (Global Privacy Control).
- Sites asked for over plain http are tried over https first. If a site has no working
  https version, the browser says so and offers its http version.

## Low memory and crashes

- On a PC with less than about 6.5 GB of memory, hidden tabs suspend after 10 s and
  sleep after 10 minutes. Elsewhere it is 30 s and 20 minutes. On any PC, when memory is nearly full, background tabs sleep at
  once, least used first; each reopens at its page when picked.
- A page that crashes reloads by itself once; a hidden one reopens when picked.
- If Edge's engine itself stops, the browser starts it again with every tab kept.
- Waking speed: the self-test wakes 8 sleeping tabs one after another and times each,
  from the click to the page fully loaded. It fails if the median is over 1.5 s or any
  tab takes over 4 s (3 s and 10 s on the 1.5 GB budget). To check by hand, open 20
  tabs, leave them 20 minutes until they fade (asleep), then click
  through them: each should show its page again within about a second.

## The interface (please try by hand)

- **One bar**: with one tab open there is a single slim bar (circles, back/forward, the
  address field, modes and +), as in Safari. Open a second tab and the tab row fades
  in above it; close back to one tab and it goes. Drag empty space in the bar or the
  tab row to move the window, double-click to maximize, drag the edges to resize.
- **No white flash**: open and close tabs quickly, in light and in dark Windows themes.
  New tabs should show the theme's colour, never a white rectangle.
- **Mode switch**: click Focus, Bank and Private; the glass pill should slide and settle
  with a small stretch, never jump. Press and drag the pill, and throw it; arrow keys
  move it too. Bank asks for Windows Hello first; if you cancel, the pill slides back.
- **Tabs**: Ctrl+T should grow a tab in, Ctrl+W collapse it. Hover a tab for its close
  button.
- **Address field**: idle, it shows just the site name and a lock. Click it to see the
  full address. Type a few letters: bookmarks, history and Google suggestions appear,
  and the rest of a site you've visited fills in grey (Tab or the right arrow accepts).
- **Focus timer**: in Focus, click Start or the timer. Pick a length (15 to 90 minutes,
  or type one under Custom and press Enter) or Pomodoro (25 minutes focus, 5 minute
  break, 15 after four rounds; the dots count rounds). Breaks open distracting sites and
  say so; your choice is remembered next time.
- **YouTube**: play a few videos; ads should not play and ad boxes should be gone.
- **Smoothness**: with Windows' "Animation effects" turned off (Settings, Accessibility,
  Visual effects), motion should become a quick fade.

## Shortcuts

Ctrl+T new tab, Ctrl+W close tab, Ctrl+D bookmark, Ctrl+L address bar, Ctrl+Tab next tab, Ctrl+1 to 9 a
tab, Ctrl+R or F5 reload, Alt+Left and Alt+Right back and forward, Ctrl+plus, minus and 0
zoom, Ctrl+F find, Ctrl+P print, Ctrl+Shift+N Private, Ctrl+Shift+T reopen a closed tab,
Ctrl+H History (⌘Y on a Mac), Ctrl+J Downloads, Ctrl+Shift+O Bookmarks, Ctrl+, Settings.

## Focus lockdown

In Focus, the timer's menu has "Lock in for N minutes…". A warning says what happens,
and you hold the button for a moment to start. Oxide then fills the screen, hides its
buttons and refuses to close, minimize or switch modes until the timer ends.

- The way out: hold Ctrl and Shift (⌘ and Shift on a Mac) and type U N L O C K. Oxide
  then asks for Windows Hello or Touch ID. With neither set up, it unlocks after 60
  seconds instead.
- Mash keys (Escape, Alt+F4, Alt+Tab and the like) a few times and the way out shows on
  screen.
- It can't stop Ctrl+Alt+Delete, the power button or other monitors, and it doesn't
  come back after a restart.

## What to send back

- `%LOCALAPPDATA%\Oxide\browser.log` after anything goes wrong, with what you did.
  If the browser crashed and you opened it again, the crash is in `browser.previous.log`.
- Memory: Task Manager's "Oxide" group (it includes the Edge WebView2 processes).
- The self-test report.

## For a company or bank

Copy `policy.example.json` to `%ProgramData%\Oxide\policy.json` (whole PC) and edit
it to set each mode's rules. Bank mode's signed activity log is in
`%LOCALAPPDATA%\Oxide\Logs`; check it with `oxide.exe --verify-log`.
