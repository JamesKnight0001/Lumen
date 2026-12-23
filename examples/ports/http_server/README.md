# `python -m http.server`

A port of CPython 3.11's file server, `SimpleHTTPRequestHandler`.

```
lumen run main.lm                                     # port 8000, this folder
lumen run main.lm 9000 --bind 127.0.0.1 --directory public
```

It answers GET and HEAD, lists folders, serves `index.html`, redirects a folder
without its slash, sends `Last-Modified`, answers `If-Modified-Since` with 304
and serves nothing outside the folder. `main.lm` holds the handler, `mime.lm`
the content types of `Lib/mimetypes.py`. The requests are read and the replies
are written by Lumen's `http` module, so `BaseHTTPRequestHandler` is not ported.

A program with threads runs as a native program, so `lumen run` builds it first.
Ending only the `lumen run` process leaves that program running.

Derived from Python 3.11. Copyright (c) 2001-2023 Python Software Foundation;
All Rights Reserved. The [PSF License Agreement](../PSF-LICENSE.txt) applies.

## Changes from CPython

- The code is Lumen.
- On Windows, a name with `:`, a name that ends in a dot or a space, and a
  device name such as `NUL` or `con.txt` get 404. CPython opens them. A name
  with a NUL byte gets 404 instead of a closed connection.
- Content types come from the built-in table only, not from the Windows
  registry or `/etc/mime.types`.
- Replies are HTTP/1.1 with `Connection: close`, 304 has `Content-Length: 0`,
  and `Server` names the port.
- A request that is not well formed closes the connection without a reply.
- `If-Modified-Since` is read in the three forms of RFC 9110.
- The default address is `0.0.0.0`, IPv4 only. There is no `--cgi` and no
  `--protocol`.
- A file is read whole before it is sent.
- As in CPython, a symbolic link inside the folder is followed wherever it goes.

`tests/ports/run_ports_test.py` sends both servers the same requests and
compares status, `Content-Type`, `Content-Length`, `Last-Modified`, `Location`
and body.
