# Rust Browser: testing guide

## Run it

1. Unzip `RustBrowser-windows.zip` anywhere and double-click `RustBrowser.exe`. Nothing
   needs installing: Windows 10 and 11 already have Edge's WebView2 engine, which the
   browser uses to draw pages.
2. If Windows SmartScreen says "Windows protected your PC", choose More info, then Run
   anyway (the exe isn't code-signed yet).

## Check it on your PC first (about 4 minutes)

Open a terminal in the folder and run:

    RustBrowser.exe --self-test

A window opens and the browser tests itself: bookmarks, 20 busy tabs, tab suspend and
sleep, memory coming back, quick open and close, pop-ups, a download, the lookalike and
https checks, every mode, Bank's sealed storage and screen-capture hiding, and the signed
log. It uses a
throwaway profile, so your own tabs and sign-ins are untouched. When it closes, read
`selftest-report.json` beside the exe (`"passed": true` means every check passed). Some
checks need the internet; offline they show as skipped.

## Modes

- **Everyday**: the normal browser, with ad and tracker blocking.
- **Focus**: blocks distracting sites for 50 minutes; tabs sleep sooner.
- **Bank**: asks for Windows Hello, opens only banks and payment sites, is hidden from
  screenshots and screen sharing, clears the clipboard 30 s after a copy, and deletes
  everything when closed.
- **Private** (Ctrl+Shift+N): nothing is saved; each session starts fresh.

## Everyday features

- Search goes to Google (a company can pick Bing or DuckDuckGo in the policy file).
- The address field shows a lock on encrypted (https) sites and "Not secure" on http ones.
- The star in the address field, or Ctrl+D, bookmarks a page; bookmarks show as tiles on
  the new tab page. Bank and Private keep no bookmarks.
- Downloads go to your Downloads folder, with Edge's download panel.
- Ads and trackers are blocked; unused tabs sleep to give memory back.

## Shortcuts

Ctrl+T new tab, Ctrl+W close tab, Ctrl+D bookmark, Ctrl+L address bar, Ctrl+Tab next tab, Ctrl+1 to 9 a
tab, Ctrl+R or F5 reload, Alt+Left and Alt+Right back and forward, Ctrl+plus, minus and 0
zoom, Ctrl+F find, Ctrl+P print, Ctrl+Shift+N Private.

## What to send back

- `%LOCALAPPDATA%\RustBrowser\browser.log` after anything goes wrong, with what you did.
  If the browser crashed and you opened it again, the crash is in `browser.previous.log`.
- Memory: Task Manager's "Rust Browser" group (it includes the Edge WebView2 processes).
- The self-test report.

## For a company or bank

Copy `policy.example.json` to `%ProgramData%\RustBrowser\policy.json` (whole PC) and edit
it to set each mode's rules. Bank mode's signed activity log is in
`%LOCALAPPDATA%\RustBrowser\Logs`; check it with `RustBrowser.exe --verify-log`.
