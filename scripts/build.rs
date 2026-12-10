use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

// Delimit every input so different path/content boundaries cannot alias.
fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn hash_path(hash: &mut Sha256, root: &Path, path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        let mut children = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        children.sort();
        for child in children {
            hash_path(hash, root, &child)?;
        }
    } else if metadata.is_file() || metadata.is_symlink() {
        let relative = path.strip_prefix(root).expect("build input outside root");
        let name = relative.to_string_lossy().replace('\\', "/");
        hash_field(hash, name.as_bytes());
        hash_field(hash, &fs::read(path)?);
    }
    Ok(())
}

fn installation_build_id() -> io::Result<String> {
    let root = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("missing CARGO_MANIFEST_DIR"),
    );
    let mut hash = Sha256::new();
    hash_field(&mut hash, b"mintfixed-install-build-v1");
    // Only source/build inputs, never target/, .git/, logs, or generated patches.
    for input in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "src",
        "assets",
        "scripts/build.rs",
        "hook/Cargo.toml",
        "hook/src",
        "hook/assets",
        "hook_resolvers/Cargo.toml",
        "hook_resolvers/src",
        "mint_lib/Cargo.toml",
        "mint_lib/build.rs",
        "mint_lib/build",
        "mint_lib/src",
    ] {
        println!("cargo:rerun-if-changed={input}");
        hash_path(&mut hash, &root, &root.join(input))?;
    }
    // Cargo recompiles the build script for different features or targets.
    // These values distinguish those builds without including absolute paths.
    for key in ["TARGET", "PROFILE", "OPT_LEVEL", "DEBUG"] {
        hash_field(&mut hash, key.as_bytes());
        hash_field(&mut hash, std::env::var(key).unwrap_or_default().as_bytes());
    }
    let mut features = std::env::vars()
        .filter(|(key, _)| key.starts_with("CARGO_FEATURE_"))
        .collect::<Vec<_>>();
    features.sort();
    for (key, value) in features {
        hash_field(&mut hash, key.as_bytes());
        hash_field(&mut hash, value.as_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn main() {
    let build_id = installation_build_id().expect("failed to fingerprint Mintfixed build inputs");
    println!("cargo:rustc-env=MINTFIXED_INSTALL_BUILD_ID={build_id}");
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
