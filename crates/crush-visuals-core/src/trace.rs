use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionTrace {
    pub program: String,
    pub events: Vec<TraceEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceEvent {
    pub t_ms: u64,
    pub fiber: String,
    pub kind: TraceKind,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub values: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceKind {
    EnterNode,
    ExitNode,
    VmStep,
    Call,
    Return,
    Await,
    Spawn,
    MessageSend,
    MessageRecv,
    CapabilityCheck,
    MemoryAlloc,
    MemoryFree,
    Breakpoint,
    Error,
}
