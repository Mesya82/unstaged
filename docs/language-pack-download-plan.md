# Official language pack downloads

**Proposed.** Add a GitHub download action to the **Languages** dialog that currently loads local ZIPs.

## Review workflow

1. Open **Languages → Download packs…** to see the official packs for this Unstaged release. Show each pack’s name, download size, and whether it is already present.
2. Select one or more packs. Selecting Angular includes TypeScript if the matching ZIP is missing. Show the added dependency, destination folder, and total download size before confirmation.
3. Choose **Download**. Keep the diff usable while Unstaged fetches and verifies the ZIPs in the background. Show progress and allow cancellation before saving starts.
4. Refresh the loaded pack list after saving. Highlighting becomes available for matching files in the open diff. To use Ctrl-click, set up the server on the worktree’s host and approve navigation when prompted on the first jump with the new pack set.

In portable mode, save directly into the existing `language-packs` folder beside the executable. Otherwise use the existing app-data pack folder. If the selected folder is unwritable, report the path and keep the current packs. The manual ZIP workflow is available offline. The downloader contacts GitHub only after opening the download picker or confirming a download, and sends only release asset requests.

## Release assets and trust

- Publish the existing TypeScript, C#, and Angular Wasm ZIPs alongside `pack-catalog.json` and `pack-catalog.sig` on each official Unstaged release. Use the fixed Unstaged repository and the running build’s exact release tag to construct asset URLs. An older build therefore fetches the packs tested with that build. The release tag also serves as the initial pack version. [GitHub Releases](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases)
- The catalog carries a schema version, repository identity, tag, and one entry per pack with its ID, display name, ZIP asset filename, byte count, SHA-256 digest, and dependency IDs. Keep this release metadata outside the ZIP so the current manifest format and offline loader can be reused.
- Sign the exact catalog bytes with a Unstaged Ed25519 release key and embed the public key in official builds. Verify the signature before parsing catalog entries or fetching a listed ZIP. Check repository identity and tag, unique IDs and safe asset filenames, and a complete acyclic dependency graph. Publish all assets together from a draft release and enable GitHub release immutability for the official repository. Protect the private key in the authorized release signing environment. Rotate the trusted key through a Unstaged release. Pack signing is independent of Authenticode signing for `unstaged.exe`. [GitHub immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)
- Use HTTPS for the official asset requests and their release CDN redirects. Bound response sizes, redirect count, and request time. Use the existing 64 MiB ceiling for ZIPs. Verify the byte count and digest of each streamed ZIP before opening it, then use the existing pack validation for the ZIP, Wasm, and profiles. Check that the manifest ID and dependencies match the signed catalog.

## Save and reload

- Resolve the active folder with the same rule as **Reload packs**. Stream each selected ZIP into a temporary file in that folder, with a suffix the pack scanner ignores. Stage and verify the whole selection before publishing any final ZIPs. Reload the new ZIPs through the existing catalog loader and compile grammars on demand.
- Reuse a present pack only when its digest matches the selected release’s entry. When a different ZIP declares the same ID, leave it in place and show which pack must be moved or removed before downloading the official one. Detect the collision by manifest ID even when a portable ZIP has a different filename. The first release downloads missing packs. In-app replacement and automatic updates are follow-up work.
- Before saving, take the existing pack-directory write lock and confirm the active folder is unchanged. Check the combined set for conflicts in pack IDs, grammar names, and server profiles. Publish each file atomically as `<id>.zip` with no replacement of existing files. Publish dependencies first. If a final save fails, report what was saved and what can be retried. Any published prefix is usable with its dependencies. Cancellation or a verification failure before publication only discards temporary downloads.
- Keep the loaded catalog usable during fetch and verification. Apply the refreshed catalog once after publication, including after a partial save. Revoke navigation approval when the loaded pack set changes. The ZIPs work offline after download. The signature authenticates the download and locally supplied ZIPs follow the existing trust model.

## Implementation order

1. Extend release packaging to emit the catalog from the actual output of `tools/build_language_packs.py`. Check that generated entries match their ZIP manifests. Use fixture assets and a test key until the official repository and release key are configured.
2. Implement catalog verification and the background download worker. Reuse the pack size limits, module validation, dependency checks, and final catalog load in `src/languages/packs.rs` and `src/languages/packs/storage.rs`. Keep storage and network operations outside the UI thread.
3. Add the picker and its progress, cancellation, and retry states in `src/app/language_settings.rs`. Use the same app-level pack state as the manual workflow so the current diff can pick up highlighting without reopening the worktree.
4. Qualify the workflow on Windows with both a local and a WSL worktree. Also run the portable EXE itself from a WSL share, since that changes where the app saves ZIPs. Use Linux for automated regression checks and exercise the same ZIP assets on both hosts.

Run the single-pack and multi-pack download cases under the normal managed Windows endpoint policy before release. The earlier importer alerts named temporary ZIPs in the pack directory, and the downloader also stages ZIPs before saving them. Use loading the same ZIPs pre-positioned beside the executable as the read-only baseline. [Managed Windows qualification](implementation-plan.md#4-deliver-history-and-qualify-windows-distribution)

## Acceptance checks

| Scenario | Expected result |
| --- | --- |
| Select Angular and C# in a clean folder | The picker includes TypeScript and shows the combined size. The three ZIPs appear in the intended pack folder and are loaded without unpacking them onto disk. |
| Restart offline with downloaded packs | The packs load from disk and provide highlighting. Startup makes no release request. Navigation requires a separately available server and user approval. |
| Reopen the picker with TypeScript present | A matching digest satisfies Angular’s dependency. A different ZIP with the same pack ID is reported and left intact. |
| Invalid signature, wrong tag, modified or oversized ZIP, or mismatched manifest | The selection is rejected before use and the previous pack set remains usable. |
| Cancel, lose the connection, or encounter an unwritable destination | Existing ZIPs are preserved. Temporary files are cleaned up and the dialog shows how to retry. |
| A competing window or external file change races with the save | Existing ZIPs stay intact. The UI reflects any verified files that were saved before the failure. |
| Open the picker and use the diff while a download is slow | File navigation stays responsive. Capture the picker, progress, and failure states for visual review. |
