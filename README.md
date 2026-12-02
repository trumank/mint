# Mintfixed

**An actively maintained, feature-rich fork of [MINT](https://github.com/trumank/mint) for Deep Rock Galactic.**

Mintfixed is an external mod manager that lets you download, organize, and install mods independently of Deep Rock Galactic's built-in mod integration. It extends MINT with advanced mod and profile management, performance improvements, compatibility fixes, and integrated crash diagnostics.

> This is the **2.0 beta development branch**. Beta builds may contain bugs or unexpected behavior. Feedback and reproducible bug reports are welcome.

## Download & installation

- **[Download Mintfixed 2.0 Beta](https://github.com/Wasserkleber/mintfixed/releases/tag/mintfixed_2.0-beta.1)** — Windows and Linux x86_64.
- **[Latest stable release](https://github.com/Wasserkleber/mintfixed/releases/latest)** — for users who prefer the stable version.
- **[All releases](https://github.com/Wasserkleber/mintfixed/releases)** — including prereleases.
- **[Installation & usage guide](https://mod.io/g/drg/r/mint-installation-usage-guide-mintfixed)**

Mintfixed supports the **Steam** and **Microsoft Store / Xbox app** PC versions of Deep Rock Galactic on Windows. The beta also provides a native Linux x86_64 mod manager for Steam installations running DRG through Proton (Linux builds target glibc 2.35 or newer). Linux/Proton support is still experimental.

Extract the beta archive, launch Mintfixed, select your DRG installation, and configure your mod.io Personal Access Token if you use mod.io mods. Add your mods, select **Install mods**, and launch the game. Follow the guide for platform-specific setup.

## Features

### Mod and profile management

- **Mod groups** — organize mods into collapsible, reusable groups with custom colors, individual and group-wide enable/disable controls, and drag-and-drop ordering.
- **Profiles** — create, rename, duplicate, import, and export different mod setups without rebuilding your mod list.
- **Portable ZIP bundles** — share groups or complete profiles together with their local PAK/ZIP files while preserving enabled states, priorities, and group configuration. Remote mod.io mods remain links.
- **Multi-selection** — select multiple mods and move them together, with undo/redo support.
- **Local mods** — bulk import PAK and ZIP archives, drag files directly into groups, open their file locations, and move local mods to a different folder with conflict detection and safe path migration.
- **Search and sorting** — highlighted search matches, multiple sorting options, and manual ordering.
- **Dependency management** — dependency warnings, configurable replacement recommendations (such as Unified UI instead of ModHub), and recognition of enabled compatible alternatives.
- **Unavailable mods and offline support** — distinguish missing local files, unavailable mod.io mods, and cached downloads; retain usable cached mods and avoid failing an entire cache update because one mod is unavailable.
- **Configurable storage** — choose locations for application data, local mods, exports, and lint reports. Application data relocation includes verification, recovery, and optional cleanup of the previous location.

### Crash diagnostics and compatibility

- **Integrated BP-Crash-Reporter** — automatically collects detailed crash diagnostics, including Blueprint execution context and native crash information where available.
- **Suspected mod attribution** — uses crash context, Blueprint frames, and installed mod/package mappings to identify potentially involved mods. Suspected mods are displayed in crash notifications; attribution is a diagnostic hint, not proof of responsibility.
- **Crash history** — browse previous reports, run reporter self-tests, and access the latest crash log and self-test directly from the diagnostics menu.
- **Blueprint compatibility checks and mod linting** — inspect potential compatibility problems for individual mods, groups, or profiles and export lint reports.
- **Elytras PAK fixes** — opt-in recommendations for compatible fixes for mods in the active profile; downloads and additions require user approval.
- **Bitfix integration** — optional runtime DLL and Lua script support, automatic discovery of existing scripts, individual script toggles, and safe DLL disabling when mods are uninstalled. Bitfix is disabled by default.
- **Proton crash attribution** — experimental opt-in integration with a Steam launch wrapper; additional setup may be required. See the [Proton integration notes](docs/proton-crash-attribution-local.md).

The bundled crash reporter is pinned to BP-Crash-Reporter 1.4.0 at the current beta branch revision. To use your own reporter build, disable **Settings → Bundled crash reporter** (config key `bundled_crash_reporter`) and click **Install mods**. A reporter installed elsewhere is not touched. For native DRG frames, Mintfixed can fetch the game's published PDB for the installed build in the background, keyed by its PDB GUID and age. Symbols are stored in `mintfixed-bpcrash/symbols/` and retained for two builds; builds without a published PDB are skipped.

### Performance and reliability

- Significantly reduced idle CPU usage through GUI repaint and rendering optimizations.
- Faster mod integration through parallel processing, buffered archive reads, and reuse of unchanged integration output.
- Improved mod.io download reliability, retry handling, caching, and actionable errors when access tokens expire.
- Improved PAK packaging, Oodle compression support, and preservation of mod Asset Registry metadata.
- Better handling of large profiles, dependency lookups, and crash history.
- Configuration backups, safer migrations, and improved error recovery.

### User experience

- **Custom in-game mod menu** — a dedicated interface for Mintfixed's mod integration.
- **No `-disablemodding` required** — no additional Steam launch parameter is necessary for normal Mintfixed mod integration.
- **Help & Support** — installation guide, community support, bug reports, feature requests, credits, and diagnostic shortcuts directly in the application.
- **Logs & diagnostics** — quickly access logs, crash reports, hook logs, configuration/cache files, and lint reports using the operating system's default file associations.
- Modernized UI with consistent controls, clearer tooltips, progress indicators, and status feedback.
- Optional startup console on Windows, disabled by default.

## Documentation

| Documentation | Description |
| --- | --- |
| [Installation & usage guide](https://mod.io/g/drg/r/mint-installation-usage-guide-mintfixed) | Getting started and using Mintfixed |
| [Portable profile bundles](docs/portable_profile_bundles.md) | Sharing profiles with local mod archives |
| [Group PAK bundles](docs/group_pak_bundles.md) | Exporting and importing groups with local mods |
| [Build commands](docs/mintfixed_build_commands.md) | Building and packaging the beta branch |
| [Bundled presets](docs/preinstall.md) | Preconfigured profiles for custom builds |
| [Mod replacement rules](docs/mod_replacements.md) | Configurable replacement and dependency rules |
| [Crash context schema](docs/crash_context_schema_v2.md) | Installed mod mappings and crash context format |
| [Proton crash attribution](docs/proton-crash-attribution-local.md) | Experimental Linux/Proton integration |

## Help, issues & feedback

Need help, found a bug, experienced a crash, or have a feature suggestion?

- **[PDRG Discord community](https://discord.gg/GMJGEpqwYE)** — get help with Mintfixed and modded DRG.
- **[Report a bug](https://github.com/Wasserkleber/mintfixed/issues/new?title=%5BBug%5D%20)** or **[request a feature](https://github.com/Wasserkleber/mintfixed/issues/new?title=%5BFeature%5D%20)** on GitHub.
- Alternatively, contact **Wasserkleber** or **math.h** directly on Discord.

When reporting a problem, include your Mintfixed version, operating system, DRG platform, steps to reproduce the issue, and relevant logs or crash reports. These can be found under **Help → Logs & diagnostics**. Remove access tokens and other private information before sharing diagnostic files.

## Credits

Mintfixed builds upon the work of several open-source projects:

- **[trumank/MINT](https://github.com/trumank/mint)** — the original external mod manager and integration system for Deep Rock Galactic, developed by Truman and contributors.
- **[trumank/bitfix](https://github.com/trumank/bitfix)** — Lua-scriptable runtime binary patcher developed by Truman.
- **[Elytras/BP-Crash-Reporter](https://github.com/Elytras/BP-Crash-Reporter)** — Unreal Engine 4 crash reporting tool with detailed Blueprint diagnostics, developed by Elytras.

Special thanks to the original developers, contributors, testers, and modding community for making continued development possible.

## License

See [LICENSE](LICENSE).
