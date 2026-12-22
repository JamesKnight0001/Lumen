/* Included with quotes, so it is part of the library's API. */
#ifdef _WIN32
#define BS_API __declspec(dllexport)
#else
#define BS_API __attribute__((visibility("default")))
#endif

typedef enum { BS_RED, BS_GREEN = 5, BS_BLUE } bs_color;
enum bs_mode { BS_MODE_READ = 1, BS_MODE_WRITE = -2 };

typedef struct bs_event {
    int type;
    const char *match;
    struct bs_pos { short x, y; } at;
    struct { int code; double weight; } detail;
    union { long long whole; int half[2]; };
    struct bs_item { int key; struct bs_ctx *owner; } *items;
    bs_color colors[3];
    unsigned ready : 1, kind : 7;
    int (*notify)(struct bs_event *self, const char *why);
} bs_event;

#pragma pack(push, 1)
typedef struct { char tag; int value; } bs_wire;
#pragma pack(pop)
/* Contains a record without a layout, so it has none either. */
typedef struct { bs_wire head; int rest; } bs_message;
BS_API int bs_wire_value(const bs_wire *w);
