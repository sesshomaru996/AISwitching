# Contributing to AISwitching

Start with the [architecture](docs/ARCHITECTURE.md). Keep changes focused and describe the user-visible behavior, including what happens on failure.

## Windows development

Install Git and Rust via rustup on Windows x64. From the repository root in PowerShell:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu test --locked
cargo +stable-x86_64-pc-windows-gnu build --release --locked
```

The executable is `target\release\aiswitching.exe`. Follow surrounding Rust conventions, avoid unrelated formatting churn and keep blocking I/O outside the UI loop. Add regression tests for observable behavior. Note which checks actually ran and distinguish compilation from GUI testing.

**Never use real authentication data for development, tests, fixtures, screenshots, issues or pull requests.** Use temporary roots, invented records, fake credential and registry implementations, and stubbed network responses. Do not point tests at installed CLI data, terminate real processes or upload an encrypted vault. Review staged changes for private paths, prompts and identifiers.

## Add a language

1. Use `assets/i18n/en.json` as the key inventory. Create a UTF-8 catalog beside `vi.json`. Preserve placeholders and intentional line breaks. Translate whole messages, not concatenated fragments.
2. Register the catalog and locale mapping in `src/i18n.rs` and expose the choice through settings. Preserve existing saved values and Auto behavior.
3. Use `crate::i18n::t("key")` for static text (`&'static str`) and `tr!("key", name = expr)` for substitutions (`String`). Keep protocol fields, serialized IDs, paths and CLI commands locale-independent.
4. Check key and placeholder parity, fallback, saved selection, tray labels, long text and missing glyphs. Update both READMEs for user-facing changes.

## Add a provider

Implement `Provider` in `src/providers/` and register its ID, snapshot support and display metadata. Separate optional capture, stable identity and staged apply. Validate input before writing, preserve unrelated settings and use the shared transaction/backup mechanism. Never match by display name alone.

Connect supported login, quota, process detection, session and statistics features explicitly. Document unsupported capabilities. Test capture/apply round trips, identity mismatch, token rotation, failed writes, rollback and redaction with synthetic data. Update [session formats](docs/SESSION_FORMATS.md) when applicable.

For security-sensitive findings use [private reporting](SECURITY.md), not a public reproduction.
