# Explicit document build, separate from the interactive console. Read only the
# approved revision from the private pipe. Put intermediate figures in scratch.
local({
  if (!requireNamespace("knitr", quietly = TRUE)) stop("Install knitr in the selected R library.")
  input <- file("stdin", "r")
  doc <- tryCatch(readLines(input, encoding = "UTF-8", warn = FALSE), finally = close(input))
  knitr::opts_knit$set(root.dir = Sys.getenv("R4VS_DOCUMENT_DIR"), upload.fun = knitr::image_uri)
  knitr::opts_chunk$set(error = FALSE, cache = FALSE, dev = "png", fig.path = "figures/")
  sink(stderr())
  out <- tryCatch(
    {
      envir <- new.env(parent = globalenv())
      # The report's own parameters, as render() gives them to the code. Only
      # blank lines and R4VS's marker can stand before the front matter.
      front <- which(!trimws(doc) %in% c("", Sys.getenv("R4VS_MARKER")))[1]
      declared <- if (!is.na(front)) knitr::knit_params(doc[front:length(doc)])
      if (length(declared)) {
        assign("params", lapply(declared, function(param) param$value), envir = envir)
        lockBinding("params", envir)
      }
      knitr::knit(text = doc, quiet = TRUE, envir = envir)
    },
    finally = sink()
  )
  cat(enc2utf8(out), sep = "\n")
})
