
/* ---- type annotations ---------------------------------------------------
   Checks of values that the compiler could not compare with their annotation.
   src/typecheck/contracts.rs describes the short form of a type and does the
   same for the interpreters. */

/* The rest of `form` after its first type. */
static const char *type_form_skip(const char *form) {
    switch (*form++) {
    case 'L': case '?': return type_form_skip(form);
    case 'M': return type_form_skip(type_form_skip(form));
    case 'T':
        while (*form != ')') form = type_form_skip(form);
        return form + 1;
    case 'S':
    case 'G':
        while (*form != ';') form++;
        return form + 1;
    default: return form;
    }
}

/* What did not fit: its description, and where in the value it is. */
typedef struct {
    char what[128];
    char path[256];
    int left; /* items that the check may still look at */
} LumenMisfit;

static const char *type_shown(LumenVal v) {
    if (is_double(v)) return "float";
    if (is_int(v)) return "int";
    if (lumen_is_bool(v)) return "bool";
    if (lumen_is_nil(v)) return "nil";
    if (!lumen_is_ptr(v)) return "unknown";
    switch (((LumenObj *)unbox_ptr(v))->kind) {
    case OBJ_STR: return "str";
    case OBJ_LIST: return "list";
    case OBJ_MAP: return "map";
    case OBJ_FUNC: return "fn";
    case OBJ_STRUCT: return lumen_source_name(((LumenStruct *)unbox_ptr(v))->name);
    default: return "cbuf";
    }
}

/* Put `step` in front of the path. */
static int misfit_at(LumenMisfit *out, const char *step) {
    char inner[sizeof out->path];
    memcpy(inner, out->path, sizeof inner);
    snprintf(out->path, sizeof out->path, "%.120s%.130s", step, inner);
    return 0;
}

/* How many items of lists and maps one check looks at. The same as in
   src/typecheck/contracts.rs. */
#define CHECKED_ITEMS 8

static int type_fits(LumenVal v, const char *form, LumenMisfit *out) {
    int kind = lumen_is_ptr(v) ? ((LumenObj *)unbox_ptr(v))->kind : -1;
    int fits = 0;
    const char *types = "";
    char step[128];
    switch (*form++) {
    case '*': return 1;
    case '?': return lumen_is_nil(v) || type_fits(v, form, out);
    case 'n': fits = lumen_is_nil(v); break;
    case 'i': fits = is_int(v); break;
    case 'f': fits = is_double(v) || is_int(v); break;
    case 'b': fits = lumen_is_bool(v); break;
    case 's': fits = kind == OBJ_STR; break;
    case 'l': fits = kind == OBJ_LIST; break;
    case 'm': fits = kind == OBJ_MAP; break;
    case 'S':
        if (kind == OBJ_STRUCT) {
            const char *name = ((LumenStruct *)unbox_ptr(v))->name;
            size_t len = strlen(name);
            fits = strncmp(name, form, len) == 0 && form[len] == ';';
            const char *mark = strstr(name, "__lm_g");
            size_t generic = mark ? (size_t)(mark - name) + 6 : 0;
            if (!fits && generic && strncmp(name, form, generic) == 0) types = " with other types";
        }
        break;
    case 'G': // any instance of a generic type
        if (kind == OBJ_STRUCT) {
            const char *name = ((LumenStruct *)unbox_ptr(v))->name;
            size_t len = strcspn(form, ";");
            fits = strncmp(name, form, len) == 0 && (!name[len] || strncmp(name + len, "__lm_g", 6) == 0);
        }
        break;
    case 'L':
        if (kind != OBJ_LIST) break;
        for (size_t i = 0; i < ((LumenList *)unbox_ptr(v))->len; i++) {
            if (out->left-- <= 0) break;
            if (type_fits(((LumenList *)unbox_ptr(v))->items[i], form, out)) continue;
            snprintf(step, sizeof step, "[%zu]", i);
            return misfit_at(out, step);
        }
        return 1;
    case 'T': {
        if (kind != OBJ_LIST) break;
        LumenList *l = unbox_ptr(v);
        size_t i = 0;
        for (; i < l->len && *form != ')'; i++, form = type_form_skip(form)) {
            if (type_fits(l->items[i], form, out)) continue;
            snprintf(step, sizeof step, "[%zu]", i);
            return misfit_at(out, step);
        }
        if (i == l->len && *form == ')') return 1;
        snprintf(out->what, sizeof out->what, "%zu values", l->len);
        out->path[0] = 0;
        return 0;
    }
    case 'M': {
        if (kind != OBJ_MAP) break;
        LumenMap *m = unbox_ptr(v);
        const char *values = type_form_skip(form);
        for (size_t i = 0; i < m->used; i++) {
            LumenVal key = m->entries[i].key;
            if (key == MAP_VACANT_KEY) continue;
            if (out->left-- <= 0) break;
            if (!type_fits(key, form, out)) {
                size_t len = strlen(out->what);
                snprintf(out->what + len, sizeof out->what - len, " as a key");
                out->path[0] = 0;
                return 0;
            }
            if (type_fits(m->entries[i].val, values, out)) continue;
            LumenVal shown = lumen_to_str(key);
            int is_str = lumen_is_ptr(key) && ((LumenObj *)unbox_ptr(key))->kind == OBJ_STR;
            const char *quote = is_str ? "\"" : "";
            snprintf(step, sizeof step, "[%s%.100s%s]", quote, lumen_cstr(shown), quote);
            return misfit_at(out, step);
        }
        return 1;
    }
    }
    if (fits) return 1;
    snprintf(out->what, sizeof out->what, "'%.80s'%s", type_shown(v), types);
    out->path[0] = 0;
    return 0;
}

static void type_misfit(const LumenMisfit *found, const char *place, const char *expected, size_t expected_len) {
    char msg[1024];
    int len = snprintf(msg, sizeof msg, "type error in %.300s: expected '%.*s', found %s%s%s", place,
                       (int)(expected_len < 200 ? expected_len : 200), expected, found->what,
                       found->path[0] ? " at " : "", found->path);
    if (!found->path[0] && strcmp(found->what, "'nil'") == 0)
        snprintf(msg + len, sizeof msg - (size_t)len, "; write `%.*s?` for a value that may be nil",
                 (int)(expected_len < 200 ? expected_len : 200), expected);
    lumen_die(msg);
}

LumenVal lumen_types_check(LumenVal v, LumenVal form, LumenVal place, LumenVal expected) {
    LumenMisfit found;
    found.left = CHECKED_ITEMS;
    const char *want = ((LumenStr *)unbox_ptr(form))->data;
    if ((*want == 'i' && is_int(v)) || type_fits(v, want, &found)) return v;
    LumenStr *shown = unbox_ptr(expected);
    type_misfit(&found, ((LumenStr *)unbox_ptr(place))->data, shown->data, shown->len);
    return v;
}

/* Structs and arrays are values in the `extern "C"` functions of an assembly
   program, see src/struct_copies.rs: a copy has its own fields and items. */
LumenVal lumen_types_copy(LumenVal v);
LumenVal lumen_types_copy_array(LumenVal v) {
    if (!lumen_is_ptr(v) || obj_kind(v) != OBJ_LIST) return lumen_types_copy(v);
    LumenVal made = lumen_list_new(0);
    for (int64_t i = 0; i < lumen_len(v); i++) lumen_list_push(made, lumen_types_copy_array(lumen_list_get(v, i)));
    return made;
}

LumenVal lumen_types_copy(LumenVal v) {
    if (!lumen_is_ptr(v) || obj_kind(v) != OBJ_STRUCT) return v;
    LumenStruct *s = unbox_ptr(v);
    LumenVal made = lumen_struct_new(s->name, (int64_t)s->nfields, s->field_names);
    LumenStruct *copy = unbox_ptr(made);
    copy->op_table_id = s->op_table_id;
    for (size_t i = 0; i < s->nfields; i++) copy->field_vals[i] = lumen_types_copy_array(s->field_vals[i]);
    return made;
}

/* Only the interpreters need this. */
LumenVal lumen_types_slice(LumenVal v) { return v; }

/* A field of `owner`, if that is one of the structs in `owners`. */
LumenVal lumen_types_field(LumenVal v, LumenVal owner, LumenVal owners, LumenVal place) {
    if (!lumen_is_ptr(owner) || ((LumenObj *)unbox_ptr(owner))->kind != OBJ_STRUCT) return v;
    const char *name = ((LumenStruct *)unbox_ptr(owner))->name;
    size_t len = strlen(name);
    const char *rest = ((LumenStr *)unbox_ptr(owners))->data;
    while (*rest) {
        int is_owner = strncmp(rest, name, len) == 0 && rest[len] == ';';
        const char *form = strchr(rest, ';') + 1;
        const char *shown = type_form_skip(form) + 1;
        const char *end = strchr(shown, ';');
        if (is_owner) {
            LumenMisfit found;
            found.left = CHECKED_ITEMS;
            if (!type_fits(v, form, &found))
                type_misfit(&found, ((LumenStr *)unbox_ptr(place))->data, shown, (size_t)(end - shown));
            return v;
        }
        rest = end + 1;
    }
    return v;
}

/* The receiver `v` of a method call, see `receiver` in compiler/src/arity.rs.
   The generated code calls this only if the tag of `v` is not in `tags`. */
LumenVal lumen_types_receiver(LumenVal v, LumenVal tags, LumenVal name, LumenVal refusals) {
    const char *shown = ((LumenStr *)unbox_ptr(name))->data;
    const char *kind = is_int(v) ? "int" : is_double(v) ? "float" : lumen_is_bool(v) ? "bool"
        : "nil; the value is nil (check an optional or a missing return)";
    char msg[512];
    if (!is_int(v) && lumen_is_ptr(v)) {
        int tag = ((LumenObj *)unbox_ptr(v))->kind;
        const char *owner = tag == OBJ_STRUCT ? ((LumenStruct *)unbox_ptr(v))->name : "";
        size_t skip = tag == OBJ_STRUCT ? strlen(owner) + 1 : 0;
        for (const char *line = ((LumenStr *)unbox_ptr(refusals))->data; *line; line = strchr(line, '\n') + 1) {
            if (line[0] != '0' + tag) continue;
            if (skip && (strncmp(line + 1, owner, skip - 1) != 0 || line[skip] != ';')) continue;
            const char *text = line + 1 + skip;
            snprintf(msg, sizeof msg, "%.*s", (int)(strchr(text, '\n') - text), text);
            lumen_die(msg);
        }
        if (tag == OBJ_STRUCT) {
            if (strchr(((LumenStr *)unbox_ptr(tags))->data, '?')) return v;
            snprintf(msg, sizeof msg, "no method '%s' on struct '%s'", shown, lumen_source_name(owner));
            lumen_die(msg);
        }
        kind = tag == OBJ_CBUF ? "byte buffer" : "function";
    }
    snprintf(msg, sizeof msg, "no method '%s' on %s", shown, kind);
    lumen_die(msg);
    return v;
}

// `assert(cond, message)` with a false condition. text has the message in it.
LumenVal lumen_types_assertion_failed(LumenVal text) { return lumen_raise(text); }

/* The error if an argument of a library function has a wrong type. `letter` and
   the texts are those of compiler/src/library_arguments.rs. */
void lumen_types_argument(LumenVal v, int64_t letter, const char *function) {
    int kind = obj_kind(v);
    const char *takes;
    int fits;
    switch (letter) {
        case 's': takes = "a string"; fits = kind == OBJ_STR; break;
        case 'p': takes = "a string"; fits = kind == OBJ_STR || lumen_is_nil(v); break;
        case 'i': takes = "an int"; fits = is_int(v); break;
        case 'c': takes = "an int"; fits = is_int(v) || is_double(v); break;
        case 'h': takes = "a handle"; fits = is_int(v); break;
        case 't': takes = "a tensor"; fits = is_int(v); break;
        case 'n': takes = "a number"; fits = is_int(v) || is_double(v); break;
        case 'b': takes = "a bool"; fits = lumen_is_bool(v); break;
        case 'f': takes = "a bool"; fits = lumen_is_bool(v) || is_int(v); break;
        case 'l': takes = "a list"; fits = kind == OBJ_LIST; break;
        case 'm': takes = "a map"; fits = kind == OBJ_MAP; break;
        case 'o': takes = "a map"; fits = kind == OBJ_MAP || kind == OBJ_LIST; break;
        case 'w': takes = "a function"; fits = is_int(v) || kind == OBJ_FUNC; break;
        case 'z': takes = "a list or a byte buffer"; fits = kind == OBJ_LIST || kind == OBJ_CBUF; break;
        default: return;
    }
    if (!fits) die_argument(function, takes, v);
}
