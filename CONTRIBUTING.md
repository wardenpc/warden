# Contributing to Warden

Thanks for helping. Warden is maintained by one person, so replies can take
a while.

## Bug reports and issues

Issues are welcome. A useful bug report includes:

- your CPU, motherboard and GPU (from Warden's **Hardware** page),
- your Windows version and build (Settings > System > About),
- the Warden version (Settings > About),
- what you clicked, what you expected, and what happened instead
  (a screenshot of the page helps).

Security problems go through private reporting instead: see
[SECURITY.md](SECURITY.md).

## Pull requests

Pull requests are welcome. For anything larger than a small fix, open an
issue first so we can agree on the approach.

Every new tweak, correction or debloat item must:

- **cite a source** (vendor documentation, Microsoft docs, or a reproducible
  measurement) for what it changes and what it does; see
  [docs/optimizations.md](docs/optimizations.md) for the standard,
- **be reversible**: the original value is backed up and Revert restores it
  exactly,
- **not touch game processes or memory**: no reading, writing, injecting,
  hooking or even listing game processes, and no drivers.

Don't promise FPS or ping gains in user-facing text.

To build Warden, set up the toolchain in the README's
[Building from source](README.md#building-from-source). Before opening a pull
request, run the same checks as CI:

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

If you changed the installer helper in `setup/`, also run `cargo test` in that
folder.

A plain `cargo test` is meant to be safe on your own PC: tests keep their data
in temporary folders, and tests that change Windows settings or need real
hardware are marked `#[ignore]` and are run by hand, the riskiest only in
Windows Sandbox (see [docs/release-gate.md](docs/release-gate.md)).
If a test you add has to touch the system, mark it `#[ignore]` with a reason.

## Licence

By contributing, you agree that your contributions are licensed under
GPL-3.0-or-later, the same licence as the rest of Warden (see
[LICENSE](LICENSE)).
