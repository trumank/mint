# Bundled mod.io replacement rules

An optional configuration lets a custom mintfixed build **recommend one mod
instead of another** and recognize other mods as satisfying a dependency on
the original. Mintfixed recommends **Elytras Mod Manager (EMM)** when
someone adds **ModHub**, while treating an enabled EMM or Unified UI (UUI)
as satisfying a ModHub dependency.

The **configuration** is embedded in the executable at build time. It does not
bundle mod files, download mods on startup, or silently change mods already in
a user's profiles.

## Removal-only rules

The `removals` array in `assets/config/mod_replacements.json` identifies known
broken mod.io mods that have no recommended substitute. A rule contains
`original`, `original_name`, optional `description`, and optional `enabled`
(default `true`). The top-level `enabled` switch also applies.

Adding a matching URL opens a blocking warning before resolution. **Skip mod**
excludes every requested version of that mod and continues any unrelated additions;
**Cancel** cancels the entire pending addition. There is no keep-original option.
Latest and pinned URLs match the same identity. Automatic dependency expansion
will not add it. Existing and imported profile entries are left intact and
marked with a red warning; installation excludes them before downloading and
lists them as skipped in the installation report. Cached files and local PAKs
are not deleted or matched by filename. The CLI integration path also skips
matching entries. Removal rules are validated separately from replacement and
PAK-fix rules. Rebuild after changing the catalog.

Ammo Percentage Indicator E is currently listed as broken, with no substitute.

## Configure replacements

1. Edit `assets/config/mod_replacements.json` **before building**. The shipped
   configuration contains the ModHub-to-EMM rule. For example:

   ```json
   {
     "enabled": true,
     "replacements": [
       {
         "enabled": true,
         "original": "https://mod.io/g/drg/m/mod-hub",
         "original_name": "ModHub",
         "replacement": "https://mod.io/g/drg/m/elytras-mod-manager",
         "replacement_name": "Elytras Mod Manager",
         "alternatives": [
           "https://mod.io/g/drg/m/unified-ui"
         ],
         "description": "Elytras Mod Manager (EMM) is the recommended alternative to ModHub. Unified UI is also supported.",
         "dependency_warning": "A mod settings menu (e.g. Elytras Mod Manager or Unified UI) is needed. Click to add Elytras Mod Manager."
       }
     ]
   }
   ```

2. Rebuild with `cargo build --release` (or your usual build script). As with
   [`preinstall.json`](preinstall.md), editing the JSON by itself **does not**
   update an existing executable. The rules apply to new actions after the
   rebuilt version is launched; unlike preinstall presets, replacement rules
   are **not limited to first-time setups**.
3. When a user **adds** a mod matching `original`, mintfixed asks whether to
   **Use [replacement] (recommended)**, **Keep [original]**, or **Cancel**.
   Choosing the replacement adds its mod.io URL through the normal add-mod
   flow. It is a recommendation, not a forced migration.
4. When another mod **requires** `original`, an **enabled** `replacement` or
   enabled mod listed in `alternatives` counts as satisfying that dependency
   for the missing-dependency warning. If none is enabled, the warning uses
   `dependency_warning`; clicking to add a missing dependency chooses the
   recommended replacement. Automatic dependency resolution avoids silently
   adding the configured original mod.

## JSON fields

| Field | Required | Meaning |
| --- | --- | --- |
| Top-level `enabled` | No | Set to `false` to disable **all** replacement rules; defaults to `true`. |
| `replacements` | No | Array of replacement rules; defaults to an empty list. |
| Rule `enabled` | No | Set to `false` to disable this rule only; defaults to `true`. |
| `original` | Yes | mod.io DRG URL of the mod to intercept or recognize as a dependency. |
| `original_name` | Yes | Display name for the original in the prompt and fallback warning; cannot be blank. |
| `replacement` | Yes | mod.io DRG URL recommended when the original is added or required. |
| `replacement_name` | Yes | Display name for the suggested mod; cannot be blank. |
| `alternatives` | No | Other mod.io DRG URLs that may **satisfy the original dependency** when enabled. They are **not** added, installed, or offered as extra buttons. Defaults to `[]`. |
| `description` | No | Optional explanation shown in the replacement prompt; defaults to an empty string. |
| `dependency_warning` | No | Optional custom text shown when the original dependency is missing. When empty, mintfixed shows a generic message with the original and recommended replacement names. |

### Replacement versus alternatives

With the example above, adding **ModHub** offers to add **Elytras Mod Manager** instead.
When another mod lists **ModHub** as a dependency, any **enabled** instance of
ModHub, Unified UI, or EMM satisfies that check.

- **`replacement`**: the **one** mod actively recommended and used by the
  missing-dependency add action.
- **`alternatives`**: additional mods that satisfy the *original dependency*.
  They do **not** replace the recommendation or create more prompt options.
- The relationship is **one-way**: ModHub being installed does not satisfy a
  dependency that specifically requires EMM or Unified UI. EMM and Unified UI
  do not satisfy dependencies specifically requiring one another.

The former EMM test slug (`/m/test`) is no longer an accepted substitute by
URL alone. Existing profiles are not rewritten; check the released mod and
replace a test entry explicitly if needed. The current release URL is
<https://mod.io/g/drg/m/elytras-mod-manager>. The dependency policy does not
guarantee in-game Blueprint compatibility. The add-mod prompt warns if a
configured substitute is already enabled, without changing existing entries.

If there are no other accepted substitutes, omit `alternatives` or use
`"alternatives": []`.

## Additional rules and disabling

Add another object to the `replacements` array to define another independent
replacement. Set its `enabled` to `false` to turn it off without deleting it:

```json
{
  "enabled": true,
  "replacements": [
    {
      "enabled": false,
      "original": "https://mod.io/g/drg/m/old-mod",
      "original_name": "Old Mod",
      "replacement": "https://mod.io/g/drg/m/new-mod",
      "replacement_name": "New Mod",
      "alternatives": [],
      "description": "Use New Mod instead of Old Mod."
    }
  ]
}
```

This is a **configuration example**, not an assertion that those example mod
URLs exist. Setting top-level `"enabled": false` disables every rule; setting
`"replacements": []` removes every recommendation.

## Validation and limitations

- URLs must be DRG mod.io URLs under `https://mod.io/g/drg/m/`. Pinned modfile
  URLs are also accepted. Mod matching uses mod identity, so pinning a version
  does not bypass the rule.
- Each original mod may have only one rule. Duplicate or overlapping originals,
  replacement chains, self-replacements, invalid URLs, and unknown JSON fields
  are rejected.
- Rules are **directional**. Substitutes only satisfy dependencies on the
  original; an original does not automatically satisfy dependencies on its
  replacement.
- Only **enabled** entries in the active profile count toward dependency
  checks, including group members whose group/member settings enable them.
- An invalid embedded configuration makes the shipped-rule validation test
  fail. At runtime, mintfixed logs an error and uses **no replacement rules**,
  rather than risking incorrect mod substitutions.
- Replacement prompts happen when adding mods; existing profile entries are
  not rewritten by rebuilding or editing this JSON.
- JSON rules express *dependency-warning policy*, not an in-game compatibility
  guarantee. Check mod compatibility before marking one as an alternative.
- Do not put mod.io access tokens or other credentials in this JSON.

## External PAK fix recommendations

The same configuration also contains a `pak_fixes` array for version-specific
fixes from [Elytras/drg-pakfixes](https://github.com/Elytras/drg-pakfixes).
These are separate from dependency replacements: a patch does not satisfy a
mod.io dependency and an existing profile is never silently rewritten.

Enable **Elytras PAK fix recommendations** in Settings first. It is off by
default, including for older config files; normal mod.io replacement rules
are unaffected. Disabling it hides recommendations without removing installed fixes.

After adding a mod, importing a group or opening an imported profile, the mod
list shows a **Review mod fixes** button when a known version matches.
Only regular-release fixes are recommended; experimental-only fixes are not
shown. The dialog requires explicitly choosing an action. A configured, existing local mods folder is required. Accepting a fix downloads
and validates its PAK immediately, saves it directly in that folder, and adds
the local path to the profile instead of using the HTTP provider or blob cache.
A verified existing file is reused; a different file is never overwritten.
If the usual filename is occupied by different contents, a content-qualified
filename is used in the same folder. Existing HTTP entries are not migrated.
Local standalone PAKs are recognized by their Git blob content ID, including
renamed files; an unrelated file with the same name no longer suppresses a fix.
The scan runs on a worker after profile or metadata revisions change, or via
**Recheck files**. Only files with a known blob size need to be hashed. A known
fix already present (even disabled) suppresses a duplicate. Exact old upstream
`main` URLs are recognized as unverified legacy entries, not silently updated.
Shared group changes affect every profile referencing the group, and duplicates
in any affected profile are refused.

When a newer bundled fix explicitly lists a previous blob, **Update fix PAK**
changes the existing entry in place, preserving its ID, priority, enabled state
and user metadata. Add-ons still require a matching enabled original. Old files
are retained for other profiles and undo history; they are never overwritten
or automatically deleted. Unrecognized or modified copies cannot be upgraded
as trusted fixes. The catalog does not automatically follow upstream changes.
The download uses an application request ID, displays progress and allows
cooperative cancellation; conflicting install/cache/lint/update and profile
editing actions are guarded while the worker finishes.

Each fix has `original_name`, optional canonical mod.io `original`, `versions`
and/or `modfiles` for exact cached mod.io versions, optional exact `aliases` for
local or HTTP filenames, `replacement` (a commit-pinned Elytras PAK URL),
`blob` (`oid`, the 40-character Git blob SHA-1, and `size`, the exact byte count),
optional `previous_blobs` (the same shape, for reviewed safe upgrades),
`replacement_name`, `action` (`replace`, `patch_above`, `patch_anywhere`),
`branch` (`release` or `experimental`), and optional `description` / `enabled`.
Name aliases ignore case, file extension, `_P`, spaces/underscores/hyphens;
unknown versions and unregistered filenames are deliberately not matched.
For mod.io latest selections, cached resolved file metadata is required.
For patch actions the original stays in place, and the fix is inserted above
it with the original priority plus one and matching enable state. If the
priority is already the maximum representable value, the add-on is rejected.
A replacement preserves
existing entry identity, priority, enable state and user metadata.

Every bundled PAK URL is pinned to a full 40-character lowercase Git commit ID.
The current snapshot is [Elytras `e60f025`](https://github.com/Elytras/drg-pakfixes/commit/e60f02563d798aa9ec511dbf4242b9a527833b9f).
This snapshot adds CD2 Fast JSON (18f1) and DRGLib Fast JSON (4.8.1).
All previously catalogued PAKs retain their exact blob identities.
The exact distribution filename `custom-difficulty2-update-18.zip` (and its
normalized PAK equivalent) is also matched by the CD2 Fast JSON and Veteran
rules as a local override; upstream lists 18f1 and compatibility with Update 18
has not been verified in game.
Base-game-only fixes are not mod-specific recommendations.
Branches, tags and shortened commit IDs are rejected. When updating compatibility
rules, check the README at the new commit and update the matching PAK URLs,
blob IDs and sizes together. Move an old blob into `previous_blobs` only after
reviewing whether upgrading it is safe. The downloaded bytes must match the
pinned Git blob and parse as a PAK. The Git object ID is a content identity,
not a substitute for a separate cryptographic signature. Existing local PAKs
are not automatically replaced.

The rule categories are deserialized and validated independently. A malformed
PAK category cannot disable mod.io replacements, and vice versa. Invalid JSON
syntax or invalid top-level configuration still fails closed for both.

There is no automatic game build detection. An upstream update to an original
mod can invalidate an installed patch: review it after updates. Consult upstream
notes for build-specific compatibility, and update the JSON/rebuild as fixes evolve.
