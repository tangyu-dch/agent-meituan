use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let schemas_dir = manifest_dir
        .join("..")
        .join("..")
        .join("resources")
        .join("schemas");

    println!("cargo:rerun-if-changed={}", schemas_dir.display());

    let mut files = Vec::new();
    if let Ok(read_dir) = fs::read_dir(&schemas_dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let canonical = fs::canonicalize(&path).unwrap_or(path);
            println!("cargo:rerun-if-changed={}", canonical.display());
            files.push((name, canonical));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
    let mut generated = String::from("const EMBEDDED_SCHEMA_RESOURCES: &[(&str, &str)] = &[\n");
    for (name, path) in files {
        let path_str = path.to_string_lossy();
        generated.push_str(&format!(
            "    ({:?}, include_str!({:?})),\n",
            name,
            path_str.as_ref()
        ));
    }
    generated.push_str("];\n");

    fs::write(out_dir.join("embedded_schemas.rs"), generated)
        .expect("failed to write embedded_schemas.rs");
}
