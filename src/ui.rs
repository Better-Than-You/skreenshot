//! Types shared by every screen. Coordinates are logical pixels in the compositor's global space
//! unless a name says otherwise.

use std::time::Duration;

use crate::canvas::Canvas;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.x + self.w && p.y < self.y + self.h
    }

    pub fn center(&self) -> Point {
        Point { x: self.x + self.w / 2.0, y: self.y + self.h / 2.0 }
    }

    pub fn translate(&self, dx: f32, dy: f32) -> Self {
        Self { x: self.x + dx, y: self.y + dy, ..*self }
    }

    /// Shrinks by `d` on every side; negative grows.
    pub fn inset(&self, d: f32) -> Self {
        Self { x: self.x + d, y: self.y + d, w: self.w - 2.0 * d, h: self.h - 2.0 * d }
    }
}

/// One monitor. `rect` is its place in the global logical space.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub name: String,
    pub rect: Rect,
    /// Mode size in physical pixels, for labels such as "1920×1080".
    pub pixels: (i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Enter,
    Space,
    Tab,
    BackTab,
    Left,
    Right,
    Up,
    Down,
    /// Lower-cased.
    Char(char),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
}

/// Pointer positions are global, and keep updating outside the surface while a button is held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Motion(Point),
    Press(Point),
    Release(Point),
    Leave,
    Key(Key, Mods),
    Mods(Mods),
}

#[derive(Debug, PartialEq)]
pub enum Flow<T> {
    /// Nothing visible changed.
    Idle,
    Redraw,
    Done(T),
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Crosshair,
    Move,
}

/// Something `overlay::run` can show. Screens never touch Wayland, so they can be unit tested.
pub trait Screen {
    type Out;

    /// All outputs the overlay covers, sent once before the first paint and again on change.
    fn outputs(&mut self, outputs: &[Output]);

    /// `on` is the output whose surface received the event.
    fn event(&mut self, on: &Output, event: Event) -> Flow<Self::Out>;

    /// Called after every wake-up, at least every 200 ms, for state that changes without input.
    fn tick(&mut self) -> Flow<Self::Out> {
        Flow::Idle
    }

    /// Paints one output. `canvas` starts fully transparent and uses coordinates local to `on`.
    /// `now` is time since the overlay opened. Returns true while an animation needs more frames.
    fn paint(&mut self, on: &Output, canvas: &mut Canvas, now: Duration) -> bool;

    fn cursor(&self) -> Cursor {
        Cursor::Default
    }
}
