# How Hammerhead clients sign in

SRAM [completed the acquisition](https://www.sram.com/en/life/stories/hammerhead-acquisition) on December 30, 2021. The more relevant change for a CLI came later. Hammerhead documented [Dashboard sign-in through SRAM](https://support.hammerhead.io/hc/en-us/articles/360004173614-Dashboard-Logging-in-and-Logging-out) in March 2026 and [account migration](https://support.hammerhead.io/hc/en-us/articles/25753466615195-Hammerhead-Dashboard-SRAM-Account-Migration) in June 2026.

## Post-acquisition clients

Dates refer to a release or repository history. The implementations below show the approaches their authors took. I did not test these tools against a rider account.

| When | Client | How it authenticated |
| --- | --- | --- |
| January 2022 | [karoosync 1.4.0](https://pypi.org/project/karoosync/1.4.0/) | The workout uploader used [Hammerhead credentials and a password grant](https://github.com/bakermat/karoosync/blob/main/karoosync.py). |
| May 2023 | [karoo-syncer](https://github.com/derfrankie/karoo-syncer/blob/350cfe8828323a3138c9fc31ae9a64b88c3b2f9a/karoosync.py) | The GPX sync script exchanged a username and password for a Dashboard bearer token. |
| March 2026 | [komoot-to-hammerhead](https://github.com/kubakunc/komoot-to-hammerhead/blob/0d2a41bb22f255ede48079086ca032f15221a647/src/komoot_hammerhead/hammerhead.py) | Automated SRAM sign-in through Playwright and used the Dashboard session. Its login depends on browser UI and private API behavior. |
| March 2026 | [hammerhead-downloader](https://github.com/craigjpurcell/hammerhead-downloader/blob/cdabc48f0fb608cc6e11166bb8e0c81d4cd6c219/src/hammerdownloader/client.py) | Registered OAuth client, browser consent, automatic callback at localhost port 3001, token exchange and refresh. This is the closest precedent. |
| May 2026 | [karoo-gpx-bulk-exporter](https://github.com/dansoft-ch/karoo-gpx-bulk-exporter/blob/main/gpx-exporter.ps1) | Took a Dashboard bearer token and rider ID supplied by the user. |
| August 2026 | [Hammerhead FIT Downloader](https://github.com/goatie999/Hammerhead-FIT-Downloader/blob/aeb268e6aa985b10c4b1d20a8c3e49f5b3a39e55/src/hammerhead_fit_downloader/auth.py) | Browser consent with manual code entry for a containerized CLI, then automatic refresh. |

## Decision for hammerhead

Use the [public API](https://api.hammerhead.io/v1/docs) with a personal registered client. The [OpenAPI document](https://api.hammerhead.io/v1/docs/openapi.yml) specifies an authorization code, a matching registered redirect URL, a client ID and a client secret. It documents refresh tokens. I found no documented public-client PKCE or device authorization grant. Karoo’s [QR sign-in](https://support.hammerhead.io/hc/en-us/articles/25325284260635-Karoo-OS-Logging-in-and-Logging-out) describes a device feature.

The CLI binds a loopback socket before launching the browser, checks the callback host and a fresh random state, and exchanges the code directly with Hammerhead. It never needs a Dashboard session cookie. The numeric loopback URL is a design choice. Hammerhead requires a matching URL but does not publish a list of permitted loopback hosts.

For distribution without per-user app registration, first confirm native client support with Hammerhead. If the exchange still requires a shared secret, keep it on a trusted service. A shared secret embedded in a downloadable executable can be recovered by anyone with a copy.

Logout clears Keychain only. The API describes server-side deauthorization as also deleting imported routes and workouts, so ordinary logout never invokes it.
