// The counts of files.c, for guard.c.
#include <stdatomic.h>
struct counts {
  _Alignas(64) atomic_uint opens;  // tests run side by side: no line of memory is shared
  atomic_uint changes;
};
struct counts *files_here(void);         // those of this thread
void files_are(struct counts *of);       // a new thread has its maker's
struct counts *files_of_new_test(void);  // for a thread that the main thread makes
int files_tests(void);
struct counts *files_at(int test);  // from 1
