# Writes the saved report as a file beside it, like RStudio's Knit and Compile PDF. The
# private pipe carries the document path and the output format.
local({
  need <- function(package) {
    if (!requireNamespace(package, quietly = TRUE)) stop("Install ", package, " in the selected R library.", call. = FALSE)
  }
  input <- file("stdin", "r")
  job <- tryCatch(readLines(input, encoding = "UTF-8", warn = FALSE), finally = close(input))
  # A chunk's child processes can write to stdout, so the path goes to a file in scratch.
  result <- file.path(getwd(), "knitted")
  # Like RStudio, from the document's folder. rmarkdown writes there when the name has spaces.
  setwd(dirname(job[[1]]))
  file <- basename(job[[1]])

  # RStudio's choices in the document itself, such as "% !Rnw weave = knitr".
  choice <- function(key, known) {
    pattern <- paste0("^\\s*%+\\s*!\\s*", key, "\\s*=\\s*(\\S+).*$")
    lines <- grep(pattern, readLines(file, warn = FALSE), value = TRUE, ignore.case = TRUE, useBytes = TRUE)
    if (!length(lines)) {
      return(known[[1]])
    }
    named <- sub(pattern, "\\1", lines[[1]], ignore.case = TRUE, useBytes = TRUE)
    found <- match(tolower(named), tolower(known))
    # Only a known name may start a program.
    if (is.na(found)) stop("Use ", paste(known, collapse = ", "), " instead of ", named, ".", call. = FALSE)
    known[[found]]
  }

  pdf <- function(weaves) {
    # Look for TeX first. A document without it must not run any code.
    engine <- choice("tex\\s+(?:ts-)?program", c("pdflatex", "xelatex", "lualatex"))
    weaver <- if (weaves) choice("rnw\\s+weave", c("Sweave", "knitr"))
    if (!nzchar(Sys.which(engine))) {
      # TinyTeX and MacTeX are often missing from the PATH of a desktop application.
      root <- if (requireNamespace("tinytex", quietly = TRUE)) tinytex::tinytex_root(error = FALSE) else ""
      bins <- c(if (nzchar(root)) Sys.glob(file.path(root, "bin", "*")), "/Library/TeX/texbin")
      Sys.setenv(PATH = paste(c(Sys.getenv("PATH"), bins), collapse = .Platform$path.sep))
    }
    if (!nzchar(Sys.which(engine))) stop("No TeX installation has ", engine, ".", call. = FALSE)
    Sys.setenv(PDFLATEX = engine)

    base <- tools::file_path_sans_ext(file)
    tex <- if (weaves) paste0(base, ".tex") else file
    if (identical(weaver, "Sweave")) {
      # A plot outside a figure chunk would otherwise leave Rplots.pdf behind.
      options(device = function(...) grDevices::pdf(NULL))
      utils::Sweave(file, encoding = "UTF-8", output = tex, quiet = TRUE)
    }
    if (identical(weaver, "knitr")) {
      need("knitr")
      knitr::knit(file, tex, quiet = TRUE, envir = new.env(parent = globalenv()), encoding = "UTF-8")
    }

    # texi2pdf's own clean removes every file that appears in the folder meanwhile. A name such
    # as a[1] is not a pattern either, as it is to unlink: it would remove the files of a1.
    aux <- paste0(base, ".", c(
      "aux", "bbl", "bcf", "blg", "idx", "ilg", "ind", "lof", "lot", "nav", "out", "run.xml", "snm", "toc", "vrb", "log"
    ))
    aux <- aux[!file.exists(aux)]
    out <- paste0(base, ".pdf")
    before <- file.mtime(out)
    # A failed run leaves its log to read.
    tidy <- function(files) file.remove(files[file.exists(files)])
    on.exit(tidy(setdiff(aux, paste0(base, ".log"))))
    tools::texi2pdf(tex)
    after <- file.mtime(out)
    if (is.na(after) || identical(before, after)) stop(engine, " wrote no PDF.", call. = FALSE)
    tidy(aux)
    out
  }

  sink(stderr())
  out <- tryCatch(
    switch(tolower(tools::file_ext(file)),
      tex = pdf(FALSE),
      rnw = ,
      snw = pdf(TRUE),
      {
        need("rmarkdown")
        rmarkdown::render(file, job[[2]], encoding = "UTF-8", quiet = TRUE, envir = new.env(parent = globalenv()))
      }
    ),
    finally = sink()
  )
  writeLines(enc2utf8(normalizePath(out)), result, useBytes = TRUE)
})
