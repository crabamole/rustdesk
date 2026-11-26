# RustDesk API Server Roadmap

Corporate deployment features for [crabamole/rustdesk-api](https://github.com/crabamole/rustdesk-api).

**Base:** sctgdesk-api-server (AGPL-3.0)  
**Updated:** 2026-10-26

## Architecture Context

- rustdesk-api (Rust/Rocket) and hbbs run as separate deployments (separate pods in the Helm chart) sharing one PostgreSQL database; hbbs reads/writes only the `peer` table
- The api-server owns the schema (sqlx migrations); hbbs never runs DDL and waits at startup until the schema exists
- hbbs calls the api-server over HTTP (`API_SERVER`, the apiserver Service) for every connection request that carries a token: `POST /api/audit/ref` validates it and returns the audit reference; with `LOGGED_IN_ONLY=Y` a missing or rejected token is refused
- crabamole/rustdesk and crabamole/rustdesk-server pin the same commit of our `hbb_common` fork ([crabamole/hbb_common](https://github.com/crabamole/hbb_common)), so their protos match
- lejianwen/rustdesk-api was evaluated and rejected (AGPL violation, DMCA history)

## Phase 1: Foundation

Core infrastructure that unblocks everything else.

### Postgres Support
- [x] rustdesk-server (hbbs): Postgres only via required `DB_URL=postgres://...`; native `PgPool`; never creates tables, waits for the api-server schema with backoff before opening ports
- [x] rustdesk-api: Postgres only via required `DATABASE_URL=postgres://...`; native `PgPool`; schema delivered as sqlx migrations (`0001_initial`); connect + migrate retried with backoff
- [x] SQLite removed from both servers (code, schema files, dependencies)
- [x] Helm chart 0.3.0: bundled single-instance PostgreSQL (default) or external via `database.url` / `database.existingSecret`; hbbs and api-server in separate pods with startup probes; hbbs PVC removed
- [x] Tests run against a real Postgres (testcontainers, one reused container per repo)

### Persistent Sessions
- [x] Move token store from in-memory `RwLock<HashMap<Token, AccessTokenInfo>>` to the `session` table
- [x] Tokens survive restart and can be shared across replicas (OIDC logins in progress are kept in Postgres too; see Multi-Replica)
- [x] Expired sessions are purged at login; deleting a user removes their sessions

### Proto Update
- [x] rustdesk-server's `hbb_common` bumped from `2985cd8` to the client's `69cea8d` (2026-10-03), which adds `ControlledContext` for audit attribution; no server behaviour change
- **Note:** bump both repos together when a feature needs newer upstream commits

### Fix Known Auth Bugs
- [x] JWT `aud` must be string (not array) — fixed with custom `deserialize_aud`
- [x] Inverted `disable` field logic — fixed: `(!disable) as u32` now maps correctly
- [x] Hardcoded Rocket `secret_key` — no private cookies used, plain cookies + JWT only; not a security issue
- [x] OIDC users are created active (`OAUTH2_CREATE_USER=1`, the chart default); set `0` to require activation by an admin
- [x] Swallowed errors in token validation — logged at `debug` level, returns Unauthorized
- [x] Non-admin could promote self to admin via `PUT /api/user` — privileged fields now ignored for non-admins
- [x] Malformed Bearer token caused 500 — now 401
- [x] Found by e2e hardening and fixed: `GET /api/groups` 404 on legacy schema, `/api/software/version/server` panic, `/api/sysinfo` panic / false success, Linux peer count, user-delete count, tag color overflow on Postgres, shared address book rule decoded as 0

### OIDC-Only Login
- [x] No passwords: password login, the password column and bcrypt are gone; the built-in `admin` account is removed on upgrade
- [x] Admins are promoted only by the operator: `rustdesk-api admin promote|demote <email>` (via `kubectl exec`)
- [x] Accounts keyed on the OIDC `sub` claim; `name` and `email` are display fields
- [x] Provider file validated at startup and by `rustdesk-api oidc check`; generic `Oauth2` provider needs `issuer`
- [x] ID token `iss`, `aud` and `exp` checked
- [x] Logins return only to the browser or native client that started them (see Login Bound to Its Starter); pending logins expire after 3 minutes
- [x] Web console loads nothing from the internet; `/api/doc` removed (`rustdesk-api openapi` prints the spec)

## Phase 2: Auth & Observability

Make authentication fast and auditable.

### Access Log
- [x] One api-server log line per request (method, path without query, status, time); probes are not logged. `RUST_LOG` filters the logs, default `info,rocket=warn` (api 3.6.0)

### JWT Token Verification (parked)
- **Parked (2026-10-11):** the api-server runs several replicas and the HA tests show viewer connections surviving its restarts and a Postgres outage, and the per-connection call is one in-cluster request at session setup. Local JWT checks would delay revocation and need a redesigned audit reference, so revisit only if measurements show this call limiting connection setup.
- [ ] Replace the per-connection HTTP roundtrip to `/api/audit/ref` with local JWT verification at hbbs
- [ ] API server issues signed JWTs at login; hbbs verifies using public key
- [ ] Eliminates hbbs's HTTP call to the api-server per connection
- **Depends on:** Persistent Sessions
- **Trade-off:** hbbs can no longer see a revoked session until its JWT expires; keep JWT lifetimes short
- **Conflict:** the same call now mints the stored audit reference (`/api/audit/ref`); removing it needs a self-contained signed reference instead (audit spec §13)

### Audit Logging
Spec: [rustdesk-api/docs/audit-api-spec.md](https://github.com/crabamole/rustdesk-api/blob/main/docs/audit-api-spec.md)
- [x] Connection lifecycle (`new`, `authorized`, `close`) recorded as one row per connection, with nonce-based deduplication
- [x] Client address resolved through trusted proxies (see Trusted Client Address)
- [x] Session notes (spec §4, §8)
- [x] Authentication on `GET /api/audit/conn/active`
- [x] Error replies for `POST /api/audit/file` and `/alarm` per the spec
- [x] Viewer **user** attribution: hbbs sends `ControlledContext` (spec §11)
- [x] Admin read API `GET /api/audits/{kind}` and a console page
- [x] Viewer machine on connection rows: hostname, OS and login address from the viewer's latest native login by the same user (self-reported); viewer rows are per machine and user
- [x] Login audit: one row per OIDC sign-in (native, web, console) with user, client type, RustDesk ID, hostname, OS, address and outcome, including failures (design: [design-login-audit.md](design-login-audit.md))
- [ ] Device registration audit: first registration, key change and owner change per device ID
- [x] Console page: disconnect an active connection
- [ ] Console page: date, user and viewer filters, a detail view per record, and full alarm details
- [ ] CSV export of the audit log
- [ ] Log retention: a limit in days per kind of log, set in the console (design: [design-audit-retention.md](design-audit-retention.md))
- [x] Console (admin action) logging: every admin change and CLI admin command (design: [design-console-audit.md](design-console-audit.md))
- [x] Reject audit records from unregistered devices (spec §12.1); bind audit references to the target device (design: [design-audit-authentication.md](design-audit-authentication.md))
- [ ] hbbs raw-TCP proxy for api-server calls (spec §2.2; only with `USE_RAW_TCP_FOR_API=Y` or api-server errors)
- [x] End a device's open rows whose `close` record was lost (e.g. the Linux client restarting `--server` right after the last connection closes), by diffing against heartbeat `conns`

### Trusted Client Address
- [x] hbbs, hbbr and the api-server take the client address from `X-Forwarded-For`, walked from the right past `TRUSTED_PROXIES` (chart value `trustedProxies`, required); `X-Real-IP` is not read and an empty list trusts no peer (after chart 0.9.0; before, the chart's nginx resolved the address)
- [x] hbbs registration rate limits configurable (`IP_BLOCK_PER_MINUTE`, `IP_BLOCK_IDS_PER_DAY`); hbbr checks its blocklist against the resolved address

### Login Bound to Its Starter
- [x] `POST /api/oidc/auth` requires `returnTo` (loopback for native, own origin for browsers) and a PKCE challenge; the callback redirects there with a one-time result; `POST /api/oidc/token` redeems it with the verifier
- [x] `nonce` and PKCE toward the identity provider; the ID token comes from the token endpoint over TLS
- [x] Removed: `GET /api/oidc/auth-query`, the confirmation page and the login cookie
- [x] Console login page uses the new flow
- [x] Browser logins return only to the console and web-client login pages
- Design: [design-oidc-login.md](design-oidc-login.md); replaces the earlier public-client plan. No backward compatibility: release notes and `UPGRADING.md` state the version pairing
- **Depends on:** our own native client builds ([native-client-roadmap.md](native-client-roadmap.md))

## Phase 3: Policy & Control

Enforce organizational policies on client behavior during remote sessions.

### Client Config Endpoint
- [ ] `GET /api/client-config` (no login) returns the client settings this deployment expects (rendezvous server, api-server, key; hbbs hands out the relay), so users and support can check a `RustDesk2.toml` against it

### Strategy Push
- [x] Heartbeat response delivers `StrategyOptions.config_options` (one global policy, Pro send-on-change semantics, re-push)
- [x] Controls: the client's Permissions settings (allow-list in the api-server)
- [ ] Named policies assigned to devices, users and device groups

### Control Role Enforcement
- [ ] hbbs decides permission policy per connection (based on user/group)
- [ ] Sends `ControlPermissions` bitmask to client
- Stock clients already enforce the bitmask (clipboard, file transfer, keyboard, terminal, camera, privacy mode, block input), so this is server-side work only; not yet tested end to end
- [ ] Design doc complete
- **Depends on:** Strategy Push

### Same-User Access
- [x] A viewer connects without the device password when the same user is logged in on the device (opt-in per deployment)
- [x] The device login is signed with the device key; the api-server records the owner only when the signature matches the registered key
- [x] The device accepts the flag only on a verified `wss` rendezvous link with a `wss` relay, and only when the owner key is its own key
- [x] Audit: such sessions have `primary_auth` 5 (same user)
- Switch on the api-server (`SAME_USER_ACCESS`), off by default; no `custom.txt` key. Owners are recorded even when the switch is off
- Status: released (clients 1.5.0-2, rustdesk-server 1.1.16-6, rustdesk-api 3.7.0), off by default. Verified by e2e and on Linux; Windows and macOS not tested yet
- Design: [design-same-user-access.md](design-same-user-access.md); needs our native builds on the device ([native-client-roadmap.md](native-client-roadmap.md))

## Phase 4: DLP & Compliance

Data loss prevention controls for regulated environments.

### Clipboard Direction Control
- [x] Device → viewer blocked: the DC's signed `custom.txt` sets `one-way-clipboard-redirection`
- [ ] Viewer → device blocking per deployment (not built; today only by turning clipboard off)
- [x] Design doc exists (`docs/design-clipboard-direction.md`)
- **Depends on:** our own native client builds ([native-client-roadmap.md](native-client-roadmap.md)) — RustDesk's `one-way-clipboard-redirection` is a built-in setting that strategy options and `RustDesk2.toml` cannot set

### Client Attestation
- [ ] Verify connecting clients are corporate-managed builds
- [ ] hbbs validates client identity before allowing connections
- [x] Design doc exists (`docs/design-trusted-builds.md`)
- **Depends on:** our own native client builds ([native-client-roadmap.md](native-client-roadmap.md))

### Device Admission
- [x] Switch `DEVICE_ADMISSION`, off by default: when on, new devices are pending and only admitted devices can be controlled; others act as viewers at most
- [x] Admission stays with the device across accepted key changes (reinstall)
- [x] Console and CLI: pending list, admit, reject, reset to pending
- [x] Our desktop builds show pending or rejected on the device (heartbeat field `admission`)
- [x] Phase 2: admission webhook — the api-server asks a deployment-owned service (e.g. an asset inventory) to admit or reject pending devices; signed with a dedicated Ed25519 key. A runnable example receiver is in rustdesk-api `examples/admission-webhook`
- Status: released (rustdesk-server 1.1.16-7, rustdesk-api 3.9.0, clients 1.5.0-6). rustdesk-server and rustdesk-api must ship together (migrations 0019 and 0020). Verified on Linux, Windows and macOS (2026-11-06)
- Design: [design-device-admission.md](design-device-admission.md); works with stock clients

## Web Console

- [x] Devices page: one Actions menu per row (admission, Ask webhook, Reset key) instead of a stack of buttons; Online, Offline or Disabled with the last-seen time; a Hostname column; "Desktop user" for the sysinfo user; admission as a badge with the last webhook result under it
- [ ] Devices: delete a device. The old Delete button did nothing and was removed; a working one needs an API call and a decision on the device's audit records and owner session
- [ ] Devices: an Owner column (the user of the device's owner session), so admins do not read the desktop user as the owner
- [ ] Devices: show the admission column, filter and actions only when device admission is on; the console needs the switch state from the api-server
- [ ] Devices: a detail view (CPU, memory, client version, owner, admission history)

## Pagination

Follow the RustDesk Pro API paging (`current`, `pageSize`, `{ total, data }`) on every list, so large fleets stay usable.

- [x] `GET /api/peers` honours `current` and `pageSize`; `total` counts every match, so clients paging 100 at a time get each device once (it used to return the whole list on every page)
- [x] `GET /api/users` and `GET /api/groups` report the full `total` (they reported the page length, so clients stopped after the first 100 users)
- [x] `status=1` lists enabled devices and users only; `accessible` is ignored, since every logged-in user sees every device until Control Role Enforcement
- [x] Web console Devices, Users and Groups fetch one page at a time from the server (as Viewers and Audit logs already did), with search sent to the API (`q`)
- [x] Pickers that loaded a full list (groups in the user dialogs, users and groups in address book rules) search the API instead
- [x] `pro-api-compatibility.md` updated; tested against a fleet of 5000 devices
- Shipped in api 3.6.0 (chart 0.10.0)

## Multi-Replica

- [x] Run more than one pod of hbbs, hbbr and the api-server (chart 0.9.0)
- [x] hbbs: route connection requests to the pod holding the target device's connection
- [x] hbbr: one relay URL per hbbr pod, handed out by hbbs, so both halves of a session meet on the same pod
- [x] api-server: OIDC logins in progress in Postgres; the legacy `/api/ab` cache is write-through
- [x] PodDisruptionBudgets once replicas > 1
- [x] Rolling restarts without dropped requests: on SIGTERM hbbs and the api-server stay up until new connections and requests stop arriving, then exit (server 1.1.16-5, api 3.6.0, chart 0.10.0); `/readyz` no longer checks the database, so a Postgres outage does not take pods out of service
- Design: [design-multi-replica.md](design-multi-replica.md) (presence in Postgres, forwarding between hbbs pods, one relay URL per hbbr pod, DR runbook)

## Already Working

- [x] **Login Enforcement** — `LOGGED_IN_ONLY=Y` rejects unauthenticated connections at punch hole and relay requests (verified with Playwright and protocol-level e2e)
- [x] **WebSocket Mode** — single-port on 443 via `/ws/id` and `/ws/relay/<n>`, was Pro-only, our fork enables it
- [x] **Istio Gateway ingress** — the chart renders a VirtualService that routes `/ws/id`, each `/ws/relay/<n>`, `/api/` and `/ui` straight to hbbs, hbbr pod n and the api-server; the web client serves static files only (after chart 0.9.0; the test-only OIDC mock is routed too from chart 0.11.0; design: [design-istio-gateway.md](design-istio-gateway.md))
- [x] **Web Client** — Flutter web client restored from OSS, served as static files by nginx; loads nothing from the internet
- [x] **Helm Chart & K8s** — separate deployments for hbbs, hbbr, webclient, api-server, plus bundled PostgreSQL StatefulSet; published to `oci://ghcr.io/crabamole/charts/rustdesk`
- [x] **E2E Regression Suite** — end-to-end tests (Vitest + Playwright): API, OIDC, web client to Linux/Mac peers, extraCACerts, shared database and database-restart resilience, with server coverage collection
- [x] **OIDC Authentication** — generic OIDC (`Oauth2` provider: Entra ID, Okta, Keycloak, Google, ...), plus Dex and GitHub; auto-create users on first login
- [x] **Extra CA Certs** — `extraCACerts` Helm value mounts corporate CA bundle, apiserver uses `rustls-tls-native-roots` + `SSL_CERT_FILE` for OIDC token exchange
- [x] **Chart Hardening** — non-root pods, ingress-only NetworkPolicies, no ServiceAccount token, required keypair and public host checked at install, Istio sidecars off
