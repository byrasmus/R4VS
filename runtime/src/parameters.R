# Lists what the report declares under params for the form that asks for them. Default values
# written as code are named and never run.
local({
  bundled <- Sys.getenv("R4VS_LIBRARY")
  Sys.unsetenv("R4VS_LIBRARY")
  libraries <- c(.libPaths(), if (nzchar(bundled)) bundled)
  if (!requireNamespace("knitr", quietly = TRUE)) stop("Install knitr in the selected R library.", call. = FALSE)
  if (!requireNamespace("jsonlite", lib.loc = libraries, quietly = TRUE))
    stop("Install jsonlite in the selected R library.", call. = FALSE)
  input <- file("stdin", "r")
  doc <- tryCatch(readLines(input, encoding = "UTF-8", warn = FALSE), finally = close(input))
  declared <- knitr::knit_params(doc, evaluate = FALSE)
  # Code can also stand in a limit, a label or a choice. The form leaves those out.
  single <- function(x) if (is.atomic(x) && length(x) == 1 && !is.na(x)) x
  plain <- function(x) is.null(x) || is.atomic(x) || (is.list(x) && all(vapply(x, function(one) !is.null(single(one)), NA)))
  fields <- lapply(unname(declared), function(param) {
    code <- param$expr
    value <- if (is.null(code)) param$value
    # The same controls as rmarkdown chooses, without starting its Shiny app.
    kind <- single(param$input)
    low <- single(param$min)
    high <- single(param$max)
    if (is.null(kind)) {
      kind <- if (!is.null(param$choices)) {
        "select"
      } else if (!is.null(code)) {
        # The class is unknown until the code runs, but these always give a date.
        if (is.character(code) && grepl("^\\s*(Sys\\.Date|as\\.Date)\\(", code)) "date" else "text"
      } else if (is.numeric(value)) {
        if (is.null(low) || is.null(high)) "numeric" else "slider"
      } else {
        switch(class(value)[[1]],
          logical = "checkbox",
          character = "text",
          "none"
        )
      }
    }
    # Only R can tell what the code gives, so the user writes what replaces it.
    if (!is.null(code) && !kind %in% c("password", "select", "radio", "date", "file")) kind <- "text"
    if (kind == "slider" && (is.null(low) || is.null(high))) kind <- "numeric"
    if (length(value) > 1 && !isTRUE(param$multiple)) kind <- "none"
    choices <- param$choices
    if (!plain(value) || !plain(choices)) kind <- "none"
    if (kind == "none") value <- choices <- NULL
    labels <- if (is.null(names(choices))) choices else names(choices)
    list(
      name = param$name,
      label = if (is.character(param$label)) c(single(param$label), param$name)[[1]] else param$name,
      input = kind,
      value = unname(value),
      code = if (is.list(code)) {
        if (length(names(code))) names(code)[[1]]
      } else code,
      multiple = isTRUE(param$multiple),
      choices = unname(Map(function(label, value) list(label = as.character(label), value = value), labels, choices)),
      min = low,
      max = high,
      step = single(param$step)
    )
  })
  cat(enc2utf8(as.character(jsonlite::toJSON(fields, auto_unbox = TRUE, null = "null", na = "null", digits = NA))))
})
