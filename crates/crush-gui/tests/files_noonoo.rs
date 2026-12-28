//! `examples/gui/files.crush` in a real noonoo window with no display: the
//! program on its own thread, joined by [`crush_gui::noonoo::connect`] to a
//! `HostWindow` that is laid out and hit by real winit pointer and key events.
//! Enter in the dialog is a `key` event only the noonoo backend reports.

#![cfg(feature = "noonoo")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crush_gui::noonoo::connect;
use crush_gui::{Grants, Source, execute, link};
use noonoo_geometry::Size;
use noonoo_winit::host::{HostWindow, channel};
use winit::dpi::PhysicalPosition;
use winit::event::{ButtonSource, ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::keyboard::{Key, KeyCode, KeyLocation, NamedKey, PhysicalKey};

/// Pump until `id` is laid out (or gone, with `present = false`).
fn wait_for(window: &mut HostWindow, id: &str, present: bool) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        window.pump();
        if window.element_rect(id).is_some() == present {
            return;
        }
        assert!(Instant::now() < end, "#{id} never became present={present}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(window: &mut HostWindow, id: &str) {
    let rect = window.element_rect(id).expect("laid out");
    let at = PhysicalPosition::new(
        f64::from(rect.x + rect.width / 2.0),
        f64::from(rect.y + rect.height / 2.0),
    );
    for state in [ElementState::Pressed, ElementState::Released] {
        window.window_event(WindowEvent::PointerButton {
            device_id: None,
            state,
            position: at,
            primary: true,
            button: ButtonSource::Mouse(MouseButton::Left),
        });
    }
}

fn press(window: &mut HostWindow, code: KeyCode, named: NamedKey) {
    for state in [ElementState::Pressed, ElementState::Released] {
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
}

#[test]
fn click_delete_then_enter_removes_the_file() {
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
            let source = Source::File(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../examples/gui")
                    .join("files.crush"),
            );
            let mut out = |part: &str| printed.lock().unwrap().push_str(part);
            execute(&source, &grants, Arc::new(program_end), &mut out)
        })
    };

    wait_for(&mut window, "del-2", true);
    click(&mut window, "del-2");
    wait_for(&mut window, "dialog", true);
    // The dialog lies over the list.
    let dialog = window.element_rect("dialog").unwrap();
    let row = window.element_rect("row-2").unwrap();
    assert!(dialog.width > 0.0 && row.width > 0.0);

    press(&mut window, KeyCode::Enter, NamedKey::Enter);
    wait_for(&mut window, "dialog", false);
    assert!(
        printed.lock().unwrap().contains("deleted notes.md"),
        "{:?}",
        printed.lock().unwrap()
    );

    // Escape with no dialog open does nothing; Delete asks about the
    // selection, which followed the deleted row.
    press(&mut window, KeyCode::Delete, NamedKey::Delete);
    wait_for(&mut window, "dialog", true);
    press(&mut window, KeyCode::Escape, NamedKey::Escape);
    wait_for(&mut window, "dialog", false);

    // Closing the window sends `close`; the program prints its count and ends.
    window.window_event(WindowEvent::CloseRequested);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !program.is_finished() {
        window.pump();
        assert!(Instant::now() < deadline, "close did not end the program");
        std::thread::sleep(Duration::from_millis(5));
    }
    let end = program.join().expect("program thread");
    assert!(end.is_ok(), "{end:?}");
    assert!(printed.lock().unwrap().ends_with("7 files left\n"));
}
