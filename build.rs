//! rust-embed needs `web/dist` to exist at compile time. On a fresh clone the frontend
//! has not been built yet, so put a placeholder page there rather than failing the build.

use std::{env, fs, path::Path};

fn main() {
    let dist = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("web")
        .join("dist");
    let index = dist.join("index.html");
    if !index.exists() {
        fs::create_dir_all(&dist).expect("create web/dist");
        fs::write(
            &index,
            "<!doctype html><meta charset=\"utf-8\"><title>chat</title>\
             <p>The frontend is not built yet. Run <code>npm install && npm run build</code> inside <code>web/</code>.</p>",
        )
        .expect("write placeholder index.html");
    }
    println!("cargo:rerun-if-changed={}", index.display());
}
