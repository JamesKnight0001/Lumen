
/* ---- The memory of tensors, in src/tensor_memory.rs too ------------------
   The memory of the machine is the limit for one tensor. malloc is not asked
   first: Linux may promise more than there is, and end the process when it
   uses the memory. */

/* The bytes of memory of this machine, or the address space where the system
   does not say. */
static uint64_t rt_machine_memory(void) {
    static uint64_t known;
    uint64_t bytes = __atomic_load_n(&known, __ATOMIC_RELAXED);
    if (bytes) return bytes;
#ifdef _WIN32
    MEMORYSTATUSEX status;
    status.dwLength = sizeof status;
    if (GlobalMemoryStatusEx(&status)) bytes = status.ullTotalPhys;
#elif defined(_SC_PHYS_PAGES) && defined(_SC_PAGESIZE) && !defined(__wasi__)
    long pages = sysconf(_SC_PHYS_PAGES), page = sysconf(_SC_PAGESIZE);
    if (pages > 0 && page > 0) bytes = (uint64_t)pages * (uint64_t)page;
#endif
    if (!bytes || bytes > SIZE_MAX / 2) bytes = SIZE_MAX / 2;
    __atomic_store_n(&known, bytes, __ATOMIC_RELAXED);
    return bytes;
}

static void rt_tensor_too_large(const char *who) {
    static LUMEN_TLS char message[192];
    snprintf(message, sizeof message,
             "%s: the tensor is larger than the %llu bytes of memory of this machine; use a smaller shape",
             who, (unsigned long long)rt_machine_memory());
    lumen_die(message);
}

/* The number of elements in a tensor with these dimensions and `size` bytes
   per element, or an error when it does not fit in the machine. */
static size_t rt_tensor_count(const size_t *shape, size_t nd, size_t size, const char *who) {
    size_t most = (size_t)(rt_machine_memory() / size), count = 1;
    int empty = 0;
    for (size_t i = 0; i < nd; i++) {
        if (shape[i] > most) rt_tensor_too_large(who);
        empty |= !shape[i];
    }
    if (empty) return 0;
    for (size_t i = 0; i < nd; i++) {
        if (shape[i] > most / count) rt_tensor_too_large(who);
        count *= shape[i];
    }
    return count;
}

static void rt_tensor_no_memory(size_t bytes, const char *who) {
    static LUMEN_TLS char message[192];
    snprintf(message, sizeof message, "%s: not enough free memory for a tensor of %llu bytes",
             who, (unsigned long long)bytes);
    lumen_die(message);
}

/* A buffer for `count` elements. A caught error releases it, until
   `rt_scratch_forget` gives it to a tensor. */
static void *rt_tensor_buffer(size_t count, size_t size, int zeroed, const char *who) {
    if (count > rt_machine_memory() / size) rt_tensor_too_large(who);
    if (!count) count = 1;
    void *p = zeroed ? calloc(count, size) : malloc(count * size);
    if (!p) rt_tensor_no_memory(count * size, who);
    return rt_scratch_add(p);
}
