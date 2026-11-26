# Design: Audit Log Retention

**Status: implemented (rustdesk-api, unreleased).**

## Goal

The audit logs do not grow without limit. An administrator sets in the console how many days
each kind of log is kept. Reasonable defaults apply until an administrator changes them.

## Today

- No audit table is purged. Only `audit_conn_ref` (short-lived connection references) is purged
  after one day, on each insert.
- The `created_at` column of `audit_conn`, `audit_file`, `audit_alarm`, `audit_console` and
  `audit_clipboard` is `text`, a remainder of the SQLite schema. `audit_login` uses `timestamptz`.
  Queries cast with `created_at::timestamptz`, so sorting and filtering do not use the index.
- The `settings` (key, value) table exists and is not used.

## 1. Timestamp migration

A migration changes `created_at` of the five tables to `timestamptz`
(`USING created_at::timestamptz`), and the queries drop their casts. The existing
`created_at` indexes are rebuilt by the type change. The migration rewrites each table once.
This change is its own commit, before the retention work. The other text timestamp columns
(users, groups, address books) do not change.

## 2. Policy

One limit in days for each kind of log. 0 keeps every row.

| Key | Table | Default |
|---|---|---|
| `conn` | `audit_conn` | 365 |
| `file` | `audit_file` | 365 |
| `login` | `audit_login` | 365 |
| `alarm` | `audit_alarm` | 365 |
| `clipboard` | `audit_clipboard` | 90 |
| `console` | `audit_console` | 730 |

The clipboard log keeps copied text, so its default is shorter. The console log is the trail of
administrator actions, so its default is longer.

- Stored in `settings`, key `audit_retention`, value JSON such as `{"conn":365,"clipboard":90}`.
  A missing key, or a missing kind in the JSON, takes the default.
- Each limit is 0 or 7 to 3650 days. Other values are refused with 400.
- The policy is set in the console only. The chart has no retention values.

**API** (administrators only):

- `GET /api/audit/retention`: the limit of each kind, whether it is the default, and the last purge
  (time and rows deleted for each kind).
- `PUT /api/audit/retention`: body `{"conn":365,...}`; a kind left out keeps its value. Each change
  is written to `audit_console` with the old and the new values.

## 3. Purge

- The api-server starts a task one minute after start and then once an hour.
- With several replicas, each replica asks for `pg_try_advisory_lock`; only the replica that gets
  it purges, and it releases the lock after the run.
- For each kind with a limit above 0, it deletes in batches of 10,000 rows until no row is older
  than the limit:
  `DELETE FROM <table> WHERE ctid IN (SELECT ctid FROM <table> WHERE created_at < now() - <days> LIMIT 10000)`.
  Short batches keep each transaction short.
- The server log gets one line per run with the rows deleted per kind. The run time and the
  counts are stored in `settings`, key `audit_retention_last`, for the console.
- An error is logged, and the next run tries again. The purge does not stop the api-server.
- CLI: `rustdesk-api audit purge [--dry-run]` runs the same purge at once; `--dry-run` prints the
  rows each kind would lose and deletes nothing.

**Known limit:** a connection still open after its limit loses its row; its close record then
updates nothing. With a minimum of 7 days this is rare.

## 4. Console

The Audit page gets a "Retention" section: one number field per kind with its default as a hint,
a Save button, and the time and counts of the last purge.

## 5. Tests

- API: defaults when nothing is stored; rows older than the limit deleted and newer rows kept;
  0 keeps every row; out-of-range values refused; non-administrators refused; a change is logged.
- E2E: set a limit in the console, run `audit purge`, and check that old rows are gone.

## Not in this design

- Retention for non-audit data (sessions, OIDC logins and connection references are already purged).
- Export before purge, and legal hold.
- Values from the Helm chart.
