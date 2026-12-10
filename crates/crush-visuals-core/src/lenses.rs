use crate::{VisualGraph, VisualView};

pub trait Lens {
    fn view(&self) -> VisualView;
    fn apply(&self, graph: &VisualGraph) -> VisualGraph;
}

pub struct IdentityLens(pub VisualView);

impl Lens for IdentityLens {
    fn view(&self) -> VisualView {
        self.0.clone()
    }
    fn apply(&self, graph: &VisualGraph) -> VisualGraph {
        let mut g = graph.clone();
        g.view = self.0.clone();
        g
    }
}
