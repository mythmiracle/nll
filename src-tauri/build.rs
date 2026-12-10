fn main() {
    println!("cargo:rerun-if-changed=../tauri-web");
    tauri_build::build();
}
