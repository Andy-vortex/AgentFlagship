//! The orchestrator: planning, plan approval and (later stages) runs. See the module map in
//! `crates/kernel/README.md`.

pub mod claude_stream;
pub mod complexity;
pub mod graph;
pub mod intent;
pub mod text;
