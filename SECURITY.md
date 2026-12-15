# Security policy

## Report privately

Use [GitHub private vulnerability reporting](https://github.com/sesshomaru996/AISwitching/security/advisories/new) if enabled. If unavailable, ask the maintainer for a private reporting channel without publishing vulnerability details. Do not post a public exploit, live credential or original log.

Include the affected revision, Windows and CLI versions, expected security boundary, impact and minimal steps using invented data. Never send tokens, device codes, vaults, passphrases, real transcripts or identifying screenshots, even in private.

## Threat model

AISwitching assumes a trusted Windows account, trusted CLI executables and trustworthy endpoints. It helps protect stored login snapshots from casual disclosure and limits accidental overwrites. It is **not** a sandbox, a password manager for hostile machines or a guarantee of account isolation.

- Windows user-scoped DPAPI protects snapshots and transaction backups. Code running as that user may also decrypt them. An administrator, malware or a compromised CLI can access live data. File-mode credentials, endpoint configuration and temporary login files may contain plaintext secrets.
- Profile labels, notes, account metadata, project paths, quota results, switch history and statistics may be readable without decryption. Tray notifications, clipboard contents and exported files can disclose information. Redaction is best effort.
- Portable vaults use AES-256-GCM and a passphrase-derived key (PBKDF2-HMAC-SHA256). A copied export permits offline password guessing. Use a strong unique passphrase, store it separately and only import trusted files.
- Login and quota checks can contact providers. Custom endpoints can receive subsequent CLI requests. Verify the selected server and executable before use. Closing processes can discard work; backup and rollback cannot guarantee recovery after a crash.

## Suspected exposure

Stop using the affected profile. Revoke sessions or rotate keys through the provider, review account activity, and replace affected saved profiles and exports. Deleting a profile does not revoke remote access or remove historical backups. If the Windows account is compromised, recover it from a trusted device before signing in again.
