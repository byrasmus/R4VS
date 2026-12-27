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
# The words and operators of the workbench lexer, from R itself. ?Reserved lists the words.
codes <- function(node) {
  if (identical(tag(node), "\\code")) rd_text(node) else if (is.list(node)) unlist(lapply(node, codes))
}
pages <- new.env(parent = emptyenv())
invisible(lazyLoad(file.path(.Library, "base", "help", "base"), pages))
words <- Filter(nzchar, unique(codes(pages$Reserved)))
# Source knows the dots as a pattern, because R documents ..1 and so on without an end.
stopifnot(c("...", "..1", "..2") %in% words)
words <- words[make.names(words) != words]
# The width of each token, or NULL if R cannot parse the code.
tokens <- function(code) {
  tryCatch(
    {
      expr <- parse(text = code, keep.source = TRUE)
      if (length(expr) != 1L) return(NULL)
      data <- utils::getParseData(expr)
      with(data[data$terminal, ], as.integer(col2 - col1 + 1L))
    },
    error = function(e) NULL
  )
}
# No documentation lists every operator, so let the parser try all ASCII punctuation alone and in
# pairs, and then the signs it accepts in threes. The lexer reads %any% itself, as R allows any name.
reads <- function(signs, before, after, rest) {
  vapply(signs, function(sign) {
    identical(tokens(paste0(before, sign, after)), as.integer(c(if (nzchar(before)) 1L, nchar(sign), rest)))
  }, NA)
}
binary <- function(signs) reads(signs, "x", "g()", rep(1L, 3L))
prefix <- function(signs) reads(signs, "", "g()", rep(1L, 3L)) | reads(signs, "", "(x)x", rep(1L, 4L))
join <- function(a, b) as.vector(outer(a, b, paste0))
known <- function(signs) signs[binary(signs) | prefix(signs)]
ascii <- strsplit(rawToChar(as.raw(33:126)), "")[[1L]]
ascii <- grep("[[:punct:]]", ascii, value = TRUE)
short <- known(c(join(ascii, ascii), ascii))
signs <- unique(unlist(strsplit(short, "")))
operators <- Filter(function(sign) !startsWith(sign, "%"), c(known(join(join(signs, signs), signs)), short))
infix <- operators[!prefix(operators)]
unary <- operators[!binary(operators)]
# R normalizes both assignment directions to the same call head.
enclosing <- Filter(function(sign) {
  expr <- parse(text = paste0("x", sign, "g()"))[[1L]]
  is.call(expr) && identical(expr[[1L]], quote(x <<- 1)[[1L]])
}, setdiff(operators, unary))
# Nothing has to follow these in a call, as in f(x =).
optional <- Filter(function(sign) !is.null(tokens(paste0("f(x ", sign, ")"))), operators)
# Source marks an infix operator after another operator.
for (first in c(operators, "%any%")) for (second in c(infix, "%any%"))
  if (!is.null(tokens(paste("x", first, second, "y")))) stop("R accepts ", first, " ", second)
for (line in list(words, Filter(function(word) is.null(tokens(word)), words), operators, infix, unary, optional, enclosing))
  cat(paste(line, collapse = "\t"), "\n", sep = "")
# The short names str() gives the atomic types, for both the type and the class of a value.
atomic <- c("logical", "integer", "double", "complex", "character", "raw")
short <- vapply(atomic, function(type) sub("\\(0\\).*", "", trimws(utils::capture.output(utils::str(vector(type, 0L))))), "")
stopifnot(grepl("^[a-z]+$", short))
cat(paste(c(rbind(c(atomic, class(double())), c(short, short[["double"]]))), collapse = "\t"), "\n", sep = "")
# Several functions share a help page, so render its arguments once.
described <- new.env(parent = emptyenv())
for (package in c("base", "utils", "stats", "graphics", "grDevices", "methods")) {
  ns <- loadNamespace(package, lib.loc = .Library)
  exported <- getNamespaceExports(ns)
  meta <- readRDS(file.path(.Library, package, "Meta", "Rd.rds"))
  aliases <- unlist(meta$Aliases, use.names = FALSE)
  topics <- rep(seq_len(nrow(meta)), lengths(meta$Aliases))
  pages <- new.env(parent = emptyenv())
  lazyLoad(file.path(.Library, package, "help", package), pages)
  for (name in exported[make.names(exported) == exported]) {
    f <- getExportedValue(package, name)
    if (!is.function(f)) next
    sig <- if (is.primitive(f)) args(f) else f
    # Exported primitives with NULL args() (such as return) accept arguments in C directly.
    declared <- if (is.null(sig)) "..." else signature(sig)
    extra <- character()
    if (!is.null(sig) && "..." %in% declared && !isS4(f)) {
      method <- utils::getS3method(name, "default", optional = TRUE, envir = ns)
      if (is.function(method)) extra <- setdiff(names(formals(method)), names(formals(sig)))
    }
    id <- topics[match(name, aliases)]
    key <- if (!is.na(id)) sub("\\.Rd$", "", meta$File[id])
    page <- if (!is.na(id)) pages[[key]]
    title <- if (is.na(id)) "" else meta$Title[id]
    shared <- paste(package, id)
    if (is.null(described[[shared]])) described[[shared]] <- arguments(page)
    docs <- described[[shared]]
    fields <- c(package, name, title, example(page, name), length(declared), declared, length(extra), extra)
    for (key in names(docs)) fields <- c(fields, key, docs[[key]])
    cat(enc2utf8(paste(gsub("[\t\r\n]", " ", fields), collapse = "\t")), "\n", sep = "")
  }
}
