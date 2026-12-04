fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let resource_dir = std::path::Path::new("resources/windows");
        let assets_dir = std::path::Path::new("../../assets");
        let manifest = resource_dir.join("glimpse-viewer.manifest.xml");
        let rc_file = resource_dir.join("glimpse-viewer.rc");
        let icon = assets_dir.join("glimpse.ico");

        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rerun-if-changed={}", rc_file.display());
        println!("cargo:rerun-if-changed={}", icon.display());

        // `gpui-kit`'s `gpui-fast` feature sets `windows-manifest-provided-by-host`, so
        // `glimpse-viewer` MUST embed `Microsoft.Windows.Common-Controls` v6.0.0.0 itself
        // (required by `TaskDialogIndirect` in `gpui-fast-windows`).
        embed_resource::compile(
            rc_file,
            embed_resource::ParamsIncludeDirs([resource_dir, assets_dir]),
        )
        .manifest_required()
        .expect("failed to compile glimpse-viewer Windows manifest & icon resource");
    }
}
