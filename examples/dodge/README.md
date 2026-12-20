# Dodge

Dodge falling blocks with the arrow keys. Each surviving simulation tick earns one point. A run lasts up to 3,600 ticks, or one minute at 60 ticks per second. Press **R** to restart and **Esc** to close the window.

From the Lumen repository root on Windows x86-64, run:

```powershell
lumen build examples/dodge/game.lm -o dodge.exe
.\dodge.exe
```

To have the game submit finished runs, start the score server in another terminal:

```powershell
lumen run examples/dodge/server.lm
```

Both programs default to `127.0.0.1:43127`. To choose a different local port, set `$env:DODGE_PORT` to the same number in both terminals. The game also runs offline. Closing the server clears its in-memory leaderboard.

Set `$env:DODGE_SEED` to an integer from 0 through 65,535 to select a course. Restarting uses the same course. Running `.\dodge.exe --profile` measures simulation and rendering separately in a hidden window. The hidden window presents frames immediately instead of waiting for the display refresh, so the render figure is drawing work only (about 0.35 ms per frame on the development machine; a visible window waits for vsync).

## Replay API

Send one ASCII JSON object followed by a newline on a TCP connection. Read one newline-terminated JSON response. A frame may contain up to 32,768 bytes, including the newline. Each direction is one tick of input: `-1` moves left, `0` stays still, and `1` moves right. Seeds range from 0 through 65,535.

```json
{"op":"submit_replay","seed":7,"inputs":[1,1,1]}
```

Returns `{"score":3}`. The service runs the same simulation as the game and calculates the score itself. A prefix scores the ticks it survives. The collision tick and any later inputs earn zero points.

```json
{"op":"leaderboard"}
```

Returns up to ten scores in descending order, including ties. For example, after the submission above the response is `{"scores":[3]}`. An invalid request receives an object with an `error` field.

## Reproduce a run

```powershell
lumen run examples/dodge/replay_fixture.lm
python examples/dodge/test_service.py --lumen compiler/target/release/lumen.exe
```

The fixture checks the player position, obstacles, RNG state, collision, and score. The Python test launches the game's submission code and the score server in separate processes on the strict VM, the interpreter, LLVM and ASM. The Windows graphics client uses Win32, Direct2D, and DirectWrite and requires a native build. The simulation and service also run in the interpreter.
