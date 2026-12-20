pub(crate) mod console;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod http;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod install;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod resolve;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
pub(crate) mod wasm;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(crate) use console::{
    RegistryCommandOutcome, apply_plugins_peer_uploads_args, apply_plugins_registry_args,
};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use http::{SsrfSafeResolver, read_bounded_bytes};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use mandrake_common::plugin_fetch_io::FetchUrlPolicy as FetchSecurityPolicy;
use mandrake_common::plugin_registry::DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES;
use mandrake_session::plugin_fetch::{
    MissingPluginSpec, PluginFetchConfirmItem, PluginFetchEvent, PluginFetchSource,
};

#[derive(Clone, Debug)]
pub(crate) enum PeerQueryTarget {
    #[cfg(not(target_arch = "wasm32"))]
    Socket(std::net::SocketAddr),
    #[cfg(not(target_arch = "wasm32"))]
    HostPort {
        host: String,
        port: u16,
        allow_private: bool,
    },
}

#[derive(Default)]
pub(crate) struct PluginFetchController {
    cancel: Option<Arc<AtomicBool>>,
    rx: Option<Receiver<PluginFetchEvent>>,
    refresh_rx: Option<Receiver<Result<String, String>>>,
}

impl PluginFetchController {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn cancel(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::SeqCst);
        }
        self.rx = None;
    }

    pub(crate) fn start_resolve(
        &mut self,
        args: &crate::args::Args,
        source: PluginFetchSource,
        explicit: bool,
        plugins: Vec<MissingPluginSpec>,
        peer_target: Option<PeerQueryTarget>,
    ) {
        self.cancel();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        #[cfg(target_arch = "wasm32")]
        let worker_cancel = cancel.clone();
        self.cancel = Some(cancel);
        self.rx = Some(rx);

        #[cfg(target_arch = "wasm32")]
        {
            let _ = peer_target;
            let download_cap = crate::settings::download_settings()
                .max_bytes
                .clamp(1024 * 1024, DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES);
            wasm::spawn_wasm_resolve(
                args,
                source,
                explicit,
                plugins,
                download_cap,
                worker_cancel,
                tx,
            );
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let registry_url = args.plugins_settings.registry_url.clone();
            let allowed_hosts = args.plugins_settings.allowed_hosts.clone();
            let conf_path = args.conf.clone();
            let cache_path =
                crate::settings::plugin_registry_cache_path(conf_path.as_deref(), &registry_url);
            let sidecar_path = crate::settings::plugin_registry_sidecar_path(conf_path.as_deref());
            let download_cap = crate::settings::download_settings()
                .max_bytes
                .clamp(1024 * 1024, DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES);
            std::thread::spawn(move || {
                let policy = FetchSecurityPolicy::production(allowed_hosts);
                let event = match resolve::resolve_missing_plugins_with_peer_and_policy(
                    peer_target.as_ref(),
                    &registry_url,
                    cache_path.as_deref(),
                    sidecar_path.as_deref(),
                    &plugins,
                    download_cap,
                    &policy,
                ) {
                    Ok(outcome) => PluginFetchEvent::Resolved {
                        source,
                        explicit,
                        items: outcome.items,
                        unavailable: outcome.unavailable,
                        error: outcome.error,
                    },
                    Err(err) => PluginFetchEvent::Resolved {
                        source,
                        explicit,
                        items: Vec::new(),
                        unavailable: plugins
                            .iter()
                            .map(MissingPluginSpec::display_name)
                            .collect(),
                        error: Some(err),
                    },
                };
                let _ = tx.send(event);
            });
        }
    }

    pub(crate) fn start_download(
        &mut self,
        args: &crate::args::Args,
        game_dir: &Path,
        source: PluginFetchSource,
        items: Vec<PluginFetchConfirmItem>,
    ) {
        self.cancel();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        self.cancel = Some(cancel);
        self.rx = Some(rx);

        #[cfg(target_arch = "wasm32")]
        {
            let _ = args;
            let download_cap = crate::settings::download_settings()
                .max_bytes
                .clamp(1024 * 1024, DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES);
            wasm::spawn_wasm_download(game_dir, source, items, download_cap, worker_cancel, tx);
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let game_dir = game_dir.to_path_buf();
            let allowed_hosts = args.plugins_settings.allowed_hosts.clone();
            let download_cap = crate::settings::download_settings()
                .max_bytes
                .clamp(1024 * 1024, DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES);
            std::thread::spawn(move || {
                let policy = FetchSecurityPolicy::production(allowed_hosts);
                let mut installed_names = Vec::new();
                let total_all: u64 = items
                    .iter()
                    .fold(0u64, |acc, i| acc.saturating_add(i.size_bytes));
                let mut completed_bytes = 0u64;
                let mut result_err = None;

                for item in &items {
                    if worker_cancel.load(Ordering::SeqCst) {
                        result_err = Some("cancelled".to_owned());
                        break;
                    }
                    let item_name = item.plugin_name.clone();
                    let mut report = |done: u64, total: u64| {
                        let _ = tx.send(PluginFetchEvent::Progress {
                            plugin_name: item_name.clone(),
                            done_bytes: completed_bytes.saturating_add(done),
                            total_bytes: total_all.max(completed_bytes.saturating_add(total)),
                        });
                    };
                    match install::download_and_install_item_with_policy(
                        &game_dir,
                        item,
                        download_cap,
                        &policy,
                        &worker_cancel,
                        &mut report,
                    ) {
                        Ok(installed) => {
                            completed_bytes = completed_bytes.saturating_add(item.size_bytes);
                            for entry in installed {
                                installed_names.push(entry.verified.plugin_name);
                            }
                        }
                        Err(err) => {
                            result_err = Some(err);
                            break;
                        }
                    }
                }
                let _ = tx.send(PluginFetchEvent::Done {
                    source,
                    installed_plugins: installed_names,
                    error: result_err,
                });
            });
        }
    }

    pub(crate) fn poll(&mut self) -> Vec<PluginFetchEvent> {
        let mut events = Vec::new();
        let Some(rx) = &self.rx else {
            return events;
        };
        let mut clear = false;
        loop {
            match rx.try_recv() {
                Ok(ev) => {
                    if matches!(
                        ev,
                        PluginFetchEvent::Resolved { .. } | PluginFetchEvent::Done { .. }
                    ) {
                        clear = true;
                    }
                    events.push(ev);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    clear = true;
                    break;
                }
            }
        }
        if clear {
            self.rx = None;
            self.cancel = None;
        }
        events
    }

    pub(crate) fn start_registry_refresh(&mut self, args: &crate::args::Args) {
        let (tx, rx) = mpsc::channel();
        self.refresh_rx = Some(rx);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = args;
            let _ = tx.send(Err(
                "Plugin registry refresh is only available on desktop platforms.".to_owned(),
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let registry_url = args.plugins_settings.registry_url.clone();
            let allowed_hosts = args.plugins_settings.allowed_hosts.clone();
            let conf_path = args.conf.clone();
            std::thread::spawn(move || {
                let policy = FetchSecurityPolicy::production(allowed_hosts);
                let res = http::refresh_registry_manifest_blocking(
                    &registry_url,
                    conf_path.as_deref(),
                    &policy,
                );
                let _ = tx.send(res);
            });
        }
    }

    pub(crate) fn poll_registry_refresh(&mut self) -> Option<Result<String, String>> {
        let rx = self.refresh_rx.as_ref()?;
        match rx.try_recv() {
            Ok(res) => {
                self.refresh_rx = None;
                Some(res)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.refresh_rx = None;
                Some(Err("registry refresh worker terminated".to_owned()))
            }
        }
    }
}
