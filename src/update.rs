//! Updates of an installed app (Windows, Linux, macOS): the installers are made with Velopack, and
//! so are the updates. Each GitHub release carries the packages and one feed per platform
//! (`releases.<channel>.json`); an installed app looks there once at start, downloads a newer
//! version in the background, and Velopack puts it in place the next time the app starts.
//!
//! An app that was not installed (the plain executable, `cargo run`) has nothing to update and
//! looks for nothing. The browser game is always the deployed one.

// No logger in this app: what the updater does goes to stderr (seen when started from a console).
macro_rules! info { ($($t:tt)*) => { eprintln!($($t)*) } }
macro_rules! warn { ($($t:tt)*) => { eprintln!($($t)*) } }
macro_rules! debug { ($($t:tt)*) => { if cfg!(debug_assertions) { eprintln!($($t)*) } } }
use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateManager, VelopackApp};

const REPOSITORY: &str = "https://github.com/jokogames/direct-cast";

/// Velopack's own moments, before anything else: when the installer, the updater or the
/// uninstaller runs the app with its own arguments, it does what they ask and exits; on a normal
/// start it puts in place an update downloaded the time before. First thing `main` does.
pub fn on_launch() {
    VelopackApp::build().run();
}

/// Looks for a newer version once, off the main thread.
pub fn look_in_background() {
    let spawned = std::thread::Builder::new()
        .name("update".into())
        .spawn(look);
    if let Err(error) = spawned {
        warn!("could not start looking for an update: {error}");
    }
}

fn look() {
    let manager = match UpdateManager::new(GithubSource::new(REPOSITORY, None, false), None, None) {
        Ok(manager) => manager,
        // Not installed: nothing to update.
        Err(error) => {
            debug!("not looking for updates: {error}");
            return;
        }
    };
    let update = match manager.check_for_updates() {
        Ok(UpdateCheck::UpdateAvailable(update)) => update,
        Ok(_) => {
            info!("up to date ({})", manager.get_current_version_as_string());
            return;
        }
        Err(error) => {
            warn!("could not look for an update: {error}");
            return;
        }
    };
    let version = update.TargetFullRelease.Version.clone();
    if let Err(error) = manager.download_updates(&update, None) {
        warn!("could not download version {version}: {error}");
        return;
    }
    info!("version {version} is ready for the next start");
}
