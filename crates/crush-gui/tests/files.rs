//! `examples/gui/files.crush` headless: a toolbar filter, a list walked with
//! the keyboard, and a dialog that asks before a file is deleted. The program
//! runs against a real bliss DOM (see `src/headless.rs`); events go in by
//! element id and the assertions read the page it renders next.

use std::path::PathBuf;

use arniko::reactive::keyboard_types::Key;
use crush_gui::headless::HeadlessApp;
use crush_gui::run::{Grants, RunEnd, Source};

fn files() -> HeadlessApp {
    let source = Source::File(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/gui")
            .join("files.crush"),
    );
    let app = HeadlessApp::start(
        source,
        Grants {
            ui: true,
            ..Grants::default()
        },
    );
    assert!(app.is_running(), "ended early: {:?}", app.outcome());
    app
}

fn selected_row(app: &HeadlessApp) -> Option<usize> {
    let markup = app.markup()?;
    (0..20).find(|i| markup.contains(&format!("id=\"row-{i}\" class=\"selected\"")))
}

#[test]
fn opens_with_every_file_and_the_first_selected() {
    let app = files();
    assert_eq!(app.title(), "Files");
    assert_eq!(app.text_of("status").as_deref(), Some("8 of 8 files"));
    assert_eq!(selected_row(&app), Some(0));
    assert!(!app.has_id("dialog"));
}

#[test]
fn delete_asks_first_and_keep_changes_nothing() {
    let mut app = files();
    app.click("del-3").unwrap();
    assert!(app.has_id("dialog"));
    assert_eq!(
        app.text_of("question").as_deref(),
        Some("Delete report-q4.pdf?")
    );
    app.click("keep").unwrap();
    assert!(!app.has_id("dialog"));
    assert_eq!(app.text_of("status").as_deref(), Some("8 of 8 files"));
    assert_eq!(app.output(), "");
}

#[test]
fn confirm_deletes_the_file() {
    let mut app = files();
    app.click("del-3").unwrap();
    app.click("confirm").unwrap();
    assert!(!app.has_id("dialog"));
    assert_eq!(app.text_of("status").as_deref(), Some("7 of 7 files"));
    assert!(!app.text().contains("report-q4.pdf"), "{}", app.text());
    assert_eq!(app.output(), "deleted report-q4.pdf\n");
}

#[test]
fn while_the_dialog_is_open_the_list_does_not_answer() {
    let mut app = files();
    app.click("del-0").unwrap();
    // A click on another row's Delete, or an arrow, is ignored.
    app.click("del-5").unwrap();
    app.press_key(Key::ArrowDown).unwrap();
    assert_eq!(
        app.text_of("question").as_deref(),
        Some("Delete budget-2026.ods?")
    );
    assert_eq!(selected_row(&app), Some(0));
}

#[test]
fn arrows_select_delete_asks_and_escape_keeps() {
    let mut app = files();
    app.press_key(Key::ArrowDown).unwrap();
    app.press_key(Key::ArrowDown).unwrap();
    assert_eq!(selected_row(&app), Some(2));
    app.press_key(Key::ArrowUp).unwrap();
    assert_eq!(selected_row(&app), Some(1));
    // The selection stops at the ends.
    for _ in 0..12 {
        app.press_key(Key::ArrowDown).unwrap();
    }
    assert_eq!(selected_row(&app), Some(7));

    app.press_key(Key::Delete).unwrap();
    assert_eq!(
        app.text_of("question").as_deref(),
        Some("Delete trip-plan.md?")
    );
    app.press_key(Key::Escape).unwrap();
    assert!(!app.has_id("dialog"));
    assert_eq!(app.text_of("status").as_deref(), Some("8 of 8 files"));
}

#[test]
fn the_filter_narrows_the_list_and_clear_restores_it() {
    let mut app = files();
    app.type_into("filter", ".md").unwrap();
    app.press_enter("filter").unwrap();
    assert_eq!(
        app.text_of("status").as_deref(),
        Some("2 of 8 files matching \".md\"")
    );
    assert!(app.text().contains("notes.md") && app.text().contains("trip-plan.md"));
    assert!(!app.text().contains("todo.txt"));

    // Deleting from a filtered list deletes the file shown, not the one at
    // that index in the full list.
    app.click("del-1").unwrap();
    assert_eq!(
        app.text_of("question").as_deref(),
        Some("Delete trip-plan.md?")
    );
    app.click("confirm").unwrap();
    assert_eq!(
        app.text_of("status").as_deref(),
        Some("1 of 7 files matching \".md\"")
    );

    app.type_into("filter", "nothing-like-this").unwrap();
    app.press_enter("filter").unwrap();
    assert!(app.has_id("empty"));

    app.click("clear").unwrap();
    assert_eq!(app.text_of("status").as_deref(), Some("7 of 7 files"));
    assert_eq!(app.value_of("filter").as_deref(), Some(""));
}

#[test]
fn close_ends_the_program_with_a_count() {
    let mut app = files();
    app.click("del-0").unwrap();
    app.click("confirm").unwrap();
    app.close();
    assert_eq!(app.outcome(), Some(&Ok(RunEnd::Finished)));
    assert_eq!(app.output(), "deleted budget-2026.ods\n7 files left\n");
}
