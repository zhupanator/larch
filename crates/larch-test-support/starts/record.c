// Records every program that a process of a test run starts (docs/test-program-starts.md).
//
// `count-starts` builds this file twice:
// - as a library, which DYLD_INSERT_LIBRARIES puts into each process. It writes a
//   line for each start, and passes itself on to what is started, even when the
//   caller gives that an environment of its own;
// - with -DSHIM as a program, linked under the name of every program on PATH.
//   macOS's own programs, such as /bin/sh, run without the library. What these
//   start by name reaches the shim, which writes the line, puts the library back
//   and becomes the program.
//
// A line has four fields, divided by tabs: the program that asked, the test, the
// program started, and its subcommand.
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <libproc.h>
#include <limits.h>
#include <mach-o/dyld.h>
#include <pthread.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define LIBRARY "DYLD_INSERT_LIBRARIES="
#define TEST "LARCH_STARTS_TEST="

// The folder of the recorder: the library, `starts.tsv`, `bin` with the shims, and
// `real` with a link to the program that each shim hides.
static char folder[PATH_MAX];

static const char *base(const char *path) {
  const char *slash = strrchr(path, '/');
  return slash ? slash + 1 : path;
}

// The first argument that is neither an option nor the value of git's -C or -c.
static const char *subcommand(char *const v[]) {
  for (int i = 1; v && v[0] && v[i]; i++) {
    if (!strcmp(v[i], "-C") || !strcmp(v[i], "-c")) {
      if (!v[++i]) break;
      continue;
    }
    if (v[i][0] != '-') return strpbrk(v[i], "\t\n/ ") || strlen(v[i]) > 40 ? "(other)" : v[i];
  }
  return "-";
}

static void record(const char *by, const char *test, const char *program, char *const v[]) {
  char log[PATH_MAX + 16], line[1024];
  snprintf(log, sizeof log, "%s/starts.tsv", folder);
  int n = snprintf(line, sizeof line, "%.200s\t%.400s\t%.200s\t%s\n", by, test && *test ? test : "-", base(program), subcommand(v));
  int fd = open(log, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0644);
  if (fd < 0 || write(fd, line, (size_t)n) != n) {
    // A count that lost a start is wrong, so the run must not look whole.
    static const char lost[] = "count-starts: a start was not recorded\n";
    write(STDERR_FILENO, lost, sizeof lost - 1);
  }
  if (fd >= 0) close(fd);
}

static int of_macos(const char *path) {
  static const char *const folders[] = {"/bin/", "/sbin/", "/System/", "/usr/"};
  if (!strncmp(path, "/usr/local/", 11)) return 0;
  for (size_t i = 0; i < sizeof folders / sizeof *folders; i++)
    if (!strncmp(path, folders[i], strlen(folders[i]))) return 1;
  return 0;
}

// Whether `program` may start with the library in it. System Integrity Protection
// takes the library out of macOS's own programs. Where that is off, as on GitHub's
// Macs, they end at once instead: they are built for arm64e, and the library isn't.
// So the library is never passed to one, and a count is the same on both.
static int takes_library(const char *program) {
  if (!program) return 0;  // on no PATH, so at most in libc's own /usr/bin and /bin
  int fd = open(program, O_RDONLY | O_CLOEXEC);
  if (fd < 0) return 1;
  char path[PATH_MAX] = "", head[PATH_MAX] = "";
  ssize_t n = read(fd, head, sizeof head - 1);
  int own = !fcntl(fd, F_GETPATH, path) && of_macos(path);
  close(fd);
  if (own) return 0;
  if (n < 2) return 1;
  if (!strncmp(head, "#!", 2)) {
    // The system starts the interpreter of a script.
    char *interpreter = head + 2 + strspn(head + 2, " \t");
    interpreter[strcspn(interpreter, " \t\r\n")] = 0;
    return !of_macos(interpreter);
  }
  // A script without a `#!` line is text, and libc gives it to /bin/sh.
  return (unsigned char)head[0] >= 0x80;
}

#ifdef SHIM

extern char **environ;

int main(int count, char *v[]) {
  (void)count;
  char self[PATH_MAX], link[2 * PATH_MAX], program[PATH_MAX], library[PATH_MAX + 64], parent[2 * MAXCOMLEN + 1] = "";
  uint32_t size = sizeof self;
  if (_NSGetExecutablePath(self, &size) || !realpath(self, folder)) return 126;
  char name[NAME_MAX + 1];
  strlcpy(name, base(folder), sizeof name);
  *strrchr(folder, '/') = 0;  // the shim's name
  *strrchr(folder, '/') = 0;  // `bin`
  // The caller chose the program by its own PATH, so PATH here says nothing.
  snprintf(link, sizeof link, "%s/real/%s", folder, name);
  ssize_t n = readlink(link, program, sizeof program - 1);
  if (n < 0) {
    perror(link);
    return 126;
  }
  program[n] = 0;
  // With the library still there, the caller has it too and wrote the line.
  if (!getenv("DYLD_INSERT_LIBRARIES")) {
    proc_name(getppid(), parent, sizeof parent);
    record(*parent ? parent : "(unknown)", getenv("LARCH_STARTS_TEST"), program, v);
  }
  if (takes_library(program)) {
    snprintf(library, sizeof library, "%s/record.dylib", folder);
    setenv("DYLD_INSERT_LIBRARIES", library, 1);
  } else {
    unsetenv("DYLD_INSERT_LIBRARIES");
  }
  execve(program, v, environ);
  // A script without a `#!` line, which a shell would run itself.
  if (errno == ENOEXEC) execvp(program, v);
  perror(program);
  return 126;
}

#else

// The wrappers of libc call each other, once for each folder of PATH. One start is one line.
static __thread int inside;

__attribute__((constructor)) static void start(void) {
  Dl_info info;
  if (dladdr((const void *)start, &info) && realpath(info.dli_fname, folder)) *strrchr(folder, '/') = 0;
  // A shim with the library in it was recorded by its caller.
  char self[PATH_MAX], shims[PATH_MAX];
  uint32_t size = sizeof self;
  snprintf(shims, sizeof shims, "%s/bin/", folder);
  if (!_NSGetExecutablePath(self, &size) && !strncmp(self, shims, strlen(shims))) inside = 1;
}

// The program that an exec of `file` finds, on `path` for a name. NULL for none.
static const char *found(const char *path, const char *file, char program[PATH_MAX]) {
  if (strchr(file, '/')) return access(file, X_OK) == 0 ? file : NULL;
  while (path && *path) {
    size_t n = strcspn(path, ":");
    snprintf(program, PATH_MAX, "%.*s/%s", (int)n, path, file);
    if (access(program, X_OK) == 0) return program;
    path += n;
    if (*path) path++;
  }
  return NULL;
}

static const char *variable(char *const env[], const char *name) {
  size_t n = strlen(name);
  for (int i = 0; env && env[i]; i++)
    if (!strncmp(env[i], name, n)) return env[i] + n;
  return NULL;
}

// The test whose thread, at any remove, made this one. Empty for none.
static __thread char made_by[256];

// The test on whose thread this runs, else the one whose thread made this one, else the one that started this process.
// Rust names a test's thread by the test, whose name holds its module.
static const char *test_of(char *const env[], char *name, size_t size) {
  extern char ***_NSGetEnviron(void);
  if (!pthread_getname_np(pthread_self(), name, size) && strstr(name, "::")) return name;
  if (*made_by) return made_by;
  const char *given = variable(env, TEST);
  return given ? given : variable(*_NSGetEnviron(), TEST);
}

// The environment `env` for a start of `program`, written into `out`: with the test
// in it, and with the library if the program takes it.
static void with_recorder(char *const env[], const char *program, const char *test, char **out, char *library, char *name) {
  int n = 0;
  for (int i = 0; env && env[i]; i++)
    if (strncmp(env[i], LIBRARY, sizeof LIBRARY - 1) && strncmp(env[i], TEST, sizeof TEST - 1)) out[n++] = env[i];
  if (takes_library(program)) {
    snprintf(library, PATH_MAX + 64, LIBRARY "%s/record.dylib", folder);
    out[n++] = library;
  }
  if (test) {
    snprintf(name, 512, TEST "%s", test);
    out[n++] = name;
  }
  out[n] = NULL;
}

static int length(char *const env[]) {
  int n = 0;
  while (env && env[n]) n++;
  return n;
}

// Between fork and exec nothing here may allocate, so all of it is on the stack.
#define PREPARED(env, program)                                                     \
  char thread[256] = "", library[PATH_MAX + 64], name[512];                        \
  const char *test = test_of(env, thread, sizeof thread);                          \
  char *with[length(env) + 3];                                                     \
  with_recorder(env, program, test, with, library, name)

static int my_spawn(pid_t *pid, const char *file, const posix_spawn_file_actions_t *a, const posix_spawnattr_t *t, char *const v[], char *const env[]) {
  if (inside) return posix_spawn(pid, file, a, t, v, env);
  PREPARED(env, file);
  int rc = posix_spawn(pid, file, a, t, v, with);
  if (!rc) record(getprogname(), test, file, v);
  return rc;
}

static int my_spawnp(pid_t *pid, const char *file, const posix_spawn_file_actions_t *a, const posix_spawnattr_t *t, char *const v[], char *const env[]) {
  char on_path[PATH_MAX];
  PREPARED(env, found(getenv("PATH"), file, on_path));
  inside++;
  int rc = posix_spawnp(pid, file, a, t, v, with);
  inside--;
  if (!rc) record(getprogname(), test, file, v);
  return rc;
}

// An exec that works never returns, so the line is written before it.
static int my_execve(const char *file, char *const v[], char *const env[]) {
  if (inside) return execve(file, v, env);
  PREPARED(env, file);
  if (access(file, X_OK) == 0) record(getprogname(), test, file, v);
  return execve(file, v, with);
}

static int my_execvp(const char *file, char *const v[]) {
  extern char **environ;
  char on_path[PATH_MAX];
  const char *program = found(getenv("PATH"), file, on_path);
  PREPARED(environ, program);
  char **before = environ;
  if (program) record(getprogname(), test, file, v);
  environ = with;
  inside++;
  int rc = execvp(file, v);
  inside--;
  environ = before;
  return rc;
}

static int my_execv(const char *file, char *const v[]) {
  extern char **environ;
  return my_execve(file, v, environ);
}

struct thread {
  void *(*run)(void *);
  void *argument;
  char test[sizeof made_by];
};

static void *begin(void *given) {
  struct thread thread = *(struct thread *)given;
  free(given);
  strlcpy(made_by, thread.test, sizeof made_by);
  return thread.run(thread.argument);
}

static int my_thread(pthread_t *id, const pthread_attr_t *attributes, void *(*run)(void *), void *argument) {
  char name[sizeof made_by] = "";
  const char *test = test_of(NULL, name, sizeof name);
  struct thread *thread = test ? malloc(sizeof *thread) : NULL;
  if (!thread) return pthread_create(id, attributes, run, argument);
  *thread = (struct thread){run, argument, ""};
  strlcpy(thread->test, test, sizeof thread->test);
  int rc = pthread_create(id, attributes, begin, thread);
  if (rc) free(thread);
  return rc;
}

#define REPLACE(new, old) \
  __attribute__((used, section("__DATA,__interpose"))) static const struct { const void *n, *o; } pair_##old = {(const void *)new, (const void *)old}
REPLACE(my_spawn, posix_spawn);
REPLACE(my_spawnp, posix_spawnp);
REPLACE(my_execve, execve);
REPLACE(my_execv, execv);
REPLACE(my_execvp, execvp);
REPLACE(my_thread, pthread_create);

#endif
