# Notes service

A web site and a JSON API that keep their notes in SQLite, made of four packages:

| Package | What it does |
| --- | --- |
| `model/` | Notes in a database, and the rules for a valid one. Knows nothing about HTTP. |
| `router/` | Matches paths such as `/notes/{id}` to handlers. Knows nothing about notes. |
| `html/` | Fills in templates, and turns every value into text so that a note cannot add markup to a page. |
| `app/` | The program: `web.lm` has the pages, `api.lm` the API, `server.lm` the connections and threads, and `main.lm` starts it all. |

`app/lumen.toml` names the others as path dependencies.

```
cd app
lumen run src/main.lm notes.db 8080
lumen build --release src/main.lm -o notes      # or a single executable
```

Then open http://127.0.0.1:8080. The pages work without JavaScript, and the templates and style sheet in `app/web/` are packed into the executable.

## JSON API

| Request | Answer |
| --- | --- |
| `GET /notes`, `GET /notes?q=text` | all notes, or those containing the text, newest first |
| `POST /notes` with `{"title": "...", "body": "..."}` | 201 and the note |
| `GET`, `PUT`, `DELETE /notes/{id}` | the note, the changed note, or 204 |

Errors are `{"error": "..."}` with status 400 or 404.

## How it serves

`server.lm` watches all connections with `net.poll_many` and passes a connection on when its request arrives, so silent clients cost nothing. Four threads answer requests; a third argument changes that, and `1` serves everything on the main thread, which also works in the bytecode VM and the interpreter (`LUMEN_RUN_NATIVE=0`). Each thread has a database connection of its own, and they take turns to write.

A client that stalls is given up after five seconds. Ctrl+C, or `kill`, stops the service after it has answered the requests it accepted.

The server listens on this computer only. It refuses requests that another web site makes through the browser (`requests.lm`), and its pages may load nothing but their own style sheet.

`lumen test` in `model/`, `router/` or `html/` runs that package's tests. `tests/journeys/notes.py` uses the whole service on every engine: `--case api` over HTTP, `--case web` in a headless browser, `--case load` with many clients at once.
