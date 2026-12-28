[![hammerhead-cli · Long rides. Short commands.](website/social.png)](https://oss.vicente.services/hammerhead-cli/)

# hammerhead-cli

[Explore the rides](https://oss.vicente.services/hammerhead-cli/#rides) · [Sign in](#sign-in) · [Commands](#commands) · [Webhooks](#receive-webhooks)

`hammerhead` is an unofficial macOS command-line client for Hammerhead Dashboard. It reads activities and saved routes, shows individual ride details and downloads original FIT files. With your permission it can also manage routes and workouts and send training metrics.

## Installation

Install Hammerhead on macOS (Intel and Apple Silicon) with [Homebrew](https://brew.sh/).

```sh
brew install vicentereig/tap/hammerhead
```

Check the installed version with `hammerhead --version`. Upgrade later with `brew upgrade vicentereig/tap/hammerhead`.

You can also download a prebuilt binary from [GitHub releases](https://github.com/vicentereig/hammerhead-cli/releases) or build from Git with [Rust and Cargo](https://rustup.rs/).

```sh
cargo install --git https://github.com/vicentereig/hammerhead-cli --locked
```

## Sign in

1. Follow [Hammerhead’s developer account instructions](https://support.hammerhead.io/hc/en-us/articles/43558376710683-Creating-a-Developer-Account) to [register a personal API client](https://dashboard.hammerhead.io/partner/signup). This requires an app name, description, SVG logo and acceptance of the API agreement. You can [download the CLI logo](https://oss.vicente.services/hammerhead-cli/logo.svg) for your personal client.
2. In API settings, register the redirect URL exactly as `http://127.0.0.1:3001/callback`. For a busy port, register a different port and pass it to login with `--port`.
3. Run `hammerhead auth login`. Enter the API client ID and secret at the hidden prompts. The CLI can also read `HAMMERHEAD_CLIENT_ID` and `HAMMERHEAD_CLIENT_SECRET` from the process environment.
4. Sign in with SRAM in your browser and approve the permissions. The CLI waits up to three minutes for the redirect on this computer. Use `--no-browser` to open the printed URL yourself. Check the terminal for the result.

The CLI stores one client and session in macOS Keychain. It refreshes tokens as needed. Your SRAM password stays in the browser. The [authentication research](AUTH.md) explains why this build requires personal API credentials.

### Write permissions

Login requests `activity:read` and `route:read` by default. For route uploads, run `hammerhead auth login --reuse-client --scope route:write` with a saved client. On first login omit `--reuse-client`. Repeat `--scope` for each permission you need on that login, including `workout:write` for workouts and `metrics:write` for training metrics.

Check `hammerhead auth status` for the scopes Hammerhead granted. If the server omits scopes, the CLI reports the requested permissions and the server still enforces access. Older sessions with unknown permissions allow reads only. Sign in again to enable writes.

## Commands

| Command | Result |
| --- | --- |
| `hammerhead auth status` | Check local session and expiry without contacting Hammerhead |
| `hammerhead auth logout` | Delete the local credentials and tokens, leaving the server connection intact |
| `hammerhead auth deauthorize --confirm-delete-imports` | Revoke access and permanently delete routes and workouts imported by this client |
| `hammerhead activities list [--start-date YYYY-MM-DD]` | Print a page of ride summaries as JSON, optionally filtered by start date |
| `hammerhead activities get ID` | Print a single activity as JSON |
| `hammerhead activities download ID --output PATH` | Save a new FIT file without overwriting an existing file |
| `hammerhead activities sync --directory DIR` | Download missing FIT files and print JSON counts for downloaded and skipped rides |
| `hammerhead activities watch` | Poll for new rides and print each new summary as a JSON line |
| `hammerhead webhooks listen` | Receive verified activity notifications on loopback |
| `hammerhead webhooks listen --json` | Print one JSON line per verified delivery |
| `hammerhead routes list` | Print a page of route summaries as JSON |
| `hammerhead routes upload FILE` | Create a route from GPX, FIT, TCX, KML or KMZ |
| `hammerhead routes update ID FILE --yes` | Replace a route |
| `hammerhead routes delete ID --yes` | Delete a route |
| `hammerhead workouts upload FILE [--planned-date YYYY-MM-DD]` | Create a FIT or ZWO workout |
| `hammerhead workouts update ID FILE [--planned-date YYYY-MM-DD] --yes` | Replace a workout |
| `hammerhead workouts delete ID --yes` | Delete a workout |
| `hammerhead metrics push FILE --yes` | Send a JSON object with training metrics |

Both list commands take `--page` (starts at 1) and `--per-page` (1–100, default 10). Get the activity ID from the `data` array. If a command reports access denied, repeat login and check the granted permissions.

Uploads create a new item each time. Save the returned JSON ID for later updates. Check all pages of `routes list` before repeating an upload, especially after a timeout. The [public API](https://api.hammerhead.io/v1/docs/openapi.yml) has no route visibility field or workout listing operation. The CLI does not share routes.

Metrics accept `weightInKilograms` as a number, `maxHr`, `restingHr` and `powerFtp` as integers, and `heartRateZones` or `powerZones` as arrays. Each zone has integer `min` and `max` bounds and an optional string `name`.

## Keep a local ride archive

Use `activities sync` after signing in. The first run downloads all available activities to `DIR` as `<activityId>.fit`. Later runs skip existing regular files by name without checking their contents. Keep the directory private because rides may contain location data. Sync checks FIT headers and declared lengths before saving. It continues past malformed or missing rides, reports failures and exits with a nonzero status on an incomplete sync. Completed files remain in place. Rerun the same command to resume.

Use `activities watch` for notifications on a laptop without a public URL. The first complete scan establishes a baseline. Each subsequent scan prints previously unseen summaries. The default wait between scans is 300 seconds. Set `--interval SECONDS` to change it. Both commands scan all pages, requesting 100 activities per page. Large accounts may need a longer interval.

Watch retries temporary connection errors, rate limits, server errors and changes in page totals on the next interval. Watch keeps seen IDs in memory until you stop it with Ctrl-C. It does not write files. After downtime, run sync to pick up rides that became part of the new baseline.

## Receive webhooks

Hammerhead sends a notification for a new activity or a manual retry. The [API specification](https://api.hammerhead.io/v1/docs/openapi.yml) includes notifications under `activity:read`. It documents no automatic retries.

1. Run `hammerhead webhooks listen`. Provide the webhook secret from your developer account at the hidden prompt or through `HAMMERHEAD_WEBHOOK_SECRET`. Keep it separate from the OAuth client secret. The listener works without a local OAuth session.
2. Forward a public HTTPS endpoint to `http://127.0.0.1:8787/webhooks/hammerhead` using a reverse proxy or tunnel. Preserve the POST body and `X-Hmac-Signature` header. The CLI binds only to IPv4 loopback and never creates a tunnel. Use `--port` to change the listener port.
3. Configure the public URL in [Dashboard API settings](https://support.hammerhead.io/hc/en-us/articles/43558376710683-Creating-a-Developer-Account). Keep the listener and forwarding service running to receive events.

The listener verifies the HMAC-SHA256 signature over the original body before parsing it. It limits bodies to 16 KiB and prints `activityId` and `userId`. With `--json`, standard output contains only JSON lines. Diagnostic messages go to standard error. Retried deliveries can repeat, so use both IDs to identify the same ride. The listener does not download rides or store notifications.

Signature encoding remains unverified against live deliveries. The listener accepts hexadecimal and padded standard Base64 with an optional `sha256=` prefix.

## Build and verification

On macOS with a current Rust toolchain, run `cargo install --locked --path .` to install the binary in Cargo’s bin directory. The repository and Cargo package are named `hammerhead-cli`.

Run `cargo test --locked`. The [integration tests](tests/) use real loopback listeners, synthetic HTTP responses and an in-memory credential store. They need no account or secrets. Live webhook delivery still needs verification with a registered app.

Run `node --test tests/site.test.cjs` to check public asset references, social image dimensions, ride data and the install commands copied by the site. The label collision test requires `playwright-core` and Chromium. Set `PLAYWRIGHT_CORE` to an external module path and `CHROME_PATH` to a browser executable if needed.

### Publishing a release

1. Update the version in `Cargo.toml` and `Cargo.lock`, add `docs/releases/vX.Y.Z.md`, and merge those changes into `main`.
2. Push a matching `vX.Y.Z` tag. The [release workflow](.github/workflows/release.yml) tests the tagged source, builds both Mac binaries and publishes the archives with `checksums.txt`.
3. The [Homebrew tap](https://github.com/vicentereig/homebrew-tap/actions/workflows/update-hammerhead.yml) checks the latest stable release daily at 06:23 UTC and verifies both downloads before updating the formula. For an immediate update, run `gh workflow run update-hammerhead.yml -R vicentereig/homebrew-tap` after the release is live.
4. Once the tap updates, run `brew update`, install or upgrade Hammerhead, then run `brew test vicentereig/tap/hammerhead`.

## Ride explorer

[![A section through the Sierra de Gúdar](website/ride-card.png)](https://oss.vicente.services/hammerhead-cli/#rides)

The project site follows two mountain ride sections from local Karoo recordings. It uses simplified pixel positions, sampled elevation and distance. The original endpoints, GPS coordinates, rider identifiers and timestamps are omitted. The public map still identifies the roads. Estimated ascent is the sum of positive elevation changes between samples, which may differ from the device total.

The maps combine [OpenStreetMap contributors](https://www.openstreetmap.org/copyright) via [Protomaps](https://docs.protomaps.com/basemaps/downloads) with relief derived from [Mapzen Terrain Tiles](https://registry.opendata.aws/terrain-tiles/). Europe terrain data produced using Copernicus data and information funded by the European Union – EU-DEM layers. Global GMTED2010 and SRTM terrain data courtesy of the U.S. Geological Survey. [Terrain credits](https://github.com/tilezen/joerd/blob/master/docs/attribution.md) · [Space Grotesk license](website/fonts/OFL.txt).

## License

The Hammerhead CLI code is available under the [MIT License](LICENSE). The map data, terrain and fonts retain their respective licenses and credits listed above.

Independent project by [Vicente Reig](https://vicente.services/). No affiliation with Hammerhead or SRAM.
