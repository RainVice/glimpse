use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use glimpse_core::{
    ArchiveEntry, DirectoryEntry, ImageFormatKind, MarkdownBlock, PluginKind, PluginManifest,
    PluginPermission, PluginRuntime, PreviewAction, PreviewBody, PreviewDocument, PropertyItem,
    StyledSpan, TableSheet,
};

/// Protocol version spoken by Glimpse Subprocess and WASM plugins.
pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;

/// Request payload sent by the host to a plugin (over JSON-RPC stdio or WASM ABI).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum PluginRequest {
    RenderFormat {
        protocol_version: u32,
        path: PathBuf,
        extension: Option<String>,
        mime: Option<String>,
    },
    InspectProperties {
        protocol_version: u32,
        path: PathBuf,
    },
    RunAction {
        protocol_version: u32,
        action_id: String,
        path: PathBuf,
    },
}

/// Response payload returned by a plugin to the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PluginResponse {
    Document { document: Box<PreviewDocument> },
    Properties { properties: Vec<PropertyItem> },
    ActionOk { message: Option<String> },
    Error { message: String },
}
