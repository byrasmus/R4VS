plain <- function(nodes) {
  text <- paste(unlist(nodes, use.names = FALSE), collapse = "")
  trimws(gsub("[[:space:]]+", " ", text))
}
tag <- function(node) attr(node, "Rd_tag")
section <- function(page, name) {
  for (part in page) if (identical(tag(part), name)) return(part)
  list()
}
arguments <- function(page) {
  descriptions <- list()
  for (item in section(page, "\\arguments")) {
    if (!identical(tag(item), "\\item") || length(item) != 2L) next
    labels <- strsplit(plain(item[[1L]]), ",", fixed = TRUE)[[1L]]
    for (label in trimws(labels)) descriptions[[label]] <- plain(item[[2L]])
  }
  descriptions
}
example <- function(page, name) {
  fallback <- ""
  # Only an intact single-line call. Never evaluate examples or dynamic Rd.
  for (line in section(page, "\\examples")) {
    if (!identical(tag(line), "RCODE")) next
    for (code in strsplit(line, "\n", fixed = TRUE)[[1L]]) {
      code <- trimws(code)
      if (!startsWith(code, paste0(name, "("))) next
      expr <- tryCatch(parse(text = code, keep.source = FALSE), error = function(e) NULL)
      if (length(expr) == 1L && is.call(expr[[1L]]) && identical(expr[[1L]][[1L]], as.name(name))) {
        fallback <- deparse1(expr[[1L]])
        if (length(expr[[1L]]) > 1L) return(fallback)
      }
    }
  }
  fallback
}
