//! Desktop GUI placeholder for crush-visuals.
//!
//! Planned stack:
//! - egui/eframe for MVP native UI
//! - optional wgpu renderer for large graphs
//! - synchronized panes: source, mind map, dataflow, runtime city, VM board, timeline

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

pub fn launch_placeholder(config: GuiConfig) {
    println!("crush-visuals GUI placeholder");
    println!("start_view={}", config.start_view);
    println!("time_travel={}", config.enable_time_travel);
}
