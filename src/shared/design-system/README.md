# RedRouter design foundation

The static Rust dashboard consumes the React distribution of
`reddb-io/design-system` **v2026.12.31**, commit
`c5296c51d8670b4a284d8a80031302feffa4dba4`. The producer uses the same commit.
`design-system.manifest.json` selects public exports. The producer follows their
imports and writes a local package under `vendor/`. The lock records SHA-256
digests for the package, selected sources, generated barrels, styles, fonts and licenses.

## Refreshing the package

1. Review the upstream tag and pin the version, peeled commit and producer commit.
2. Use a clean design-system checkout at that revision with its producer dependencies
   installed (including TypeScript and the Svelte parser used by the selector).
3. Run `node --import tsx scripts/dev/sync-design-system.mjs /path/to/design-system`.
   The release is read with LF line endings. Keep the delivered package unformatted.
4. Review its exports and dependency versions. Refresh the root npm lock and run
   `node --import tsx --test tests/unit/redrouter-design-foundation.test.ts` and
   `npm run build:rust-dashboard`.

The root project resolves `@reddb-io/design-system` from this local directory.
Normal installation and builds do not need a second checkout. Production runs
the Rust daemon and static assets. No Svelte renderer or server-side JS runs
in the dashboard.

## Integration

The dashboard uses the official React controls, keyboard-managed tabs, icon wrapper and the Data Kit Heatmap. Application
navigation, headings, the login hero, native dialogs, tables with heterogeneous
rows, disclosures, grouped choices, URL navigation and file fields use the public recipes
to retain their product-specific DOM and keyboard behavior. The earlier flat
copies of variant files and mounted Svelte chart have been retired.
`bridge.css` maps older RedRouter theme variables to the DS tokens.
The brand image stays in `public/providers/red-router.svg`. Vite delivers the
self-hosted font assets and their OFL licenses.
