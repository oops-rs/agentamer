// Known short reads exercise source and sidecar matching in the injected library.
#include <assert.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <stdint.h>
#include <sys/uio.h>
#include <unistd.h>

int main(int argc, char **argv) {
    assert(argc == 4);
    void (*phase)(void *, const char *) = dlsym(RTLD_DEFAULT, "plan_c_count_phase");
    assert(phase);
    int source = open(argv[1], O_RDONLY);
    int wal = open(argv[2], O_RDONLY);
    int unrelated = open(argv[3], O_RDONLY);
    uint64_t counts[6] = {0};
    char data[64];
    struct iovec vec = {data, sizeof(data)};
    phase(counts, argv[1]);
    assert(read(source, data, 2) == 2);
    assert(readv(source, &vec, 1) == 3);
    assert(read(source, data, 1) == 0);
    assert(pread(wal, data, 1, 0) == 1);
    assert(preadv(wal, &vec, 1, 1) == 4);
    assert(read(unrelated, data, sizeof(data)) == 5);
    phase(NULL, NULL);
    assert(pread(source, data, 1, 0) == 1);
    assert(counts[0] == 4 && counts[1] == 10);
}
