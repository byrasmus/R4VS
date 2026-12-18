# Build only. Read the R distribution, never a project, user library or live workspace.
.libPaths(.Library, include.site = FALSE)
source("../runtime/src/reference.R", local = TRUE)
signature <- function(f) {
  parameters <- formals(f)
  if (is.null(parameters)) return(character())
  values <- vapply(as.list(parameters), function(x) paste(deparse(x), collapse = " "), "")
  ifelse(nzchar(values), paste(names(parameters), values, sep = " = "), names(parameters))
}
cat(as.character(getRversion()), "\n", sep = "")
for (package in c("base", "utils", "stats", "graphics", "grDevices", "methods")) {
  ns <- loadNamespace(package, lib.loc = .Library)
  exported <- getNamespaceExports(ns)
  meta <- readRDS(file.path(.Library, package, "Meta", "Rd.rds"))
  aliases <- unlist(meta$Aliases, use.names = FALSE)
  topics <- rep(seq_len(nrow(meta)), lengths(meta$Aliases))
  pages <- new.env(parent = emptyenv())
  lazyLoad(file.path(.Library, package, "help", package), pages)
  for (name in exported[grepl("^[A-Za-z][A-Za-z0-9._]*$", exported)]) {
    f <- getExportedValue(package, name)
    if (!is.function(f)) next
    if (is.primitive(f)) f <- args(f)
    if (is.null(f)) next
    declared <- signature(f)
    extra <- character()
    if ("..." %in% declared && !isS4(f)) {
      method <- utils::getS3method(name, "default", optional = TRUE, envir = ns)
      if (is.function(method)) extra <- setdiff(names(formals(method)), names(formals(f)))
    }
    id <- topics[match(name, aliases)]
    page <- if (!is.na(id)) pages[[sub("\\.Rd$", "", meta$File[id])]]
    title <- if (is.na(id)) "" else meta$Title[id]
    docs <- arguments(page)
    fields <- c(package, name, title, example(page, name), length(declared), declared, length(extra), extra)
    for (key in names(docs)) fields <- c(fields, key, docs[[key]])
    cat(enc2utf8(paste(gsub("[\t\r\n]", " ", fields), collapse = "\t")), "\n", sep = "")
  }
}
