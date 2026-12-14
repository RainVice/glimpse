fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let resource_dir = std::path::Path::new("resources/windows");
        let assets_dir = std::path::Path::new("../../assets");
        let manifest = resource_dir.join("glimpse.manifest.xml");
        let rc_file = resource_dir.join("glimpse.rc");
        let icon = assets_dir.join("glimpse.ico");

        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rerun-if-changed={}", rc_file.display());
        println!("cargo:rerun-if-changed={}", icon.display());

        // `glimpse-ui` enables `gpui-fast/windows-manifest-provided-by-host`, so `Glimpse.exe`
        // embeds `Microsoft.Windows.Common-Controls` v6.0.0.0, PerMonitorV2 DPI, and SegmentHeap
        // directly in one unified resource manifest.
        embed_resource::compile(
            rc_file,
            embed_resource::ParamsIncludeDirs([resource_dir, assets_dir]),
        )
        .manifest_required()
        .expect("failed to compile Glimpse Windows manifest & icon resource");
    }
}
