# Mintfixed

**An actively maintained fork of [MINT](https://github.com/trumank/mint), the external mod manager for Deep Rock Galactic.**

## Installation

**[Mintfixed Installation Guide](https://mod.io/g/drg/r/mint-installation-usage-guide-mintfixed)**

- [Download the latest stable release](https://github.com/Wasserkleber/mintfixed/releases/latest)
- [All releases and prereleases](https://github.com/Wasserkleber/mintfixed/releases)

Mintfixed supports the Steam and Microsoft Store / Xbox app PC versions of Deep Rock Galactic on Windows, as well as native Linux x86_64 builds for Steam installations running DRG through Proton (glibc 2.35 or newer). Linux/Proton support is experimental.

## About

Mintfixed lets you download, organize, and install mods independently of Deep Rock Galactic's built-in mod integration. It extends MINT with advanced mod management, improved performance, compatibility fixes, and integrated crash diagnostics.

## Features

### Mod management

- Collapsible, reusable mod groups with custom colors and individual or group-wide toggles.
- Profile and group management, including import, export, and duplication.
- Portable ZIP bundles with support for local mod files.
- Drag-and-drop ordering, multi-selection, undo/redo, search, and sorting.
- Bulk local mod import and configurable storage locations.
- Dependency warnings, mod replacement recommendations, and improved handling of unavailable mods.

### Crash diagnostics & compatibility

- Integrated [BP-Crash-Reporter](https://github.com/Elytras/BP-Crash-Reporter) with Blueprint and native crash diagnostics.
- Suspected mod attribution, crash notifications, and crash history.
- Blueprint compatibility checks and mod linting.
- Optional Elytras PAK fixes and Bitfix Lua script integration.
- Experimental Proton crash attribution.

### Performance & usability

- Reduced idle CPU usage and faster mod integration.
- Improved mod.io downloads, caching, and error handling.
- Better support for large mod profiles and offline use.
- Custom in-game mod menu; no `-disablemodding` launch option required.
- Modernized interface, integrated help, and quick access to logs and diagnostics.

## Technical documentation

| Documentation | Description |
| --- | --- |
| [Portable profile bundles](docs/portable_profile_bundles.md) | Sharing profiles with local mod archives |
| [Group PAK bundles](docs/group_pak_bundles.md) | Sharing groups with local mods |
| [Build commands](docs/mintfixed_build_commands.md) | Building and packaging Mintfixed |
| [Bundled presets](docs/preinstall.md) | Preconfigured profiles for custom builds |
| [Mod replacement rules](docs/mod_replacements.md) | Configurable replacement and dependency rules |
| [Crash context schema](docs/crash_context_schema_v2.md) | Installed mod mappings and crash context |
| [Proton crash attribution](docs/proton-crash-attribution-local.md) | Experimental Linux/Proton integration |

## Help & support

- **[PDRG Discord community](https://discord.gg/GMJGEpqwYE)** — get help with Mintfixed and modded DRG.
- **[Report a bug](https://github.com/Wasserkleber/mintfixed/issues/new?title=%5BBug%5D%20)** or **[request a feature](https://github.com/Wasserkleber/mintfixed/issues/new?title=%5BFeature%5D%20)** on GitHub.
- Alternatively, contact **Wasserkleber** or **math.h** directly on Discord.

When reporting a problem, include your Mintfixed version, operating system, DRG platform, steps to reproduce, and relevant logs or crash reports. These are available under **Help → Logs & diagnostics**. Remove access tokens and other private information before sharing files.

## Credits

Mintfixed builds upon the work of several open-source projects:

- **[trumank/MINT](https://github.com/trumank/mint)** — the original external mod manager for Deep Rock Galactic.
- **[trumank/bitfix](https://github.com/trumank/bitfix)** — Lua-scriptable runtime binary patcher.
- **[Elytras/BP-Crash-Reporter](https://github.com/Elytras/BP-Crash-Reporter)** — Unreal Engine 4 crash reporting with Blueprint diagnostics.

Special thanks to the original developers, contributors, testers, and modding community for making continued development possible.

## License

See [LICENSE](LICENSE).
