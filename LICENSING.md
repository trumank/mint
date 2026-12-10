# Licensing of Mintfixed

## Standing prospective licensing policy

Mintfixed uses the [Mintfixed Lobby Transparency License 1.0](LICENSE-MINTFIXED) (MLTL-1.0) for eligible new original contributions by rights holders who have expressly accepted a standing MLTL authorization before publication. This repository-wide notice designates all such contributions within the scope of their authorization; no per-commit declaration, inventory entry or source header is required for ordinary covered changes.

The reference baseline is commit 71e9929a272f8febe895c34a517bab94ac6ca48d. The standing policy takes effect when the revision introducing this policy is publicly adopted. Only material first published after that adoption, under a valid pre-publication authorization, is eligible. The baseline is a reference for provenance, not a basis for retroactive restrictions. Material already published under other terms, including intervening commits and the policy documents themselves, retains those terms regardless of branch, tag, release date or cherry-pick.

| Material | Applicable terms |
|---|---|
| Existing or previously published material | Existing licenses and grants, unchanged |
| Eligible new original contributions by authorized participants | MLTL-1.0 for their newly contributed material only |
| Contributions outside an authorization, or with uncertain rights or consent | Applicable existing terms if authorized under them; otherwise do not publish pending resolution |
| Upstream MINT and third-party material | Their respective licenses |
| Future releases | The actual combination of applicable licenses for included material |

## License documents and coverage

- [LICENSE](LICENSE): original MINT MIT license and copyright notice, retained without modification. Previously granted MIT permissions continue to apply.
- The inherited Cargo workspace declaration is `MIT OR Apache-2.0`. It remains unchanged until its scope and affected package metadata are verified; any independently granted Apache-2.0 rights are preserved. This policy does not newly grant or revoke Apache-2.0 rights.
- [LICENSE-MINTFIXED](LICENSE-MINTFIXED): MLTL-1.0 for eligible designated material only, not an alternative license for the whole repository.
- [Coverage inventory](#mltl-coverage-inventory): the standing rule, authorization records and exceptions, together with Git history and applicable notices, identify covered material.
- Bundled and third-party material retains its applicable licenses, including [Bitfix](assets/bitfix/LICENSE) and [BP-Crash-Reporter](assets/bpcrash/LICENSE.txt).

## MLTL coverage inventory

### Default standing designation

New original copyrightable material, including original additions and modifications in mixed-license files, is designated under MLTL-1.0 when it is first published after adoption, is within a valid standing authorization made before publication, and the author has the necessary authority and consent. The designation does not cover inherited expression, independently licensed material, unprotectable material, or material already subject to a prior independent permissive grant. Git history is the ordinary provenance record; a commit hash, author field, date or changed line alone does not establish copyright or authorization. Preserve existing file notices; use a more specific notice or exception entry where the boundary cannot be identified reliably from these records.

### Standing authorizations and exceptions

See [MLTL-AUTHORIZATIONS.md](MLTL-AUTHORIZATIONS.md) for the authorization register and exception log. Each participating rights holder must agree once in writing, before their first covered publication, with the project maintainer (or, for a sole maintainer licensing their own rights, make an express written standing declaration). The record must identify the rights holder, scope, MLTL version, effective date and agreement reference, and confirm any necessary authority and consent. A username, silence, PR checkbox or commit alone is not acceptance. Maintain the record when scope, authority, consent or terms change. Do not record private signatures or personal data in public files; retain the evidence securely.

Use the exception log for upstream imports, other-license contributions or ambiguous provenance where ordinary history and notices are insufficient. Preserve all prior and third-party grants. The policy does not require an entry for each ordinary covered commit.

## New contributions

Follow [CONTRIBUTING.md](CONTRIBUTING.md). Before public submission, establish the standing authorization or identify the separate applicable license. Verify authority, provenance, co-authorship, any necessary representative consent, and license compatibility. If authority or consent is uncertain, do not designate or publish the affected material until resolved. New fully covered files may use `SPDX-License-Identifier: LicenseRef-Mintfixed-Lobby-Transparency-1.0`; never apply that identifier to an entire mixed-license file as though inherited code were exclusively MLTL. The standing repository notice applies without a repeated header where coverage is otherwise clear.

Before first publishing covered code in an affected Cargo package, verify its inherited license metadata and update it to accurately describe the actual mixed terms (for example, a package-specific `license-file` document where appropriate). Do not label unaffected packages as MLTL. Before distributing a covered release, verify license notices, dependency compatibility, and inclusion of the applicable license documents in archives and standalone-binary notices. Announce the first covered release. These checks are required when scope or packaging changes, not for each ordinary commit.

Qualified legal review is recommended; the project does not represent that these terms have been legally reviewed or are enforceable in every jurisdiction.

## Forks and lobby transparency

MLTL permits private modifications and redistribution subject to its lobby-transparency conditions for validly covered material. Existing permissive forks remain permitted under their licenses and GitHub's applicable service terms. Public forks of earlier MIT code are not prohibited.

### Branding guidelines

Unofficial forks and builds should clearly identify their independent maintainers and modified status, avoid implying official endorsement or support, and conspicuously disclose changes to lobby identification. Use distinct branding where necessary to avoid confusion. Truthful references to Mintfixed, source attribution, compatibility descriptions, required copyright notices and other lawful uses remain permitted. These are nonbinding guidelines, not a claim of trademark ownership or registration, and do not alter any software license.
