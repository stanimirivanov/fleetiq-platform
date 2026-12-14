# Released Teltonika qualification guest

This is the historical Teltonika TCP component registered as
`vendor.teltonika/qualification-1` by the deployment qualification. The adapter
and TCP tests consume these exact component bytes.

| Input | Identity |
| :-- | :-- |
| Platform source revision | `a40217ae14c467ec91de163e46ced68590731f6b` |
| Deployment packaging revision | `583874f7fbad03ab259bf6c166df7b79e9495fc3` |
| Retained qualification image ID | `sha256:9d63d731a41901ddad914892a9f6378b6327091c5b67a77ac2c904956b2371fd` |
| Component path in image | `/usr/share/fleetiq/qualification/teltonika.wasm` |
| Component SHA-256 | `5d7a5e19bff58592a98f229b105a2b4215eb585b664e68d49f50583890666211` |
| Component size | 37,457 bytes |
| WIT world | `fleetiq:protocol-package/identity-protocol-package@0.1.0` |
| Candidate host | Candidate checkout revision and its locked Wasmtime adapter and worker binaries |

The WIT files are snapshots from the platform source revision above. The
[deployment source lock][lock] pins that revision and its toolchain image.
The [qualification image recipe][recipe] copies the built guest into the
image, and the [qualification scenario][scenario] registers it and admits
the identity world. The [installed product evidence][runs] records successful
qualification runs with this platform revision. The fixture was extracted by
reading the path above and verifying the SHA-256. A build on a different host
can produce different bytes, so preserve the digest when reproducing this check.

[lock]: https://github.com/stanimirivanov/fleetiq-deploy/blob/583874f7fbad03ab259bf6c166df7b79e9495fc3/local/artifacts.lock.json
[recipe]: https://github.com/stanimirivanov/fleetiq-deploy/blob/583874f7fbad03ab259bf6c166df7b79e9495fc3/local/images/backend.Dockerfile
[scenario]: https://github.com/stanimirivanov/fleetiq-deploy/blob/583874f7fbad03ab259bf6c166df7b79e9495fc3/local/qualification/product/api.mjs
[runs]: https://github.com/stanimirivanov/fleetiq-deploy/blob/583874f7fbad03ab259bf6c166df7b79e9495fc3/docs/operations/installed-product-qualification.md#L175-L189
