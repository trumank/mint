# Licensing of Mintfixed

## Prospective licensing policy

Mintfixed adopts the [Mintfixed Lobby Transparency License 1.0](LICENSE-MINTFIXED) (MLTL-1.0) for eligible new original contributions whose copyright holders expressly authorize that license before publication.

This is a prospective, opt-in licensing policy, not a blanket relicensing. The reference baseline is commit ddeb7a2139cf4baaa3e39f244b4bee5d6c057064; all material already published under permissive or other terms before adoption, including intervening commits and the licensing policy changes, retains those terms. Previously granted permissions remain unaffected regardless of branch, tag or release date.

| Material | Applicable terms |
|---|---|
| Existing and previously published code | Existing licenses and grants, unchanged |
| New original contributions expressly authorized and designated under MLTL-1.0 | MLTL-1.0 for the designated material only |
| Unmarked contributions or material without a valid MLTL designation | Existing applicable terms; no implied MLTL grant |
| Upstream MINT and third-party material | Their respective licenses |
| Future releases | The actual combination of applicable licenses for included material |

## License documents and coverage

- [LICENSE](LICENSE): original MINT MIT license and copyright notice, retained without modification. Previously granted MIT permissions continue to apply.
- The inherited Cargo workspace declaration is `MIT OR Apache-2.0`. It remains unchanged pending verification of its scope; any independently granted Apache-2.0 rights are preserved. This policy does not newly grant or revoke Apache-2.0 rights.
- [LICENSE-MINTFIXED](LICENSE-MINTFIXED): MLTL-1.0 for explicitly designated material only, not an alternative license for the whole repository.
- [Coverage inventory](#mltl-coverage-inventory): the authoritative list of approved designations. At adoption, it is empty; no existing source code is newly restricted.
- Bundled and third-party material retains its applicable licenses, including [Bitfix](assets/bitfix/LICENSE) and [BP-Crash-Reporter](assets/bpcrash/LICENSE.txt).

## MLTL coverage inventory

None at adoption. Only new original contributions expressly authorized and designated under [MLTL-1.0](LICENSE-MINTFIXED) are covered.

For each future designation, record the path and exact covered portions, rights holder, license version, provenance, reference to the pre-publication agreement, introducing commit or PR, source notice, and first affected release. Do not designate material without verified authority and any required consent. Retain all prior and third-party grants.

## New contributions

The prospective MLTL contribution route is open upon adoption of this policy. Before any public upload or submission, the contributor and maintainers must establish a separate written agreement identifying the exact new material, license version, copyright/patent authority, prior grants and any required consent. No consent is inferred from silence, a Git username, prior contributions or the creation date of a file.

Prefer genuinely new, separately authored modules. For fully covered files use an explicit copyright notice and `SPDX-License-Identifier: LicenseRef-Mintfixed-Lobby-Transparency-1.0`; for mixed files identify the precise covered portions and retain all inherited notices. Record the designation and agreement reference in the coverage inventory. Do not designate material already independently available under a permissive grant as exclusively MLTL-licensed.

Follow [CONTRIBUTING.md](CONTRIBUTING.md). Verify authority and compatibility for each contribution. Qualified legal review is recommended; the project does not represent that these terms have been legally reviewed or are enforceable in every jurisdiction. Where authority or required consent is uncertain, defer the designation.

Before distributing a release containing newly covered material, update the relevant Cargo package metadata, license notices and coverage inventory to reflect the actual verified coverage. For nonstandard or mixed licensing, use an accurate package-specific license document via Cargo's `license-file` field where appropriate. Preserve applicable upstream and third-party notices, verify dependency compatibility, and include the applicable license documents in distributed archives and accompanying standalone-binary notices. Do not label unaffected packages as MLTL. Announce the first covered release.

## Forks and lobby transparency

MLTL permits private modifications and redistribution subject to its lobby-transparency conditions for validly covered material. Existing permissive forks remain permitted under their licenses and GitHub's applicable service terms. Public forks of earlier MIT code are not prohibited.

### Branding guidelines

Unofficial forks and builds should clearly identify their independent maintainers and modified status, avoid implying official endorsement or support, and conspicuously disclose changes to lobby identification. Use distinct branding where necessary to avoid confusion. Truthful references to Mintfixed, source attribution, compatibility descriptions, required copyright notices and other lawful uses remain permitted. These are nonbinding guidelines, not a claim of trademark ownership or registration, and do not alter any software license.
