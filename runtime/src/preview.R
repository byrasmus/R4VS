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
      # The report's own parameters, as render() gives them to the code.
      # r4vs_report already isolated the YAML front matter into front.yml before marking chunks.
      declared <- if (file.exists("front.yml")) {
        knitr::knit_params(readLines("front.yml", encoding = "UTF-8", warn = FALSE))
      }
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
