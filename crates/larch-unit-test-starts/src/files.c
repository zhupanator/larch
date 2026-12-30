// Counts the calls of a process that open or change a file, for the step "Name the heavy
// unit tests" of a shard on GitHub (docs/rust-testing.md, "Heavy unit tests"). There
// nextest runs each test in a process of its own and names it in NEXTEST_TEST_NAME.
//
// The functions here stand in for libc's in the executable that links this file. They
// call the real ones and refuse nothing. At the end of the process one line goes to the
// file that LARCH_FILE_COUNTS names: test, opens, changes, milliseconds of processor time.
// A test that runs itself again leaves a line for each process.
#define _GNU_SOURCE
#include <dirent.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <unistd.h>

static atomic_uint opens, changes;
static pid_t process;

static void opened(void) { atomic_fetch_add_explicit(&opens, 1, memory_order_relaxed); }
static void changed(void) { atomic_fetch_add_explicit(&changes, 1, memory_order_relaxed); }

// The real function, found at the first call: that may come before any constructor.
#define REAL(result, name, ...)   \
  static _Atomic(void *) found;   \
  void *at = atomic_load(&found); \
  if (!at) {                      \
    at = dlsym(RTLD_NEXT, #name); \
    if (!at) abort();             \
    atomic_store(&found, at);     \
  }                               \
  result (*real)(__VA_ARGS__) = (result(*)(__VA_ARGS__))at

#define MAKES(flags) ((flags)&O_CREAT || ((flags)&O_TMPFILE) == O_TMPFILE)
#define COUNT(flags)          \
  int mode = 0;               \
  if (MAKES(flags)) {         \
    va_list rest;             \
    va_start(rest, flags);    \
    mode = va_arg(rest, int); \
    va_end(rest);             \
    changed();                \
  } else {                    \
    opened();                 \
  }
#define OPEN(name)                             \
  int name(const char *path, int flags, ...) { \
    REAL(int, name, const char *, int, ...);   \
    COUNT(flags)                               \
    return real(path, flags, mode);            \
  }
#define OPENAT(name)                                       \
  int name(int folder, const char *path, int flags, ...) { \
    REAL(int, name, int, const char *, int, ...);          \
    COUNT(flags)                                           \
    return real(folder, path, flags, mode);                \
  }
OPEN(open)
OPEN(open64)
OPENAT(openat)
OPENAT(openat64)

DIR *opendir(const char *path) {
  REAL(DIR *, opendir, const char *);
  opened();
  return real(path);
}

#define CHANGE(name, parameters, arguments, ...) \
  int name parameters {                          \
    REAL(int, name, __VA_ARGS__);                \
    changed();                                   \
    return real arguments;                       \
  }
typedef const char *path;
CHANGE(rename, (path a, path b), (a, b), path, path)
CHANGE(renameat, (int x, path a, int y, path b), (x, a, y, b), int, path, int, path)
CHANGE(renameat2, (int x, path a, int y, path b, unsigned f), (x, a, y, b, f), int, path, int, path, unsigned)
CHANGE(link, (path a, path b), (a, b), path, path)
CHANGE(linkat, (int x, path a, int y, path b, int f), (x, a, y, b, f), int, path, int, path, int)
CHANGE(symlink, (path a, path b), (a, b), path, path)
CHANGE(symlinkat, (path a, int x, path b), (a, x, b), path, int, path)
CHANGE(unlink, (path a), (a), path)
CHANGE(unlinkat, (int x, path a, int f), (x, a, f), int, path, int)
CHANGE(rmdir, (path a), (a), path)
CHANGE(mkdir, (path a, mode_t m), (a, m), path, mode_t)
CHANGE(mkdirat, (int x, path a, mode_t m), (x, a, m), int, path, mode_t)

static long milliseconds(void) {
  struct rusage used;
  if (getrusage(RUSAGE_SELF, &used)) return 0;
  return (used.ru_utime.tv_sec + used.ru_stime.tv_sec) * 1000L + (used.ru_utime.tv_usec + used.ru_stime.tv_usec) / 1000;
}

static void tell(void) {
  const char *file = getenv("LARCH_FILE_COUNTS"), *test = getenv("NEXTEST_TEST_NAME");
  if (getpid() != process || !file || !test) return;
  char line[1024];
  unsigned open_calls = atomic_load(&opens), change_calls = atomic_load(&changes);
  int length = snprintf(line, sizeof line, "%s\t%u\t%u\t%ld\n", test, open_calls, change_calls, milliseconds());
  int to = open(file, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
  // One write, so that the lines of processes that end together stay whole. Nobody would
  // miss the line of a test that ran itself again, so a line that is lost fails it.
  if (to < 0 || length < 0 || length >= (int)sizeof line || write(to, line, (size_t)length) != length) {
    perror("larch: can't write the file calls of this test");
    _exit(101);
  }
  close(to);
}

__attribute__((constructor)) static void start(void) {
  const char *program = getenv("NEXTEST_BINARY_ID");
  if (!getenv("LARCH_FILE_COUNTS") || !program || strcmp(program, "larch-cli::bin/larch")) return;
  process = getpid();
  if (atexit(tell)) abort();
}
