# Memory test: does memory come back after closing tabs?

Date: 2026-12-17 (UTC). Browser: release `browser.exe`, pid 23892 (ours, from `C:\rb`). Machine: 15.4 GB RAM.

## Method
1. Baseline sample of pid 23892.
2. Opened 4 new tabs (Ctrl+T) and navigated 1 existing tab to `https://en.wikipedia.org/wiki/Rust_(programming_language)`. That makes 5 tabs of the same page.
3. Waited 20 s, then sampled.
4. Closed the 5 test tabs with Ctrl+W, checking each active tab was a Wikipedia test tab before closing (the last one was the existing tab I had navigated).
5. Waited 60 s, then sampled.
6. Sampled idle CPU over 30 s with the tabs left open.

Caveat: the browser had about 13 other tabs open throughout (pre-existing from earlier passes, some ad-heavy). Those were not closed and were not measured separately.

## Results (pid 23892)

| Step | Time (Z) | Private MB | Working set MB | Threads | Handles | CPU s total |
|---|---|---|---|---|---|---|
| Baseline | 10:03:44 | 7781 | 3581 | 213 | 5886 | 4017 |
| 5 Wikipedia tabs loaded (+20 s) | 10:05:18 | 8540 | 4592 | 225 | 6141 | 4307 |
| After closing 5 tabs (+60 s) | 10:06:42 | 8490 | 4247 | 209 | 6136 | 4512 |
| Idle, 30 s sample | ~10:07:30 | 8565 | 3605 | 210 | - | - |

## Reading
- Loading the 5 tabs added about 759 MB of private memory (about 150–190 MB per tab).
- After closing all 5 tabs and waiting 60 s, private memory fell only 50 MB. About 7% came back. Net, the 5 closed tabs left about 710 MB behind.
- Working set fell more (4592 → 4247 MB), but private memory is what matters for RAM pressure.
- Handles did not fall at all (6141 → 6136). Threads fell by 16 (225 → 209).
- **Idle CPU: 2.08 cores busy over 30 s** with the tabs left open. The active tab was an ad-heavy school page, so this is not pure browser idle. Still, it is high for a page that wasn't being used.

## What this means
- Yes, memory grows per tab and most of it is not returned when the tab closes. That matches the earlier runs (WebView2 returned about 86% in its test; Servo about 37%; this run about 7%).
- The 7.8 GB baseline was already high before the test. Closing the test tabs did not reduce it, so the leftover memory is not only from these 5 tabs.
- Whether it is a leak (memory never freed) or an allocator holding freed memory is still not known. Checking would need a heap profile or a longer soak with repeated open/close cycles.

## Not tested
- Repeated open/close cycles over a longer period (soak).
- Other page types (lighter pages like example.com, or heavier ones like Maps).
- Whether the idle CPU comes from the ad-heavy active tab or from the browser itself (needs a clean idle run with only one light tab open).
