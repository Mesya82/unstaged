# Official language pack downloads

Open **Languages** to load the official list. Select one or more packs and choose **Download**. The panel includes missing dependencies and shows the total size and destination. Downloads and verification run in the background. **Refresh** checks GitHub again.

The existing `language-packs` directory beside the executable takes precedence over the app-data directory. Packs are saved as ZIPs and loaded in place. Local ZIPs still work offline. Highlighting becomes available after installation, and Ctrl-click uses a separately installed language server with the existing approval prompt.

## Publishing packs

The release packager generates `pack-catalog-v2.json` from the ZIPs supplied by CI. It records each pack's ID, name, filename, size, SHA-256 digest, and dependency IDs. It includes the catalog in `SHA256SUMS`. Publish the catalog and its ZIPs as assets on the same release. A complete new catalog can add packs for existing clients that support pack manifest schema 2. A change that requires a new pack format needs a new catalog asset name and app support.

Unstaged looks at the 20 most recent GitHub releases in `Mesya82/unstaged` and uses the newest published release with the compatible catalog. Published prereleases are eligible. Drafts are visible only to maintainers and are unavailable to the app. A release can carry just a complete pack catalog and its ZIPs. [GitHub Releases API](https://docs.github.com/en/rest/releases/releases#list-releases)

## Verification and storage

The downloader uses HTTPS and the platform certificate verifier. It allows a bounded number of redirects to GitHub release hosts, checks the catalog against GitHub's release asset digest, and cross-checks each ZIP's size and digest against both sources. The official GitHub repository and GitHub's release metadata establish provenance. The repository has immutable releases enabled.

The app validates downloaded ZIPs with the existing manifest and Wasm checks before saving. It stages the selection without unpacking it, rechecks the active folder and installed dependencies under the pack lock, and saves dependencies first. Downloads preserve existing ZIPs, including manually supplied packs with the same ID. Cancel discards staged ZIPs before saving begins. If a later save fails, the Languages panel reloads any packs saved successfully and reports the error.

For release qualification, exercise multi-pack downloads, missing dependencies, failed connections, and cancellation on native Windows and with the Windows executable opened from a WSL share. Verify that downloaded packs still load offline. [Windows qualification](implementation-plan.md#4-deliver-history-and-qualify-windows-distribution)
