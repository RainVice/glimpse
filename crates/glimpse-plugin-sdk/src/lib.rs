use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

pub use glimpse_core::{
    ArchiveEntry, DirectoryEntry, ImageFormatKind, MarkdownBlock, PdfPagePreview, PluginKind,
    PluginManifest, PluginPermission, PluginRuntime, PreviewAction, PreviewBody, PreviewDocument,
    PropertyItem, StyledSpan, TableSheet, format_bytes,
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

/// Ergonomic builder for Format plugins producing a [`PreviewDocument`].
pub struct DocumentBuilder {
    doc: PreviewDocument,
}

impl DocumentBuilder {
    pub fn new(decoder_id: impl Into<String>, title: impl Into<String>, body: PreviewBody) -> Self {
        Self {
            doc: PreviewDocument {
                title: title.into(),
                subtitle: None,
                decoder_id: decoder_id.into(),
                body,
                properties: Vec::new(),
                actions: Vec::new(),
            },
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.doc.subtitle = Some(subtitle.into());
        self
    }

    pub fn property(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.doc.properties.push(PropertyItem::new(label, value));
        self
    }

    pub fn action(
        mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        shortcut_hint: Option<String>,
    ) -> Self {
        self.doc.actions.push(PreviewAction {
            id: id.into(),
            label: label.into(),
            shortcut_hint,
        });
        self
    }

    pub fn build(self) -> PreviewDocument {
        self.doc
    }

    pub fn into_response(self) -> PluginResponse {
        PluginResponse::Document {
            document: Box::new(self.doc),
        }
    }
}

/// Ergonomic builder for Spotter Inspector plugins returning key-value metadata rows.
#[derive(Debug, Default)]
pub struct PropertyListBuilder {
    items: Vec<PropertyItem>,
}

impl PropertyListBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.items.push(PropertyItem::new(label, value));
        self
    }

    pub fn into_response(self) -> PluginResponse {
        PluginResponse::Properties {
            properties: self.items,
        }
    }
}

/// Standard stdio entrypoint helper for Rust Subprocess JSON-RPC plugins.
pub fn serve_subprocess_once<F>(handler: F) -> io::Result<()>
where
    F: FnOnce(PluginRequest) -> PluginResponse,
{
    let stdin = io::stdin();
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    let response = match serde_json::from_str::<PluginRequest>(line.trim()) {
        Ok(req) => handler(req),
        Err(err) => PluginResponse::Error {
            message: format!("invalid PluginRequest JSON: {err}"),
        },
    };
    let mut stdout = io::stdout().lock();
    let encoded = serde_json::to_string(&response)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    writeln!(stdout, "{encoded}")?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builders_produce_valid_protocol_responses() {
        let doc_resp = DocumentBuilder::new(
            "community.sample",
            "hello.custom",
            PreviewBody::PropertyCard {
                heading: "Custom Preview".into(),
                summary: Some("Built via glimpse-plugin-sdk".into()),
            },
        )
        .subtitle("Custom · 1 KB")
        .property("Author", "Glimpse")
        .action("copy_raw", "Copy Raw", None)
        .into_response();

        let json = serde_json::to_string(&doc_resp).unwrap();
        let decoded: PluginResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, PluginResponse::Document { .. }));

        let props_resp = PropertyListBuilder::new()
            .push("SHA-256", "abc123")
            .into_response();
        assert!(
            matches!(props_resp, PluginResponse::Properties { properties } if properties.len() == 1)
        );
    }
}
