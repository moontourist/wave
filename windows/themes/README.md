# Shared palette v1

The fjord suite maintains this crate. The default build has no file or UI dependencies.
Enable the `selection` feature for the atomic writer and reader. Install the selected document
at `~/.config/moontourist/theme.json` on Windows and macOS. Missing files leave each app's
standalone colors intact. Yamato uses Ayu Mirage, Jolt uses One Dark Two and the Windows
version of Wave uses Poimandres.

## Catalog

The original [fjord preset](fjord.json) pairs Sweden Blue Standard with Sweden Yellow
Standard. The other 15 presets come from the family catalog.

| Picker label | CLI ID | Source palette |
|---|---|---|
| Ayu Mirage | [`ayu-mirage`](ayu-mirage.json) | Ayu Mirage |
| One Dark Two | [`one-dark-two`](one-dark-two.json) | One Dark Two |
| Poimandres | [`poimandres`](poimandres.json) | Poimandres |
| fjord | [`fjord`](fjord.json) | Original suite palette |
| Tokyo Night | [`tokyo-night`](tokyo-night.json) | TokyoNight Night |
| Catppuccin Mocha | [`catppuccin-mocha`](catppuccin-mocha.json) | Catppuccin Mocha |
| Gruvbox | [`gruvbox`](gruvbox.json) | Gruvbox Dark |
| Nord | [`nord`](nord.json) | Nord |
| Everforest | [`everforest`](everforest.json) | Everforest Dark Med |
| Kanagawa Wave | [`kanagawa-wave`](kanagawa-wave.json) | Kanagawa Wave |
| Dracula | [`dracula`](dracula.json) | Dracula |
| Rosé Pine | [`rose-pine`](rose-pine.json) | Rose Pine |
| Matte Black | [`matte-black`](matte-black.json) | Matte Black |
| Catppuccin Latte | [`catppuccin-latte`](catppuccin-latte.json) | Catppuccin Latte |
| Rosé Pine Dawn | [`rose-pine-dawn`](rose-pine-dawn.json) | Rose Pine Dawn |
| Tokyo Night Day | [`tokyo-night-day`](tokyo-night-day.json) | TokyoNight Day |

The imported presets use the semantic roles and contrast corrections from
[moontourist/brand](https://github.com/moontourist/brand) at `1f62353`. Its catalog uses
[Ghostty palettes from iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes/tree/aad2d30c289e99ae799eb462d3705381e4ab0d94/ghostty).
The collection is MIT licensed, copyright 2011 to present Mark Badolato. Individual themes
belong to their respective authors. These are adaptations for the suite's semantic roles.

## Reader contract

Read UTF-8 JSON. The root object has exactly three fields. Field order is immaterial.

| Field | Requirement |
|---|---|
| `version` | Integer `1` |
| `id` | 1 to 64 ASCII lowercase letters, digits or hyphens. Treat this as opaque data. |
| `tokens` | Object containing exactly the 23 names in [the example](ayu-mirage.json). Each value is a string with a hash and six hexadecimal RGB digits. |

Apply the supplied colors even for a previously unseen valid ID. Never infer a file path,
command or URL from the ID. A writer should use a distinct ID for a custom palette.
The picker lists only embedded presets. It identifies the current selection by ID.

Parse and validate the whole document before publishing a new palette. Keep a previous valid
snapshot on error. With no snapshot, use app defaults. Removing the selection returns to
standalone defaults. Reapply explicit local overrides after every change. A writer stages the
complete file in the same directory and replaces the selection atomically. Avoid caching an
open handle to the old file.

## Integration tests

Run `cargo test --locked -p moontourist-theme --all-features` from the workspace root.
Use the valid and invalid cases in [lib.rs](src/lib.rs) alongside each reader. For CLI testing,
point the writer and reader at the same disposable directory with `--theme-dir`.
Verify these behaviors.

1. Load all three files. Change a single color with the same ID and check the updated role.
2. Try an unsupported version, missing token, extra key, invalid color or path-like ID. Keep the
   previous palette. Recover on the next valid replacement.
3. Remove the file. Keep local overrides. Start with the file absent, then select a preset.
4. Alternate writers, reopen a client and verify the last complete selection. Preserve input,
   layout and local app settings. See [U2](../UNIFICATION.md#delivery-sequence) for release checks.
