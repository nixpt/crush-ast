//! The noonoo backend: a window drawn by noonoo (noonoo-winit, on the GPU).
//!
//! [`run_window`] must be called on the **main thread** (winit requires it)
//! and returns when the window is closed. The Crush program runs on its own
//! thread behind a [`link`](crate::backend::link); [`connect`] joins that
//! link to a noonoo [`HostHandle`] with two small threads:
//!
//! ```text
//!  program thread              bridge threads                main thread
//!  ui.render(html) --Request--> requests -> HostHandle::render --> HostWindow::run
//!  ui.next_event(ms) <-UiEvent- events   <- HostHandle::next_event <- winit
//! ```
//!
//! noonoo reports every key twice, once down (`key`) and once up (`keyup`),
//! printable keys included, so a game can hold a key down. A held key is
//! released when the window loses focus.

use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{Result, anyhow, bail};
use noonoo_geometry::Size;
use noonoo_winit::host::{HostEvent, HostHandle, channel};

use crate::backend::{EventTx, Request, SurfaceEnd};
use crate::event::UiEvent;

/// The window size, in logical pixels.
pub const WINDOW: (f32, f32) = (800.0, 600.0);

/// What a noonoo event means to the program. `None` for events a Crush
/// program has no name for yet.
pub fn to_ui_event(event: HostEvent) -> Option<UiEvent> {
    match event {
        HostEvent::Click { id } => Some(UiEvent::click(&id)),
        HostEvent::Input { id, value } => Some(UiEvent::input(&id, &value)),
        HostEvent::Submit { id, value } => Some(UiEvent::submit(&id, &value)),
        HostEvent::KeyDown { key, .. } => Some(UiEvent::key(&key)),
        HostEvent::KeyUp { key, .. } => Some(UiEvent::key_up(&key)),
        HostEvent::Close => Some(UiEvent::close()),
        _ => None,
    }
}

/// The two bridge threads; both end once the window is gone.
pub struct Bridge {
    pub requests: JoinHandle<()>,
    pub events: JoinHandle<()>,
}

/// Join the program's requests and events to a noonoo window's handle.
///
/// Renders and titles go to the window as they come; the `NextEvent` hint is
/// not needed (the window draws whatever the program last rendered). Every
/// window event goes to the program, ending with one `close`.
pub fn connect(
    requests: std::sync::mpsc::Receiver<Request>,
    events: EventTx,
    ui: HostHandle,
) -> Bridge {
    let ui = Arc::new(ui);
    let to_window = {
        let ui = ui.clone();
        std::thread::spawn(move || {
            for request in requests {
                match request {
                    Request::Render(markup) => ui.render(&markup),
                    Request::Title(title) => ui.set_title(&title),
                    Request::NextEvent => {}
                }
            }
            // The program has ended: its last page stays up until the window
            // is closed by the user.
        })
    };
    let to_program = std::thread::spawn(move || {
        loop {
            let event = ui.next_event();
            let closed = matches!(event, HostEvent::Close);
            if let Some(event) = to_ui_event(event) {
                events.send(event);
            }
            if closed {
                break;
            }
        }
    });
    Bridge {
        requests: to_window,
        events: to_program,
    }
}

/// Is there a display server to open a window on?
fn display_available() -> bool {
    !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|v| std::env::var_os(v).is_some_and(|s| !s.is_empty()))
}

/// Show the program's pages in a noonoo window until it is closed, then send
/// the program a `close` event. Returns `Ok` without opening anything if the
/// program ends before it ever renders.
pub fn run_window(surface: SurfaceEnd) -> Result<()> {
    let SurfaceEnd { requests, events } = surface;

    // Wait for the first page; `ui.title` calls before it name the window.
    let mut title = String::from("Crush");
    let first = loop {
        match requests.recv() {
            Ok(Request::Title(t)) => title = t,
            Ok(Request::NextEvent) => {}
            Ok(Request::Render(markup)) => break markup,
            Err(_) => return Ok(()),
        }
    };
    if !display_available() {
        events.send(UiEvent::close());
        bail!(
            "cannot open a window: no display (neither DISPLAY nor WAYLAND_DISPLAY is set); \
             run this where a desktop session exists"
        );
    }

    let (ui, window) = channel(title, Size::new(WINDOW.0, WINDOW.1));
    ui.render(&first);
    let close_tx = events.clone();
    let _bridge = connect(requests, events, ui);
    let outcome = window.run();
    // The window is gone: make sure the program's loop ends.
    close_tx.send(UiEvent::close());
    outcome.map_err(|e| anyhow!("the noonoo window failed: {e}"))
}
