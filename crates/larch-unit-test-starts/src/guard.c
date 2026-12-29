// Counts the programs that a test executable starts, and fails it for one that
// isn't on the list (docs/rust-testing.md, "Programs in unit tests").
//
// The functions here stand in for libc's in the executable that links this file,
// so they see the starts of larch's process runner, of `std::process::Command` and
// of every library in the executable. They call the real ones and change nothing
// for the test. What counts is a start that succeeded, and the end of the process
// tells the violations. One start is refused, and ends the process: an exec without
// a fork, which would replace the process and all that is known here.
//
// Between fork and exec only atomics, `stat` and `write` are used.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <pthread.h>
#include <spawn.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#ifdef __APPLE__
#include <mach-o/dyld.h>
#endif

// Written by build.rs from starts.tsv: `struct row { int group; const char *program; int least, most; }
// rows[ROWS]` and `const char *const groups[GROUPS]`.
#include "table.h"

#define VIOLATIONS 64
#define NAME 64
#define TEST 256
#define SAY(text) (void)!write(STDERR_FILENO, text, sizeof text - 1)

enum { FREE, TENTATIVE, DONE };

struct violation {
  atomic_int state;
  char program[NAME], thread[TEST];
};

// Shared with forked children, which count an exec before it.
static struct {
  atomic_int lost, twice, left;
  atomic_int counts[ROWS + 1];
  struct violation violations[VIOLATIONS];
} *shared;

static struct {
  atomic_int open, complete;
  atomic_uint generation;
} opened[GROUPS + 1];

// The allowance of a thread: that of the thread which made it, or one that
// `starting_programs` gave it.
struct allowance {
  int group;  // from 1, 0 for none
  unsigned generation;
  int owner;  // the thread that `starting_programs` gave it, not one made by it
  char by[NAME];  // the first named thread among those that made this one
};
static __thread struct allowance mine;

static pid_t process;
static dev_t own_device;
static ino_t own_file;

static int (*real_spawn)(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const[], char *const[]);
static int (*real_spawnp)(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const[], char *const[]);
static int (*real_execve)(const char *, char *const[], char *const[]);
static int (*real_execvp)(const char *, char *const[]);
static pid_t (*real_fork)(void);
static int (*real_thread)(pthread_t *, const pthread_attr_t *, void *(*)(void *), void *);

static const char *base(const char *path) {
  const char *slash = strrchr(path, '/');
  return slash ? slash + 1 : path;
}

// The name on the list: the last part of the path, `self` for this executable.
static const char *listed(const char *file) {
  struct stat found;
  if (strchr(file, '/') && !stat(file, &found) && found.st_dev == own_device && found.st_ino == own_file) return "self";
  return base(file);
}

static void copy(char *to, size_t size, const char *from) {
  size_t n = 0;
  for (; from[n] && n < size - 1; n++) to[n] = from[n];
  to[n] = 0;
}

// Remember the name of this thread for a report. The name of a test holds its module.
// Linux cuts it short, so there a worker keeps its maker's.
static void know_thread(void) {
  char name[NAME] = "";
  if (pthread_getname_np(pthread_self(), name, sizeof name)) return;
  if (strstr(name, "::") || !*mine.by) copy(mine.by, NAME, name);
}

// `starting_programs` tells its thread's allowance by a thread that it makes and
// waits for: safe Rust has no other way to call C. `starts:<n>` gives the thread's
// maker the allowance of group n, `stops:<n>` ends it, and so does `fails:<n>` in a
// test that panics.
static void obey(const char *name, struct allowance *maker) {
  int start = !strncmp(name, "starts:", 7), stop = !strncmp(name, "stops:", 6), fail = !strncmp(name, "fails:", 6);
  if (!start && !stop && !fail) return;
  int group = atoi(strchr(name, ':') + 1);
  if (group < 1 || group > GROUPS) return;
  if (!start) {
    atomic_store(&opened[group].complete, stop);
    atomic_store(&opened[group].open, 0);
    maker->group = maker->owner = 0;
  } else if (maker->group || atomic_exchange(&opened[group].open, 1)) {
    atomic_fetch_add(&shared->twice, 1);
  } else {
    maker->group = group;
    maker->owner = 1;
    maker->generation = atomic_fetch_add(&opened[group].generation, 1) + 1;
  }
}

// The row that allows this thread to start `program`, or -1.
static int row_of(const char *program) {
  if (!mine.group || !atomic_load(&opened[mine.group].open) || atomic_load(&opened[mine.group].generation) != mine.generation) return -1;
  for (int i = 0; i < ROWS; i++)
    if (rows[i].group == mine.group && !strcmp(rows[i].program, program)) return i;
  return -1;
}

static const char *asker(void) {
  if (mine.group) return groups[mine.group - 1];
  return *mine.by ? mine.by : "a thread without a name";
}

// Count a start: the counter or record to take back if it fails.
struct counted {
  atomic_int *counter;
  struct violation *violation;
};

static struct counted count(const char *program, int state) {
  int row = row_of(program);
  if (row >= 0) {
    atomic_fetch_add(&shared->counts[row], 1);
    return (struct counted){&shared->counts[row], NULL};
  }
  for (int i = 0; i < VIOLATIONS; i++) {
    struct violation *v = &shared->violations[i];
    int none = FREE;
    if (atomic_load(&v->state) != FREE || !atomic_compare_exchange_strong(&v->state, &none, TENTATIVE)) continue;
    copy(v->program, NAME, program);
    copy(v->thread, TEST, asker());
    atomic_store(&v->state, state);
    return (struct counted){NULL, v};
  }
  atomic_fetch_add(&shared->lost, 1);
  return (struct counted){&shared->lost, NULL};
}

static void take_back(struct counted it) {
  if (it.counter) atomic_fetch_sub(it.counter, 1);
  if (it.violation) atomic_store(&it.violation->state, FREE);
}

static void settle(void) {
  // A run that compares the stored answers of git with the installed one
  // (`make check-whole-run-git`) is no run of unit tests: git is what it is for.
  if (getpid() != process || getenv("LARCH_COLLECT_GIT")) return;
  int bad = 0;
  for (int i = 0; i < VIOLATIONS; i++)
    // A tentative one is an exec that didn't return, since its child is gone or runs the program.
    if (atomic_load(&shared->violations[i].state) != FREE) {
      fprintf(stderr, "larch-unit-test-starts: %s started %s, which isn't on its list\n", shared->violations[i].thread, shared->violations[i].program);
      bad = 1;
    }
  for (int i = 0; i < ROWS; i++) {
    int n = atomic_load(&shared->counts[i]);
    if (n > rows[i].most)
      fprintf(stderr, "larch-unit-test-starts: %s started %s %d times, at most %d are on its list\n", groups[rows[i].group - 1], rows[i].program, n, rows[i].most);
    else if (n < rows[i].least && atomic_load(&opened[rows[i].group].complete))
      fprintf(stderr, "larch-unit-test-starts: %s started %s %d times, at least %d are on its list: lower it\n", groups[rows[i].group - 1], rows[i].program, n, rows[i].least);
    else
      continue;
    bad = 1;
  }
  int lost = atomic_load(&shared->lost), twice = atomic_load(&shared->twice), left = atomic_load(&shared->left);
  if (lost) fprintf(stderr, "larch-unit-test-starts: and %d more starts\n", lost);
  if (twice) fprintf(stderr, "larch-unit-test-starts: a test had its allowance twice at a time\n");
  if (left) fprintf(stderr, "larch-unit-test-starts: a test ended without the end of its allowance\n");
  if (!bad && !lost && !twice && !left) return;
  fprintf(stderr, "larch-unit-test-starts: FAILED, whatever the tests say. A unit test starts no program: see docs/rust-testing.md, \"Programs in unit tests\"\n");
  fflush(NULL);
  _exit(101);
}

static void *real(const char *name) {
  void *found = dlsym(RTLD_NEXT, name);
  if (found) return found;
  fprintf(stderr, "larch-unit-test-starts: no %s\n", name);
  _exit(101);
}

static void set_up(void) {
  if (shared) return;
  char self[4096] = "/proc/self/exe";
#ifdef __APPLE__
  uint32_t size = sizeof self;
  if (_NSGetExecutablePath(self, &size)) *self = 0;
#endif
  struct stat found;
  void *page = mmap(NULL, sizeof *shared, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANON, -1, 0);
  if (page == MAP_FAILED || stat(self, &found) || atexit(settle)) {
    SAY("larch-unit-test-starts: can't watch the starts of programs\n");
    _exit(101);
  }
  own_device = found.st_dev;
  own_file = found.st_ino;
  process = getpid();
  real_spawn = real("posix_spawn");
  real_spawnp = real("posix_spawnp");
  real_execve = real("execve");
  real_execvp = real("execvp");
  real_fork = real("fork");
  real_thread = real("pthread_create");
  shared = page;
}

// Another constructor may make a thread before this one runs, so each function asks too.
__attribute__((constructor)) static void start(void) { set_up(); }

static int spawned(int result, const char *file) {
  if (!result) count(listed(file), DONE);
  return result;
}

int posix_spawn(pid_t *restrict pid, const char *restrict file, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *restrict attributes, char *const v[restrict], char *const env[restrict]) {
  set_up();
  know_thread();
  return spawned(real_spawn(pid, file, actions, attributes, v, env), file);
}

int posix_spawnp(pid_t *restrict pid, const char *restrict file, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *restrict attributes, char *const v[restrict], char *const env[restrict]) {
  set_up();
  know_thread();
  return spawned(real_spawnp(pid, file, actions, attributes, v, env), file);
}

// What the child needs is known before it is there: a thread's storage may be made on first use.
pid_t fork(void) {
  set_up();
  know_thread();
  return real_fork();
}

static struct counted before_exec(const char *file) {
  if (getpid() == process) {
    SAY("larch-unit-test-starts: FAILED: a test replaces its own process by ");
    (void)!write(STDERR_FILENO, file, strlen(file));
    SAY("\n");
    _exit(101);
  }
  return count(listed(file), TENTATIVE);
}

static int after_exec(struct counted it, int result) {
  int error = errno;
  take_back(it);
  errno = error;
  return result;
}

int execve(const char *file, char *const v[], char *const env[]) {
  struct counted it = before_exec(file);
  return after_exec(it, real_execve(file, v, env));
}

int execv(const char *file, char *const v[]) {
  extern char **environ;
  return execve(file, v, environ);
}

int execvp(const char *file, char *const v[]) {
  struct counted it = before_exec(file);
  return after_exec(it, real_execvp(file, v));
}

struct thread {
  void *(*run)(void *);
  void *argument;
  struct allowance given, *maker;
};

static void *begin(void *given) {
  struct thread thread = *(struct thread *)given;
  free(given);
  mine = thread.given;
  mine.owner = 0;
  void *result = thread.run(thread.argument);
  char name[NAME] = "";
  // The value of `starting_programs` was forgotten or put away: nobody has it now.
  if (mine.owner) {
    atomic_store(&opened[mine.group].open, 0);
    atomic_fetch_add(&shared->left, 1);
  }
  // Its maker waits for a thread of these names, so `maker` is still there.
  if (!pthread_getname_np(pthread_self(), name, sizeof name)) obey(name, thread.maker);
  return result;
}

int pthread_create(pthread_t *restrict id, const pthread_attr_t *restrict attributes, void *(*run)(void *), void *restrict argument) {
  set_up();
  know_thread();
  struct thread *thread = malloc(sizeof *thread);
  if (!thread) return EAGAIN;
  *thread = (struct thread){run, argument, mine, &mine};
  int result = real_thread(id, attributes, begin, thread);
  if (result) free(thread);
  return result;
}
