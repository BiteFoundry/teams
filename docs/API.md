# `teams` HTTP JSON API

Local HTTP/JSON server for AI agents, scripts, and integrations. Exposed by `teams serve` (alias `api`), backed by Microsoft Graph v1.0, local SQLite WAL/FTS5 caching, and the background sync engine (`sync::spawn_sync_engine`).

## Starting the server

```bash
teams serve                     # http://127.0.0.1:8788, prints a generated bearer token on stderr
teams serve --port 9000         # custom port
teams serve --bind 127.0.0.1 --port 8788
teams serve --token secret123   # require Authorization: Bearer secret123
teams serve --allow-keyless     # loopback only: no bearer token at all
teams serve --token secret123 --cors-origin http://localhost:3000   # let one browser origin call the API
teams api                       # alias for `serve`
```

- `--bind` defaults to `127.0.0.1` (loopback only). Binding to a non-loopback address (e.g. `0.0.0.0`) always requires `--token <SECRET>`; `--allow-keyless` and `TEAMS_ALLOW_INSECURE_SERVE` do not apply there.
- `--port` defaults to `8788`.
- **Authentication is on by default.** Every endpoint except `GET /health` requires `Authorization: Bearer <token>`.
  - `--token <SECRET>` sets the token.
  - Without `--token`, a loopback server generates a random 32-byte token (64 hex characters) for the session and prints it **once, to stderr**. It is not stored anywhere; a restart generates a new one.
  - `--allow-keyless` (loopback only, cannot be combined with `--token`) turns bearer authentication off. Any local process can then read and send Teams messages through the port.
- `--cors-origin <ORIGIN>` (repeatable) allows one exact browser origin, e.g. `http://localhost:3000`. There is no wildcard or prefix match, and no CORS headers are sent without it.
- The `curl` examples below leave out `-H "Authorization: Bearer <token>"` for brevity; add it unless the server runs with `--allow-keyless`.
- Requires an existing login (`teams login`) or `TEAMS_ACCESS_TOKEN`.
- On startup, `teams serve` spawns the background sync engine so the local SQLite cache stays warm while serving requests.

## Conventions

- All responses are JSON (`Content-Type: application/json`).
- Errors use `{"error": "<message>"}` with HTTP `400`, `401`, `403`, `404`, `415`, or `500`.
- `limit` defaults to `50` and is clamped to `1..=1000`.
- `{key}` path parameters accept:
  - URL-encoded `conv_key` (e.g. `chat%3A19%3A...` or `chan%3A<team_id>%3A<channel_id>`),
  - raw `chat_id`,
  - `"<team>/<channel>"` (URL-encoded as needed), or
  - a unique case-insensitive title substring.
- Request guard (all routes, including `/health`, with or without a token):
  - **Host**: on a loopback bind the `Host` header must be `localhost`, a loopback IPv4 address or `[::1]` (any port); anything else gets `403 {"error": "host not allowed"}`. This stops DNS rebinding. Reaching the port through a reverse proxy or a custom host name requires a non-loopback `--bind` with `--token`.
  - **Origin**: a request with an `Origin` header is accepted only when the origin is the API's own (`http://<Host>`) or exactly one of the `--cors-origin` values; otherwise `403 {"error": "cross-origin request refused"}` (this includes `Origin: null` and other loopback ports). A request without `Origin` but with `Sec-Fetch-Site: cross-site` is refused the same way. curl, scripts and agents send neither header and are unaffected.
- CORS headers are sent only for `--cors-origin` origins. Earlier versions allowed every loopback origin without a token and every origin with one.

## Endpoints

### `GET /health`

Always public, even when `--token` is configured.

```bash
curl http://127.0.0.1:8788/health
```

```json
{
  "ok": true,
  "user_id": "00000000-0000-0000-0000-000000000000",
  "version": "0.1.0"
}
```

### `GET /conversations?refresh=false&kind=&limit=`

Lists both chats (`oneOnOne`, `group`, `meeting`) and team channels (`channel`) from the local cache, or syncs from Microsoft Graph first when `refresh=true`. Optional `limit` (`1..=1000`) caps the returned list (and limits `list_chats` when `refresh=true`). A refresh with `kind=oneOnOne` or `kind=group` syncs chats only; other refreshes also sync joined teams and add `channel_errors` (teams whose channels could not be listed), or `teams_error` when the team list itself failed.

```bash
curl "http://127.0.0.1:8788/conversations?refresh=true&kind=oneOnOne" \
  -H "Authorization: Bearer secret123"
```

```json
{
  "conversations": [
    {
      "conv_key": "chat:19:abc@thread.v2",
      "target": { "target_type": "chat", "chat_id": "19:abc@thread.v2" },
      "kind": "oneOnOne",
      "team_id": null,
      "team_name": null,
      "title": "Alice Kim",
      "topic": null,
      "unread_count": 0,
      "last_read_at": null,
      "last_msg_id": "1700000000000",
      "last_msg_author": "Alice Kim",
      "last_msg_preview": "See you at 3pm",
      "last_updated_at": "2026-11-15T06:00:00Z",
      "pinned": false,
      "peer_user_id": "user-uuid",
      "web_url": "https://teams.microsoft.com/..."
    }
  ]
}
```

### `POST /chats`

Creates a 1:1 (`members` length 1) or group (`members` length >= 2, optional `topic`) chat.

```bash
curl -X POST http://127.0.0.1:8788/chats \
  -H "Content-Type: application/json" \
  -d '{"members":["alice@contoso.com","bob@contoso.com"],"topic":"Release Sync"}'
```

```json
{
  "ok": true,
  "conversation": { "conv_key": "chat:19:...", "title": "Release Sync" }
}
```

### `GET /teams?refresh=false`

Lists joined Microsoft Teams and their channels.

```bash
curl "http://127.0.0.1:8788/teams?refresh=true"
```

```json
{
  "teams": [
    {
      "id": "team-uuid",
      "display_name": "Engineering",
      "description": "Core engineering",
      "channels": [
        {
          "id": "19:...@thread.tacv2",
          "team_id": "team-uuid",
          "team_name": "Engineering",
          "display_name": "General",
          "description": null,
          "membership_type": "standard",
          "web_url": null
        }
      ]
    }
  ]
}
```

### `GET /conversations/{key}/messages?limit=50&before=&fetch_older=&offline=false`

Refreshes latest root messages from Graph (unless `offline=true`) or walks older history preceding `before` (ISO 8601 timestamp or `msg_id`) via `@odata.nextLink` / local SQLite history (`fetch_older` defaults to `true` when `before` is provided), persists them to SQLite, and returns up to `limit` (default `50`, clamped `1..=1000`) messages in chronological order (oldest first) along with `has_more` and `next_before` pagination fields.

```bash
curl "http://127.0.0.1:8788/conversations/chat%3A19%3Aabc%40thread.v2/messages?limit=50"
curl "http://127.0.0.1:8788/conversations/chat%3A19%3Aabc%40thread.v2/messages?limit=100&before=2026-11-01T00:00:00Z"
```

```json
{
  "conversation": { "conv_key": "chat:19:abc@thread.v2", "title": "Alice Kim" },
  "messages": [
    {
      "msg_key": "chat:19:abc@thread.v2|1700000000000",
      "conv_key": "chat:19:abc@thread.v2",
      "msg_id": "1700000000000",
      "parent_msg_id": null,
      "reply_to_id": null,
      "reply_to_author": null,
      "reply_to_preview": null,
      "subject": null,
      "author_id": "user-uuid",
      "author_name": "Alice Kim",
      "is_me": false,
      "created_at": "2026-11-15T06:00:00Z",
      "last_modified_at": null,
      "deleted": false,
      "importance": "normal",
      "message_type": "message",
      "body_html": "<p>Hello!</p>",
      "body_plain": "Hello!",
      "attachments": [],
      "mentions": [],
      "reactions": [],
      "reply_count": 0,
      "web_url": null
    }
  ],
  "has_more": false,
  "next_before": null
}
```

### `POST /conversations/{key}/messages`

Compiles Markdown to Teams HTML and sends a message to a chat or team channel.

Body:
- `markdown` (required, non-empty string)
- `subject` (optional string, for channel posts)
- `mentions` (optional array of `"user_id:DisplayName"` strings or `{ "id"?: 0, "user_id": "...", "display_name": "..." }` objects)
- `important` (optional boolean, default `false`)

```bash
curl -X POST http://127.0.0.1:8788/conversations/Engineering%2FGeneral/messages \
  -H "Content-Type: application/json" \
  -d '{"markdown":"@Alice Deploy **v1.2.0** complete!","subject":"Release","mentions":["u1:Alice"],"important":true}'
```

### `GET /conversations/{key}/threads/{root_id}?limit=50&offline=false`

Fetches a team channel root post and up to the newest `limit` thread replies (`400` if `{key}` is a chat). The response includes `thread.returned`, `thread.has_more`, and `thread.root.reply_count` (the total reply count when the full thread was fetched, or `null` when truncated by `limit`). When `offline=true`, the cached thread fetch must cover the requested `limit` (or have fetched all replies); otherwise the endpoint returns `404`.

```bash
curl "http://127.0.0.1:8788/conversations/chan%3Ateam1%3Achan1/threads/1700000000000?limit=50"
```

```json
{
  "thread": {
    "conv_key": "chan:team1:chan1",
    "root": { "msg_id": "1700000000000", "reply_count": 1 },
    "replies": [ { "msg_id": "1700000000100", "parent_msg_id": "1700000000000" } ],
    "returned": 1,
    "has_more": false
  }
}
```

### `POST /conversations/{key}/messages/{msg_id}/replies`

Posts a thread reply when `{key}` is a team channel, or sends a quote-reply when `{key}` is a 1:1/group chat.

Body (`ReplyBody`):
- `markdown` (required, non-empty string)
- `mentions` (optional array of `"user_id:DisplayName"` strings or `{ "id"?: 0, "user_id": "...", "display_name": "..." }` objects)
- `important` (optional boolean, default `false`)

```bash
curl -X POST http://127.0.0.1:8788/conversations/chan%3Ateam1%3Achan1/messages/1700000000000/replies \
  -H "Content-Type: application/json" \
  -d '{"markdown":"Looks good to me! @Alice","mentions":["u1:Alice"],"important":false}'
```

### `POST /conversations/{key}/files`

Reads a file **on the host running `teams serve`**, uploads it to OneDrive (for chats) or the Channel SharePoint folder (for channels), and posts a reference attachment (or inline `hostedContents` image when `inline: true`).

```json
{
  "path": "C:\\Users\\me\\Documents\\report.pdf",
  "caption": "Q4 report attached",
  "thread_root_id": null,
  "inline": false
}
```

### `POST /conversations/{key}/messages/{msg_id}/attachments/download`

Downloads an attachment from a message to `out_dir` (defaults to configured `download_dir`, usually `Downloads/teams`).

- A JSON body must be sent with `Content-Type: application/json` (`415` otherwise). An empty body needs no `Content-Type` and downloads attachment `0` to the default directory.
- With `--allow-keyless`, `out_dir` must stay inside the configured download directory: a relative value is joined onto it; `..`, absolute paths outside it, drive-relative (`C:foo`), UNC and `\\?\` paths get `400 {"error": "out_dir must be inside the configured download directory"}`. Set `TEAMS_SERVE_ALLOW_ANY_OUT_DIR=1` to lift this. With a bearer token, `out_dir` is used as given.

```json
{
  "index": 0,
  "out_dir": null,
  "thread_root_id": null
}
```

```json
{
  "ok": true,
  "path": "C:\\Users\\me\\Downloads\\teams\\report.pdf",
  "file_name": "report.pdf",
  "bytes_written": 42190
}
```

### `POST /conversations/{key}/messages/{msg_id}/reactions`

Sets (`enable: true`) or unsets (`enable: false`) a reaction (`like`, `heart`, `laugh`, `surprised`, `sad`, `angry`, or unicode emoji).

```json
{
  "reaction": "like",
  "enable": true,
  "thread_root_id": null
}
```

### `PATCH /conversations/{key}/messages/{msg_id}` & `DELETE /conversations/{key}/messages/{msg_id}`

Edits or soft-deletes a message sent by the authenticated user.

```bash
curl -X PATCH http://127.0.0.1:8788/conversations/chat%3A19%3Aabc/messages/1700000000000 \
  -H "Content-Type: application/json" \
  -d '{"markdown":"Updated text","thread_root_id":null}'

curl -X DELETE "http://127.0.0.1:8788/conversations/chat%3A19%3Aabc/messages/1700000000000"
```

For channel thread replies, pass `?thread_root_id=<root_id>` or JSON body `{"thread_root_id":"<root_id>"}`. A `DELETE` body must be sent with `Content-Type: application/json` (`415` otherwise).

Add `"if_match":"<etag>"` (the `etag` field of a message read) to a `PATCH` to edit only that version: the server reads the message first and answers `409` without writing when the etag has changed. Graph documents no `If-Match` header for this PATCH, so an edit landing between that read and the write is not detected.

### `POST /conversations/{key}/read`

Marks a chat as read in Graph and updates the local SQLite read watermark.

### `GET /conversations/{key}/members`

Lists members of a chat or channel and caches them in SQLite.

### `GET /search?q=...&limit=50&target=`

Searches local SQLite FTS5 message cache. `target` is optional (conv_key or fuzzy name of a cached conversation).

```json
{
  "query": "deploy",
  "hits": [
    {
      "conv_key": "chan:team1:chan1",
      "conv_title": "Engineering / General",
      "kind": "channel",
      "msg_id": "1700000000000",
      "parent_msg_id": null,
      "author_name": "Alice Kim",
      "created_at": "2026-11-15T06:00:00Z",
      "snippet": "Deploy v1.2.0 complete!"
    }
  ]
}
```

### `GET /presence` & `POST /presence`

- `GET /presence`: returns `{ "presence": { "user_id", "availability", "activity" } }` for the current user.
- `GET /presence?user_ids=id1,id2`: returns `{ "presences": [...] }` for the given Entra user IDs.
- `POST /presence`: sets preferred presence (`Available`, `Busy`, `DoNotDisturb`, `BeRightBack`, `Away`, `Reset`), optional `activity`, and optional `expiration_mins`.

```json
{
  "availability": "DoNotDisturb",
  "activity": "InACall",
  "expiration_mins": 60
}
```

### `POST /mcp`

MCP over Streamable HTTP, behind the same bearer token. Only read tools are listed and callable unless the server was started with `--mcp-allow-write`. `send_file` and `download_attachment` are never offered here because they read and write files on the server host; use `teams mcp` locally for them. Tool output is truncated past `--mcp-max-output-chars` (default `32000`).

### `GET /openapi.json`

Returns the runtime OpenAPI 3.0.3 JSON document describing all available HTTP endpoints and bearer security scheme.

```bash
curl http://127.0.0.1:8788/openapi.json \
  -H "Authorization: Bearer secret123"
```

## Errors

All failing endpoints return `{"error": "<message>"}`:

| HTTP Status | Meaning |
| --- | --- |
| `400` | Validation error (empty body, invalid `before` cursor, invalid reaction/kind/presence, missing local file, out-of-range attachment index, etc.) |
| `401` | `Authorization: Bearer <token>` is missing or invalid (every route except `/health`, unless started with `--allow-keyless`) |
| `403` | Insufficient Microsoft Graph permissions / missing token scopes (includes JWT `scp`/`roles` diagnostics); or the request guard refused the `Host` (`host not allowed`) or `Origin` (`cross-origin request refused`) |
| `404` | Target conversation, message, or cached thread not found |
| `415` | A JSON body on attachment download or message delete was sent without `Content-Type: application/json` |
| `500` | Unexpected Microsoft Graph, IO, or SQLite error |
