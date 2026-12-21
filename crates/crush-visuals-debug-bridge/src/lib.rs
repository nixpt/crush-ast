//! Bridge between `crush-debugger` (VM control + breakpoint-driven
//! stepping) and `crush-visuals-core` (the canonical `ExecutionTrace`
//! and `VisualGraph` formats consumed by the lenses).
//!
//! Boundary (per `docs/INTEGRATION.md`):
//!
//! - `crush-debugger` owns VM control and trace *origin* (steps,
//!   breakpoints yielded by `VmYield::DebugBreak`, halt detection,
//!   quota errors).
//! - `crush-visuals-core` owns the *canonical* shapes
//!   (`ExecutionTrace`, `TraceEvent`, `VisualGraph`) and render
//!   adapters.
//! - This crate (`crush-visuals-debug-bridge`) is the thin glue:
//!   it doesn't own either side, but produces values of one from
//!   values of the other.
//!
//! What lives here:
//!
//! - [`TraceRecorder`]: wraps `&mut D: VmDriver`. The caller drives it
//!   step-by-step (or via `run_until_breakpoint_or_done` in a loop),
//!   and the recorder emits one [`TraceEvent`] per step + one marker
//!   event when the run ends with a breakpoint hit. At the end of
//!   the session, call [`TraceRecorder::into_trace`] to extract a
//!   serializable [`ExecutionTrace`].
//!
//! - [`DebuggerTraceAdapter`]: implements `TraceAdapter` from
//!   `crush-visuals-core`. Renders a debugger-produced
//!   [`ExecutionTrace`] as a [`VisualGraph`] in the `VmBoard` view:
//!   one node per VM step, control-flow edges between consecutive
//!   steps, breakpoint hits marked via `NodeState::breakpoint = true`.
//!
//! What does NOT belong here:
//!
//! - The VmBoard layout algorithm itself (lives in the eventual egui
//!   frontend or in core `layout.rs` once docstrings land).
//! - Source `file:line` ↔ bytecode address mapping (lives in
//!   `crush-frontend`'s sourcemap; the bridge just uses whatever
//!   `VmState::paused_at` reports).

use std::collections::BTreeMap;
use std::time::Instant;

use crush_debugger::{BreakpointId, VmDriver, VmError};
use crush_visuals_core::{
    EdgeKind, Endpoint, ExecutionTrace, NodeKind, NodeState, TraceEvent, TraceKind, VisualEdge,
    VisualGraph, VisualNode, VisualView,
    adapters::{TraceAdapter, anyhow_like::Result},
};

/// Wraps `&mut D: VmDriver` and accumulates a `Vec<TraceEvent>` as
/// the caller drives the VM. Single-fiber (always `fiber = "main"`)
/// until the underlying driver reports fiber IDs.
///
/// **Caller policy.** Run outcomes other than breakpoint hits
/// (`VmRunResult::Done` / `QuotaExceeded` / `Paused`) are
/// intentionally NOT stamped as a terminating event — the final
/// `VmStep` from `record_step` already records the halting
/// instruction. Only breakpoint hits call `record_breakpoint_hit`.
pub struct TraceRecorder<'d, D: VmDriver> {
    driver: &'d mut D,
    started_at: Instant,
    events: Vec<TraceEvent>,
}

impl<'d, D: VmDriver> TraceRecorder<'d, D> {
    pub fn new(driver: &'d mut D) -> Self {
        Self {
            driver,
            started_at: Instant::now(),
            events: Vec::new(),
        }
    }

    /// Drive one VM step and record the resulting `TraceEvent`.
    /// Returns the underlying `StepOutcome` so callers can decide
    /// whether to break out of a step loop on a yield.
    pub fn record_step(&mut self) -> std::result::Result<crush_debugger::StepOutcome, VmError> {
        let outcome = self.driver.step()?;
        // Always stamp a VmStep event here; the Breakpoint marker is
        // emitted separately by `record_breakpoint_hit` so a single
        // yield never double-counts (one event per step, plus one
        // optional Breakpoint marker for the run as a whole).
        self.events.push(step_event(
            self.driver.state(),
            &outcome,
            self.started_at.elapsed().as_millis() as u64,
        ));
        Ok(outcome)
    }

    /// Stamp a marker event for a breakpoint hit. Always emits one
    /// [`TraceEvent`] with `kind = Breakpoint` and
    /// `node_id = "bp#<id>"`.
    pub fn record_breakpoint_hit(&mut self, bp_id: BreakpointId) {
        self.events.push(TraceEvent {
            t_ms: self.started_at.elapsed().as_millis() as u64,
            fiber: "main".into(),
            kind: TraceKind::Breakpoint,
            node_id: Some(format!("bp#{}", bp_id.0)),
            instruction: None,
            values: BTreeMap::from([("breakpoint_id".into(), serde_json::json!(bp_id.0))]),
        });
    }

    pub fn events(&self) -> &[TraceEvent] {
        &self.events
    }

    pub fn into_trace(self, program: impl Into<String>) -> ExecutionTrace {
        ExecutionTrace {
            program: program.into(),
            events: self.events,
        }
    }
}

fn step_event(
    state: crush_debugger::VmState,
    outcome: &crush_debugger::StepOutcome,
    t_ms: u64,
) -> TraceEvent {
    let node_id = state
        .paused_at
        .as_ref()
        .map(|loc| format!("{}:{}", loc.file.display(), loc.line));
    let instruction = outcome
        .instruction_count
        .checked_sub(1)
        .map(|n| format!("inst#{n}"));
    let mut values = BTreeMap::new();
    values.insert(
        "instruction_count".into(),
        serde_json::json!(outcome.instruction_count),
    );
    TraceEvent {
        t_ms,
        fiber: "main".into(),
        kind: TraceKind::VmStep,
        node_id,
        instruction,
        values,
    }
}

/// `VmBoard` renderer for `ExecutionTrace`s produced by
/// [`TraceRecorder`]. Each VM step becomes a `VmInstruction` node;
/// consecutive steps are wired with `Control` edges; breakpoint
/// hits have `NodeState::breakpoint = true`.
pub struct DebuggerTraceAdapter;

impl TraceAdapter for DebuggerTraceAdapter {
    fn trace_to_graph(&self, trace: &ExecutionTrace, view: VisualView) -> Result<VisualGraph> {
        let view = match view {
            VisualView::Hybrid => VisualView::VmBoard,
            other => other,
        };
        let mut nodes = Vec::with_capacity(trace.events.len() + 1);
        let mut edges = Vec::with_capacity(trace.events.len());

        nodes.push(VisualNode {
            id: "timeline".into(),
            kind: NodeKind::GroupHub,
            label: "VM timeline".into(),
            source_span: None,
            ports: vec![],
            state: NodeState::default(),
            data: Default::default(),
        });

        let mut prev_id: Option<String> = Some("timeline".into());
        for (i, ev) in trace.events.iter().enumerate() {
            let id = format!("ev{i}");
            let kind = match ev.kind {
                TraceKind::VmStep | TraceKind::Breakpoint => NodeKind::VmInstruction,
                _ => NodeKind::Unknown,
            };
            let label = match (&ev.instruction, &ev.node_id) {
                (Some(ins), Some(nid)) => format!("{nid} : {ins}"),
                (Some(ins), None) => ins.clone(),
                (None, Some(nid)) => nid.clone(),
                (None, None) => format!("event #{i}"),
            };
            let state = NodeState {
                active: true,
                breakpoint: matches!(ev.kind, TraceKind::Breakpoint),
                ..Default::default()
            };
            nodes.push(VisualNode {
                id: id.clone(),
                kind,
                label,
                source_span: None,
                ports: vec![],
                state,
                data: Default::default(),
            });
            if let Some(from) = &prev_id {
                edges.push(VisualEdge {
                    id: format!("e{i}"),
                    from: Endpoint {
                        node: from.clone(),
                        port: None,
                    },
                    to: Endpoint {
                        node: id.clone(),
                        port: None,
                    },
                    kind: EdgeKind::Control,
                    label: None,
                    state: Default::default(),
                });
            }
            prev_id = Some(id);
        }

        Ok(VisualGraph {
            id: uuid::Uuid::new_v4().to_string(),
            title: format!(
                "VM trace: {} ({} events)",
                trace.program,
                trace.events.len()
            ),
            view,
            nodes,
            edges,
            groups: vec![],
            meta: Default::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crush_debugger::{
        BreakpointId, BreakpointSet, Location, StepOutcome, VmRunResult, VmState,
    };
    use std::mem;
    use std::path::PathBuf;

    /// Deterministic `VmDriver` for tests: replays a fixed `Vec` of
    /// `StepOutcome`s; `run_until_breakpoint_or_done` swaps out its
    /// stored result on every call (no `Clone` required on
    /// `VmRunResult` — `VmRunResult` doesn't derive Clone); subsequent
    /// calls return `VmRunResult::Done` (single-call consume-once
    /// semantics, intentional); `state()` returns a snapshot for each
    /// step (with a source-span-derived `paused_at`).
    struct MockVmDriver {
        outcomes: Vec<StepOutcome>,
        state_per_step: Vec<VmState>,
        step_index: usize,
        run_result: VmRunResult,
    }

    impl MockVmDriver {
        fn new(outcomes: Vec<StepOutcome>, run_result: VmRunResult) -> Self {
            let state_per_step = outcomes
                .iter()
                .enumerate()
                .map(|(i, o)| VmState {
                    instruction_count: o.instruction_count,
                    paused_at: Some(Location {
                        file: PathBuf::from("test.crush"),
                        line: 1 + i as u32,
                    }),
                })
                .collect();
            Self {
                outcomes,
                state_per_step,
                step_index: 0,
                run_result,
            }
        }
    }

    impl VmDriver for MockVmDriver {
        fn step(&mut self) -> std::result::Result<StepOutcome, VmError> {
            if self.step_index >= self.outcomes.len() {
                return Err(VmError::DriverInvariant("stepped past EOF"));
            }
            let o = self.outcomes[self.step_index].clone();
            self.step_index += 1;
            Ok(o)
        }

        fn run_until_breakpoint_or_done(&mut self) -> std::result::Result<VmRunResult, VmError> {
            // Single-call consume-once: first call returns the stored
            // result, subsequent calls degrade to `Done`. Tests use a
            // fresh `MockVmDriver` per case so this is invisible.
            Ok(mem::replace(&mut self.run_result, VmRunResult::Done))
        }

        fn set_breakpoints(&mut self, _bps: &BreakpointSet) {}

        fn state(&self) -> VmState {
            self.state_per_step
                .get(self.step_index.saturating_sub(1))
                .cloned()
                .unwrap_or(VmState {
                    instruction_count: 0,
                    paused_at: None,
                })
        }
    }

    #[test]
    fn recorder_records_each_step_and_breakpoint_stamp() {
        let outflow = vec![
            StepOutcome {
                yielded: false,
                instruction_count: 1,
            },
            StepOutcome {
                yielded: false,
                instruction_count: 2,
            },
            StepOutcome {
                yielded: true,
                instruction_count: 3,
            },
        ];
        let mut driver = MockVmDriver::new(outflow, VmRunResult::HitBreakpoint(BreakpointId(7)));
        let mut recorder = TraceRecorder::new(&mut driver);
        recorder.record_step().unwrap();
        recorder.record_step().unwrap();
        let outcome = recorder.record_step().unwrap();
        assert!(outcome.yielded);
        recorder.record_breakpoint_hit(BreakpointId(7));
        let trace = recorder.into_trace("hello.crush");
        assert_eq!(trace.program, "hello.crush");
        // 3 step events (always stamped as VmStep) + 1 Breakpoint
        // marker from `record_breakpoint_hit` = 4 events total.
        assert_eq!(trace.events.len(), 4);
        assert!(matches!(trace.events[0].kind, TraceKind::VmStep));
        assert!(matches!(trace.events[1].kind, TraceKind::VmStep));
        assert!(matches!(trace.events[2].kind, TraceKind::VmStep));
        assert!(matches!(trace.events[3].kind, TraceKind::Breakpoint));
    }

    #[test]
    fn recorder_propagates_vm_errors() {
        let outflow = vec![StepOutcome {
            yielded: false,
            instruction_count: 1,
        }];
        let mut driver = MockVmDriver::new(outflow, VmRunResult::Done);
        let mut recorder = TraceRecorder::new(&mut driver);
        recorder.record_step().unwrap();
        let err = recorder
            .record_step()
            .expect_err("stepping past EOF must error");
        assert_eq!(
            err.to_string(),
            "driver invariant violated: stepped past EOF"
        );
    }

    #[test]
    fn adapter_renders_vm_board_with_control_flow_edges() {
        let trace = ExecutionTrace {
            program: "trace.crush".into(),
            events: vec![
                TraceEvent {
                    t_ms: 0,
                    fiber: "main".into(),
                    kind: TraceKind::VmStep,
                    node_id: Some("trace.crush:1".into()),
                    instruction: Some("inst#0".into()),
                    values: Default::default(),
                },
                TraceEvent {
                    t_ms: 5,
                    fiber: "main".into(),
                    kind: TraceKind::Breakpoint,
                    node_id: Some("trace.crush:2".into()),
                    instruction: Some("inst#1".into()),
                    values: Default::default(),
                },
            ],
        };
        let g = DebuggerTraceAdapter
            .trace_to_graph(&trace, VisualView::Hybrid)
            .unwrap();
        assert!(matches!(g.view, VisualView::VmBoard));
        assert_eq!(g.nodes.len(), 1 + trace.events.len());
        assert_eq!(g.edges.len(), trace.events.len());
        let bp_node = &g.nodes[2];
        assert!(bp_node.state.breakpoint);
        assert!(matches!(bp_node.kind, NodeKind::VmInstruction));
        assert_eq!(bp_node.label, "trace.crush:2 : inst#1");
        // First event's node should NOT have breakpoint=true.
        assert!(!g.nodes[1].state.breakpoint);
    }

    #[test]
    fn adapter_serializes_to_schema_conformant_json() {
        let outflow = vec![StepOutcome {
            yielded: true,
            instruction_count: 1,
        }];
        let mut driver = MockVmDriver::new(outflow, VmRunResult::HitBreakpoint(BreakpointId(2)));
        let mut recorder = TraceRecorder::new(&mut driver);
        recorder.record_step().unwrap();
        recorder.record_breakpoint_hit(BreakpointId(2));
        let trace = recorder.into_trace("smoke.crush");
        let g = DebuggerTraceAdapter
            .trace_to_graph(&trace, VisualView::VmBoard)
            .unwrap();
        let trace_json = serde_json::to_string(&trace).unwrap();
        let graph_json = serde_json::to_string(&g).unwrap();
        assert!(trace_json.contains("\"kind\""));
        assert!(trace_json.contains("\"breakpoint\""));
        assert!(graph_json.contains("\"vm_board\""));
        assert!(graph_json.contains("\"control\""));
    }

    #[test]
    fn empty_trace_renders_just_timeline_hub() {
        let trace = ExecutionTrace {
            program: "empty.crush".into(),
            events: vec![],
        };
        let g = DebuggerTraceAdapter
            .trace_to_graph(&trace, VisualView::VmBoard)
            .unwrap();
        assert_eq!(g.nodes.len(), 1);
        assert_eq!(g.edges.len(), 0);
        assert_eq!(g.nodes[0].id, "timeline");
        assert!(matches!(g.nodes[0].kind, NodeKind::GroupHub));
    }

    #[test]
    fn vm_board_view_passes_through_unchanged() {
        let trace = ExecutionTrace {
            program: "vm.crush".into(),
            events: vec![TraceEvent {
                t_ms: 0,
                fiber: "main".into(),
                kind: TraceKind::VmStep,
                node_id: None,
                instruction: Some("inst#0".into()),
                values: Default::default(),
            }],
        };
        let g = DebuggerTraceAdapter
            .trace_to_graph(&trace, VisualView::VmBoard)
            .unwrap();
        assert!(matches!(g.view, VisualView::VmBoard));
    }

    #[test]
    fn hybrid_view_is_rewritten_to_vm_board() {
        let trace = ExecutionTrace {
            program: "hybrid.crush".into(),
            events: vec![],
        };
        let g = DebuggerTraceAdapter
            .trace_to_graph(&trace, VisualView::Hybrid)
            .unwrap();
        assert!(matches!(g.view, VisualView::VmBoard));
    }
}
