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

  # The values the user chose, as JSON. Each gets the type of the default it replaces.
  chosen <- function() {
    given <- jsonlite::fromJSON(job[[3]])
    if (!length(given)) {
      return(NULL)
    }
    text <- readLines(file, encoding = "UTF-8", warn = FALSE)
    declared <- knitr::knit_params(text, evaluate = FALSE)
    # Only a default written as code has to run before its type is known.
    if (any(vapply(declared[names(given)], function(param) !is.null(param$expr), NA))) {
      declared <- knitr::knit_params(text)
    }
    typed <- function(value, name) {
      like <- declared[[name]]$value
      # The message leaves out the value, which can be a password.
      refuse <- function(e) stop("The value given for ", name, " does not fit that parameter.", call. = FALSE)
      tryCatch(
        {
          several <- length(like) > 1 || isTRUE(declared[[name]]$multiple)
          if (is.null(value) || (is.list(value) && length(value)) || (length(value) != 1 && !several)) stop("shape")
          # R reads 31-12-2025 as a day in the year 31.
          day <- "^[0-9]{4}-[0-9]{2}-[0-9]{2}"
          new <- if (inherits(like, "POSIXct")) {
            if (!all(grepl(paste0(day, "([ T][0-9]{2}:[0-9]{2}(:[0-9]{2})?)?$"), value))) stop("date")
            zone <- attr(like, "tzone")
            as.POSIXct(sub("T", " ", value, fixed = TRUE), tz = if (length(zone)) zone[[1]] else "")
          } else if (inherits(like, "Date")) {
            if (!all(grepl(paste0(day, "$"), value))) stop("date")
            as.Date(value)
          } else if (is.integer(like) && all(as.numeric(value) %% 1 == 0)) {
            as.integer(value)
          } else if (is.numeric(like)) {
            as.numeric(value)
          } else if (is.logical(like)) {
            as.logical(value)
          } else if (is.character(like)) {
            as.character(value)
          } else {
            value
          }
          if (anyNA(new)) stop("missing")
          new
        },
        error = refuse,
        warning = refuse
      )
    }
    Map(typed, given, names(given))
  }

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

  # Stops with what BibTeX or biber wrote, without the counts BibTeX ends with.
  references <- function(log) {
    lines <- if (file.exists(log)) readLines(log, warn = FALSE)
    counts <- grep("^You.ve used", lines, useBytes = TRUE)
    if (length(counts)) lines <- lines[seq_len(counts[[1]] - 1)]
    stop("The bibliography failed.\n", paste(lines, collapse = "\n"), call. = FALSE)
  }

  # MiKTeX's texify hides an error in the document from R, so R runs the engine itself there.
  compile <- function(tex, log) {
    driver <- if (.Platform$OS.type == "windows") "emulation" else getOption("texi2dvi")
    tryCatch(tools::texi2pdf(tex, texi2dvi = driver), error = function(e) {
      text <- conditionMessage(e)
      # TeX can stop without naming an error, for example at a package that is not installed.
      # It breaks long log lines by bytes, also inside a letter.
      if (!grepl("LaTeX errors", text, fixed = TRUE) && file.exists(log)) {
        lines <- readLines(log, warn = FALSE)
        text <- c(text, "The TeX log ends with:", utils::tail(lines[grepl("[^ \t]", lines, useBytes = TRUE)], 5))
      }
      stop(paste(text, collapse = "\n"), call. = FALSE)
    })
  }

  pdf <- function(weaves) {
    # Look for TeX first. A document without it must not run any code.
    engine <- choice("tex\\s+(?:ts-)?program", c("pdflatex", "xelatex", "lualatex"))
    weaver <- if (weaves) choice("rnw\\s+weave", c("Sweave", "knitr"))
    if (!nzchar(Sys.which(engine))) {
      # A desktop application often lacks TinyTeX and MacTeX on its PATH, and on Windows
      # whatever was installed after it started.
      registry <- function(key, hive) {
        path <- tryCatch(utils::readRegistry(key, hive)$Path, error = function(e) NULL)
        for (name in unique(unlist(regmatches(path, gregexpr("%[^%;]+%", path))))) {
          path <- gsub(name, Sys.getenv(gsub("%", "", name)), path, fixed = TRUE)
        }
        path
      }
      installed <- if (.Platform$OS.type == "windows") {
        c(
          registry("Environment", "HCU"),
          registry("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment", "HLM")
        )
      }
      root <- if (requireNamespace("tinytex", quietly = TRUE)) tinytex::tinytex_root(error = FALSE) else ""
      bins <- c(if (nzchar(root)) Sys.glob(file.path(root, "bin", "*")), "/Library/TeX/texbin", installed)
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
    # Files from an earlier run or another editor say nothing about this one.
    results <- paste0(base, c(".pdf", ".bcf", ".blg"))
    before <- file.mtime(results)
    written <- function(i) {
      now <- file.mtime(results[[i]])
      !is.na(now) && !identical(now, before[[i]])
    }
    # A failed run leaves its log to read.
    tidy <- function(files) file.remove(files[file.exists(files)])
    on.exit(tidy(setdiff(aux, paste0(base, ".log"))))
    log <- paste0(base, ".log")
    compile(tex, log)
    # R's emulation neither runs biber nor stops for BibTeX, and the PDF would only lack its references.
    if (written(2)) {
      if (!nzchar(Sys.which("biber"))) stop("The bibliography needs biber. Install it in TeX.", call. = FALSE)
      if (system2("biber", shQuote(base), stdout = FALSE, stderr = FALSE)) references(results[[3]])
      # An unknown citation makes the emulation run BibTeX again, over what biber wrote.
      Sys.setenv(BIBTEX = "biber")
      compile(tex, log)
    }
    if (written(3) && any(grepl("^\\(There (was|were) [0-9]+ error message", readLines(results[[3]], warn = FALSE), useBytes = TRUE))) {
      references(results[[3]])
    }
    if (!written(1)) stop(engine, " wrote no PDF.", call. = FALSE)
    tidy(aux)
    results[[1]]
  }

  sink(stderr())
  out <- tryCatch(
    switch(tolower(tools::file_ext(file)),
      tex = pdf(FALSE),
      rnw = ,
      snw = pdf(TRUE),
      {
        need("rmarkdown")
        rmarkdown::render(file, job[[2]], params = chosen(), encoding = "UTF-8", quiet = TRUE, envir = new.env(parent = globalenv()))
      }
    ),
    finally = sink()
  )
  writeLines(enc2utf8(normalizePath(out)), result, useBytes = TRUE)
})
