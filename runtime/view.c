#define R_NO_REMAP
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winsqlite/winsqlite3ext.h>
#else
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sqlite3ext.h>
#include <unistd.h>
#endif
#include <Rinternals.h>
#include <R_ext/Memory.h>
#include <R_ext/Parse.h>
#include <R_ext/Visibility.h>
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

_Static_assert(sizeof(void *) == 8 && sizeof(int) == 4, "R4VS requires 64-bit R");

// A materialized vector can be edited in place by native packages. Ask R
// without forcing the deferred storage or retaining a pointer beyond the call.
static SEXP deferred_strings(SEXP x) {
    return Rf_ScalarLogical(TYPEOF(x) == STRSXP && ALTREP(x) && DATAPTR_OR_NULL(x) == NULL);
}

static SEXP parse_status(void *source) {
    ParseStatus status;
    R_ParseVector(source, -1, &status, R_NilValue);
    return Rf_ScalarLogical(status == PARSE_INCOMPLETE);
}

// Invalid escapes can raise instead of returning PARSE_ERROR. Keep the
// original parse() diagnostic for these syntax errors.
static SEXP syntax_error(SEXP condition, void *source) {
    return Rf_ScalarLogical(0);
}

static SEXP incomplete(SEXP source) {
    if (TYPEOF(source) != STRSXP || Rf_xlength(source) != 1 || STRING_ELT(source, 0) == NA_STRING)
        Rf_error("Expected one Console expression buffer");
    return R_tryCatchError(parse_status, source, syntax_error, NULL);
}

typedef void (*ReadChars)(const void *, const int *, size_t, size_t, const char **);

// The descriptor is private to this synchronous call. Match Input in src/lib.rs.
typedef struct {
    uint32_t col;
    int kind;
    const char *name;
    const double *real;
    const int *integer;
    const double *clock;
    const void *strings;
    ReadChars read_chars;
    size_t size;
} Input;

typedef struct { uint32_t position, count; } Choice;
typedef struct { size_t count; double min, max; } Bin;
typedef struct {
    const Choice *choices;
    size_t listed;
    const Bin *bins;
    size_t spans, rows, missing, distinct;
} Summary;
typedef struct {
    void *owner;
    const Summary *items;
    size_t count;
    char *error;
} Report;

extern int r4vs_query(const char *, const char *, const Input *, size_t,
                      int *, size_t, Report *);
extern void r4vs_release(Report *);

typedef struct {
    SEXP request, locale, columns, total, slots;
    Report report;
} Query;

static void release(void *data) {
    r4vs_release(&((Query *)data)->report);
}

static int number(SEXP x) {
    if (TYPEOF(x) != INTSXP || Rf_xlength(x) != 1)
        Rf_error("Invalid viewer index");
    int value = INTEGER_ELT(x, 0);
    if (value < 0) Rf_error("Invalid viewer index");
    return value;
}

static const char *text(SEXP x) {
    if (TYPEOF(x) != STRSXP || ALTREP(x) || Rf_xlength(x) != 1 || STRING_ELT(x, 0) == NA_STRING)
        Rf_error("Invalid viewer text");
    return CHAR(STRING_PTR_RO(x)[0]);
}

static const char *column_name(SEXP x) {
    if (TYPEOF(x) != STRSXP || ALTREP(x) || Rf_xlength(x) != 1)
        Rf_error("Invalid column name");
    SEXP name = STRING_ELT(x, 0);
    return name == NA_STRING ? NULL : CHAR(name);
}

// An ALTREP provider may run R or replace storage on access. Resolve it on
// the owning thread before borrowing. No provider pointer crosses into Rust.
static void stabilize(SEXP roots, R_xlen_t slot) {
    SEXP x = VECTOR_ELT(roots, slot);
    if (!ALTREP(x)) return;
    R_xlen_t n = Rf_xlength(x);
    if (n < 0 || n > INT_MAX) Rf_error("Unsupported column length");
    int type = TYPEOF(x);
    if (type != INTSXP && type != REALSXP && type != STRSXP && type != CPLXSXP &&
        type != LGLSXP && type != RAWSXP)
        Rf_error("Unsupported column storage");
    SEXP plain = PROTECT(Rf_allocVector(type, n));
    if (type == STRSXP) {
        for (R_xlen_t j = 0; j < n; ++j) SET_STRING_ELT(plain, j, STRING_ELT(x, j));
    } else {
        for (R_xlen_t j = 0; j < n;) {
            R_xlen_t got;
            if (type == INTSXP) got = INTEGER_GET_REGION(x, j, n-j, INTEGER(plain)+j);
            else if (type == LGLSXP) got = LOGICAL_GET_REGION(x, j, n-j, LOGICAL(plain)+j);
            else if (type == RAWSXP) got = RAW_GET_REGION(x, j, n-j, RAW(plain)+j);
            else if (type == REALSXP) got = REAL_GET_REGION(x, j, n-j, REAL(plain)+j);
            else got = COMPLEX_GET_REGION(x, j, n-j, COMPLEX(plain)+j);
            if (got <= 0 || got > n-j) Rf_error("Incomplete deferred column");
            j += got;
        }
    }
    SET_VECTOR_ELT(roots, slot, plain);
    UNPROTECT(1);
}

// Read rooted STRSXP entries into caller-owned stack storage in small batches,
// avoiding an O(n) R_alloc pointer index for both queries and full table shares.
static void read_chars(const void *items, const int *order, size_t start,
                       size_t count, const char **out) {
    const SEXP *values = (const SEXP *)items;
    if (order) {
        for (size_t j = 0; j < count; ++j) {
            SEXP value = values[(size_t)(order[start + j] - 1)];
            out[j] = value == NA_STRING ? NULL : CHAR(value);
        }
    } else {
        for (size_t j = 0; j < count; ++j) {
            SEXP value = values[start + j];
            out[j] = value == NA_STRING ? NULL : CHAR(value);
        }
    }
}

static SEXP summarize(const Summary *summary, SEXP labels, size_t size) {
    SEXP result = PROTECT(Rf_allocVector(VECSXP, 5));
    SET_VECTOR_ELT(result, 4, Rf_ScalarInteger((int)summary->rows));
    SET_VECTOR_ELT(result, 0, Rf_ScalarInteger((int)summary->missing));
    SET_VECTOR_ELT(result, 1, Rf_ScalarInteger((int)summary->distinct));
    SEXP values = PROTECT(Rf_allocVector(VECSXP, summary->listed));
    for (size_t i = 0; i < summary->listed; ++i) {
        Choice choice = summary->choices[i];
        if (choice.position >= size) Rf_error("Invalid label index");
        SEXP pair = PROTECT(Rf_allocVector(VECSXP, 2));
        SEXP label = STRING_ELT(labels, choice.position);
        // Rust validated these bytes as UTF-8. jsonlite cannot consume CE_BYTES.
        if (Rf_getCharCE(label) == CE_BYTES) label = Rf_mkCharCE(CHAR(label), CE_UTF8);
        PROTECT(label);
        SET_VECTOR_ELT(pair, 0, Rf_ScalarString(label));
        SET_VECTOR_ELT(pair, 1, Rf_ScalarInteger((int)choice.count));
        SET_VECTOR_ELT(values, i, pair);
        UNPROTECT(2);
    }
    SET_VECTOR_ELT(result, 2, values);
    SEXP bins = PROTECT(Rf_allocVector(VECSXP, summary->spans));
    for (size_t i = 0; i < summary->spans; ++i) {
        Bin bin = summary->bins[i];
        SEXP span = PROTECT(Rf_allocVector(REALSXP, 3));
        REAL(span)[0] = (double)bin.count;
        REAL(span)[1] = bin.min;
        REAL(span)[2] = bin.max;
        SET_VECTOR_ELT(bins, i, span);
        UNPROTECT(1);
    }
    SET_VECTOR_ELT(result, 3, bins);
    UNPROTECT(3);
    return result;
}

static SEXP run(void *data) {
    Query *q = data;
    SEXP columns = q->columns;
    const char *line = text(q->request), *language = text(q->locale);
    int rows = number(q->total);
    if (TYPEOF(columns) != VECSXP || ALTREP(columns) || Rf_xlength(columns) > INT_MAX)
        Rf_error("Invalid viewer columns");
    int n = (int)Rf_xlength(columns);
    Input *inputs = (Input *)R_alloc(n + (size_t)1, sizeof(Input));
    // Keep extracted elements independently rooted even for alternative R representations.
    SEXP roots = PROTECT(Rf_allocVector(VECSXP, (R_xlen_t)n * 4));
    for (int i = 0; i < n; ++i) {
        SEXP item = PROTECT(VECTOR_ELT(columns, i));
        if (TYPEOF(item) != VECSXP || ALTREP(item) || Rf_xlength(item) != 6)
            Rf_error("Invalid column descriptor");
        Input *p = inputs + i;
        *p = (Input){0};
        p->col = number(VECTOR_ELT(item, 0));
        p->kind = number(VECTOR_ELT(item, 1));
        R_xlen_t base = (R_xlen_t)i * 4;
        for (int j = 0; j < 4; ++j) {
            SET_VECTOR_ELT(roots, base+j, VECTOR_ELT(item, j+2));
            stabilize(roots, base+j);
        }
        UNPROTECT(1);
    }
    // Finish all provider callbacks before acquiring any column pointers.
    for (int i = 0; i < n; ++i) {
        Input *p = inputs + i;
        R_xlen_t base = (R_xlen_t)i * 4;
        p->name = column_name(VECTOR_ELT(roots, base));
        SEXP x = VECTOR_ELT(roots, base+1);
        if (Rf_xlength(x) != rows) {
            // Return the slot so R can use the full name without a formatted C error.
            UNPROTECT(1);
            return Rf_ScalarInteger(i + 1);
        }
        if (p->kind == 4 || p->kind == 5 || p->kind == 6) {
            SEXP labels = p->kind == 4 ? x : VECTOR_ELT(roots, base+2);
            if (TYPEOF(labels) != STRSXP || Rf_xlength(labels) > INT_MAX)
                Rf_error("Invalid column labels");
            p->size = (size_t)Rf_xlength(labels);
            if (p->size) {
                p->strings = STRING_PTR_RO(labels);
                p->read_chars = read_chars;
            }
        }
        if (p->kind == 6) {
            if (TYPEOF(x) != LGLSXP || p->size != 2) Rf_error("Invalid logical column");
            p->integer = LOGICAL_RO(x);
        } else if (p->kind != 4) {
            if (TYPEOF(x) == INTSXP) p->integer = INTEGER_RO(x);
            else if (TYPEOF(x) == REALSXP && p->kind != 5) p->real = REAL_RO(x);
            else Rf_error("Invalid numeric storage");
        }
        if (p->kind == 3) {
            SEXP clock = VECTOR_ELT(roots, base+3);
            if (TYPEOF(clock) != REALSXP || Rf_xlength(clock) != rows)
                Rf_error("Invalid local times");
            p->clock = REAL_RO(clock);
        }
    }
    // One-based positions in the selected columns, in the order Rust reports them.
    SEXP slots = q->slots;
    if (TYPEOF(slots) != INTSXP || ALTREP(slots)) Rf_error("Invalid summary columns");
    R_xlen_t wanted = Rf_xlength(slots);
    for (R_xlen_t i = 0; i < wanted; ++i)
        if (INTEGER_ELT(slots, i) < 1 || INTEGER_ELT(slots, i) > n) Rf_error("Invalid summary column");
    SEXP order = PROTECT(Rf_allocVector(INTSXP, rows));
    int *out = INTEGER(order);
    if (rows) memset(out, 0, (size_t)rows * sizeof(int));
    // read_chars runs synchronously on the R main thread before Rayon work starts
    // and calls only non-allocating CHAR() on stabilized, rooted STRSXP elements.
    // Errors are raised only after Rust returns.
    Report *report = &q->report;
    int count = r4vs_query(line, language, inputs, n, out, rows, report);
    if (report->error) {
        // Return the entire diagnostic as data. R's formatted errors can truncate it.
        SEXP diagnostic = PROTECT(Rf_mkCharCE(report->error, CE_UTF8));
        SEXP message = Rf_ScalarString(diagnostic);
        UNPROTECT(3);
        return message;
    }
    if (count < 0 || count > rows || (size_t)wanted != report->count)
        Rf_error("Invalid viewer response");
    SEXP result = PROTECT(Rf_allocVector(VECSXP, 3));
    SET_VECTOR_ELT(result, 0, order);
    SET_VECTOR_ELT(result, 1, Rf_ScalarInteger(count));
    SEXP summaries = PROTECT(Rf_allocVector(VECSXP, wanted));
    for (R_xlen_t i = 0; i < wanted; ++i) {
        int slot = INTEGER_ELT(slots, i) - 1;
        const Input *input = inputs + slot;
        SEXP labels = VECTOR_ELT(roots, (R_xlen_t)slot * 4 + (input->kind == 5 || input->kind == 6 ? 2 : 1));
        SET_VECTOR_ELT(summaries, i, summarize(report->items + i, labels, input->size));
    }
    SET_VECTOR_ELT(result, 2, summaries);
    UNPROTECT(1);
    UNPROTECT(3);
    return result;
}

static SEXP query(SEXP request, SEXP locale, SEXP columns, SEXP total, SEXP slots) {
    Query q = {request, locale, columns, total, slots, {0}};
    return R_ExecWithCleanup(run, &q, release, &q);
}

// Match Display in share.rs. The first descriptor contains the row names.
_Static_assert(sizeof(Rcomplex) == 2 * sizeof(double) && offsetof(Rcomplex, r) == 0 &&
               offsetof(Rcomplex, i) == sizeof(double), "Expected real and imaginary doubles");
typedef struct {
    const char *name, *kind, *shape;
    const void *text;
    ReadChars read_chars;
    const int *integers, *logical, *order;
    const Rbyte *raw;
    const double *real;
    const Rcomplex *pairs;
    size_t size;
} Display;

extern int r4vs_share(const char *, int, const char *, size_t, const Display *, size_t);
extern int r4vs_export_table(const char *, int, const char *, size_t, const Display *, size_t, uint64_t *, char **);
extern void r4vs_free_error(char *);

// Shared rooting and descriptor validation for share() and export_table().
// Caller must UNPROTECT(1) for the returned roots vector after Rust returns.
static SEXP prepare_display(int length, SEXP names, SEXP name_order, SEXP columns, Display **display_out, R_xlen_t *n_out) {
    if (TYPEOF(columns) != VECSXP || ALTREP(columns)) Rf_error("Invalid display columns");
    R_xlen_t n = Rf_xlength(columns);
    // Resolve deferred vectors before acquiring pointers. Neither these roots nor
    // the descriptor table may escape this synchronous call into Rust.
    SEXP roots = PROTECT(Rf_allocVector(VECSXP, 5*n + 2));
    SET_VECTOR_ELT(roots, 0, names);
    SET_VECTOR_ELT(roots, 1, name_order);
    for (R_xlen_t i = 0; i < n; ++i) {
        SEXP item = VECTOR_ELT(columns, i);
        if (TYPEOF(item) != VECSXP || ALTREP(item) ||
            (Rf_xlength(item) != 4 && Rf_xlength(item) != 5))
            Rf_error("Invalid display descriptor");
        for (int j = 0; j < Rf_xlength(item); ++j)
            SET_VECTOR_ELT(roots, 5*i + j + 2, VECTOR_ELT(item, j));
    }
    for (R_xlen_t i = 0; i < Rf_xlength(roots); ++i) stabilize(roots, i);
    Display *display = (Display *)R_alloc(n + 1, sizeof(Display));
    for (R_xlen_t i = 0; i <= n; ++i) {
        Display *d = display + i;
        *d = (Display){0};
        R_xlen_t base = i ? 5*(i - 1) + 2 : 0;
        SEXP values = VECTOR_ELT(roots, i ? base + 3 : 0);
        SEXP indices = VECTOR_ELT(roots, i ? base + 4 : 1);
        R_xlen_t size = Rf_xlength(values);
        const int *order = NULL;
        if (i) {
            d->name = column_name(VECTOR_ELT(roots, base));
            d->kind = text(VECTOR_ELT(roots, base + 1));
            d->shape = text(VECTOR_ELT(roots, base + 2));
        }
        if (!i && TYPEOF(values) == NILSXP) {
            if (TYPEOF(indices) != NILSXP) Rf_error("Invalid display order");
            continue;
        }
        if (TYPEOF(indices) != NILSXP) {
            if (TYPEOF(indices) != INTSXP || Rf_xlength(indices) < length ||
                Rf_xlength(indices) != size) Rf_error("Incomplete display column");
            order = INTEGER_RO(indices);
            for (int j = 0; j < length; ++j)
                if (order[j] < 1 || order[j] > size) Rf_error("Invalid display order");
        }
        d->size = (size_t)size;
        if (d->size < (size_t)length || ((i || TYPEOF(values) == STRSXP) && !order && d->size != (size_t)length))
            Rf_error("Incomplete display column");
        d->order = order;
        if (TYPEOF(values) == STRSXP) {
            if (length) {
                d->text = STRING_PTR_RO(values);
                d->read_chars = read_chars;
            }
        } else if (TYPEOF(values) == INTSXP) d->integers = INTEGER_RO(values);
        else if (i && TYPEOF(values) == LGLSXP) d->logical = LOGICAL_RO(values);
        else if (i && TYPEOF(values) == RAWSXP) d->raw = RAW_RO(values);
        else if (i && TYPEOF(values) == REALSXP) d->real = REAL_RO(values);
        else if (i && TYPEOF(values) == CPLXSXP) d->pairs = COMPLEX_RO(values);
        else Rf_error("Invalid display values");
    }
    *display_out = display;
    *n_out = n;
    return roots;
}

static SEXP share(SEXP marker, SEXP count, SEXP header, SEXP rows, SEXP names, SEXP name_order, SEXP columns) {
    int length = number(rows), objects = number(count);
    Display *display = NULL;
    R_xlen_t n = 0;
    prepare_display(length, names, name_order, columns, &display, &n);
    SEXP status = PROTECT(Rf_allocVector(INTSXP, 1));
    int *code = INTEGER(status);
    *code = r4vs_share(text(marker), objects, text(header), length, display, n + 1);
    if (!*code) Rf_error("Invalid data for the selected table");
    UNPROTECT(2);
    return status;
}

static SEXP export_table(SEXP path, SEXP format, SEXP title, SEXP rows, SEXP names, SEXP name_order, SEXP columns) {
    int length = number(rows), fmt = number(format);
    const char *path_str = text(path);
    const char *title_str = text(title);
    Display *display = NULL;
    R_xlen_t n = 0;
    prepare_display(length, names, name_order, columns, &display, &n);
    uint64_t bytes = 0;
    char *err = NULL;
    int ok = r4vs_export_table(path_str, fmt, title_str, (size_t)length, display, (size_t)(n + 1), &bytes, &err);
    if (!ok) {
        size_t elen = err ? strlen(err) : 0;
        char *copy = (char *)R_alloc(elen + 1, 1);
        if (err) memcpy(copy, err, elen + 1);
        else copy[0] = '\0';
        r4vs_free_error(err);
        SEXP msg = PROTECT(Rf_mkCharCE(elen ? copy : "Could not export table.", CE_UTF8));
        SEXP res = Rf_ScalarString(msg);
        UNPROTECT(2);
        return res;
    }
    SEXP res = PROTECT(Rf_allocVector(REALSXP, 1));
    REAL(res)[0] = (double)bytes;
    UNPROTECT(2);
    return res;
}

extern int r4vs_image(const char *, const char *, const unsigned char *, unsigned, unsigned, int, int);

// A ragg capture returns a native raster: one packed RGBA int per pixel, row major.
// Rust reads this rooted storage in place while the call runs. Theme is NULL for the
// plot's own colours or the background and foreground as two 0xRRGGBB integers.
static SEXP image(SEXP marker, SEXP header, SEXP raster, SEXP width, SEXP height, SEXP theme) {
    int w = number(width), h = number(height);
    int themed = TYPEOF(theme) == INTSXP && !ALTREP(theme) && Rf_xlength(theme) == 2;
    if (!themed && theme != R_NilValue) Rf_error("Invalid plot theme");
    // The size check comes first so w * h cannot overflow on 32-bit R.
    if (TYPEOF(raster) != INTSXP || ALTREP(raster) || w < 1 || h < 1 || h > R_XLEN_T_MAX / w ||
        Rf_xlength(raster) != (R_xlen_t)w * h) Rf_error("Invalid plot raster");
    SEXP status = PROTECT(Rf_allocVector(INTSXP, 1));
    int *code = INTEGER(status);
    *code = r4vs_image(text(marker), text(header), (const unsigned char *)INTEGER_RO(raster),
                       (unsigned)w, (unsigned)h, themed ? INTEGER_RO(theme)[0] : -1,
                       themed ? INTEGER_RO(theme)[1] : -1);
    if (!*code) Rf_error("Could not encode the plot");
    UNPROTECT(1);
    return status;
}

// Interrupts. The supervisor names a private endpoint in R4VS_INTERRUPT and writes
// frames of a line generation and a zero length, the embedding probe's format. One
// thread reads them and sets R's own interrupt flag, but only for the line R is
// evaluating. It touches only this lock, these counters and that flag, never the R
// API or R memory, like R's console control handler. The library is never unloaded.
#ifdef _WIN32
LibExtern int UserBreak;
static SRWLOCK interrupt_lock = SRWLOCK_INIT;
#define LOCK_INTERRUPTS() AcquireSRWLockExclusive(&interrupt_lock)
#define UNLOCK_INTERRUPTS() ReleaseSRWLockExclusive(&interrupt_lock)
#define INTERRUPT_FLAG UserBreak
#else
LibExtern int R_interrupts_pending;
static pthread_mutex_t interrupt_lock = PTHREAD_MUTEX_INITIALIZER;
#define LOCK_INTERRUPTS() pthread_mutex_lock(&interrupt_lock)
#define UNLOCK_INTERRUPTS() pthread_mutex_unlock(&interrupt_lock)
#define INTERRUPT_FLAG R_interrupts_pending
#endif
static uint32_t generation, armed, pending;
static const char *interrupt_problem = "R4VS did not open an interrupt channel";
static int (*driver_stop)(void);

// SQLite invokes this synchronously on the evaluating thread. Let SQLite unwind
// its own statement before R handles the interrupt. Never jump across the driver.
static int sqlite_stop(void *unused) {
    (void)unused;
    LOCK_INTERRUPTS();
    int stop = armed && INTERRUPT_FLAG;
    UNLOCK_INTERRUPTS();
    return stop || (driver_stop && driver_stop());
}

// Explicit opt-in per connection. The driver owns db and the function table.
// Neither pointer escapes initialization. R keeps this library loaded.
#ifdef _WIN32
__declspec(dllexport)
#else
attribute_visible
#endif
int sqlite3_r4vs_init(sqlite3 *db, char **error, const sqlite3_api_routines *api) {
    if (!db || !api || interrupt_problem || !api->progress_handler) {
        if (error && api && api->mprintf)
            *error = api->mprintf("%s", interrupt_problem ? interrupt_problem : "SQLite progress callbacks unavailable");
        return SQLITE_ERROR;
    }
    // Poll once per block of VM instructions, avoiding a lock on every row.
    api->progress_handler(db, 10000, sqlite_stop, NULL);
    return SQLITE_OK;
}

static int receive_interrupt(void *endpoint, unsigned char *frame) {
    for (uint32_t got = 0; got < 8;) {
#ifdef _WIN32
        DWORD n;
        if (!ReadFile((HANDLE)endpoint, frame + got, 8 - got, &n, NULL) || !n) return 0;
#else
        ssize_t n = read((int)(intptr_t)endpoint, frame + got, 8 - got);
        if (n < 0) {
            if (errno == EINTR) continue;
            return 0;
        }
        if (n == 0) return 0;
#endif
        got += (uint32_t)n;
    }
    return 1;
}

#ifdef _WIN32
static DWORD WINAPI listen_interrupts(void *endpoint) {
    if (!ConnectNamedPipe((HANDLE)endpoint, NULL) && GetLastError() != ERROR_PIPE_CONNECTED) {
        CloseHandle((HANDLE)endpoint);
        return 0;
    }
#else
static void *listen_interrupts(void *endpoint) {
#endif
    unsigned char f[8];
    while (receive_interrupt(endpoint, f)) {
        uint32_t target = (uint32_t)f[0] | (uint32_t)f[1] << 8 | (uint32_t)f[2] << 16 | (uint32_t)f[3] << 24;
        if (f[4] | f[5] | f[6] | f[7]) break;
        LOCK_INTERRUPTS();
        uint32_t next = generation == UINT32_MAX ? 1 : generation + 1;
        if (armed && target == armed) INTERRUPT_FLAG = 1;
        // The supervisor can finish writing before R returns from readLines.
        // Only one line can be outstanding. Never save a late interrupt.
        else if (target && target == next) pending = target;
        UNLOCK_INTERRUPTS();
    }
#ifdef _WIN32
    CloseHandle((HANDLE)endpoint);
#else
    close((int)(intptr_t)endpoint);
#endif
    return 0;
}

static void open_interrupts(void) {
    const char *name = getenv("R4VS_INTERRUPT");
    if (!name || !*name) return;
#ifdef _WIN32
    HANDLE pipe = CreateNamedPipeA(name, PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                                   PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                                   1, 0, 64, 0, NULL);
    if (pipe == INVALID_HANDLE_VALUE) {
        interrupt_problem = "R4VS could not create its interrupt pipe";
        return;
    }
    HANDLE thread = CreateThread(NULL, 0, listen_interrupts, pipe, 0, NULL);
    if (!thread) {
        CloseHandle(pipe);
        interrupt_problem = "R4VS could not start its interrupt thread";
        return;
    }
    CloseHandle(thread);
#else
    // The supervisor made this FIFO in its private directory. Read and write access
    // opens it without waiting for the writer.
    int fd = open(name, O_RDWR | O_CLOEXEC);
    pthread_t thread;
    if (fd < 0) {
        interrupt_problem = "R4VS could not open its interrupt channel";
        return;
    }
    if (pthread_create(&thread, NULL, listen_interrupts, (void *)(intptr_t)fd)) {
        close(fd);
        interrupt_problem = "R4VS could not start its interrupt thread";
        return;
    }
    pthread_detach(thread);
#endif
    interrupt_problem = NULL;
}

// R calls these on its own thread around each line from the supervisor.
static SEXP interrupts(SEXP embedded) {
    if (Rf_asLogical(embedded) == TRUE)
        driver_stop = (int (*)(void))R_GetCCallable("r4vs_console", "driver_stop");
    return Rf_ScalarString(Rf_mkCharCE(interrupt_problem ? interrupt_problem : "", CE_UTF8));
}

static SEXP arm(void) {
    LOCK_INTERRUPTS();
    if (++generation == 0) generation = 1;
    int cancelled = pending == generation;
    pending = 0;
    armed = cancelled ? 0 : generation;
    INTERRUPT_FLAG = 0;
    UNLOCK_INTERRUPTS();
    return Rf_ScalarLogical(cancelled);
}

static SEXP disarm(void) {
    LOCK_INTERRUPTS();
    armed = 0;
    INTERRUPT_FLAG = 0;
    UNLOCK_INTERRUPTS();
    return R_NilValue;
}

#ifdef _WIN32
__declspec(dllexport)
#else
attribute_visible
#endif
void R_init_r4vsview(DllInfo *dll) {
    static const R_CallMethodDef methods[] = {
        {"deferred_strings", (DL_FUNC)deferred_strings, 1},
        {"incomplete", (DL_FUNC)incomplete, 1},
        {"query", (DL_FUNC)query, 5},
        {"share", (DL_FUNC)share, 7},
        {"export_table", (DL_FUNC)export_table, 7},
        {"image", (DL_FUNC)image, 6},
        {"interrupts", (DL_FUNC)interrupts, 1},
        {"arm", (DL_FUNC)arm, 0},
        {"disarm", (DL_FUNC)disarm, 0},
        {NULL, NULL, 0}
    };
    open_interrupts();
    R_registerRoutines(dll, NULL, methods, NULL, NULL);
    R_useDynamicSymbols(dll, FALSE);
    R_forceSymbols(dll, TRUE);
}
