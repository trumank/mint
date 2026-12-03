//! Which installed bitfix script patches the code a crash happened in.
//!
//! bitfix scripts are Lua: each returns `{ label = { pattern = '..', match = function(ctx) } }`,
//! bitfix scans the game image for every pattern and calls `match` per hit, and the script
//! patches bytes with `ctx[address] = byte`. The game is not running when a crash is read, so
//! this replays the scripts against the exe on disk, mapped the way the loader maps it, and
//! compares the addresses they write with the report's faulting instruction and call stack.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use mlua::{
    Function, HookTriggers, Lua, LuaOptions, MetaMethod, StdLib, Table, UserData, UserDataMethods,
    Value, VmState,
};

use super::PATCH_DIR;

/// How far from the faulting instruction, or from a return address, a patch still counts.
const NEAR: u64 = 0x100;
/// Lua instructions one crash check may run before a script is taken to be stuck.
const INSTRUCTION_STEP: u32 = 1_000_000;
const INSTRUCTION_STEPS: u32 = 2_000;

/// One script patch that writes at or near the crash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScriptHit {
    pub script: String,
    pub patch: String,
    /// `None` is the faulting instruction; `Some(n)` the n-th return address on the stack.
    pub frame: Option<usize>,
    /// Bytes between the nearest written byte and that site; 0 when the patch covers it.
    pub distance: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ScriptBlame {
    /// Whether the bytes that faulted differ from the exe on disk. `None` when the crash is
    /// outside the game exe.
    pub site_modified: Option<bool>,
    /// At most one hit per patch, the most direct first.
    pub hits: Vec<ScriptHit>,
    /// Scripts and patches that could not be replayed, each as `name: reason`.
    pub failed: Vec<String>,
}

/// The native part of a BP-Crash-Reporter report. Addresses are absolute, as in the game.
#[derive(Debug, Default)]
struct Crash {
    base: u64,
    size: u64,
    exe: String,
    rip: Option<u64>,
    bytes: Vec<u8>,
    frames: Vec<u64>,
}

fn hex(text: &str) -> Option<u64> {
    let text = text.trim_start_matches('+');
    u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
}

fn parse_crash(report: &str) -> Option<Crash> {
    let (mut crash, mut section, mut in_stack) = (Crash::default(), "", false);
    let mut modules = Vec::new();
    for line in report.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("--- ") {
            section = name;
            in_stack = false;
            continue;
        }
        if section.starts_with("loaded modules") {
            let mut fields = line.split_whitespace();
            if let (Some(base), Some(_), Some(name)) =
                (fields.next().and_then(hex), fields.next(), fields.next())
            {
                modules.push((base, name));
            }
            continue;
        }
        if !section.starts_with("native context") {
            continue;
        }
        let keyed = line
            .split_once(':')
            .map(|(key, value)| (key.trim(), value.trim()));
        match keyed {
            Some(("module", value)) => {
                let mut fields = value.split_whitespace();
                crash.base = fields.next().and_then(hex)?;
                crash.size = fields.nth(1).and_then(hex)?;
            }
            Some(("rip", value)) => crash.rip = value.split_whitespace().next().and_then(hex),
            Some(("bytes", value)) => {
                crash.bytes = value
                    .split_whitespace()
                    .filter_map(|byte| u8::from_str_radix(byte, 16).ok())
                    .collect();
            }
            Some(("stack", _)) => in_stack = true,
            // The raw stack is rows of `+offset` from the module base; `+0` is filler.
            _ if in_stack => crash.frames.extend(
                line.split_whitespace()
                    .filter(|token| token.starts_with('+'))
                    .filter_map(hex)
                    .filter(|offset| *offset != 0)
                    .map(|offset| crash.base + offset),
            ),
            _ => {}
        }
    }
    let (_, exe) = modules.iter().find(|(base, _)| *base == crash.base)?;
    crash.exe = (*exe).to_owned();
    (crash.size != 0).then_some(crash)
}

/// Lay a PE file out as the loader does: headers, then each section at its RVA.
fn map_image(file: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(file.get(at..at + 2)?.try_into().ok()?));
    let u32_at =
        |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?) as usize);
    let pe = u32_at(0x3c)?;
    let mut image = vec![0u8; super::image_size(file)?.try_into().ok()?];
    let headers = u32_at(pe + 84)?.min(file.len()).min(image.len());
    image[..headers].copy_from_slice(&file[..headers]);
    let table = pe + 24 + usize::from(u16_at(pe + 20)?);
    for section in 0..usize::from(u16_at(pe + 6)?) {
        let at = table + section * 40;
        let (virtual_size, rva) = (u32_at(at + 8)?, u32_at(at + 12)?);
        let (raw_size, raw) = (u32_at(at + 16)?, u32_at(at + 20)?);
        let len = if virtual_size == 0 {
            raw_size
        } else {
            raw_size.min(virtual_size)
        };
        image
            .get_mut(rva..rva + len)?
            .copy_from_slice(file.get(raw..raw + len)?);
    }
    Some(image)
}

struct Memory {
    base: usize,
    image: Vec<u8>,
    /// Every byte written, with the index of the patch whose `match` wrote it.
    writes: Vec<(u64, usize)>,
    patch: usize,
}

/// The `ctx` a script's `match` receives: `ctx:address()`, `ctx:index()`, `ctx[address]`.
struct Ctx {
    address: usize,
    index: usize,
    memory: Rc<RefCell<Memory>>,
}

impl UserData for Ctx {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("address", |_, this, ()| Ok(this.address));
        methods.add_method("index", |_, this, ()| Ok(this.index));
        methods.add_meta_method(MetaMethod::Index, |_, this, at: usize| {
            let memory = this.memory.borrow();
            at.checked_sub(memory.base)
                .and_then(|offset| memory.image.get(offset).copied())
                .ok_or_else(|| mlua::Error::runtime("out of bounds"))
        });
        methods.add_meta_method(MetaMethod::NewIndex, |_, this, (at, value): (usize, u8)| {
            let mut memory = this.memory.borrow_mut();
            let patch = memory.patch;
            let base = memory.base;
            let byte = at
                .checked_sub(base)
                .and_then(|offset| memory.image.get_mut(offset))
                .ok_or_else(|| mlua::Error::runtime("out of bounds"))?;
            *byte = value;
            memory.writes.push((at as u64, patch));
            Ok(())
        });
    }
}

fn first_line(error: impl std::fmt::Display) -> String {
    error.to_string().lines().next().unwrap_or_default().into()
}

struct Replay {
    /// `(script file name, patch label)`, indexed by the patch index in `writes`.
    patches: Vec<(String, String)>,
    writes: Vec<(u64, usize)>,
    failed: Vec<String>,
}

/// Run every `*.lua` in `dir` against `image` the way bitfix does: load all scripts, scan every
/// pattern on the untouched image, then call each `match`. Unlike bitfix, one failing script
/// does not stop the rest, so a later script can still be named.
fn replay(dir: &Path, base: usize, image: Vec<u8>) -> mlua::Result<Replay> {
    // Scripts are whatever the user installed: no io, os, package or debug, and no `load`,
    // which also accepts bytecode.
    let lua = Lua::new_with(
        StdLib::STRING | StdLib::TABLE | StdLib::MATH,
        LuaOptions::default(),
    )?;
    let globals = lua.globals();
    for name in ["load", "loadfile", "dofile"] {
        globals.set(name, Value::Nil)?;
    }
    globals.set(
        "print",
        lua.create_function(|_, _: mlua::MultiValue| Ok(()))?,
    )?;
    let steps = Cell::new(0u32);
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(INSTRUCTION_STEP),
        move |_, _| {
            steps.set(steps.get() + 1);
            if steps.get() > INSTRUCTION_STEPS {
                return Err(mlua::Error::runtime("script ran too long"));
            }
            Ok(VmState::Continue)
        },
    )?;

    let mut failed = Vec::new();
    let mut patches = Vec::new();
    let mut entries: Vec<(patternsleuth_scanner::Pattern, Function)> = Vec::new();
    for name in super::installed_script_names(dir.parent().unwrap_or(dir)) {
        let load = || -> mlua::Result<Vec<(String, String, Function)>> {
            let body = std::fs::read_to_string(dir.join(&name)).map_err(mlua::Error::external)?;
            let mut found = Vec::new();
            for pair in lua.load(body).eval::<Table>()?.pairs::<Value, Table>() {
                let (label, entry) = pair?;
                let label = lua
                    .coerce_string(label)?
                    .map(|label| label.to_string_lossy())
                    .unwrap_or_default();
                found.push((label, entry.get("pattern")?, entry.get("match")?));
            }
            Ok(found)
        };
        match load() {
            Err(error) => failed.push(format!("{name}: {}", first_line(error))),
            Ok(found) => {
                for (label, pattern, function) in found {
                    match patternsleuth_scanner::Pattern::new(&pattern) {
                        Ok(pattern) => {
                            patches.push((name.clone(), label));
                            entries.push((pattern, function));
                        }
                        Err(error) => failed.push(format!("{name}/{label}: {}", first_line(error))),
                    }
                }
            }
        }
    }

    let patterns: Vec<_> = entries.iter().map(|(pattern, _)| pattern).collect();
    let matches = patternsleuth_scanner::scan_pattern(&patterns, base, &image);
    let memory = Rc::new(RefCell::new(Memory {
        base,
        image,
        writes: Vec::new(),
        patch: 0,
    }));
    for (patch, ((_, function), addresses)) in entries.iter().zip(matches).enumerate() {
        memory.borrow_mut().patch = patch;
        for (index, address) in addresses.into_iter().enumerate() {
            let ctx = Ctx {
                address,
                index,
                memory: memory.clone(),
            };
            if let Err(error) = function.call::<()>(ctx) {
                let (script, label) = &patches[patch];
                failed.push(format!("{script}/{label}: {}", first_line(error)));
                break;
            }
        }
    }
    let writes = std::mem::take(&mut memory.borrow_mut().writes);
    Ok(Replay {
        patches,
        writes,
        failed,
    })
}

/// Replay the scripts now in `bin`'s bitfix folder and name those that patch the code `report`
/// crashed in. `bin` is the directory holding the game exe.
// ponytail: the exe is mapped without relocations and the scripts are the ones installed now,
// not a record of what bitfix loaded in the crashed session; publish the script list with the
// install if stale answers turn up.
pub(crate) fn blame_scripts(report: &str, bin: &Path) -> Result<ScriptBlame, String> {
    let crash = parse_crash(report).ok_or("the report has no native crash context")?;
    if Path::new(&crash.exe).file_name() != Some(crash.exe.as_ref()) {
        return Err(format!("unexpected module name {}", crash.exe));
    }
    let exe = bin.join(&crash.exe);
    let file = std::fs::read(&exe).map_err(|error| format!("{}: {error}", exe.display()))?;
    let image = map_image(&file).ok_or_else(|| format!("{} is not a PE file", exe.display()))?;
    drop(file);
    if image.len() as u64 != crash.size {
        return Err("the game exe has changed since this crash".into());
    }
    let rip = crash
        .rip
        .filter(|rip| (crash.base..crash.base + crash.size).contains(rip));
    let site_modified = rip.filter(|_| !crash.bytes.is_empty()).and_then(|rip| {
        let at = (rip - crash.base) as usize;
        Some(image.get(at..at + crash.bytes.len())? != crash.bytes)
    });

    let replayed = replay(&bin.join(PATCH_DIR), crash.base as usize, image).map_err(first_line)?;

    // Each site is an inclusive byte range: the faulting bytes, then one per return address.
    let fault_len = crash.bytes.len().max(1) as u64;
    let sites = rip
        .map(|rip| (None, rip, rip + fault_len - 1))
        .into_iter()
        .chain(
            crash
                .frames
                .iter()
                .enumerate()
                .map(|(frame, &address)| (Some(frame), address, address)),
        );
    let mut best: BTreeMap<usize, (bool, u64, Option<usize>)> = BTreeMap::new();
    for (frame, low, high) in sites {
        for &(address, patch) in &replayed.writes {
            let distance = low
                .saturating_sub(address)
                .max(address.saturating_sub(high));
            let rank = (frame.is_some(), distance, frame);
            if distance <= NEAR && best.get(&patch).is_none_or(|held| rank < *held) {
                best.insert(patch, rank);
            }
        }
    }
    let mut ranked: Vec<_> = best
        .into_iter()
        .map(|(patch, rank)| (rank, patch))
        .collect();
    ranked.sort();
    Ok(ScriptBlame {
        site_modified,
        hits: ranked
            .into_iter()
            .map(|((_, distance, frame), patch)| ScriptHit {
                script: replayed.patches[patch].0.clone(),
                patch: replayed.patches[patch].1.clone(),
                frame,
                distance,
            })
            .collect(),
        failed: replayed.failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_err as fs;

    /// A PE with one 0x200-byte section at RVA 0x1000 holding `code`.
    fn tiny_exe(code: &[(usize, &[u8])]) -> Vec<u8> {
        let mut file = vec![0u8; 0x600];
        let put = |file: &mut Vec<u8>, at: usize, value: u32| {
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        };
        let pe = 0x80;
        put(&mut file, 0x3c, pe as u32);
        file[pe + 6] = 1; // NumberOfSections
        file[pe + 20] = 0xF0; // SizeOfOptionalHeader
        put(&mut file, pe + 80, 0x3000); // SizeOfImage
        put(&mut file, pe + 84, 0x400); // SizeOfHeaders
        let section = pe + 24 + 0xF0;
        put(&mut file, section + 8, 0x200);
        put(&mut file, section + 12, 0x1000);
        put(&mut file, section + 16, 0x200);
        put(&mut file, section + 20, 0x400);
        for (at, bytes) in code {
            file[0x400 + at..0x400 + at + bytes.len()].copy_from_slice(bytes);
        }
        file
    }

    #[test]
    fn names_the_script_that_patches_the_crash_site() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path();
        fs::write(
            bin.join("Game.exe"),
            tiny_exe(&[
                (0x10, &[0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4]),
                (0x180, &[0xCA, 0xFE, 0xBA, 0xBE]),
            ]),
        )
        .unwrap();
        let dir = bin.join(PATCH_DIR);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("cap.lua"),
            "return { cap = { pattern = 'DE AD ?? EF', match = function(ctx)
                 assert(ctx[ctx:address()] == 0xDE and ctx:index() == 0)
                 ctx[ctx:address() + 4] = 0x90
             end } }",
        )
        .unwrap();
        fs::write(
            dir.join("far.lua"),
            "return { { pattern = 'CA FE BA BE', match = function(ctx) ctx[ctx:address()] = 0 end },
                      { pattern = 'DE AD BE EF', match = function(ctx) ctx[1] = 0 end } }",
        )
        .unwrap();
        fs::write(dir.join("broken.lua"), "return io.open('x')").unwrap();
        fs::write(dir.join("off.lua.disabled"), "error('not loaded')").unwrap();

        let report = |rip: u64, bytes: &str, stack: &str| {
            format!(
                "=== BPCrashHandler report ===\n--- native context ---\n\
                 module  : 0x0000000140000000  size 0x3000\ncode    : 0xC0000005\n\
                 rip     : 0x{rip:016X}  (+0x{:X})\nbytes   : {bytes}\n\
                 stack   : (raw fallback)\n          {stack}\n\n--- loaded modules ---\n  \
                 0x0000000140000000  0x00003000  Game.exe\n",
                rip - 0x1_4000_0000
            )
        };

        let blame = blame_scripts(&report(0x1_4000_1014, "90 02 03 04", "+0 +1190"), bin).unwrap();
        assert_eq!(blame.site_modified, Some(true));
        let hit = |script: &str, patch: &str, frame, distance| ScriptHit {
            script: script.into(),
            patch: patch.into(),
            frame,
            distance,
        };
        assert_eq!(
            blame.hits,
            [
                hit("cap.lua", "cap", None, 0),
                hit("far.lua", "1", Some(0), 0x10)
            ]
        );
        assert_eq!(blame.failed.len(), 2, "{:?}", blame.failed);
        assert!(blame.failed[0].starts_with("broken.lua: "));
        assert!(blame.failed[1].starts_with("far.lua/2: "));

        // A crash in untouched code far from any patch blames nothing.
        let blame = blame_scripts(&report(0x1_4000_2800, "00 00 00 00", ""), bin).unwrap();
        assert_eq!(blame.site_modified, Some(false));
        assert_eq!(blame.hits, []);

        // A different build of the exe is refused, not misread.
        let moved = report(0x1_4000_1014, "90", "").replace("size 0x3000", "size 0x4000");
        assert!(blame_scripts(&moved, bin).is_err());
    }
}
