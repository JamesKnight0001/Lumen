# Notes service

A web site and a JSON API that keep their notes in SQLite, made of four packages:

| Package | What it does |
| --- | --- |
| `model/` | Notes in a database, and the rules for a valid one. Knows nothing about HTTP. |
| `router/` | Matches paths such as `/notes/{id}` to handlers. Knows nothing about notes. |
| `html/` | Fills in templates, and turns every value into text so that a note cannot add markup to a page. |
| `app/` | The program: `web.lm` has the pages, `api.lm` the API, and `main.lm` starts the server. |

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

Errors are `{"error": "..."}` with status 400 or 404. The server handles one request at a time.

The server listens on this computer only. It refuses requests that another web site makes through the browser (`requests.lm`), and its pages may load nothing but their own style sheet.

`lumen test` in `model/`, `router/` or `html/` runs that package's tests. `tests/journeys/notes.py` uses the whole service on every engine: `--case api` over HTTP, `--case web` in a headless browser.
