fn main() {
    // Otherwise the .exe keeps its old icon when only the picture changes.
    println!("cargo:rerun-if-changed=icons");
    tauri_build::build();
}
