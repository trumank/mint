# Contributing to Mintfixed

Thank you for contributing. Please describe the change, how it was tested and any compatibility concerns in your pull request. Never publish credentials, mod.io tokens or private logs.

## Licensing contributions

Read [LICENSING.md](LICENSING.md) before publishing code.

### Ordinary contributions

Contribute only material you are authorized to submit under its applicable existing license. Identify copied or separately licensed material, its origin and notices. This does not change any previously granted rights.

### Prospective MLTL contributions

Do not publish MLTL-only code in an ordinary MIT-licensed fork or PR and attempt to change the license later. Contact the maintainers before publication to establish a separate written agreement, including the precise material, license version, copyright/patent authority, prior grants and any required consent. This is necessary because GitHub's contribution rules normally license submitted content under the repository's applicable terms unless a separate agreement applies.

The MLTL route is open when the prospective policy is merged. For each eligible contribution, verify the rights and any required consent, agree on the exact new material before publication, and record the agreement reference and precise designation in the [coverage inventory](LICENSING.md#mltl-coverage-inventory). Verify relevant provenance, prior publication, dependency compatibility, co-authorship and any necessary representative consent. Record the rights holder, exact covered material, license version and pre-publication agreement reference; retain accurate source notices and preserve all previous grants. Legal review is recommended; if authority or required consent cannot be verified, do not designate the material. Do not merge an exclusively MLTL contribution without these records and accurate notices. Apply the same rules to maintainers. A PR checkbox alone is not a contributor license agreement.

For ordinary changes, retain the applicable notices; for mixed contributions, identify the licensing of each portion. Do not remove upstream notices, change a package's license declaration without review, or claim exclusive rights over pre-existing permissively licensed code.

## Testing

Run the relevant tests and formatting/lint checks. For changes to lobby identification, run:

    cargo test -p mint_lib modded_tag_tests --locked
    cargo fmt --all -- --check

For release packaging changes, verify the Windows ZIP, Linux ZIP/tar.gz and companion notices, including the correct version and unchanged executable names.
