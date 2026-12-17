# Idle test: the Orchids school ad page alone

Date: 2026-12-17 (UTC). Build: release `browser.exe` from `C:\rb`, fresh process pid 14376 (one tab, nothing else open). Same process as the example.com idle test in `IDLE-TEST-2026-12-17.md`.

Page: `https://www.orchidsinternationalschool.com/times-of-india?utm_source=toi&utm_medium=affiliate&utm_campaign=toiparentology`. The page rendered (confirmed by screenshot). Log: main document `got 200` at 10:14:52Z.

## Results

| State | Time (Z) | CPU cores busy (60 s) | Private MB | Working set MB | Threads |
|---|---|---|---|---|---|
| Page loaded, 40 s settle | 10:15:32 | - | 419 | 411 | 74 |
| Idle, 60 s | 10:16:35 | 0.08 | 422 | 399 | 71 |

## Reading
- Alone in a tab, the Orchids page uses almost no CPU at idle (0.08 cores) and about 420 MB of private memory.
- So this page alone does not explain the ~2 cores of idle CPU seen in the earlier pass with about 13 tabs open.
- The earlier busy CPU is more likely from the other tabs, or from the page while it was still loading and running scripts, or from several ad-heavy pages running together. Not tested here.

## Caveats
- One 60-second sample, after a 40-second settle. Ad scripts can keep running longer on some pages; a longer sample (5–10 minutes) would show that.
- The earlier 2-core reading was on a different process with about 13 tabs, so this is not a direct repeat.
