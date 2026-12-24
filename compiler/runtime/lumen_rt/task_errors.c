/* Errors of spawned tasks that nobody awaited. The event loop finds them (see
   src/async_lower/runtime.rs); src/task_errors.rs does the same for `lumen
   run`. */

/* The line of the last error that a `try` caught. */
LumenVal lumen_async_error_line(void) { return lumen_from_int(lumen_caught_line); }

/* One line on stderr: the place of the error and its text. */
LumenVal lumen_async_report_error(LumenVal error, LumenVal line_v) {
    int64_t line = lumen_to_int(line_v);
    LumenVal shown = lumen_to_str(error);
    LumenStr *text = (LumenStr *)unbox_ptr(shown);
    fflush(stdout);
    fputs("error in a task that nobody awaited", stderr);
    size_t id = (size_t)(line >> LUMEN_LINE_BITS);
    int number = (int)(line & ((1 << LUMEN_LINE_BITS) - 1));
    if (number && id < lumen_src_nfiles) fprintf(stderr, " at %s:%d", lumen_src_files[id].path, number);
    else if (number) fprintf(stderr, " at line %d", number);
    fputs(": ", stderr);
    fwrite(text->data, 1, text->len, stderr);
    fputc('\n', stderr);
    return lumen_nil();
}
