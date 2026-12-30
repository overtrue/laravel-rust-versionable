//! Container integration for SQLite-backed version histories.
use laravel::{
    config::{Config, Env, Section},
    container::Registrar,
    foundation::ServiceProvider,
};
pub use overtrue_versionable::*;

#[derive(Clone, Section)]
pub struct VersionableConfig {
    #[env("VERSIONABLE_DATABASE", default = "versions.sqlite")]
    pub database: String,
    #[env("VERSIONABLE_KEEP", default = 0)]
    pub keep: usize,
    #[env("VERSIONABLE_STRATEGY", default = "diff")]
    pub strategy: String,
    #[env("VERSIONABLE_ONLY", separator = ",")]
    pub only: Vec<String>,
    #[env("VERSIONABLE_EXCEPT", separator = ",")]
    pub except: Vec<String>,
}

pub struct OvertrueVersionableServiceProvider;

impl ServiceProvider for OvertrueVersionableServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }
    fn register(&self, app: &mut Registrar) {
        app.singleton(async |app| {
            let config = app.config();
            let settings = config.section::<VersionableConfig>();
            if settings.database.trim().is_empty() {
                return Err(Error::InvalidKey.into());
            }
            let strategy = match settings.strategy.as_str() {
                "diff" => Strategy::Diff,
                "snapshot" => Strategy::Snapshot,
                _ => return Err(laravel::Error::msg("invalid VERSIONABLE_STRATEGY")),
            };
            let policy = Policy {
                strategy,
                keep: settings.keep,
                only: settings.only.iter().map(|v| v.trim().to_owned()).collect(),
                except: settings
                    .except
                    .iter()
                    .map(|v| v.trim().to_owned())
                    .collect(),
            };
            let path = if settings.database == ":memory:" {
                settings.database.clone().into()
            } else {
                config.app.storage_path(&settings.database)
            };
            Ok(VersionStore::open(path).await?.with_policy(policy))
        });
    }
}
