use crate::provider_accounts::{ProviderAccounts, UserHomes, host::ProviderAccountHost};
use std::path::Path;

use crate::{
    daemon_bootstrap::{self, Args},
    runtime_facade::RuntimeFacade,
    standalone_authority_composition::StandaloneAuthorityRuntime,
    standalone_mcp_config::StandaloneMcpConfig,
};

pub(super) struct StandaloneMcpSettings {
    pub(super) config: Option<StandaloneMcpConfig>,
    pub(super) server_names: Vec<String>,
}

pub(super) fn mcp_settings(
    args: &Args,
    data_dir: &Path,
) -> Result<StandaloneMcpSettings, Box<dyn std::error::Error>> {
    let config = args
        .mcp_config
        .as_deref()
        .map(StandaloneMcpConfig::load)
        .transpose()?;
    let config = match config {
        Some(config) => Some(config.with_internal_servers(data_dir)?),
        None => Some(StandaloneMcpConfig::internal_only(data_dir)?),
    };
    if let Some(config) = &config {
        config.follow_source(std::time::Duration::from_secs(1));
    }
    let server_names = config
        .as_ref()
        .map(StandaloneMcpConfig::server_names)
        .transpose()?
        .unwrap_or_default();
    Ok(StandaloneMcpSettings {
        config,
        server_names,
    })
}

pub(super) fn provider_accounts(
    state: &crate::runtime_facade::DaemonCompositionState,
    data_dir: &std::path::Path,
) -> ProviderAccounts {
    ProviderAccounts::new(state.ledger().clone(), data_dir, UserHomes::detect())
}

pub(super) fn provider_auth(
    accounts: ProviderAccounts,
    executables: crate::provider_executables::ProviderExecutables,
    authority: &crate::standalone_authority_composition::StandaloneAuthorityRuntime,
) -> (
    std::sync::Arc<dyn crate::provider_auth_api::ProviderAuthPort>,
    std::sync::Arc<ProviderAccountHost>,
) {
    let auth = crate::provider_auth_api::StandaloneProviderAuthPort::new(executables)
        .with_lifecycle_control(authority.lifecycle_control());
    let ingress = authority.prompt_ingress();
    let host = ProviderAccountHost::new(accounts, auth.clone(), move || {
        let request = crate::provider_warm_pool::WarmPoolRequest {
            now: std::time::Instant::now(),
            target: None,
        };
        if let Err(error) = ingress.tend_warm_pool(None, &request) {
            eprintln!("idle provider processes were not stopped: {error}");
        }
    });
    (std::sync::Arc::new(auth), std::sync::Arc::new(host))
}

pub(super) async fn serve_until_stopped(
    authority: StandaloneAuthorityRuntime,
    runtime: RuntimeFacade,
    args: &Args,
    data_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let driven = authority.clone();
    let mut cadence = tokio::spawn(async move { driven.run_cadence().await });
    let served = Box::pin(serve(&mut cadence, &authority, runtime, args, data_dir)).await;
    let stopped = authority.stop_writing().await;
    cadence.abort();
    served.and(stopped.map_err(Into::into))
}

async fn serve(
    cadence: &mut tokio::task::JoinHandle<Result<(), String>>,
    authority: &StandaloneAuthorityRuntime,
    runtime: RuntimeFacade,
    args: &Args,
    data_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    tokio::select! {
        result = &mut *cadence => return lifecycle_stopped(result),
        ready = authority.wait_until_ready() => ready?,
        () = daemon_bootstrap::terminated() => return Ok(()),
    }
    tokio::spawn(
        runtime
            .clone()
            .run_linked_wakes(authority.lifecycle_control()),
    );
    if let Some(accounts) = crate::api::RuntimeApi::provider_accounts_port(&runtime) {
        tokio::task::spawn_blocking(move || accounts.finish_removals());
    }
    let serve = daemon_bootstrap::serve_ordinary(runtime, args, data_dir);
    tokio::pin!(serve);
    let control = authority.lifecycle_control();
    tokio::select! {
        result = cadence => {
            if control.is_quiesced() {
                let stopped = result.map_err(|_| "standalone provider lifecycle task failed");
                tokio::select! {
                    () = control.quiesce_acknowledged() => {
                        stopped??;
                        Ok(())
                    },
                    result = &mut serve => result,
                    () = daemon_bootstrap::terminated() => Ok(()),
                }
            } else {
                lifecycle_stopped(result)
            }
        },
        result = &mut serve => result,
        () = daemon_bootstrap::terminated() => Ok(()),
    }
}

pub(super) fn published_authority(
    args: &Args,
    release: Option<&crate::standalone_authority_release::StandaloneAuthorityRelease>,
) -> Option<crate::standalone_authority_release::published::PublishedProviderAuthority> {
    let release = release.filter(|_| args.standalone_authority_release.is_none())?;
    Some(
        crate::standalone_authority_release::published::PublishedProviderAuthority::new(
            release.clone(),
            crate::standalone_authority_release::published::PUBLISHED_AUTHORITY_URL,
        ),
    )
}

fn lifecycle_stopped(
    result: Result<Result<(), String>, tokio::task::JoinError>,
) -> Result<(), Box<dyn std::error::Error>> {
    result.map_err(|_| "standalone provider lifecycle task failed")??;
    Err("standalone provider lifecycle stopped unexpectedly".into())
}
