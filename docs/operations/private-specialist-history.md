# Private specialist history v1

## TL;DR

Only an explicitly composed synthetic broker can read this single-page API.
The native listener, browser OpenAPI document and startup configuration do
not expose it. The [binding policy](../adr/0188-bind-delegated-logins.md)
and [native property history](property-history.md) remain authoritative.

### Trust and startup

Apply migration 0087 before composing `fleetiq_server::delegated_history::Reader`.
Use a dedicated loopback socket in a shared, isolated network namespace.
Pass the fixed profile, a trusted authority adapter and the database pool to
`Reader::new`. Call `serve` with that socket, server leaf, private key, broker
CA and pinned broker leaf. Authenticate the server against the service CA
and the exact name from the broker. The listener requires TLS 1.3, validates
the client chain and compares the leaf with the configured broker certificate.
A failed or slow handshake is dropped after at most two seconds.

The [broker integration](https://github.com/stanimirivanov/fleetiq-deploy/issues/271)
must supply a server-side `Authority` implementation. Verify the signed
history credential and token type against the configured issuer and key set.
Confirm independent login status, membership revision, authority instance
and **explicit enrollment** of the requested tenant on every call.
Start with no enrolled tenants. Return no evidence on uncertainty. Never
construct evidence from request fields, pass a provider token, or use the
test authority in a deployment. The test adapter is synthetic and provides
no production token validation. No production adapter is installed.

### Request

Send `POST /private/v1/history` with JSON and exactly one Authorization
header using the Bearer scheme. No cookies or Origin headers. Use a
server-side foreground request and discard credentials after each call.

```json
{"tenant_id":"tenant-a","asset_id":"asset-a","property_id":"electrical.voltage","version":1,"start_at_ms":"0","end_at_ms":"3000","limit":1}
```

The body limit is 16 KiB. Supply canonical signed decimal UTC Unix milliseconds
for the half-open event interval, at most seven days. The required limit
is 1 through 100. Only the optional string `after` can be added. Copy the
previous `next_after` verbatim. It binds the native event and interpretation
position, tenant, asset, property, version, both endpoints and limit.
A per-listener HMAC authenticates the position. Restart invalidates continuations.
A cursor conveys no access. Never resume under another login.

### Response and gaps

For an empty hot window the 200 response is

```json
{"changes":[],"next_after":null,"truncated":false}
```

Each change has the exact native `PropertyHistoryChange` representation,
including interpretation, quality, event basis, event timestamp, receipt
timestamp in `source.received_at_ms`, and lossless values. Preserve ordering
and duplicates. Missing observations stay missing. Do not interpolate,
substitute zero or claim archive completeness. A true `truncated` means the
page has a continuation. A null cursor ends this traversal. Archived payloads
requiring restore produce 409. Never replace a failed page with an empty result.

A page is buffered before the second authorization. The 1 MiB response cap,
shared history work budgets and five-second processing deadline apply.
Each page and its release require the registered actor, current enrollment,
active login and live tenant `telemetry.read`. Cancel upstream on disconnect.
Clear pending and visible values on denial. Do not cache history or credentials.

A denied read returns 403 with no data or cursor.

```json
{"type":"urn:fleetiq:problem:forbidden","title":"Access denied","status":403}
```

Malformed input or a changed continuation returns 400. Missing or mixed
credentials return 401. Admission or response limits return 429. Treat 5xx
and loss of transport as incomplete. Reauthenticate after revocation.

### Qualification and shutdown

Run `cargo test --locked -p fleetiq-server --lib property_history::tests::delegated`
against disposable PostgreSQL. Stop the isolated process and discard its
credentials to shut down or rotate trust. Reconcile registry and authority
state before restarting. Native history remains independent.
