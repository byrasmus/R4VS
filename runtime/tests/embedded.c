// Standalone front-end for the kernel comparison. Never load this as a package.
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
#include <R_ext/Utils.h>

// Only R's owning thread touches these or calls into R. The pipe is never
// stdin. Neither an answer nor a delayed interrupt can become R source.
static int channel;
static char prefix[33];
static uint32_t epoch;
static int active, interrupted;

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

static void notify(const char *text, int capacity, int code) {
    size_t n = strlen(text);
#ifdef _WIN32
    // R can restore text mode at startup. The length covers exact UTF-8 bytes.
    int mode = _setmode(1, _O_BINARY);
    if (mode < 0) _exit(18);
#endif
    if (printf("\n%s{\"epoch\":%u,\"capacity\":%d,\"code\":%s,\"size\":%zu}\n",
               prefix, epoch, capacity, code ? "true" : "false", n) < 0 ||
        fwrite(text, 1, n, stdout) != n || fflush(stdout)) _exit(11);
#ifdef _WIN32
    if (_setmode(1, mode) < 0) _exit(19);
#endif
}

static void events(void);

static SEXP console(SEXP enabled) {
    active = Rf_asLogical(enabled) == TRUE;
    if (active) {
        if (++epoch == 0) _exit(12);
        interrupted = 0;
        // Drain a late interrupt even for commands shorter than a poll cycle.
        events();
        notify("", 0, 0);
    }
    return R_NilValue;
}

static int response(unsigned char *dest, int capacity) {
    uint32_t target = number();
    uint32_t length = number();
    if (target != epoch) {
        // A calculation can finish just before an interrupt reaches the pipe.
        // Answers are synchronous and can never be pending across executions.
        if (length || target > epoch) _exit(13);
        return 0;
    }
    if (!length) {
        interrupted = 1;
#ifdef _WIN32
        UserBreak = 1;
#else
        raise(SIGINT);
#endif
        R_CheckUserInterrupt();
        return 0;
    }
    if (!dest || length >= (uint32_t)capacity) _exit(14);
    receive(dest, length);
    if (dest[length-1] != '\n' || memchr(dest, 0, length)) _exit(15);
    dest[length] = 0;
    return 1;
}

static int read_console(const char *text, unsigned char *dest, int capacity, int history) {
    if (!active || interrupted || capacity < 2) Rf_error("No active Console input request");
    notify(text, capacity, history);
    while (!response(dest, capacity)) {
        if (interrupted) Rf_error("Console input interrupted");
    }
    return 1;
}

static void events(void) {
    if (!active || interrupted) return;
#ifdef _WIN32
    DWORD available;
    if (!PeekNamedPipe((HANDLE)_get_osfhandle(channel), NULL, 0, NULL, &available, NULL)) _exit(16);
    if (available) response(NULL, 0);
#else
    struct pollfd fd = {channel, POLLIN, 0};
    if (poll(&fd, 1, 0) > 0) response(NULL, 0);
#endif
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
    if (strcmp(getDLLVersion(), R_MAJOR "." R_MINOR)) return 4;
    structRstart opts;
    R_setStartTime();
    if (R_DefParamsEx(&opts, RSTART_VERSION)) return 5;
    opts.rhome = get_R_HOME();
    opts.home = getRUser();
    if (!opts.rhome || !opts.home) return 6;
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
