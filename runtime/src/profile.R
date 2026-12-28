# Profiling helper embedded into the R session's private environment.
# Keeps prof_file and prof_interval scoped inside the closure returned by make_profiler().
make_profiler <- function(clean) {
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
      cleanup()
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

  cleanup <- function() {
    if (!is.null(prof_file)) {
      utils::Rprof(NULL)
      unlink(prof_file)
      prof_file <<- NULL
    }
  }

  list(handle = handle_profile, cleanup = cleanup)
}
