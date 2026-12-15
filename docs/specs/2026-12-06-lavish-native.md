# Lavish natively inside Overlord

Status: strategy "B" approved by the owner on 2026-12-06 (lavish as a hidden backend, Overlord's own shell). This spec settles what the strategy left open. The base is `main` at e5271441 (6.4.0). Lavish facts below were read from lavish-axi 0.1.100 (`dist/cli.mjs`), the version `packaging/pins.lock` pins.

## Goal

An agent publishes an HTML artifact with `overlord lavish <file>`. The user opens it inside Overlord's web app, next to the chat of the session that wrote it, in Overlord's look. They select a passage or an element, comment on it in Overlord's own popover, answer the artifact's forms, and send. The session receives an ordinary chat message headed `[cite · artifact …]`. No Chrome tab opens, no `laptop…:4387` link exists, and no agent runs `lavish-axi poll`.

Lavish stays a dependency we wrap, never edit: a pin bump either passes the contract tests or says what broke.

## Decisions

| # | Decision | Rejected |
|---|---|---|
| D1 | lavish-axi is installed at the pinned version by `overlord doctor --host --fix`, from a committed npm lockfile, into `<root>/tools/lavish-axi-<version>/`. Nothing runs `npx -y`. | `npx -y lavish-axi@<pin>` at run time (resolves the dependency tree afresh, downloads on first use); a global npm install |
| D2 | overlordd starts its own lavish server **on demand** (first publish or first view after it stopped), on 127.0.0.1 and a free port, with its own state dir `<state>/lavish`. Lavish's own idle shutdown stays as it is; the next need starts it again. | an always-on child fighting lavish's 30-minute idle exit; sharing the user's `~/.lavish-axi` daemon on :4387 |
| D3 | The browser never reaches lavish. overlordd reverse-proxies only the artifact's content (the page, its assets, lavish's annotation SDK) under `/lavish/v/<capability>/…`. Every lavish `/api/*` call is made by overlordd, server-side. | exposing lavish's port; proxying lavish's whole route table; lavish's own chrome (`/session/:key`) |
| D4 | The proxied path is authorized by a capability in the URL, minted by an authenticated API call from the user's web session. It is not authorized by the session cookie. | cookie auth: the cookie is `SameSite=Strict` (`api/session_auth.rs:72`), and a sandboxed artifact has an opaque origin, so its subresource requests (assets, `sdk.js`) carry no cookie |
| D5 | The artifact runs in an `<iframe sandbox>` without `allow-same-origin`, and lavish's own `content-security-policy: sandbox …` header is kept. Either alone gives the page an opaque origin: it cannot read Overlord's cookies, storage or API. | same-origin frames; a second port as a separate origin (needs its own TLS and Tailscale serve entry, for a protection the sandbox already gives) |
| D6 | The viewer is a side panel of the chat page, in the file panel's family: `side` and `full` ("Open large") modes, Escape steps back, a URL search param makes it a link. It opens in the chat of the session that wrote the artifact. | a Brief document (the Brief is a narrow column of asks and pins, not a reading surface); a standalone `/artifacts/:id` route (citing needs the author's composer beside it) |
| D7 | Feedback goes to the authoring session as a normal chat message, through the composer of the chat the panel sits in. A cite and a form answer become pending citations in that composer, shown and editable before Send. The existing `POST /api/sessions/{id}/prompt` carries them. | a new feedback queue in overlordd; lavish's `/api/:key/prompts` and `poll` loop; routing every message through the main session (the worker brief makes the lavish review loop the one exception to rule `ask`) |
| D8 | Citing uses Overlord's own popover. A small Overlord bridge script, injected into the artifact page by the proxy, reports a text selection or a clicked element (selector, tag, text, rectangle) to the parent. Lavish's in-frame annotation card is switched off with lavish's own `lavish:setAnnotationMode` message. Forms keep lavish's SDK: `window.lavish.queuePrompt` posts `lavish:queuePrompt`, which the viewer turns into a pending citation. | lavish's card (its shadow root hard-codes its colours under `:host{all:initial;…}`, so it cannot be themed); patching the SDK |
| D9 | Overlord's look comes in two layers: a design block printed before lavish's guidance by `overlord lavish design` and `overlord lavish playbook`, and an injected `overlord` daisyUI theme that maps lavish's daisyUI variables to Overlord's tokens, light and dark following the app. | rewriting lavish's design text; a fork of lavish's design assets |
| D10 | Every line of code that knows a lavish route, header, environment variable, injected tag or postMessage type lives in one adapter per side: `crates/overlord/src/lavish/adapter.rs` (server) and `web/src/features/artifacts/lavishProtocol.ts` (browser). Contract tests run both against the pinned version. | lavish knowledge spread across routes, CLI and components |
| D11 | An artifact is a row in overlord-db, owned by its authoring session and ticket. Live while the ticket is open (lavish watches the file); archived as one self-contained file (`lavish-axi export`) under `<state>/artifacts/` when the ticket closes; deleted 30 days after it ended. | copying every artifact into the state dir at publish (edits would stop reaching the viewer); keeping files in worktrees that are deleted with their ticket |
| D12 | `overlord lavish` is a plain CLI command agents run in their shell, not a verb of the verb tree, so it is not an MCP tool and the guard does not refuse it in the shell. | an MCP tool: the vendored skill tells agents to run a command, and the guard refuses in the shell any verb a session has as a tool |

## 1. The pinned runtime

### Install

- New `packaging/lavish/package.json`, depending on exactly `lavish-axi@<pin>`, and its `package-lock.json` (lockfile v3, every package with its `integrity`). Both are embedded in the binary (`include_str!`).
- `packaging/pins.lock`'s row becomes:

  ```
  npm lavish-axi 0.1.100 <sha256 of packaging/lavish/package-lock.json> lavish-axi need=design bin=node_modules/lavish-axi/dist/cli.mjs
  ```

  `managed=skills` goes: `overlord doctor --host --fix` installs it now. The row's checksum is the lockfile's sha256, and the pins.lock header's `npm` and `checksum` lines say so.
- `doctor::fix::install` gains `Kind::Npm`: it writes the two files into `<root>/tools/lavish-axi-<version>/` (kept, never overwritten, like a binary), then runs `<root>/bin/npm ci --omit=dev --ignore-scripts --no-audit --no-fund` there. npm checks every tarball against the lockfile's integrity. `<root>/bin/lavish-axi` links to `../tools/lavish-axi-<version>/node_modules/lavish-axi/dist/cli.mjs`.
- `--ignore-scripts`: the published tarball ships a built `dist/`; no install script is needed (0.1.100 declares only `prepare`, `prepack` and `build`).
- Node is the pinned `binary node` row (`need=design`). Lavish declares `engines.node >=22`; the pin is 26.13.1. Every lavish process runs as `<root>/bin/node <cli.mjs> …`, never through the shebang.
- `overlord doctor --host` reports the row like any other pin: installed at the pin, at another version, or missing.
- Tests in `tool_pins.rs`: the lockfile's sha256 equals the row's checksum, and the lockfile's `node_modules/lavish-axi` entry has the row's version.
- `just overlord-install-skills` drops its lavish step (`npx -y "lavish-axi@$lavish" --version`); its comment points at `overlord doctor --host --fix`.
- `session_files::pipelines`: `Lack::Npx { lavish }` becomes `Lack::Lavish { pin }`, "missing lavish-axi@<pin>: run `overlord doctor --host --fix`", found by `<root>/bin/lavish-axi`'s presence and target.

### Bumping the pin

README "Requirements" gains the procedure, and `just lavish-pin <version>` does the mechanical part:

1. `just lavish-pin <version>`: rewrites `packaging/lavish/package.json`, regenerates the lockfile with the pinned npm, writes the new version and the lockfile's sha256 into the `npm lavish-axi` row.
2. Re-vendor `skills/lavish` at the matching upstream commit and re-apply the packaging patch (§6), then `just skill-pin lavish <version>`.
3. `just lavish-upgrade-check <version>` (§8): the contract tests and the design lint against the new version.
4. Re-record the fixtures (`just lavish-record`) and review their diff. A changed route, message or injected tag shows there first.

### The server

New module `crates/overlord/src/lavish/` (`mod.rs`, `adapter.rs`, `runtime.rs`, `proxy.rs`, `store.rs`), one `Lavish` object held in `ApiDeps`.

- `Lavish::ensure()` returns a running server's port, or starts one. Single flight: one start at a time behind a tokio mutex; callers wait for it.
- Start: bind `127.0.0.1:0`, read the port, release it, spawn `<root>/bin/node <cli.mjs> server --port <port>` with a cleared environment plus exactly:

  | Variable | Value | Why |
  |---|---|---|
  | `LAVISH_AXI_HOST` | `127.0.0.1` | An explicit host turns off lavish's automatic Tailscale binding (its `server --help`); the server listens on loopback only |
  | `LAVISH_AXI_STATE_DIR` | `<state>/lavish` | Its own sessions, log and attachments, apart from the user's `~/.lavish-axi` |
  | `LAVISH_AXI_NO_OPEN` | `1` | Never opens a browser |
  | `LAVISH_AXI_TELEMETRY` | `0` | Lavish sends usage events to `a.kunchenguid.com` unless this is `0`, `false` or `off` |
  | `HOME`, `PATH` | overlordd's | `PATH` starts with the folder of the node in use, then `<root>/bin`, then overlordd's `PATH`, so lavish's own child processes find that node. Node and npm are found in `<root>/bin`, else on `PATH` (Homebrew's counts) |

- Ready: `GET /health` answers `ok: true` with `app: "lavish-axi"`, `version` equal to the pin, and `hosts` containing only `127.0.0.1`. Anything else: the child is killed and `ensure` fails with what it saw. Readiness waits up to 10 s.
- Stdout and stderr go to overlordd's log, prefixed `lavish:`. Lavish also appends to `<state>/lavish/server.log`.
- Exit: lavish exits by itself 30 minutes after its last live connection, and as soon as its last session ends. Overlord never connects a live client, so it exits 30 minutes after it started unless a publish or a view starts a new one first. An exit is not a failure. A clean exit (code 0) never counts. A non-zero exit, or one by a signal overlordd did not send, does, as does a start that never became ready; three of them within 60 s of their starts make `ensure` refuse for 5 minutes with the last stderr lines, and the doctor shows it.
- Shutdown: overlordd's shutdown sends `POST /shutdown {reason: "stop"}`, then SIGTERM after 2 s, then SIGKILL after 5 s.
- `overlord doctor` (daemon part) gains a `lavish:` line: `stopped (starts on demand)`, `running <version> on 127.0.0.1:<port>, pid <pid>`, or `failing: <why>`.

## 2. Artifacts

### Store

New table in overlord-db (`schema.sql`, migration 40; `crates/overlord-db/tests/schema.rs` `DEVIATIONS` gains a row for the table and one for its unique index):

| Column | Content |
|---|---|
| `workspace` | workspace key |
| `id` | `art-` plus 8 base32 characters, unique in the workspace |
| `session` | the authoring session's name |
| `slug` | its ticket at publish, null for a main session |
| `file` | the HTML file lavish serves: absolute, canonical |
| `title` | the page's `<title>`, else the file name; refreshed at each frame |
| `lavish_key` | lavish's session key for `file` |
| `state` | `open`, `ended` or `archived` |
| `created_ts`, `updated_ts`, `ended_ts` | epoch seconds; `ended_ts` null while open |

Primary key `(workspace, id)`. One `open` row per `(workspace, file)`.

### Publish

`overlord lavish <html-file>` calls `POST /api/artifacts` with the session's bearer token. overlordd:

1. Takes the session and ticket from the bearer. The user's web session and client tokens are refused: an artifact has an authoring session.
2. Canonicalizes the path and refuses it unless it ends in `.html` or `.htm`, exists, and lies inside the session's worktree (the ticket's `worktree`) or, for a session without a ticket, its working directory. Lavish serves the file's whole directory tree, dotfiles included, so the README asks agents to keep artifacts in their own folder (`.lavish/<name>/index.html`, lavish's own habit).
3. `ensure()`, then `POST /api/sessions {file, reopen: true}` on lavish (§7). It stores lavish's `key`.
4. Inserts or reopens the row: the same file republished while open is the same artifact; republished after it ended, the row goes back to `open`.
5. Pins it in the Brief (below) and answers `{id, title, url}`, `url` being the web app's link to the author's chat with the panel open.
6. Sends an `artifact` event `{id, session}` on the change stream of every open Overlord shell of the workspace (`lavish::shows`); each opens it in its dock's Artifacts tab, where the user already is, without taking the focus. The answer's `shown` says whether such a page was open.

When `shown`, the command prints the id and tells the agent the artifact is open in the user's window, not to open or paste its link. Otherwise it prints the link, to give the user, never to open. Then this paragraph, which replaces lavish's polling instructions:

> The user's feedback arrives as messages in your chat, each part headed `[cite · artifact <id> · …]`. Do not run `lavish-axi poll` or `reply`: answer in your chat, and edit the file to change the artifact; the viewer reloads by itself.

### View

`POST /api/artifacts/{id}/frame`, the user's web session only, body `{scheme: "light" | "dark"}`:

1. `ensure()`; if lavish no longer knows the key (state reset), `POST /api/sessions` again.
2. `POST /api/<key>/chrome-loads/begin` (lavish requires an `Origin` equal to its own, which the adapter sends), then `POST /api/<key>/artifact-loads/begin` with the handoff token.
3. Mints a capability (32 random bytes, base64url), bound to the lavish key and to the user's auth session, valid 12 hours or until that session logs out. Capabilities live in overlordd's memory; a restart drops them and the viewer asks again.
4. Answers `{src, revision, title, state}`, where `src` is `/lavish/v/<cap>/artifact/<key>/index.html?artifact_load_token=…&artifact_revision=…&overlord_scheme=<scheme>`.

### Reload

While a viewer holds a frame of an open artifact, overlordd polls the file's mtime once a second (only for artifacts framed in the last 2 minutes; the viewer re-frames at least every minute while visible). A change publishes an `artifacts` change on the front change stream, `{id, mtime}`; the viewer asks for a new frame and swaps it in, keeping its scroll through lavish's `lavish:restoreScroll` message. Lavish's own live-event socket is not used.

### End, archive, clean

- `overlord lavish end <file>` (the author) or the viewer's "End review" (the user, in two presses: the first turns it into "End review?"): `POST /api/artifacts/{id}/end`. overlordd calls lavish's `POST /api/end {file}`, sets `state = ended`, closes the Brief pin. An ended artifact still opens, read-only (no cite, no forms), with a banner.
- When the ticket closes (the swarm's close path, before its worktree is removed), each of its artifacts is archived: `<root>/bin/node <cli.mjs> export <file> --out <state>/artifacts/<workspace>/<id>.html` (lavish inlines the page's local assets into one file), then `file` points there and `state = archived`. An export that fails leaves the row `ended` with the error in overlordd's log; the viewer then says the file is gone.
- A new host cron row, `artifacts-clean` (seeded with `ensure_host_cron`, daily), removes archived and ended rows, and their archive files, 30 days after `ended_ts`.
- `GET /api/artifacts?session=&slug=` lists them, newest first.

### Where they are listed

- **Brief.** Publishing keeps one pin per artifact (the pins table's `source` key, `artifact:<id>`), titled with the artifact's title, under "Keep in mind". Its row opens the panel. Ending the artifact closes the pin.
- **Ticket.** `TicketPanel` gains an "Artifacts" row listing the ticket's artifacts with their state; each opens the panel in the author's chat.
- **Chat.** A sent artifact citation renders as a chip that opens the panel.

## 3. The proxy

`GET /lavish/v/{cap}/{*rest}`, mounted at the root router beside the SPA fallback, outside `/api` and its cookie gate.

- Unknown or expired capability: 404 with no body. Only GET and HEAD.
- `rest` must be one of, else 404; a `\`, a control character or an empty part (`a//b`) anywhere in it is a 404 too, as is a `.` or `..` part, and every forwarded path segment is percent-encoded but for letters, digits and `-._~`:
  - `artifact/<key>/index.html`, `<key>` being the capability's key;
  - `artifact/<key>/<asset path>`, same key;
  - `sdk.js?key=<key>&…`, same key;
  - `_overlord/<file>`: the Overlord kit (§5), served from the web build, not from lavish.
- Lavish requests carry `Host: 127.0.0.1:<port>` and a query string rebuilt from three of the browser's parameters (`key`, `artifact_load_token`, `artifact_revision`, each encoded afresh; a repeated one refuses the request), nothing else from the browser: no cookie, no `Authorization`, no `Origin`, no `Referer`. Lavish's `Set-Cookie` is dropped.
- Responses stream through (reqwest `stream` feature into an axum body), with these headers set by overlordd:
  - `content-security-policy`: lavish's own value (`sandbox allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads`), plus `; frame-ancestors 'self'`.
  - `referrer-policy: no-referrer`, so an artifact's CDN request never carries the capability.
  - `cache-control: no-store`, `x-content-type-options: nosniff`.
  - `_overlord/` fonts: `access-control-allow-origin: *` (an opaque-origin document loads fonts in CORS mode, with `Origin: null`).
- Two rewrites, both in the adapter, both pinned by contract tests:
  - In `index.html`: lavish's injected `<script src="/sdk.js?` becomes `<script src="/lavish/v/<cap>/sdk.js?`, and right after that tag the adapter inserts `<link rel="stylesheet" href="/lavish/v/<cap>/_overlord/theme.css">` and `<script src="/lavish/v/<cap>/_overlord/bridge.js"></script>`. A page without lavish's tag (lavish changed its injection) is refused with 502 and a log line naming the adapter check that failed.
  - Nothing else. Lavish's SDK names one absolute path, `/whiteboard-frame`, used only by lavish's opt-in whiteboard (Mermaid editing). The proxy does not serve it; the design block tells agents not to opt in.
- The service worker (`web/src/sw/worker.js`) passes `/lavish/` through to the network, like `/api/`.
- The web app's CSP is unchanged: `frame-src` falls back to `default-src 'self'`, which the same-origin proxy path satisfies.

## 4. The viewer

New feature folder `web/src/features/artifacts/`.

- **Placement.** `/sessions/$name?artifact=<id>` opens the panel beside that chat. It shares the file panel's layout (`WithFilePanel`: resizable split, `side` and `full`, Escape from full to side to closed, full on a phone). A file and an artifact are never open at once: opening one closes the other.
- **Which chat.** Every link to an artifact (Brief pin, ticket row, chat chip, publish output) targets its author's chat. If the author's session no longer exists, the workspace's main session's chat.
- **Head.** Title, state chip (`open`, `ended`, `archived`), "Cite element" toggle, "Open large" / "Back to side", "End review" (open artifacts), close. Heights and inset follow the one-ruler layout (`HEADER_BAR`, `--header-control-h`).
- **Frame.** `<iframe sandbox="allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads" referrerpolicy="no-referrer" src={frame.src}>`. Never `allow-same-origin`. Loading, a failed frame (lavish down, file gone) and an ended artifact each have their own state in the panel.
- **Theme.** On load and on every theme change, the viewer posts `overlord:scheme {scheme}` to the frame; the bridge sets `data-overlord-scheme` on the page's root.
- **Messages.** `lavishProtocol.ts` accepts a message only when `event.source` is the frame's window and its `artifact_load_token` is the current frame's. It handles:

  | From the frame | Effect |
  |---|---|
  | `overlord:selection {selector, tag, text, rect}` (bridge) | Overlord's cite popover over the frame at `rect` (offset by the frame's position): "Cite" then the comment field ("Comment on this excerpt (optional)"), as in `CiteSelection`/`CommentField`, at `--z-pane-popover` |
  | `overlord:element {selector, tag, text, rect}` (bridge, "Cite element" on) | the same popover, anchored on the element |
  | `lavish:queuePrompt {prompt}` (lavish SDK, from a form) | a pending citation: excerpt `prompt.text`, comment `prompt.prompt` (with its "Context data" block), selector `prompt.selector` |
  | `lavish:sendQueuedPrompts` | focuses the composer's Send; never sends by itself |
  | `lavish:documentMeta {title}` | the head's title |
  | anything else | ignored |

  To the frame: `lavish:setAnnotationMode {enabled: false}` once loaded, `lavish:restoreScroll` after a reload, `lavish:revealElement {selector}` when the user clicks a sent citation's chip.
- **The composer.** `Citation.source` becomes a union: the existing chat excerpt, or `{kind: "artifact", id, title, file, selector}`. Its marker:

  ```
  [cite · artifact art-k3j9x2qd · section#plans > div.card:nth-of-type(2)] What follows is about this part of the artifact "Billing options" (/abs/path/.lavish/billing/index.html); open it before answering.
  ```

  followed by the quoted text, the `↳` comment, and the blank line, exactly as chat citations do. A commented block ends its marker with the existing sentence about the `↳` lines. `parseCited` reads both markers back, so a sent message shows chips. A selector is never cut (the bridge builds the shortest one that matches its element alone, and a `]` in it is written as the CSS escape `\5d `); the quote is the excerpt length chat citations already allow.
- **Coordination.** The global layout ticket and its follow-ups (layout rail head, footer strip, Brief ruler, settings page, chat action events, motion install, excerpt popover scroll) were all closed on 2026-12-06, so no layout session coordinates this work. The viewer reuses the file panel, the one-ruler head and the z-index scale in `index.css` (`--z-float` 10, `--z-pane-popover` 20, `--z-chrome` 30, `--z-overlay` 50); it adds no new layer.

## 5. Overlord's look

### The design block

`packaging/lavish/design-block.md`, embedded in the binary, printed by `overlord lavish design` and `overlord lavish playbook [id]` before lavish's own output, under a rule line. It says, in this order:

1. "This supersedes lavish's design guidance below wherever they disagree. The artifact opens inside Overlord, so design it from Overlord's DESIGN.md."
2. Put `data-theme="overlord"` on `<html>` and keep lavish's CDN snippet (Tailwind browser runtime and daisyUI) as `lavish-axi design` gives it; never switch daisyUI themes.
3. Colours: only daisyUI semantic classes (`bg-base-100`, `text-base-content`, `btn-primary`, `badge-success`…) or `var(--color-…)` daisyUI variables. No hex, `rgb()`, `hsl()` or named colours, no gradients.
4. Type: no `<link>` or `@import` of fonts, no `font-family` (the theme sets Geist and Geist Mono); Tailwind's `text-xs` to `text-2xl` only.
5. Spacing on Tailwind's 4px scale; corners from the theme (`rounded-box`, `rounded-field`).
6. No emoji. No whiteboard opt-in (`data-lavish-whiteboard`): the viewer does not serve it.
7. Recipes, each a short snippet using only the above: comparison cards, a table, an option form, a diagram (Mermaid without the whiteboard), a code block.
8. "Keep lavish's functional rules": the `input` playbook for choices (`data-lavish-question`, `window.lavish.queuePrompt`), and no horizontal overflow at 390 px.
9. "Publish with `overlord lavish <file>`; feedback arrives in your chat."

### The injected theme

`web/src/features/artifacts/kit/theme.css`, built by Vite into `web/dist/artifact-kit/` with `bridge.js` and the Geist font files; served under `_overlord/`.

- It sets daisyUI v5's variables (`--color-base-100/200/300`, `--color-base-content`, `--color-primary`/`-content`, `secondary`, `accent`, `neutral`, `info`, `success`, `warning`, `error` with their `-content`, `--radius-box`, `--radius-field`, `--radius-selector`, `--border`, `--depth`, `--noise`) and `font-family` on `:root:root` and `:root:root [data-theme]`, so it wins over any daisyUI theme the page picked. One block per scheme, keyed on `[data-overlord-scheme="dark"]`; light is the default.
- Values are Overlord's tokens as literal colours (an opaque-origin page cannot read the parent's variables), generated from `web/src/index.css` by `web/scripts/artifact-theme.ts` at build time. Mapping: `base-100` ← `card`, `base-200` ← `background`, `base-300` ← `surface-3`, `base-content` ← `foreground`, `primary` ← `primary`, `accent` ← `accent-foreground`, `neutral` ← `muted-foreground`, `info`/`success`/`warning`/`error` ← `info`/`ok-core`/`warn-core`/`danger-core`, each `-content` ← its paired foreground.
- A unit test fails when a token the mapping names is missing from `index.css`.
- Lavish's own variables are not themed: its chrome is never shown.

### The bridge

`web/src/features/artifacts/kit/bridge.ts`, built to `bridge.js`, about 150 lines, no dependency:

- Reads `overlord_scheme` from its URL and sets `data-overlord-scheme`; then follows `overlord:scheme` messages from `parent`.
- Once a non-empty selection settles (mouse up, or a 250ms pause: a long press or Shift+Arrows has no mouse up), posts `overlord:selection` with the selection's text, the closest element's selector (an `#id` when unique, else the last steps of a `tag:nth-of-type` path, as few as match it alone, from the nearest ancestor with a unique id or from the root), its tag and the selection's bounding rectangle.
- With "Cite element" on (an `overlord:citeElement {on}` message), shows a crosshair cursor, outlines the hovered element and posts `overlord:element` on click, swallowing the click.
- Posts `overlord:unselect` when a reported selection collapses; drops the page's selection on `overlord:clearSelection`.
- Posts with `artifact_load_token` read from its URL, like lavish's SDK, so the viewer can tell frames apart.

## 6. The wrapper command and the brief

### `overlord lavish`

A CLI command (D12), `crates/overlord/src/cli/lavish.rs`:

| Invocation | Does |
|---|---|
| `overlord lavish <html-file> [--no-open] [--no-gate] [--reopen]` | publishes (§2); the flags are accepted and ignored |
| `overlord lavish end <html-file>` | ends the artifact |
| `overlord lavish design` | the design block, then `lavish-axi design` |
| `overlord lavish playbook [id]` | the design block, then `lavish-axi playbook [id]` |
| `overlord lavish export …`, `libraries …` | `lavish-axi` with the same arguments |
| `overlord lavish --help`, `<command> --help` | three lines on what Overlord replaces, then lavish's help |
| `overlord lavish poll`, `reply` | refused, exit 2: "Overlord delivers the user's feedback as messages in your chat; answer there." |
| `overlord lavish share` | refused, exit 2: it publishes to a third-party host |
| `overlord lavish stop`, `setup …` | refused, exit 2: overlordd runs the server; hooks are not used |

Pass-through runs `<root>/bin/node <cli.mjs> <args>` with `LAVISH_AXI_STATE_DIR=<state>/lavish`, `LAVISH_AXI_NO_OPEN=1` and `LAVISH_AXI_TELEMETRY=0`, and prints its output unchanged. A missing install says to run `overlord doctor --host --fix`.

### The skill

`skills/lavish/SKILL.md` keeps upstream's text. The packaging patch, today `npx -y lavish-axi@<pin>` in place of `lavish-axi`, becomes `overlord lavish` in place of `lavish-axi`; line 26's sentence keeps its shape ("invoke it with `overlord lavish <html-file>`"). `pipelines.rs`'s test asserts `overlord lavish` and no `npx`. `just skill-pin lavish 0.1.100` refreshes the checksum. README's packaging-patch paragraph says the new substitution.

### The `design` rule

`crates/overlord/templates/worker.md`'s rule `design`, step (2), becomes: "then 3 to 4 alternatives in one `lavish` artifact published to Overlord (`overlord lavish <file>`; the `lavish` skill and `overlord lavish design` give the rest), and end your turn: the user's choice and comments arrive as messages in your chat." The rule keeps the rule-`ask` exception, now worded "The artifact's feedback is the user's own review surface". The goldens that quote the rule are re-blessed (`config-get`, `render/brief.json`).

## 7. The adapter

`crates/overlord/src/lavish/adapter.rs` is the one place that knows lavish's server:

| Lavish surface | Used for |
|---|---|
| `server --port`, the four environment variables of §1 | start |
| `GET /health` (`ok`, `app`, `version`, `hosts`) | ready, doctor |
| `POST /shutdown {reason}` | stop |
| `POST /api/sessions {file, reopen}` → `{key, status}` | publish, re-register |
| `POST /api/<key>/chrome-loads/begin` (same-origin `Origin`) → `chrome_load_token` | frame |
| `POST /api/<key>/artifact-loads/begin {request_id, request_sequence, chrome_load_token}` → `artifact_load_token`, `artifact_revision` | frame |
| `GET /artifact/<key>/index.html?artifact_load_token&artifact_revision`, `GET /artifact/<key>/<asset>`, `GET /sdk.js?key&…` | proxy |
| the injected `<script src="/sdk.js?…"></script>` | proxy rewrite |
| `POST /api/end {file}` | end |
| `export <file> --out <path>` | archive |
| `design`, `playbook`, `export`, `libraries`, `--help` | wrapper |

`web/src/features/artifacts/lavishProtocol.ts` is the browser half: the message types of §4's table, `lavish:setAnnotationMode`, `lavish:restoreScroll`, `lavish:revealElement`, and the `queuePrompt` item's fields (`selector`, `tag`, `text`, `prompt`).

## 8. Contract tests and the design eval

### Contract tests

- **Recorded, in `just test`.** `crates/overlord/tests/fixtures/lavish/<version>/` holds what the pinned lavish answered: `/health`, `/api/sessions`, both load handshakes, an artifact page with its injected tag, and the list of `lavish:` message types found in `sdk.js`. The adapter's unit tests parse them; a web unit test checks that every message type `lavishProtocol.ts` handles is in the list. `just lavish-record` re-records them from the installed pin.
- **Live, in `just lavish-contract [version]`.** Installs the version into a temporary root (the pin by default), starts it through `Lavish`, publishes a fixture artifact, frames it, fetches every proxied path, checks the rewrite, checks `sdk.js` still holds every handled message type, runs `design`, `playbook input` and `export`, ends it, and stops the server. Gated like `test-omp`: an ignored test run with `OVERLORD_REQUIRE_LAVISH=1`.
- **Upgrade, `just lavish-upgrade-check <version>`.** The live contract tests and the design lint against a candidate version, with no change to the pin. Its output names each failing surface of §7's table.
- CI is unchanged: its Rust job runs the recorded tests through `just test`. The live tests need node and the network, as `test-omp` needs omp.

### The design eval

`scripts/lavish-eval/` (TypeScript, run with bun):

- `prompts.json`: 20 artifact requests across the playbooks (comparison, table, plan, diagram, code, input, explanation, slides) and the content Overlord produces (design alternatives, PR reviews, reports, triage forms).
- `generate.ts`: one model call per prompt, with the system text `overlord lavish design` plus the matching `overlord lavish playbook <id>` prints, writing `corpus/<id>.html`. It needs `OPENROUTER_API_KEY`, like the workspace-create evals; the model is a parameter.
- `lint.ts`: flags hex, `rgb()`, `hsl()` and named colours in styles; `font-family`, font `<link>`s and `@import`s; gradients; emoji; a `data-theme` other than `overlord`; a form without `data-lavish-question` or without `window.lavish.queuePrompt`; and horizontal overflow, measured with Playwright (web's) at 390, 900 and 1440 px with the theme injected.
- `just lavish-design-eval [model]` generates and lints; `just lavish-lint` lints the committed corpus and the committed bad samples (`scripts/lavish-eval/bad/`, each expected to fail its one rule), with no key. `just lavish-upgrade-check` runs `lavish-lint`.

## 9. Upstream proposal (draft, not sent)

To send only with the owner's go, as an issue on kunchenguid/lavish-axi:

> **Embed mode for hosts that bring their own shell.** Overlord runs lavish as a backend and shows artifacts in its own UI. Today that needs knowledge of undocumented internals. We would like, each optional and off by default:
> 1. `server --embed`: no chrome, no idle shutdown, no Tailscale binding, telemetry off; documented JSON routes for open, load handshake and end.
> 2. `--base-path <prefix>`: every absolute URL lavish emits (`/sdk.js`, `/whiteboard-frame`, `/whiteboard-assets/`) under the prefix, so a reverse proxy needs no rewrite.
> 3. A stable, versioned annotation protocol: `lavish:queuePrompt` and its item documented, plus `data-lavish-annotate="host"`, which posts selection and element events (selector, text, rectangle) instead of drawing lavish's card, so the host draws its own popover.
> 4. `--theme-css <file>`: a stylesheet injected after the SDK, so a host can map daisyUI variables to its tokens.
>
> We would keep using everything else (the SDK, forms, layout diagnostics, export) unchanged, and can send PRs.

## 10. Pull requests

Each is green on `just check`, `just test` and `just web-gate` on its own; web PRs carry before/after screenshots from `just web-fake`.

| # | Branch | Content | Depends on |
|---|---|---|---|
| 1 | `feat/lavish-native` | this spec | — |
| 2 | `feat/lavish-runtime` | §1 (lockfile, `Kind::Npm` install, pin row, doctor lines, `Lavish` runtime), §2's store and API (publish, frame, end, list), §3's proxy, `overlord lavish <file>` and `end`, the recorded contract tests of the server half | 1 |
| 3 | `feat/lavish-viewer` | §4's panel, frame, theme kit and bridge build, reload, Brief pin and ticket row, the service-worker pass-through | 2 |
| 4 | `feat/lavish-cite` | §4's cite popover, forms, composer artifact citations, chips, `lavish:revealElement` | 3 |
| 5 | `feat/lavish-wrapper` | §5's design block, the rest of `overlord lavish`, the skill's packaging patch, the `design` rule, goldens | 2 |
| 6 | `feat/lavish-contracts` | §8's live and upgrade recipes, `lavish-record`, the design eval and its corpus | 4, 5 |
| 7 | `feat/lavish-archive` | §2's archive at ticket close and the daily cleaning, README (bump procedure, artifact folders) | 2 |

## Testing

- `just check`, `just test`, `just web-gate` on every PR.
- `just lavish-contract` and `just lavish-lint` from PR 6 on.
- By hand once PR 4 ships, on `just web-fake` and then on the user's install: a worker runs `overlord lavish .lavish/demo/index.html`; the Brief shows the pin; the panel opens beside its chat in both themes; a selection cites with a comment; a form answer queues; Send delivers one message headed `[cite · artifact …]` to that session; editing the file reloads the panel; `overlord lavish end` closes the pin.
- The user's existing `~/.lavish-axi` reviews on :4387 keep working throughout: Overlord never touches that state dir or port, and the `npx -y lavish-axi@<pin>` flow keeps working for any session still following the old skill text, since npx stays installed with node.
