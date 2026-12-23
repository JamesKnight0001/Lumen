# A key-value database

A database server in six Lumen files. It speaks the Redis protocol (RESP2), so Redis clients can use the commands below. It was tested with a client written for the test, not with `redis-cli`. Data stays in memory, and every change goes to a log on disk before it is confirmed.

## Run it

```powershell
lumen build examples/database/main.lm -o database.exe
.\database.exe data.log 6379
```

Then, from a Redis client:

```text
> SET visits 41 EX 3600
OK
> INCR visits
(integer) 42
```

| Commands | |
| --- | --- |
| Values | `GET`, `SET` (`EX`, `PX`, `NX`, `XX`), `MGET`, `MSET`, `DEL`, `EXISTS`, `INCR`, `DECR`, `INCRBY` |
| Expiry | `EXPIRE`, `TTL`, `PTTL`, `PERSIST` |
| Groups | `MULTI`, `EXEC`, `DISCARD`. The log gets all changes of a group or none |
| Server | `PING`, `ECHO`, `KEYS`, `DBSIZE`, `FLUSHALL`, `BGREWRITEAOF`, `QUIT` |

## How it keeps data

- A reply means that the change is on disk. All changes that arrive at the same time share one wait for the disk, which is what makes many clients fast.
- Each log record has a length and a CRC-32. When the server starts, it drops a record that was cut off at the end. If the damage is before good records, it refuses to start and names the position.
- The log is rewritten without old changes when it is over 64 MB and has doubled, or on `BGREWRITEAOF`. The new file replaces the old one in one step. Other clients wait meanwhile.

## The files

| File | Contents |
| --- | --- |
| `main.lm` | Starting: lock, replay, listen |
| `server.lm` | One thread for all clients: read, run, wait for the disk, reply |
| `commands.lm` | What each command does |
| `store.lm` | The data in memory |
| `log.lm` | Records on disk, recovery and rewriting |
| `resp.lm` | The protocol |

## What it does not do

It listens on this computer only and has no passwords. There are only string values, no replication, and all data must fit in memory. `static` needs the LLVM backend, so `--backend asm` does not build it. Values can be any bytes in a native build. `lumen run --interp` and `--vm` damage text that is not UTF-8, and characters that are split between two packets.

A second server on the same log waits until the first one stops.

`python tests/journeys/database.py` checks all of this: it kills the server while clients write, cuts the log in many places, and runs 50 clients at once. It cannot cut the power, so it does not prove what the disk itself does.
