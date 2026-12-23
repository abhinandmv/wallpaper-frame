//! Desktop widgets: one see-through window per monitor that has any, above the wallpaper
//! windows and behind the icons, with a small surface per widget on it. A widget is redrawn
//! only when what it shows changes ([`Content`]); moving one only changes an offset. What
//! they show, where, and when they run is wf-widgets' logic; [`draw`] paints it.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::HWND;
use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, LOCALE_SMONTHDAY, TIME_NOSECONDS, TIME_NOTIMEMARKER,
};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows::core::{PCWSTR, w};
use wf_media::{MediaWatcher, NowPlaying, Playback};
use wf_pause::Verdict;
use wf_system::stats::{Battery, Readings, Sampler, Want};
use wf_widgets::{Area, Conditions, Content, Line, Needs, Rect, Size, Widget, WidgetKind};

use crate::desktop;
use crate::gpu::{Gpu, Overlay, OverlayRoot};
use crate::system::Monitor;
use draw::Look;

pub mod draw;

/// How often CPU, memory, network and battery are read.
const SAMPLE_EVERY: Duration = Duration::from_secs(2);
/// CPU and network need two readings; the second comes this soon after the first.
const FIRST_SAMPLE_GAP: Duration = Duration::from_millis(500);
/// How long a now-playing watcher that just started may take to find the current song.
const SONG_GRACE: Duration = Duration::from_secs(1);
const BARS: usize = 48;

struct Item {
    widget: Widget,
    /// The widget's box on its monitor. The surface is bigger by [`draw::pad`] on each side.
    rect: Rect,
    look: Look,
    overlay: Overlay,
    /// `None` until there is something to show.
    content: Option<Content>,
    /// `content` is on screen, with the current `look`.
    drawn: bool,
    runs: bool,
}

/// One monitor's widget window.
struct Layer {
    monitor: String,
    // Field order matters: the surfaces go before the window.
    items: Vec<Item>,
    root: OverlayRoot,
    /// `None` while its widgets are being arranged: then they hang on the arrange view.
    window: Option<Window>,
}

/// One of our windows, destroyed when dropped.
pub struct Window(pub HWND);

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: destroys our own window.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// Latest values, shared by every widget that shows them.
#[derive(Default)]
struct Values {
    time: String,
    date: String,
    readings: Readings,
    bars: Vec<u8>,
}

#[derive(Default)]
pub struct Widgets {
    layers: Vec<Layer>,
    pen: Option<draw::Pen>,
    values: Values,
    next_clock: Option<Instant>,
    sampler: Option<Sampler>,
    want: Want,
    next_sample: Option<Instant>,
    /// Until then "no song" may only mean the watcher hasn't looked yet.
    song_grace: Option<Instant>,
    /// Something may have changed: compare every running widget with what it shows.
    look_again: bool,
    /// Surfaces came, went or moved since the last [`Gpu::commit`].
    uncommitted: bool,
    /// Windows whose widgets moved to another one, kept until that shows them.
    left: Vec<Layer>,
}

impl Widgets {
    /// Matches windows and surfaces to the settings and monitors. Keeps what still fits, so
    /// it is cheap to call whenever something might have changed. `stage` is the monitor being
    /// arranged and where its widgets go meanwhile.
    pub fn sync(&mut self, gpu: &Gpu, target: desktop::Target, monitors: &[Monitor], list: &[Widget], stage: Option<(&str, &OverlayRoot)>) {
        let ids: Vec<&str> = monitors.iter().map(|m| m.id.as_str()).collect();
        let main = monitors.iter().find(|m| m.primary).or(monitors.first()).map_or("", |m| m.id.as_str());
        let mut old = std::mem::take(&mut self.layers);
        for m in monitors {
            let here: Vec<&Widget> = list.iter().filter(|w| w.enabled && wf_widgets::monitor_for(w, &ids, main) == m.id).collect();
            if here.is_empty() {
                continue;
            }
            let stage = stage.filter(|s| s.0 == m.id).map(|s| s.1);
            let mut kept = old.iter().position(|l| l.monitor == m.id).map(|i| old.swap_remove(i));
            let mut layer = match kept.take_if(|l| l.hangs_on(stage)) {
                Some(layer) => layer,
                None => {
                    let Some(mut new) = Layer::new(gpu, target, m, stage) else { continue };
                    if let Some(mut from) = kept {
                        new.items = std::mem::take(&mut from.items);
                        new.items.retain_mut(|i| i.overlay.hang_on(&new.root).is_ok());
                        self.left.push(from);
                    }
                    new
                }
            };
            let mut before = std::mem::take(&mut layer.items);
            for w in here {
                let kept = before.iter().position(|i| i.widget.id == w.id && i.widget.kind == w.kind).map(|i| before.swap_remove(i));
                layer.items.extend(place(gpu, &layer.root, kept, w, m));
            }
            self.layers.push(layer);
        }
        if self.layers.is_empty() {
            *self = Self::default();
        } else if self.pen.is_none() {
            self.pen = draw::Pen::new().ok();
        }
        self.look_again = true;
        self.uncommitted = true;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn windows(&self) -> Vec<HWND> {
        self.layers.iter().filter_map(|l| l.window.as_ref()).map(|w| w.0).collect()
    }

    /// Starts and stops widgets; `conditions` tells what is going on on a monitor.
    pub fn set_conditions(&mut self, conditions: impl Fn(&str) -> Conditions, now: Instant) {
        let mut started = false;
        for layer in &mut self.layers {
            let c = conditions(&layer.monitor);
            for item in &mut layer.items {
                let runs = wf_widgets::runs(item.widget.kind, c);
                started |= runs && !item.runs;
                item.runs = runs;
            }
        }
        let clocks = self.running().any(|w| matches!(w.kind, WidgetKind::Clock | WidgetKind::Date));
        self.next_clock = if clocks && started { Some(now) } else { self.next_clock.filter(|_| clocks) };
        let want = want(self.needs());
        if want == Want::default() {
            self.sampler = None;
            self.next_sample = None;
        } else if self.sampler.is_none() || want != self.want {
            self.sampler.get_or_insert_default();
            self.next_sample = Some(now);
        }
        self.want = want;
        self.look_again |= started;
    }

    fn running(&self) -> impl Iterator<Item = &Widget> {
        self.layers.iter().flat_map(|l| &l.items).filter(|i| i.runs).map(|i| &i.widget)
    }

    pub fn needs(&self) -> Needs {
        wf_widgets::needs(self.running())
    }

    /// The now-playing watcher just started.
    pub fn media_started(&mut self, now: Instant) {
        self.song_grace = (!self.layers.is_empty()).then(|| now + SONG_GRACE);
    }

    /// Something about the current song changed; while it plays this comes every second.
    pub fn media_changed(&mut self) {
        self.look_again = true;
    }

    /// New audio levels (left then right); true while the bars are flat.
    pub fn hear(&mut self, levels: &[f32]) -> bool {
        let bars = wf_widgets::bars(&spectrum_bars(levels));
        if bars != self.values.bars {
            self.values.bars = bars;
            self.look_again = true;
        }
        self.values.bars.iter().all(|&b| b == 0)
    }

    /// Tries surfaces again that couldn't be drawn. Call it now and then.
    pub fn retry(&mut self) {
        self.look_again |= self.layers.iter().flat_map(|l| &l.items).any(|i| !i.drawn && i.content.is_some());
    }

    /// When [`Self::update`] has something to do next, besides what the other calls report.
    pub fn next_due(&self) -> Option<Instant> {
        [self.next_clock, self.next_sample, self.song_grace].into_iter().flatten().min()
    }

    /// Reads values that are due and redraws the widgets whose content changed.
    pub fn update(&mut self, gpu: &Gpu, now: Instant, media: Option<&MediaWatcher>) {
        if self.layers.is_empty() || !(self.look_again || self.next_due().is_some_and(|t| t <= now)) {
            return;
        }
        self.look_again = false;
        if self.next_clock.is_some_and(|t| t <= now) {
            self.values.time = time_text();
            self.values.date = date_text();
            // shortcut: changing the PC's time or regional format shows within a minute; handle
            // WM_TIMECHANGE and WM_SETTINGCHANGE if that bothers anyone.
            self.next_clock = Some(now + until_next_minute(SystemTime::now()));
        }
        if let Some(sampler) = &mut self.sampler
            && self.next_sample.is_some_and(|t| t <= now)
        {
            let got = sampler.sample(self.want);
            let first = (self.want.cpu && got.cpu.is_none()) || (self.want.network && got.network.is_none());
            self.next_sample = Some(now + if first { FIRST_SAMPLE_GAP } else { SAMPLE_EVERY });
            self.values.readings = newer(got, self.values.readings);
        }
        self.song_grace = self.song_grace.filter(|t| *t > now);
        let song = if self.needs().now_playing { song(media.and_then(MediaWatcher::latest).as_ref(), self.song_grace.is_some()) } else { None };

        let Some(pen) = &self.pen else { return };
        for item in self.layers.iter_mut().flat_map(|l| &mut l.items) {
            let kind = item.widget.kind;
            // A visualizer added while the wallpaper is paused still shows its flat bars.
            if item.runs || (item.content.is_none() && kind == WidgetKind::Visualizer) {
                let fresh = if kind == WidgetKind::NowPlaying { song.clone() } else { self.values.content(kind) };
                if fresh.is_some() && fresh != item.content {
                    item.content = fresh;
                    item.drawn = false;
                }
            }
            if let Some(content) = &item.content
                && !item.drawn
            {
                let size = (item.rect.width as f32, item.rect.height as f32);
                item.drawn = pen.draw(gpu, &item.overlay, size, &item.look, content).is_ok();
            }
        }
        if std::mem::take(&mut self.uncommitted) {
            let _ = gpu.commit(); // new surfaces replace old ones only now, with a picture in them
            if !self.left.is_empty() {
                // SAFETY: waits for the window manager's next frame, which shows the commit.
                let _ = unsafe { DwmFlush() };
                self.left.clear();
            }
        }
    }
}

impl Layer {
    fn new(gpu: &Gpu, target: desktop::Target, m: &Monitor, stage: Option<&OverlayRoot>) -> Option<Self> {
        let (root, window) = match stage {
            Some(root) => (root.clone(), None),
            None => {
                let window = Window(desktop::create_widget_window(target, m.rect)?);
                (gpu.overlay_root(window.0, true).ok()?, Some(window))
            }
        };
        Some(Self { monitor: m.id.clone(), items: Vec::new(), root, window })
    }

    /// Whether its widgets are where they belong: on `stage`, or without one on the desktop.
    fn hangs_on(&self, stage: Option<&OverlayRoot>) -> bool {
        match stage {
            Some(root) => self.root == *root,
            None => self.window.is_some(),
        }
    }
}

/// Lays `w` out on `m`, reusing its surface from last time when the size is the same.
fn place(gpu: &Gpu, root: &OverlayRoot, kept: Option<Item>, w: &Widget, m: &Monitor) -> Option<Item> {
    let (rect, look) = layout(w, m);
    let pad = draw::pad(look.scale);
    let at = (rect.x - pad, rect.y - pad);
    let (content, runs) = match kept {
        Some(mut item) if (item.rect.width, item.rect.height, item.look.scale) == (rect.width, rect.height, look.scale) => {
            if (item.rect.x, item.rect.y) != (rect.x, rect.y) {
                let _ = item.overlay.move_to(at.0, at.1);
            }
            item.drawn &= item.look == look;
            (item.widget, item.rect, item.look) = (w.clone(), rect, look);
            return Some(item);
        }
        Some(item) => (item.content, item.runs),
        None => (None, false),
    };
    let size = ((rect.width + 2 * pad) as u32, (rect.height + 2 * pad) as u32);
    let overlay = gpu.overlay(root, at, size).ok()?;
    Some(Item { widget: w.clone(), rect, look, overlay, content, drawn: false, runs })
}

/// Where `w` goes on `m`, and how it looks there.
fn layout(w: &Widget, m: &Monitor) -> (Rect, Look) {
    let area = Area {
        size: Size::new(m.rect.right - m.rect.left, m.rect.bottom - m.rect.top),
        scale: m.dpi as f32 / 96.0,
        // shortcut: only a taskbar at the bottom is kept clear; wf_widgets::Area needs the other
        // sides for Windows 10 taskbars moved there.
        reserved_bottom: m.rect.bottom - m.work.bottom,
    };
    let rect = wf_widgets::resolve(w, &area);
    let rgb = u32::from_str_radix(w.color.trim_start_matches('#'), 16).unwrap_or(0xff_ffff);
    let look = Look {
        px: wf_widgets::font_px(w, rect, &area),
        scale: area.scale,
        align: w.anchor_x,
        family: w.font_family.clone(),
        weight: wf_widgets::font_weight(w, Line::Body),
        title_weight: wf_widgets::font_weight(w, Line::Title),
        rgb,
        opacity: w.opacity,
    };
    (rect, look)
}

/// What is going on around widgets on a monitor, from the UI's decision for it.
pub fn conditions(verdict: Verdict, hidden: bool) -> Conditions {
    // The UI sends one flag for every reason widgets can't be seen; `runs` treats them alike.
    Conditions { session_away: hidden, wallpaper_paused: matches!(verdict, Verdict::Pause(_)), ..Conditions::default() }
}

fn want(n: Needs) -> Want {
    Want { cpu: n.system, memory: n.system, network: n.network, battery: n.battery }
}

/// `got`, with `before` where a reading is missing.
fn newer(got: Readings, before: Readings) -> Readings {
    Readings {
        cpu: got.cpu.or(before.cpu),
        memory: got.memory.or(before.memory),
        network: got.network.or(before.network),
        battery: got.battery.or(before.battery),
    }
}

impl Values {
    /// What a `kind` widget shows; `None` while that isn't known yet.
    fn content(&self, kind: WidgetKind) -> Option<Content> {
        Some(match kind {
            WidgetKind::Clock => Content::Clock { text: self.time.clone() },
            WidgetKind::Date => Content::Date { text: self.date.clone() },
            WidgetKind::System => Content::System {
                cpu_pct: wf_widgets::percent(self.readings.cpu?),
                mem_pct: wf_widgets::percent(self.readings.memory?.percent as f32),
            },
            WidgetKind::Network => {
                let n = self.readings.network?;
                Content::Network { down: wf_widgets::speed(n.download), up: wf_widgets::speed(n.upload) }
            }
            WidgetKind::Battery => match self.readings.battery? {
                Battery::Absent => Content::NoBattery,
                Battery::Present { percent, charging, .. } => Content::Battery { pct: percent, charging },
            },
            WidgetKind::Visualizer if self.bars.is_empty() => Content::Visualizer { bars: vec![0; BARS] },
            WidgetKind::Visualizer => Content::Visualizer { bars: self.bars.clone() },
            WidgetKind::NowPlaying => return None, // see `song`
        })
    }
}

/// What a now-playing widget shows; `None` while the watcher is still looking.
fn song(now: Option<&NowPlaying>, looking: bool) -> Option<Content> {
    match now.filter(|n| !n.title.is_empty() && !matches!(n.status, Playback::Closed | Playback::Stopped)) {
        Some(n) => Some(Content::NowPlaying {
            title: n.title.clone(),
            artist: n.artist.clone(),
            progress: wf_widgets::progress(n.position_now(), n.duration()),
        }),
        None => (!looking).then_some(Content::NothingPlaying),
    }
}

/// Left and right levels, low to high, as one row of bars: the louder side, and the loudest
/// of the bands a bar covers.
fn spectrum_bars(levels: &[f32]) -> Vec<f32> {
    let (left, right) = levels.split_at(levels.len() / 2);
    let bands: Vec<f32> = left.iter().zip(right).map(|(l, r)| l.max(*r)).collect();
    let n = bands.len();
    (0..BARS).map(|i| bands[i * n / BARS..((i + 1) * n).div_ceil(BARS)].iter().copied().fold(0.0, f32::max)).collect()
}

fn until_next_minute(now: SystemTime) -> Duration {
    let t = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    Duration::from_secs(wf_widgets::next_clock_wake(t.as_secs())) - Duration::from_nanos(t.subsec_nanos().into())
}

/// Text from one of Windows' formatting functions, which return its length with the final NUL.
fn formatted(format: impl FnOnce(&mut [u16]) -> i32) -> String {
    let mut buf = [0u16; 128];
    let n = format(&mut buf);
    String::from_utf16_lossy(&buf[..(n - 1).max(0) as usize])
}

/// The time the way Windows shows it for this user, digits only: the box has no room for AM / PM.
fn time_text() -> String {
    let flags = TIME_NOSECONDS | TIME_NOTIMEMARKER;
    // SAFETY: formats the current local time into a local buffer.
    formatted(|buf| unsafe { GetTimeFormatEx(PCWSTR::null(), flags, None, PCWSTR::null(), Some(buf)) })
}

/// Today's weekday, then day and month in this user's order. There is no room for the year.
fn date_text() -> String {
    // The pattern `DATE_MONTHDAY` stands for: GetDateFormatEx itself refuses that flag.
    let mut month_day = [0u16; 80];
    // SAFETY: reads a pattern into a local buffer, which stays terminated when nothing is written.
    unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SMONTHDAY, Some(&mut month_day)) };
    let date = |pattern: PCWSTR| {
        let none = ENUM_DATE_FORMATS_FLAGS(0);
        // SAFETY: formats today's date into a local buffer; `pattern` is terminated and outlives the call.
        formatted(|buf| unsafe { GetDateFormatEx(PCWSTR::null(), none, None, pattern, Some(buf), PCWSTR::null()) })
    };
    format!("{} {}", date(w!("dddd")), date(PCWSTR(month_day.as_ptr())))
}

#[cfg(test)]
mod tests;
