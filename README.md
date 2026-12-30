# To-do app in Rust

A to-do list with a Rust server. You can add, edit, complete, delete and filter
to-dos. They are saved in a SQLite file, so they survive a restart. On QloudOS,
everyone gets a private list.

- `src/`: the server, with axum and SQLite
- `web/`: the page, in plain HTML, CSS and JavaScript, which is compiled into the server
- `app.manifest.json`: tells QloudOS what the app is and what it may do

## Run on your computer

You need a current stable [Rust](https://rustup.rs) and a C compiler.

```bash
cargo run
```

Open http://127.0.0.1:8080. After changing anything, the page included, restart
`cargo run`.

| Option   | Default    | Meaning                                                             |
| -------- | ---------- | ------------------------------------------------------------------- |
| `--port` | `8080`     | Port to listen on. The environment variable `PORT` sets it as well. |
| `--db`   | `todos.db` | SQLite database file, created if missing                            |

Run this way, there is no login, so the server only answers your own computer.

## Run on QloudOS

On a QloudOS server the app opens inside the QloudOS desktop, which signs people
in. It asks QloudOS for nothing beyond that.

The server compiles the app from the app's branch, which takes a few minutes, and
starts it. A pushed commit goes live once one of the app's developers has the
server update the app to it. If the new version doesn't answer, the old one keeps
running.

The app knows that it is on a QloudOS server by the `QLOUDOS_*` environment
variables that the server sets. Then people have to sign in, other computers can
connect, and the database is `/data/todos.db`. If one of the variables it needs
is missing, it stops and names it.

- `src/config.rs` reads those variables
- `src/sign_in.rs` redeems sign-in codes and keeps the sessions
- `web/desktop.js` asks the desktop for a sign-in code

Sessions are kept in memory and last up to ten minutes. The page signs in again
by itself when one ends, or when the server has restarted.

## Test

```bash
cargo test
```

## API

| Method and path          | Body                                            | Success                  |
| ------------------------ | ----------------------------------------------- | ------------------------ |
| `GET /api/todos`         |                                                 | `200`, list newest first |
| `POST /api/todos`        | `{"title": "Buy milk"}`                         | `201`, the new to-do     |
| `PATCH /api/todos/{id}`  | `{"title": "…"}`, `{"completed": true}` or both | `200`, the updated to-do |
| `DELETE /api/todos/{id}` |                                                 | `204`                    |

A to-do looks like this:

```json
{ "id": 1, "title": "Buy milk", "completed": false, "createdAt": "2026-01-01T09:00:00.000Z" }
```

Titles can be up to 200 characters. Errors return a 4xx or 5xx status with
`{"error": "message"}`.

On QloudOS, every request needs an `Authorization: Bearer <session token>`
header, and gets `401` without one.
