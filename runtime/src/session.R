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
  object_count <- 0L
  last_inventory <- last_attached <- NULL
  # Display lists of shown plots by session plot ID. They stay in R memory so Plots,
  # Zoom and Export replay them at any size without files.
  # Environment keys become permanent R symbols, even after a page is removed.
  # Older R installations without mutable hash tables still need plot replay.
  recordings <- if ("hashtab" %in% getNamespaceExports("utils")) utils::hashtab() else new.env(parent = emptyenv())
  plot_count <- 0L
  # Retain only the latest transparent pane raster. A theme change can paint
  # these same pixels without running the plot's display list again.
  screen <- list(size = list(width = 672L, height = 504L, scale = 1, colors = NULL))
  remember_pane <- function(id, size, raster) {
    screen <<- if (is.null(size$colors)) list(size = size) else list(size = size, id = id, raster = raster)
  }
  forget_plot <- function(name) {
    if (is.environment(recordings)) {
      if (!is.null(recordings[[name]])) rm(list = name, envir = recordings)
    } else utils::remhash(recordings, name)
    if (identical(name, screen$id)) screen <<- list(size = screen$size)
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
    path <- request$path
    if (!is.character(path) || length(path) != 1L || !nzchar(path)) stop("Choose a file to export to.")
    # Raster files get exactly width × height pixels. Vector files keep the same layout in inches.
    inches <- c(width, height) / res
    format <- request$format
    if (format %in% c("png", "jpeg", "tiff")) agg(paste("export", toupper(format)))
    # The recording carries a transparent page, so each device paints white under it. Only pdf()
    # cannot. Without cairo a PDF keeps R's default transparent page, which viewers show as white.
    cairo <- capabilities("cairo")
    if (format == "svg" && !cairo) stop("SVG export needs an R build with cairo support.")
    replay(function() switch(format,
      png = ragg::agg_png(path, width, height, units = "px", res = res, background = "white"),
      jpeg = ragg::agg_jpeg(path, width, height, units = "px", res = res, quality = 95),
      tiff = ragg::agg_tiff(path, width, height, units = "px", res = res, background = "white"),
      svg = grDevices::svg(path, inches[1], inches[2]),
      pdf = if (cairo) grDevices::cairo_pdf(path, inches[1], inches[2], bg = "white")
      else grDevices::pdf(path, inches[1], inches[2]),
      stop("Unsupported image format.")
    ), plot)
    list(path = normalizePath(path), bytes = file.size(path))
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

  inventory <- function(keys, frame = .GlobalEnv, paused = FALSE) {
    kind <- rep("object", length(keys))
    rows <- cols <- sizes <- rep(NA_integer_, length(keys))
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
        value <- get(keys[i], frame, inherits = FALSE)
        kind[i] <- typeof(value)
        if (isS4(value)) next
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
        else if (inherits(value, "glm")) kind[i] <- "glm"
        else if (inherits(value, "lm")) kind[i] <- "lm"
        # RStudio shows a list as `List of 5`.
        if (kind[i] == "list") sizes[i] <- length(value)
      }
    }
    data.frame(name = keys, kind, rows, cols, preview, sample, length = sizes, stringsAsFactors = FALSE)
  }

  unavailable <- new.env(parent = emptyenv())
  debug_scope <- function(frame, frames, calls, source_line, parsed, index) {
    if (!inspect) return("null")
    tryCatch(
      {
        root <- match(TRUE, vapply(frames, identical, logical(1), .GlobalEnv))
        top <- length(frames) - 1L
        if (is.na(root) || top < root) return("null")
        indices <- if (top == root) root else seq.int(top, root + 1L)
        if (frame < 1L || frame > length(indices)) return("null")
        file <- attr(parsed, "srcfile", exact = TRUE)
        stack <- lapply(indices, function(i) {
          call <- calls[[i]]
          head <- .subset2(call, 1L)
          name <- if (i == root) ".GlobalEnv" else if (is.symbol(head) && !is.object(head)) as.character(head) else "<call>"
          ref <- attr(call, "srcref", exact = TRUE)
          line <- NULL
          if (is.null(source_line)) {
            if (is.integer(ref) && length(unclass(ref))) line <- .subset2(ref, 1L)
          } else if (i > root) {
            # eval() drops the top-level call's reference. Only the exact
            # expression currently being evaluated can borrow its parse entry.
            direct <- i == root + 1L && identical(call, parsed[[index]])
            if (direct) ref <- attr(parsed, "srcref", exact = TRUE)[[index]]
            # A previously defined function can carry a different <text> file.
            # Fields 7 and 8 give physical lines even after a #line directive.
            # Nested references can span the whole enclosing assignment.
            if ((direct || (is.environment(file) && identical(attr(ref, "srcfile", exact = TRUE), file))) &&
              is.integer(ref) && length(unclass(ref)) >= 8L &&
              (direct || identical(.subset2(ref, 7L), .subset2(ref, 8L))))
              line <- source_line - 1 + .subset2(ref, 7L)
          }
          list(name = name, line = if (isTRUE(line > 0L)) line)
        })
        env <- frames[[indices[[frame]]]]
        objects <- inventory(ls(env, all.names = TRUE, sorted = FALSE), env, paused = TRUE)
        enc2utf8(encode(list(frames = stack, frame = frame, objects = objects[c("name", "kind", "sample")])))
      },
      error = function(e) "null"
    )
  }

  object_detail <- function(request) {
    key <- request$name
    if (!inspect || !exists(key, .GlobalEnv, inherits = FALSE) ||
      rlang::env_binding_are_active(.GlobalEnv, key) || rlang::env_binding_are_lazy(.GlobalEnv, key))
      stop("This binding cannot be inspected safely.")
    x <- get(key, .GlobalEnv, inherits = FALSE)
    labels <- attr(x, "names", exact = TRUE)
    if (isS4(x) || !typeof(x) %in% c("list", atomic_types)) stop("No safe preview for this type.")
    if (is.object(x) && typeof(x) != "list") stop("No safe preview for this class.")
    total <- if (is.object(x)) length(labels) else length(x)
    limit <- if (is.null(request$limit)) total else request$limit
    fields <- lapply(seq_len(min(total, limit)), function(i) {
      value <- .subset2(x, i)
      named <- length(labels) >= i && !is.na(labels[i]) && nzchar(labels[i])
      label <- if (named) labels[i] else paste0("[[", i, "]]")
      type <- if (is.object(value)) class(value)[1L] else typeof(value)
      list(
        name = clean(label), kind = clean(type),
        preview = clean(sample_text(value, if (!is.null(request$limit)) 10L))
      )
    })
    list(total = total, fields = fields)
  }

  installed <- function() {
    found <- utils::installed.packages(fields = "Title")[, c("Package", "Version", "Title"), drop = FALSE]
    found <- found[!duplicated(found[, "Package"]), , drop = FALSE]
    data.frame(
      name = found[, "Package"], version = found[, "Version"],
      title = gsub("[[:space:]]+", " ", found[, "Title"]), row.names = NULL
    )
  }

  # Installed documentation only. Never resolve bindings or run dynamic help.
  reference <- function(package, topic) {
    if (!grepl("^[A-Za-z][A-Za-z0-9.]*$", package) ||
      !grepl("^[[:alnum:]_.]*$", topic)) stop("Invalid reference name.")
    home <- if (isNamespaceLoaded(package)) getNamespaceInfo(package, "path") else
      find.package(package, lib.loc = .libPaths())
    meta <- readRDS(file.path(home, "Meta", "Rd.rds"))
    version <- readRDS(file.path(home, "Meta", "package.rds"))$DESCRIPTION[["Version"]]
    if (!nzchar(topic)) {
      ns <- readRDS(file.path(home, "Meta", "nsInfo.rds"))
      aliases <- unlist(meta$Aliases, use.names = FALSE)
      exports <- ns$exports
      for (pattern in ns$exportPatterns) exports <- c(exports, grep(pattern, aliases, value = TRUE))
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
      usage = paste(unlist(section(page, "\\usage"), use.names = FALSE), collapse = ""),
      docs = lapply(names(docs), function(name) c(name, docs[[name]]))
    )
  }

  help_index <- function(package) {
    topics <- readRDS(system.file("Meta", "Rd.rds", package = package, mustWork = TRUE))
    html <- function(text) gsub("<", "&lt;", gsub("&", "&amp;", text, fixed = TRUE), fixed = TRUE)
    rows <- sprintf(
      '<tr><td><a href="../../%s/help/%s">%s</a></td><td>%s</td></tr>', package,
      vapply(topics$Name, utils::URLencode, "", reserved = TRUE), html(topics$Name), html(topics$Title)
    )
    list(
      topic = "", package = package,
      html = paste(c("<h2>", package, "</h2><table>", rows, "</table>"), collapse = "\n")
    )
  }

  help_page <- function(topic, files) {
    if (!length(files)) return(list(topic = topic))
    homes <- dirname(dirname(files))
    package <- basename(homes[1L])
    key <- basename(files[1L])
    page <- new.env() # One entry. Rd_db reads the whole package and omits some platform pages.
    lazyLoad(file.path(homes[1L], "help", package), page, function(name) name == key)
    out <- tempfile(fileext = ".html")
    on.exit(unlink(out))
    tools::Rd2HTML(page[[key]], out, package = package, dynamic = TRUE)
    others <- unique(basename(homes[-1L]))
    also <- sprintf(
      '<p>Also in <a href="../../%s/help/%s">%s</a></p>', others,
      utils::URLencode(topic, reserved = TRUE), others
    )
    list(
      topic = topic, package = package,
      html = paste(c(also, readLines(out, encoding = "UTF-8")), collapse = "\n")
    )
  }

  find_help <- function(topic, package) {
    if (!nzchar(topic)) return(help_index(package))
    files <- as.character(utils::help(topic, (package)))
    if (!length(files)) files <- as.character(utils::help(topic, try.all.packages = TRUE))
    help_page(topic, files)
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
    view <<- list(
      name = if (named) as.character(expr), data = if (!named) as.data.frame(x),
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
    data <- as.data.frame(get(view$name, .GlobalEnv, inherits = FALSE))
    if (!bindingIsActive(view$name, .GlobalEnv)) view$data <<- data
    data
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

  # Prepare only the columns the query reads. Ordinary numeric vectors stay intact.
  column <- function(col, data, native_sort) {
    if (col >= length(data)) stop("Column ", col + 1L, " no longer exists.", call. = FALSE)
    values <- .subset2(data, col + 1L)
    layout <- if (is.factor(values)) "factor" else shape(values)
    if (layout == "text" && identical(col, native_sort)) {
      # For an unmapped Windows locale let this session order the dictionary.
      values <- factor(if (is.character(values)) values else display(values))
      layout <- "factor"
    }
    labels <- clock <- NULL
    if (layout == "factor") labels <- enc2utf8(levels(values))
    else if (layout == "text") values <- enc2utf8(if (is.character(values)) values else display(values))
    else if (layout == "time") clock <- as.double(values) + as.POSIXlt(values)$gmtoff
    else if (is.object(values) && layout == "number") values <- as.double(values)
    kind <- match(layout, c("number", "date", "time", "text", "factor"))
    list(as.integer(col), kind, clean(names(data)[col + 1L]), values, labels, clock)
  }

  # LC_COLLATE can change independently of the Windows user profile.
  language <- function() {
    set <- sub("[.@].*", "", Sys.getlocale("LC_COLLATE"))
    if (set %in% c("C", "POSIX")) return("")
    if (.Platform$OS.type != "windows") return(gsub("_", "-", set, fixed = TRUE))
    if (grepl("^[a-z]{2,3}(-[A-Za-z0-9]+)*$", set)) return(set)
    switch(set,
      Danish_Denmark = "da-DK",
      "English_United States" = "en-US",
      NULL
    )
  }

  native <- cache <- NULL
  routines <- function() {
    if (is.null(native)) {
      dll <- dyn.load(library_path)
      native <<- getDLLRegisteredRoutines(dll)$.Call
    }
    native
  }
  window <- function(request, line) {
    reading_view <<- TRUE
    on.exit(reading_view <<- FALSE)
    full <- isTRUE(request$full)
    active <- !is.null(view$name) && bindingIsActive(view$name, .GlobalEnv)
    if (full && active) stop("Cannot verify an active binding. View a stable snapshot first.")
    if (full && is.null(view$data)) stop("Refresh the table before sharing all rows.")
    data <- viewed()
    total <- .row_names_info(data, 2L)
    row <- request$row
    col <- request$col
    if (full && (row != 0L || col != 0L)) stop("Full table requires the first row and column.")
    request$row <- request$col <- NULL
    if (is.null(request$facet)) request$full <- NULL
    selected <- unique(c(request$sort, request$facet, unlist(lapply(request$filters, `[[`, "col"))))
    if (nzchar(request$search)) selected <- seq_along(data) - 1L
    if (!length(selected) && !nzchar(request$search)) return(cells(row, col, data = data, full = full))
    if (active || !identical(request, cache$request) || !identical(total, cache$total)) {
      cache <<- NULL
      locale <- language()
      columns <- lapply(selected, column, data = data, native_sort = if (is.null(locale)) request$sort)
      slot <- if (is.null(request$facet)) 0L else match(request$facet, selected)
      result <- .Call(routines()$query, line, if (is.null(locale)) "" else locale, columns, total, slot)
      if (is.integer(result))
        stop(simpleError(paste0("R sent column ", columns[[result]][[3L]], " incomplete.")))
      if (is.character(result)) stop(simpleError(result))
      facet <- if (slot) list(
        col = request$facet, missing = result[[3L]], distinct = result[[4L]],
        values = result[[5L]], bins = lapply(result[[6L]], function(b)
          list(count = b[1L], min = b[2L], max = b[3L]))
      )
      cache <<- list(request = request, total = total, order = result[[1L]], count = result[[2L]], facet = facet)
    }
    shown <- if (full) cache$order else
      cache$order[row + seq_len(min(100L, max(0, cache$count - row)))]
    cells(row, col, shown, data = data, count = cache$count, facet = cache$facet, full = full)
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
    if (!automatic && !natural) labels <- labels[selected]
    list(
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
    # yaml only warns when a default written as code fails, and gives the code itself as the value.
    declared <- withCallingHandlers(
      knitr::knit_params(strsplit(front, "\n", fixed = TRUE)[[1L]]),
      warning = function(w) {
        if (startsWith(conditionMessage(w), "an error occurred when handling type"))
          stop("A default value written as code failed.", call. = FALSE)
      }
    )
    if (!length(declared)) return(invisible())
    values <- lapply(declared, function(param) param$value)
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

  # Instantiate this fixed dispatcher once per request. Reusing the closure can make R
  # compile every branch on the second request, even for a single plot redraw.
  dispatch <- quote(function(command, line) {
    pane <- if (is.list(command)) command[["pane"]]
    source_line <- if (is.list(command)) command[["sourceLine"]]
    source <- !is.null(source_line)
    console <- source || (is.list(command) && !is.null(command$console))
    if (console) command <- if (source) command$source else command$console
    else if (!is.null(pane)) command <- command$code
    if (is.character(command)) {
      parsed <- tryCatch(
        if (source) parse(text = command, keep.source = TRUE) else parse(text = command),
        error = identity
      )
      if (console) {
        # A missing native parser must not publish the draft as a command.
        more <- if (source || !inherits(parsed, "error")) FALSE else
          tryCatch(suppressWarnings(.Call(routines()$incomplete, command)), error = function(e) NULL)
        send(encode(more), final = !identical(more, FALSE))
        if (is.null(more) || more) return(invisible())
      }
    }
    packages <- detail <- rendered <- exported <- hint <- NULL
    help <- NULL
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
            debug_scope(frame, frames, calls, source_line, parsed, index)
          })
          withCallingHandlers(
            for (index in seq_along(parsed)) {
              expr <- parsed[[index]]
              listen()
              value <- withVisible(eval(expr, .GlobalEnv))
              if (value$visible) {
                if (inherits(value$value, "help_files_with_topic") && length(value$value))
                  help <- help_page(attr(value$value, "topic"), as.character(value$value))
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
          reference = hint <- reference(command$reference$package, command$reference$topic),
          object = detail <- object_detail(command$object),
          help = help <- find_help(command$help$topic, command$help$package),
          render = {
            request <- command$render
            plot <- recorded(request$plot)
            size <- plot_size(request)
            same_pane <- isTRUE(request$pane) && !is.null(size$colors) && identical(request$plot, screen$id) &&
              size$width == screen$size$width && size$height == screen$size$height && size$scale == screen$size$scale
            raster <- if (same_pane) screen$raster else replay(
              function() capture_device(size$width, size$height, size$scale, !is.null(size$colors)), plot,
              function(capture) capture(native = TRUE)
            )
            if (isTRUE(request$pane)) remember_pane(request$plot, size, raster)
            rendered <- c(list(raster = raster), size)
          },
          export = exported <- export_plot(command$export),
          parameters = define_params(command$parameters),
          forget = {
            ids <- command$forget[["plots"]]
            if (!is.null(ids)) {
              count <- if (is.environment(recordings)) length(recordings) else utils::numhash(recordings)
              if (!length(ids) || length(ids) != count || base::anyDuplicated.default(ids))
                stop("Plot history changed. Check the remaining pages.")
              for (id in ids) recorded(id)
              if (is.environment(recordings)) recordings <<- new.env(parent = emptyenv()) else utils::clrhash(recordings)
              screen <<- list(size = screen$size)
            } else forget_plot(command$forget[["plot"]])
          },
          table = {
            table <- window(command$table, line)
            if (isTRUE(command$table$full))
              table <- c(table, command$table[c("full", "sort", "down", "search", "filters")])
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
          current <- inventory(objects)
          attached <- I(.packages())
        }
        if (isTRUE(table$full)) {
          header <- encode(table[!names(table) %in% c("names", "columns")])
          flush(control)
          status <- .Call(routines()$share, marker, object_count, header, table$rows, table$names, table$columns)
          # A broken pipe may contain a partial frame. Never send a second marker.
          return(invisible(status > 0L))
        }
        encode(list(
          error = failure, cpuMs = cpu, plot = image, pages = pages,
          objects = if (is.character(command) && !identical(current, last_inventory)) current,
          count = object_count, wd = here(),
          attached = if (is.character(command) && !identical(attached, last_attached)) attached,
          packages = packages, detail = detail, help = help, reference = hint,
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

  interrupt <- tryCatch(.Call(routines()$interrupts, interactive()), error = conditionMessage)
  interruptible <- identical(interrupt, "")
  Sys.unsetenv("R4VS_INTERRUPT")
  send(encode(list(
    pid = Sys.getpid(), version = R.version.string, interrupt = interrupt,
    wd = here(), home = normalizePath("~", "/", mustWork = FALSE)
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
