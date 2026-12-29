//! Shows a `Screen` on layer-shell surfaces. The only file that talks Wayland.
//!
//! `Wl` is not generic: it queues input and output changes, and `run` drains the queue after each
//! dispatch and calls the screen. That keeps SCTK's `'static` handler bounds away from `S`.

use std::io;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
        Shape, WpCursorShapeDeviceV1,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler, cursor_shape::CursorShapeManager},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{ReadEventsGuard, WaylandError},
    globals::{GlobalList, registry_queue_init},
    protocol::{
        wl_keyboard::WlKeyboard, wl_output::WlOutput, wl_pointer::WlPointer, wl_seat::WlSeat, wl_shm,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use crate::canvas::{Canvas, Order};
use crate::theme::Color;
use crate::ui::{Cursor, Event, Flow, Key, Mods, Output, Point, Rect, Screen};

const NO_DISPLAY: &str = "No Wayland display found. skreenshot needs a Wayland session.";
const NO_LAYER_SHELL: &str = "This compositor has no wlr-layer-shell support, which skreenshot needs.";
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// Gap between the area and the frame's line (4 px) plus the line's width (2 px).
const FRAME_OUT: f32 = 6.0;
const FRAME_RADIUS: f32 = 10.0;
const FRAME_WIDTH: f32 = 2.0;
const FRAME_DASH: f32 = 16.0;
const FRAME_GAP: f32 = 12.0;
/// How long one wait for Wayland events lasts before `alive` is checked again.
const FRAME_POLL_MS: i32 = 200;

/// Set by the SIGUSR1 handler. Never reset, so every later overlay in the process closes too.
static CLOSE: AtomicBool = AtomicBool::new(false);

extern "C" fn on_close_signal(_: libc::c_int) {
    CLOSE.store(true, Ordering::SeqCst);
}

/// Makes SIGUSR1 close a running overlay: `run` then returns `Ok(None)`. The handler only stores a
/// flag, and the flag is checked between waits, so a signal interrupts the wait and does not
/// need a Wayland call.
pub fn close_on_signal() {
    // SAFETY: the handler only performs an atomic store, which is async-signal-safe. The struct is
    // zeroed and then given a valid handler and an empty mask.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_close_signal as *const () as libc::sighandler_t;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = 0;
        libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// One surface on the output the compositor picks, which is the focused one.
    Focused,
    /// One surface per output.
    All,
}

/// Blocks until the screen finishes. `Ok(None)` means cancelled. On return every surface is gone
/// from the display, so a capture started now does not contain the overlay.
pub fn run<S: Screen>(screen: &mut S, scope: Scope) -> Result<Option<S::Out>, String> {
    crate::canvas::load_fonts()?;
    run_until(screen, scope, None)
}

/// `until` is a test deadline: the loop returns `Ok(None)` once it passes. Frames keep arriving
/// while the screen asks for them, so the check runs even with no input.
fn run_until<S: Screen>(
    screen: &mut S,
    scope: Scope,
    until: Option<Instant>,
) -> Result<Option<S::Out>, String> {
    let conn = Connection::connect_to_env().map_err(|_| NO_DISPLAY.to_owned())?;
    let (globals, mut queue): (GlobalList, EventQueue<Wl>) =
        registry_queue_init(&conn).map_err(|e| format!("Could not read Wayland globals: {e}"))?;
    let qh = queue.handle();
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|_| NO_LAYER_SHELL.to_owned())?;
    let mut wl = Wl::new(&globals, &qh, layer_shell, scope, false)?;

    // The first roundtrip learns the globals, the second the output details.
    for _ in 0..2 {
        queue.roundtrip(&mut wl).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
    }
    wl.create_surfaces(&qh)?;

    let outcome = event_loop(screen, &mut wl, &mut queue, &qh, until, &conn);
    wl.finish(&conn, &mut queue);
    outcome
}

/// Draws a dashed frame around `area` in `color` until `alive()` is false, then removes it. The
/// frame lives outside `area`, so a recording of `area` never contains it.
pub fn show_frame(area: Rect, color: Color, mut alive: impl FnMut() -> bool) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|_| NO_DISPLAY.to_owned())?;
    let (globals, mut queue): (GlobalList, EventQueue<Wl>) =
        registry_queue_init(&conn).map_err(|e| format!("Could not read Wayland globals: {e}"))?;
    let qh = queue.handle();
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|_| NO_LAYER_SHELL.to_owned())?;
    let mut wl = Wl::new(&globals, &qh, layer_shell, Scope::All, true)?;
    for _ in 0..2 {
        queue.roundtrip(&mut wl).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
    }
    let frame = frame_rect(area);
    wl.create_frame_surfaces(&qh, frame)?;
    if wl.surfaces.is_empty() {
        return Ok(());
    }
    let outcome = frame_loop(&mut wl, &mut queue, &qh, &conn, frame, color, &mut alive);
    wl.finish(&conn, &mut queue);
    outcome
}

/// Where the frame's border goes for `area`. The stroke is drawn inside this rect, so its outer
/// edge is this rect's edge. Sides past the screen edge are simply not visible.
pub fn frame_rect(area: Rect) -> Rect {
    area.inset(-FRAME_OUT)
}

/// Like `event_loop`, but it never blocks: it waits at most `FRAME_POLL_MS` so `alive` runs.
/// Nothing animates, so a surface is painted only when it is dirty.
fn frame_loop(
    wl: &mut Wl,
    queue: &mut EventQueue<Wl>,
    qh: &QueueHandle<Wl>,
    conn: &Connection,
    frame: Rect,
    color: Color,
    alive: &mut impl FnMut() -> bool,
) -> Result<(), String> {
    loop {
        queue.dispatch_pending(wl).map_err(|e| format!("Wayland dispatch failed: {e}"))?;
        if wl.take_scale_wait() {
            queue.roundtrip(wl).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
        }
        wl.drop_closed();
        if wl.surfaces.is_empty() {
            return Ok(());
        }
        for i in 0..wl.surfaces.len() {
            if wl.wants_paint(i) {
                wl.paint(i, qh, |on, canvas| {
                    let local = frame.translate(-on.rect.x, -on.rect.y);
                    canvas.dashed_rect(local, FRAME_RADIUS, FRAME_WIDTH, FRAME_DASH, FRAME_GAP, color);
                    false
                })?;
            }
        }
        conn.flush().map_err(|e| format!("Wayland flush failed: {e}"))?;
        // Null when events are already queued; the next turn dispatches them.
        if let Some(guard) = queue.prepare_read() {
            wait_and_read(guard)?;
        }
        if !alive() {
            return Ok(());
        }
    }
}

/// Waits up to `FRAME_POLL_MS` for the socket, then reads what arrived. Dropping the guard
/// without reading cancels the read.
fn wait_and_read(guard: ReadEventsGuard) -> Result<(), String> {
    let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: `pfd` is one valid pollfd that lives for the whole call.
    let ready = unsafe { libc::poll(&mut pfd, 1, FRAME_POLL_MS) };
    if ready < 0 {
        let err = io::Error::last_os_error();
        // A signal is the same as a timeout.
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(());
        }
        return Err(format!("Wayland poll failed: {err}"));
    }
    if ready == 0 {
        return Ok(());
    }
    if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        return Err("The Wayland connection closed.".into());
    }
    if pfd.revents & libc::POLLIN != 0 {
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("Wayland read failed: {e}")),
        }
    }
    Ok(())
}

fn event_loop<S: Screen>(
    screen: &mut S,
    wl: &mut Wl,
    queue: &mut EventQueue<Wl>,
    qh: &QueueHandle<Wl>,
    until: Option<Instant>,
    conn: &Connection,
) -> Result<Option<S::Out>, String> {
    let start = Instant::now();
    let mut sent_outputs: Option<Vec<Output>> = None;
    let mut last_cursor: Option<Cursor> = None;

    loop {
        if CLOSE.load(Ordering::SeqCst) {
            return Ok(None);
        }
        queue.dispatch_pending(wl).map_err(|e| format!("Wayland dispatch failed: {e}"))?;
        if wl.take_scale_wait() {
            queue.roundtrip(wl).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
        }
        wl.drop_closed();
        if wl.surfaces.is_empty() {
            return Ok(None);
        }

        let outputs = wl.ui_outputs();
        if sent_outputs.as_ref() != Some(&outputs) {
            screen.outputs(&outputs);
            sent_outputs = Some(outputs);
        }

        for (id, event) in wl.take_events() {
            let Some(on) = wl.output_by_id(id) else { continue };
            match screen.event(&on, event) {
                Flow::Idle => {}
                Flow::Redraw => wl.mark_all_dirty(),
                Flow::Done(out) => return Ok(Some(out)),
                Flow::Cancel => return Ok(None),
            }
        }

        match screen.tick() {
            Flow::Idle => {}
            Flow::Redraw => wl.mark_all_dirty(),
            Flow::Done(out) => return Ok(Some(out)),
            Flow::Cancel => return Ok(None),
        }

        let cursor = screen.cursor();
        if last_cursor != Some(cursor) || wl.cursor_stale {
            wl.apply_cursor(cursor);
            last_cursor = Some(cursor);
            wl.cursor_stale = false;
        }

        let now = start.elapsed();
        for i in 0..wl.surfaces.len() {
            if wl.wants_paint(i) {
                wl.paint(i, qh, |on, canvas| screen.paint(on, canvas, now))?;
            }
        }

        if until.is_some_and(|t| Instant::now() >= t) {
            return Ok(None);
        }

        conn.flush().map_err(|e| format!("Wayland flush failed: {e}"))?;
        // Null when events are already queued; the next turn dispatches them.
        if let Some(guard) = queue.prepare_read() {
            wait_and_read(guard)?;
        }
    }
}

/// Plain user data for protocol objects that carry no per-object state.
struct Plain;

/// User data for `wp_fractional_scale_v1`: the surface it scales.
struct ScaleData(WlSurface);

struct Surf {
    id: u32,
    layer: LayerSurface,
    /// `None` only for `Scope::Focused` until the compositor reports `surface_enter`.
    output: Option<WlOutput>,
    /// Logical size from the last configure.
    logical: (u32, u32),
    configured: bool,
    /// Device pixels per logical pixel: the preferred fractional scale, or the integer scale.
    scale: f32,
    scale_known: bool,
    roundtrip_done: bool,
    fractional: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
    buffer: Option<Buffer>,
    dirty: bool,
    frame_pending: bool,
    closed: bool,
}

struct Wl {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    shm: Shm,
    pool: SlotPool,
    layer_shell: LayerShell,
    scope: Scope,
    /// The dashed frame: no keyboard, an empty input region, and its own layer namespace.
    passive: bool,
    /// Both fractional scale and viewporter exist. Otherwise scale is the integer scale.
    fractional_mode: bool,
    viewporter: Option<WpViewporter>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    cursor_shape: Option<CursorShapeManager>,
    surfaces: Vec<Surf>,
    next_id: u32,
    pointer: Option<WlPointer>,
    shape_device: Option<WpCursorShapeDeviceV1>,
    /// Serial of the latest pointer enter, needed by every cursor request.
    pointer_serial: u32,
    cursor_stale: bool,
    keyboard: Option<WlKeyboard>,
    focus: Option<u32>,
    mods: Mods,
    events: Vec<(u32, Event)>,
}

impl Wl {
    fn new(
        globals: &GlobalList,
        qh: &QueueHandle<Self>,
        layer_shell: LayerShell,
        scope: Scope,
        passive: bool,
    ) -> Result<Self, String> {
        let compositor = CompositorState::bind(globals, qh)
            .map_err(|_| "This compositor has no wl_compositor, which skreenshot needs.".to_owned())?;
        let shm = Shm::bind(globals, qh)
            .map_err(|_| "This compositor has no wl_shm, which skreenshot needs.".to_owned())?;
        let pool = SlotPool::new(256 * 256 * 4, &shm)
            .map_err(|e| format!("Could not allocate shared memory: {e}"))?;
        let viewporter = globals.bind::<WpViewporter, _, _>(qh, 1..=1, Plain).ok();
        let fractional_manager = globals.bind::<WpFractionalScaleManagerV1, _, _>(qh, 1..=1, Plain).ok();
        let fractional_mode = viewporter.is_some() && fractional_manager.is_some();
        Ok(Self {
            registry_state: RegistryState::new(globals),
            seat_state: SeatState::new(globals, qh),
            output_state: OutputState::new(globals, qh),
            compositor,
            shm,
            pool,
            layer_shell,
            scope,
            passive,
            fractional_mode,
            viewporter,
            fractional_manager,
            cursor_shape: CursorShapeManager::bind(globals, qh).ok(),
            surfaces: Vec::new(),
            next_id: 0,
            pointer: None,
            shape_device: None,
            pointer_serial: 0,
            cursor_stale: true,
            keyboard: None,
            focus: None,
            mods: Mods::default(),
            events: Vec::new(),
        })
    }

    fn create_surfaces(&mut self, qh: &QueueHandle<Self>) -> Result<(), String> {
        match self.scope {
            Scope::Focused => self.add_surface(qh, None),
            Scope::All => {
                let outputs: Vec<WlOutput> = self.output_state.outputs().collect();
                for output in outputs {
                    self.add_surface(qh, Some(output))?;
                }
                Ok(())
            }
        }
    }

    /// One passive surface per output that the frame rect touches. Outputs the frame misses get
    /// nothing.
    fn create_frame_surfaces(&mut self, qh: &QueueHandle<Self>, frame: Rect) -> Result<(), String> {
        let outputs: Vec<WlOutput> = self.output_state.outputs().collect();
        for output in outputs {
            let rect = self.ui_output(Some(&output), (0, 0), 1.0).rect;
            let touches = rect.w > 0.0
                && rect.h > 0.0
                && rect.x < frame.x + frame.w
                && rect.x + rect.w > frame.x
                && rect.y < frame.y + frame.h
                && rect.y + rect.h > frame.y;
            if touches {
                self.add_surface(qh, Some(output))?;
            }
        }
        Ok(())
    }

    fn add_surface(&mut self, qh: &QueueHandle<Self>, output: Option<WlOutput>) -> Result<(), String> {
        let wl = self.compositor.create_surface(qh);
        let namespace = if self.passive { "skreenshot-frame" } else { "skreenshot" };
        let layer = self.layer_shell.create_layer_surface(
            qh,
            wl.clone(),
            Layer::Overlay,
            Some(namespace),
            output.as_ref(),
        );
        layer.set_anchor(Anchor::all());
        layer.set_exclusive_zone(-1);
        let interactivity =
            if self.passive { KeyboardInteractivity::None } else { KeyboardInteractivity::Exclusive };
        layer.set_keyboard_interactivity(interactivity);
        layer.set_size(0, 0);
        if self.passive {
            // An empty input region lets every click and key pass through to the windows below.
            let region = Region::new(&self.compositor)
                .map_err(|e| format!("Could not create an input region: {e}"))?;
            wl.set_input_region(Some(region.wl_region()));
        }

        let (fractional, viewport) = match (&self.fractional_manager, &self.viewporter) {
            (Some(manager), Some(viewporter)) if self.fractional_mode => (
                Some(manager.get_fractional_scale(&wl, qh, ScaleData(wl.clone()))),
                Some(viewporter.get_viewport(&wl, qh, Plain)),
            ),
            _ => (None, None),
        };
        layer.commit();

        self.next_id += 1;
        self.surfaces.push(Surf {
            id: self.next_id,
            layer,
            output,
            logical: (0, 0),
            configured: false,
            scale: 1.0,
            scale_known: false,
            roundtrip_done: false,
            fractional,
            viewport,
            buffer: None,
            dirty: true,
            frame_pending: false,
            closed: false,
        });
        Ok(())
    }

    fn index_of(&self, wl: &WlSurface) -> Option<usize> {
        self.surfaces.iter().position(|s| s.layer.wl_surface() == wl)
    }

    fn index_of_layer(&self, layer: &LayerSurface) -> Option<usize> {
        self.surfaces.iter().position(|s| &s.layer == layer)
    }

    /// The ui::Output of one surface. Falls back to the surface's own size when the compositor
    /// has not told us the output yet.
    fn output_of(&self, i: usize) -> Output {
        let s = &self.surfaces[i];
        self.ui_output(s.output.as_ref(), s.logical, s.scale)
    }

    fn ui_output(&self, wl: Option<&WlOutput>, logical: (u32, u32), scale: f32) -> Output {
        let (lw, lh) = logical;
        let info = wl.and_then(|w| self.output_state.info(w));
        let name = info.as_ref().and_then(|i| i.name.clone()).unwrap_or_default();
        let rect = info
            .as_ref()
            .and_then(|i| Some((i.logical_position?, i.logical_size?)))
            .map(|((x, y), (w, h))| Rect::new(x as f32, y as f32, w as f32, h as f32))
            .unwrap_or(Rect::new(0.0, 0.0, lw as f32, lh as f32));
        let pixels = info
            .as_ref()
            .and_then(|i| i.modes.iter().find(|m| m.current))
            .map(|m| m.dimensions)
            .unwrap_or((device_px(lw, scale) as i32, device_px(lh, scale) as i32));
        Output { name, rect, pixels }
    }

    /// Every output the overlay covers. For `Focused`, the surface's output comes first.
    fn ui_outputs(&self) -> Vec<Output> {
        match self.scope {
            Scope::All => (0..self.surfaces.len()).map(|i| self.output_of(i)).collect(),
            Scope::Focused => {
                let Some(s) = self.surfaces.first() else { return Vec::new() };
                let mut outs = Vec::new();
                if s.output.is_some() {
                    outs.push(self.output_of(0));
                }
                for wl in self.output_state.outputs() {
                    if Some(&wl) != s.output.as_ref() {
                        outs.push(self.ui_output(Some(&wl), s.logical, s.scale));
                    }
                }
                if outs.is_empty() {
                    outs.push(self.output_of(0));
                }
                outs
            }
        }
    }

    fn output_by_id(&self, id: u32) -> Option<Output> {
        let i = self.surfaces.iter().position(|s| s.id == id)?;
        Some(self.output_of(i))
    }

    fn push(&mut self, i: usize, event: Event) {
        let id = self.surfaces[i].id;
        self.events.push((id, event));
    }

    fn take_events(&mut self) -> Vec<(u32, Event)> {
        std::mem::take(&mut self.events)
    }

    fn mark_all_dirty(&mut self) {
        for s in &mut self.surfaces {
            s.dirty = true;
        }
    }

    /// True once per surface that needs one roundtrip to learn its fractional scale.
    fn take_scale_wait(&mut self) -> bool {
        let mut wait = false;
        for s in &mut self.surfaces {
            if s.configured && s.fractional.is_some() && !s.scale_known && !s.roundtrip_done {
                s.roundtrip_done = true;
                wait = true;
            }
        }
        wait
    }

    fn drop_closed(&mut self) {
        self.surfaces.retain(|s| !s.closed);
    }

    fn wants_paint(&self, i: usize) -> bool {
        let s = &self.surfaces[i];
        let scale_ready = s.fractional.is_none() || s.scale_known || s.roundtrip_done;
        s.configured && s.dirty && !s.frame_pending && scale_ready && s.logical.0 > 0 && s.logical.1 > 0
    }

    fn paint<F>(&mut self, i: usize, qh: &QueueHandle<Self>, paint: F) -> Result<(), String>
    where
        F: FnOnce(&Output, &mut Canvas) -> bool,
    {
        let out = self.output_of(i);
        let s = &self.surfaces[i];
        let (lw, lh, scale) = (s.logical.0, s.logical.1, s.scale);
        let (w, h) = (device_px(lw, scale), device_px(lh, scale));
        let stride = (w * 4) as i32;

        let Self { pool, surfaces, .. } = self;
        let s = &mut surfaces[i];
        let reusable = s
            .buffer
            .as_ref()
            .is_some_and(|b| b.height() == h as i32 && b.stride() == stride && b.canvas(pool).is_some());
        if !reusable {
            let (buffer, _) = pool
                .create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888)
                .map_err(|e| format!("Could not allocate an overlay buffer: {e}"))?;
            s.buffer = Some(buffer);
        }
        let data = s
            .buffer
            .as_ref()
            .and_then(|b| b.canvas(pool))
            .ok_or("The overlay buffer is still in use by the compositor.")?;
        data.fill(0);
        let mut canvas = Canvas::new(data, w, h, scale, Order::Bgra);
        let animating = paint(&out, &mut canvas);

        #[cfg(test)]
        {
            *LAST_LAYOUT.lock().unwrap() = Some((scale, w, h));
        }

        let wl = s.layer.wl_surface();
        if let Some(viewport) = &s.viewport {
            viewport.set_destination(lw as i32, lh as i32);
        }
        wl.damage_buffer(0, 0, w as i32, h as i32);
        wl.frame(qh, FrameCallbackData(wl.clone()));
        if let Some(buffer) = &s.buffer {
            buffer.attach_to(wl).map_err(|e| format!("Could not attach the overlay buffer: {e}"))?;
        }
        wl.commit();
        s.frame_pending = true;
        s.dirty = animating;
        Ok(())
    }

    fn apply_cursor(&self, cursor: Cursor) {
        if self.pointer_serial == 0 {
            return;
        }
        let Some(pointer) = &self.pointer else { return };
        match (cursor, &self.shape_device) {
            (Cursor::Crosshair, _) => pointer.set_cursor(self.pointer_serial, None, 0, 0),
            (other, Some(device)) => {
                if let Some(shape) = shape_of(other) {
                    device.set_shape(self.pointer_serial, shape);
                }
            }
            (_, None) => {}
        }
    }

    /// Destroys everything, then waits until the compositor has really removed the surfaces.
    /// The sleep covers the frame the compositor may still be drawing; roundtrips alone do not.
    fn finish(&mut self, conn: &Connection, queue: &mut EventQueue<Self>) {
        for s in self.surfaces.drain(..) {
            if let Some(viewport) = &s.viewport {
                viewport.destroy();
            }
            if let Some(fractional) = &s.fractional {
                fractional.destroy();
            }
            let wl = s.layer.wl_surface().clone();
            drop(s);
            wl.destroy();
        }
        if let Some(keyboard) = self.keyboard.take() {
            keyboard.release();
        }
        if let Some(device) = self.shape_device.take() {
            device.destroy();
        }
        if let Some(pointer) = self.pointer.take() {
            pointer.release();
        }
        let _ = conn.flush();
        for _ in 0..2 {
            let _ = queue.roundtrip(self);
        }
        thread::sleep(Duration::from_millis(60));
    }
}

/// `None` hides the pointer, which is how the region selector draws its own crosshair.
fn shape_of(cursor: Cursor) -> Option<Shape> {
    match cursor {
        Cursor::Default => Some(Shape::Default),
        Cursor::Pointer => Some(Shape::Pointer),
        Cursor::Crosshair => None,
        Cursor::Move => Some(Shape::Move),
    }
}

/// Device pixels for a logical length at a scale, rounded to whole pixels.
fn device_px(logical: u32, scale: f32) -> u32 {
    (logical as f32 * scale).round() as u32
}

/// wp_fractional_scale sends the scale in 120ths.
fn scale_from_120ths(value: u32) -> f32 {
    value as f32 / 120.0
}

/// A pointer position on a surface, moved into the global space by the output's origin.
fn to_global(local: (f64, f64), origin: Rect) -> Point {
    Point { x: origin.x + local.0 as f32, y: origin.y + local.1 as f32 }
}

/// Maps a keysym to a ui key. With Ctrl held the UTF-8 text is a control character, so the
/// character comes from the keysym instead.
fn key_of(sym: Keysym, ctrl: bool, utf8: Option<&str>) -> Option<Key> {
    Some(match sym {
        Keysym::Escape => Key::Escape,
        Keysym::Return | Keysym::KP_Enter => Key::Enter,
        Keysym::space => Key::Space,
        Keysym::Tab => Key::Tab,
        Keysym::ISO_Left_Tab => Key::BackTab,
        Keysym::Left => Key::Left,
        Keysym::Right => Key::Right,
        Keysym::Up => Key::Up,
        Keysym::Down => Key::Down,
        _ => {
            let c = if ctrl { sym.key_char() } else { utf8.and_then(|t| t.chars().next()) }?;
            if c.is_control() {
                return None;
            }
            Key::Char(c.to_lowercase().next().unwrap_or(c))
        }
    })
}

#[cfg(test)]
static LAST_LAYOUT: std::sync::Mutex<Option<(f32, u32, u32)>> = std::sync::Mutex::new(None);

impl SeatHandler for Wl {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        // The frame takes no input, so it never asks for a keyboard or pointer.
        if self.passive {
            return;
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seat_state.get_keyboard(qh, &seat, None).ok();
        }
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(pointer) = self.seat_state.get_pointer(qh, &seat)
        {
            self.shape_device = self.cursor_shape.as_ref().map(|m| m.get_shape_device(&pointer, qh));
            self.pointer = Some(pointer);
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(keyboard) = self.keyboard.take()
        {
            keyboard.release();
        }
        if capability == Capability::Pointer
            && let Some(pointer) = self.pointer.take()
        {
            pointer.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl PointerHandler for Wl {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for ev in events {
            let Some(i) = self.index_of(&ev.surface) else { continue };
            // During an implicit grab, motion comes relative to the pressed surface, so the
            // offset of the surface named in the event is always the right one.
            let at = to_global(ev.position, self.output_of(i).rect);
            match ev.kind {
                PointerEventKind::Enter { serial } => {
                    self.pointer_serial = serial;
                    self.cursor_stale = true;
                    self.push(i, Event::Motion(at));
                }
                PointerEventKind::Leave { .. } => self.push(i, Event::Leave),
                PointerEventKind::Motion { .. } => self.push(i, Event::Motion(at)),
                PointerEventKind::Press { button: BTN_LEFT, .. } => self.push(i, Event::Press(at)),
                PointerEventKind::Press { button: BTN_RIGHT, .. } => {
                    let mods = self.mods;
                    self.push(i, Event::Key(Key::Escape, mods));
                }
                PointerEventKind::Release { button: BTN_LEFT, .. } => self.push(i, Event::Release(at)),
                _ => {}
            }
        }
    }
}

impl KeyboardHandler for Wl {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        surface: &WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.focus = self.index_of(surface).map(|i| self.surfaces[i].id);
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: &WlSurface, _: u32) {
        self.focus = None;
    }

    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, event: KeyEvent) {
        let Some(key) = key_of(event.keysym, self.mods.ctrl, event.utf8.as_deref()) else {
            return;
        };
        let id = match self.focus.or(self.surfaces.first().map(|s| s.id)) {
            Some(id) => id,
            None => return,
        };
        self.events.push((id, Event::Key(key, self.mods)));
    }

    // Key repeat needs SCTK's calloop-driven repeat source, which this blocking loop does not run.
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, _: KeyEvent) {}

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        let mods = Mods { ctrl: modifiers.ctrl, shift: modifiers.shift };
        if mods != self.mods {
            self.mods = mods;
            if let Some(id) = self.focus.or(self.surfaces.first().map(|s| s.id)) {
                self.events.push((id, Event::Mods(mods)));
            }
        }
    }
}

impl CompositorHandler for Wl {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        new_factor: i32,
    ) {
        if self.fractional_mode {
            return;
        }
        if let Some(i) = self.index_of(surface) {
            let s = &mut self.surfaces[i];
            s.scale = new_factor.max(1) as f32;
            let _ = s.layer.set_buffer_scale(new_factor.max(1) as u32);
            s.dirty = true;
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wayland_client::protocol::wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if let Some(i) = self.index_of(surface) {
            self.surfaces[i].frame_pending = false;
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        output: &WlOutput,
    ) {
        if self.scope == Scope::Focused
            && let Some(i) = self.index_of(surface)
            && self.surfaces[i].output.is_none()
        {
            self.surfaces[i].output = Some(output.clone());
        }
    }

    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &WlOutput) {}
}

impl OutputHandler for Wl {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        for s in &mut self.surfaces {
            if s.output.as_ref() == Some(&output) {
                s.closed = true;
            }
        }
    }
}

impl LayerShellHandler for Wl {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(i) = self.index_of_layer(layer) {
            self.surfaces[i].closed = true;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(i) = self.index_of_layer(layer) else { return };
        let s = &mut self.surfaces[i];
        let (w, h) = configure.new_size;
        // Zero means the compositor leaves the size to us; keep the previous size then.
        if w > 0 {
            s.logical.0 = w;
        }
        if h > 0 {
            s.logical.1 = h;
        }
        s.configured = true;
        s.dirty = true;
    }
}

impl ShmHandler for Wl {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Wl {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpViewporter, Plain> for Wl {
    fn event(
        _: &mut Self,
        _: &WpViewporter,
        _: <WpViewporter as Proxy>::Event,
        _: &Plain,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, Plain> for Wl {
    fn event(
        _: &mut Self,
        _: &WpViewport,
        _: <WpViewport as Proxy>::Event,
        _: &Plain,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleManagerV1, Plain> for Wl {
    fn event(
        _: &mut Self,
        _: &WpFractionalScaleManagerV1,
        _: <WpFractionalScaleManagerV1 as Proxy>::Event,
        _: &Plain,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, ScaleData> for Wl {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        data: &ScaleData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(i) = state.index_of(&data.0)
        {
            let s = &mut state.surfaces[i];
            s.scale = scale_from_120ths(scale);
            s.scale_known = true;
            s.dirty = true;
        }
    }
}

delegate_registry!(Wl);
smithay_client_toolkit::delegate_dispatch2!(Wl);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys_map() {
        assert_eq!(key_of(Keysym::Escape, false, None), Some(Key::Escape));
        assert_eq!(key_of(Keysym::Return, false, None), Some(Key::Enter));
        assert_eq!(key_of(Keysym::KP_Enter, false, None), Some(Key::Enter));
        assert_eq!(key_of(Keysym::space, false, Some(" ")), Some(Key::Space));
        assert_eq!(key_of(Keysym::Tab, false, Some("\t")), Some(Key::Tab));
        assert_eq!(key_of(Keysym::ISO_Left_Tab, false, None), Some(Key::BackTab));
        assert_eq!(key_of(Keysym::Left, false, None), Some(Key::Left));
        assert_eq!(key_of(Keysym::Right, false, None), Some(Key::Right));
        assert_eq!(key_of(Keysym::Up, false, None), Some(Key::Up));
        assert_eq!(key_of(Keysym::Down, false, None), Some(Key::Down));
    }

    #[test]
    fn printable_keys_lower_case() {
        assert_eq!(key_of(Keysym::A, false, Some("A")), Some(Key::Char('a')));
        assert_eq!(key_of(Keysym::p, false, Some("p")), Some(Key::Char('p')));
    }

    #[test]
    fn ctrl_takes_the_character_from_the_keysym() {
        // With Ctrl, the text is the control character U+0003.
        assert_eq!(key_of(Keysym::c, true, Some("\u{3}")), Some(Key::Char('c')));
    }

    #[test]
    fn control_text_and_missing_text_are_ignored() {
        assert_eq!(key_of(Keysym::Shift_L, false, None), None);
        assert_eq!(key_of(Keysym::p, false, Some("\u{7f}")), None);
    }

    #[test]
    fn scale_from_120ths_and_buffer_size() {
        assert!((scale_from_120ths(132) - 1.1).abs() < 1e-6);
        assert!((scale_from_120ths(120) - 1.0).abs() < 1e-6);
        // Logical size of a 1920x1080 output at 1.1, rounded to the buffer that must cover it.
        assert_eq!(device_px(1745, 1.1), 1920);
        assert_eq!(device_px(982, 1.1), 1080);
        assert_eq!(device_px(1920, 1.0), 1920);
    }

    #[test]
    fn positions_become_global() {
        let p = to_global((10.5, 3.0), Rect::new(1920.0, 0.0, 1920.0, 1080.0));
        assert_eq!(p, Point { x: 1930.5, y: 3.0 });
        let origin = Rect::new(-1280.0, 200.0, 1280.0, 720.0);
        assert_eq!(to_global((0.0, 0.0), origin), Point { x: -1280.0, y: 200.0 });
    }

    #[test]
    fn crosshair_hides_the_pointer() {
        assert_eq!(shape_of(Cursor::Crosshair), None);
        assert_eq!(shape_of(Cursor::Move), Some(Shape::Move));
    }

    fn dist_to_rect(p: (f32, f32), a: Rect) -> f32 {
        let dx = (a.x - p.0).max(0.0).max(p.0 - (a.x + a.w));
        let dy = (a.y - p.1).max(0.0).max(p.1 - (a.y + a.h));
        dx.hypot(dy)
    }

    #[test]
    fn frame_line_stays_outside_the_area_even_at_the_rounded_corners() {
        let area = Rect::new(100.0, 50.0, 300.0, 200.0);
        let f = frame_rect(area);
        // The gap on a straight side is the frame's offset minus the line's width.
        assert_eq!(area.x - (f.x + FRAME_WIDTH), 4.0);
        let half = FRAME_WIDTH / 2.0;
        // Centre line of the stroke: its rounded corners have radius `FRAME_RADIUS - half`.
        let line = f.inset(half);
        let r = FRAME_RADIUS - half;
        let steps = 32;
        let mut points = Vec::new();
        let corners = [
            (line.x + r, line.y + r, -1.0f32, -1.0f32),
            (line.x + line.w - r, line.y + r, 1.0, -1.0),
            (line.x + line.w - r, line.y + line.h - r, 1.0, 1.0),
            (line.x + r, line.y + line.h - r, -1.0, 1.0),
        ];
        for (cx, cy, sx, sy) in corners {
            for i in 0..=steps {
                let t = std::f32::consts::FRAC_PI_2 * i as f32 / steps as f32;
                points.push((cx + sx * r * t.sin(), cy + sy * r * t.cos()));
            }
        }
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            points.push((line.x + t * line.w, line.y));
            points.push((line.x + t * line.w, line.y + line.h));
            points.push((line.x, line.y + t * line.h));
            points.push((line.x + line.w, line.y + t * line.h));
        }
        for p in points {
            let d = dist_to_rect(p, area);
            assert!(d >= half, "frame line touches the area at {p:?} (distance {d})");
        }
    }

    struct Probe {
        frames: u32,
        outputs: Vec<Output>,
    }

    impl Screen for Probe {
        type Out = ();

        fn outputs(&mut self, outputs: &[Output]) {
            self.outputs = outputs.to_vec();
            eprintln!("outputs: {:?}", self.outputs);
        }

        fn event(&mut self, _: &Output, _: Event) -> Flow<()> {
            Flow::Idle
        }

        fn paint(&mut self, _: &Output, _: &mut Canvas, _: Duration) -> bool {
            self.frames += 1;
            true
        }
    }

    /// Opens the overlay for 400 ms on the running session. Run only with
    /// `timeout -k 1 5 <test binary> live --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live() {
        let mut probe = Probe { frames: 0, outputs: Vec::new() };
        let until = Instant::now() + Duration::from_millis(400);
        let result = run_until(&mut probe, Scope::Focused, Some(until));
        let layout = *LAST_LAYOUT.lock().unwrap();
        eprintln!("result: {result:?}, frames: {}, layout (scale, w, h): {layout:?}", probe.frames);
        assert!(result.is_ok(), "{result:?}");
        assert!(!probe.outputs.is_empty());
        assert!(probe.frames >= 2);
        let (scale, w, h) = layout.expect("a frame was painted");
        assert!((scale - 1.1).abs() < 1e-3);
        assert_eq!((w, h), (1920, 1080));
    }
}
