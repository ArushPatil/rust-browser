//! Records the window many times a second while something changes on screen, so the
//! self-test can catch what a person would see as a flash or a stutter: a white box
//! while a tab opens, an empty window while modes switch, a moment frozen mid-change.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use platform::ScreenGrab;

/// How often the recorder tries to take a picture.
const EVERY: Duration = Duration::from_millis(8);
/// The longest a recording runs, so a forgotten one can't fill memory.
const LONGEST: Duration = Duration::from_secs(6);

/// One picture and when it was taken, in milliseconds from the start.
pub type Frame = (u32, ScreenGrab);

/// A part of the picture, in the picture's own (cut-down) pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Records a rectangle of the screen on its own thread until [`Recorder::finish`].
pub struct Recorder {
    stop: Arc<AtomicBool>,
    frames: Arc<Mutex<Vec<Frame>>>,
    thread: Option<JoinHandle<()>>,
}

impl Recorder {
    /// Starts recording the screen rectangle at `(x, y)`, `width` by `height` screen
    /// pixels, keeping every `step`th pixel. `None` where the screen can't be read.
    pub fn start(x: i32, y: i32, width: u32, height: u32, step: u32) -> Option<Self> {
        let first = platform::grab_screen(x, y, width, height, step)?;
        let frames = Arc::new(Mutex::new(vec![(0, first)]));
        let stop = Arc::new(AtomicBool::new(false));
        let (keep, quit) = (frames.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("self-test recorder".into())
            .spawn(move || {
                let began = Instant::now();
                while !quit.load(Ordering::SeqCst) && began.elapsed() < LONGEST {
                    let next = Instant::now() + EVERY;
                    if let Some(grab) = platform::grab_screen(x, y, width, height, step)
                        && let Ok(mut frames) = keep.lock()
                    {
                        frames.push((began.elapsed().as_millis() as u32, grab));
                    }
                    std::thread::sleep(next.saturating_duration_since(Instant::now()));
                }
            })
            .ok()?;
        Some(Self {
            stop,
            frames,
            thread: Some(thread),
        })
    }

    /// Stops and hands back the pictures, oldest first.
    pub fn finish(mut self) -> Vec<Frame> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.frames
            .lock()
            .map(|mut frames| std::mem::take(&mut *frames))
            .unwrap_or_default()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// What a recording shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Findings {
    pub frames: usize,
    /// The largest share of the page area that was white in any one picture, and when.
    pub worst_page: f32,
    pub worst_page_ms: u32,
    /// The page area's white share before and after, whichever is larger.
    pub usual_page: f32,
    /// The same for the toolbar area.
    pub worst_bar: f32,
    pub usual_bar: f32,
    /// When the window last changed: after this it looks as it ends.
    pub settled_ms: u32,
    /// The longest the window stood still before it settled.
    pub longest_still_ms: u32,
    /// The largest change between two pictures in a row, as the share of pixels that
    /// changed a lot: a big one means something jumped rather than moved.
    pub biggest_jump: f32,
    pub biggest_jump_ms: u32,
}

impl Findings {
    /// How much more of the page went white than it is before and after.
    pub fn page_flash(&self) -> f32 {
        (self.worst_page - self.usual_page).max(0.0)
    }

    /// How much more of the toolbar went white than it is before and after.
    pub fn bar_flash(&self) -> f32 {
        (self.worst_bar - self.usual_bar).max(0.0)
    }
}

/// A pixel a person would see as white against the theme: in dark mode anything near
/// white; in light mode only pure white, since the page itself is nearly white.
fn bright(pixel: [u8; 3], dark: bool) -> bool {
    let floor = if dark { 200 } else { 252 };
    pixel.iter().all(|&c| c >= floor)
}

fn white_share(grab: &ScreenGrab, area: Area, dark: bool) -> f32 {
    let mut white = 0u32;
    let mut all = 0u32;
    for y in area.y..(area.y + area.height).min(grab.height) {
        for x in area.x..(area.x + area.width).min(grab.width) {
            all += 1;
            if bright(grab.at(x, y), dark) {
                white += 1;
            }
        }
    }
    if all == 0 {
        0.0
    } else {
        white as f32 / all as f32
    }
}

/// The share of pixels that differ by more than `by` in any colour.
fn changed(a: &ScreenGrab, b: &ScreenGrab, by: u8) -> f32 {
    if a.width != b.width || a.height != b.height || a.pixels.is_empty() {
        return 1.0;
    }
    let moved = a
        .pixels
        .iter()
        .zip(&b.pixels)
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > by))
        .count();
    moved as f32 / a.pixels.len() as f32
}

/// Looks through a recording for white flashes, freezes and jumps.
pub fn analyse(frames: &[Frame], page: Area, bar: Area, dark: bool) -> Findings {
    let mut found = Findings {
        frames: frames.len(),
        ..Default::default()
    };
    let (Some((_, first)), Some((_, last))) = (frames.first(), frames.last()) else {
        return found;
    };
    found.usual_page = white_share(first, page, dark).max(white_share(last, page, dark));
    found.usual_bar = white_share(first, bar, dark).max(white_share(last, bar, dark));
    for (ms, grab) in frames {
        let share = white_share(grab, page, dark);
        if share > found.worst_page {
            found.worst_page = share;
            found.worst_page_ms = *ms;
        }
        found.worst_bar = found.worst_bar.max(white_share(grab, bar, dark));
    }
    // When it last changed from how it ends.
    found.settled_ms = frames
        .iter()
        .rev()
        .find(|(_, grab)| changed(grab, last, 24) > 0.002)
        .map_or(0, |(ms, _)| *ms);
    let mut still_since = 0;
    for pair in frames.windows(2) {
        let ((_, a), (ms, b)) = (&pair[0], &pair[1]);
        let jump = changed(a, b, 48);
        if jump > found.biggest_jump {
            found.biggest_jump = jump;
            found.biggest_jump_ms = *ms;
        }
        if *ms > found.settled_ms {
            break;
        }
        if changed(a, b, 6) > 0.0005 {
            still_since = *ms;
        } else {
            found.longest_still_ms = found.longest_still_ms.max(ms - still_since);
        }
    }
    found
}

/// Writes up to `most` pictures from a recording side by side as a BMP: the first, the
/// last, and those where most changed. Returns when each was taken.
pub fn contact_sheet(
    frames: &[Frame],
    most: usize,
    path: &std::path::Path,
) -> std::io::Result<Vec<u32>> {
    if frames.is_empty() || most == 0 {
        return Ok(Vec::new());
    }
    let mut picked: Vec<usize> = vec![0, frames.len() - 1];
    let mut moves: Vec<(f32, usize)> = frames
        .windows(2)
        .enumerate()
        .map(|(i, pair)| (changed(&pair[0].1, &pair[1].1, 24), i + 1))
        .collect();
    moves.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (amount, index) in moves {
        if picked.len() >= most || amount < 0.001 {
            break;
        }
        if !picked.contains(&index) {
            picked.push(index);
        }
        // The picture before a change shows what it changed from.
        if picked.len() < most && !picked.contains(&(index - 1)) {
            picked.push(index - 1);
        }
    }
    picked.sort_unstable();
    picked.dedup();
    let (w, h) = (frames[0].1.width, frames[0].1.height);
    let columns = 4.min(picked.len() as u32).max(1);
    let rows = (picked.len() as u32).div_ceil(columns);
    let gap = 4;
    let sheet_w = columns * (w + gap);
    let sheet_h = rows * (h + gap);
    let mut pixels = vec![[255u8, 0, 255]; (sheet_w * sheet_h) as usize];
    for (n, &index) in picked.iter().enumerate() {
        let grab = &frames[index].1;
        let (ox, oy) = (
            (n as u32 % columns) * (w + gap),
            (n as u32 / columns) * (h + gap),
        );
        for y in 0..h.min(grab.height) {
            for x in 0..w.min(grab.width) {
                pixels[((oy + y) * sheet_w + ox + x) as usize] = grab.at(x, y);
            }
        }
    }
    write_bmp(path, sheet_w, sheet_h, &pixels)?;
    Ok(picked.iter().map(|&i| frames[i].0).collect())
}

fn write_bmp(
    path: &std::path::Path,
    width: u32,
    height: u32,
    pixels: &[[u8; 3]],
) -> std::io::Result<()> {
    let row = (width * 3).div_ceil(4) * 4;
    let size = 54 + row * height;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0u8; 24]);
    for y in (0..height).rev() {
        let start = out.len();
        for x in 0..width {
            let [r, g, b] = pixels[(y * width + x) as usize];
            out.extend_from_slice(&[b, g, r]);
        }
        out.resize(start + row as usize, 0);
    }
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grab(colour: [u8; 3]) -> ScreenGrab {
        ScreenGrab {
            width: 10,
            height: 10,
            pixels: vec![colour; 100],
        }
    }

    #[test]
    fn a_white_frame_in_the_middle_is_a_flash() {
        let dark = [12, 14, 17];
        let frames = vec![
            (0, grab(dark)),
            (10, grab([255, 255, 255])),
            (20, grab(dark)),
        ];
        let all = Area {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        let found = analyse(&frames, all, all, true);
        assert!(found.page_flash() > 0.99);
        assert_eq!(found.worst_page_ms, 10);
        assert!(found.biggest_jump > 0.99);
        let calm = analyse(&[(0, grab(dark)), (10, grab(dark))], all, all, true);
        assert_eq!(calm.page_flash(), 0.0);
    }

    #[test]
    fn the_sheet_is_a_bmp() {
        let frames = vec![(0, grab([1, 2, 3])), (10, grab([200, 0, 0]))];
        let path = std::env::temp_dir().join("oxide-sheet-test.bmp");
        let times = contact_sheet(&frames, 8, &path).unwrap();
        assert_eq!(times, vec![0, 10]);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..2], b"BM");
        let _ = std::fs::remove_file(path);
    }
}
