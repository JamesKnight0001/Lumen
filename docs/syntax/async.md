# Async and await

An `async fn` can wait without holding up the rest of the program. While one
task waits for a timer or a socket, the others go on. All of them run on one
thread, so they never change a value at the same moment. For work that keeps
several processors busy, use [threads](systems-and-memory.md) instead.

```lumen
import async

async fn fetch(name, ms):
    await async.sleep_ms(ms)     # stands for a slow answer
    return f"{name} ready"

async fn main():
    print(await fetch("tea", 20))
    print(await async.gather([fetch("eggs", 30), fetch("toast", 10)]))
```

This prints `tea ready` and then `["eggs ready", "toast ready"]`. The second
line takes 30 ms and not 40, because both wait together.

- Calling an `async fn` runs nothing yet. The call gives a task, and `await`
  runs it and gives what the function returns.
- `async fn main` starts the program like `fn main`.
- Methods can be `async fn` too, and so can a function inside another function.
  That one shares the variables around it.

A call without `await` does nothing at all, which is easy to miss:

```lumen
import async

async fn save():
    print("saved")

async fn main():
    save()              # only makes the task
    await save()        # prints "saved"
```

## Several tasks at once

| Call | Does |
| --- | --- |
| `async.gather(tasks)` | Runs all tasks together. Gives a list of their results, in the order of `tasks` |
| `async.select(tasks)` | Runs all tasks until the first one is done. Gives `[index, result]` of that one |
| `async.spawn(task)` | Starts a task now and goes on. `await` the value it gives to get the result |
| `async.sleep_ms(ms)` | Waits at least so many milliseconds |
| `async.yield_now()` | Lets the other tasks run once |
| `async.block_on(task)` | Waits for a task, in a function that is not `async` |

```lumen
import async

async fn wait(name, ms):
    await async.sleep_ms(ms)
    return name

async fn main():
    let index, name = await async.select([wait("slow", 300), wait("quick", 5)])
    print(index, name)           # 1 quick
    let later = async.spawn(wait("spawned", 5))
    print("goes on")
    print(await later)
```

`select` stops asking the tasks that were not first, so they do not go on. The
program ends with `main`, even if spawned tasks are not done: `await` the ones
that matter.

## Outside of an async function

`await` also works in ordinary functions and at the top level of a file. There
it is the same as `async.block_on`: it waits until the task is done.

```lumen
import async

async fn double(x):
    await async.yield_now()
    return x * 2

fn plain():
    return await double(4)

print(await double(3))    # 6
print(plain())            # 8
```

Do not do that in a function that async code calls: everything else stands
still while it waits. For the same reason, `time.sleep` in an `async fn` holds
up all tasks, and `async.sleep_ms` only its own.

## Errors

An error in a task is raised by the `await` that waits for it. `gather` and
`select` raise the first one that they see.

```lumen
import async

async fn risky(ok):
    await async.yield_now()
    if not ok:
        raise "no answer"
    return "fine"

async fn main():
    try:
        print(await async.gather([risky(true), risky(false)]))
    catch e:
        print("failed:", e)
```

This prints `failed: no answer`.

The error of a spawned task that nobody awaits goes to stderr, one line for
each, and the program goes on with the same exit code:

```text
error in a task that nobody awaited at server.lm:12: division by zero
```

The line comes when a second has passed and nobody has awaited the task, so it
also appears while a server waits for connections. A program that ends sooner
prints it then. `await` the task in a `try` to handle the error instead. After
`gather` has raised an error, the errors of its other tasks count as not
awaited too.

## Sockets

These calls wait for the network without holding up other tasks. A socket is
the same number as in [`net`](library.md#net); close it with `net.close`.

| Call | Gives |
| --- | --- |
| `async.tcp_listen(host, port)` | A listening socket, at once: no `await`. Negative if that fails |
| `async.tcp_accept(socket)` | The next connection |
| `async.tcp_connect(host, port)` | A connection. Negative if that fails |
| `async.tcp_read(socket, max_bytes)` | What has arrived, `""` when the other side has closed |
| `async.tcp_write(socket, text)` | Sends all of `text` and gives the number of bytes |

A server and its client in one program:

```lumen
import async
import net

async fn serve_one(server):
    let c = await async.tcp_accept(server)
    let text = await async.tcp_read(c, 100)
    await async.tcp_write(c, "echo " + text)
    net.close(c)

async fn ask(port):
    let s = await async.tcp_connect("127.0.0.1", port)
    await async.tcp_write(s, "hello")
    let answer = await async.tcp_read(s, 100)
    net.close(s)
    return answer

async fn main():
    let server = async.tcp_listen("127.0.0.1", 0)
    let results = await async.gather([serve_one(server), ask(net.local_port(server))])
    print(results[1])            # echo hello
    net.close(server)
```

`async.tcp_connect` looks up the name and connects in one step, and other tasks
wait during that step.

## Limits

- An `async fn` cannot contain `yield`.
- `async fn` stands at the top level of a file or in an `impl`, not inside
  another function.
- `async` is not a thread. A long computation in one task holds up the others;
  put `await async.yield_now()` into its loop.

See also: [generators](generators.md), [threads](systems-and-memory.md),
[errors](errors.md).
