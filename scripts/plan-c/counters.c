// macOS, single-threaded worker. Only counted runs load this library.
#include <fcntl.h>
#include <limits.h>
#include <malloc/malloc.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include <sys/uio.h>
#include <unistd.h>

struct counts {
    uint64_t reads, bytes, allocations, requested;
    int64_t live_delta, peak_delta;
};
static _Thread_local struct counts *current;
static _Thread_local const char *source;

void plan_c_count_phase(struct counts *out, const char *path) {
    source = path;
    current = out;
}

static ssize_t record(int fd, ssize_t size) {
    if (current && size > 0) {
        char path[PATH_MAX];
        size_t n = strlen(source);
        if (fcntl(fd, F_GETPATH, path) == 0 && !strncmp(source, path, n) &&
            (path[n] == 0 || path[n] == '-')) {
            current->reads++;
            current->bytes += size;
        }
    }
    return size;
}

static void *account(void *p, size_t size) {
    if (current && p) {
        current->allocations++;
        current->requested += size;
        current->live_delta += (int64_t)malloc_size(p);
        if (current->live_delta > current->peak_delta)
            current->peak_delta = current->live_delta;
    }
    return p;
}

static ssize_t counted_read(int fd, void *p, size_t n) {
    return record(fd, read(fd, p, n));
}
static ssize_t counted_pread(int fd, void *p, size_t n, off_t o) {
    return record(fd, pread(fd, p, n, o));
}
static ssize_t counted_readv(int fd, const struct iovec *p, int n) {
    return record(fd, readv(fd, p, n));
}
static ssize_t counted_preadv(int fd, const struct iovec *p, int n, off_t o) {
    return record(fd, preadv(fd, p, n, o));
}
static void *counted_malloc(size_t n) { return account(malloc(n), n); }
static void *counted_calloc(size_t n, size_t s) { return account(calloc(n,s), n*s); }
static void *counted_realloc(void *p, size_t n) {
    size_t prior = current && p ? malloc_size(p) : 0;
    void *result = realloc(p,n);
    if (current && result) current->live_delta -= (int64_t)prior;
    return account(result, n);
}
static void counted_free(void *p) {
    if (current && p) current->live_delta -= (int64_t)malloc_size(p);
    free(p);
}
static int counted_posix_memalign(void **p, size_t a, size_t n) {
    int result = posix_memalign(p,a,n);
    if (result == 0) account(*p,n);
    return result;
}

#define COUNT(fn) __attribute__((used,section("__DATA,__interpose"))) \
    static const void *binding_##fn[] = { counted_##fn, fn }
COUNT(read);
COUNT(pread);
COUNT(readv);
COUNT(preadv);
COUNT(malloc);
COUNT(free);
COUNT(calloc);
COUNT(realloc);
COUNT(posix_memalign);

// Bundled SQLite on Darwin calls these entry points directly.
static void *counted_malloc_zone_malloc(malloc_zone_t *zone, size_t n) {
    return account(malloc_zone_malloc(zone, n), n);
}
static void counted_malloc_zone_free(malloc_zone_t *zone, void *p) {
    if (current && p) current->live_delta -= (int64_t)malloc_size(p);
    malloc_zone_free(zone, p);
}
static void *counted_malloc_zone_realloc(malloc_zone_t *zone, void *p, size_t n) {
    size_t prior = current && p ? malloc_size(p) : 0;
    void *result = malloc_zone_realloc(zone, p, n);
    if (current && result) current->live_delta -= (int64_t)prior;
    return account(result, n);
}
COUNT(malloc_zone_malloc);
COUNT(malloc_zone_free);
COUNT(malloc_zone_realloc);
