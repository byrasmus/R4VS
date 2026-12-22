# Writes the saved report as a file beside it, like RStudio's Knit. The private pipe
# carries the document path and the output format.
local({
  if (!requireNamespace("rmarkdown", quietly = TRUE)) stop("Install rmarkdown in the selected R library.")
  input <- file("stdin", "r")
  job <- tryCatch(readLines(input, encoding = "UTF-8", warn = FALSE), finally = close(input))
  # A chunk's child processes can write to stdout, so the path goes to a file in scratch.
  result <- file.path(getwd(), "knitted")
  # Like RStudio, from the document's folder. rmarkdown writes there when the name has spaces.
  setwd(dirname(job[[1]]))
  sink(stderr())
  out <- tryCatch(
    rmarkdown::render(basename(job[[1]]), job[[2]],
      encoding = "UTF-8", quiet = TRUE, envir = new.env(parent = globalenv())
    ),
    finally = sink()
  )
  writeLines(enc2utf8(normalizePath(out)), result, useBytes = TRUE)
})
