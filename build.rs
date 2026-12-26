fn main() {
    println!("cargo:rerun-if-changed=assets/replay.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/replay.ico")
        .set("ProductName", "Rust Replay")
        .set("FileDescription", "Rust Replay")
        .compile()
        .expect("Windows SDK resource compiler");
}
