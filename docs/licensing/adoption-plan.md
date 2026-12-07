# Prospective licensing adoption plan

**DRAFT — NOT IN EFFECT.** The current repository licenses remain unchanged. No source file or release is covered by the proposed license yet. Merging proposal documentation alone does not adopt it.

## Verified baseline and open questions

- Original MINT and Mintfixed root LICENSE: MIT, Copyright (c) 2023 Truman Kilen. Both projects declare `MIT OR Apache-2.0` in the workspace manifest; the root package, mint_lib, hook and hook_resolvers inherit it. Preserve all independent grants; investigate the scope of the Apache declaration with upstream before changing metadata.
- Mintfixed 2.0 baseline: b8cc6046f835ef241f1a9c9de8fdd05dc7165ab7. All previously permissively licensed material remains available under its original grants, including beta history and prior tags. Do not treat 2.0 as the only grandfathered release.
- The most recent 100 beta commits checked during initial preparation included Wasserkleber, Elytras and EisigesEis; this is not a complete authorship or rights audit.
- assets/bitfix/LICENSE: MIT, Truman Kilen; assets/bpcrash/LICENSE.txt: MIT, Elytras. Verify actual binary versions, notices and transitive dependencies separately.
- The 2.0 release lists a Windows ZIP and Linux tar.gz. Their internal contents have not been independently inspected. Current release workflow originally omitted explicit license files from its packaging commands; review all other release paths and preexisting assets separately.
- See [coverage-inventory.md](coverage-inventory.md) for the initial inventory. No path is approved for exclusive new terms.

## Required adoption gates (all initially open)

- [ ] Obtain legal review of the revised license, GitHub service rights, German/EU mandatory copyright and consumer law, patent authority, liability, termination and branding. Verify the legal capacity and authority of each prospective licensor, including any required representative consent. Obtain trademark advice before asserting trademark rights.
- [ ] Audit complete history (all relevant refs and tags), contributor identities and co-authorship, upstream imports, generated code, vendored assets and dependencies. Authorship in Git does not by itself establish copyright ownership. Obtain explicit documented permission where necessary; if rights are uncertain keep the material under its existing grant or exclude it.
- [ ] Resolve the inherited MIT/Apache metadata discrepancy without purporting to revoke either existing grant. Preserve upstream and dependency notices. Inventory each affected path, exact copyrightable addition or distinct module, provenance, rights holder, applicable license, written consent, first covered commit and release.
- [ ] Choose a clean licensing boundary for genuinely new original contributions, preferably new separate modules. For mixed files use precise notices identifying new portions; never apply an exclusive license to an entire inherited file without documented authority. Review dependencies for license compatibility.
- [ ] Before publishing covered code, adopt an operative LICENSE-MINTFIXED and a root licensing index explicitly delimiting the original LICENSE and each separate grant. Keep original notices and license texts intact. Add file-level SPDX identifiers where appropriate (e.g. LicenseRef-Mintfixed-Lobby-Transparency-1.0), with corresponding license text; mixed files must identify the scope, not imply exclusivity over inherited portions.
- [ ] Update README, package metadata for each affected package (Cargo license-file pointing to an accurate package-specific license document for nonstandard/mixed terms, rather than a blanket workspace SPDX expression), installer metadata and distribution documentation at adoption. Test cargo metadata and package inclusion. Unaffected packages retain their verified licenses.
- [ ] Require affirmative contributor consent before merging covered contributions, with exact license version and scope. Store consent records and a decision log; use a reviewed agreement if needed. Do not treat old PRs as consent.
- [ ] Verify server-list classification and formatting tests, including no mods, Verified-only, Approved, Sandbox, local/non-mod.io, unknown approval and Bitfix. Validate actual lobby visibility in the supported game versions on Steam, WinGDK and Proton; test resolution failures. A test or license cannot prevent intentional modification.
- [ ] Generate full third-party notices and verify exact Windows/Linux archives and any standalone binaries, update downloads and manual release scripts. Include all applicable notices in each artifact or an accompanying distribution as legally required; do not overwrite past releases as a substitute for compliance. Check dependency licenses against Cargo.lock and bundled native assets.
- [ ] Announce the first affected release and clearly state what is allowed, including independent forks of earlier code. Maintain the coverage inventory with each later release. Activate only after an explicit adoption decision and completed legal/rights review.

## Proposed future contribution process

After explicit adoption, require this affirmation for each newly covered contribution before merge:

> I confirm that I have the authority to license the identified original portions of this contribution under the adopted Mintfixed Lobby Transparency License 1.0, and grant the rights stated in that license, including its applicable patent grant to the extent I have authority. I have identified any third-party or separately licensed material, its source and applicable notices. I understand this does not change rights previously granted under other licenses.

Record the PR URL, commit(s), exact paths/portions, author/rights holder, license version, affirmation and any exceptions. For mixed or ambiguous rights, request clarification and do not merge as exclusively covered until resolved. A checklist is not copyright assignment or a substitute for a reviewed contributor agreement. Apply the same process to maintainer contributions. Future license changes require separate authority; no automatic relicensing is implied.

## Operational guidance

Handle reports by verifying the affected version, actual covered material and evidence of noncompliant distribution. Contact the distributor with specific facts and the correction process. Do not assert copyright infringement solely because a fork exists or removes the tag from MIT code. Do not use platform takedown procedures without verified rights and a sound legal basis.

Separate private personal modifications (allowed) from supplying copies to friends, Discord groups or public repositories (distribution, subject to independently granted rights). The branding proposal is separate from the copyright license and does not prohibit truthful references.

## References for review

- GitHub Terms of Service, section D.5: https://docs.github.com/en/site-policy/github-terms/github-terms-of-service
- Cargo manifest licensing metadata: https://doc.rust-lang.org/cargo/reference/manifest.html#the-license-and-license-file-fields
- German Copyright Act §§ 69d–69g: https://www.gesetze-im-internet.de/englisch_urhg/englisch_urhg.html
- German Civil Code §§ 276, 306–309: https://www.gesetze-im-internet.de/englisch_bgb/englisch_bgb.html
- Open Source Definition: https://opensource.org/osd

The proposal cannot prevent all no-tag forks. It can only impose valid conditions on future material actually licensed under it and not available through an independent grant.
