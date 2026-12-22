# Build a JSON todo CLI

This program keeps a todo list in `todos.json` in the current directory:

| Command | Effect |
| --- | --- |
| `add <text>` | Append a todo. |
| `list` | Show every todo with its number. |
| `complete <n>` | Mark todo number `n` as done. |

Save it as `todo.lm`.

```lumen,file: todo.lm
import json
import os

const FILE = "todos.json"

# The words after the program name. Under `lumen run`, os.args() also holds
# the compiler, "run" and the script; a built executable holds only its path.
fn user_args():
    let args = os.args()
    if len(args) > 2 and args[1] == "run":
        for i in 2..len(args):
            if args[i].ends_with(".lm"):
                return args[i + 1:]
    return args[1:]

fn fail(message):
    print("error: " + message)
    os.exit(1)

fn is_todo(t):
    if type(t) != "map":
        return false
    return type(t.get("text")) == "str" and type(t.get("done")) == "bool"

fn load():
    if not os.exists(FILE):
        return []
    let text = os.read(FILE)
    if text == nil:
        fail("cannot read " + FILE)
    let todos = json.parse(text)
    if type(todos) != "list" or not todos.all(is_todo):
        fail(FILE + " is damaged and was not changed. Fix it or delete it.")
    return todos

fn save(todos):
    if not os.write(FILE, json.stringify(todos)):
        fail("cannot write " + FILE)

fn show(todos):
    if len(todos) == 0:
        print("nothing to do")
    for i in 0..len(todos):
        let mark = " "
        if todos[i]["done"]:
            mark = "x"
        print(f"{i + 1}. [{mark}] {todos[i]['text']}")

fn number(text, count):
    let n = 0
    try:
        n = int(text)
    catch e:
        fail(f"'{text}' is not a number")
    if n < 1 or n > count:
        fail(f"there is no todo number {n}")
    return n

fn main():
    let usage = "usage: add <text> | list | complete <n>"
    let args = user_args()
    if len(args) == 0:
        fail(usage)
    let todos = load()
    if args[0] == "add" and len(args) > 1:
        todos.push({"text": " ".join(args[1:]), "done": false})
        save(todos)
        print(f"added {len(todos)}")
    elif args[0] == "list":
        show(todos)
    elif args[0] == "complete" and len(args) == 2:
        let n = number(args[1], len(todos))
        todos[n - 1]["done"] = true
        save(todos)
        print(f"completed {n}")
    else:
        fail(usage)
```

## Try it

```powershell
lumen run todo.lm add buy milk
lumen run todo.lm add "café ✓ 日本"
lumen run todo.lm complete 1
lumen run todo.lm list
```

The last command prints:

```text
1. [x] buy milk
2. [ ] café ✓ 日本
```

A mistake prints a message and exits with status 1. Try
`lumen run todo.lm complete 99`, or put `{broken` in `todos.json` and run
`list`. The program leaves a damaged file as it is.

## Build it

```powershell
lumen build todo.lm -o todo.exe
.\todo.exe list
```

**Windows limitation:** a built executable currently receives its arguments
in the system code page, so it damages text outside that code page, such as
`✓` or `日本`. Add non-ASCII todos with `lumen run`. The executable lists and
completes them correctly.
