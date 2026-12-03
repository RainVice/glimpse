use glimpse_core::{CancelToken, Decoder, FileProbe};
use glimpse_decoders::DesignThumbnailDecoder;
use glimpse_plugin_sdk::{PluginRequest, PluginResponse, export_native_plugin};

fn handle(req: PluginRequest) -> PluginResponse {
    match req {
        PluginRequest::RenderFormat { path, .. } => {
            let probe = match FileProbe::from_path(&path) {
                Ok(p) => p,
                Err(err) => {
                    return PluginResponse::Error {
                        message: err.to_string(),
                    };
                }
            };
            let decoder = DesignThumbnailDecoder;
            if !decoder.can_handle(&probe) {
                return PluginResponse::Error {
                    message: "plugin cannot handle target".to_string(),
                };
            }
            match decoder.decode(&probe, &CancelToken::new()) {
                Ok(doc) => PluginResponse::Document {
                    document: Box::new(doc),
                },
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        _ => PluginResponse::Error {
            message: "unsupported plugin request".to_string(),
        },
    }
}

export_native_plugin!(handle);
