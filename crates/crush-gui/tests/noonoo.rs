//! The noonoo backend end to end, with no display: a real Crush program
//! (`examples/gui/arrows.crush`) on its own thread, joined by
//! [`crush_gui::noonoo::connect`] to a noonoo window that is laid out and hit
//! by real winit events, the code a window runs. Only the screen is missing.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crush_gui::noonoo::connect;
use crush_gui::{Grants, Source, UiEvent, execute, link};
use noonoo_geometry::Size;
use noonoo_winit::host::{HostWindow, channel};
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::keyboard::{Key, KeyCode, KeyLocation, NamedKey, PhysicalKey};

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/gui")
        .join(name)
}

fn key(window: &mut HostWindow, code: KeyCode, named: NamedKey, state: ElementState) {
    let logical = Key::Named(named);
    window.window_event(WindowEvent::KeyboardInput {
        device_id: None,
        event: KeyEvent {
            physical_key: PhysicalKey::Code(code),
            logical_key: logical.clone(),
            text: None,
            location: KeyLocation::Standard,
            state,
            repeat: false,
            text_with_all_modifiers: None,
            key_without_modifiers: logical,
        },
        is_synthetic: false,
    });
}

/// Pump the window for `time`, so the pages the program renders are laid out.
fn pump_for(window: &mut HostWindow, time: Duration) {
    let end = Instant::now() + time;
    while Instant::now() < end {
        window.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Where the box is now, after pumping until a page with it is laid out.
fn box_at(window: &mut HostWindow) -> (f32, f32) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        window.pump();
        if let Some(rect) = window.element_rect("box") {
            return (rect.x, rect.y);
        }
        assert!(Instant::now() < end, "the program never drew the box");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Hold `code` down for `time`, then let it go; the box should move meanwhile.
fn hold(window: &mut HostWindow, code: KeyCode, named: NamedKey, time: Duration) {
    key(window, code, named, ElementState::Pressed);
    pump_for(window, time);
    key(window, code, named, ElementState::Released);
    // Let the program take the release and draw its last page.
    pump_for(window, Duration::from_millis(150));
}

#[test]
fn arrows_move_the_box_while_held_and_stop_on_release() {
    let (ui, mut window) = channel("test", Size::new(800.0, 600.0));
    let (program_end, surface) = link();
    let _bridge = connect(surface.requests, surface.events, ui);

    let printed = Arc::new(Mutex::new(String::new()));
    let program = {
        let printed = printed.clone();
        std::thread::spawn(move || {
            let grants = Grants {
                ui: true,
                ..Grants::default()
            };
            let mut out = |part: &str| printed.lock().unwrap().push_str(part);
            execute(
                &Source::File(example("arrows.crush")),
                &grants,
                Arc::new(program_end),
                &mut out,
            )
        })
    };

    let start = box_at(&mut window);
    let field = window.element_rect("field").expect("the field is drawn");

    hold(
        &mut window,
        KeyCode::ArrowRight,
        NamedKey::ArrowRight,
        Duration::from_millis(400),
    );
    let right = box_at(&mut window);
    assert!(
        right.0 > start.0 + 10.0,
        "held right: {start:?} -> {right:?}"
    );
    assert_eq!(right.1, start.1, "right only");

    // Released: the box stays where it is.
    pump_for(&mut window, Duration::from_millis(300));
    assert_eq!(box_at(&mut window), right, "no key held, no movement");

    hold(
        &mut window,
        KeyCode::ArrowDown,
        NamedKey::ArrowDown,
        Duration::from_millis(400),
    );
    let down = box_at(&mut window);
    assert!(down.1 > right.1 + 10.0, "held down: {right:?} -> {down:?}");
    assert_eq!(down.0, right.0, "down only");

    // The box moves inside the field; the field itself stays put (a margin on
    // the box would collapse through it and push the whole field down), and
    // the status line fits in the window.
    let field_now = window.element_rect("field").expect("the field is drawn");
    assert_eq!(
        (field_now.x, field_now.y),
        (field.x, field.y),
        "the field moved"
    );
    let status = window
        .element_rect("status")
        .expect("the status line is drawn");
    assert!(
        status.y + status.height <= 600.0,
        "status line below the fold: {status:?}"
    );

    key(
        &mut window,
        KeyCode::Escape,
        NamedKey::Escape,
        ElementState::Pressed,
    );
    let end = Instant::now() + Duration::from_secs(20);
    while !program.is_finished() {
        window.pump();
        assert!(Instant::now() < end, "Escape did not end the program");
        std::thread::sleep(Duration::from_millis(5));
    }
    program.join().unwrap().expect("the program ran");
    let printed = printed.lock().unwrap().clone();
    assert!(
        printed.contains("steps"),
        "the program's last line: {printed:?}"
    );
}

#[test]
fn key_events_map_down_and_up() {
    use noonoo_winit::host::HostEvent;
    // HostEvent is non-exhaustive and its fields are public; build the two
    // through a real window instead of by hand.
    let (ui, mut window) = channel("keys", Size::new(200.0, 100.0));
    ui.render("<p>keys</p>");
    window.pump();
    key(
        &mut window,
        KeyCode::ArrowUp,
        NamedKey::ArrowUp,
        ElementState::Pressed,
    );
    key(
        &mut window,
        KeyCode::ArrowUp,
        NamedKey::ArrowUp,
        ElementState::Released,
    );
    let events: Vec<HostEvent> =
        std::iter::from_fn(|| ui.next_event_timeout(Duration::ZERO)).collect();
    let mapped: Vec<UiEvent> = events
        .into_iter()
        .filter_map(crush_gui::noonoo::to_ui_event)
        .collect();
    assert_eq!(
        mapped,
        vec![UiEvent::key("ArrowUp"), UiEvent::key_up("ArrowUp")]
    );
}
