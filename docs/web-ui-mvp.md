# Tooler Web UI: MVP

## Goal

Add an optional local web interface for discovering and inspecting Tooler playbooks,
without changing the CLI's role as the primary interface. The web server is started
explicitly; installing Tooler does not start a background service.

`tooler web` is a local, read-only console. This document records its current scope,
security constraints, and accepted direction for future UI work.

## MVP scope

The first version is **read-only**:

- Show the selected project path and available playbooks, with search and validity filters.
- Inspect a playbook's task tree and declared parameters.
- Run playbook lint/validation and show actionable findings.
- Browse local Tooler command-invocation history (metadata only).
- Show the playbook schema and link to the existing CLI/docs for authoring.

Do not include arbitrary command execution, configuration editing, secret values,
remote server details, or playbook execution from the UI in the MVP. This keeps the first web
surface useful while substantially limiting the impact of browser-origin attacks.

## Proposed structure

- `web/`: React + TypeScript + Vite application; static production assets are embedded
  in the Tooler binary so users do not need Node.js to run the released application.
- `src/commands/web.rs`: optional `tooler web` subcommand and Axum server.
- Reuse Axum (already a dependency) and expose a small, purpose-built API. Do not expose
  the MCP router or a generic "run CLI command" endpoint to the browser.
- Resolve the project root once at startup. API operations may inspect only playbooks
  within that root; paths from requests must not escape it.

## Initial API sketch

- `GET /api/v1/health` — server and project readiness, with no local paths or secrets.
- `GET /api/v1/playbooks` — names and safe summary metadata.
- `GET /api/v1/playbooks/{id}` — task tree and declared parameters for a validated ID.
- `GET /api/v1/playbooks/{id}/lint` — static findings, with no network connections or
  side effects.
- `GET /api/v1/history` — local command-history metadata, queried through a CQRS handler
  and read-only repository.
- `GET /api/v1/schema` — the playbook JSON Schema.

Prefer calling shared Rust functionality directly. If the CLI must be invoked during
the prototype, use a fixed allowlist of subcommands and argument vectors, never a shell
command assembled from request data. Return bounded output and stable JSON structures.

## Security requirements

- Bind to `127.0.0.1` by default and reject non-loopback addresses in the MVP.
- No implicit startup, unauthenticated remote mode, CORS wildcard, or user-supplied
  filesystem paths.
- Require same-origin requests; validate `Host`/`Origin`, use a restrictive CSP, and
  avoid serving user-controlled HTML.
- Generate a random per-process UI token. Deliver it through a one-time launch URL
  fragment (not a query parameter), move it into session-scoped browser storage, and
  remove it from the address bar. Require the token on API requests.
- Do not expose credentials, keychain contents, environment variables, full config,
  arbitrary command output, or arbitrary user-supplied filesystem paths. The selected
  project path is intentionally shown in this local-only console.
- Add tests for loopback-only binding, auth failure/success, origin rejection, path
  traversal, and the absence of side effects in inspection/lint endpoints.

The token is defense in depth, not permission to expose the service to a network. A
future remote-access mode needs a separate design for authentication, TLS, permissions,
and auditing.

## Milestones

1. **Read-only prototype:** embed the React build, add the loopback server and the
   health/playbook/schema/lint endpoints, and cover the security requirements above.
2. **Usability pass:** exercise the flow with real projects and verify that malformed or
   very large playbooks produce bounded, useful errors.
3. **Visual exploration:** consider a graph view that visualizes the existing YAML
   playbook without editing or executing it. YAML remains the canonical, flexible format.
4. **Release decision:** document the optional feature, CI-build the frontend, and verify
   platform release artifacts contain the embedded UI.

## MVP decisions

- The UI focuses on playbook inspection and local command history. Play history may show
  the playbook filename, but history does not store a project path or identify the project.
- Contributors use Node.js 20+ and `npm ci` to build the UI. Released binaries include
  the generated static assets and do not require Node.js.
- Project selection is fixed at startup: run `tooler web` inside the project to inspect.
- Dark mode is the default; users can switch to light mode, with the choice remembered
  in browser local storage.
- The console supports searchable/filterable playbooks, expandable nested task groups,
  a read-only task flow map, file modification times, explicit lint severity categories
  and task links, YAML line/column feedback, keyboard-operable controls, and recovery
  guidance for expired sessions.
- History lists only metadata already recorded by Tooler: command family, outcome, start
  time, duration, and optionally the playbook filename. It does not store paths or claim
  to provide per-task details.
- The interface will remain read-only for user-authored playbooks. Generic web execution
  and a node-based workflow editor are out of scope: personalized playbooks are too
  flexible to safely and maintainably translate into UI-specific execution controls.
- The flow map visualizes existing playbooks without replacing YAML or restricting its
  full feature set.

## Usability improvements

Implemented improvements that preserve the read-only security boundary:

- Playbook file modification times are displayed in the detail view.
- Lint severity categories are explicit in the shared finding model, not inferred from
  diagnostic wording.
- A read-only flow map visualizes task order and nested branches while keeping YAML
  canonical.
- Invocation history can identify/filter a playbook by filename without recording
  project paths, arguments, values, or task output.

Remaining follow-up: broaden screen-reader and responsive-layout testing. These
improvements do not add web execution, node-based authoring, configuration editing, or
access to secrets.
