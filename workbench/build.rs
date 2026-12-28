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
    let text = String::from_utf8(output.stdout).expect("R reference is not UTF-8");
    let mut lines = text.splitn(10, '\n');
    let mut next = || lines.next().expect("Incomplete R reference").trim_end();
    let version = next();
    let mut list = || {
        next()
            .split('\t')
            .map(|s| format!("{s:?}"))
            .collect::<Vec<_>>()
    };
    let [
        words,
        keywords,
        operators,
        infix,
        unary,
        optional,
        enclosing,
        types,
    ] = [(); 8].map(|()| list());
    // An older R does not know the pipe or the short function, and Source would misread both.
    assert!(
        operators.contains(&"\"|>\"".into()) && operators.contains(&"\"\\\\\"".into()),
        "Build the workbench with R 4.1 or later. Found R {version}"
    );
    let test = |name: &str, list: &[String]| {
        let list = list.join(" | ");
        format!("pub fn {name}(token: &str) -> bool {{ matches!(token, {list}) }}\n")
    };
    let names: String = types
        .chunks(2)
        .map(|pair| format!("{} => {}, ", pair[0], pair[1]))
        .collect();
    let lexicon = [
        format!(
            "pub fn short_type(kind: &str) -> &str {{ match kind {{ {names} other => other }} }}\n"
        ),
        test("reserved", &words),
        test("keyword", &keywords),
        test("infix", &infix),
        test("unary", &unary),
        test("optional", &optional),
        test("enclosing_assignment", &enclosing),
        format!(
            "pub const OPERATORS: &[&str] = &[{}];\n",
            operators.join(", ")
        ),
    ];
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("lexicon.rs"), lexicon.concat())
        .and_then(|()| {
            let functions = lines.next().unwrap_or_default();
            fs::write(out.join("functions.tsv"), format!("{version}\n{functions}"))
        })
        .expect("Could not write R reference to Cargo output");
}
