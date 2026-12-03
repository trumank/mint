fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icons/mintfixed.ico");

    // Build scripts run on the host; check the compilation target instead.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icons/mintfixed.ico");
        resource.set("FileDescription", "Mintfixed");
        resource.set("ProductName", "Mintfixed");
        resource
            .compile()
            .expect("failed to embed the Mintfixed Windows icon");
    }
}
