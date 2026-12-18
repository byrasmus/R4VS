# Explicit document build, separate from the interactive console. Read only the
# approved revision from the private pipe. Put intermediate figures in scratch.
local({
  if (!requireNamespace("knitr", quietly = TRUE)) stop("Install knitr in the selected R library.")
  input <- file("stdin", "r")
  doc <- tryCatch(readLines(input, encoding = "UTF-8", warn = FALSE), finally = close(input))
  knitr::opts_knit$set(root.dir = Sys.getenv("R4VS_DOCUMENT_DIR"), upload.fun = knitr::image_uri)
  knitr::opts_chunk$set(error = FALSE, cache = FALSE, dev = "png", fig.path = "figures/")
  sink(stderr())
  out <- tryCatch(knitr::knit(text = doc, quiet = TRUE, envir = new.env(parent = globalenv())),
                  finally = sink())
  cat(enc2utf8(out), sep = "\n")
})
