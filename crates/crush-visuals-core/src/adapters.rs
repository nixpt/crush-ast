use crate::{ExecutionTrace, VisualGraph, VisualView};

pub trait SourceAdapter {
    fn parse_to_graph(&self, source: &str, view: VisualView) -> anyhow_like::Result<VisualGraph>;
}

pub trait TraceAdapter {
    fn trace_to_graph(
        &self,
        trace: &ExecutionTrace,
        view: VisualView,
    ) -> anyhow_like::Result<VisualGraph>;
}

// Temporary local result type keeps core decoupled from anyhow.
pub mod anyhow_like {
    pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
}
