# Writes the saved report as a file beside it, like RStudio's Knit and Compile PDF. The
# private pipe carries the document path and the output format.
local({
  need <- function(package) {
    if (!requireNamespace(package, quietly = TRUE)) stop("Install ", package, " in the selected R library.", call. = FALSE)
  }
  bundled <- Sys.getenv("R4VS_LIBRARY")
  Sys.unsetenv("R4VS_LIBRARY")
  libraries <- c(.libPaths(), if (nzchar(bundled)) bundled)
  input <- file("stdin", "r")
  job <- tryCatch(readLines(input, encoding = "UTF-8", warn = FALSE), finally = close(input))
  # A chunk's child processes can write to stdout, so the path goes to a file in scratch.
  result <- file.path(getwd(), "knitted")
  # Like RStudio, from the document's folder. rmarkdown writes there when the name has spaces.
  setwd(dirname(job[[1]]))
  file <- basename(job[[1]])

  # The values the user chose, as JSON. Each gets the type of the default it replaces.
  chosen <- function() {
    if (!requireNamespace("jsonlite", lib.loc = libraries, quietly = TRUE))
      stop("Install jsonlite in the selected R library.", call. = FALSE)
    given <- jsonlite::fromJSON(job[[3]])
    if (!length(given)) {
      return(NULL)
    }
    need("knitr")
    text <- readLines(file, encoding = "UTF-8", warn = FALSE)
    declared <- knitr::knit_params(text, evaluate = FALSE)
    unknown <- setdiff(names(given), names(declared))
    if (length(unknown)) stop("The report declares no parameter named ", unknown[[1]], ".", call. = FALSE)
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

  engines <- c("pdflatex", "xelatex", "lualatex")
  # Whether TeX has one of these programs, also where the PATH of a desktop application lacks it.
  has_tex <- function(engine) {
    if (any(nzchar(Sys.which(engine)))) return(TRUE)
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
    any(nzchar(Sys.which(engine)))
  }

  install <- "Run tinytex::install_tinytex() in R to install TeX."
  render <- function() {
    params <- chosen()
    need("rmarkdown")
    # Without TeX, rmarkdown only passes on that a program is missing.
    lacks <- job[[2]] == "pdf_document" && !has_tex(engines)
    done <- FALSE
    on.exit(if (!done && lacks) message("No TeX installation was found. ", install))
    out <- rmarkdown::render(file, job[[2]], params = params, encoding = "UTF-8", quiet = TRUE, envir = new.env(parent = globalenv()))
    done <- TRUE
    out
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

  # Stops with what BibTeX or biber wrote. Both print errors to their output without the summary
  # table BibTeX appends to its .blg log; fall back to the log when the tool printed nothing.
  references <- function(out, log) {
    lines <- if (length(out) && any(grepl("[^ \t\r\n]", out, useBytes = TRUE))) out else if (file.exists(log)) readLines(log, warn = FALSE)
    stop("The bibliography failed.\n", paste(lines, collapse = "\n"), call. = FALSE)
  }

  # Ask the TeX engine itself which wide-line, 8-bit and draft/no-pdf flags it advertises.
  tex_flags <- function(engine) {
    help <- suppressWarnings(system2(engine, "--help", stdout = TRUE, stderr = TRUE))
    has <- function(flag) any(grepl(flag, help, fixed = TRUE))
    list(
      wide = if (has("-max-print-line")) "-max-print-line=10000",
      eight_bit = if (has("-8bit")) "-8bit" else if (has("-enable-8bit-chars")) "-enable-8bit-chars",
      no_pdf = if (has("-draftmode")) "-draftmode" else if (has("-no-pdf")) "-no-pdf"
    )
  }

  # MiKTeX's texify hides an error in the document from R, so R runs the engine itself there.
  compile <- function(tex, engine, log) {
    driver <- if (.Platform$OS.type == "windows") "emulation" else getOption("texi2dvi")
    tryCatch(tools::texi2pdf(tex, texi2dvi = driver), error = function(e) {
      text <- conditionMessage(e)
      # Asked to, TeX names the file and line of every error, as "./report.tex:3: ". R cannot ask
      # for that. Request wide lines via both TeX Live's max_print_line env var and MiKTeX's CLI
      # flag when the engine advertises it, so long file names are not wrapped before ":line:".
      old_mpl <- Sys.getenv("max_print_line", unset = NA)
      on.exit(if (is.na(old_mpl)) Sys.unsetenv("max_print_line") else Sys.setenv(max_print_line = old_mpl), add = TRUE)
      Sys.setenv(max_print_line = "10000")
      flags <- tex_flags(engine)
      ask <- c("-interaction=nonstopmode", "-file-line-error", flags$wide, shQuote(tex))
      said <- suppressWarnings(system2(engine, ask, stdout = TRUE, stderr = FALSE))
      errors <- sub("^\\./", "", grep("^.+:[0-9]+: ", said, value = TRUE, useBytes = TRUE), useBytes = TRUE)
      # TeX can stop without naming an error.
      if (!length(errors) && file.exists(log)) {
        lines <- readLines(log, warn = FALSE)
        text <- c(text, "The TeX log ends with:", utils::tail(lines[grepl("[^ \t]", lines, useBytes = TRUE)], 5))
      }
      # Only a line of the document itself, not of a file it includes or of what a report became.
      own <- errors[regexpr(paste0(file, ":"), errors, fixed = TRUE, useBytes = TRUE) == 1]
      if (length(own)) writeLines(sub("^.+?:([0-9]+): .*", "\\1", own[[1]], perl = TRUE, useBytes = TRUE), result)
      stop(paste(text, collapse = "\n"), call. = FALSE)
    })
  }

  # Ask the installed LaTeX engine for the document's true sections (handling starred commands,
  # user/class macros, multiline titles, and verbatim/included-file exclusion) without touching
  # the document's folder. Best-effort: never fails a successful PDF build.
  probe_sections <- function(tex, engine, scratch) {
    out_file <- file.path(scratch, "sections.tsv")
    if (file.exists(out_file)) unlink(out_file)
    tryCatch(
      {
        hook <- file.path(scratch, "r4vs-sections-hook.tex")
        wrapper <- file.path(scratch, "r4vs-sections-run.tex")
        on.exit(unlink(Sys.glob(file.path(scratch, "r4vs-sections-*"))), add = TRUE)
        writeLines(c(
          "\\makeatletter",
          "\\ifdefined\\AddToHook",
          "\\AddToHook{begindocument/before}{%",
          "  \\typeout{RFVS_SEC_READY}%",
          "  \\def\\rfvs@emit#1#2#3{\\typeout{RFVS_SEC_FILE:\\CurrentFile}\\typeout{RFVS_SEC_ITEM:#1:#2:\\detokenize{#3}}}%",
          "  \\ifdefined\\@startsection",
          "    \\let\\rfvs@orig@startsection\\@startsection",
          "    \\def\\@startsection#1#2#3#4#5#6{\\edef\\rfvs@startline{\\the\\inputlineno}\\def\\rfvs@cur@level{#2}\\rfvs@orig@startsection{#1}{#2}{#3}{#4}{#5}{#6}}%",
          "  \\fi",
          "  \\ifdefined\\@sect",
          "    \\let\\rfvs@orig@sect\\@sect",
          "    \\def\\@sect#1#2#3#4#5#6[#7]#8{\\rfvs@emit{\\rfvs@startline}{#2}{#8}\\rfvs@orig@sect{#1}{#2}{#3}{#4}{#5}{#6}[#7]{#8}}%",
          "  \\fi",
          "  \\ifdefined\\@ssect",
          "    \\let\\rfvs@orig@ssect\\@ssect",
          "    \\def\\@ssect#1#2#3#4#5{\\rfvs@emit{\\rfvs@startline}{\\rfvs@cur@level}{#5}\\rfvs@orig@ssect{#1}{#2}{#3}{#4}{#5}}%",
          "  \\fi",
          "  \\ifdefined\\@part",
          "    \\let\\rfvs@orig@part\\@part",
          "    \\def\\@part[#1]#2{\\rfvs@emit{\\the\\inputlineno}{-1}{#2}\\rfvs@orig@part[#1]{#2}}%",
          "  \\fi",
          "  \\ifdefined\\@spart",
          "    \\let\\rfvs@orig@spart\\@spart",
          "    \\def\\@spart#1{\\rfvs@emit{\\the\\inputlineno}{-1}{#1}\\rfvs@orig@spart{#1}}%",
          "  \\fi",
          "  \\ifdefined\\@chapter",
          "    \\let\\rfvs@orig@chapter\\@chapter",
          "    \\def\\@chapter[#1]#2{\\rfvs@emit{\\the\\inputlineno}{0}{#2}\\rfvs@orig@chapter[#1]{#2}}%",
          "  \\fi",
          "  \\ifdefined\\@schapter",
          "    \\let\\rfvs@orig@schapter\\@schapter",
          "    \\def\\@schapter#1{\\rfvs@emit{\\the\\inputlineno}{0}{#1}\\rfvs@orig@schapter{#1}}%",
          "  \\fi",
          "}",
          "\\fi",
          "\\makeatother"
        ), hook, useBytes = TRUE)
        # Run from scratch with the document's folder on TEXINPUTS so even a wrapper engine that
        # ignores -output-directory can never leave files in the user's document folder.
        doc_dir <- getwd()
        old_texinputs <- Sys.getenv("TEXINPUTS", unset = NA)
        on.exit(
          {
            setwd(doc_dir)
            if (is.na(old_texinputs)) Sys.unsetenv("TEXINPUTS") else Sys.setenv(TEXINPUTS = old_texinputs)
          },
          add = TRUE
        )
        Sys.setenv(TEXINPUTS = paste(doc_dir, Sys.getenv("TEXINPUTS", "."), "", sep = .Platform$path.sep))
        setwd(scratch)
        # Forward slashes keep TeX from interpreting backslashes as macros.
        tex_input <- enc2utf8(gsub("\\", "/", file.path(doc_dir, tex), fixed = TRUE))
        hook_input <- enc2utf8(gsub("\\", "/", hook, fixed = TRUE))
        writeLines(c(
          sprintf("\\input{\"%s\"}", hook_input),
          sprintf("\\input{\"%s\"}", tex_input)
        ), wrapper, useBytes = TRUE)
        old_mpl <- Sys.getenv("max_print_line", unset = NA)
        on.exit(if (is.na(old_mpl)) Sys.unsetenv("max_print_line") else Sys.setenv(max_print_line = old_mpl), add = TRUE)
        Sys.setenv(max_print_line = "10000")
        flags <- tex_flags(engine)
        args <- c(
          "-interaction=nonstopmode",
          flags$no_pdf,
          flags$eight_bit,
          flags$wide,
          shQuote(basename(wrapper))
        )
        said <- suppressWarnings(system2(engine, args, stdout = TRUE, stderr = FALSE))
        if (!any(said == "RFVS_SEC_READY")) return(invisible())
        target_name <- charToRaw(enc2utf8(basename(tex)))
        rows <- character()
        pending_file <- NULL
        for (line in said) {
          if (grepl("^RFVS_SEC_FILE:", line, useBytes = TRUE)) {
            raw_file <- sub("^RFVS_SEC_FILE:", "", line, useBytes = TRUE)
            pending_file <- sub("^.*[/\\\\]", "", gsub('^"|"$', "", raw_file, useBytes = TRUE), useBytes = TRUE)
            next
          }
          if (is.null(pending_file) || !grepl("^RFVS_SEC_ITEM:", line, useBytes = TRUE)) next
          matches_file <- identical(charToRaw(pending_file), target_name)
          pending_file <- NULL
          if (!matches_file) next
          rest <- sub("^RFVS_SEC_ITEM:", "", line, useBytes = TRUE)
          m <- regexec("^([0-9]+):(-?[0-9]+):(.*)$", rest, useBytes = TRUE)
          parts <- regmatches(rest, m)[[1]]
          if (length(parts) != 4L) next
          line_no <- suppressWarnings(as.integer(parts[[2]]))
          lvl <- suppressWarnings(as.integer(parts[[3]]))
          if (is.na(line_no) || line_no < 1L || is.na(lvl)) next
          title <- gsub("^[ \t]+|[ \t]+$", "", gsub("[\t\r\n]+", " ", parts[[4]], useBytes = TRUE), useBytes = TRUE)
          rows <- c(rows, paste(line_no - 1L, max(1L, lvl + 2L), title, sep = "\t"))
        }
        # Write even when rows is empty: RFVS_SEC_READY proved LaTeX confirmed 0 sections.
        writeLines(rows, out_file, useBytes = TRUE)
      },
      error = function(e) NULL
    )
  }

  pdf <- function(weaves) {
    # Look for TeX first. A document without it must not run any code.
    engine <- choice("tex\\s+(?:ts-)?program", engines)
    weaver <- if (weaves) choice("rnw\\s+weave", c("Sweave", "knitr"))
    if (!has_tex(engine)) stop("No TeX installation has ", engine, ". ", install, call. = FALSE)
    Sys.setenv(PDFLATEX = engine)
    # R adds its own styles while it compiles. What is asked below needs them too.
    own <- c(TEXINPUTS = "tex/latex", BIBINPUTS = "bibtex/bib", BSTINPUTS = "bibtex/bst")
    paths <- paste(Sys.getenv(names(own), "."), file.path(R.home("share"), "texmf", own), "", sep = .Platform$path.sep)
    do.call(Sys.setenv, as.list(stats::setNames(paths, names(own))))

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
    compile(tex, engine, log)
    # R's emulation neither runs biber nor stops for BibTeX, and the PDF would only lack its references.
    target <- shQuote(if (startsWith(base, "-")) paste0("./", base) else base)
    run_bib <- function(program) {
      out <- suppressWarnings(system2(program, target, stdout = TRUE, stderr = TRUE))
      status <- attr(out, "status")
      list(failed = !is.null(status) && status != 0L, out = out)
    }
    if (written(2)) {
      if (!nzchar(Sys.which("biber"))) stop("The bibliography needs biber. Install it in TeX.", call. = FALSE)
      bib <- run_bib("biber")
      if (bib$failed) references(bib$out, results[[3]])
      # An unknown citation makes the emulation run BibTeX again, over what biber wrote.
      Sys.setenv(BIBTEX = "biber")
      compile(tex, engine, log)
    } else if (written(3)) {
      # R drops the status of BibTeX, which is not 0 after an error but is after a warning.
      bib <- run_bib(Sys.getenv("BIBTEX", "bibtex"))
      if (bib$failed) references(bib$out, results[[3]])
    }
    if (!written(1)) stop(engine, " wrote no PDF.", call. = FALSE)
    if (!weaves) probe_sections(tex, engine, dirname(result))
    tidy(aux)
    results[[1]]
  }

  sink(stderr())
  out <- tryCatch(
    switch(tolower(tools::file_ext(file)),
      tex = pdf(FALSE),
      rnw = ,
      snw = pdf(TRUE),
      render()
    ),
    finally = sink()
  )
  writeLines(enc2utf8(normalizePath(out)), result, useBytes = TRUE)
})
