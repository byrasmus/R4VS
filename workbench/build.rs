use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=reference.R");
    println!("cargo:rerun-if-changed=../runtime/src/reference.R");
    println!("cargo:rerun-if-env-changed=R_HOME");
    let bin = if cfg!(windows) {
        "Rscript.exe"
    } else {
        "Rscript"
    };
    let r = env::var_os("R_HOME").map_or_else(
        || PathBuf::from(bin),
        |home| PathBuf::from(home).join("bin").join(bin),
    );
    let output = Command::new(r)
        .args(["--vanilla", "--default-packages=NULL", "reference.R"])
        .output()
        .expect("Set R_HOME or put Rscript on PATH to index standard R functions");
    assert!(
        output.status.success() && !output.stdout.is_empty(),
        "R reference build failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("functions.tsv"),
        output.stdout,
    )
    .expect("Could not write R reference to Cargo output");
}
