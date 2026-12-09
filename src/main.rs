#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(any(target_os = "windows", target_os = "linux"))]
mod launcher;

use std::collections::BTreeSet;
use std::path::PathBuf;

#[cfg(windows)]
mod startup_console;

use anyhow::{Context, Result, anyhow};
use clap::{Parser, Subcommand};
use tracing::{debug, info};

use mint::mod_lints::{LintId, is_lintable_spec, run_lints};
use mint::providers::ProviderFactory;
use mint::{
    Dirs, MintError, resolve_ordered_with_provider_init,
    resolve_selection_and_integrate_with_provider_init,
    resolve_unordered_and_integrate_with_provider_init,
};
use mint::{gui::gui, providers::ModSpecification, state::State};

/// Command line integration tool.
#[derive(Parser, Debug)]
struct ActionIntegrate {
    /// Path to FSD-WindowsNoEditor.pak (FSD-WinGDK.pak for Microsoft Store version) located
    /// inside the "Deep Rock Galactic" installation directory under FSD/Content/Paks. Only
    /// necessary if it cannot be found automatically.
    #[arg(short, long)]
    fsd_pak: Option<PathBuf>,

    /// Update mods. By default all mods and metadata are cached offline so this is necessary to
    /// check for updates.
    #[arg(short, long)]
    update: bool,

    /// Paths of mods to integrate
    ///
    /// Can be a file path or URL to a .pak or .zip file or a URL to a mod on https://mod.io/g/drg
    /// Examples:
    ///     ./local/path/test-mod.pak
    ///     https://mod.io/g/drg/m/custom-difficulty
    ///     https://example.org/some-online-mod-repository/public-mod.zip
    #[arg(short, long, num_args=0.., verbatim_doc_comment)]
    mods: Vec<String>,
}

/// Integrate a profile
#[derive(Parser, Debug)]
struct ActionIntegrateProfile {
    /// Path to FSD-WindowsNoEditor.pak (FSD-WinGDK.pak for Microsoft Store version) located
    /// inside the "Deep Rock Galactic" installation directory under FSD/Content/Paks. Only
    /// necessary if it cannot be found automatically.
    #[arg(short, long)]
    fsd_pak: Option<PathBuf>,

    /// Update mods. By default all mods and metadata are cached offline so this is necessary to
    /// check for updates.
    #[arg(short, long)]
    update: bool,

    /// Profile to integrate.
    profile: String,
}

/// Launch via steam
#[derive(Parser, Debug)]
struct ActionLaunch {
    args: Vec<String>,
}

/// Lint the mod bundle that would be created for a profile.
#[derive(Parser, Debug)]
struct ActionLint {
    /// Path to FSD-WindowsNoEditor.pak (FSD-WinGDK.pak for Microsoft Store version) located
    /// inside the "Deep Rock Galactic" installation directory under FSD/Content/Paks. Only
    /// necessary if it cannot be found automatically.
    #[arg(short, long)]
    fsd_pak: Option<PathBuf>,

    /// Profile to lint.
    profile: String,
}

#[derive(Subcommand, Debug)]
enum Action {
    Integrate(ActionIntegrate),
    Profile(ActionIntegrateProfile),
    Launch(ActionLaunch),
    Lint(ActionLint),
}

#[derive(Parser, Debug)]
#[command(author, name = "mintfixed", version = mint_lib::built_info::cli_version())]
struct Args {
    #[command(subcommand)]
    action: Option<Action>,

    /// Location to store configs and data
    #[arg(long)]
    appdata: Option<PathBuf>,
}

fn main() -> Result<()> {
    #[cfg(windows)]
    let args = Args::try_parse().unwrap_or_else(|error| {
        startup_console::attach_parent();
        error.exit()
    });
    #[cfg(not(windows))]
    let args = Args::parse();

    #[cfg(windows)]
    let cli = matches!(
        &args.action,
        Some(Action::Integrate(_) | Action::Profile(_) | Action::Lint(_))
    );
    #[cfg(windows)]
    if cli {
        startup_console::attach_parent();
    }

    #[cfg(windows)]
    {
        let result = run(args);
        if !cli && let Err(error) = &result {
            // Startup errors must remain visible even without a console.
            let _ = rfd::MessageDialog::new()
                .set_title("Mintfixed error")
                .set_description(format!("{error:#}"))
                .set_level(rfd::MessageLevel::Error)
                .show();
        }
        result
    }
    #[cfg(not(windows))]
    run(args)
}

fn run(args: Args) -> Result<()> {
    let mut dirs = args
        .appdata
        .as_ref()
        .map(Dirs::from_path)
        .unwrap_or_else(mint::appdata_location::default_dirs)?;

    unsafe { std::env::set_var("RUST_BACKTRACE", "1") };

    mint::appdata_location::activate(&mut dirs, args.appdata.is_some())?;
    #[cfg(windows)]
    let console_error = if matches!(&args.action, None | Some(Action::Launch(_))) {
        startup_console::open_if_enabled(&dirs.config_dir).err()
    } else {
        None
    };
    let _guard = mint_lib::setup_logging(dirs.data_dir.join("mint.log"), "mint")?;
    #[cfg(windows)]
    if let Some(error) = console_error {
        tracing::warn!(%error, "could not open startup console");
    }
    debug!("logging setup complete");
    info!("version: {}", mint_lib::built_info::version());
    info!(
        "source: commit={:?} tag={:?} distance={:?} modified={}",
        mint_lib::built_info::COMMIT_SHA,
        mint_lib::built_info::BASE_TAG,
        mint_lib::built_info::COMMITS_SINCE_TAG,
        mint_lib::built_info::MODIFIED,
    );

    info!("config dir = {}", dirs.config_dir.display());
    info!("cache dir = {}", dirs.cache_dir.display());
    info!("data dir = {}", dirs.data_dir.display());

    let rt = tokio::runtime::Runtime::new().expect("Unable to create Runtime");
    debug!("tokio runtime created");
    let _enter = rt.enter();

    debug!(?args);

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    launcher::register_on_startup(args.action.is_none(), args.appdata.is_some());

    let result: Result<()> = match args.action {
        Some(Action::Integrate(action)) => rt.block_on(async {
            action_integrate(dirs, action).await?;
            Ok(())
        }),
        Some(Action::Profile(action)) => rt.block_on(async {
            action_integrate_profile(dirs, action).await?;
            Ok(())
        }),
        Some(Action::Launch(action)) => {
            gui(dirs, Some(action.args))?;
            Ok(())
        }
        Some(Action::Lint(action)) => rt.block_on(async {
            action_lint(dirs, action).await?;
            Ok(())
        }),
        None => {
            gui(dirs, None)?;
            Ok(())
        }
    };
    result?;

    // The multithreaded Tokio runtime runs GUI tasks on its own workers.
    // Drop it after the GUI returns, so async tasks are cancelled and blocking
    // tasks have completed before restarting.
    drop(_enter);
    drop(rt);
    drop(_guard);

    if let Some(executable) = mint::appdata_location::restart_executable() {
        // Relaunch into the ordinary GUI, not the previous `launch` action.
        // Preserve the explicit appdata argument when restarting for self-update.
        let mut command = std::process::Command::new(executable);
        if let Some(appdata) = args.appdata {
            command.arg("--appdata").arg(appdata);
        }
        let _child = command
            .spawn()
            .with_context(|| format!("Failed to restart {}", executable.display()))?;
    }
    Ok(())
}

#[tracing::instrument(skip(state))]
fn init_provider(
    state: &mut State,
    url: String,
    factory: &ProviderFactory,
) -> Result<(), MintError> {
    info!("initializing provider for {:?}", url);

    let params = state
        .config
        .provider_parameters
        .entry(factory.id.to_owned())
        .or_default();
    for p in factory.parameters {
        if !params.contains_key(p.name) {
            // this blocks but since we're calling it on the main thread it'll be fine
            let value =
                dialoguer::Password::with_theme(&dialoguer::theme::ColorfulTheme::default())
                    .with_prompt(p.description)
                    .interact()
                    .unwrap();
            params.insert(p.id.to_owned(), value);
        }
    }
    Ok(state.store.add_provider(factory, params)?)
}

fn get_pak_path(state: &State, arg: &Option<PathBuf>) -> Result<PathBuf> {
    arg.as_ref()
        .or_else(|| state.config.drg_pak_path.as_ref())
        .cloned()
        .context("Could not find DRG pak file, please specify manually with the --fsd_pak flag")
}

async fn action_integrate(dirs: Dirs, action: ActionIntegrate) -> Result<()> {
    let mut state = State::init(dirs)?;
    let game_pak_path = get_pak_path(&state, &action.fsd_pak)?;
    debug!(?game_pak_path);

    let mod_specs = action
        .mods
        .into_iter()
        .map(ModSpecification::new)
        .collect::<Vec<_>>();

    resolve_unordered_and_integrate_with_provider_init(
        game_pak_path,
        &mut state,
        &mod_specs,
        action.update,
        init_provider,
    )
    .await
    .map_err(|e| anyhow!("{}", e))
}

async fn action_integrate_profile(dirs: Dirs, action: ActionIntegrateProfile) -> Result<()> {
    let mut state = State::init(dirs)?;
    let game_pak_path = get_pak_path(&state, &action.fsd_pak)?;
    debug!(?game_pak_path);

    let mods = state
        .mod_data
        .try_ordered_install_entries(&action.profile)?;
    for warning in state.profile_version_warnings(&action.profile) {
        tracing::warn!("{warning}");
    }

    resolve_selection_and_integrate_with_provider_init(
        game_pak_path,
        &mut state,
        &mods,
        action.update,
        init_provider,
    )
    .await
    .map_err(|e| anyhow!("{}", e))
}

async fn action_lint(dirs: Dirs, action: ActionLint) -> Result<()> {
    let mut state = State::init(dirs)?;
    let game_pak_path = get_pak_path(&state, &action.fsd_pak)?;
    debug!(?game_pak_path);

    state
        .mod_data
        .validate_profile_references(&action.profile)?;
    let mut mods = Vec::new();
    state.mod_data.for_each_mod(&action.profile, |mc| {
        if is_lintable_spec(&mc.spec) {
            mods.push(mc.spec.clone());
        }
    });
    if mods.is_empty() {
        return Err(anyhow!("No lintable mods in this profile"));
    }

    let mod_paths = resolve_ordered_with_provider_init(&mut state, &mods, init_provider).await?;

    let report = tokio::task::spawn_blocking(move || {
        run_lints(
            &BTreeSet::from([
                LintId::ARCHIVE_WITH_ONLY_NON_PAK_FILES,
                LintId::ASSET_REGISTRY_BIN,
                LintId::CONFLICTING,
                LintId::EMPTY_ARCHIVE,
                LintId::OUTDATED_PAK_VERSION,
                LintId::SHADER_FILES,
                LintId::ARCHIVE_WITH_MULTIPLE_PAKS,
                LintId::NON_ASSET_FILES,
                LintId::SPLIT_ASSET_PAIRS,
            ]),
            mods.into_iter().zip(mod_paths).collect(),
            Some(game_pak_path),
        )
    })
    .await??;
    println!("{report:#?}");
    Ok(())
}
