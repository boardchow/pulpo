# Releasing

Pulpo has no release yet: users build it from source with `make install`, so a change ships once it's pushed. Don't publish a GitHub release or push a `v*` tag. The latest GitHub release is what the old terminal app's install script and `pulpo update` download, as `pulpo-macos`: a release without that file breaks them. Releases start once a workflow builds and publishes `Pulpo.app`, and the user says so.

## The version

`version` in `crates/pulpo/Cargo.toml` is where it's read: `Pulpo.app` (through `make bundle`) and the landing page take it from there. Keep `crates/pulpo-server/Cargo.toml` at the same version. Change it only in a release commit.

Pulpo is before 1.0, so the version is `0.MINOR.PATCH`:

- **Patch** (0.3.1 to 0.3.2): only fixes. Nothing new to learn, nothing users must change.
- **Minor** (0.3.2 to 0.4.0): anything else. A new feature, key or setting, a change in what users see, or a change to files or state that earlier versions wrote (`agents.toml`, `repos/<repo>.toml`, what an upgrade resumes). Patch goes back to 0.
- **Major** (1.0.0): only when the user says Pulpo is stable. Never on your own.

The terminal app's tags go up to `v0.15.0`, so the first release of the app is above it. One step at a time from the last release: never skip a number, never reuse one, never move the tag of a published release. If you're unsure between patch and minor, take minor and say why.
