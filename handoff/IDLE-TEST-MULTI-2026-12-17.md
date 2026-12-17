# Idle test: several heavy pages open, idle CPU and memory over 10 minutes

Date: 2026-12-17 (UTC). Build: release `browser.exe` from `C:\rb`, process pid 14376 (started 10:08Z; same process as the two earlier idle tests). Machine: 15.4 GB RAM.

## Pages open
Opened in new tabs after the Orchids tab (which was still open from the previous test):
- NDTV (`https://www.ndtv.com/`): log 200 at 10:17:31Z
- BBC News (`https://www.bbc.com/news`): log 200 at 10:17:36Z
- Reddit r/rust (`https://www.reddit.com/r/rust/`): log 200 at 10:17:42Z
- Amazon India (`https://www.amazon.in/`): loaded on screen (the strip showed the Amazon page as active). **No Amazon request appears in the log file**, so this is unexplained.
- GitHub Servo (`https://github.com/servo/servo`): **not opened**. The tab strip shows five tabs (Orchids + four above), not six, and the log has no GitHub request. The step ran but produced no tab.

Total tabs when measured: 5.

## Results

| Time (Z) | State | CPU cores busy (60 s) | Private MB | Working set MB | Threads |
|---|---|---|---|---|---|
| 10:19:00 | 60 s after the last page request | - | 2782 | 2826 | 177 |
| 10:23:35 | about 5 min after load, idle 60 s | 0.21 | 3220 | 2760 | 171 |
| 10:28:40 | about 10 min after load, idle 60 s | 0.12 | 3807 | 3306 | 170 |

## Reading
- Idle CPU stayed low: 0.21 and 0.12 cores over 60-second windows at 5 and 10 minutes. That is well below the ~2 cores seen earlier with about 13 tabs open. So idle CPU is not growing with time on these pages.
- **Memory kept rising while idle, with no new pages opened:** private memory went from 2782 MB to 3220 MB (+438 MB) and then to 3807 MB (+587 MB), with the samples about 4–5 minutes apart. This is the important finding. Idle is not a steady state; private memory grows on its own over minutes.
- Working set rose too (2826 → 3306 MB) but less steeply.
- Threads stayed flat (about 170).
- The earlier memory test also showed idle growth (8,490 MB stayed roughly flat over one minute, which is shorter than these windows). Longer windows are needed to tell whether the growth levels off or keeps going.

## Caveats
- Five tabs, four of them news and shopping pages. Ads and trackers on those pages keep making network requests and timers (the log shows steady activity), which could drive the growth. This test does not separate the page's own scripts from the browser's memory.
- One run. Not averaged.
- The Amazon and GitHub mismatch (see above) should be checked before relying on the tab count.
- Idle windows were 60 seconds each, sampled once at 5 and once at 10 minutes.

## Next step to settle it
Keep the same five tabs open and sample every 5 minutes for 30 minutes. If private memory keeps rising at a steady rate, it is growth that does not level off. If it flattens, it is a one-off settling cost.
