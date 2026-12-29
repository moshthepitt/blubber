# Security policy

## Report privately

Report security issues through the repository's GitHub Security tab (*Report a vulnerability*) instead of opening a public issue or pull request. A public report exposes the flaw before a fix is ready.

## Describe the failure

Include the crate, `blubber-codegen` or `blubber-client` version and a small case that reproduces the bug. Report any of the following:

- A verified open that panics or returns a wrong result. A verified open scans all used bytes against the schema before returning a view or calling your edit callback.
- An edit that succeeds but turns a valid encoding into an invalid one.
- A Pinocchio adapter rent, lamport, authorisation, close or account layout failure.
- A TypeScript (`blubber-client`) decoder, encoder or discriminator mismatch against `SPEC.md`.
- A `blubber-codegen` schema, discriminator or `assertContract` mismatch against Rust's compiled layout or `SPEC.md`.
- A broken claim in [`ASSURANCE.md#find-a-claim`](ASSURANCE.md#find-a-claim).

Your handler still checks who may act, and a lazy open (`open` / `edit`) skips untouched bytes by design; see [`docs/trust-model.md#choose-an-open-mode`](docs/trust-model.md#choose-an-open-mode).

## Supported versions

Only the active minor release line (`0.7.x`) receives security fixes. Prior lines (`0.1.x`, `0.2.x`, `0.3.x`, `0.4.x`, `0.5.x`, `0.6.x`) are out of support and receive no backports; upgrade to the current line.

## Response, advisories and yanking

I maintain Blubber on a best-effort basis with the following targets:

- **Acknowledgement** - Within 72 hours; initial reproduction and severity triage within 7 days.
- **Coordinated disclosure** - Within 90 days, or earlier once a patched release is published.
- **Advisories** - High and Critical findings (Rust memory-safety or soundness failures, verified-open bypasses, silent corruption, rent or lamport accounting errors, or authorisation bypasses) receive a GitHub Security Advisory (GHSA) with a CVE request. Rust crate findings also receive a RustSec advisory (`rustsec/advisory-db`), and TypeScript findings receive an npm advisory naming the full affected semver range.
- **Yanking and deprecation** - Affected crate versions on crates.io are yanked, and affected `blubber-client` versions on npm are deprecated, when a bug can cause silent corruption, soundness failure or fund loss. Git tags are never silently deleted or rewritten; update `Cargo.lock` or `package-lock.json` and run `cargo deny` or `npm audit` to catch affected versions.

## External review

Blubber hasn't had an external audit yet. I plan to arrange one for the `0.7.x` release series. For what the proofs and tests in this repository cover and what stays outside them, see [`ASSURANCE.md#trust-boundaries`](ASSURANCE.md#trust-boundaries).
