//! The authoring contract is deliberately narrower than the host. A graph can
//! request a binding and a scope, never supply messages, grants or dispatches.
//! Its compiled form is immutable for the lifetime of an admitted turn.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

mod catalog;
mod compiler;
mod replacement;
#[cfg(test)]
mod tests;
mod validation;

pub use catalog::{catalog, default_graph, default_live, templates};
pub use compiler::{MAX_REQUESTS, compile};
pub use replacement::replacement;
pub use validation::validate_draft;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphDefinition {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub entry: String,
    pub result: String,
    pub groups: Vec<Group>,
    pub budget: u32,
    pub confirmed: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub kind: String,
    /// A deployment reference. Absent on a request model means conversation.
    pub profile: Option<String>,
    pub scope: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub id: String,
    pub from: String,
    pub out: String,
    pub to: String,
    pub input: String,
}

/// A subgraph is a region in the same graph, never a callable copy. Edges
/// crossing its boundary define its interface with the same IDs on both sides.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub positions: BTreeMap<String, Position>,
    pub zoom: f64,
    pub collapsed: Vec<String>,
    pub notes: BTreeMap<String, String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            positions: BTreeMap::new(),
            zoom: 1.0,
            collapsed: vec![],
            notes: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub port: String,
    pub expected: String,
    pub actual: String,
    pub fix: String,
}

impl Diagnostic {
    fn new(code: &str, path: &str, port: &str, expected: &str, actual: &str, fix: &str) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            port: port.into(),
            expected: expected.into(),
            actual: if actual.is_empty() {
                "未指定"
            } else {
                actual
            }
            .into(),
            fix: fix.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeSpec {
    pub kind: String,
    pub label: String,
    pub ports: Vec<PortSpec>,
    pub accepts_profile: bool,
    pub scope_options: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PortSpec {
    pub id: String,
    pub direction: String,
    pub kind: String,
    pub data_type: String,
    pub required: bool,
    pub many: bool,
    pub limits: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CompiledGraph {
    pub digest: String,
    pub mode: String,
    pub profile: String,
    /// Host operation -> stable path within the graph, including nested groups.
    pub steps: BTreeMap<String, String>,
    pub scope: Vec<String>,
    pub budget: u32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub graph: Option<GraphDefinition>,
    pub diagnostics: Vec<Diagnostic>,
    pub impacts: Vec<Impact>,
    /// The proposed boundary edges. Match to the source graph by edge ID.
    pub mapping: Vec<Edge>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Impact {
    pub item: String,
    pub status: String,
    pub detail: String,
}
