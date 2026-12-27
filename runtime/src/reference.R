tag <- function(node) attr(node, "Rd_tag")
# Installed help as R writes it. Without stages, code in a help page never runs.
rd_text <- function(node) {
  con <- textConnection(NULL, "w", encoding = "UTF-8")
  on.exit(close(con))
  tools::Rd2txt(
    if (is.null(tag(node))) node else list(node),
    out = con, fragment = TRUE, stages = NULL, outputEncoding = "UTF-8",
    options = list(width = 10000L, code_quote = FALSE, underline_titles = FALSE)
  )
  paste(textConnectionValue(con), collapse = "\n")
}
plain <- function(nodes) {
  trimws(gsub("[[:space:]]+", " ", rd_text(nodes)))
}
section <- function(page, name) {
  for (part in page) if (identical(tag(part), name)) return(part)
  list()
}
arguments <- function(page) {
  descriptions <- list()
  for (item in section(page, "\\arguments")) {
    if (!identical(tag(item), "\\item") || length(item) != 2L) next
    labels <- strsplit(plain(item[[1L]]), ",", fixed = TRUE)[[1L]]
    for (label in trimws(labels)) if (nzchar(label)) descriptions[[label]] <- plain(item[[2L]])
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
