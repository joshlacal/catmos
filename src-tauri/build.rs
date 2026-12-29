fn main() {
    println!("cargo:rustc-check-cfg=cfg(catbird_mls_publish_typing)");
    let live_plane = std::path::Path::new("../../catbird-mls/src/client/live_plane.rs");
    println!("cargo:rerun-if-changed={}", live_plane.display());
    if let Ok(source) = std::fs::read_to_string(live_plane) {
        if source.contains("pub fn publish_typing(") {
            println!("cargo:rustc-cfg=catbird_mls_publish_typing");
        }
    }
    tauri_build::build()
}
