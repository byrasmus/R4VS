# The runtime sends this file as the first lines on standard input.
function(input) {
  library_path <- Sys.getenv("R4VS_VIEW_LIBRARY")
  Sys.unsetenv("R4VS_VIEW_LIBRARY")
  # Look up the packaged codec without changing the project's library paths.
  libraries <- c(.libPaths(), file.path(dirname(library_path), "r-library"))
  if (!requireNamespace("jsonlite", lib.loc = libraries, quietly = TRUE))
    stop("Cannot load jsonlite. Check the R version and R4VS installation.", call. = FALSE)
  marker <- readLines(input, n = 1L)
  control <- stdout()
  sink(control, type = "message")
  inspect <- requireNamespace("rlang", quietly = TRUE)
  # Renders help. It takes some 20 ms, which the first help card should not wait for.
  loadNamespace("tools")
  object_count <- 0L
  last_inventory <- last_attached <- last_loaded <- last_search_path <- NULL
  # Display lists of shown plots by session plot ID. They stay in R memory so Plots,
  # Zoom and Export replay them at any size without files.
  # Environment keys become permanent R symbols, even after a page is removed.
  # Older R installations without mutable hash tables still need plot replay.
  recordings <- if ("hashtab" %in% getNamespaceExports("utils")) utils::hashtab() else new.env(parent = emptyenv())
  plot_count <- 0L
  # Retain the latest transparent pane raster and one non-pane (Zoom/chunk) raster
  # so theme switches repaint existing pixels without replaying the display list.
  screen <- list(size = list(width = 672L, height = 504L, scale = 1, colors = NULL))
  extra_raster <- NULL
  remember_pane <- function(id, size, raster) {
    screen <<- if (is.null(size$colors)) list(size = size) else list(size = size, id = id, raster = raster)
  }
  remember_extra <- function(id, size, raster) {
    extra_raster <<- if (is.null(size$colors)) NULL else list(size = size, id = id, raster = raster)
  }
  same_raster <- function(entry, id, size) {
    !is.null(entry$raster) && identical(id, entry$id) &&
      size$width == entry$size$width && size$height == entry$size$height && size$scale == entry$size$scale
  }
  forget_plot <- function(name) {
    if (is.environment(recordings)) {
      if (!is.null(recordings[[name]])) rm(list = name, envir = recordings)
    } else utils::remhash(recordings, name)
    if (identical(name, screen$id)) screen <<- list(size = screen$size)
    if (identical(name, extra_raster$id)) extra_raster <<- NULL
  }
  retain_plot <- function(drawing) {
    next_id <- plot_count + 1L
    name <- paste0("p", next_id)
    # Bracket methods on a hashtab can be replaced by packages in the live session.
    if (is.environment(recordings)) recordings[[name]] <- drawing else utils::sethash(recordings, name, drawing)
    plot_count <<- next_id
    name
  }
  recorded <- function(name) {
    plot <- if (is.character(name) && length(name) == 1L) {
      if (is.environment(recordings)) recordings[[name]] else utils::gethash(recordings, name)
    }
    if (is.null(plot)) stop("This plot is no longer available. Draw it again.")
    plot
  }
  pixels <- function(value) {
    if (!is.numeric(value) || length(value) != 1L || !is.finite(value) || value < 1 || value != round(value))
      stop("Plot size must be a positive whole number of pixels.")
    as.integer(value)
  }
  # One layout pixel is 1/96 inch. The scale is the screen's pixel ratio or the export DPI / 96.
  scaling <- function(value) {
    if (!is.numeric(value) || length(value) != 1L || !is.finite(value) || value <= 0)
      stop("Invalid plot scale.")
    value
  }
  # par(), layout() and palette() set up a page without drawing on it.
  # A drawn page normally starts with plot.new, so stop at the first other entry.
  drawn <- function(drawing) {
    for (entry in drawing[[1L]]) {
      routine <- entry[[2L]][[1L]]
      name <- if (is.list(routine) && is.character(routine$name)) routine$name else deparse(routine)[[1L]]
      if (!name %in% c("C_par", "C_layout", "C_clip", "palette", "palette2")) return(TRUE)
    }
    FALSE
  }
  agg <- function(action) {
    if (!requireNamespace("ragg", quietly = TRUE))
      stop("Install the ragg package to ", action, ": install.packages(\"ragg\")")
  }
  # The pane's editor background and foreground as two 0xRRGGBB integers, or NULL for the
  # plot's own colours. A themed view draws on a transparent device and Rust paints it.
  # Plots are recorded on a transparent device too. A white page in the recording would
  # blend into every coloured edge and show as a light fringe on a dark theme.
  white <- c(16777215L, 0L)
  theme <- function(value) {
    if (is.null(value)) return(NULL)
    # parse_json keeps a JSON array as a list.
    if (is.list(value) && all(lengths(value) == 1L)) value <- unlist(value, use.names = FALSE)
    if (!is.numeric(value) || length(value) != 2L || !all(is.finite(value)) ||
      any(value < 0 | value > 16777215 | value != round(value)))
      stop("Invalid plot theme.")
    as.integer(value)
  }
  plot_size <- function(request) {
    list(
      width = pixels(request$width), height = pixels(request$height), scale = scaling(request$scale),
      colors = theme(request$colors)
    )
  }
  capture_device <- function(width, height, scale, transparent) {
    agg("show plots")
    ragg::agg_capture(
      width = width, height = height, units = "px", res = 96 * scale,
      background = if (transparent) "transparent" else "white"
    )
  }
  # Draw on a temporary device, finish it before closing and leave the user's device selected.
  replay <- function(open, plot, finish = function(opened) NULL) {
    previous <- grDevices::dev.cur()
    opened <- open()
    device <- grDevices::dev.cur()
    on.exit({
      grDevices::dev.off(device)
      if (previous > 1L) grDevices::dev.set(previous)
    })
    grDevices::replayPlot(plot)
    finish(opened)
  }
  export_plot <- function(request) {
    plot <- recorded(request$plot)
    width <- pixels(request$width)
    height <- pixels(request$height)
    res <- 96 * scaling(request$scale)
    # ragg and grDevices expand page numbers, including in directory names.
    target <- normalizePath(request$staging, mustWork = TRUE)
    path <- gsub("%", "%%", target, fixed = TRUE)
    # Raster files get exactly width × height pixels. Vector files keep the same layout in inches.
    inches <- c(width, height) / res
    format <- request$format
    # ragg creates a missing parent before expanding %% and would create
    # an unapproved sibling directory. R's raster devices expand it directly.
    raster <- format %in% c("png", "jpeg", "tiff")
    if (raster && path == target) agg(paste("export", toupper(format)))
    # The recording carries a transparent page, so each device paints white under it. Only pdf()
    # cannot. Without cairo a PDF keeps R's default transparent page, which viewers show as white.
    cairo <- capabilities("cairo")
    if (format == "svg" && !cairo) stop("SVG export needs an R build with cairo support.")
    replay(function() {
      if (raster && path != target) {
        device <- switch(format,
          png = grDevices::png,
          jpeg = function(...) grDevices::jpeg(..., quality = 95),
          tiff = grDevices::tiff
        )
        return(device(path, width, height, units = "px", res = res, bg = "white"))
      }
      switch(format,
        png = ragg::agg_png(path, width, height, units = "px", res = res, background = "white"),
        jpeg = ragg::agg_jpeg(path, width, height, units = "px", res = res, quality = 95),
        tiff = ragg::agg_tiff(path, width, height, units = "px", res = res, background = "white"),
        svg = grDevices::svg(path, inches[1], inches[2]),
        pdf = if (cairo) grDevices::cairo_pdf(path, inches[1], inches[2], bg = "white")
        else grDevices::pdf(path, inches[1], inches[2]),
        stop("Unsupported image format.")
      )
    }, plot)
    bytes <- file.size(request$staging)
    if (is.na(bytes) || !bytes) stop("The graphics device did not write the plot.")
    list(path = request$path, bytes = bytes)
  }

  # jsonlite must preserve the row array even when just one column remains.
  preview_rows_text <- function(columns, count) {
    lapply(seq_len(count), function(i) {
      row <- vapply(columns, `[[`, "", i)
      row[is.na(row)] <- "NA"
      I(row)
    })
  }

  # Never dispatch print, format, length or [ methods on user classes.
  atomic_types <- c("integer", "double", "logical", "character", "complex", "raw")
  # Values separated by spaces like str(). The workbench adds the type and length.
  # A factor shows its levels and codes. .subset drops the class, so no method runs.
  quoted <- function(values, limit) {
    short <- if (is.null(limit)) values else substr(values, 1L, 36L)
    text <- encodeString(short, quote = '"')
    text[is.na(values)] <- "NA"
    clipped <- !is.na(values) & short != values
    text[clipped] <- paste0(text[clipped], "\u2026")
    text
  }
  # An approved full read keeps every unclassed double and complex part exactly: 15 digits, or 17
  # where 15 would round. Classed values such as dates keep their format() text.
  exact <- function(x) {
    if (is.complex(x)) {
      im <- Im(x)
      text <- paste0(exact(Re(x)), ifelse(!is.na(im) & im < 0, "-", "+"), exact(abs(im)), "i")
      text[is.na(x)] <- "NA"
      return(text)
    }
    text <- formatC(x, digits = 15L, width = 1L, format = "g")
    finite <- is.finite(x)
    off <- finite & as.numeric(ifelse(finite, text, "0")) != x
    text[off] <- formatC(x[off], digits = 17L, width = 1L, format = "g")
    trimws(text)
  }
  sample_text <- function(x, limit = NULL) {
    factor <- is.factor(x) && typeof(x) == "integer" && is.character(attr(x, "levels", exact = TRUE))
    if ((is.object(x) && !factor) || !typeof(x) %in% atomic_types) return("")
    n <- length(x)
    if (!n) return("")
    values <- if (is.null(limit) && !factor) x else .subset(x, seq_len(min(n, if (is.null(limit)) n else limit)))
    text <- if (is.character(values)) quoted(values, limit)
    else if ((is.double(values) || is.complex(values)) && is.null(limit)) exact(values)
    else if (is.double(values)) trimws(formatC(values, digits = 7L, width = 1L, format = "g"))
    else as.character(values)
    text <- paste0(paste(text, collapse = " "), if (!is.null(limit) && n > limit) " \u2026" else "")
    if (!factor) return(text)
    levels <- attr(x, "levels", exact = TRUE)
    # Only the local preview shortens levels. An approved full read gets all of them.
    few <- if (is.null(limit)) length(levels) else min(length(levels), 4L)
    sprintf(
      "w/ %d level%s %s%s: %s", length(levels), if (length(levels) == 1L) "" else "s",
      paste(quoted(levels[seq_len(few)], limit), collapse = ","), if (length(levels) > few) ",.." else "", text
    )
  }

  # R decides which names code must quote, and how. That is slow on many names, so only judge
  # those missing from the last list.
  judged <- list(keys = character(), code = character())
  name_code <- function(keys) {
    known <- match(keys, judged$keys)
    code <- judged$code[known]
    new <- which(is.na(known))
    new <- new[make.names(keys[new]) != keys[new]]
    code[new] <- encodeString(keys[new], quote = "`")
    judged <<- list(keys = keys, code = code)
    code
  }
  # What can join a plot with +, so Source and Console insert + there instead of a pipe: what
  # ggplot2 and the loaded packages that build on it define and export, and R's operators with a
  # method for plots, such as & from patchwork. Of the %op% only those of ggplot2 count.
  layers <- function(loaded) {
    if (!"ggplot2" %in% loaded) return(character())
    builds <- function(name) name == "ggplot2" || "ggplot2" %in% names(getNamespaceImports(name))
    # Many packages also export a pipe or a verb they import.
    own <- function(name) {
      exported <- setdiff(getNamespaceExports(name), ls(parent.env(asNamespace(name)), all.names = TRUE))
      if (name == "ggplot2") exported else exported[!startsWith(exported, "%")]
    }
    # A new plot becomes the user's last one.
    last <- ggplot2::last_plot()
    on.exit(ggplot2::set_last_plot(last))
    classes <- class(ggplot2::ggplot())
    joins <- function(sign) {
      any(vapply(classes, function(class) !is.null(utils::getS3method(sign, class, optional = TRUE)), NA))
    }
    signs <- unlist(lapply(methods::getGroupMembers("Ops"), methods::getGroupMembers))
    unique(c(Filter(joins, signs), unlist(lapply(Filter(builds, loaded), own))))
  }
  # object.size scans every string. Reuse it only while the same deferred
  # vector still has no writable buffer. A materialized alias can change in place.
  last_strings <- new.env(parent = emptyenv())
  inventory <- function(keys, frame = .GlobalEnv, paused = FALSE, refresh = FALSE) {
    if (refresh) strings <- new.env(parent = emptyenv())
    kind <- rep("object", length(keys))
    rows <- cols <- sizes <- rep(NA_integer_, length(keys))
    obj_bytes <- rep(NA_real_, length(keys))
    s4 <- rep(FALSE, length(keys))
    dbi <- model <- rep(FALSE, length(keys))
    sample <- preview <- rep(NA_character_, length(keys))
    if (inspect && length(keys)) {
      active <- rlang::env_binding_are_active(frame, keys)
      lazy <- rlang::env_binding_are_lazy(frame, keys)
      kind[active] <- "active binding"
      kind[lazy] <- "promise"
      for (i in which(!active & !lazy)) {
        if (paused) {
          if (keys[i] == "...") {
            kind[i] <- "..."
            next
          }
          # Missing formal arguments are neither active bindings nor promises.
          value <- tryCatch(get(keys[i], frame, inherits = FALSE), error = function(e) unavailable)
          if (identical(value, unavailable)) {
            kind[i] <- "unavailable"
            next
          }
          kind[i] <- typeof(value)
          if (!is.object(value) && kind[i] %in% atomic_types && length(value) == 1L)
            sample[i] <- clean(sample_text(value))
          next
        }
        if (keys[i] == "...") {
          kind[i] <- "..."
          next
        }
        value <- tryCatch(get(keys[i], frame, inherits = FALSE), error = function(e) unavailable)
        if (identical(value, unavailable)) {
          kind[i] <- "unavailable"
          next
        }
        kind[i] <- typeof(value)
        cache <- refresh && kind[i] == "character" && is.null(attributes(value)) &&
          !is.null(native) && .Call(native$deferred_strings, value)
        previous <- if (cache) last_strings[[keys[i]]]
        obj_bytes[i] <- if (cache && rlang::is_reference(value, previous$value)) {
          previous$bytes
        } else {
          tryCatch(as.numeric(utils::object.size(value)), error = function(e) NA_real_)
        }
        if (cache) strings[[keys[i]]] <- list(value = value, bytes = obj_bytes[i])
        if (isNamespaceLoaded("DBI") && methods::is(value, "DBIConnection")) dbi[i] <- TRUE
        if (isS4(value)) {
          s4[i] <- TRUE
          kind[i] <- class(value)[1L]
          slots <- tryCatch(methods::slotNames(value), error = function(e) character())
          sizes[i] <- length(slots)
          if (length(slots)) preview[i] <- paste0("@", slots, collapse = ", ")
          next
        }
        if (typeof(value) == "environment") {
          kind[i] <- "environment"
          env_keys <- ls(value, all.names = TRUE, sorted = FALSE)
          sizes[i] <- length(env_keys)
          if (length(env_keys)) preview[i] <- paste(utils::head(env_keys, 12L), collapse = ", ")
          next
        }
        if (typeof(value) == "closure") {
          params <- names(formals(value))
          # A quoted formal may itself contain a comma. Keep it out of completion edits.
          quoted <- make.names(params) != params
          if (any(quoted)) params[quoted] <- encodeString(params[quoted], quote = "`")
          preview[i] <- paste0("(", paste(params, collapse = ", "), ")")
          next
        }
        if (typeof(value) != "list") {
          factor <- is.factor(value) && typeof(value) == "integer"
          if (factor || (!is.object(value) && typeof(value) %in% atomic_types)) {
            if (factor) kind[i] <- if (is.ordered(value)) "ordered" else "factor"
            sizes[i] <- length(value)
            sample[i] <- tryCatch(clean(sample_text(value, 10L)), error = function(e) "Preview unavailable")
          }
          next
        }
        columns <- attr(value, "names", exact = TRUE)
        if (length(columns)) {
          labels <- columns
          bytes <- Encoding(labels) == "bytes"
          if (any(bytes)) labels[bytes] <- "<bytes>"
          preview[i] <- paste(labels, collapse = ", ")
        }
        if (inherits(value, "data.frame")) {
          kind[i] <- "data.frame"
          rows[i] <- .row_names_info(value, 2L)
          cols[i] <- length(columns)
        } else if (inherits(value, "summary.lm")) kind[i] <- "summary.lm"
        else if (inherits(value, "aov")) kind[i] <- "aov"
        else if (inherits(value, "glm")) kind[i] <- "glm"
        else if (inherits(value, "lm")) kind[i] <- "lm"
        else if (inherits(value, "htest")) kind[i] <- "htest"
        model[i] <- !kind[i] %in% c("list", "data.frame")
        # RStudio shows a list as `List of 5`.
        if (kind[i] == "list") sizes[i] <- length(value)
      }
    }
    if (refresh) last_strings <<- strings
    data.frame(
      name = keys, code = if (paused) rep(NA, length(keys)) else name_code(keys),
      kind, rows, cols, preview, sample, length = sizes,
      bytes = if (paused) rep(NA_real_, length(keys)) else obj_bytes,
      s4 = if (paused) rep(NA, length(keys)) else ifelse(s4, TRUE, NA),
      dbi = if (paused) rep(NA, length(keys)) else ifelse(dbi, TRUE, NA),
      model = if (paused) rep(NA, length(keys)) else ifelse(model, TRUE, NA),
      stringsAsFactors = FALSE
    )
  }

  unavailable <- new.env(parent = emptyenv())
  # Where the statement of a source reference stands: its file, first and last line and that file's text.
  # Fields 7 and 8 give physical lines even after a #line directive.
  place <- function(ref) {
    if (!is.integer(ref) || length(unclass(ref)) < 8L) return(NULL)
    file <- attr(ref, "srcfile", exact = TRUE)
    if (inherits(file, "srcfilealias")) file <- file$original
    if (!is.environment(file)) return(NULL)
    lines <- c(.subset2(ref, 7L), .subset2(ref, 8L))
    origin <- file$r4vs
    if (is.null(origin)) {
      # Text typed in the Console names no file.
      if (!is.null(file$isFile) && !isTRUE(file$isFile)) return(NULL)
      # R opens a relative name from the folder it was parsed in, so it is resolved there.
      if (!is.null(file$wd)) {
        # A package keeps the folder it was built in, which another machine never had.
        if (!dir.exists(file$wd)) return(NULL)
        old <- setwd(file$wd)
        on.exit(setwd(old))
      }
      origin <- list(path = normalizePath(file$filename, "/", mustWork = FALSE), line = 1L)
    }
    list(path = origin$path, line = origin$line - 1L + lines[1L], end = origin$line - 1L + lines[2L], file = file, lines = lines)
  }

  debug_scope <- function(frame, frames, calls, parsed, index) {
    if (!inspect) return("null")
    tryCatch(
      {
        root <- match(TRUE, vapply(frames, identical, logical(1), .GlobalEnv))
        top <- length(frames) - 1L
        if (is.na(root) || top < root) return("null")
        # A breakpoint stops inside trace()'s own calls. The user stands in the function that holds it,
        # unless a call from the prompt there has stopped further in.
        evaluates <- function(fn) is.primitive(fn) || identical(fn, base::eval) || identical(fn, base::eval.parent)
        above <- top
        while (above > root && evaluates(sys.function(above))) above <- above - 1L
        if (above > root && identical(sys.function(above), base::.doTrace)) top <- above - 1L
        indices <- seq.int(top, root)
        if (frame < 1L || frame > length(indices)) return("null")
        # R keeps the statement a frame has reached with the call it makes from there.
        at <- lapply(indices, function(i) {
          ref <- attr(calls[[i + 1L]], "srcref", exact = TRUE)
          # eval() drops the top-level call's reference. Only the exact
          # expression currently being evaluated can borrow its parse entry.
          if (i == root && (i == top || identical(calls[[i + 1L]], parsed[[index]])))
            ref <- attr(parsed, "srcref", exact = TRUE)[[index]]
          place(ref)
        })
        stack <- lapply(seq_along(indices), function(k) {
          i <- indices[[k]]
          head <- .subset2(calls[[i]], 1L)
          name <- if (i == root) ".GlobalEnv" else if (is.symbol(head) && !is.object(head)) as.character(head) else "<call>"
          list(name = name, path = at[[k]]$path, line = at[[k]]$line, end = at[[k]]$end)
        })
        # The editor may have changed since R read the code. The function's own text settles it.
        here <- at[[frame]]
        if (!is.null(here)) {
          i <- indices[[frame]]
          fn <- if (i > root) sys.function(i)
          if (methods::is(fn, "functionWithTrace")) fn <- fn@original
          whole <- place(attr(fn, "srcref", exact = TRUE))
          if (is.null(whole) || !identical(whole$file, here$file)) whole <- here
          # The file may be gone. The stack and the variables do not depend on it.
          here <- tryCatch(
            list(
              start = whole$line,
              text = paste(getSrcLines(whole$file, whole$lines[1L], whole$lines[2L]), collapse = "\n")
            ),
            error = function(e) NULL
          )
        }
        env <- frames[[indices[[frame]]]]
        objects <- inventory(ls(env, all.names = TRUE, sorted = FALSE), env, paused = TRUE)
        enc2utf8(encode(list(frames = stack, frame = frame, here = here, objects = objects[c("name", "kind", "sample")])))
      },
      error = function(e) "null"
    )
  }

  env_inventory <- function(name) {
    if (!is.character(name) || length(name) != 1L || !name %in% search())
      stop("Environment is not on the R search path.", call. = FALSE)
    frame <- as.environment(name)
    keys <- ls(frame, all.names = identical(name, ".GlobalEnv"), sorted = TRUE)
    objs <- inventory(keys, frame = frame, paused = FALSE)
    if (!identical(name, ".GlobalEnv") && length(keys)) {
      env_lit <- deparse1(name)
      name_lits <- vapply(keys, deparse1, "")
      objs$code <- sprintf(
        "get(%s, envir = as.environment(%s), inherits = FALSE), title = %s",
        name_lits, env_lit, name_lits
      )
    }
    list(name = name, count = length(keys), objects = objs)
  }

  binding_code <- function(obj_name) {
    # Let R decide whether an ordinary binding can be read by this symbol.
    # No lookup escapes the empty parent or evaluates text from the file.
    symbol <- as.name(obj_name)
    probe <- new.env(parent = emptyenv())
    assign(obj_name, TRUE, probe)
    if (!isTRUE(tryCatch(eval(symbol, probe), error = function(e) FALSE)))
      stop("Object name cannot be a placeholder.", call. = FALSE)
    deparse1(symbol, backtick = TRUE)
  }

  preview_import <- function(req) {
    plan_only <- identical(req$scope, "plan")
    shared <- !is.null(req$scope) && !plan_only
    all_rows <- identical(req$scope, "all")
    limit <- if (all_rows) Inf else 20L
    path <- req$path
    if (!is.character(path) || length(path) != 1L || !nzchar(trimws(path)))
      stop("Choose a file to import.", call. = FALSE)
    if (dir.exists(path) || !file.exists(path))
      stop("File not found.", call. = FALSE)
    ext <- tolower(tools::file_ext(path))
    fmt <- req$format
    if (is.null(fmt) || !nzchar(fmt)) {
      fmt <- switch(ext,
        csv = "csv",
        tsv = ,
        tab = ,
        txt = "tsv",
        rds = "rds",
        xlsx = ,
        xls = "xlsx",
        sav = "sav",
        dta = "dta",
        sas7bdat = "sas",
        xpt = "xpt",
        "csv"
      )
    }
    if (!fmt %in% c("csv", "csv2", "tsv", "rds", "xlsx", "sav", "dta", "sas", "xpt"))
      stop("Unsupported import format. Use csv, csv2, tsv, rds, xlsx, sav, dta, sas or xpt.", call. = FALSE)
    header <- if (is.null(req$header)) TRUE else isTRUE(req$header)
    skip <- if (is.null(req$skip)) 0L else as.integer(req$skip)
    if (is.na(skip) || skip < 0L) stop("Skip must be a non-negative whole number.", call. = FALSE)
    open_view <- if (is.null(req$view)) TRUE else isTRUE(req$view)
    stem <- tools::file_path_sans_ext(basename(path))
    suggested <- make.names(if (nzchar(stem)) stem else "dataset")
    if (!nzchar(suggested) || identical(suggested, ".")) suggested <- "dataset"
    obj_name <- if (!is.null(req$name) && nzchar(trimws(req$name))) trimws(req$name) else suggested
    lhs <- binding_code(obj_name)
    path_lit <- deparse1(path)
    col_types_req <- req$colTypes
    valid_types <- c("auto", "character", "numeric", "integer", "logical", "Date", "skip")
    col_types <- list()
    if (is.list(col_types_req) && length(col_types_req) && !is.null(names(col_types_req))) {
      for (cn in names(col_types_req)) {
        tv <- col_types_req[[cn]]
        if (!is.character(tv) || length(tv) != 1L || !tv %in% valid_types)
          stop("Unsupported column type override. Use auto, character, numeric, integer, logical, Date or skip.", call. = FALSE)
        if (!identical(tv, "auto")) col_types[[cn]] <- tv
      }
    }
    # A plan must not deserialize data, run S3 methods or load a reader's
    # namespace before approval. Select the reader by its installed path.
    available <- function(package) length(find.package(package, quiet = TRUE)) > 0L
    data <- NULL
    sheets <- character()
    used_sheet <- NULL
    if (fmt %in% c("csv", "csv2", "tsv")) {
      fn <- switch(fmt,
        csv = quote(utils::read.csv),
        csv2 = quote(utils::read.csv2),
        tsv = quote(utils::read.delim)
      )
      args <- c(path_lit)
      if (!header) args <- c(args, "header = FALSE")
      if (skip > 0L) args <- c(args, paste0("skip = ", skip, "L"))
      col_classes <- NULL
      if (length(col_types)) {
        mapped <- vapply(col_types, function(tv) if (identical(tv, "skip")) "NULL" else tv, "")
        col_classes <- stats::setNames(mapped, names(col_types))
        pairs <- sprintf("%s = %s", vapply(names(col_classes), deparse1, ""), vapply(unname(col_classes), deparse1, ""))
        args <- c(args, paste0("colClasses = c(", paste(pairs, collapse = ", "), ")"))
      }
      args <- c(args, 'stringsAsFactors = FALSE', 'fileEncoding = "UTF-8"')
      call_code <- paste0(deparse1(fn), "(", paste(args, collapse = ", "), ")")
      if (!plan_only) {
        options <- list(path,
          header = header, skip = skip, nrows = if (all_rows) -1L else limit,
          stringsAsFactors = FALSE, fileEncoding = "UTF-8"
        )
        options$colClasses <- col_classes
        data <- do.call(eval(fn, baseenv()), options)
      }
    } else if (fmt == "rds") {
      call_code <- paste0("base::readRDS(", path_lit, ")")
      if (!plan_only) data <- readRDS(path)
    } else if (fmt %in% c("sav", "dta", "sas", "xpt")) {
      if (!available("haven"))
        stop('Install haven with install.packages("haven") to import SPSS, Stata or SAS files.', call. = FALSE)
      fn <- switch(fmt,
        sav = quote(haven::read_sav),
        dta = quote(haven::read_dta),
        sas = quote(haven::read_sas),
        xpt = quote(haven::read_xpt)
      )
      call_code <- paste0(deparse1(fn), "(", path_lit, ")")
      if (!plan_only) {
        reader <- eval(fn, baseenv())
        data <- as.data.frame(reader(path, n_max = limit))
      }
    } else {
      has_readxl <- available("readxl")
      has_openxlsx <- !has_readxl && available("openxlsx")
      if (!has_readxl && !has_openxlsx)
        stop('Install readxl with install.packages("readxl") to import Excel workbooks.', call. = FALSE)
      args <- path_lit
      if (!is.null(req$sheet) && nzchar(req$sheet)) {
        used_sheet <- req$sheet
        args <- c(args, paste0("sheet = ", deparse1(used_sheet)))
      }
      if (!plan_only) {
        sheets <- if (has_readxl) readxl::excel_sheets(path) else openxlsx::getSheetNames(path)
        if (!length(sheets)) stop("Excel workbook contains no worksheets.", call. = FALSE)
        if (is.null(used_sheet)) used_sheet <- sheets[1L]
        if (!used_sheet %in% sheets) stop(paste0('Worksheet "', used_sheet, '" not found.'), call. = FALSE)
      }
      if (has_readxl) {
        if (skip > 0L) args <- c(args, paste0("skip = ", skip, "L"))
        call_code <- paste0("readxl::read_excel(", paste(args, collapse = ", "), ")")
        if (!plan_only) data <- as.data.frame(readxl::read_excel(path, sheet = used_sheet, skip = skip, n_max = limit))
      } else {
        if (skip > 0L) args <- c(args, paste0("startRow = ", skip + 1L, "L"))
        call_code <- paste0("openxlsx::read.xlsx(", paste(args, collapse = ", "), ")")
        if (!plan_only) data <- if (all_rows) {
          openxlsx::read.xlsx(path, sheet = used_sheet, startRow = skip + 1L)
        } else {
          openxlsx::read.xlsx(path, sheet = used_sheet, startRow = skip + 1L, rows = seq.int(skip + 1L, skip + limit + 1L))
        }
      }
    }
    if (!fmt %in% c("csv", "csv2", "tsv") && length(col_types)) {
      # Apply the same R expressions to a local binding for preview and
      # execution. Only assign the user's object after all casts succeed.
      changes <- lapply(names(col_types), function(cn) {
        tv <- col_types[[cn]]
        caster <- switch(tv,
          character = quote(base::as.character),
          numeric = quote(base::as.numeric),
          integer = quote(base::as.integer),
          logical = quote(base::as.logical),
          Date = quote(base::as.Date),
          skip = NULL
        )
        expr <- if (!is.null(caster)) substitute(fn(.data[[column]]), list(fn = caster, column = cn))
        substitute(
          if (base::is.data.frame(.data) && column %in% base::names(.data)) .data[[column]] <- replacement,
          list(column = cn, replacement = expr)
        )
      })
      if (!plan_only) {
        .data <- data
        for (change in changes) eval(change)
        data <- .data
      }
      call_code <- paste(c("base::local({", paste0("  .data <- ", call_code), paste0("  ", vapply(changes, deparse1, "")), "  .data", "})"), collapse = "\n")
    }
    code <- paste0(lhs, " <- ", call_code)
    if (open_view) code <- paste0(code, "\nView(", lhs, ")")
    target <- list(format = fmt, name = obj_name, exists = exists(obj_name, .GlobalEnv, inherits = FALSE), code = code)
    if (plan_only) return(target)
    cols <- list()
    rows <- list()
    kind <- class(data)[1L]
    total_cols <- if (is.data.frame(data)) length(data) else NULL
    preview_rows <- if (is.data.frame(data)) min(nrow(data), limit) else 0L
    if (is.data.frame(data)) {
      n_cols <- if (shared) length(data) else min(length(data), 20L)
      cols <- lapply(seq_len(n_cols), function(j) {
        v <- .subset2(data, j)
        list(name = clean(names(data)[j]), kind = clean(class(v)[1L]))
      })
      if (preview_rows > 0L && n_cols > 0L) {
        formatted <- lapply(seq_len(n_cols), function(j) {
          v <- .subset2(data, j)
          part <- if (preview_rows == nrow(data)) v else if (length(dim(v)) == 2L) v[seq_len(preview_rows), , drop = FALSE] else v[seq_len(preview_rows)]
          txt <- clean(display(part, full = shared))
          if (shared) txt else substr(txt, 1L, 80L)
        })
        rows <- preview_rows_text(formatted, preview_rows)
      }
    }
    c(target, list(
      path = path,
      suggestedName = suggested,
      sheets = I(sheets),
      sheet = used_sheet,
      kind = clean(kind),
      totalCols = total_cols,
      cols = cols,
      rows = rows
    ))
  }

  object_detail <- function(request) {
    key <- request$name
    env_name <- if (is.null(request$env) || !nzchar(request$env)) ".GlobalEnv" else request$env
    if (!is.character(env_name) || length(env_name) != 1L || !env_name %in% search())
      stop("Environment is not on the R search path.", call. = FALSE)
    frame <- as.environment(env_name)
    if (!inspect || !exists(key, frame, inherits = FALSE) ||
      rlang::env_binding_are_active(frame, key) || rlang::env_binding_are_lazy(frame, key))
      stop("This binding cannot be inspected safely.")
    x <- tryCatch(
      get(key, frame, inherits = FALSE),
      error = function(e) stop("This binding cannot be inspected safely.", call. = FALSE)
    )
    preview_limit <- if (!is.null(request$limit)) 10L
    if (isS4(x)) {
      slots <- tryCatch(methods::slotNames(x), error = function(e) character())
      total <- length(slots)
      limit <- if (is.null(request$limit)) total else request$limit
      shown <- slots[seq_len(min(total, limit))]
      fields <- lapply(shown, function(nm) {
        value <- tryCatch(methods::slot(x, nm), error = function(e) unavailable)
        if (identical(value, unavailable)) {
          return(list(name = clean(paste0("@", nm)), kind = "unavailable", preview = ""))
        }
        type <- if (isS4(value) || is.object(value)) class(value)[1L] else typeof(value)
        list(
          name = clean(paste0("@", nm)), kind = clean(type),
          preview = clean(sample_text(value, preview_limit))
        )
      })
      return(list(total = total, fields = fields))
    }
    if (typeof(x) == "environment") {
      env_keys <- ls(x, all.names = TRUE)
      total <- length(env_keys)
      limit <- if (is.null(request$limit)) total else request$limit
      shown <- env_keys[seq_len(min(total, limit))]
      active <- if (length(shown)) rlang::env_binding_are_active(x, shown) else logical()
      lazy <- if (length(shown)) rlang::env_binding_are_lazy(x, shown) else logical()
      fields <- lapply(seq_along(shown), function(i) {
        nm <- shown[i]
        if (nm == "...") return(list(name = clean(nm), kind = "...", preview = ""))
        if (active[i]) return(list(name = clean(nm), kind = "active binding", preview = ""))
        if (lazy[i]) return(list(name = clean(nm), kind = "promise", preview = ""))
        value <- tryCatch(get(nm, envir = x, inherits = FALSE), error = function(e) unavailable)
        if (identical(value, unavailable)) return(list(name = clean(nm), kind = "unavailable", preview = ""))
        type <- if (isS4(value) || is.object(value)) class(value)[1L] else typeof(value)
        list(
          name = clean(nm), kind = clean(type),
          preview = clean(sample_text(value, preview_limit))
        )
      })
      return(list(total = total, fields = fields))
    }
    labels <- attr(x, "names", exact = TRUE)
    if (!typeof(x) %in% c("list", atomic_types)) stop("No safe preview for this type.")
    if (is.object(x) && typeof(x) != "list") stop("No safe preview for this class.")
    total <- if (is.object(x)) length(labels) else length(x)
    limit <- if (is.null(request$limit)) total else request$limit
    spark_bins <- function(v) {
      if (is.object(v) || !is.numeric(v)) return(NULL)
      n <- length(v)
      if (n < 2L || n > 200000L) return(NULL)
      fv <- v[is.finite(v)]
      if (length(fv) < 2L) return(NULL)
      rng <- range(fv)
      span <- rng[2L] - rng[1L]
      if (is.finite(span)) {
        if (span == 0) return(I(c(0L, 0L, 0L, 8L, 0L, 0L, 0L, 0L)))
        scaled <- (fv - rng[1L]) / span
      } else {
        half_lo <- rng[1L] / 2
        half_span <- rng[2L] / 2 - half_lo
        if (!is.finite(half_span) || half_span == 0) return(I(c(0L, 0L, 0L, 8L, 0L, 0L, 0L, 0L)))
        scaled <- (fv / 2 - half_lo) / half_span
      }
      idx <- pmin(8L, pmax(1L, as.integer(floor(scaled * 8)) + 1L))
      counts <- tabulate(idx, nbins = 8L)
      mx <- max(counts)
      if (mx <= 0L) return(NULL)
      I(pmax(as.integer(counts > 0L), as.integer(round(counts / mx * 8))))
    }
    fields <- lapply(seq_len(min(total, limit)), function(i) {
      value <- .subset2(x, i)
      named <- length(labels) >= i && !is.na(labels[i]) && nzchar(labels[i])
      label <- if (named) labels[i] else paste0("[[", i, "]]")
      type <- if (is.object(value)) class(value)[1L] else typeof(value)
      bins <- spark_bins(value)
      entry <- list(
        name = clean(label), kind = clean(type),
        preview = clean(sample_text(value, preview_limit))
      )
      if (!is.null(bins)) entry$bins <- bins
      entry
    })
    stat_summary <- function(obj, max_terms = NULL) {
      fmt_num <- function(v) {
        if (is.null(v) || !length(v) || !is.finite(v[1L])) return("NA")
        formatC(v[1L], digits = 4L, format = "g")
      }
      fmt_p <- function(v) {
        if (is.null(v) || !length(v) || !is.finite(v[1L])) return("NA")
        if (v[1L] < 1e-4) formatC(v[1L], digits = 2L, format = "e") else formatC(v[1L], digits = 4L, format = "f")
      }
      # Passive inspection must not invoke a subclass's summary or accessors.
      kind <- class(obj)[1L]
      if (kind == "htest") {
        metrics <- list()
        if (!is.null(obj$statistic) && length(obj$statistic)) {
          nm <- names(obj$statistic)[1L]
          metrics[[length(metrics) + 1L]] <- list(label = if (!is.null(nm) && nzchar(nm)) clean(nm) else "Statistic", value = fmt_num(obj$statistic))
        }
        if (!is.null(obj$parameter) && length(obj$parameter)) {
          nm <- names(obj$parameter)[1L]
          metrics[[length(metrics) + 1L]] <- list(label = if (!is.null(nm) && nzchar(nm)) clean(nm) else "df", value = fmt_num(obj$parameter))
        }
        if (!is.null(obj$p.value)) metrics[[length(metrics) + 1L]] <- list(label = "p-value", value = fmt_p(obj$p.value))
        if (!is.null(obj$conf.int) && length(obj$conf.int) == 2L) {
          lvl <- attr(obj$conf.int, "conf.level")
          cl <- if (is.numeric(lvl) && length(lvl) == 1L) paste0(round(lvl * 100), "% CI") else "CI"
          metrics[[length(metrics) + 1L]] <- list(label = cl, value = paste0("[", fmt_num(obj$conf.int[1L]), ", ", fmt_num(obj$conf.int[2L]), "]"))
        }
        title <- if (is.character(obj$method) && length(obj$method) == 1L) clean(obj$method) else "Hypothesis Test"
        return(list(title = title, metrics = metrics, terms = list()))
      }
      if (kind %in% c("lm", "glm", "aov", "summary.lm", "summary.glm")) {
        return(tryCatch(
          {
            s <- if (kind %in% c("summary.lm", "summary.glm")) obj else summary(obj)
            metrics <- list()
            n_obs <- tryCatch(stats::nobs(obj), error = function(e) NULL)
            if (is.numeric(n_obs) && length(n_obs) == 1L && is.finite(n_obs))
              metrics[[length(metrics) + 1L]] <- list(label = "N", value = as.character(as.integer(n_obs)))
            if (is.numeric(s$r.squared) && length(s$r.squared) == 1L)
              metrics[[length(metrics) + 1L]] <- list(label = "R²", value = fmt_num(s$r.squared))
            if (is.numeric(s$adj.r.squared) && length(s$adj.r.squared) == 1L)
              metrics[[length(metrics) + 1L]] <- list(label = "Adj. R²", value = fmt_num(s$adj.r.squared))
            if (is.numeric(s$sigma) && length(s$sigma) == 1L)
              metrics[[length(metrics) + 1L]] <- list(label = "Sigma", value = fmt_num(s$sigma))
            if (is.numeric(s$aic) && length(s$aic) == 1L)
              metrics[[length(metrics) + 1L]] <- list(label = "AIC", value = fmt_num(s$aic))
            else if (inherits(obj, c("lm", "glm"))) {
              aic_val <- tryCatch(stats::AIC(obj), error = function(e) NULL)
              if (is.numeric(aic_val) && length(aic_val) == 1L && is.finite(aic_val))
                metrics[[length(metrics) + 1L]] <- list(label = "AIC", value = fmt_num(aic_val))
            }
            cm <- tryCatch(stats::coef(s), error = function(e) NULL)
            terms <- list()
            if (is.matrix(cm) && nrow(cm) > 0L && ncol(cm) >= 4L) {
              rn <- rownames(cm)
              take <- if (is.null(max_terms)) nrow(cm) else min(nrow(cm), max_terms)
              terms <- lapply(seq_len(take), function(i) list(
                term = clean(if (!is.null(rn)) rn[i] else as.character(i)),
                estimate = fmt_num(cm[i, 1L]),
                stdError = fmt_num(cm[i, 2L]),
                statistic = fmt_num(cm[i, 3L]),
                pValue = fmt_p(cm[i, 4L])
              ))
            }
            title <- paste0("Statistical Model (", clean(kind), ")")
            list(title = title, metrics = metrics, terms = terms)
          },
          error = function(e) NULL
        ))
      }
      NULL
    }
    stats_info <- stat_summary(x, max_terms = if (is.null(request$limit)) NULL else 40L)
    out <- list(total = total, fields = fields)
    if (!is.null(stats_info)) out$stats <- stats_info
    out
  }

  package_inventory <- function(fields = NULL) {
    found <- utils::installed.packages(fields = fields)
    found[!duplicated(found[, "Package"]), c("Package", "Version", "LibPath", fields), drop = FALSE]
  }

  installed <- function() {
    found <- package_inventory(c("Title", "Priority"))
    prio <- found[, "Priority"]
    prio[is.na(prio)] <- ""
    data.frame(
      name = found[, "Package"], version = found[, "Version"],
      title = gsub("[[:space:]]+", " ", found[, "Title"]),
      priority = prio,
      libPath = found[, "LibPath"],
      row.names = NULL
    )
  }

  outdated_packages <- function(repos = NULL) {
    r <- if (!is.null(repos) && nzchar(repos)) repos else {
      cur <- getOption("repos")
      if (is.null(cur) || !length(cur)) cur <- c(CRAN = "https://cloud.r-project.org")
      else cur[cur == "@CRAN@"] <- "https://cloud.r-project.org"
      cur
    }
    old <- utils::old.packages(repos = r)
    if (is.null(old) || !nrow(old)) return(list())
    lapply(seq_len(nrow(old)), function(i) list(
      name = unname(old[i, "Package"]),
      installed = unname(old[i, "Installed"]),
      available = unname(old[i, "ReposVer"]),
      libPath = unname(old[i, "LibPath"])
    ))
  }

  # setBreakpoint clears all stops in a function. Resolve the entire requested
  # set first, then trace each function once. Never replace somebody else's trace.
  traces <- new.env(parent = emptyenv())
  # trace() wraps a statement in a block that names no line. The block gets the statement's
  # own reference back, so a stop there and the next step know where they are.
  keep_places <- function(traced, original, positions) {
    code <- body(traced)
    for (at in positions) {
      parent <- body(original)
      if (length(at) > 1L) parent <- parent[[at[-length(at)]]]
      refs <- attr(parent, "srcref", exact = TRUE)
      if (length(refs) < at[length(at)]) next
      block <- code[[at]]
      attr(block, "srcref") <- rep(list(refs[[at[length(at)]]]), length(block))
      code[[at]] <- block
    }
    fn <- traced@.Data
    body(fn, envir = environment(fn)) <- code
    traced@.Data <- fn
    traced
  }

  sync_breakpoints <- function(req) {
    if (!inspect) stop("Install rlang to inspect functions without forcing promises.")
    file <- req$path
    lines <- as.integer(unlist(req$lines))
    keys <- ls(.GlobalEnv, all.names = TRUE)
    if (length(keys)) keys <- keys[!rlang::env_binding_are_active(.GlobalEnv, keys) &
      !rlang::env_binding_are_lazy(.GlobalEnv, keys)]
    candidates <- new.env(parent = emptyenv())
    previous <- traces[[file]]
    restore <- character()
    for (name in keys) {
      fn <- .GlobalEnv[[name]]
      if (typeof(fn) != "closure") next
      old <- previous[[name]]
      if (!is.null(old) && identical(fn, old$traced)) {
        fn <- old$original
        restore <- c(restore, name)
      }
      candidates[[name]] <- fn
    }
    positions <- list()
    installed <- logical(length(lines))
    for (i in seq_along(lines)) {
      hits <- utils::findLineNum(file, lines[i], nameonly = FALSE, envir = candidates, lastenv = candidates)
      for (hit in hits) {
        if (!is.null(hit$signature)) stop("Method breakpoints are not supported.")
        name <- hit$name
        if (methods::is(candidates[[name]], "functionWithTrace"))
          stop("A separate trace is already active on ", name, ".")
        positions[[name]] <- c(positions[[name]], list(hit$at))
        installed[i] <- TRUE
      }
    }
    touched <- union(restore, names(positions))
    if (any(vapply(touched, bindingIsLocked, logical(1), env = .GlobalEnv)))
      stop("Cannot change a breakpoint on a locked binding.")
    next_traces <- list()
    for (name in names(positions)) {
      original <- candidates[[name]]
      trace(name,
        tracer = quote(browser(skipCalls = 4L)), at = unique(positions[[name]]),
        where = candidates, print = FALSE
      )
      candidates[[name]] <- keep_places(candidates[[name]], original, unique(positions[[name]]))
      next_traces[[name]] <- list(original = original, traced = candidates[[name]])
    }
    for (name in touched) .GlobalEnv[[name]] <- candidates[[name]]
    if (length(next_traces)) traces[[file]] <- next_traces
    else if (!is.null(previous)) rm(list = file, envir = traces)
    I(lines[installed])
  }

  valid_package <- function(x) grepl(paste0("^(", .standard_regexps()$valid_package_name, ")$"), x)

  validate_packages <- function(names) {
    names <- unlist(names, use.names = FALSE)
    valid <- valid_package(names)
    if (!all(valid)) stop("Invalid R package name: ", names[which(!valid)[1L]], call. = FALSE)
  }

  description_package <- function(text) {
    con <- textConnection(text)
    on.exit(close(con))
    dcf <- read.dcf(con, fields = "Package")
    if (nrow(dcf) != 1L) return(NULL)
    name <- dcf[1L, 1L]
    if (!is.na(name) && valid_package(name)) name
  }

  # Installed documentation only. Never resolve bindings or run dynamic help.
  reference <- function(package, topic) {
    validate_packages(package)
    home <- if (package != "base" && isNamespaceLoaded(package)) getNamespaceInfo(package, "path") else
      find.package(package, lib.loc = .libPaths())
    meta <- readRDS(file.path(home, "Meta", "Rd.rds"))
    version <- readRDS(file.path(home, "Meta", "package.rds"))$DESCRIPTION[["Version"]]
    if (!nzchar(topic)) {
      aliases <- unlist(meta$Aliases, use.names = FALSE)
      exports <- if (package == "base") getNamespaceExports("base") else {
        ns <- readRDS(file.path(home, "Meta", "nsInfo.rds"))
        ex <- ns$exports
        for (pattern in ns$exportPatterns) ex <- c(ex, grep(pattern, aliases, value = TRUE))
        ex
      }
      return(list(version = version, exports = I(intersect(aliases, exports))))
    }
    id <- match(TRUE, vapply(meta$Aliases, function(a) topic %in% a, TRUE))
    if (is.na(id)) stop("No installed documentation for this topic.")
    key <- sub("\\.Rd$", "", meta$File[id])
    pages <- new.env(parent = emptyenv())
    lazyLoad(file.path(home, "help", package), pages, function(name) name == key)
    page <- pages[[key]]
    docs <- arguments(page)
    list(
      version = version, title = meta$Title[id], example = example(page, topic),
      usage = rd_text(section(page, "\\usage")),
      docs = lapply(names(docs), function(name) c(name, docs[[name]]))
    )
  }

  escape_html <- function(text) {
    text <- gsub("&", "&amp;", text, fixed = TRUE)
    text <- gsub("<", "&lt;", text, fixed = TRUE)
    text <- gsub(">", "&gt;", text, fixed = TRUE)
    gsub('"', "&quot;", text, fixed = TRUE)
  }

  package_version <- function(package) {
    tryCatch(as.character(utils::packageVersion(package)), error = function(e) NULL)
  }

  package_vignettes <- function(package) {
    res <- tryCatch(utils::vignette(package = package)$results, error = function(e) NULL)
    if (!is.matrix(res) || !nrow(res)) return(list())
    lapply(seq_len(nrow(res)), function(i) list(
      package = unname(res[i, "Package"]),
      item = unname(res[i, "Item"]),
      title = unname(res[i, "Title"])
    ))
  }

  prof_file <- NULL
  prof_interval <- 0.01

  parse_profile_file <- function(tf, iv) {
    raw <- readLines(tf, warn = FALSE, encoding = "UTF-8")
    n_raw <- max(0L, length(raw) - 1L)
    files <- list()
    file_entries <- list()
    # summaryRprof supplies timings but drops chronological stacks. profvis::parse_rprof
    # reads referenced source files, which the user did not approve for this request.
    # This display-only decoder can miss escaped frame names on older R versions.
    spans <- vector("list", n_raw)
    n_spans <- total_samples <- gc_samples <- 0L
    last_body <- NULL
    if (n_raw > 0L) {
      for (ln in raw[-1L]) {
        if (startsWith(ln, "#File ")) {
          m <- regexec("^#File ([0-9]+): (.*)$", ln)
          parts <- regmatches(ln, m)[[1L]]
          if (length(parts) == 3L) {
            files[[parts[2L]]] <- parts[3L]
            file_entries[[length(file_entries) + 1L]] <- list(id = parts[2L], path = clean(parts[3L]))
          }
          next
        }
        body <- sub("^:[0-9]+:[0-9]+:[0-9]+:[0-9]+:", "", ln)
        if (identical(body, last_body)) {
          spans[[n_spans]]$samples <- spans[[n_spans]]$samples + 1L
          total_samples <- total_samples + 1L
          gc_samples <- gc_samples + spans[[n_spans]]$gc
          next
        }
        raw_toks <- regmatches(body, gregexpr('"(?:[^"\\\\]|\\\\.)*"|[^[:space:]]+', body, perl = TRUE))[[1L]]
        if (!length(raw_toks)) next
        gc_hit <- FALSE
        n_tok <- length(raw_toks)
        frames <- character(n_tok)
        locs <- vector("list", n_tok)
        n_frames <- 0L
        pending_loc <- NULL
        # Rprof writes quoted function names and unquoted fileId#line markers (leaf-first).
        labels <- raw_toks
        quoted <- startsWith(raw_toks, '"')
        if (any(quoted)) {
          labels[quoted] <- scan(text = raw_toks[quoted], what = "", quiet = TRUE, comment.char = "", quote = '"')
        }
        labels <- clean(labels)
        for (i in seq_along(raw_toks)) {
          tok <- raw_toks[i]
          if (!startsWith(tok, '"') && grepl("^[0-9]+#[0-9]+$", tok)) {
            sp_loc <- strsplit(tok, "#", fixed = TRUE)[[1L]]
            if (sp_loc[1L] %in% names(files)) {
              pending_loc <- list(file = clean(files[[sp_loc[1L]]]), line = as.integer(sp_loc[2L]))
            }
            next
          }
          if (identical(labels[i], "<GC>")) {
            gc_hit <- TRUE
            next
          }
          n_frames <- n_frames + 1L
          frames[n_frames] <- labels[i]
          if (!is.null(pending_loc)) locs[[n_frames]] <- pending_loc
          pending_loc <- NULL
        }
        if (n_frames == 0L) {
          if (gc_hit) {
            frames <- "<GC>"
            locs <- list(NULL)
            n_frames <- 1L
          } else next
        } else {
          frames <- frames[seq_len(n_frames)]
          locs <- locs[seq_len(n_frames)]
        }
        # A span can only be shared by samples pointing at the same lines.
        idx <- rev(seq_len(n_frames))
        n_spans <- n_spans + 1L
        spans[[n_spans]] <- list(
          stack = I(frames[idx]), locs = locs[idx], startSample = total_samples,
          samples = 1L, gc = gc_hit
        )
        last_body <- body
        total_samples <- total_samples + 1L
        gc_samples <- gc_samples + gc_hit
      }
    }
    sp_mem <- if (total_samples > 0L) {
      # R's summaryRprof(memory = "both") throws "subscript out of bounds" on 1-sample files;
      # fall back cleanly to memory = "none" so bySelf/byTotal are still reported accurately.
      tryCatch(
        utils::summaryRprof(tf, memory = "both", lines = "hide"),
        error = function(e) tryCatch(utils::summaryRprof(tf, memory = "none", lines = "hide"), error = function(e2) NULL)
      )
    } else NULL
    sp_line <- if (total_samples > 0L && length(files) > 0L) {
      # basenames = 0 asks R itself to preserve full #File paths across directories with identical basenames.
      tryCatch(utils::summaryRprof(tf, memory = "none", lines = "show", basenames = 0L), error = function(e) NULL)
    } else NULL
    interval_sec <- if (!is.null(sp_mem)) as.numeric(sp_mem$sample.interval) else iv
    sampling_sec <- if (!is.null(sp_mem)) as.numeric(sp_mem$sampling.time) else total_samples * iv

    table_rows <- function(df) {
      if (is.null(df) || !is.data.frame(df) || !nrow(df)) return(list())
      nms <- rownames(df)
      has_mem <- "mem.total" %in% names(df)
      lapply(seq_len(nrow(df)), function(i) {
        mem_val <- if (has_mem) as.numeric(df$mem.total[i]) else 0
        if (!is.finite(mem_val)) mem_val <- 0
        list(
          name = clean(gsub('^"|"$', "", nms[i])),
          selfTimeSec = as.numeric(df$self.time[i]),
          selfPct = as.numeric(df$self.pct[i]),
          totalTimeSec = as.numeric(df$total.time[i]),
          totalPct = as.numeric(df$total.pct[i]),
          memTotalMb = mem_val
        )
      })
    }
    by_self <- if (!is.null(sp_mem)) table_rows(sp_mem$by.self) else list()
    by_total <- if (!is.null(sp_mem)) table_rows(sp_mem$by.total) else list()
    total_mem_mb <- 0
    if (!is.null(sp_mem) && is.data.frame(sp_mem$by.total) && nrow(sp_mem$by.total) &&
      "mem.total" %in% names(sp_mem$by.total)) {
      vals <- as.numeric(sp_mem$by.total$mem.total)
      vals <- vals[is.finite(vals)]
      if (length(vals)) total_mem_mb <- max(vals)
    }

    by_line <- list()
    if (!is.null(sp_line) && is.data.frame(sp_line$by.self) && nrow(sp_line$by.self)) {
      df <- sp_line$by.self
      nms <- rownames(df)
      by_line <- lapply(seq_len(nrow(df)), function(i) {
        loc <- nms[i]
        file_path <- NULL
        line_num <- NULL
        label <- loc
        m <- regexec("^(.*)#([0-9]+)$", loc)
        parts <- regmatches(loc, m)[[1L]]
        if (length(parts) == 3L && nzchar(parts[2L])) {
          file_path <- clean(parts[2L])
          line_num <- as.integer(parts[3L])
          label <- paste0(basename(file_path), "#", line_num)
        }
        list(
          location = clean(label),
          file = file_path,
          line = line_num,
          selfTimeSec = as.numeric(df$self.time[i]),
          selfPct = as.numeric(df$self.pct[i]),
          totalTimeSec = as.numeric(df$total.time[i]),
          totalPct = as.numeric(df$total.pct[i])
        )
      })
    }

    # Use R's effective sampling interval, which can differ from the requested value.
    spans <- spans[seq_len(n_spans)]
    for (i in seq_len(n_spans)) {
      spans[[i]]$startMs <- spans[[i]]$startSample * interval_sec * 1000
      spans[[i]]$startSample <- NULL
      spans[[i]]$durationMs <- spans[[i]]$samples * interval_sec * 1000
    }

    list(
      active = FALSE,
      measured = TRUE,
      source = "utils::Rprof",
      sampleIntervalSec = interval_sec,
      samplingTimeSec = sampling_sec,
      totalSamples = total_samples,
      gcSamples = as.integer(gc_samples),
      totalMemMb = total_mem_mb,
      bySelf = by_self,
      byTotal = by_total,
      byLine = by_line,
      files = file_entries,
      spans = spans
    )
  }

  handle_profile <- function(req) {
    action <- req$action
    if (identical(action, "start")) {
      if (!is.null(prof_file))
        stop("Profiler is already running. Stop it before starting a new profile.", call. = FALSE)
      iv <- if (is.null(req$interval)) 0.01 else as.numeric(req$interval)
      if (!is.finite(iv) || iv < 0.001 || iv > 1.0)
        stop("Profile interval must be between 0.001 and 1.0 seconds.", call. = FALSE)
      tf <- tempfile("r4vs-prof-", fileext = ".out")
      utils::Rprof(tf, interval = iv, line.profiling = TRUE, memory.profiling = TRUE, gc.profiling = TRUE)
      prof_file <<- tf
      prof_interval <<- iv
      return(list(active = TRUE, measured = TRUE, source = "utils::Rprof", sampleIntervalSec = iv))
    }
    if (identical(action, "discard")) {
      if (!is.null(prof_file)) {
        utils::Rprof(NULL)
        unlink(prof_file)
        prof_file <<- NULL
      }
      return(list(active = FALSE, measured = TRUE, source = "utils::Rprof", sampleIntervalSec = prof_interval))
    }
    if (identical(action, "stop")) {
      if (is.null(prof_file)) stop("Profiler is not running.", call. = FALSE)
      utils::Rprof(NULL)
      tf <- prof_file
      iv <- prof_interval
      prof_file <<- NULL
      on.exit(unlink(tf), add = TRUE)
      return(parse_profile_file(tf, iv))
    }
    stop("Profile action must be start, stop or discard.", call. = FALSE)
  }

  help_index <- function(package, text = FALSE) {
    topics <- readRDS(system.file("Meta", "Rd.rds", package = package, mustWork = TRUE))
    ver <- package_version(package)
    vigs <- package_vignettes(package)
    encoded_package <- utils::URLencode(package, reserved = TRUE)
    heading <- if (!is.null(ver)) sprintf("<h2>%s (%s)</h2>", escape_html(package), escape_html(ver))
    else sprintf("<h2>%s</h2>", escape_html(package))
    vig_html <- if (length(vigs)) {
      vrows <- vapply(vigs, function(v) sprintf(
        '<tr><td><a href="../vignette/%s">%s</a></td><td>%s</td></tr>',
        utils::URLencode(v$item, reserved = TRUE), escape_html(v$item), escape_html(v$title)
      ), "")
      c("<h3>Vignettes</h3><table>", vrows, "</table>")
    } else character()
    rows <- sprintf(
      '<tr><td><a href="../../%s/help/%s">%s</a></td><td>%s</td></tr>', encoded_package,
      vapply(topics$Name, utils::URLencode, "", reserved = TRUE), escape_html(topics$Name), escape_html(topics$Title)
    )
    plain <- if (isTRUE(text)) {
      parts <- c(
        if (!is.null(ver)) sprintf("Package: %s (%s)", package, ver) else sprintf("Package: %s", package),
        if (length(vigs)) c("", "Vignettes:", vapply(vigs, function(v) sprintf("  %s: %s", v$item, v$title), "")),
        "", "Help pages:", sprintf("  %s: %s", topics$Name, topics$Title)
      )
      paste(parts, collapse = "\n")
    }
    list(
      topic = "", package = package, version = ver,
      vignettes = if (isTRUE(text)) vigs,
      html = paste(c(heading, vig_html, "<h3>Help pages</h3><table>", rows, "</table>"), collapse = "\n"),
      text = plain
    )
  }

  help_page <- function(topic, files, text = FALSE) {
    if (!length(files)) return(list(topic = topic))
    homes <- dirname(dirname(files))
    package <- basename(homes[1L])
    ver <- package_version(package)
    key <- basename(files[1L])
    page <- new.env() # One entry. Rd_db reads the whole package and omits some platform pages.
    lazyLoad(file.path(homes[1L], "help", package), page, function(name) name == key)
    out <- tempfile(fileext = ".html")
    on.exit(unlink(out), add = TRUE)
    tools::Rd2HTML(page[[key]], out, package = package, dynamic = TRUE)
    ex_out <- tempfile(fileext = ".R")
    on.exit(unlink(ex_out), add = TRUE)
    tools::Rd2ex(page[[key]], out = ex_out, commentDontrun = TRUE, commentDonttest = FALSE)
    has_examples <- file.exists(ex_out) &&
      tryCatch(length(parse(file = ex_out, keep.source = FALSE)) > 0L, error = function(e) FALSE)
    lib_dir <- dirname(homes[1L])
    lib_arg <- if (nzchar(lib_dir) &&
      !normalizePath(lib_dir, "/", mustWork = FALSE) %in% normalizePath(.libPaths(), "/", mustWork = FALSE)) {
      paste0(", lib.loc = ", deparse1(lib_dir))
    } else ""
    example_code <- if (has_examples) {
      sprintf(
        "utils::example(%s, package = %s%s, character.only = TRUE, ask = FALSE, run.donttest = TRUE)",
        deparse1(topic), deparse1(package), lib_arg
      )
    }
    plain <- if (isTRUE(text)) {
      txt_out <- tempfile(fileext = ".txt")
      on.exit(unlink(txt_out), add = TRUE)
      tools::Rd2txt(page[[key]], out = txt_out, package = package, options = list(underline_titles = FALSE))
      paste(readLines(txt_out, encoding = "UTF-8", warn = FALSE), collapse = "\n")
    }
    others <- unique(basename(homes[-1L]))
    also <- sprintf(
      '<p>Also in <a href="../../%s/help/%s">%s</a></p>',
      vapply(others, utils::URLencode, "", reserved = TRUE),
      utils::URLencode(topic, reserved = TRUE), escape_html(others)
    )
    list(
      topic = topic, package = package, version = ver,
      hasExamples = has_examples,
      exampleCode = example_code,
      html = paste(c(also, readLines(out, encoding = "UTF-8", warn = FALSE)), collapse = "\n"),
      text = plain
    )
  }

  format_hsearch <- function(hs, text = FALSE) {
    pattern <- hs$pattern
    pkg <- if (length(hs$package) == 1L && nzchar(hs$package)) hs$package else NULL
    m <- hs$matches
    if (is.data.frame(m) && nrow(m)) {
      keep <- !duplicated(m[, c("Package", "Name", "Type"), drop = FALSE])
      m <- m[keep, , drop = FALSE]
    }
    heading <- if (!is.null(pkg)) {
      sprintf("<h2>Help search: %s (package %s)</h2>", escape_html(pattern), escape_html(pkg))
    } else {
      sprintf("<h2>Help search: %s</h2>", escape_html(pattern))
    }
    if (!is.data.frame(m) || !nrow(m)) {
      return(list(
        topic = "", package = pkg, search = pattern,
        html = paste0(heading, "<p>No installed help pages matched ", escape_html(pattern), ".</p>"),
        matches = if (isTRUE(text)) list(),
        text = if (isTRUE(text)) sprintf("No installed help pages matched %s.", pattern)
      ))
    }
    rows <- vapply(seq_len(nrow(m)), function(i) {
      p <- as.character(m$Package[i])
      t <- as.character(m$Name[i])
      title <- as.character(m$Title[i])
      kind <- as.character(m$Type[i])
      ep <- utils::URLencode(p, reserved = TRUE)
      et <- utils::URLencode(t, reserved = TRUE)
      if (identical(kind, "vignette")) {
        sprintf(
          '<tr><td><a href="../../%s/vignette/%s">%s::%s (vignette)</a></td><td>%s</td></tr>',
          ep, et, escape_html(p), escape_html(t), escape_html(title)
        )
      } else if (identical(kind, "help")) {
        sprintf(
          '<tr><td><a href="../../%s/help/%s">%s::%s</a></td><td>%s</td></tr>',
          ep, et, escape_html(p), escape_html(t), escape_html(title)
        )
      } else {
        sprintf(
          '<tr><td><code>%s::%s</code> (%s)</td><td>%s</td></tr>',
          escape_html(p), escape_html(t), escape_html(kind), escape_html(title)
        )
      }
    }, "")
    matches_list <- if (isTRUE(text)) {
      lapply(seq_len(nrow(m)), function(i) list(
        package = as.character(m$Package[i]),
        topic = as.character(m$Name[i]),
        title = as.character(m$Title[i]),
        type = as.character(m$Type[i])
      ))
    }
    plain <- if (isTRUE(text)) {
      paste(c(
        sprintf("Help search: %s (%d matches)", pattern, nrow(m)),
        vapply(seq_len(nrow(m)), function(i) sprintf("  %s::%s [%s]: %s", m$Package[i], m$Name[i], m$Type[i], m$Title[i]), "")
      ), collapse = "\n")
    }
    list(
      topic = "", package = pkg, search = pattern,
      html = paste(c(heading, sprintf("<p>%d matching %s</p><table>", nrow(m), if (nrow(m) == 1L) "entry" else "entries"), rows, "</table>"), collapse = "\n"),
      matches = matches_list,
      text = plain
    )
  }

  help_search <- function(pattern, package = NULL, text = FALSE) {
    pkg <- if (!is.null(package) && nzchar(package)) package else NULL
    hs <- tryCatch(
      utils::help.search(pattern, package = pkg, agrep = FALSE, use_UTF8 = TRUE),
      error = function(e) {
        escaped <- gsub("([][{}()+*^$|\\\\.?])", "\\\\\\1", pattern)
        res <- utils::help.search(escaped, package = pkg, agrep = FALSE, use_UTF8 = TRUE)
        res$pattern <- pattern
        res
      }
    )
    format_hsearch(hs, text = text)
  }

  format_vignettes_list <- function(iqr) {
    res <- iqr$results
    if (!is.matrix(res) || !nrow(res)) {
      return(list(topic = "", html = "<h2>Vignettes</h2><p>No installed vignettes found.</p>"))
    }
    pkgs <- unique(unname(res[, "Package"]))
    pkg <- if (length(pkgs) == 1L) pkgs[1L] else NULL
    rows <- vapply(seq_len(nrow(res)), function(i) {
      p <- unname(res[i, "Package"])
      item <- unname(res[i, "Item"])
      title <- unname(res[i, "Title"])
      sprintf(
        '<tr><td><a href="../../%s/vignette/%s">%s::%s</a></td><td>%s</td></tr>',
        utils::URLencode(p, reserved = TRUE), utils::URLencode(item, reserved = TRUE),
        escape_html(p), escape_html(item), escape_html(title)
      )
    }, "")
    heading <- if (!is.null(pkg)) sprintf("<h2>Vignettes in %s</h2>", escape_html(pkg)) else "<h2>Installed Vignettes</h2>"
    list(topic = "", package = pkg, html = paste(c(heading, "<table>", rows, "</table>"), collapse = "\n"))
  }

  format_vignette <- function(v, text = FALSE) {
    pkg <- v$Package
    item <- v$Topic
    title <- if (nzchar(v$Title)) v$Title else item
    ver <- package_version(pkg)
    built <- if (length(v$PDF) == 1L && nzchar(v$PDF)) file.path(v$Dir, "doc", v$PDF) else ""
    src <- if (length(v$File) == 1L && nzchar(v$File)) file.path(v$Dir, "doc", v$File) else ""
    built_exists <- nzchar(built) && file.exists(built)
    src_exists <- nzchar(src) && file.exists(src)
    is_html <- built_exists && tolower(tools::file_ext(built)) %in% c("html", "htm")
    html <- if (is_html) {
      paste(readLines(built, encoding = "UTF-8", warn = FALSE), collapse = "\n")
    } else {
      path_shown <- if (built_exists) built else if (src_exists) src else ""
      paste(c(
        sprintf("<h2>%s (%s)</h2>", escape_html(title), escape_html(pkg)),
        if (nzchar(path_shown)) sprintf("<p>Vignette file: <code>%s</code></p>", escape_html(path_shown))
        else "<p>Installed vignette file is not available.</p>",
        sprintf(
          '<p><a href="../../%s/help/00Index.html">Back to %s package index</a></p>',
          utils::URLencode(pkg, reserved = TRUE), escape_html(pkg)
        )
      ), collapse = "\n")
    }
    plain <- if (isTRUE(text)) {
      if (src_exists) paste(readLines(src, encoding = "UTF-8", warn = FALSE), collapse = "\n")
      else if (is_html) html
      else sprintf("Vignette %s::%s (%s) is a binary document (%s).", pkg, item, title, basename(built))
    }
    list(
      topic = "", package = pkg, version = ver, vignette = item, title = title,
      vignetteFile = if (!is_html && built_exists) built else if (!is_html && src_exists) src else NULL,
      html = html,
      text = plain
    )
  }

  open_vignette <- function(item, package = NULL, text = FALSE) {
    pkg <- if (!is.null(package) && nzchar(package)) package else NULL
    v <- suppressWarnings(utils::vignette(item, package = pkg))
    if (!inherits(v, "vignette")) stop(sprintf("Vignette '%s' not found.", item), call. = FALSE)
    format_vignette(v, text = text)
  }

  find_help <- function(topic = "", package = NULL, search = NULL, vignette = NULL, text = FALSE) {
    if (!is.null(search) && nzchar(search)) return(help_search(search, package, text = text))
    if (!is.null(vignette) && nzchar(vignette)) return(open_vignette(vignette, package, text = text))
    if (!nzchar(topic)) return(help_index(package, text = text))
    files <- as.character(utils::help(topic, (package)))
    if (!length(files)) files <- as.character(utils::help(topic, try.all.packages = TRUE))
    help_page(topic, files, text = text)
  }

  # Keep the displayed conversion until the next execution. Methods may return different data on each call.
  view <- NULL
  reading_view <- FALSE
  attach(list(View = function(x, title) {
    if (reading_view) stop("Cannot replace View during a table read.", call. = FALSE)
    cache <<- NULL
    expr <- substitute(x)
    # A name found outside Global Environment, such as datasets::mtcars, is viewed as a snapshot.
    named <- is.symbol(expr) && is.data.frame(x) && identical(parent.frame(), .GlobalEnv) &&
      exists(as.character(expr), .GlobalEnv, inherits = FALSE)
    label <- if (missing(title)) deparse1(expr) else as.character(title)
    if (length(label) != 1L || is.na(label)) stop("View requires one title")
    # x is already forced for a named data frame. Reading an active binding
    # again can run arbitrary code and return different rows for the headers.
    active <- named && bindingIsActive(as.character(expr), .GlobalEnv)
    view <<- list(
      name = if (named) as.character(expr), active = active,
      data = if (!named || active || !inspect) as.data.frame(x),
      title = label, open = TRUE
    )
    invisible()
  }, warnings = function(...) {
    # base::warnings() reads what R stores when it prints, and here R does not print.
    if (!is.null(shown_warnings)) structure(shown_warnings, dots = list(...)) else invisible()
  }), name = "tools:r4vs", warn.conflicts = FALSE)

  # NA stays missing. NaN, Inf and the text "NA" stay text.
  display <- function(values, full = FALSE) {
    if (length(dim(values)) == 2L) return(rep(sprintf("<%s>", class(values)[1L]), nrow(values)))
    if (!length(values)) return(character())
    if (is.character(values) && !is.object(values)) return(as.character(values))
    plain <- is.double(values) && !is.object(values)
    text <- if (is.character(values) || is.factor(values)) as.character(values)
    else if (plain && full) exact(values)
    else if (plain) formatC(values, digits = 15L, width = 1L, format = "g")
    else if (inherits(values, "POSIXct")) format(values, usetz = TRUE)
    else if (is.object(values)) format(values)
    else if (is.list(values)) vapply(values, function(x) sprintf("<%s [%d]>", class(x)[1L], length(x)), "")
    else if (is.complex(values) && full) exact(values)
    else as.character(values)
    missing <- is.na(values)
    if (plain) missing <- missing & !is.nan(values)
    text[missing] <- NA
    text
  }

  viewed <- function() {
    if (!is.null(view$data)) return(view$data)
    if (view$active || bindingIsActive(view$name, .GlobalEnv)) stop("Run View again to refresh this active binding.")
    if (!inspect || rlang::env_binding_are_lazy(.GlobalEnv, view$name))
      stop("Run View again. The binding cannot be refreshed without risking evaluation.")
    view$data <<- as.data.frame(get(view$name, .GlobalEnv, inherits = FALSE))
    view$data
  }

  shape <- function(values) {
    if (length(dim(values)) == 2L || is.list(values)) "text"
    else if (inherits(values, "Date")) "date"
    else if (inherits(values, "POSIXct")) "time"
    else if (is.numeric(values) || inherits(values, "difftime")) "number"
    else "text"
  }

  clean <- function(text) {
    text <- enc2utf8(text)
    if (all(validUTF8(text)) && !any(Encoding(text) == "bytes")) return(text)
    iconv(text, "UTF-8", "UTF-8", sub = "byte")
  }

  # Range filters use the displayed wall clock. Sorting still uses the original instants.
  wall_clock <- function(x) {
    offset <- as.POSIXlt(x)$gmtoff
    if (is.null(offset)) return(as.double(x))
    offset[is.na(offset)] <- 0L
    as.double(x) + offset
  }

  # Prepare only the columns the query reads. Ordinary numeric vectors stay intact.
  column <- function(col, data) {
    if (col >= length(data)) stop("Column ", col + 1L, " no longer exists.", call. = FALSE)
    values <- .subset2(data, col + 1L)
    layout <- if (is.factor(values)) "factor" else shape(values)
    labels <- clock <- NULL
    if (layout == "factor") labels <- enc2utf8(levels(values))
    else if (is.logical(values) && !is.object(values) && is.null(dim(values))) {
      # Logical codes are zero-based. Borrow them without allocating a shifted vector.
      layout <- "logical"
      labels <- as.character(c(FALSE, TRUE))
    } else if (layout == "text") values <- enc2utf8(if (is.character(values)) values else display(values))
    else if (layout == "time") clock <- wall_clock(values)
    else if (is.object(values) && layout == "number") values <- as.double(values)
    kind <- match(layout, c("number", "date", "time", "text", "factor", "logical"))
    list(as.integer(col), kind, clean(names(data)[col + 1L]), values, labels, clock)
  }

  # How R compares text at this moment: the language of ICU, "strcoll" for the C runtime, which
  # Rust then asks itself, or "" for plain bytes. R opens ICU at the first comparison.
  language <- function() {
    "a" < "b"
    # The language asked for, since ICU names the rules it found in a form of its own.
    used <- icuGetCollate("valid")
    if (used == "ICU not in use") used <- if (Sys.getlocale("LC_COLLATE") == "C") "ASCII" else "strcoll"
    if (used == "ASCII") "" else gsub("_", "-", used, fixed = TRUE)
  }

  native <- cache <- NULL
  routines <- function() {
    if (is.null(native)) {
      dll <- dyn.load(library_path)
      native <<- getDLLRegisteredRoutines(dll)$.Call
    }
    native
  }
  # Emitted only for global search. Match table.rs::show, including NA versus NaN.
  search_text <- function(x) {
    if (inherits(x, "POSIXct")) return(format(.POSIXct(wall_clock(x), "UTC"), "%Y-%m-%d %H:%M:%S"))
    if (!is.numeric(x) && !inherits(x, "difftime")) return(as.character(x))
    n <- as.double(x)
    text <- sprintf("%.15g", n)
    text[is.na(n) & !is.nan(n)] <- NA_character_
    text
  }

  viewer_filter_code <- function(req, data, selected) {
    # A snapshot expression need not be repeatable or even refer to an existing object.
    if (is.null(view$name)) return(NULL)
    src <- deparse1(as.name(view$name), backtick = TRUE)
    # Matrix and list columns have viewer-specific cell labels, not scalar R values.
    clock <- FALSE
    for (col in selected) {
      values <- .subset2(data, col + 1L)
      if (is.list(values) || !is.null(dim(values))) return(NULL)
      if (inherits(values, "POSIXct")) clock <- TRUE
    }
    contains <- function(pattern, x) {
      sprintf("grepl(tolower(%s), tolower(as.character(%s)), fixed = TRUE)", deparse1(pattern), x)
    }
    helper <- function(name, fn) {
      paste0("  ", name, " <- ", paste(trimws(deparse(fn), "right"), collapse = "\n  "))
    }
    lines <- sprintf("  .d <- %s", src)
    conds <- character()
    if (nzchar(req$search)) {
      lines <- c(lines, helper("search_text", search_text))
      conds <- sprintf(
        "Reduce(function(hit, x) hit | %s, .d, init = rep(FALSE, nrow(.d)))",
        contains(req$search, "search_text(x)")
      )
    }
    # Column names can repeat. The query validates column positions before we emit code.
    for (f in req$filters) {
      x <- sprintf(".d[[%d]]", f$col + 1L)
      own <- character()
      if (isTRUE(f$missing)) own <- sprintf("is.na(%s)", x)
      else {
        range <- !is.null(f$min) || !is.null(f$max)
        if (identical(f$missing, FALSE) || range) own <- sprintf("!is.na(%s)", x)
        if (range) {
          values <- .subset2(data, f$col + 1L)
          if (inherits(values, "POSIXct")) x <- sprintf("wall_clock(%s)", x)
          else if (is.object(values)) x <- sprintf("as.double(%s)", x)
          if (!is.null(f$min)) own <- c(own, sprintf("%s >= %s", x, deparse1(f$min, control = "digits17")))
          if (!is.null(f$max)) own <- c(own, sprintf("%s <= %s", x, deparse1(f$max, control = "digits17")))
        }
        if (nzchar(f$text)) own <- c(own, contains(f$text, x))
        if (length(f$values))
          own <- c(own, sprintf("as.character(%s) %%in%% %s", x, deparse1(unlist(f$values))))
      }
      # Every condition above is TRUE or FALSE for a missing value, so ! keeps the other rows.
      if (isTRUE(f$exclude))
        own <- sprintf("!(%s)", if (length(own)) paste(own, collapse = " & ") else "rep(TRUE, nrow(.d))")
      conds <- c(conds, own)
    }
    if (!length(conds) && is.null(req$sort)) return(src)
    if (clock) lines <- c(lines, helper("wall_clock", wall_clock))
    if (length(conds)) lines <- c(lines, sprintf("  .d <- .d[%s, , drop = FALSE]", paste(conds, collapse = " & ")))
    if (!is.null(req$sort)) {
      lines <- c(lines, sprintf(
        "  .d <- .d[order(.d[[%d]], decreasing = %s, na.last = TRUE), , drop = FALSE]",
        req$sort + 1L, req$down
      ))
    }
    paste(c("local({", lines, "  .d", "})"), collapse = "\n")
  }

  column_summary <- function(col, found) {
    list(
      col = col, rows = found[[5L]], missing = found[[1L]], distinct = found[[2L]], values = found[[3L]],
      bins = lapply(found[[4L]], function(b) list(count = b[1L], min = b[2L], max = b[3L]))
    )
  }

  # Rust borrows the selected columns. An unreadable one ends the query with its name.
  run_query <- function(line, data, selected, slots) {
    columns <- lapply(selected, column, data = data)
    result <- .Call(routines()$query, line, language(), columns, .row_names_info(data, 2L), slots)
    if (is.integer(result))
      stop(simpleError(paste0("R sent column ", columns[[result]][[3L]], " incomplete.")))
    if (is.character(result)) stop(simpleError(result))
    result
  }

  # The headers ask after the cells are shown, so a slow column never delays them.
  header_summaries <- function(request, line, data) {
    wanted <- as.integer(unlist(request$summaries))
    selected <- unique(c(wanted, unlist(lapply(request$filters, `[[`, "col"))))
    if (nzchar(request$search)) selected <- seq_along(data) - 1L
    found <- run_query(line, data, selected, match(wanted, selected))
    Map(column_summary, wanted, found[[3L]])
  }

  # R owns the statistics of the open column, over the rows the table shows.
  column_stats <- function(values, rows) {
    if (is.object(values) || shape(values) != "number") return(NULL)
    if (!is.null(rows)) values <- values[rows]
    values <- values[!is.na(values)]
    if (!length(values)) return(NULL)
    list(
      distinct = length(unique(values)), min = min(values), median = stats::median(values),
      mean = mean(values), max = max(values), sd = stats::sd(values)
    )
  }

  table_query <- function(request, line, data, active) {
    total <- .row_names_info(data, 2L)
    request$row <- request$col <- request$export <- request$copy <- NULL
    if (is.null(request$facet)) request$full <- NULL
    selected <- unique(c(request$sort, request$facet, unlist(lapply(request$filters, `[[`, "col"))))
    if (nzchar(request$search)) selected <- seq_along(data) - 1L
    if (!length(selected) && !nzchar(request$search))
      return(list(count = total, filterCode = if (!active) viewer_filter_code(request, data, selected)))
    if (active || !identical(request, cache$request) || !identical(total, cache$total)) {
      cache <<- NULL
      result <- run_query(line, data, selected, match(request$facet, selected))
      facet <- NULL
      if (!is.null(request$facet)) {
        facet <- column_summary(request$facet, result[[3L]][[1L]])
        facet$stats <- column_stats(
          .subset2(data, request$facet + 1L), result[[1L]][seq_len(result[[2L]])]
        )
      }
      cache <<- list(
        request = request, total = total, order = result[[1L]], count = result[[2L]], facet = facet,
        filterCode = if (!active) viewer_filter_code(request, data, selected)
      )
    }
    cache
  }

  copy_cells <- function(data, target, query) {
    if (target$row >= query$count) stop("Row no longer exists.", call. = FALSE)
    idx <- target$row + 1L
    if (!is.null(query$order)) idx <- query$order[idx]
    fmt_one <- function(values) {
      one <- if (length(dim(values)) == 2L) values[idx, , drop = FALSE] else values[idx]
      txt <- clean(display(one, full = TRUE))
      if (!length(txt) || is.na(txt[1L])) "NA" else txt[1L]
    }
    if (!is.null(target$col)) {
      if (target$col >= length(data)) stop("Column no longer exists.", call. = FALSE)
      return(list(text = fmt_one(.subset2(data, target$col + 1L))))
    }
    label <- if (.row_names_info(data) < 0L) as.character(idx) else clean(as.character(attr(data, "row.names")[idx]))
    parts <- vapply(seq_along(data), function(j) fmt_one(.subset2(data, j)), "")
    list(text = paste(c(label, parts), collapse = "\t"))
  }

  window <- function(request, line) {
    reading_view <<- TRUE
    on.exit(reading_view <<- FALSE)
    full <- isTRUE(request$full)
    active <- isTRUE(view$active)
    if (active && (full || !is.null(request$copy))) stop("Cannot verify an active binding. View a stable snapshot first.")
    if (full && is.null(view$data)) stop("Refresh the table before sharing all rows.")
    data <- viewed()
    row <- request$row
    col <- request$col
    if (full && (row != 0L || col != 0L)) stop("Full table requires the first row and column.")
    if (length(request$summaries)) return(list(summaries = header_summaries(request, line, data)))
    query <- table_query(request, line, data, active)
    if (!is.null(request$copy)) return(copy_cells(data, request$copy, query))
    shown <- query$order
    if (!full && !is.null(shown))
      shown <- shown[row + seq_len(min(100L, max(0, query$count - row)))]
    res <- cells(row, col, shown, data = data, count = query$count, facet = query$facet, full = full)
    res$filterCode <- query$filterCode
    res
  }

  cells <- function(row = 0L, col = 0L, rows = NULL, open = FALSE, data = viewed(),
                    count = total, facet = NULL, full = FALSE,
                    selected = if (full && count < total) rows[seq_len(count)] else rows) {
    total <- .row_names_info(data, 2L)
    natural <- full && is.null(rows)
    if (!full && is.null(rows)) rows <- row + seq_len(min(100L, max(0, total - row)))
    cell <- function(text) {
      if (full) enc2utf8(text) else I(substr(clean(text), 1L, 120L))
    }
    cols <- if (full) seq_along(data) else col + seq_len(min(30L, max(0L, length(data) - col)))
    automatic <- .row_names_info(data) < 0L
    labels <- if (automatic) rows else attr(data, "row.names")
    name_order <- NULL
    if (!automatic && !natural) {
      if (full && is.character(labels) && !is.object(labels)) name_order <- rows
      else labels <- labels[selected]
    }
    out <- list(
      open = open, title = view$title, total = total, rows = count, facet = facet, automatic = automatic,
      cols = length(data), row = row, col = col,
      names = if (full && automatic) labels else cell(as.character(labels)),
      columns = lapply(cols, function(i) {
        values <- .subset2(data, i)
        plain <- full && !is.object(values) && is.null(dim(values)) && typeof(values) %in% atomic_types
        part <- if (natural || plain) values else if (length(dim(values)) == 2L)
          values[selected, , drop = FALSE] else values[selected]
        column <- list(
          name = clean(names(data)[i]), kind = clean(class(values)[1L]), shape = shape(values),
          cells = if (plain && !is.character(part)) part else cell(display(part, full))
        )
        if (plain) column$order <- rows
        column
      })
    )
    if (!is.null(name_order)) out$name_order <- name_order
    out
  }

  # Any code can change the working directory, so every reply to code reports it.
  # getwd() fails when the folder was removed. An empty string says so, and the bar marks the
  # last folder as stale.
  here <- function() tryCatch(getwd(), error = function(e) "")

  encode <- function(result) {
    # Bin endpoints must round-trip exactly when the user clicks a histogram bar.
    jsonlite::toJSON(result, auto_unbox = TRUE, null = "null", na = "null", digits = 17)
  }

  # Whether the line R is answering has its final reply. A late interrupt must neither
  # leave the supervisor waiting nor add a second reply.
  replied <- TRUE
  send <- function(body, final = TRUE) {
    cat("\n", marker, body, "\n", sep = "", file = control)
    flush(control)
    replied <<- final
  }

  # Synchronous R -> VS Code Extension Host RPC for rstudioapi compatibility (§31).
  host_rpc <- function(method, args = list()) {
    cat("\n", marker, "H", encode(list(method = method, args = args)), "\n", sep = "", file = control)
    flush(control)
    reply_line <- readLines(input, n = 1L, warn = FALSE)
    if (!length(reply_line)) stop("R4VS host closed during rstudioapi call.", call. = FALSE)
    res <- jsonlite::fromJSON(reply_line, simplifyVector = FALSE)
    if (!isTRUE(res$ok)) {
      msg <- if (is.character(res$error) && length(res$error) == 1L && nzchar(res$error)) res$error else "rstudioapi call failed."
      stop(msg, call. = FALSE)
    }
    res$value
  }

  install_rstudioapi <- function() {
    # Set .Platform$GUI = "RStudio" so rstudioapi::isAvailable() returns TRUE via tools:rstudio.
    tryCatch(
      {
        if (!identical(.Platform$GUI, "RStudio")) {
          base_env <- baseenv()
          was_locked <- bindingIsLocked(".Platform", base_env)
          if (was_locked) unlockBinding(".Platform", base_env)
          plat <- get(".Platform", envir = base_env)
          plat$GUI <- "RStudio"
          assign(".Platform", plat, envir = base_env)
          if (was_locked) lockBinding(".Platform", base_env)
        }
      },
      error = function(e) NULL
    )

    norm_pos <- function(p) {
      if (is.null(p)) return(NULL)
      v <- as.numeric(unlist(p, use.names = FALSE))
      if (length(v) < 2L) stop("Invalid document position.", call. = FALSE)
      list(
        if (is.infinite(v[1L])) NULL else as.integer(v[1L]),
        if (is.infinite(v[2L])) NULL else as.integer(v[2L])
      )
    }
    norm_range <- function(r) {
      if (is.null(r)) return(NULL)
      if (is.list(r) && !is.null(r$start) && !is.null(r$end)) {
        return(list(start = norm_pos(r$start), end = norm_pos(r$end)))
      }
      v <- as.numeric(unlist(r, use.names = FALSE))
      if (length(v) == 2L) {
        p <- norm_pos(v)
        return(list(start = p, end = p))
      }
      if (length(v) == 4L) {
        return(list(start = norm_pos(v[1:2]), end = norm_pos(v[3:4])))
      }
      stop("Invalid document range.", call. = FALSE)
    }
    norm_ranges <- function(x) {
      if (is.null(x)) return(NULL)
      if (is.list(x) && !is.null(x$start) && !is.null(x$end)) return(list(norm_range(x)))
      if (is.numeric(x)) return(list(norm_range(x)))
      if (is.list(x)) return(lapply(x, norm_range))
      stop("Invalid location or ranges specification.", call. = FALSE)
    }
    wrap_doc_context <- function(raw) {
      if (is.null(raw)) return(NULL)
      contents <- if (is.null(raw$contents)) character() else as.character(unlist(raw$contents, use.names = FALSE))
      sel_raw <- if (is.null(raw$selection)) list() else raw$selection
      sel <- lapply(sel_raw, function(item) {
        st <- as.numeric(unlist(item$range$start, use.names = FALSE))
        en <- as.numeric(unlist(item$range$end, use.names = FALSE))
        list(
          range = c(st[1L], st[2L], en[1L], en[2L]),
          text = if (is.null(item$text)) "" else as.character(item$text)[1L]
        )
      })
      list(
        id = if (is.null(raw$id)) "" else as.character(raw$id)[1L],
        path = if (is.null(raw$path)) "" else as.character(raw$path)[1L],
        contents = contents,
        selection = sel
      )
    }

    api <- new.env(parent = emptyenv())
    api$.rs.api.versionInfo <- function() {
      list(citation = "R4VS", mode = "desktop", version = base::package_version("2026.11.1"), release_name = "R4VS")
    }
    api$.rs.api.getVersion <- function() base::package_version("2026.11.1")
    api$.rs.api.getThemeInfo <- function() host_rpc("getThemeInfo")
    api$.rs.api.getActiveProject <- function() host_rpc("getActiveProject")
    api$.rs.api.getActiveDocumentContext <- function() wrap_doc_context(host_rpc("getActiveDocumentContext"))
    api$.rs.api.getSourceEditorContext <- function(id = NULL) wrap_doc_context(host_rpc("getSourceEditorContext", list(id = id)))
    api$.rs.api.insertText <- function(location = NULL, text = NULL, id = NULL) {
      if (is.character(location) && is.null(text)) {
        text <- location
        location <- NULL
      }
      invisible(host_rpc("insertText", list(
        location = norm_ranges(location),
        text = if (is.null(text)) NULL else I(as.character(text)),
        id = id
      )))
    }
    api$.rs.api.setSelectionRanges <- function(ranges, id = NULL) {
      invisible(host_rpc("setSelectionRanges", list(ranges = norm_ranges(ranges), id = id)))
    }
    api$.rs.api.documentSave <- function(id = NULL) isTRUE(host_rpc("documentSave", list(id = id)))
    api$.rs.api.documentSaveAll <- function() isTRUE(host_rpc("documentSaveAll"))
    api$.rs.api.navigateToFile <- function(file = character(0), line = -1L, column = -1L, moveCursor = TRUE) {
      invisible(host_rpc("navigateToFile", list(
        file = if (length(file)) as.character(file)[1L] else "",
        line = as.integer(line)[1L],
        column = as.integer(column)[1L],
        moveCursor = isTRUE(moveCursor)
      )))
    }
    api$.rs.api.sendToConsole <- function(code, execute = TRUE, echo = TRUE, focus = TRUE, animate = FALSE) {
      invisible(host_rpc("sendToConsole", list(
        code = paste(as.character(code), collapse = "\n"),
        execute = isTRUE(execute),
        echo = isTRUE(echo),
        focus = isTRUE(focus)
      )))
    }
    api$.rs.api.viewer <- function(url, height = NULL) {
      invisible(host_rpc("viewer", list(url = as.character(url)[1L], height = height)))
    }
    api$.rs.api.showDialog <- function(title, message, url = "") {
      invisible(host_rpc("showDialog", list(
        title = as.character(title)[1L],
        message = as.character(message)[1L],
        url = as.character(url)[1L]
      )))
    }
    api$.rs.api.showQuestion <- function(title, message, ok = NULL, cancel = NULL) {
      isTRUE(host_rpc("showQuestion", list(
        title = as.character(title)[1L],
        message = as.character(message)[1L],
        ok = if (is.null(ok)) NULL else as.character(ok)[1L],
        cancel = if (is.null(cancel)) NULL else as.character(cancel)[1L]
      )))
    }
    api$.rs.api.showPrompt <- function(title, message, default = NULL) {
      host_rpc("showPrompt", list(
        title = as.character(title)[1L],
        message = as.character(message)[1L],
        default = if (is.null(default)) NULL else as.character(default)[1L]
      ))
    }
    api$.rs.api.askForPassword <- function(prompt = "Please enter your password") {
      host_rpc("askForPassword", list(prompt = as.character(prompt)[1L]))
    }
    api$.rs.api.selectFile <- function(caption = "Select File", label = "Select", path = NULL, filter = "All Files (*)", existing = TRUE) {
      host_rpc("selectFile", list(
        caption = as.character(caption)[1L],
        label = as.character(label)[1L],
        path = if (is.null(path)) NULL else as.character(path)[1L],
        filter = as.character(filter)[1L],
        existing = isTRUE(existing)
      ))
    }
    api$.rs.api.selectDirectory <- function(caption = "Select Directory", label = "Select", path = NULL) {
      host_rpc("selectDirectory", list(
        caption = as.character(caption)[1L],
        label = as.character(label)[1L],
        path = if (is.null(path)) NULL else as.character(path)[1L]
      ))
    }
    api$.rs.api.restartSession <- function(command = "", clean = FALSE) {
      invisible(host_rpc("restartSession", list(
        command = if (length(command)) as.character(command)[1L] else "",
        clean = isTRUE(clean)
      )))
    }
    api$.rs.api.runScriptJob <- function(path, name = NULL, encoding = "unknown", workingDir = NULL, importEnv = FALSE, exportEnv = "") {
      host_rpc("runScriptJob", list(
        path = as.character(path)[1L],
        name = if (is.null(name)) NULL else as.character(name)[1L],
        workingDir = if (is.null(workingDir)) NULL else as.character(workingDir)[1L],
        importEnv = isTRUE(importEnv),
        exportEnv = as.character(exportEnv)[1L]
      ))
    }
    if ("tools:rstudio" %in% search()) detach("tools:rstudio", character.only = TRUE)
    attach(api, pos = length(search()) + 1L, name = "tools:rstudio", warn.conflicts = FALSE)
  }
  # The viewer library stops R only while it evaluates the line the supervisor names.
  disarm <- function() if (interruptible) .Call(routines()$disarm)

  # Like RStudio, code from a report finds its declared parameters in the global environment. The
  # class is RStudio's and tells rmarkdown that it may replace them. An object the user made stays,
  # and so does a value the user changed until the front matter is another.
  defined <- NULL
  define_params <- function(front) {
    if (exists("params", envir = .GlobalEnv, inherits = FALSE) &&
      (identical(front, defined) || !inherits(get("params", envir = .GlobalEnv), "knit_param_list")))
      return(invisible())
    if (!requireNamespace("knitr", quietly = TRUE)) stop("Install knitr in the selected R library.")
    # A plot drawn by a default belongs to no code the user ran.
    before <- grDevices::dev.cur()
    open <- grDevices::dev.list()
    old <- options(device = function(...) grDevices::pdf(NULL))
    grDevices::pdf(NULL)
    on.exit({
      options(old)
      for (device in setdiff(grDevices::dev.list(), open)) grDevices::dev.off(device)
      if (before %in% grDevices::dev.list()) grDevices::dev.set(before)
    })
    # Evaluate !r defaults directly from knit_params(..., evaluate = FALSE) so failures surface as
    # real R errors instead of yaml's downgraded warning text. No user code runs during the parse
    # pass, so any warning there is a YAML/parse failure.
    declared <- withCallingHandlers(
      knitr::knit_params(strsplit(front, "\n", fixed = TRUE)[[1L]], evaluate = FALSE),
      warning = function(w) stop("A default value written as code failed: ", conditionMessage(w), call. = FALSE)
    )
    if (!length(declared)) return(invisible())
    values <- lapply(declared, function(param) {
      if (is.null(param$expr)) return(param$value)
      tryCatch(
        eval(param$value, envir = new.env(parent = globalenv())),
        error = function(e) stop("A default value written as code failed: ", conditionMessage(e), call. = FALSE)
      )
    })
    assign("params", structure(values, class = "knit_param_list"), envir = .GlobalEnv)
    defined <<- front
  }

  # capture.output(type = "message") ends by sending messages to the process's own stderr, which
  # nobody reads. Bring them back.
  listen <- function() if (sink.number(type = "message") == 2L) sink(control, type = "message")

  # Mark what is not output, so the Console can color it. Rust takes the marks out again. Text for
  # a sink of the user's own stays plain.
  say <- function(text, kind) {
    listen()
    # One write, because stderr() is not buffered.
    if (sink.number(type = "message") == 1L) text <- paste0(opening, kind, text, closing)
    cat(text, file = stderr())
  }
  opening <- paste0("\001", marker)
  closing <- paste0(opening, ")")
  keep_message <- function(m) {
    text <- conditionMessage(m)
    if (!is.character(text) || length(text) != 1L) return()
    restart <- findRestart("muffleMessage", m)
    if (is.null(restart)) return()
    # rlang adds the line break when it prints, so ggplot2 and others leave it out here.
    if (inherits(m, "rlang_message")) text <- paste0(text, "\n")
    say(text, "m")
    invokeRestart(restart)
  }
  # Print like R's own prompt does, from an environment that finds the user's methods.
  print_value <- function(x) {
    env <- new.env(parent = .GlobalEnv)
    env$x <- x
    eval(as.call(list(base::print, quote(x))), env)
  }

  # R prints deferred warnings when it returns to its own prompt, which this helper never does.
  # Keep them like R does, up to nwarnings, and show them after each expression.
  caught <- list()
  shown_warnings <- NULL
  keep_warning <- function(w) {
    # With another level of options(warn) R itself prints, drops or raises it at once.
    if (!isTRUE(getOption("warn") == 0)) return()
    # R raises its own error for a message that is not one text.
    text <- conditionMessage(w)
    if (!is.character(text) || length(text) != 1L) return()
    # signalCondition() gives a warning without the restart, and R prints nothing for it.
    restart <- findRestart("muffleWarning", w)
    if (is.null(restart)) return()
    # R drops those beyond the limit too. None may reach R's own store, which it prints when a
    # later command stops in the debugger.
    if (length(caught) < getOption("nwarnings", 50L)) {
      call <- conditionCall(w)
      # Code at top level has no call of its own.
      if (identical(call, quote(eval(expr, .GlobalEnv)))) call <- NULL
      caught[[length(caught) + 1L]] <<- list(text, call)
    }
    invokeRestart(restart)
  }
  show_warnings <- function() {
    kept <- caught
    caught <<- list()
    count <- length(kept)
    if (!count) return(invisible())
    shown_warnings <<- structure(
      lapply(kept, `[[`, 2L),
      names = vapply(kept, `[[`, "", 1L), class = "warnings"
    )
    # R's own messages, in the user's language.
    text <- if (count <= 10L) {
      utils::capture.output(print(shown_warnings))
    } else if (count < getOption("nwarnings", 50L)) {
      sprintf(ngettext(
        count, "There was %d warning (use warnings() to see it)",
        "There were %d warnings (use warnings() to see them)",
        domain = "R"
      ), count)
    } else {
      many <- "There were %d or more warnings (use warnings() to see the first %d)"
      sprintf(gettext(many, domain = "R"), count, count)
    }
    say(paste0(text, "\n", collapse = ""), "w")
  }

  handle_format <- function(req) {
    code <- req$code
    mode <- req$mode
    if (!is.character(code) || length(code) != 1L || is.na(code))
      stop("Provide R code to format.", call. = FALSE)
    if (!is.character(mode) || length(mode) != 1L || !mode %in% c("reformat", "reindent"))
      stop("Format mode must be 'reformat' or 'reindent'.", call. = FALSE)
    indent <- if (!is.null(req$indent) && is.numeric(req$indent) && is.finite(req$indent[1L])) {
      max(1L, min(8L, as.integer(req$indent[1L])))
    } else 2L
    base_indent <- if (is.character(req$baseIndent) && length(req$baseIndent) == 1L && !is.na(req$baseIndent)) {
      req$baseIndent
    } else ""
    if (!requireNamespace("styler", quietly = TRUE))
      stop("Install styler with install.packages(\"styler\") to format R code.", call. = FALSE)
    ver <- paste0("styler ", as.character(utils::packageVersion("styler")))
    if (!nzchar(trimws(code))) return(list(text = code, formatter = ver))
    old_cli <- options(cli.num_colors = 1L)
    on.exit(options(old_cli), add = TRUE)
    ends_nl <- grepl("\n$", code)
    lines <- strsplit(code, "\n", fixed = TRUE)[[1L]]
    if (ends_nl) lines <- c(lines, "")
    # `I("indention")` adjusts indentation only without rewriting spaces; `"tokens"` reformats fully.
    scope <- if (identical(mode, "reindent")) I("indention") else "tokens"
    if (identical(mode, "reindent") && !is.null(req$firstLine) && !is.null(req$lastLine)) {
      # styler strips leading and trailing blank lines; preserve them around non-blank lines
      # so 1-based line indices stay strictly 1-to-1 aligned with `lines`.
      non_blank <- which(nzchar(trimws(lines)))
      head_n <- non_blank[1L] - 1L
      tail_start <- non_blank[length(non_blank)] + 1L
      core <- lines[non_blank[1L]:non_blank[length(non_blank)]]
      styled <- as.character(styler::style_text(core, scope = scope, indent_by = indent))
      if (length(styled) != length(core))
        stop("Reindent changed line count unexpectedly.", call. = FALSE)
      aligned <- c(
        if (head_n > 0L) lines[seq_len(head_n)] else character(),
        styled,
        if (tail_start <= length(lines)) lines[seq.int(tail_start, length(lines))] else character()
      )
      first <- as.integer(req$firstLine[1L])
      last <- as.integer(req$lastLine[1L])
      if (is.na(first) || is.na(last) || first < 1L || last < first || last > length(aligned))
        stop("Line range is out of bounds for reindent.", call. = FALSE)
      return(list(text = paste(aligned[first:last], collapse = "\n"), formatter = ver))
    }
    styled <- as.character(styler::style_text(lines, scope = scope, indent_by = indent))
    if (nzchar(base_indent)) {
      non_empty <- nzchar(styled)
      styled[non_empty] <- paste0(base_indent, styled[non_empty])
    }
    out <- paste(styled, collapse = "\n")
    if (ends_nl && nzchar(out) && !grepl("\n$", out)) out <- paste0(out, "\n")
    list(text = out, formatter = ver)
  }

  handle_connections <- function(req) {
    if (!requireNamespace("DBI", quietly = TRUE)) {
      return(list(
        available = FALSE,
        connections = list(),
        message = 'Install DBI with install.packages("DBI") to browse database connections.'
      ))
    }
    action <- req$action
    if (!is.character(action) || length(action) != 1L || !action %in% c("list", "tables", "fields", "preview", "connectCode", "disconnectCode"))
      stop("Connection action must be list, tables, fields, preview, connectCode or disconnectCode.", call. = FALSE)
    find_con <- function(nm, require_valid = TRUE) {
      if (!is.character(nm) || length(nm) != 1L || !nzchar(nm) || !exists(nm, .GlobalEnv, inherits = FALSE))
        stop("Connection not found in Global Environment.", call. = FALSE)
      if (!inspect || rlang::env_binding_are_active(.GlobalEnv, nm) || rlang::env_binding_are_lazy(.GlobalEnv, nm))
        stop("Connection binding cannot be inspected safely.", call. = FALSE)
      con <- get(nm, envir = .GlobalEnv, inherits = FALSE)
      if (!methods::is(con, "DBIConnection"))
        stop("Object is not a DBI database connection.", call. = FALSE)
      if (require_valid && !isTRUE(tryCatch(DBI::dbIsValid(con), error = function(e) FALSE)))
        stop("Database connection is closed or invalid.", call. = FALSE)
      con
    }
    if (identical(action, "connectCode")) {
      drv <- if (is.character(req$driver) && length(req$driver) == 1L) req$driver else "sqlite"
      if (!drv %in% c("sqlite", "duckdb", "postgres", "odbc"))
        stop("Unsupported database driver.", call. = FALSE)
      nm <- if (is.character(req$name) && length(req$name) == 1L) trimws(req$name) else ""
      if (!nzchar(nm)) nm <- "con"
      if (grepl("[[:cntrl:]]", nm)) stop("Invalid R variable name for connection.", call. = FALSE)
      lhs <- tryCatch(binding_code(nm), error = function(e) stop("Invalid R variable name for connection.", call. = FALSE))
      raw_path <- if (is.character(req$path) && length(req$path) == 1L) trimws(req$path) else ""
      if (grepl("[\r\n]", raw_path))
        stop("Invalid database path or name.", call. = FALSE)
      code <- switch(drv,
        duckdb = sprintf("%s <- DBI::dbConnect(duckdb::duckdb(), dbdir = %s)", lhs, deparse1(if (nzchar(raw_path)) raw_path else ":memory:")),
        postgres = sprintf("%s <- DBI::dbConnect(RPostgres::Postgres(), dbname = %s, host = \"localhost\", port = 5432)", lhs, deparse1(if (nzchar(raw_path)) raw_path else "postgres")),
        odbc = sprintf("%s <- DBI::dbConnect(odbc::odbc(), dsn = %s)", lhs, deparse1(if (nzchar(raw_path)) raw_path else "mydsn")),
        sprintf("%s <- DBI::dbConnect(RSQLite::SQLite(), dbname = %s)", lhs, deparse1(if (nzchar(raw_path)) raw_path else ":memory:"))
      )
      return(list(available = TRUE, code = code))
    }
    if (identical(action, "disconnectCode")) {
      find_con(req$name, require_valid = FALSE)
      con_sym <- deparse1(as.name(req$name), backtick = TRUE)
      return(list(available = TRUE, name = clean(req$name), code = sprintf("DBI::dbDisconnect(%s)", con_sym)))
    }
    if (identical(action, "list")) {
      if (!inspect)
        return(list(available = FALSE, connections = list(), message = "Install rlang to inspect database connections safely."))
      keys <- ls(.GlobalEnv, all.names = FALSE, sorted = TRUE)
      if (length(keys)) {
        active <- rlang::env_binding_are_active(.GlobalEnv, keys)
        lazy <- rlang::env_binding_are_lazy(.GlobalEnv, keys)
        keys <- keys[!active & !lazy]
      }
      conns <- list()
      for (nm in keys) {
        val <- tryCatch(get(nm, envir = .GlobalEnv, inherits = FALSE), error = function(e) NULL)
        if (!methods::is(val, "DBIConnection")) next
        valid <- isTRUE(tryCatch(DBI::dbIsValid(val), error = function(e) FALSE))
        conns[[length(conns) + 1L]] <- list(
          name = clean(nm),
          driver = clean(class(val)[1L]),
          valid = valid
        )
      }
      return(list(available = TRUE, connections = conns))
    }
    con <- find_con(req$name)
    if (identical(action, "tables")) {
      tbls <- as.character(DBI::dbListTables(con))
      return(list(available = TRUE, name = clean(req$name), tables = I(clean(tbls))))
    }
    tbl <- req$table
    if (!is.character(tbl) || length(tbl) != 1L || !nzchar(tbl))
      stop("Specify a table name.", call. = FALSE)
    known_tables <- as.character(DBI::dbListTables(con))
    if (!tbl %in% known_tables)
      stop(paste0('Table "', tbl, '" not found in connection ', req$name, '.'), call. = FALSE)
    if (identical(action, "fields")) {
      flds <- as.character(DBI::dbListFields(con, tbl))
      return(list(available = TRUE, name = clean(req$name), table = clean(tbl), fields = I(clean(flds))))
    }
    lim <- if (!is.null(req$limit) && is.numeric(req$limit) && is.finite(req$limit[1L])) {
      max(1, req$limit[1L])
    } else 100L
    con_sym <- deparse1(as.name(req$name), backtick = TRUE)
    code <- sprintf(
      'View(DBI::dbGetQuery(%s, paste("SELECT * FROM", DBI::dbQuoteIdentifier(%s, %s)), n = %.0f), title = %s)',
      con_sym, con_sym, deparse1(tbl), lim, deparse1(paste0(req$name, ".", tbl))
    )
    if (isTRUE(req$codeOnly)) {
      return(list(available = TRUE, name = clean(req$name), table = clean(tbl), limit = lim, code = code))
    }
    qtbl <- as.character(DBI::dbQuoteIdentifier(con, tbl))
    rs <- DBI::dbSendQuery(con, paste("SELECT * FROM", qtbl))
    on.exit(tryCatch(DBI::dbClearResult(rs), error = function(e) NULL), add = TRUE)
    df <- DBI::dbFetch(rs, n = lim)
    cols <- lapply(seq_along(df), function(j) {
      v <- .subset2(df, j)
      list(name = clean(names(df)[j]), kind = clean(class(v)[1L]))
    })
    nrows <- nrow(df)
    rows <- list()
    if (nrows > 0L && length(df) > 0L) {
      formatted <- lapply(seq_along(df), function(j) {
        clean(display(.subset2(df, j), full = TRUE))
      })
      rows <- preview_rows_text(formatted, nrows)
    }
    list(
      available = TRUE,
      name = clean(req$name),
      table = clean(tbl),
      limit = lim,
      totalShown = nrows,
      cols = cols,
      rows = rows,
      code = code
    )
  }

  handle_renv_status <- function(request) {
    project <- normalizePath(request$project, mustWork = TRUE)
    installed <- requireNamespace("renv", quietly = TRUE)
    lock <- if (installed) renv::paths$lockfile(project = project) else file.path(project, "renv.lock")
    if (isTRUE(request$resolveOnly)) {
      if (!installed) stop('Install renv with install.packages("renv").')
      # Resolve relative overrides in R's working directory, including a new lockfile.
      parent <- normalizePath(dirname(lock), winslash = "/", mustWork = TRUE)
      return(list(lockPath = file.path(parent, basename(lock))))
    }
    loaded <- Sys.getenv("RENV_PROJECT", unset = "")
    active <- nzchar(loaded) && identical(normalizePath(loaded, mustWork = FALSE), project)
    has_lock <- file.exists(lock)
    res <- NULL
    summary <- if (!installed) {
      'renv is not installed. Install with install.packages("renv").'
    } else if (!has_lock && !active) {
      "No renv.lock in the selected project."
    } else {
      lines <- utils::capture.output(
        suppressMessages(suppressWarnings(res <- renv::status(project = project, lockfile = lock)))
      )
      paste(lines, collapse = "\n")
    }
    list(
      installed = installed, active = active, lockfile = has_lock,
      synchronized = if (!is.null(res)) isTRUE(res$synchronized),
      summary = summary
    )
  }

  # R's parser owns the grammar. Never evaluate an expression or a default argument.
  index_script <- function(file, symbol) {
    text <- if (is.null(file$text)) {
      readLines(file$path, encoding = "UTF-8", warn = FALSE)
    } else gsub("\r\n", "\n", file$text, fixed = TRUE)
    if (!all(validUTF8(text))) stop("Invalid UTF-8.")
    parsed <- tryCatch(parse(text = text, keep.source = TRUE), error = function(e) NULL)
    if (is.null(parsed)) return(list(error = "R could not parse this script. Check for incomplete or invalid code."))
    empty <- if (is.null(symbol)) list(definitions = list()) else list(usages = list())
    if (!length(parsed)) return(empty)
    refs <- attr(parsed, "srcref")
    pd <- utils::getParseData(parsed)
    roots <- pd$id[pd$parent == 0L & !pd$terminal]
    assignments <- pd$parent[pd$token %in% c("LEFT_ASSIGN", "EQ_ASSIGN")]
    definitions <- which(roots %in% assignments)
    definitions <- definitions[vapply(definitions, function(i) {
      expr <- parsed[[i]]
      is.symbol(expr[[2L]]) && is.call(expr[[3L]]) && identical(expr[[3L]][[1L]], as.name("function"))
    }, TRUE)]
    rows <- vapply(refs[definitions], function(ref) ref[[7L]], 0L)
    cols <- vapply(refs[definitions], function(ref) ref[[5L]], 0L)
    hits <- integer()
    if (!is.null(symbol)) {
      # A member or namespace name is a direct sibling of its accessor.
      members <- pd$parent[pd$token %in% c("'$'", "'@'", "NS_GET", "NS_GET_INT")]
      hits <- which(pd$token %in% c("SYMBOL", "SYMBOL_FUNCTION_CALL") &
        !pd$parent %in% members & pd$text %in% c(symbol, encodeString(symbol, quote = "\x60")))
    }

    # R columns expand tabs. Ask R to recover the literal prefixes before
    # counting UTF-16 code units for VS Code, including surrogate pairs.
    positions <- if (is.null(symbol)) match(roots[definitions], pd$id) else hits
    if (!length(positions)) return(empty)
    pd$line2 <- pd$line1
    pd$col2 <- pd$col1 - 1L
    pd$col1 <- 1L
    pd$text <- NULL
    prefix <- utils::getParseText(pd, pd$id[positions])
    columns <- lengths(iconv(prefix, to = "UTF-16LE", toRaw = TRUE)) / 2L
    if (!is.null(symbol)) {
      lines <- getSrcLines(attr(parsed, "srcfile"), 1L, Inf)
      return(list(usages = lapply(seq_along(hits), function(i) {
        row <- pd$line1[hits[i]]
        list(
          line = row - 1L, column = columns[i], preview = trimws(lines[row]),
          isDefinition = any(rows == row & cols == pd$col2[hits[i]] + 1L)
        )
      })))
    }
    list(definitions = lapply(seq_along(definitions), function(i) {
      expr <- parsed[[definitions[i]]]
      args <- as.list(expr[[3L]][[2L]])
      required <- vapply(args, identical, TRUE, quote(expr = ))
      args[required] <- lapply(names(args)[required], as.name)
      if (any(required)) names(args)[required] <- ""
      list(
        line = rows[i] - 1L, column = columns[i], name = as.character(expr[[2L]]),
        signature = deparse1(as.call(c(list(expr[[2L]]), args)))
      )
    }))
  }
  project_index <- function(request) {
    old <- options(keep.parse.data = TRUE)
    on.exit(options(old))
    lapply(request$files, function(file) {
      tryCatch(index_script(file, request$symbol), error = function(e) list(error = "Cannot read or index this R script."))
    })
  }

  handle_diagnostics <- function(request) {
    wanted <- as.character(unlist(request$packages))
    ip <- package_inventory()
    # match once for the complete request. Preserve order and missing entries.
    indices <- match(wanted, ip[, "Package"])
    pkgs <- lapply(seq_along(wanted), function(i) {
      name <- wanted[[i]]
      idx <- indices[[i]]
      # The VSIX loads its private codec outside .libPaths(). Report the live
      # namespace even when the user's library lacks it or has another version.
      version <- if (isNamespaceLoaded(name)) {
        unname(getNamespaceVersion(name))
      } else if (!is.na(idx)) {
        unname(ip[idx, "Version"])
      }
      list(name = name, installed = !is.null(version), version = version)
    })
    # Locate external CLI tools using the same non-executing lookup rules as preview.rs and knit.R.
    win <- identical(.Platform$OS.type, "windows")
    exe_name <- function(name) if (win) paste0(name, ".exe") else name
    existing_file <- function(path) {
      if (is.character(path) && length(path) == 1L && nzchar(path) && file.exists(path) && !dir.exists(path)) {
        path
      }
    }
    first_file <- function(paths) {
      for (p in paths) {
        hit <- existing_file(p)
        if (!is.null(hit)) return(hit)
      }
      NULL
    }
    which_tool <- function(name) {
      p <- unname(Sys.which(name))
      if (is.character(p) && length(p) == 1L && nzchar(p)) p else NULL
    }
    first_hit <- function(...) {
      for (x in list(...)) if (!is.null(x)) return(x)
      NULL
    }
    resolve_quarto <- function() {
      qp <- Sys.getenv("QUARTO_PATH", unset = "")
      bundled <- if (win) {
        pf <- Sys.getenv("ProgramFiles", unset = "")
        if (nzchar(pf)) file.path(pf, "RStudio", "resources", "app", "bin", "quarto", "bin", "quarto.exe") else ""
      } else if (identical(Sys.info()[["sysname"]], "Darwin")) {
        "/Applications/RStudio.app/Contents/Resources/app/quarto/bin/quarto"
      } else {
        "/usr/lib/rstudio/resources/app/bin/quarto/bin/quarto"
      }
      first_hit(
        first_file(c(qp, if (nzchar(qp)) file.path(qp, exe_name("quarto")) else "")),
        which_tool("quarto"),
        existing_file(bundled)
      )
    }
    resolve_pandoc <- function() {
      candidates <- character()
      for (var in c("QUARTO_PANDOC", "RSTUDIO_PANDOC")) {
        val <- Sys.getenv(var, unset = "")
        if (nzchar(val)) candidates <- c(candidates, file.path(val, exe_name("pandoc")), val)
      }
      first_hit(first_file(candidates), which_tool("pandoc"))
    }
    tinytex_bins <- {
      root <- if (requireNamespace("tinytex", quietly = TRUE)) {
        tryCatch(tinytex::tinytex_root(error = FALSE), error = function(e) "")
      } else ""
      c(if (is.character(root) && length(root) == 1L && nzchar(root)) Sys.glob(file.path(root, "bin", "*")), "/Library/TeX/texbin")
    }
    resolve_tex <- function(engine) {
      first_hit(which_tool(engine), first_file(file.path(tinytex_bins, exe_name(engine))))
    }
    tools <- list(
      quarto = resolve_quarto(),
      pandoc = resolve_pandoc(),
      pdflatex = resolve_tex("pdflatex"),
      xelatex = resolve_tex("xelatex"),
      lualatex = resolve_tex("lualatex"),
      python = which_tool("python"),
      python3 = which_tool("python3")
    )
    list(
      rVersion = R.version.string, rHome = R.home(), platform = R.version$platform,
      interactive = interactive(), locale = Sys.getlocale("LC_CTYPE"),
      libPaths = I(.libPaths()), totalInstalled = nrow(ip), packages = pkgs, tools = tools
    )
  }

  # Instantiate this fixed dispatcher once per request. Reusing the closure can make R
  # compile every branch on the second request, even for a single plot redraw.
  dispatch <- quote(function(command, line) {
    pane <- if (is.list(command)) command[["pane"]]
    source_line <- if (is.list(command)) command[["sourceLine"]]
    source <- !is.null(source_line)
    source_path <- if (source) command[["sourcePath"]]
    console <- source || (is.list(command) && !is.null(command$console))
    if (console) command <- if (source) command$source else command$console
    else if (!is.null(pane)) command <- command$code
    if (is.character(command)) {
      parsed <- tryCatch(
        if (source) parse(text = command, keep.source = TRUE) else parse(text = command),
        error = identity
      )
      # The functions defined here keep where the editor had them, also for a later call.
      if (source && !inherits(parsed, "error")) {
        file <- attr(parsed, "srcfile", exact = TRUE)
        # A #line directive puts an alias in front of the text R parsed.
        if (inherits(file, "srcfilealias")) file <- file$original
        file$r4vs <- list(path = source_path, line = source_line)
      }
      if (console) {
        # A missing native parser must not publish the draft as a command.
        more <- if (source || !inherits(parsed, "error")) FALSE else
          tryCatch(suppressWarnings(.Call(routines()$incomplete, command)), error = function(e) NULL)
        send(encode(more), final = !identical(more, FALSE))
        if (is.null(more) || more) return(invisible())
      }
    }
    breakpoints <- packages <- outdated <- env_data <- import_preview <- profile_res <- formatted_res <- renv_res <- conn_res <- diag_res <- detail <- rendered <- exported <- hint <- NULL
    help <- project_res <- package_name <- NULL
    table <- NULL
    owned <- capture <- NULL
    before <- plot_count
    device_size <- screen$size
    old <- options(device = function(...) {
      # Draw in memory at the size of the visible Plots pane.
      if (!is.null(pane)) device_size <<- plot_size(pane)
      capture <<- capture_device(device_size$width, device_size$height, device_size$scale, TRUE)
      grDevices::dev.control(displaylist = "enable")
      owned <<- grDevices::dev.cur()
    })
    on.exit(options(old), add = TRUE)
    # A new page on the capture device clears the finished one. Keep it under its own ID
    # so a run that draws several pages adds each of them to Plots.
    keep_page <- function() {
      if (is.null(owned) || !identical(grDevices::dev.cur(), owned)) return(invisible())
      # This hook runs inside the user's plot call. Losing one page beats failing that call,
      # but the Console says which page was lost.
      tryCatch(
        {
          drawing <- grDevices::recordPlot()
          if (drawn(drawing)) retain_plot(drawing)
        },
        error = function(e) {
          message("R4VS could not keep the previous plot page: ", conditionMessage(e))
        }
      )
      invisible()
    }
    # par(mfrow) and layout() place several figures on one page. Only a full page counts.
    base_page <- function() {
      if (identical(grDevices::dev.cur(), owned) && isTRUE(graphics::par("page"))) keep_page()
    }
    setHook("before.plot.new", base_page)
    setHook("before.grid.newpage", keep_page)
    on.exit(
      {
        for (hook in c("before.plot.new", "before.grid.newpage"))
          setHook(
            hook, Filter(function(f) !identical(f, base_page) && !identical(f, keep_page), getHook(hook)),
            "replace"
          )
      },
      add = TRUE
    )
    callbacks <- interactive() && console
    # Process CPU only. Child processes and the host's elapsed time are separate.
    cpu <- NULL
    failure <- tryCatch(
      {
        if (is.character(command)) {
          cache <<- NULL
          if (!is.null(view$name)) view$data <<- NULL
          previous <- view
          if (!is.null(view)) view$open <<- FALSE
          if (inherits(parsed, "error")) stop(parsed)
          cpu <- unclass(base::proc.time())[1:2]
          if (callbacks) .Call("r4vs_console", function(frame) {
            # Capture before the inspection helper and its error handlers add frames.
            frames <- as.list(sys.frames())
            calls <- as.list(sys.calls())
            # Like R, show what the code warned about before it stops for the user.
            tryCatch(show_warnings(), error = function(e) NULL)
            debug_scope(frame, frames, calls, parsed, index)
          })
          withCallingHandlers(
            for (index in seq_along(parsed)) {
              expr <- parsed[[index]]
              listen()
              value <- withVisible(eval(expr, .GlobalEnv))
              if (value$visible) {
                if (inherits(value$value, "help_files_with_topic") && length(value$value))
                  help <- help_page(attr(value$value, "topic"), as.character(value$value))
                else if (inherits(value$value, "hsearch")) help <- format_hsearch(value$value)
                else if (inherits(value$value, "vignette")) help <- format_vignette(value$value)
                else if (inherits(value$value, "packageIQR") && identical(value$value$type, "vignette"))
                  help <- format_vignettes_list(value$value)
                else if (inherits(value$value, "packageInfo")) help <- help_index(value$value$name)
                else print_value(value$value)
              }
              show_warnings()
            },
            warning = keep_warning,
            message = keep_message
          )
          if (isTRUE(view$open)) {
            reading_view <<- TRUE
            table <- tryCatch(cells(open = TRUE), finally = reading_view <<- FALSE)
          }
        } else switch(names(command),
          packages = packages <- installed(),
          description = package_name <- description_package(command$description$text),
          project = project_res <- project_index(command$project),
          packageNames = validate_packages(command$packageNames),
          breakpoints = breakpoints <- sync_breakpoints(command$breakpoints),
          outdated = outdated <- outdated_packages(command$outdated$repos),
          env = env_data <- env_inventory(command$env$name),
          importPreview = import_preview <- preview_import(command$importPreview),
          reference = hint <- reference(command$reference$package, command$reference$topic),
          object = detail <- object_detail(command$object),
          help = help <- find_help(
            if (is.null(command$help$topic)) "" else command$help$topic,
            command$help$package,
            command$help$search,
            command$help$vignette,
            isTRUE(command$help$text)
          ),
          render = {
            request <- command$render
            plot <- recorded(request$plot)
            size <- plot_size(request)
            from_screen <- !is.null(size$colors) && same_raster(screen, request$plot, size)
            raster <- if (from_screen) screen$raster
            else if (!is.null(size$colors) && same_raster(extra_raster, request$plot, size)) extra_raster$raster
            else replay(
              function() capture_device(size$width, size$height, size$scale, !is.null(size$colors)), plot,
              function(capture) capture(native = TRUE)
            )
            if (isTRUE(request$pane)) remember_pane(request$plot, size, raster)
            else if (!from_screen) remember_extra(request$plot, size, raster)
            rendered <- c(list(raster = raster), size)
          },
          export = exported <- export_plot(command$export),
          parameters = define_params(command$parameters),
          profile = profile_res <- handle_profile(command$profile),
          format = formatted_res <- handle_format(command$format),
          renvStatus = renv_res <- handle_renv_status(command$renvStatus),
          connections = conn_res <- handle_connections(command$connections),
          diagnostics = diag_res <- handle_diagnostics(command$diagnostics),
          forget = {
            ids <- command$forget[["plots"]]
            if (!is.null(ids)) {
              count <- if (is.environment(recordings)) length(recordings) else utils::numhash(recordings)
              if (!length(ids) || length(ids) != count || base::anyDuplicated.default(ids))
                stop("Plot history changed. Check the remaining pages.")
              for (id in ids) recorded(id)
              if (is.environment(recordings)) recordings <<- new.env(parent = emptyenv()) else utils::clrhash(recordings)
              screen <<- list(size = screen$size)
              extra_raster <<- NULL
            } else forget_plot(command$forget[["plot"]])
          },
          table = {
            export_req <- command$table$export
            if (!is.null(export_req)) {
              if (!is.null(command$table$copy)) stop("Choose either export or copy.", call. = FALSE)
              path <- export_req$path
              fmt <- export_req$format
              if (!is.character(path) || length(path) != 1L || !nzchar(path))
                stop("Choose a file to export to.", call. = FALSE)
              fmt_code <- match(fmt, c("csv", "xlsx")) - 1L
              if (is.na(fmt_code)) stop("Unsupported export format. Use csv or xlsx.", call. = FALSE)
              command$table$full <- TRUE
              data_table <- window(command$table, line)
              status <- .Call(
                routines()$export_table, enc2utf8(path), as.integer(fmt_code),
                enc2utf8(data_table$title), data_table$rows,
                data_table$names, data_table$name_order, data_table$columns
              )
              if (is.character(status)) stop(status, call. = FALSE)
              exported <- list(
                path = normalizePath(path, mustWork = FALSE),
                format = fmt,
                rows = data_table$rows,
                cols = data_table$cols,
                bytes = status
              )
            } else if (!is.null(command$table$copy)) {
              exported <- window(command$table, line)
            } else {
              table <- window(command$table, line)
              if (isTRUE(command$table$full))
                table <- c(table, command$table[c("full", "sort", "down", "search", "filters")])
            }
          }
        )
        disarm()
        NULL
      },
      interrupt = function(e) {
        disarm()
        "Interrupted"
      },
      error = function(e) {
        disarm()
        conditionMessage(e)
      },
      finally = if (callbacks) .Call("r4vs_console", FALSE)
    )

    # The reply must follow even if a warning cannot be shown.
    tryCatch(show_warnings(), error = function(e) NULL)
    if (!is.null(cpu)) {
      used <- sum(unclass(base::proc.time())[1:2] - cpu)
      cpu <- if (is.finite(used) && used >= 0) round(1000 * used)
    }
    if (is.character(command) && !is.null(failure)) view <<- previous
    if (is.character(command)) {
      objects <- ls(.GlobalEnv, all.names = TRUE, sorted = FALSE)
      object_count <<- length(objects)
    }
    # Only earlier pages need IDs here. The last page travels with its raster.
    pages <- if (plot_count > before) I(paste0("p", seq.int(before + 1L, plot_count)))
    # Finish any R callbacks before the native writer borrows the display vectors.
    body <- tryCatch(
      {
        image <- NULL
        # Close the capture device even if recording fails, so later plots open a new one.
        if (!is.null(owned) && identical(owned, grDevices::dev.cur())) tryCatch(
          {
            drawing <- grDevices::recordPlot()
            # An opened device with an empty display list shows nothing.
            if (is.null(failure) && length(drawing[[1L]])) {
              rendered <- c(list(raster = capture(native = TRUE)), device_size)
              image <- retain_plot(drawing)
              # Keep the last usable size if a tiny pane prevented drawing.
              remember_pane(image, device_size, rendered$raster)
            }
          },
          finally = grDevices::dev.off(owned)
        )
        if (is.character(command)) {
          current <- inventory(objects, refresh = TRUE)
          attached <- I(.packages())
          sp <- I(search())
          loaded <- loadedNamespaces()
        }
        if (isTRUE(table$full)) {
          header <- encode(table[!names(table) %in% c("names", "name_order", "columns")])
          flush(control)
          status <- .Call(
            routines()$share, marker, object_count, header, table$rows,
            table$names, table$name_order, table$columns
          )
          # A broken pipe may contain a partial frame. Never send a second marker.
          replied <<- TRUE
          return(invisible(status > 0L))
        }
        encode(list(
          error = failure, cpuMs = cpu, plot = image, pages = pages,
          objects = if (is.character(command) && !identical(current, last_inventory)) current,
          count = object_count, wd = here(),
          attached = if (is.character(command) && !identical(attached, last_attached)) attached,
          searchPath = if (is.character(command) && !identical(sp, last_search_path)) sp,
          layers = if (is.character(command) && !identical(loaded, last_loaded)) I(tryCatch(layers(loaded), error = function(e) character())),
          packageName = package_name, breakpoints = breakpoints, packages = packages, outdated = outdated, env = env_data, importPreview = import_preview,
          profile = profile_res, formatted = formatted_res, renvStatus = renv_res, connections = conn_res, diagnostics = diag_res,
          detail = detail, help = help, reference = hint, project = project_res,
          table = table, exported = exported,
          # The size and theme R drew with, which the pane may have changed since.
          render = if (!is.null(rendered)) rendered[c("width", "height", "scale", "colors")]
        ))
      },
      error = identity
    )
    if (inherits(body, "error")) {
      if (is.character(command)) {
        view <<- previous
        last_inventory <<- NULL
      }
      problem <- if (isTRUE(table$full)) conditionMessage(body) else "R preview could not be prepared."
      if (!is.null(failure)) problem <- paste(failure, problem)
      if (is.character(command))
        problem <- paste(problem, "Code may have changed objects. Inspect before rerunning.")
      # Never serialize the offending values again. Keep creation checks fail-closed.
      body <- encode(list(
        error = problem, cpuMs = cpu, count = object_count, wd = here(), objects = if (is.character(command)) list(),
        pages = pages
      ))
      rendered <- NULL
    } else if (is.character(command)) {
      last_inventory <<- current
      last_attached <<- attached
      last_search_path <<- sp
      # Asking for the layers loads tools itself.
      last_loaded <<- loadedNamespaces()
    }
    if (!is.null(rendered)) {
      # Rust encodes the raster in place and writes it after this JSON body. It writes
      # nothing when encoding fails, so the reply below is still the only frame.
      flush(control)
      status <- tryCatch(
        .Call(
          routines()$image, marker, body, rendered$raster, rendered$width, rendered$height,
          if (is.null(rendered$colors)) white else rendered$colors
        ),
        error = function(e) 0L
      )
      if (status != 0L) {
        replied <<- TRUE
        return(invisible(status > 0L))
      }
      # Resend the Environment next time because this reply cannot carry it.
      if (is.character(command)) last_inventory <<- NULL
      body <- encode(list(
        error = "R ran, but the plot could not be encoded.", cpuMs = cpu, count = object_count, wd = here(),
        pages = pages
      ))
    }
    # A failed preview or PNG cannot publish its last page. Keep only the IDs in the reply.
    if (!is.null(image)) forget_plot(image)
    send(body)
  })

  on.exit(
    {
      if (!is.null(prof_file)) {
        utils::Rprof(NULL)
        unlink(prof_file)
      }
    },
    add = TRUE
  )
  interrupt <- tryCatch(.Call(routines()$interrupts, interactive()), error = conditionMessage)
  interruptible <- identical(interrupt, "")
  Sys.unsetenv("R4VS_INTERRUPT")
  install_rstudioapi()
  send(encode(list(
    pid = Sys.getpid(), version = as.character(getRversion()), interrupt = interrupt,
    wd = here(), home = normalizePath("~", "/", mustWork = FALSE),
    searchPath = I(search())
  )))
  repeat {
    line <- readLines(input, n = 1L)
    if (!length(line)) break
    replied <- FALSE
    done <- tryCatch(
      {
        if (interruptible && .Call(routines()$arm)) {
          send(encode(list(error = "Interrupted", count = object_count)))
        } else eval(dispatch)(jsonlite::parse_json(line), line)
      },
      interrupt = function(e) {
        disarm()
        if (!replied) send(encode(list(
          error = "Interrupted. Code may have changed objects. Inspect before rerunning.",
          count = object_count, wd = here()
        )))
        NULL
      }
    )
    disarm()
    if (identical(done, FALSE)) break
  }
}
