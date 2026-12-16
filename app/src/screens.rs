//! Which screen is shared, and where a point on its picture is on the
//! desktop.
//!
//! One monitor at a time, the primary unless the person watching asks
//! for another, or every monitor together. A monitor to the left or
//! above the primary has a negative origin. A Retina display is more
//! pixels than points: the picture is the pixels, and the mouse is put
//! in the display's own points, so a click lands on the same place.
//!
//! The numbers are what the capture thread and the mouse share. Listing
//! the real monitors is each desktop's (`screen`).

use std::sync::Mutex;

/// A rectangle on the desktop. `x` and `y` may be negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }
    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }
}

/// One monitor. `pixels` is what is copied. `input` is where the mouse
/// goes. They match on Windows and X11. On a Mac, `pixels` is the
/// display's pixels and `input` is its point bounds (half as big on a
/// 2x Retina display).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub primary: bool,
    pub pixels: Rect,
    pub input: Rect,
}

/// What the person watching asked to see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// `n` is 1 for the primary, then the others.
    Screen(u8),
    All,
}

/// The monitors, primary first, then left to right and top to bottom.
/// Each one's number is where it landed.
pub fn arrange(mut monitors: Vec<Monitor>) -> Vec<Monitor> {
    monitors.retain(|m| m.pixels.width > 0 && m.pixels.height > 0 && m.input.width > 0 && m.input.height > 0);
    monitors.sort_by_key(|m| (!m.primary, m.input.y, m.input.x));
    monitors
}

/// The rectangle that holds every `rect`.
pub fn bounds(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    let mut rects = rects.into_iter();
    let first = rects.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.right(), first.bottom());
    for rect in rects {
        x0 = x0.min(rect.x);
        y0 = y0.min(rect.y);
        x1 = x1.max(rect.right());
        y1 = y1.max(rect.bottom());
    }
    let width = x1.saturating_sub(x0).max(0) as u32;
    let height = y1.saturating_sub(y0).max(0) as u32;
    (width > 0 && height > 0).then_some(Rect { x: x0, y: y0, width, height })
}

/// Which screen `want` is, now that these monitors are plugged in, and
/// the pixels to copy. A screen that was unplugged becomes the primary.
pub fn resolve(monitors: &[Monitor], want: Shown) -> (Shown, Rect) {
    let primary = monitors.iter().position(|m| m.primary).unwrap_or(0);
    if let Shown::Screen(n) = want {
        if let Some(monitor) = monitors.get(n.saturating_sub(1) as usize) {
            return (Shown::Screen(n), monitor.pixels);
        }
    }
    if matches!(want, Shown::All) {
        if let Some(rect) = bounds(monitors.iter().map(|m| m.pixels)) {
            return (Shown::All, rect);
        }
    }
    match monitors.get(primary).or_else(|| monitors.first()) {
        Some(monitor) => (Shown::Screen(primary as u8 + 1), monitor.pixels),
        None => (Shown::Screen(1), Rect { x: 0, y: 0, width: 1, height: 1 }),
    }
}

/// Where a point on the shared picture (`x` and `y` from 0 to 1, after
/// the black bars are taken off) is for the mouse.
pub fn aim(monitors: &[Monitor], shown: Shown, x: f64, y: f64) -> (i32, i32) {
    let (shown, pixels) = resolve(monitors, shown);
    let px = on_rect(pixels, x, y);
    match shown {
        Shown::Screen(n) => {
            let monitor = monitors.get(n.saturating_sub(1) as usize);
            monitor.map(|m| pixel_to_input(m, px)).unwrap_or(px)
        }
        Shown::All => {
            if let Some(monitor) = monitors.iter().find(|m| contains(m.pixels, px)) {
                pixel_to_input(monitor, px)
            } else {
                px
            }
        }
    }
}

/// `point` as Windows wants an absolute mouse move across the whole
/// virtual desktop: 0 is its left or top, 65535 its right or bottom.
pub fn windows_absolute(point: (i32, i32), desktop: Rect) -> (i32, i32) {
    let w = desktop.width.max(1) as f64;
    let h = desktop.height.max(1) as f64;
    let x = ((point.0 - desktop.x) as f64 / w * 65535.0).round() as i32;
    let y = ((point.1 - desktop.y) as f64 / h * 65535.0).round() as i32;
    (x.clamp(0, 65535), y.clamp(0, 65535))
}

fn on_rect(rect: Rect, x: f64, y: f64) -> (i32, i32) {
    let x = x.clamp(0.0, 1.0);
    let y = y.clamp(0.0, 1.0);
    let px = rect.x + (x * rect.width.saturating_sub(1) as f64).round() as i32;
    let py = rect.y + (y * rect.height.saturating_sub(1) as f64).round() as i32;
    (px, py)
}

fn contains(rect: Rect, (x, y): (i32, i32)) -> bool {
    x >= rect.x && y >= rect.y && x < rect.right() && y < rect.bottom()
}

fn pixel_to_input(monitor: &Monitor, (px, py): (i32, i32)) -> (i32, i32) {
    let pw = monitor.pixels.width.max(1) as f64;
    let ph = monitor.pixels.height.max(1) as f64;
    let fx = (px - monitor.pixels.x) as f64 / pw;
    let fy = (py - monitor.pixels.y) as f64 / ph;
    let ix = monitor.input.x + (fx * monitor.input.width as f64).round() as i32;
    let iy = monitor.input.y + (fy * monitor.input.height as f64).round() as i32;
    (ix, iy)
}

/// What is shared right now, for the capture thread and the mouse.
struct Live {
    monitors: Vec<Monitor>,
    want: Shown,
    shown: Shown,
    pixels: Rect,
    /// The whole desktop, in mouse coordinates. Windows maps an absolute
    /// move across this.
    desktop: Rect,
    count: u8,
    /// 0: every screen. Otherwise the screen's number.
    showing: u8,
    /// The person watching should be told: the screen changed.
    news: bool,
}

fn live() -> std::sync::MutexGuard<'static, Live> {
    static LIVE: Mutex<Live> = Mutex::new(Live {
        monitors: Vec::new(),
        want: Shown::Screen(1),
        shown: Shown::Screen(1),
        pixels: Rect { x: 0, y: 0, width: 1, height: 1 },
        desktop: Rect { x: 0, y: 0, width: 1, height: 1 },
        count: 1,
        showing: 1,
        news: false,
    });
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The person watching asked for this screen. 0 is every screen together.
pub fn choose(which: u8) {
    let mut live = live();
    let before = (live.count, live.showing);
    live.want = if which == 0 { Shown::All } else { Shown::Screen(which) };
    apply(&mut live);
    if (live.count, live.showing) != before {
        live.news = true;
    }
}

/// `monitors` is what's plugged in now. `true` when the screen being
/// shown, or how many there are, changed (a monitor unplugged, or they
/// asked for another): tell the person watching.
pub fn refresh(monitors: Vec<Monitor>) -> bool {
    let mut live = live();
    let monitors = arrange(monitors);
    let before = (live.count, live.showing);
    live.monitors = monitors;
    apply(&mut live);
    let changed = (live.count, live.showing) != before;
    if changed {
        live.news = true;
    }
    changed
}

/// The screen being shown changed since this was last called.
pub fn take_news() -> Option<(u8, u8)> {
    let mut live = live();
    if !live.news {
        return None;
    }
    live.news = false;
    Some((live.count, live.showing))
}

fn apply(live: &mut Live) {
    let (shown, pixels) = resolve(&live.monitors, live.want);
    live.shown = shown;
    live.pixels = pixels;
    live.count = live.monitors.len().clamp(1, 255) as u8;
    live.showing = match shown {
        Shown::All => 0,
        Shown::Screen(n) => n,
    };
    live.desktop = bounds(live.monitors.iter().map(|m| m.input)).unwrap_or(Rect { x: 0, y: 0, width: 1, height: 1 });
    if live.monitors.is_empty() {
        live.want = Shown::Screen(1);
    }
}

/// The pixels to copy now.
pub fn capture_rect() -> Rect {
    live().pixels
}

/// How many screens, and which is showing (0: all of them).
pub fn summary() -> (u8, u8) {
    let live = live();
    (live.count, live.showing)
}

/// Where a point on the picture is, for the mouse.
pub fn pointer(x: f64, y: f64) -> (i32, i32) {
    let live = live();
    if live.monitors.is_empty() {
        return on_rect(live.pixels, x, y);
    }
    aim(&live.monitors, live.shown, x, y)
}

/// That point as a Windows absolute move across the virtual desktop.
pub fn windows_move(x: f64, y: f64) -> (i32, i32) {
    let live = live();
    let point = if live.monitors.is_empty() { on_rect(live.pixels, x, y) } else { aim(&live.monitors, live.shown, x, y) };
    windows_absolute(point, live.desktop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(primary: bool, x: i32, y: i32, w: u32, h: u32) -> Monitor {
        let rect = Rect { x, y, width: w, height: h };
        Monitor { primary, pixels: rect, input: rect }
    }

    fn two() -> Vec<Monitor> {
        arrange(vec![mon(false, -1920, 0, 1920, 1080), mon(true, 0, 0, 1920, 1080)])
    }

    #[test]
    fn the_primary_is_screen_one_and_a_screen_to_its_left_is_screen_two() {
        let monitors = two();
        assert!(monitors[0].primary && monitors[0].input.x == 0);
        assert_eq!(monitors[1].input.x, -1920);
        let (shown, rect) = resolve(&monitors, Shown::Screen(1));
        assert_eq!(shown, Shown::Screen(1));
        assert_eq!(rect, Rect { x: 0, y: 0, width: 1920, height: 1080 });
    }

    #[test]
    fn a_point_on_the_left_screen_keeps_its_negative_origin() {
        let monitors = two();
        let (x, y) = aim(&monitors, Shown::Screen(2), 0.0, 0.0);
        assert_eq!((x, y), (-1920, 0));
        let (x, y) = aim(&monitors, Shown::Screen(2), 1.0, 1.0);
        assert_eq!((x, y), (-1920 + 1919, 1079));
        let desktop = bounds(monitors.iter().map(|m| m.input)).unwrap();
        let norm = windows_absolute((-960, 540), desktop);
        assert!((norm.0 - 16384).abs() < 2, "{norm:?}");
        let centre = windows_absolute((960, 540), desktop);
        assert!(centre.0 > 32000 && centre.1 > 16000 && centre.1 < 49000, "{centre:?}");
    }

    #[test]
    fn a_screen_above_the_primary_and_a_missing_one_falls_back() {
        let monitors = arrange(vec![mon(true, 0, 0, 1280, 800), mon(false, 0, -1080, 1920, 1080)]);
        assert_eq!(monitors[1].input.y, -1080);
        let (x, y) = aim(&monitors, Shown::Screen(2), 0.0, 1.0);
        assert_eq!(y, -1);
        assert_eq!(x, 0);
        let (shown, rect) = resolve(&monitors, Shown::Screen(9));
        assert_eq!(shown, Shown::Screen(1));
        assert_eq!(rect.width, 1280);
        let (_, all) = resolve(&monitors, Shown::All);
        assert_eq!(all, Rect { x: 0, y: -1080, width: 1920, height: 1880 });
    }

    #[test]
    fn a_retina_display_maps_a_pixel_onto_its_point() {
        let pixels = Rect { x: 0, y: 0, width: 2880, height: 1800 };
        let input = Rect { x: 0, y: 0, width: 1440, height: 900 };
        let side = Rect { x: 1440, y: 0, width: 1920, height: 1080 };
        let monitors = arrange(vec![
            Monitor { primary: true, pixels, input },
            Monitor { primary: false, pixels: side, input: side },
        ]);
        let (x, y) = aim(&monitors, Shown::Screen(1), 1.0, 0.5);
        assert_eq!((x, y), (1440, 450));
        let (x, y) = aim(&monitors, Shown::All, 0.0, 0.0);
        assert_eq!((x, y), (0, 0));
        let right = aim(&monitors, Shown::All, 1.0, 0.0);
        assert_eq!(right.0, 1440 + 1919);
    }
}
