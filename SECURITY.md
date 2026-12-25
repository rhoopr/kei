# Security Policy

## Reporting a vulnerability

If you find a security issue in kei, please report it through [GitHub's private security advisory](https://github.com/rhoopr/kei/security/advisories/new). This keeps the details private until a fix is ready.

If you can't use GitHub advisories, email github@robhooper.xyz with "kei security" in the subject.

## What counts

- Credential leakage (passwords, session tokens, cookies exposed in logs, temp files, or error output)
- Authentication bypass or session hijacking
- Path traversal or arbitrary file writes outside the download directory

kei does not defend against someone who can already write to your backup folder. If they swap a folder there for a link in the instant after kei checked it, a new file can be saved where the link points, so give write access only to people you trust.

General bugs (crashes, incorrect downloads, UI issues) are fine as regular [GitHub issues](https://github.com/rhoopr/kei/issues).

## Response

kei is a solo-maintained project. I'll acknowledge reports within a few days and aim to ship fixes promptly, but there's no SLA. I won't publicly disclose details until a fix is released.

## Automated scanning

CI runs `cargo deny check` on every push to `main`, every night and before each release. It checks dependencies against the RustSec advisory database and the license, ban and source policy in `deny.toml`. Pull requests do not run it.
