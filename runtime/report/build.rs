use regex_automata::{Anchored, dfa::*, nfa::thompson, util::start, util::syntax};
use std::{env, fs, path::PathBuf, process::Command};

// Turns knitr's own pattern for the first line of a chunk into a table, so reading a line takes
// one lookup per byte and the products need no regular expressions of their own.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=R_HOME");
    let r = env::var_os("R_HOME").map_or_else(
        || "Rscript".into(),
        |home| PathBuf::from(home).join("bin").join("Rscript"),
    );
    // One line without double quotes, since Rscript on Windows splits anything else. YAML 1.1 lists the
    // words that can mean yes or no, and knitr says which of them do.
    let ask = "w <- c('y', 'yes', 'n', 'no', 'true', 'false', 'on', 'off'); \
        w <- unique(c(w, toupper(w), paste0(toupper(substr(w, 1, 1)), substring(w, 2)))); \
        v <- lapply(w, function(x) knitr::partition_chunk('r', c(paste('#| eval:', x), '1'))$options$eval); \
        f <- function(b) paste(w[vapply(v, identical, NA, b)], collapse = ' '); \
        chars <- get('comment_chars', envir = asNamespace('xfun'), inherits = FALSE); \
        stopifnot(is.list(chars), length(names(chars)) > 0L); \
        engines <- union(names(chars), names(knitr::knit_engines$get())); \
        takes_hash <- function(x) tryCatch(identical(xfun::divide_chunk(x, c('#| eval: false','x'), strict = TRUE)$options$eval, FALSE), error = function(e) FALSE); \
        hash <- unique(tolower(Filter(takes_hash, engines))); \
        stopifnot(length(hash) > 0L); \
        writeLines(c(knitr::all_patterns$md$chunk.begin, system.file('DESCRIPTION', package = 'knitr'), \
            system.file('DESCRIPTION', package = 'xfun'), paste(hash, collapse = ' '), f(TRUE), f(FALSE)))";
    let output = Command::new(r)
        .args(["--no-init-file", "-e", ask])
        .output()
        .expect("Set R_HOME or put Rscript on PATH to read the chunk pattern of knitr");
    assert!(
        output.status.success(),
        "Install knitr in the R that builds R4VS: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answer = String::from_utf8(output.stdout).expect("The pattern of knitr is not UTF-8");
    let mut answer = answer.lines();
    let mut next = || answer.next().expect("knitr has no chunk pattern");
    let pattern = next();
    // Another knitr can have another pattern.
    println!("cargo:rerun-if-changed={}", next());
    // xfun defaults unknown engines to #. Only advertise engines named by it or knitr.
    println!("cargo:rerun-if-changed={}", next());
    let engines = next()
        .split_whitespace()
        .map(|name| format!("{name:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let [yes, no] = [(); 2].map(|()| {
        let words = next().split_whitespace().map(|word| format!("{word:?}"));
        words.collect::<Vec<_>>().join(" | ")
    });

    let dfa = dense::Builder::new()
        .configure(
            dense::Config::new()
                .minimize(true)
                .start_kind(StartKind::Anchored),
        )
        .syntax(syntax::Config::new().unicode(false).utf8(false))
        .thompson(thompson::Config::new().utf8(false))
        .build(pattern)
        .expect("The chunk pattern of knitr cannot be read");
    let start = start::Config::new().anchored(Anchored::Yes);
    let mut states = vec![dfa.start_state(&start).unwrap()];
    // State 0 is where no chunk can follow any more.
    let (mut to, mut chunk) = (vec![[0u8; 256]], vec![false]);
    let mut at = 0;
    while at < states.len() {
        let mut row = [0; 256];
        for byte in 0..=255 {
            let state = dfa.next_state(states[at], byte);
            if dfa.is_dead_state(state) {
                continue;
            }
            let known = states.iter().position(|known| *known == state);
            let i = known.unwrap_or_else(|| {
                states.push(state);
                states.len() - 1
            });
            row[usize::from(byte)] = u8::try_from(i + 1).expect("Too many states");
        }
        to.push(row);
        chunk.push(dfa.is_match_state(dfa.next_eoi_state(states[at])));
        at += 1;
    }
    let n = to.len();
    let table = format!(
        "pub const HASH_ENGINES: &[&str] = &[{engines}];\nstatic NEXT: [[u8; 256]; {n}] = {to:?};\nstatic CHUNK: [bool; {n}] = {chunk:?};\n\
         /// What a plain word after a colon in a `#|` line means to knitr.\n\
         pub fn flag(word: &str) -> Option<bool> {{\n\
         match word {{ {yes} => Some(true), {no} => Some(false), _ => None }}\n}}\n"
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("chunk.rs"), table).expect("Could not write the chunk table");
}
