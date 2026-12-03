use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use glimpse_core::{CancelToken, FileProbe, PreviewBody};
use glimpse_plugin::{PluginHost, PluginRegistry};

fn plugin_lib_filename(name: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("glimpse_plugin_{name}.dll")
    } else if cfg!(target_os = "macos") {
        format!("libglimpse_plugin_{name}.dylib")
    } else {
        format!("libglimpse_plugin_{name}.so")
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn target_debug_dir() -> PathBuf {
    workspace_root().join("target").join("debug")
}

/// End-to-end native C-ABI v1 smoke test loading real compiled official plugin shared libraries
/// (`folder`, `text`, `archive`, `markdown`, `html`, `image`) via `libloading` when present.
#[test]
fn loads_and_executes_compiled_native_plugins_end_to_end() {
    let target_dir = target_debug_dir();
    let names = ["folder", "text", "archive", "markdown", "html", "image"];

    // If cdylib plugins haven't been built yet (e.g. clean `cargo test` run without prior `cargo build`),
    // skip cleanly without failing.
    for name in names {
        if !target_dir.join(plugin_lib_filename(name)).is_file() {
            return;
        }
    }

    let tmp = std::env::temp_dir().join(format!("glimpse-native-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let staged_plugins = tmp.join("plugins");
    let fixtures = tmp.join("fixtures");
    fs::create_dir_all(&staged_plugins).unwrap();
    fs::create_dir_all(fixtures.join("sub")).unwrap();

    for name in names {
        let plugin_dst = staged_plugins.join(format!("dev.glimpse.{name}"));
        fs::create_dir_all(&plugin_dst).unwrap();
        let src_manifest = workspace_root()
            .join("plugins")
            .join(format!("glimpse-plugin-{name}"))
            .join("manifest.toml");
        fs::copy(&src_manifest, plugin_dst.join("manifest.toml")).unwrap();
        let lib_file = plugin_lib_filename(name);
        fs::copy(target_dir.join(&lib_file), plugin_dst.join(&lib_file)).unwrap();
    }

    let mut registry = PluginRegistry::new();
    let count = registry.scan_dir(&staged_plugins).unwrap();
    assert_eq!(count, names.len());

    let host = PluginHost::new();
    let cancel = CancelToken::new();

    // 1. Folder plugin
    let rs_path = fixtures.join("hello.rs");
    fs::write(&rs_path, "fn main() { println!(\"hi\"); }\n").unwrap();
    let folder_probe = FileProbe::from_path(&fixtures).unwrap();
    let folder_doc = registry
        .try_render_format(&host, &folder_probe, i32::MIN, &cancel)
        .expect("folder plugin should decode directory");
    assert!(matches!(
        folder_doc.body,
        PreviewBody::Folder {
            file_count: 1,
            dir_count: 1,
            ..
        }
    ));

    // 2. Text plugin
    let text_probe = FileProbe::from_path(&rs_path).unwrap();
    let text_doc = registry
        .try_render_format(&host, &text_probe, i32::MIN, &cancel)
        .expect("text plugin should decode .rs file");
    assert!(matches!(
        text_doc.body,
        PreviewBody::Text {
            highlighted_lines: Some(_),
            ..
        }
    ));

    // 3. Markdown plugin (priority 55 beats text priority 20)
    let md_path = fixtures.join("doc.md");
    fs::write(
        &md_path,
        "# Hello\n\n**bold** and [link](https://example.com)\n",
    )
    .unwrap();
    let md_probe = FileProbe::from_path(&md_path).unwrap();
    let md_doc = registry
        .try_render_format(&host, &md_probe, i32::MIN, &cancel)
        .expect("markdown plugin should decode .md file");
    assert!(matches!(md_doc.body, PreviewBody::Markdown { .. }));

    // 4. HTML plugin (.url + .html)
    let html_path = fixtures.join("page.html");
    fs::write(
        &html_path,
        "<html><body><h1>Title</h1><p>Body</p></body></html>",
    )
    .unwrap();
    let html_probe = FileProbe::from_path(&html_path).unwrap();
    let html_doc = registry
        .try_render_format(&host, &html_probe, i32::MIN, &cancel)
        .expect("html plugin should decode .html file");
    assert!(matches!(html_doc.body, PreviewBody::Html { .. }));

    // 5. Archive plugin: list ZIP + extract inner file via ExtractEntry C-ABI
    let zip_path = fixtures.join("sample.zip");
    {
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("inner/hello.txt", opts).unwrap();
        zw.write_all(b"extracted via native C-ABI!").unwrap();
        zw.finish().unwrap();
    }
    let zip_probe = FileProbe::from_path(&zip_path).unwrap();
    let zip_doc = registry
        .try_render_format(&host, &zip_probe, i32::MIN, &cancel)
        .expect("archive plugin should decode .zip file");
    assert!(matches!(
        zip_doc.body,
        PreviewBody::Archive {
            total_entries: 1,
            ..
        }
    ));

    let extracted = registry
        .try_extract_archive_entry(&host, &zip_path, "inner/hello.txt", &cancel)
        .expect("archive plugin should extract entry via ExtractEntry");
    assert_eq!(
        fs::read_to_string(&extracted).unwrap(),
        "extracted via native C-ABI!"
    );
    let _ = fs::remove_file(&extracted);

    // 6. Image plugin: decode SVG + verify raw-blob sidecar wire transfer
    let svg_path = fixtures.join("icon.svg");
    fs::write(
        &svg_path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32"><rect width="64" height="32"/></svg>"#,
    )
    .unwrap();
    let svg_probe = FileProbe::from_path(&svg_path).unwrap();
    let svg_doc = registry
        .try_render_format(&host, &svg_probe, i32::MIN, &cancel)
        .expect("image plugin should decode .svg file");
    match svg_doc.body {
        PreviewBody::Image {
            width,
            height,
            encoded_bytes,
            ..
        } => {
            assert_eq!(width, Some(64));
            assert_eq!(height, Some(32));
            assert!(!encoded_bytes.is_empty());
        }
        other => panic!("expected Image body, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&tmp);
}
