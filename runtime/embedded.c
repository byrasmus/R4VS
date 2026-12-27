// Embedded R front-end for R4VS interactive callbacks, browser() debugging and safe interrupts.
#define R_NO_REMAP
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <io.h>
#include <fcntl.h>
#define Win32
#define LibExtern extern __declspec(dllimport)
#include <Rversion.h>
#include <R_ext/RStartup.h>
#else
#include <unistd.h>
#include <fcntl.h>
#include <sys/select.h>
#include <poll.h>
#include <signal.h>
#define R_INTERFACE_PTRS
#include <Rinterface.h>
#include <R_ext/eventloop.h>
#endif
#include <Rembedded.h>
#include <Rinternals.h>
#include <R_ext/Parse.h>
#include <R_ext/Utils.h>

// Only R's owning thread touches these or calls into R. The pipe is never
// stdin. Neither an answer nor a delayed interrupt can become R source.
static int channel;
static char prefix[33];
static uint32_t epoch;
static _Thread_local int active;
static int delivering, interrupted;
static SEXP inspect;

static void receive(unsigned char *dest, uint32_t length) {
    while (length) {
#ifdef _WIN32
        int n = _read(channel, dest, length);
#else
        ssize_t n = read(channel, dest, length);
#endif
        if (n <= 0) _exit(10);
        dest += n;
        length -= (uint32_t)n;
    }
}

static uint32_t number(void) {
    unsigned char b[4];
    receive(b, 4);
    return (uint32_t)b[0] | ((uint32_t)b[1] << 8) | ((uint32_t)b[2] << 16) | ((uint32_t)b[3] << 24);
}

static void notify(const char *text, int capacity, const char *kind, int frame) {
    size_t n = strlen(text);
    const char *scope = "null";
    if (frame) {
        SEXP number = PROTECT(Rf_ScalarInteger(frame));
        SEXP call = PROTECT(Rf_lang2(inspect, number));
        SEXP value = PROTECT(Rf_eval(call, R_BaseEnv));
        if (TYPEOF(value) == STRSXP && Rf_xlength(value) == 1)
            scope = R_CHAR(STRING_ELT(value, 0));
    }
#ifdef _WIN32
    // R can restore text mode at startup. The length covers exact UTF-8 bytes.
    int mode = _setmode(1, _O_BINARY);
    if (mode < 0) _exit(18);
#endif
    if (printf("\n%s{\"epoch\":%u,\"capacity\":%d,\"kind\":\"%s\",\"size\":%zu,\"scope\":%s}\n",
               prefix, epoch, capacity, kind, n, scope) < 0 ||
        fwrite(text, 1, n, stdout) != n || fflush(stdout)) _exit(11);
#ifdef _WIN32
    if (_setmode(1, mode) < 0) _exit(19);
#endif
    if (frame) UNPROTECT(3);
}

static void events(void);

static SEXP console(SEXP enabled) {
    // Keep only the helper alive between .Call and the evaluation's finally.
    // No browser frame or borrowed string survives its synchronous notification.
    if (active) R_ReleaseObject(inspect);
    active = TYPEOF(enabled) == CLOSXP;
    if (active) {
        inspect = enabled;
        R_PreserveObject(inspect);
        if (++epoch == 0) _exit(12);
        interrupted = 0;
        // Drain a late interrupt even for commands shorter than a poll cycle.
        events();
        notify("", 0, "input", 0);
    }
    return R_NilValue;
}

// R may poll recursively during delivery. Clear this guard even when R
// unwinds to a user handler, without retaining anything from the R stack.
static SEXP interrupt(void *data) {
    (void)data;
    delivering = 1;
#ifdef _WIN32
    UserBreak = 1;
#else
    raise(SIGINT);
#endif
    R_CheckUserInterrupt();
    return R_NilValue;
}

static void delivered(void *data) {
    (void)data;
    delivering = 0;
    interrupted = 1;
}

static int current_frame(uint32_t *length) {
    uint32_t target = number();
    *length = number();
    if (target == epoch) return 1;
    // A calculation can finish just before an interrupt reaches the pipe.
    // Answers are synchronous and can never be pending across executions.
    if (*length || target > epoch) _exit(13);
    return 0;
}

static int response(unsigned char *dest, int capacity, int *frame) {
    uint32_t length;
    if (!current_frame(&length)) return 0;
    if (!length) {
        R_ExecWithCleanup(interrupt, NULL, delivered, NULL);
        return 0;
    }
    // The R buffer capacity is a signed int. This tag cannot be a line length.
    if (length == UINT32_MAX && frame && *frame) {
        uint32_t selected = number();
        if (!selected || selected > INT32_MAX) _exit(14);
        *frame = (int)selected;
        return 2;
    }
    if (!dest || length >= (uint32_t)capacity) _exit(14);
    receive(dest, length);
    if (dest[length-1] != '\n' || memchr(dest, 0, length)) _exit(15);
    dest[length] = 0;
    return 1;
}

// A top-level Q in the browser jumps out of the embedding host's evaluator.
// Check every expression with R's parser before handing the line back. Never
// leave a partial line for a later response to complete under a new stop token.
static SEXP debug_line(void *buffer) {
    ParseStatus status;
    SEXP text = PROTECT(Rf_ScalarString(Rf_mkCharCE(buffer, CE_UTF8)));
    SEXP expressions = PROTECT(R_ParseVector(text, -1, &status, R_NilValue));
    int ok = status == PARSE_OK;
    if (ok) {
        SEXP quit = Rf_install("Q");
        for (R_xlen_t i = 0; i < Rf_xlength(expressions); ++i)
            if (VECTOR_ELT(expressions, i) == quit) ok = 0;
    }
    UNPROTECT(2);
    return Rf_ScalarLogical(ok);
}

static SEXP invalid_line(SEXP condition, void *data) {
    (void)condition;
    (void)data;
    return Rf_ScalarLogical(0);
}

// R can catch an interrupt and keep evaluating. Only a later callback on
// R's thread proves it can service another request in this same evaluation.
static void resume_if_interrupted(void) {
    if (!interrupted) return;
    interrupted = 0;
    notify("", 0, "input", 0);
}

static int read_console(const char *text, unsigned char *dest, int capacity, int history) {
    if (!active || delivering || capacity < 2) Rf_error("No active Console input request");
    resume_if_interrupted();
    // R's history flag also covers code continuations, and R exposes no public C API
    // for browser prompt state. Heuristic: require R's default "Browse[" prompt prefix
    // AND live browserText(1L) on R's thread (can miss customized non-standard prompts).
    const char *kind = history ? "code" : "input";
    if (history && !strncmp(text, "Browse[", 7)) {
        SEXP inside = R_ParseEvalString(
            "tryCatch({ browserText(1L); TRUE }, error = function(e) FALSE)", R_BaseEnv);
        if (Rf_asLogical(inside) == TRUE) kind = "debug";
    }
    int frame = !strcmp(kind, "debug");
    for (;;) {
        notify(text, capacity, kind, frame);
        int result;
        while (!(result = response(dest, capacity, &frame))) {
            if (interrupted) Rf_error("Console input interrupted");
        }
        if (result == 2) continue;
        if (!history || Rf_asLogical(R_tryCatchError(debug_line, dest, invalid_line, NULL)) == TRUE)
            return 1;
        fputs("Enter complete R code on one line. Use Interrupt instead of Q to keep the session.\n", stdout);
    }
}

static int control_pending(void) {
#ifdef _WIN32
    DWORD available;
    if (!PeekNamedPipe((HANDLE)_get_osfhandle(channel), NULL, 0, NULL, &available, NULL)) _exit(16);
    return available != 0;
#else
    struct pollfd fd = {channel, POLLIN, 0};
    return poll(&fd, 1, 0) > 0;
#endif
}

// Only the evaluating thread may consume the pipe. SQLite unwinds its own
// statement on a nonzero return. Never call R or jump across the driver.
static int driver_stop(void) {
    uint32_t length;
    if (!active || delivering) return 0;
    // A handler can enter another statement before R polls again.
    // The zero-capacity notification uses only stdio.
    resume_if_interrupted();
    if (!control_pending() || !current_frame(&length)) return 0;
    if (length) _exit(14);
    interrupted = 1;
    return 1;
}

static void events(void) {
    if (!active || delivering) return;
    resume_if_interrupted();
    if (control_pending()) response(NULL, 0, NULL);
}

static void write_console(const char *text, int length, int kind) {
    (void)kind;
    if (length < 0 || fwrite(text, 1, (size_t)length, stdout) != (size_t)length || fflush(stdout)) _exit(17);
}

#ifdef _WIN32
static void show(const char *text) { fprintf(stderr, "%s\n", text); }
static int deny(const char *text) { show(text); return 0; }
static void busy(int state) { (void)state; }
#endif

static void run(void *start) {
    static const R_CallMethodDef methods[] = {
        {"r4vs_console", (DL_FUNC)console, 1}, {NULL, NULL, 0}
    };
    R_registerRoutines(R_getEmbeddingDllInfo(), NULL, methods, NULL, NULL);
    R_RegisterCCallable("r4vs_console", "driver_stop", (DL_FUNC)driver_stop);
    R_ParseEvalString(start, R_BaseEnv);
}

int main(int argc, char **argv) {
    const char *key = getenv("R4VS_CALLBACK");
    if (!key || strlen(key) != 32 || argc != 5 || strcmp(argv[3], "-e")) return 2;
    memcpy(prefix, key, sizeof prefix);
    char *start = argv[4];
#ifdef _WIN32
    if (_putenv_s("R4VS_CALLBACK", "")) return 3;
    channel = _dup(2);
    if (channel < 0 || _dup2(1, 2) || _setmode(channel, _O_BINARY) < 0 ||
        !SetHandleInformation((HANDLE)_get_osfhandle(channel), HANDLE_FLAG_INHERIT, 0)) return 3;
    // Match R's major version; R_DefParamsEx below checks RSTART_VERSION for structRstart ABI.
    const char *dll_ver = getDLLVersion();
    if (!dll_ver || strncmp(dll_ver, R_MAJOR ".", sizeof(R_MAJOR))) {
        fprintf(stdout, "r4vs-embed: incompatible R.dll version %s (expected %s.x)\n",
                dll_ver ? dll_ver : "unknown", R_MAJOR);
        fflush(stdout);
        return 4;
    }
    structRstart opts;
    R_setStartTime();
    if (R_DefParamsEx(&opts, RSTART_VERSION)) {
        fprintf(stdout, "r4vs-embed: R.dll rejected RSTART_VERSION %d\n", RSTART_VERSION);
        fflush(stdout);
        return 5;
    }
    opts.rhome = get_R_HOME();
    opts.home = getRUser();
    if (!opts.rhome || !opts.home) {
        fprintf(stdout, "r4vs-embed: could not resolve R_HOME or user home\n");
        fflush(stdout);
        return 6;
    }
    opts.CharacterMode = LinkDLL;
    opts.R_Interactive = opts.R_Quiet = TRUE;
    opts.LoadSiteFile = opts.LoadInitFile = FALSE;
    opts.NoRenviron = TRUE;
    opts.RestoreAction = SA_NORESTORE;
    opts.SaveAction = SA_NOSAVE;
    opts.ReadConsole = read_console;
    opts.WriteConsole = NULL;
    opts.WriteConsoleEx = write_console;
    opts.CallBack = events;
    opts.Busy = busy;
    opts.ShowMessage = show;
    opts.YesNoCancel = deny;
    R_SetParams(&opts);
    freeRUser(opts.home);
    free_R_HOME(opts.rhome);
    R_set_command_line_arguments(3, argv);
    GA_initapp(0, NULL);
    readconsolecfg();
#else
    if (unsetenv("R4VS_CALLBACK")) return 3;
    channel = dup(2);
    if (channel < 0 || dup2(1, 2) < 0 || fcntl(channel, F_SETFD, FD_CLOEXEC) < 0) return 3;
    if (Rf_initialize_R(3, argv) < 0) return 4;
    R_Interactive = TRUE;
    R_Outputfile = R_Consolefile = NULL;
    ptr_R_ReadConsole = read_console;
    ptr_R_WriteConsole = NULL;
    ptr_R_WriteConsoleEx = write_console;
    R_PolledEvents = events;
    R_wait_usec = 10000; // Check for cancellation within a 60 Hz frame.
#endif
    setup_Rmainloop();
    int ok = R_ToplevelExec(run, start);
    Rf_endEmbeddedR(0);
    return ok ? 0 : 7;
}
