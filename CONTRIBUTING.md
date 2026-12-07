# Contributing to Mintfixed

Thank you for contributing. Please describe the change, how it was tested and any compatibility concerns in your pull request. Never publish credentials, mod.io tokens or private logs.

## Licensing contributions

Read [LICENSING.md](LICENSING.md) before publishing code.

### Standing MLTL contributions

Before your first covered public upload (including a public fork or PR), enter into a separate written standing authorization with the maintainer using the terms in [MLTL-AUTHORIZATIONS.md](MLTL-AUTHORIZATIONS.md). Maintainers licensing their own contributions must also make an express written standing declaration. Record the authorization reference, scope, effective date, rights holder and any necessary consent. The authorization is for eligible future contributions within its scope, not a relicensing of past work. This separate arrangement addresses GitHub's default contribution-license rule; do not assume a PR checkbox, Git identity or silence establishes agreement.

After authorization, eligible original contributions are designated under MLTL-1.0 by the standing repository notice. No repeated agreement, commit message, inventory entry or license header is needed for routine changes within scope. Preserve inherited notices and record exceptions or ambiguous boundaries. Disclose imported, previously licensed, co-authored or otherwise restricted material before publishing; do not submit material without authority. If your authority, consent or authorization changes, resolve it before further covered publication. Obtain legal review where necessary.

### Contributions under other terms

Other-license contributions may be accepted by prior agreement. Identify their license, provenance and notices; preserve independently granted rights. Do not publish material under a permissive grant and attempt to withdraw that grant later. Do not change package metadata or apply an exclusive MLTL notice to inherited or mixed-license code without verifying its scope.

## Testing

Run the relevant tests and formatting/lint checks. For changes to lobby identification, run:

    cargo test -p mint_lib modded_tag_tests --locked
    cargo fmt --all -- --check

For release packaging changes, verify the Windows ZIP, Linux ZIP/tar.gz and companion notices, including the correct version and unchanged executable names.
