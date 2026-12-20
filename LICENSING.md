# Licensing

dflog, including every crate in this workspace, is dual-licensed under
either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. You may use, modify and redistribute it under the terms of
either license.

The crates published to crates.io and the Python package carry their own
copies of both license texts; keep them identical to the ones at the
repository root. CI checks that they are.

## Contributions

Unless you explicitly state otherwise, any contribution you intentionally
submit for inclusion in dflog, as defined in the Apache-2.0 license, shall
be dual-licensed `MIT OR Apache-2.0` as above, without any additional terms or
conditions.

## Future versions

The copyright holder reserves the option to offer future versions of dflog
under different terms, for example a copyleft license together with a
separate commercial license.

Any such change would apply only to versions released after it. Every version
published under `MIT OR Apache-2.0` remains available under those terms
indefinitely, and nothing can revoke them. Because MIT and Apache-2.0 are both
compatible with the GPL family, contributions accepted under the terms above
can be carried into a relicensed version without further agreement from
contributors.

## Third-party components

dflog depends on third-party open-source components, each under its own
license, which are unaffected by the terms above. The dependency policy in
[deny.toml](deny.toml) allows permissive licenses only, so no copyleft
obligation is ever forced on users of dflog. Run `cargo deny check` for a
full inventory.

## The test corpus

The logs under [testdata](testdata) were produced by ArduPilot's SITL
simulator. They are test fixtures, licensed with the rest of the repository,
and record no real vehicle or person.
