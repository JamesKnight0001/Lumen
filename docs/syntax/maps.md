# Maps

A map associates keys with values, like a dictionary. Keys and values can be
any type, and **insertion order is preserved**. A key is found if it is equal, as
`==` says: a list, a tuple or a map by its contents, a value of an enum with
payloads by its variant and its payloads, a struct as
[its methods say](structs.md#struct-keys-in-maps-and-sets). See
[lists and maps as keys](#lists-and-maps-as-keys).

```lumen
let ages = {"ana": 30, "bo": 25}
print(ages["ana"])       # 30      (look up by key)
ages["cy"] = 41          # insert a new entry
ages["ana"] = 31         # overwrite (keeps the original position)
print(len(ages))         # 3
```

The empty map is `{}`. Integer keys work as well as string keys:

```lumen
let squares = {1: 1, 2: 4, 3: 9}
print(squares[2])        # 4
```

Numeric keys follow the same rule as `==`: an integer and a whole-valued float
that compare equal are the **same key**, so `m[1]` and `m[1.0]` reach the same
slot. (Non-whole floats like `1.5` are distinct keys.)

A floating-point NaN compares unequal to itself. A lookup using NaN
therefore misses even after inserting it.

```lumen
let m = {}
m[1] = "a"
m[1.0] = "b"             # overwrites the same key
print(m[1])              # b
print(len(m))            # 1
```

## Lists and maps as keys

A tuple, a list or a map can be a key. It is found by its contents:

```lumen
let grid = {}
grid[(0, 1)] = "wall"
print((0, 1) in grid, grid[(0, 1)])      # true wall
print(grid.get((5, 5), "free"))          # free
```

The map stores its own copy of such a key. If you change the list later, the key
stays as it was. `keys()`, `items()` and a `for` loop give you copies too:

```lumen
let path = ["home"]
let visits = {path: 1}
path.push("docs")
print(visits)                            # {["home"]: 1}
print(path in visits, ["home"] in visits)   # false true
```

A struct inside the key is not copied. It counts as it does as a key of its own:
by `__eq__`, or by identity. A key that contains itself, or that is nested more
than 200 deep, is an error.

## Map comprehensions

`{key: value for name in iterable}` builds a map. Add `if condition` to keep
selected items. As in a [list comprehension](lists.md#list-comprehensions),
there can be several `for` clauses, the names are local to the comprehension, and
several names unpack each item as in a
[`for` loop](variables.md#destructuring).

```lumen
let words = ["pear", "fig", "apple"]
print({w: len(w) for w in words})          # {"pear": 4, "fig": 3, "apple": 5}

let ages = {"ana": 31, "bo": 25}
print({age: name for name, age in ages.items() if age > 30})   # {31: "ana"}

print({i % 3: i for i in 0..5})            # {0: 3, 1: 4, 2: 2}
```

For each item the condition runs first, then the key, then the value. When two
items give the same key, the later value replaces the earlier one and the key
keeps its first place. Comprehensions can be nested in one another.

Lumen has no set comprehension. Write `set.from_list([x for x in xs])`.

## Safe lookup

Indexing a **missing** key with `m[key]` is an error. When a key might not be
there, use `get` with a default, or check first with `has`:

```lumen
let ages = {"ana": 31}
print(ages.has("bo"))        # false
print(ages.get("bo"))        # nil       (no default → nil if missing)
print(ages.get("bo", 0))     # 0         (your default)
```

The default is an ordinary argument, so it is evaluated even when the key is
there.

## Reading the contents

```lumen
let ages = {"ana": 31, "bo": 25, "cy": 41}
print(ages.keys())       # ["ana", "bo", "cy"]   (insertion order)
print(ages.values())     # [31, 25, 41]
print(ages.items())      # [["ana", 31], ["bo", 25], ["cy", 41]]
print(ages.remove("bo")) # 25    (deletes the key, returns its value)
ages["bo"] = 26
print(ages.keys())       # ["ana", "cy", "bo"]  (reinsertion appends)
```

## Changing and copying

```lumen
let ages = {"ana": 31, "bo": 25}
print(ages.pop("bo"))          # 25   (takes the key out and returns its value)
print(ages.pop("bo", 0))       # 0    (the default, because the key is gone)
print(ages.setdefault("cy", 41))  # 41   (adds the key, because it was missing)
print(ages.setdefault("cy", 50))  # 41   (keeps the value that is there)
let copy = ages.copy()         # a new map with the same keys and values
ages.update({"ana": 32, "di": 19})
print(ages.items())            # [["ana", 32], ["cy", 41], ["di", 19]]
print(copy.items())            # [["ana", 31], ["cy", 41]]
ages.clear()
print(ages.len())              # 0
```

`m.pop(key)` without a default raises an error if the map has no such key;
`m.remove(key)` returns `nil` then. `copy` copies the map, not the lists and
maps in it. Threads that share a map see each `pop`, `setdefault` and `clear`
as one step, and `update` too unless a key has an `__eq__` of its own.

A struct method of your own with one of these names (`update`, `pop`, ...) is
still the one that is called on the struct. When a method of that name has a
default that is not a literal, a native build sends a receiver of unknown type
to the struct method, so give a map parameter its type: `m: map`.

## Iterating

`for k in m:` walks the **keys** in insertion order:

```lumen
# count word frequencies
let counts = {}
for word in ["a", "b", "a"]:
    counts[word] = counts.get(word, 0) + 1
print(counts)            # {"a": 2, "b": 1}
```

To walk keys and values together, iterate `items()` and
[destructure](variables.md#destructuring) each pair:

```lumen
let ages = {"ana": 31, "bo": 25}
for name, age in ages.items():
    print(f"{name} is {age}")
```

See [map methods](stdlib.md#map-dictionary-methods).
