local(
  {
    script <- Sys.getenv("R4VS_JOB_SCRIPT", unset = "")
    results_path <- Sys.getenv("R4VS_JOB_RESULTS", unset = "")
    meta_path <- Sys.getenv("R4VS_JOB_META", unset = "")
    bundled <- Sys.getenv("R4VS_LIBRARY", unset = "")
    Sys.unsetenv(c("R4VS_JOB_SCRIPT", "R4VS_JOB_RESULTS", "R4VS_JOB_META", "R4VS_LIBRARY"))
    if (!nzchar(script)) {
      stop("Missing background job script.", call. = FALSE)
    }
    libraries <- c(.libPaths(), if (nzchar(bundled)) bundled)
    want_results <- nzchar(results_path) && nzchar(meta_path)
    if (want_results && !requireNamespace("jsonlite", lib.loc = libraries, quietly = TRUE)) {
      stop("Install jsonlite in the selected R library to capture job results.", call. = FALSE)
    }

    job_env <- new.env(parent = globalenv())
    source(
      script,
      local = job_env,
      encoding = "UTF-8",
      echo = FALSE,
      print.eval = TRUE,
      keep.source = TRUE
    )

    if (want_results) {
      skipped <- list()
      add_skip <- function(name, reason) {
        skipped[[length(skipped) + 1L]] <<- list(name = name, reason = reason)
      }

      # Serialization preserves promises, but as.list() forces them during import.
      locals <- ls(job_env, all.names = TRUE)
      globals <- setdiff(ls(.GlobalEnv, all.names = TRUE), locals)
      inspect <- requireNamespace("rlang", lib.loc = libraries, quietly = TRUE)
      for (frame in list(job_env, .GlobalEnv)) {
        local_frame <- identical(frame, job_env)
        keys <- if (local_frame) locals else globals
        if (!length(keys)) next
        if (inspect) lazy <- rlang::env_binding_are_lazy(frame, keys)
        for (nm in keys) {
          reason <- if (bindingIsActive(nm, frame)) "active binding" else if (!inspect) {
            "install rlang to inspect job bindings"
          } else if (lazy[[nm]]) "promise"
          if (!is.null(reason)) {
            add_skip(nm, reason)
            if (local_frame) rm(list = nm, envir = job_env)
          } else if (!local_frame) {
            assign(nm, get(nm, envir = frame, inherits = FALSE), envir = job_env)
          }
        }
      }

      # R's C serializer walks the entire object graph (including closures, atomic/list attributes,
      # S4 slots and internal connection pointers) without forcing delayedAssign() promises.
      reject <- function(x) {
        kind <- typeof(x)
        if (kind == "externalptr" || kind == "weakref") {
          stop(kind, call. = FALSE)
        }
        if (is.environment(x) && !identical(x, job_env)) {
          for (nm in ls(x, all.names = TRUE)) {
            if (bindingIsActive(nm, x)) {
              stop("active binding", call. = FALSE)
            }
          }
        }
        NULL
      }

      if (length(ls(job_env, all.names = TRUE)) > 0L) {
        ok <- tryCatch(
          {
            saveRDS(job_env, file = results_path, compress = FALSE, refhook = reject)
            TRUE
          },
          error = function(e) FALSE
        )
        if (!ok) {
          unlink(results_path)
          item_reject <- function(x) {
            if (identical(x, job_env)) {
              return("job_env")
            }
            reject(x)
          }
          for (nm in ls(job_env, all.names = TRUE)) {
            # substitute() reads values and unevaluated promise expressions without forcing promises.
            val <- do.call(substitute, list(as.name(nm), job_env))
            reason <- if (missing(val)) {
              NULL
            } else if (inherits(val, "connection")) {
              "connection"
            } else {
              tryCatch(
                {
                  serialize(val, NULL, refhook = item_reject)
                  NULL
                },
                error = function(e) conditionMessage(e)
              )
            }
            if (!is.null(reason)) {
              rm(list = nm, envir = job_env)
              add_skip(nm, reason)
            }
          }
          if (length(ls(job_env, all.names = TRUE)) > 0L) {
            saveRDS(job_env, file = results_path, compress = FALSE, refhook = reject)
          }
        }
      }

      saved <- ls(job_env, all.names = TRUE)
      json <- jsonlite::toJSON(
        list(saved = I(saved), skipped = skipped),
        auto_unbox = TRUE
      )
      con <- file(meta_path, open = "wb")
      on.exit(close(con), add = TRUE)
      writeLines(enc2utf8(as.character(json)), con, useBytes = TRUE)
    }
    invisible()
  },
  envir = new.env(parent = baseenv())
)
