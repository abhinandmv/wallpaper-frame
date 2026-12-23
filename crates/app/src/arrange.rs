//! "Arrange on real desktop": moving widgets around on the actual monitor. This is the logic,
//! without windows or drawing: what was hit, what is selected, dragged, moved or removed, and
//! what comes out in the end. Every move goes through [`wf_manager::widgets::layout`], like on
//! the manager's preview, so both snap and anchor alike. [`stage`] shows it.

use wf_manager::ipc::{Guides, MonitorInfo, PlacedWidget, Response, WidgetChange};
use wf_manager::widgets::{layout, place};
use wf_widgets::{Rect, Widget};

pub mod stage;

pub const TIP: &str = "Drag widgets anywhere. Corners resize, Alt turns off snapping.";

// Lengths in 96-dpi units.
const BUTTON_HEIGHT: f32 = 36.0;
const TIP_WIDTH: f32 = 410.0;
const GAP: f32 = 10.0;
/// Room around the bar.
const EDGE: f32 = 16.0;
/// A corner handle's middle is this far outside the corner, and it can be grabbed this far around.
pub const HANDLE_OUT: f32 = 4.0;
const HANDLE_REACH: f32 = 12.0;
/// How far the mouse must go, in pixels, before a press is a drag and not a click.
const DRAG_FROM: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    /// Go on to the next monitor.
    Next,
    Cancel,
    Done,
}

impl Button {
    fn width(self) -> f32 {
        match self {
            Button::Next => 130.0,
            Button::Cancel | Button::Done => 82.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Focus {
    Nothing,
    /// The selected widget.
    Widget(String),
    Button(Button),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    /// An arrow key, as a direction.
    Arrow(i32, i32),
    Tab,
    Delete,
    Enter,
    Space,
    Escape,
}

/// What the user did. Points are pixels from the monitor's top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Press(i32, i32),
    Move(i32, i32),
    Release(i32, i32),
    /// Something took the mouse away: a drag ends where it is.
    MouseLost,
    /// Snapping goes off while Alt is held.
    Snap(bool),
    Key { key: Key, shift: bool },
    Close,
}

/// What an [`Input`] led to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Nothing,
    Redraw,
    /// Another monitor's turn: see [`Board::monitor`].
    Switch,
    Done,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Arrow,
    Hand,
    Move,
    /// Resizing towards the top left or bottom right.
    Nwse,
    Nesw,
}

/// Which corner: (left, top).
type Corner = (bool, bool);
const CORNERS: [Corner; 4] = [(true, true), (false, true), (true, false), (false, false)];

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Button(Button),
    Bar,
    Corner(String, Corner),
    Widget(String),
    Desktop,
}

/// The floating bar, in pixels on the monitor.
#[derive(Debug, PartialEq)]
pub struct Bar {
    pub rect: Rect,
    pub tip: Rect,
    pub buttons: Vec<(Button, Rect)>,
}

struct Drag {
    id: String,
    corner: Option<Corner>,
    /// Where the mouse went down, and is now.
    pressed: (i32, i32),
    mouse: (i32, i32),
    /// What it drags (the widget's top left, or the corner), as it was then.
    from: (i32, i32),
    /// The widgets as they were then. Every step starts from these, so rounding never adds up.
    before: Vec<Widget>,
    moved: bool,
}

pub struct Board {
    monitors: Vec<MonitorInfo>,
    /// The monitor being arranged.
    at: usize,
    before: Vec<Widget>,
    widgets: Vec<Widget>,
    placed: Vec<PlacedWidget>,
    focus: Focus,
    drag: Option<Drag>,
    /// Button the mouse went down on.
    pressed: Option<Button>,
    snap: bool,
    guides: Guides,
    /// The bar is at the bottom, out of the way of a widget at the top.
    low: bool,
}

impl Board {
    /// Starts on `monitor`, or the main one if it is gone; `None` without any monitor.
    pub fn new(widgets: Vec<Widget>, monitors: Vec<MonitorInfo>, monitor: &str) -> Option<Self> {
        let at = monitors.iter().position(|m| m.id == monitor).or(monitors.iter().position(|m| m.primary)).unwrap_or(0);
        monitors.get(at)?;
        let mut board = Self {
            placed: place(&widgets, &monitors),
            monitors,
            at,
            before: widgets.clone(),
            widgets,
            focus: Focus::Nothing,
            drag: None,
            pressed: None,
            snap: true,
            guides: Guides::default(),
            low: false,
        };
        board.clear_bar();
        Some(board)
    }

    pub fn monitor(&self) -> &MonitorInfo {
        &self.monitors[self.at]
    }

    /// All widgets as they are now, on every monitor.
    pub fn widgets(&self) -> &[Widget] {
        &self.widgets
    }

    pub fn focus(&self) -> &Focus {
        &self.focus
    }

    pub fn guides(&self) -> &Guides {
        &self.guides
    }

    /// Pixels per 96-dpi unit.
    pub fn scale(&self) -> f32 {
        self.monitor().dpi.max(1) as f32 / 96.0
    }

    /// The selected widget's box.
    pub fn selected(&self) -> Option<Rect> {
        match &self.focus {
            Focus::Widget(id) => self.box_of(id),
            _ => None,
        }
    }

    pub fn label(&self, button: Button) -> String {
        match button {
            Button::Next => format!("Show {}", self.monitors[self.next()].name),
            Button::Cancel => "Cancel".into(),
            Button::Done => "Done".into(),
        }
    }

    /// What to save: widgets that changed, and the ids of removed ones.
    pub fn result(&self) -> (Vec<Widget>, Vec<String>) {
        let changed = self.widgets.iter().filter(|w| !self.before.contains(w)).cloned().collect();
        let gone = |b: &&Widget| !self.widgets.iter().any(|w| w.id == b.id);
        (changed, self.before.iter().filter(gone).map(|w| w.id.clone()).collect())
    }

    /// Goes to the monitor `id`; false when it is there already or unknown.
    pub fn show(&mut self, id: &str) -> bool {
        match self.monitors.iter().position(|m| m.id == id) {
            Some(at) if at != self.at => {
                self.go_to(at);
                true
            }
            _ => false,
        }
    }

    fn next(&self) -> usize {
        (self.at + 1) % self.monitors.len()
    }

    fn go_to(&mut self, at: usize) {
        self.end_drag();
        self.at = at;
        // Pressed with the keyboard, the button stays under the user's fingers.
        if matches!(self.focus, Focus::Widget(_)) {
            self.focus = Focus::Nothing;
        }
        self.low = false;
        self.clear_bar();
    }

    pub fn apply(&mut self, input: Input) -> Act {
        match input {
            Input::Press(x, y) => self.press(x, y),
            Input::Move(x, y) => match &mut self.drag {
                Some(d) => {
                    d.mouse = (x, y);
                    d.moved |= (x - d.pressed.0).abs().max((y - d.pressed.1).abs()) >= DRAG_FROM;
                    self.follow()
                }
                None => Act::Nothing,
            },
            Input::Snap(on) if on != self.snap => {
                self.snap = on;
                self.follow()
            }
            Input::Snap(_) => Act::Nothing,
            Input::Release(x, y) => {
                let over = self.pressed.take().filter(|b| self.hit((x, y)) == Hit::Button(*b));
                self.end_drag();
                over.map_or(Act::Redraw, |b| self.push(b))
            }
            Input::MouseLost => {
                self.pressed = None;
                self.end_drag();
                Act::Redraw
            }
            Input::Key { key: Key::Escape, .. } | Input::Close => Act::Cancel,
            Input::Key { key, shift } if self.drag.is_none() => self.key(key, shift),
            Input::Key { .. } => Act::Nothing,
        }
    }

    pub fn pointer(&self, x: i32, y: i32) -> Pointer {
        let corner = |(left, top): Corner| if left == top { Pointer::Nwse } else { Pointer::Nesw };
        match &self.drag {
            Some(d) => d.corner.map_or(Pointer::Move, corner),
            None => match self.hit((x, y)) {
                Hit::Button(_) => Pointer::Hand,
                Hit::Corner(_, c) => corner(c),
                Hit::Widget(_) => Pointer::Move,
                Hit::Bar | Hit::Desktop => Pointer::Arrow,
            },
        }
    }

    pub fn bar(&self) -> Bar {
        self.bar_at(self.low)
    }

    fn bar_at(&self, low: bool) -> Bar {
        let m = self.monitor();
        let s = self.scale();
        let px = |units: f32| (units * s).round() as i32;
        let (gap, edge, tall) = (px(GAP), px(EDGE), px(BUTTON_HEIGHT));
        let shown: &[Button] =
            if self.monitors.len() > 1 { &[Button::Next, Button::Cancel, Button::Done] } else { &[Button::Cancel, Button::Done] };
        let buttons_wide: i32 = shown.iter().map(|b| px(b.width()) + gap).sum();
        let room = m.width - 2 * edge;
        // On a narrow monitor the tip gets a line of its own.
        let one_line = edge + px(TIP_WIDTH) + gap + buttons_wide <= room;
        let wide = if one_line { edge + px(TIP_WIDTH) + gap + buttons_wide } else { (edge + px(TIP_WIDTH) + edge).max(gap + buttons_wide).min(room) };
        let high = if one_line { tall + 2 * gap } else { 2 * tall + 2 * gap };
        let top = if low { m.height - m.reserved_bottom.max(0) - edge - high } else { edge };
        let rect = Rect::new((m.width - wide) / 2, top, wide, high);
        let tip = Rect::new(rect.x + edge, rect.y + gap, px(TIP_WIDTH).min(wide - 2 * edge), tall);
        let mut x = rect.x + wide - buttons_wide;
        let y = rect.y + high - gap - tall;
        let buttons = shown
            .iter()
            .map(|&b| {
                let r = Rect::new(x, y, px(b.width()), tall);
                x += r.width + gap;
                (b, r)
            })
            .collect();
        Bar { rect, tip, buttons }
    }

    /// Moves the bar to the other end of the screen when it covers a widget and wouldn't there.
    fn clear_bar(&mut self) {
        let covers = |low| {
            let bar = self.bar_at(low).rect;
            self.here().any(|p| overlap(bar, rect_of(p)))
        };
        if covers(self.low) && !covers(!self.low) {
            self.low = !self.low;
        }
    }

    /// The visible widgets on this monitor, back to front.
    fn here(&self) -> impl DoubleEndedIterator<Item = &PlacedWidget> {
        let on = |p: &&PlacedWidget| p.monitor == self.monitor().id && self.widgets.iter().any(|w| w.id == p.id && w.enabled);
        self.placed.iter().filter(on)
    }

    fn box_of(&self, id: &str) -> Option<Rect> {
        self.here().find(|p| p.id == id).map(rect_of)
    }

    fn hit(&self, at: (i32, i32)) -> Hit {
        let bar = self.bar();
        if let Some((b, _)) = bar.buttons.iter().find(|(_, r)| inside(*r, at)) {
            return Hit::Button(*b);
        }
        if inside(bar.rect, at) {
            return Hit::Bar;
        }
        // The selected widget comes first, even under another one.
        if let (Focus::Widget(id), Some(r)) = (&self.focus, self.selected()) {
            let reach = HANDLE_REACH * self.scale();
            let near = |c: &Corner| {
                let (x, y) = handle(r, *c, self.scale());
                (at.0 as f32 - x).abs().max((at.1 as f32 - y).abs()) <= reach
            };
            if let Some(c) = CORNERS.into_iter().find(near) {
                return Hit::Corner(id.clone(), c);
            }
            if inside(r, at) {
                return Hit::Widget(id.clone());
            }
        }
        self.here().rev().find(|p| inside(rect_of(p), at)).map_or(Hit::Desktop, |p| Hit::Widget(p.id.clone()))
    }

    fn press(&mut self, x: i32, y: i32) -> Act {
        self.end_drag();
        let (id, corner) = match self.hit((x, y)) {
            Hit::Button(b) => {
                self.pressed = Some(b);
                return Act::Nothing;
            }
            Hit::Bar => return Act::Nothing,
            Hit::Desktop => {
                self.focus = Focus::Nothing;
                return Act::Redraw;
            }
            Hit::Corner(id, c) => (id, Some(c)),
            Hit::Widget(id) => (id, None),
        };
        let Some(r) = self.box_of(&id) else { return Act::Nothing };
        let from = match corner {
            Some((left, top)) => (if left { r.x } else { r.x + r.width }, if top { r.y } else { r.y + r.height }),
            None => (r.x, r.y),
        };
        self.focus = Focus::Widget(id.clone());
        self.drag = Some(Drag { id, corner, pressed: (x, y), mouse: (x, y), from, before: self.widgets.clone(), moved: false });
        Act::Redraw
    }

    /// Puts the dragged widget where the mouse is now.
    fn follow(&mut self) -> Act {
        let Some(d) = self.drag.as_ref().filter(|d| d.moved) else { return Act::Nothing };
        let to = (d.from.0 + d.mouse.0 - d.pressed.0, d.from.1 + d.mouse.1 - d.pressed.1);
        let (id, snap) = (d.id.clone(), self.snap);
        let change = match d.corner {
            Some((left, top)) => WidgetChange::Resize { id, left, top, to, snap },
            None => WidgetChange::Move { id, to, snap },
        };
        self.change(d.before.clone(), change);
        Act::Redraw
    }

    /// `change` made to `from` becomes the current state.
    fn change(&mut self, from: Vec<Widget>, change: WidgetChange) {
        if let Response::WidgetLayout { widget: Some(new), placed, guides } = layout(from, Some(change), &self.monitors) {
            if let Some(w) = self.widgets.iter_mut().find(|w| w.id == new.id) {
                *w = new;
            }
            (self.placed, self.guides) = (placed, guides);
        }
    }

    fn end_drag(&mut self) {
        self.guides = Guides::default();
        if self.drag.take().is_some_and(|d| d.moved) {
            self.clear_bar();
        }
    }

    fn push(&mut self, button: Button) -> Act {
        match button {
            Button::Next => {
                self.go_to(self.next());
                Act::Switch
            }
            Button::Cancel => Act::Cancel,
            Button::Done => Act::Done,
        }
    }

    fn key(&mut self, key: Key, shift: bool) -> Act {
        match (key, self.focus.clone()) {
            (Key::Enter | Key::Space, Focus::Button(b)) => self.push(b),
            (Key::Enter, _) => Act::Done,
            (Key::Tab, _) => {
                self.focus = self.after_focus(shift);
                Act::Redraw
            }
            (Key::Delete, Focus::Widget(id)) => {
                self.widgets.retain(|w| w.id != id);
                self.placed = place(&self.widgets, &self.monitors);
                self.focus = Focus::Nothing;
                Act::Redraw
            }
            (Key::Arrow(dx, dy), Focus::Widget(id)) => {
                let Some(r) = self.box_of(&id) else { return Act::Nothing };
                let by = if shift { 10.0 } else { 1.0 } * self.scale();
                let step = |at: i32, d: i32| (at as f32 + d as f32 * by).round() as i32;
                self.change(self.widgets.clone(), WidgetChange::Move { id, to: (step(r.x, dx), step(r.y, dy)), snap: false });
                Act::Redraw
            }
            _ => Act::Nothing,
        }
    }

    /// Tab goes through the widgets, then the bar's buttons, then round again.
    fn after_focus(&self, back: bool) -> Focus {
        let widgets = self.here().map(|p| Focus::Widget(p.id.clone()));
        let all: Vec<Focus> = widgets.chain(self.bar().buttons.iter().map(|(b, _)| Focus::Button(*b))).collect();
        let next = match (all.iter().position(|f| *f == self.focus), back) {
            (Some(i), false) => i + 1,
            (Some(i), true) => i + all.len() - 1,
            (None, false) => 0,
            (None, true) => all.len() - 1,
        };
        all[next % all.len()].clone()
    }
}

/// Middle of a corner handle of the box `r`.
pub fn handle(r: Rect, (left, top): Corner, scale: f32) -> (f32, f32) {
    let out = HANDLE_OUT * scale;
    let at = |start: i32, len: i32, first: bool| if first { start as f32 - out } else { (start + len) as f32 + out };
    (at(r.x, r.width, left), at(r.y, r.height, top))
}

/// The middles of all four handles.
pub fn handles(r: Rect, scale: f32) -> [(f32, f32); 4] {
    CORNERS.map(|c| handle(r, c, scale))
}

fn rect_of(p: &PlacedWidget) -> Rect {
    Rect::new(p.x, p.y, p.width, p.height)
}

fn inside(r: Rect, (x, y): (i32, i32)) -> bool {
    (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
}

fn overlap(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

#[cfg(test)]
mod tests;
