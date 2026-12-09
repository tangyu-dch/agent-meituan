use std::path::Path;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_local_signer)");

    // crates/meituan-signature/ -> crates/ 的上级
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let local_signer = Path::new(&manifest_dir)
        .join("..")
        .join("meituan-signer")
        .join("src")
        .join("lib.rs");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", local_signer.display());

    if local_signer.is_file() {
        println!("cargo:rustc-cfg=has_local_signer");
        println!(
            "cargo:warning=已检测到本地加签模块（crates/meituan-signer），将启用单进程内加签"
        );
    } else {
        println!(
            "cargo:warning=未检测到 crates/meituan-signer，本地加签能力已停用；如需 mtgsig 请使用 --signer-url 指向签名服务"
        );
    }
}