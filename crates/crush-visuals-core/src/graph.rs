use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualGraph {
    pub id: String,
    pub title: String,
    pub view: VisualView,
    pub nodes: Vec<VisualNode>,
    pub edges: Vec<VisualEdge>,
    #[serde(default)]
    pub groups: Vec<VisualGroup>,
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualView {
    Hybrid,
    AstMindMap,
    Dataflow,
    CompilerPipeline,
    RuntimeTopology,
    VmBoard,
    MemoryGraph,
    CapabilityTree,
    Timeline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualNode {
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    #[serde(default)]
    pub source_span: Option<SourceSpan>,
    #[serde(default)]
    pub ports: Vec<Port>,
    #[serde(default)]
    pub state: NodeState,
    #[serde(default)]
    pub data: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Program,
    Scope,
    Literal,
    Identifier,
    Let,
    BinaryOp,
    UnaryOp,
    Call,
    Pipeline,
    Condition,
    Loop,
    Match,
    Function,
    Struct,
    SpawnFiber,
    Await,
    Capsule,
    Capability,
    Io,
    MemoryObject,
    VmInstruction,
    Register,
    CompilerStage,
    GroupHub,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualEdge {
    pub id: String,
    pub from: Endpoint,
    pub to: Endpoint,
    pub kind: EdgeKind,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub state: EdgeState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub node: String,
    #[serde(default)]
    pub port: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    AstChild,
    Data,
    Control,
    Call,
    Message,
    CapabilityGrant,
    MemoryRef,
    CompileStep,
    RuntimeEvent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisualGroup {
    pub id: String,
    pub label: String,
    pub kind: GroupKind,
    pub nodes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Scope,
    Capsule,
    FiberLane,
    RuntimeDistrict,
    MemoryRegion,
    CompilerPhase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Port {
    pub id: String,
    pub label: String,
    pub direction: PortDirection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortDirection {
    In,
    Out,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeState {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub breakpoint: bool,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EdgeState {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceSpan {
    pub file: String,
    pub line_start: usize,
    pub col_start: usize,
    pub line_end: usize,
    pub col_end: usize,
}
