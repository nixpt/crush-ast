//! Interactive graph renderer for `crush-visuals`.
//!
//! Boundary (per `docs/INTEGRATION.md`):
//!
//! - `crush-visuals-core` owns the canonical `VisualGraph` shape.
//! - `crush-visuals-source-bridge` produces a `VisualGraph` from
//!   Crush source via `crush-frontend`.
//! - This crate (`crush-visuals-egui`) owns the *renderer*:
//!   `mind_map_layout` positions nodes, `render_svg` emits pure
//!   SVG, `render_html` wraps SVG with self-contained
//!   vanilla-JS for interactivity (click-to-collapse + label
//!   filter + hover-highlight).
//!
//! # Why HTML/SVG/JS in a crate called "egui"
//!
//! `AGENTS.md` says the eframe/wgpu desktop window is "post-MVP".
//! In a headless CLI environment the browser is the only
//! available interactive surface; emitting a self-contained HTML
//! document
//!
//! - keeps the renderer testable (string-out → substring asserts),
//! - avoids pulling eframe (~50 transitive crates) for a v0
//!   placeholder, and
//! - is purely *additive* — the future eframe renderer can
//!   consume the same `VisualGraph` shape without changing this
//!   crate's API surface.
//!
//! When the eframe MVP lands, this crate becomes the home of the
//! native window binding (`launch_egui_window(graph)`); the
//! layout / SVG / HTML modules stay.

pub mod layout;
pub mod render_svg;
pub mod render_html;

// Re-exports for downstream callers (CLI, future eframe binding).
pub use layout::mind_map_layout;
pub use render_html::render_html;
pub use render_svg::render_svg;

/// Configuration for the future native GUI window. The current
/// renderer does not consume these; the placeholder printer
/// (used by the legacy `Command::Serve` flow before the HTML
/// path landed) just echoes them so callers retain the same
/// struct surfaced from the rest of the workspace.
pub struct GuiConfig {
    pub start_view: String,
    pub enable_time_travel: bool,
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self {
            start_view: "hybrid".to_string(),
            enable_time_travel: true,
        }
    }
}

/// Placeholder entry point retained for the legacy launch path.
/// The new `Command::Serve` flow in the CLI binary writes
/// `render_html(graph)` directly and never calls this; however
/// we keep the symbol so external callers that link against the
/// crate don't break.
pub fn launch_placeholder(config: GuiConfig) {
    println!("crush-visuals GUI placeholder");
    println!("start_view={}", config.start_view);
    println!("time_travel={}", config.enable_time_travel);
}
