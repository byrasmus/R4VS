# The test connection owns an empty sums table in a disposable database.
function(con) {
  file <- dbGetInfo(con)$dbname
  holder <- dbConnect(SQLite(), file)
  on.exit(dbDisconnect(holder))
  dbBegin(holder)
  on.exit(dbRollback(holder), add = TRUE, after = FALSE)
  dbExecute(holder, "INSERT INTO sums VALUES (17)")
  sqliteSetBusyHandler(con, function(attempt) {
    withCallingHandlers(
      {
        if (attempt == 0L) file.create(file.path(dirname(file), "locked"))
        if (attempt >= 150L) return(0L)
        Sys.sleep(0.01)
        1L
      },
      interrupt = function(e) cat("lock interrupted")
    )
  })
  on.exit(sqliteSetBusyHandler(con, NULL), add = TRUE)
  dbExecute(con, "INSERT INTO sums VALUES (99)")
}
