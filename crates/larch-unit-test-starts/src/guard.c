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
// Each start has a record of its own from before its launch: then it is decided
// whose start it is and whether that test has its allowance. Between fork and exec
// only atomics, `stat`, `clock_gettime` and `write` are used.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifdef __APPLE__
#include <mach-o/dyld.h>
#endif

// Written by build.rs from starts.tsv: `struct row { int group; const char *program; int least,
// most; } rows[ROWS]` and `const char *const groups[GROUPS]`.
#include "table.h"
#include "files.h"

#define STARTS 32768  // records of one process, those of failed launches too
#define LINES 64      // violations that are told one by one
#define NAME 256      // more than a file's name or a listed test's has
#define SAY(text) (void)!write(STDERR_FILENO, text, sizeof text - 1)

enum {
  CLAIMED,    // its maker writes it
  LAUNCHING,  // the real function runs
  FORKED,     // there is a child, which has not called exec
  EXECUTING,  // the child called exec: it became the program unless it says FAILED
  STARTED,
  FAILED,
  UNKNOWN,    // no state of a record: see outcome()
};

struct start {
  atomic_int state;
  atomic_int pid;     // of a forked child
  atomic_long since;  // milliseconds: when it became FORKED or EXECUTING
  int group;          // whose allowance was open at the launch, 0 for none
  char program[NAME], asker[NAME];
};

// Shared with forked children, which go on with a record of their parent.
static struct {
  atomic_int next, lost, twice, left;
  // How often each group was opened and closed: odd while it is open.
  atomic_uint opened[GROUPS + 1];
  atomic_int failed[GROUPS + 1];
  struct start starts[STARTS];
} *shared;

// The allowance of a thread: that of the thread which made it, or one that
// `starting_programs` gave it.
struct allowance {
  int group;       // from 1, 0 for none
  unsigned opening;  // the group's number when it was given: another one is another opening
  int owner;       // the thread that `starting_programs` gave it, not one made by it
  char by[64];     // the first named thread among those that made this one
};
static __thread struct allowance mine;
static __thread struct start *forked;  // in a forked child, its record

static pid_t process;
static pthread_t main_thread;
static int argument_count;
static char **arguments;
static dev_t own_device;
static ino_t own_file;
static int collects;  // answers of the installed git: see settle()

typedef void *(*thread_body)(void *);
static int (*real_spawn)(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const[], char *const[]);
static int (*real_spawnp)(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const[], char *const[]);
static int (*real_execve)(const char *, char *const[], char *const[]);
static int (*real_execvp)(const char *, char *const[]);
static pid_t (*real_fork)(void);
static int (*real_thread)(pthread_t *, const pthread_attr_t *, thread_body, void *);
static int (*real_join)(pthread_t, void **);
#ifdef __linux__
static int (*real_execvpe)(const char *, char *const[], char *const[]);
static int (*real_fexecve)(int, char *const[], char *const[]);
static int (*real_execveat)(int, const char *, char *const[], char *const[], int);
#endif

static long now(void) {
  struct timespec time;
  clock_gettime(CLOCK_MONOTONIC, &time);
  return time.tv_sec * 1000L + time.tv_nsec / 1000000;
}

static const char *base(const char *path) {
  const char *slash = strrchr(path, '/');
  return slash ? slash + 1 : path;
}

// The name on the list: the last part of the path, `self` for this executable alone.
static const char *listed(const char *file) {
  struct stat found;
  if (strchr(file, '/') && !stat(file, &found) && found.st_dev == own_device && found.st_ino == own_file) return "self";
  return strcmp(base(file), "self") ? base(file) : "another program named self";
}

static void copy(char *to, size_t size, const char *from) {
  size_t n = 0;
  for (; from[n] && n < size - 1; n++) to[n] = from[n];
  to[n] = 0;
}

// Remember the name of this thread for a report. The name of a test holds its module.
// Linux cuts it short, so there a worker keeps its maker's.
static void know_thread(void) {
  char name[sizeof mine.by] = "";
  if (pthread_getname_np(pthread_self(), name, sizeof name)) return;
  if (strstr(name, "::") || !*mine.by) copy(mine.by, sizeof mine.by, name);
}

// A new record of a start that this thread makes, or NULL when there is no room.
static struct start *record(void) {
  int at = atomic_fetch_add(&shared->next, 1);
  if (at >= STARTS) return NULL;
  struct start *start = &shared->starts[at];
  int open = mine.group && atomic_load(&shared->opened[mine.group]) == mine.opening;
  start->group = open ? mine.group : 0;
  copy(start->asker, NAME, mine.group ? groups[mine.group - 1] : *mine.by ? mine.by : "a thread without a name");
  return start;
}

static void now_is(struct start *start, int state) {
  if (!start) return;
  atomic_store(&start->since, now());
  atomic_store(&start->state, state);
}

// The row that allows a start, or -1.
static int row_of(const struct start *start) {
  for (int i = 0; i < ROWS; i++)
    if (start->group && rows[i].group == start->group && !strcmp(rows[i].program, start->program)) return i;
  return -1;
}

// `starting_programs` tells the allowance of its thread by the name of a thread that
// it makes and joins: safe Rust has no other way to call C. `starts:<n>` gives the
// thread that joins it the allowance of group n, `stops:<n>` ends that, and so does
// `fails:<n>` in a test that panics. Only that thread's own storage is written, by
// itself.
struct order {
  char word;  // the third letter of the name: a, o or i; 0 where there is none
  int group;
};

// What a thread leaves to the one that made it. Both hold it, since the number of a
// thread that was joined or detached can come again at once.
struct made {
  atomic_int holders;
  struct order order;
};
// The latest thread that this one made and didn't join: `starting_programs` joins its
// thread before it makes another.
static __thread struct {
  pthread_t thread;
  struct made *made;
} latest;

static void let_go(struct made *made) {
  if (made && atomic_fetch_sub(&made->holders, 1) == 1) free(made);
}

static struct order order_here(void) {
  static const char *const words[] = {"starts:", "stops:", "fails:"};
  const struct order none = {0};
  char name[sizeof mine.by] = "";
  if (pthread_getname_np(pthread_self(), name, sizeof name)) return none;
  for (int i = 0; i < 3; i++) {
    size_t length = strlen(words[i]);
    if (strncmp(name, words[i], length)) continue;
    // Digits alone, as the lint knows such a name.
    int group = 0;
    for (const char *digit = name + length; *digit; digit++) {
      if (*digit < '0' || *digit > '9') return none;
      group = group * 10 + *digit - '0';
      if (group > GROUPS) return none;
    }
    return group ? (struct order){words[i][2], group} : none;
  }
  return none;
}

static void obey(struct order order) {
  atomic_uint *opened = &shared->opened[order.group];
  if (order.word == 'a') {
    unsigned number = atomic_load(opened);
    if (mine.group || number % 2 || !atomic_compare_exchange_strong(opened, &number, number + 1)) {
      atomic_fetch_add(&shared->twice, 1);
      return;
    }
    mine.group = order.group;
    mine.opening = number + 1;
    mine.owner = 1;
  } else if (mine.owner && mine.group == order.group) {
    if (order.word == 'i') atomic_store(&shared->failed[order.group], 1);
    unsigned number = mine.opening;
    atomic_compare_exchange_strong(opened, &number, number + 1);
    mine.group = mine.owner = 0;
  }
}

// Whether the child `pid` is no more: also one that nobody waited for yet.
static int gone(pid_t pid) {
  siginfo_t end = {0};
  if (!waitid(P_PID, (id_t)pid, &end, WEXITED | WNOHANG | WNOWAIT)) return end.si_pid == pid;
  return kill(pid, 0) && errno == ESRCH;
}

// What became of a start: STARTED or FAILED, or UNKNOWN when it is still under way at the
// time `until`. An exec that didn't say within a second that it failed counts as started:
// one that fails later still, while its test no longer waits for it, is told by mistake.
static int outcome(struct start *start, long until) {
  for (;; usleep(500)) {
    int state = atomic_load(&start->state);
    if (state == STARTED || state == FAILED) return state;
    if (state == FORKED || state == EXECUTING) {
      pid_t pid = atomic_load(&start->pid);
      int ended = pid && gone(pid);
      if (ended || (state == EXECUTING && now() - atomic_load(&start->since) > 1000)) {
        state = atomic_load(&start->state);
        return state == EXECUTING || state == STARTED ? STARTED : FAILED;
      }
    }
    if (now() > until) return UNKNOWN;
  }
}

#define OPENS 1000   // the budget of a test that isn't on the list
#define CHANGES 500
#define FILES "larch-unit-test-files: "

// Whether the arguments name one test, as nextest does: a process for each test.
static const char *only_test(void) {
  const char *name = NULL;
  int exact = 0, names = 0;
  for (int i = 1; i < argument_count; i++) {
    if (!strcmp(arguments[i], "--exact")) exact = 1;
    else if (!strcmp(arguments[i], "--test-threads") || !strcmp(arguments[i], "--skip") || !strcmp(arguments[i], "--format")) i++;
    else if (*arguments[i] != '-') name = arguments[i], names++;
  }
  return exact && names == 1 ? name : NULL;
}

// The tests of this run, one a line, from this executable: its arguments and `--list`.
static char *listed_tests(const char *more) {
  extern char **environ;
  char self[4096] = "/proc/self/exe";
#ifdef __APPLE__
  uint32_t size = sizeof self;
  if (_NSGetExecutablePath(self, &size)) return NULL;
#endif
  char **v = calloc((size_t)argument_count + 5, sizeof *v), *text = NULL;
  int ends[2], n = 0;
  if (!v || pipe(ends)) return NULL;
  for (; n < argument_count; n++) v[n] = arguments[n];
  v[n++] = "--list", v[n++] = "--format", v[n++] = "terse";
  if (more) v[n++] = (char *)more;
  posix_spawn_file_actions_t actions;
  posix_spawn_file_actions_init(&actions);
  posix_spawn_file_actions_adddup2(&actions, ends[1], 1);
  posix_spawn_file_actions_addclose(&actions, ends[0]);
  posix_spawn_file_actions_addclose(&actions, ends[1]);
  pid_t pid;
  int error = real_spawn(&pid, self, &actions, NULL, v, environ), status = 1;
  close(ends[1]);
  if (!error) {
    size_t have = 0, room = 0;
    for (ssize_t got = 1; got > 0; have += got > 0 ? (size_t)got : 0) {
      if (room - have < 65536 && !(text = realloc(text, room += 1 << 20))) _exit(101);
      got = read(ends[0], text + have, room - have - 1);
    }
    text[have] = 0;
    if (waitpid(pid, &status, 0) != pid || status) free(text), text = NULL;
  }
  close(ends[0]);
  posix_spawn_file_actions_destroy(&actions);
  free(v);
  return text;
}

// The next name of a list, cut out of it, or NULL.
static char *next_test(char **rest) {
  for (char *line; (line = strsep(rest, "\n"));) {
    size_t length = strlen(line);
    if (length > 6 && !strcmp(line + length - 6, ": test")) return line[length - 6] = 0, line;
  }
  return NULL;
}

static int by_name(const void *name, const void *row) { return strcmp(name, ((const struct file_row *)row)->test); }

static int test_is_right(const char *name, int opens, int changes, FILE *to) {
  if (to) return fprintf(to, "%s\t%d\t%d\n", name, opens, changes) > 0;
  const struct file_row *row = bsearch(name, file_rows, FILE_ROWS, sizeof *row, by_name);
  int most_opens = row ? row->opens : OPENS, most_changes = row ? row->changes : CHANGES;
  if (opens <= most_opens && changes <= most_changes) {
    if (row && opens <= OPENS * 7 / 10 && changes <= CHANGES * 7 / 10)
      fprintf(stderr, FILES "%s makes %d opens and %d file changes, well under the budget: take its line out of files.tsv\n", name, opens, changes);
    return 1;
  }
  fprintf(stderr, FILES "%s makes %d opens and %d file changes, at most %d and %d are %s\n", name, opens, changes, most_opens, most_changes, row ? "on its line of files.tsv" : "the budget of a test");
  return 0;
}

static int files_are_right(void) {
  // With the installed git a test does more: that run is for its answers.
  if (collects) return 1;
  int made = files_tests(), wrong = 0, at = 0;
  const char *only = only_test(), *path = getenv("LARCH_FILE_COUNTS");
  FILE *to = path && *path ? fopen(path, "a") : NULL;
  if (only) {
    int opens = 0, changes = 0;
    for (int i = 0; i <= made; i++) opens += (int)atomic_load(&files_at(i)->opens), changes += (int)atomic_load(&files_at(i)->changes);
    wrong = !test_is_right(only, opens, changes, to);
  } else if (made) {
    char *all = listed_tests(NULL), *ignored = listed_tests("--ignored"), *rest = all, *left = ignored;
    const char *skip = ignored ? next_test(&left) : NULL;
    for (char *name; all && (name = next_test(&rest));) {
      if (skip && !strcmp(skip, name)) {
        skip = next_test(&left);
        continue;
      }
      if (++at <= made) wrong += !test_is_right(name, (int)atomic_load(&files_at(at)->opens), (int)atomic_load(&files_at(at)->changes), to);
    }
    // With one thread of tests they run on the main thread: nothing tells them apart there.
    if (at != made) fprintf(stderr, FILES "%d threads for %d tests: nobody knows which test opened what\n", made, at);
    free(all), free(ignored);
  }
  // A run that writes the counts judges none: it is there to make the list.
  if (to) return fclose(to), 1;
  if (wrong)
    fprintf(stderr, FILES "FAILED, whatever the tests say. Give the test the state it needs in place of the steps that lead there; or test the logic in larch-core; or move the test to the set that runs after the merge. See docs/rust-testing.md, \"File calls of unit tests\"\n");
  return !wrong;
}

static void settle(void) {
  if (getpid() != process) return;
  int counts[ROWS + 1] = {0}, violations = 0, bad = 0, unknown = 0;
  long until = now() + 10000;  // for all together
  // Those until now: a thread that goes on would keep this from its end.
  int all = atomic_load(&shared->next), lost = atomic_load(&shared->lost);
  for (int i = 0; i < STARTS && i < all; i++) {
    struct start *start = &shared->starts[i];
    int end = outcome(start, until);
    if (end == UNKNOWN) unknown++;
    if (end != STARTED) continue;
    int row = row_of(start);
    if (row >= 0) counts[row]++;
    // A run that compares the stored answers of git with the installed one
    // (`make check-whole-run-git`) is no run of unit tests: git is what it is for.
    else if (collects && !strcmp(start->program, "git"))
      continue;
    else if (++violations <= LINES)
      fprintf(stderr, "larch-unit-test-starts: %s started %s, which isn't on its list\n", start->asker, start->program);
  }
  for (int i = 0; i < ROWS; i++) {
    int n = counts[i], group = rows[i].group;
    if (n > rows[i].most)
      fprintf(stderr, "larch-unit-test-starts: %s started %s %d times, at most %d are on its list\n", groups[group - 1], rows[i].program, n, rows[i].most);
    // Also for a test that ends its process itself. One that panicked has perhaps not
    // come to all of its starts.
    else if (n < rows[i].least && atomic_load(&shared->opened[group]) && !atomic_load(&shared->failed[group]))
      fprintf(stderr, "larch-unit-test-starts: %s started %s %d times, at least %d are on its list: lower it\n", groups[group - 1], rows[i].program, n, rows[i].least);
    else
      continue;
    bad = 1;
  }
  int twice = atomic_load(&shared->twice), left = atomic_load(&shared->left);
  if (violations > LINES) fprintf(stderr, "larch-unit-test-starts: and %d more starts\n", violations - LINES);
  if (lost) fprintf(stderr, "larch-unit-test-starts: there was no room for %d more starts\n", lost);
  if (unknown) fprintf(stderr, "larch-unit-test-starts: %d launches were still under way ten seconds after the tests, so nobody knows what they started\n", unknown);
  if (twice) fprintf(stderr, "larch-unit-test-starts: a test had its allowance twice at a time\n");
  if (left) fprintf(stderr, "larch-unit-test-starts: a test ended without the end of its allowance\n");
  int files_right = files_are_right();
  if (!bad && !violations && !lost && !unknown && !twice && !left) {
    if (files_right) return;
    fflush(NULL);
    _exit(101);
  }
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
  main_thread = pthread_self();
  const char *file = getenv("LARCH_COLLECT_GIT");
  collects = file && *file;
  real_spawn = real("posix_spawn");
  real_spawnp = real("posix_spawnp");
  real_execve = real("execve");
  real_execvp = real("execvp");
  real_fork = real("fork");
  real_thread = real("pthread_create");
  real_join = real("pthread_join");
#ifdef __linux__
  real_execvpe = real("execvpe");
  real_fexecve = real("fexecve");
  real_execveat = dlsym(RTLD_NEXT, "execveat");  // since glibc 2.34
#endif
  shared = page;
}

// Another constructor may make a thread before this one runs, so each function asks too.
// Both systems give it the arguments of the process.
__attribute__((constructor)) static void start(int count, char **values) {
  argument_count = count;
  arguments = values;
  set_up();
}

// `larch-test-support` writes the scripts of tests on Linux by another process, whichever
// test comes first: the forked child of another thread may hold a file of this process
// open, and Linux runs no file that is open for writing. That one is known by its path and
// by the name that it is given for itself.
static int writes_scripts(const char *file, char *const v[]) {
#ifdef __linux__
  return !strcmp(file, "/bin/cp") && v && v[0] && !strcmp(v[0], "larch-test-support/cp");
#else
  (void)file, (void)v;
  return 0;
#endif
}

static struct start *launch(const char *file) {
  know_thread();
  struct start *start = record();
  if (!start) return NULL;
  copy(start->program, NAME, listed(file));
  now_is(start, LAUNCHING);
  return start;
}

static int launched(struct start *start, int result) {
  if (!start && !result) atomic_fetch_add(&shared->lost, 1);
  now_is(start, result ? FAILED : STARTED);
  return result;
}

int posix_spawn(pid_t *restrict pid, const char *restrict file, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *restrict attributes, char *const v[restrict], char *const env[restrict]) {
  set_up();
  if (writes_scripts(file, v)) return real_spawn(pid, file, actions, attributes, v, env);
  struct start *start = launch(file);
  return launched(start, real_spawn(pid, file, actions, attributes, v, env));
}

int posix_spawnp(pid_t *restrict pid, const char *restrict file, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *restrict attributes, char *const v[restrict], char *const env[restrict]) {
  set_up();
  if (writes_scripts(file, v)) return real_spawnp(pid, file, actions, attributes, v, env);
  struct start *start = launch(file);
  return launched(start, real_spawnp(pid, file, actions, attributes, v, env));
}

// What the child needs is known before it is there: a thread's storage may be made on first use.
pid_t fork(void) {
  set_up();
  know_thread();
  struct start *start = record(), *before = forked;
  forked = start;
  now_is(start, FORKED);
  pid_t pid = real_fork();
  if (!pid) return pid;
  int error = errno;
  forked = before;
  if (start && pid > 0) atomic_store(&start->pid, pid);
  if (start && pid < 0) now_is(start, FAILED);
  errno = error;
  return pid;
}

static void before_exec(const char *file, char *const v[]) {
  if (getpid() == process) {
    SAY("larch-unit-test-starts: FAILED: a test replaces its own process by ");
    (void)!write(STDERR_FILENO, file, strlen(file));
    SAY("\n");
    _exit(101);
  }
  if (writes_scripts(file, v)) {
    now_is(forked, FAILED);
    return;
  }
  if (forked) {
    copy(forked->program, NAME, listed(file));
    atomic_store(&forked->pid, getpid());
  } else {
    atomic_fetch_add(&shared->lost, 1);
  }
  now_is(forked, EXECUTING);
}

static int after_exec(const char *file, char *const v[], int result) {
  int error = errno;
  if (!forked && !writes_scripts(file, v)) atomic_fetch_sub(&shared->lost, 1);
  now_is(forked, FAILED);
  errno = error;
  return result;
}

int execve(const char *file, char *const v[], char *const env[]) {
  before_exec(file, v);
  return after_exec(file, v, real_execve(file, v, env));
}

int execv(const char *file, char *const v[]) {
  extern char **environ;
  return execve(file, v, environ);
}

int execvp(const char *file, char *const v[]) {
  before_exec(file, v);
  return after_exec(file, v, real_execvp(file, v));
}

#ifdef __linux__
int execvpe(const char *file, char *const v[], char *const env[]) {
  before_exec(file, v);
  return after_exec(file, v, real_execvpe(file, v, env));
}

int fexecve(int file, char *const v[], char *const env[]) {
  before_exec("a file that is open", v);
  return after_exec("", v, real_fexecve(file, v, env));
}

int execveat(int directory, const char *file, char *const v[], char *const env[], int flags) {
  before_exec(*file ? file : "a file that is open", v);
  if (!real_execveat) errno = ENOSYS;
  return after_exec(file, v, real_execveat ? real_execveat(directory, file, v, env, flags) : -1);
}
#endif

struct thread {
  struct counts *files;
  thread_body run;
  void *argument;
  struct allowance given;
  struct made *made;
};

static void *begin(void *given) {
  struct thread thread = *(struct thread *)given;
  free(given);
  mine = thread.given;
  files_are(thread.files);
  mine.owner = 0;
  void *result = thread.run(thread.argument);
  // The value of `starting_programs` was forgotten or put away: nobody has it now.
  if (mine.owner) {
    atomic_fetch_add(&shared->left, 1);
    obey((struct order){.word = 'o', .group = mine.group});
  }
  let_go(latest.made);
  latest.made = NULL;
  thread.made->order = order_here();
  let_go(thread.made);
  return result;
}

int pthread_create(pthread_t *restrict id, const pthread_attr_t *restrict attributes, void *(*run)(void *), void *restrict argument) {
  set_up();
  know_thread();
  struct thread *thread = malloc(sizeof *thread);
  struct made *made = malloc(sizeof *made);
  if (!thread || !made) {
    free(thread);
    free(made);
    return EAGAIN;
  }
  *made = (struct made){2, {0}};
  // libtest makes the thread of each test on the main thread, in the order of `--list`.
  struct counts *files = pthread_equal(pthread_self(), main_thread) ? files_of_new_test() : files_here();
  *thread = (struct thread){files, run, argument, mine, made};
  int result = real_thread(id, attributes, begin, thread);
  if (result) {
    free(thread);
    free(made);
    return result;
  }
  let_go(latest.made);
  latest.thread = *id;
  latest.made = made;
  return 0;
}

int pthread_join(pthread_t id, void **result) {
  set_up();
  // Known before the join: afterwards the number may be another thread's.
  struct made *made = latest.made && pthread_equal(latest.thread, id) ? latest.made : NULL;
  if (made) latest.made = NULL;
  int error = real_join(id, result);
  if (!error && made && made->order.word) obey(made->order);
  let_go(made);
  return error;
}
