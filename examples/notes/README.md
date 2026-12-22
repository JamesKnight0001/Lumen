# Notes service

A JSON API over HTTP that keeps its notes in SQLite, made of three packages:

| Package | What it does |
| --- | --- |
| `model/` | Notes in a database, and the rules for a valid one. Knows nothing about HTTP. |
| `router/` | Matches paths such as `/notes/{id}` to handlers. Knows nothing about notes. |
| `app/` | The program: joins the two and starts the server. |

`app/lumen.toml` names the other two as path dependencies.

```
cd app
lumen run src/main.lm notes.db 8080
lumen build --release src/main.lm -o notes      # or a single executable
```

| Request | Answer |
| --- | --- |
| `GET /notes`, `GET /notes?q=text` | all notes, or those containing the text, newest first |
| `POST /notes` with `{"title": "...", "body": "..."}` | 201 and the note |
| `GET`, `PUT`, `DELETE /notes/{id}` | the note, the changed note, or 204 |

Errors are `{"error": "..."}` with status 400 or 404. The server handles one request at a time and listens on this computer only.

`lumen test` in `model/` or `router/` runs that package's tests. `tests/journeys/notes.py` uses the whole service on every engine.
