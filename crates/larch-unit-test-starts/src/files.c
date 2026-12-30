// Counts for each test the calls that open or change a file (docs/rust-testing.md,
// "File calls of unit tests"). The functions here stand in for libc's, as those of
// guard.c do, and call the real ones. They refuse nothing.
#define _GNU_SOURCE
#include "files.h"

#include <dirent.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>
#ifdef __APPLE__
#include <sys/clonefile.h>
#endif

#define TESTS 16384
static struct counts tests[TESTS + 1];  // 0: no test's
static atomic_int made;
static __thread struct counts *mine = tests;

struct counts *files_here(void) { return mine; }
void files_are(struct counts *of) { mine = of; }
struct counts *files_of_new_test(void) {
  int at = atomic_fetch_add(&made, 1) + 1;
  return &tests[at <= TESTS ? at : 0];
}
int files_tests(void) { return atomic_load(&made); }
struct counts *files_at(int test) { return &tests[test]; }

static void opened(void) { atomic_fetch_add_explicit(&mine->opens, 1, memory_order_relaxed); }
static void changed(void) { atomic_fetch_add_explicit(&mine->changes, 1, memory_order_relaxed); }

// The real function, found at the first call: that may come before any constructor.
#define REAL(result, name, ...)                       \
  static _Atomic(void *) found;                       \
  void *at = atomic_load(&found);                     \
  if (!at) {                                          \
    at = dlsym(RTLD_NEXT, #name);                     \
    if (!at) abort();                                 \
    atomic_store(&found, at);                         \
  }                                                   \
  result (*real)(__VA_ARGS__) = (result(*)(__VA_ARGS__))at

#ifdef O_TMPFILE
#define MAKES(flags) ((flags)&O_CREAT || ((flags)&O_TMPFILE) == O_TMPFILE)
#else
#define MAKES(flags) ((flags)&O_CREAT)
#endif
#define COUNT(flags)                \
  int mode = 0;                     \
  if (MAKES(flags)) {               \
    va_list rest;                   \
    va_start(rest, flags);          \
    mode = va_arg(rest, int);       \
    va_end(rest);                   \
    changed();                      \
  } else {                          \
    opened();                       \
  }
#define OPEN(name)                               \
  int name(const char *path, int flags, ...) {   \
    REAL(int, name, const char *, int, ...);     \
    COUNT(flags)                                 \
    return real(path, flags, mode);              \
  }
#define OPENAT(name)                                       \
  int name(int folder, const char *path, int flags, ...) { \
    REAL(int, name, int, const char *, int, ...);          \
    COUNT(flags)                                           \
    return real(folder, path, flags, mode);                \
  }
OPEN(open)
OPENAT(openat)
#ifdef __linux__
OPEN(open64)
OPENAT(openat64)
#endif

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
CHANGE(link, (path a, path b), (a, b), path, path)
CHANGE(linkat, (int x, path a, int y, path b, int f), (x, a, y, b, f), int, path, int, path, int)
CHANGE(symlink, (path a, path b), (a, b), path, path)
CHANGE(unlink, (path a), (a), path)
CHANGE(unlinkat, (int x, path a, int f), (x, a, f), int, path, int)
CHANGE(rmdir, (path a), (a), path)
CHANGE(mkdir, (path a, mode_t m), (a, m), path, mode_t)
CHANGE(mkdirat, (int x, path a, mode_t m), (x, a, m), int, path, mode_t)
#ifdef __APPLE__
CHANGE(renamex_np, (path a, path b, unsigned f), (a, b, f), path, path, unsigned)
CHANGE(renameatx_np, (int x, path a, int y, path b, unsigned f), (x, a, y, b, f), int, path, int, path, unsigned)
CHANGE(clonefile, (path a, path b, uint32_t f), (a, b, f), path, path, uint32_t)
CHANGE(fclonefileat, (int x, int y, path b, uint32_t f), (x, y, b, f), int, int, path, uint32_t)
#else
CHANGE(renameat2, (int x, path a, int y, path b, unsigned f), (x, a, y, b, f), int, path, int, path, unsigned)
#endif
