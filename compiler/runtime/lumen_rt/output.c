/* What happens when nobody reads the output any more, as in
   `program | head -1`: the program ends without a message and with the exit code
   that shells show for a program that SIGPIPE ended. src/output.rs does the
   same for `lumen`. */
#include <errno.h>
#define EXIT_NO_READER 141

/* Only in a program: a DLL must not end the process of its host. */
static int lumen_owns_output;

static void output_failed(FILE *stream) {
    int error = errno;
    clearerr(stream);
    if (!lumen_owns_output) return;
#ifdef _WIN32
    /* The C library has no number of its own for "the pipe is being closed". */
    if (error == EINVAL) error = EPIPE;
#endif
    if (error == EPIPE) _Exit(EXIT_NO_READER);
    /* A Windows program without a console has no output at all. */
    if (error == EBADF || stream == stderr) return;
    fprintf(stderr, "error: cannot write the output: %s\n", strerror(error));
    _Exit(1);
}

/* After every write to stdout or stderr that can be the last one for a while. */
static inline void output_check(FILE *stream) {
    if (ferror(stream)) output_failed(stream);
}

static void output_flush(FILE *stream) {
    fflush(stream);
    output_check(stream);
}

static void output_flush_at_exit(void) { output_flush(stdout); }
