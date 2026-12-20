use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_common::plugin_fetch_io::{
    FetchUrlPolicy, HttpResponseHead, StagingPartFile, fetch_manifest_with_sidecar_and_cache,
    http_get_with_validated_redirects, plugin_registry_cache_path_in_dir, read_bounded_stream,
    read_cached_manifest_if_fresh, resolve_plugin_registry_sidecar, stream_to_staging_file,
};
use mandrake_common::plugin_registry::{
    DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES, MAX_REGISTRY_MANIFEST_BYTES, PluginRegistryEntry,
    PluginRegistryManifest, is_protected_stock_archive_name, target_filename_for_entry,
    validate_resolved_addrs,
};
use mandrake_conf::plugin_settings::{
    PluginsSettings, parse_plugin_registry_manifest, read_plugins_settings_file,
    write_plugins_settings_file,
};
use mandrake_tag::plugin_catalog::{
    Myth2PluginInfo, VerifiedPluginInstall, install_staged_myth2_download,
};

use super::widgets::pill_badge;
use super::{PluginsTabNotice, PluginsTabState};
use crate::format_bytes;
use crate::theme::LauncherPalette;

const EMPTY_LAUNCHER_REGISTRY_ERR: &str =
    "Enter a curated plugin registry URL or place plugin-registry.toml in your config folder.";

#[derive(Debug)]
struct SsrfSafeResolver {
    inner: ureq::unversioned::resolver::DefaultResolver,
    allow_loopback: bool,
}

impl ureq::unversioned::resolver::Resolver for SsrfSafeResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        let slice: Vec<std::net::SocketAddr> = addrs.iter().copied().collect();
        if let Err(reason) = validate_resolved_addrs(&slice, self.allow_loopback) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                reason,
            )));
        }
        Ok(addrs)
    }
}

fn build_agent(policy: &FetchUrlPolicy, body_timeout_secs: u64) -> ureq::Agent {
    let allow_insecure = policy.allow_insecure_loopback_http;
    let config = ureq::Agent::config_builder()
        .https_only(!allow_insecure)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(body_timeout_secs)))
        .user_agent("mandrake-launcher-plugin-fetch")
        .build();
    let resolver = SsrfSafeResolver {
        inner: ureq::unversioned::resolver::DefaultResolver::default(),
        allow_loopback: allow_insecure,
    };
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        resolver,
    )
}

fn http_get_with_redirects(
    agent: &ureq::Agent,
    initial_url: &str,
    policy: &FetchUrlPolicy,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let (_final_url, _head, resp) =
        http_get_with_validated_redirects(initial_url, policy, |url| {
            let resp = agent
                .get(url)
                .call()
                .map_err(|e| format!("HTTP request failed for {url}: {e}"))?;
            let head = HttpResponseHead {
                status: resp.status().as_u16(),
                location: resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
                content_length: resp
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok()),
            };
            Ok((head, resp))
        })?;
    Ok(resp)
}

fn is_rejected_patch_or_stock_name(name: &str) -> bool {
    let trimmed = name.trim();
    is_protected_stock_archive_name(trimmed)
        || mandrake_tag::tag_files::REQUIRED_PATCHES
            .iter()
            .any(|p| p.eq_ignore_ascii_case(trimmed))
}

fn validate_entry_before_download(
    entry: &PluginRegistryEntry,
    max_bytes: u64,
    policy: &FetchUrlPolicy,
) -> Result<Option<String>, String> {
    policy.validate_url(&entry.url)?;
    if entry.size_bytes > max_bytes {
        return Err(format!(
            "{}: declared size {} exceeds cap {}",
            entry.name,
            format_bytes(entry.size_bytes),
            format_bytes(max_bytes)
        ));
    }
    let target_opt = target_filename_for_entry(entry).map_err(|e| e.to_string())?;
    if is_rejected_patch_or_stock_name(&entry.name) {
        return Err(format!(
            "refused protected stock or patch archive `{}`",
            entry.name
        ));
    }
    if let Some(target) = &target_opt
        && is_rejected_patch_or_stock_name(target)
    {
        return Err(format!(
            "refused protected stock or patch archive `{target}`"
        ));
    }
    Ok(target_opt)
}

pub(super) fn fetch_registry_manifest_with_policy(
    registry_url: &str,
    config_dir: Option<&Path>,
    policy: &FetchUrlPolicy,
    force_refresh: bool,
) -> Result<PluginRegistryManifest, String> {
    let trimmed = registry_url.trim();
    let cache_path = config_dir
        .filter(|_| !trimmed.is_empty())
        .map(|dir| plugin_registry_cache_path_in_dir(dir, trimmed));
    let sidecar_path = config_dir.map(resolve_plugin_registry_sidecar);
    fetch_manifest_with_sidecar_and_cache(
        trimmed,
        cache_path.as_deref(),
        sidecar_path.as_deref(),
        policy,
        force_refresh,
        EMPTY_LAUNCHER_REGISTRY_ERR,
        parse_plugin_registry_manifest,
        |url| {
            let agent = build_agent(policy, 20);
            let mut resp = http_get_with_redirects(&agent, url, policy)?;
            let content_length = resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            let mut reader = resp.body_mut().as_reader();
            read_bounded_stream(
                &mut reader,
                content_length,
                MAX_REGISTRY_MANIFEST_BYTES as u64,
                None,
            )
        },
    )
}

pub(super) fn download_and_install_entry_with_policy(
    game_dir: &Path,
    entry: &PluginRegistryEntry,
    max_bytes: u64,
    policy: &FetchUrlPolicy,
    cancel: Option<&AtomicBool>,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<VerifiedPluginInstall>, String> {
    let target_opt = validate_entry_before_download(entry, max_bytes, policy)?;
    let plugins_dir = game_dir.join("plugins");
    let (part_guard, part_file) = StagingPartFile::create(&plugins_dir, "launcher-fetch")?;

    let agent = build_agent(policy, 300);
    let mut resp = http_get_with_redirects(&agent, &entry.url, policy)?;
    let content_len = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let mut reader = resp.body_mut().as_reader();
    stream_to_staging_file(
        &mut reader,
        part_file,
        &entry.name,
        content_len,
        entry.size_bytes,
        max_bytes,
        cancel,
        on_progress,
    )?;

    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Err("cancelled".to_owned());
    }

    let expected_checksum = (entry.checksum != 0).then_some(entry.checksum);
    let target_filename = target_opt.as_deref().unwrap_or("");
    let (installed, _) = install_staged_myth2_download(
        part_guard.path(),
        &plugins_dir,
        entry.archive_kind,
        &entry.sha256,
        expected_checksum,
        target_filename,
        max_bytes,
    )?;
    Ok(installed)
}

pub(super) enum RegistryInstallEvent {
    Progress { done: u64, total: u64 },
    Done(Result<Vec<VerifiedPluginInstall>, String>),
}

pub(super) struct PluginRegistryUiState {
    pub(super) settings: PluginsSettings,
    pub(super) registry_url_input: String,
    pub(super) manifest: Option<PluginRegistryManifest>,
    pub(super) expanded: bool,
    pub(super) fetch_rx: Option<Receiver<Result<PluginRegistryManifest, String>>>,
    pub(super) download_rx: Option<Receiver<RegistryInstallEvent>>,
    pub(super) download_cancel: Option<Arc<AtomicBool>>,
    pub(super) downloading_name: Option<String>,
    pub(super) progress_bytes: (u64, u64),
}

impl PluginRegistryUiState {
    pub(super) fn load(config_dir: &Path) -> Self {
        let settings = read_plugins_settings_file(&config_dir.join("mandrake.toml"));
        let url_input = settings.registry_url.clone();
        let initial_manifest = if settings.registry_url.trim().is_empty() {
            let sidecar = resolve_plugin_registry_sidecar(config_dir);
            sidecar
                .is_file()
                .then(|| fs::read(&sidecar).ok())
                .flatten()
                .and_then(|bytes| parse_plugin_registry_manifest(&bytes).ok())
        } else {
            let cache = plugin_registry_cache_path_in_dir(config_dir, &settings.registry_url);
            read_cached_manifest_if_fresh(&cache, parse_plugin_registry_manifest)
        };
        Self {
            settings,
            registry_url_input: url_input,
            manifest: initial_manifest,
            expanded: false,
            fetch_rx: None,
            download_rx: None,
            download_cancel: None,
            downloading_name: None,
            progress_bytes: (0, 0),
        }
    }

    pub(super) fn save(&self, config_dir: &Path, notice: &mut PluginsTabNotice) {
        let path = config_dir.join("mandrake.toml");
        if let Err(err) = write_plugins_settings_file(&path, &self.settings) {
            notice.error = Some(format!(
                "Failed to update [plugins] in mandrake.toml: {err}"
            ));
        }
    }

    pub(super) fn reload_settings(&mut self, config_dir: &Path) {
        let settings = read_plugins_settings_file(&config_dir.join("mandrake.toml"));
        let url_changed = self.settings.registry_url != settings.registry_url;
        self.registry_url_input = settings.registry_url.clone();
        self.settings = settings;
        if url_changed || self.manifest.is_none() {
            self.manifest = if self.settings.registry_url.trim().is_empty() {
                let sidecar = resolve_plugin_registry_sidecar(config_dir);
                sidecar
                    .is_file()
                    .then(|| fs::read(&sidecar).ok())
                    .flatten()
                    .and_then(|bytes| parse_plugin_registry_manifest(&bytes).ok())
            } else {
                let cache =
                    plugin_registry_cache_path_in_dir(config_dir, &self.settings.registry_url);
                read_cached_manifest_if_fresh(&cache, parse_plugin_registry_manifest)
            };
        }
    }

    pub(super) fn start_manifest_fetch(
        &mut self,
        config_dir: &Path,
        force_refresh: bool,
        ctx: Option<&egui::Context>,
        notice: &mut PluginsTabNotice,
    ) {
        let url = self.registry_url_input.trim().to_owned();
        let sidecar = resolve_plugin_registry_sidecar(config_dir);
        if url.is_empty() && !sidecar.is_file() {
            notice.error = Some(EMPTY_LAUNCHER_REGISTRY_ERR.to_owned());
            return;
        }
        let policy = FetchUrlPolicy::production(self.settings.allowed_hosts.clone());
        if !url.is_empty()
            && let Err(err) = policy.validate_url(&url)
        {
            notice.error = Some(err);
            return;
        }
        self.settings.registry_url = url.clone();
        let cfg_dir = config_dir.to_path_buf();
        let (tx, rx) = mpsc::channel();
        self.fetch_rx = Some(rx);
        let repaint = ctx.cloned();
        std::thread::spawn(move || {
            let res =
                fetch_registry_manifest_with_policy(&url, Some(&cfg_dir), &policy, force_refresh);
            let _ = tx.send(res);
            if let Some(c) = repaint {
                c.request_repaint();
            }
        });
    }

    pub(super) fn start_entry_install(
        &mut self,
        game_dir: &Path,
        entry: PluginRegistryEntry,
        ctx: Option<&egui::Context>,
        notice: &mut PluginsTabNotice,
    ) {
        if self.download_rx.is_some() {
            return;
        }
        let policy = FetchUrlPolicy::production(self.settings.allowed_hosts.clone());
        if let Err(err) =
            validate_entry_before_download(&entry, DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES, &policy)
        {
            notice.error = Some(err);
            return;
        }
        self.downloading_name = Some(entry.name.clone());
        self.progress_bytes = (0, entry.size_bytes);
        let cancel = Arc::new(AtomicBool::new(false));
        self.download_cancel = Some(Arc::clone(&cancel));
        let (tx, rx) = mpsc::channel();
        self.download_rx = Some(rx);
        let dir = game_dir.to_path_buf();
        let repaint = ctx.cloned();
        std::thread::spawn(move || {
            let mut progress = |done: u64, total: u64| {
                let _ = tx.send(RegistryInstallEvent::Progress { done, total });
                if let Some(c) = &repaint {
                    c.request_repaint();
                }
            };
            let res = download_and_install_entry_with_policy(
                &dir,
                &entry,
                DEFAULT_PLUGIN_MAX_DOWNLOAD_BYTES,
                &policy,
                Some(cancel.as_ref()),
                &mut progress,
            );
            let _ = tx.send(RegistryInstallEvent::Done(res));
            if let Some(c) = &repaint {
                c.request_repaint();
            }
        });
    }

    pub(super) fn cancel_download(&mut self, notice: &mut PluginsTabNotice) {
        if let Some(cancel) = self.download_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        if self.download_rx.take().is_some() {
            self.downloading_name = None;
            self.progress_bytes = (0, 0);
            notice.status = Some("Cancelled plugin download.".to_owned());
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context, notice: &mut PluginsTabNotice) -> bool {
        let mut catalog_changed = false;
        if let Some(rx) = &self.fetch_rx {
            match rx.try_recv() {
                Ok(Ok(manifest)) => {
                    self.fetch_rx = None;
                    let count = manifest.entries.len();
                    self.manifest = Some(manifest);
                    self.expanded = true;
                    notice.status = Some(format!("Loaded plugin registry ({count} entries)."));
                }
                Ok(Err(err)) => {
                    self.fetch_rx = None;
                    notice.error = Some(err);
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.fetch_rx = None;
                    notice.error = Some("Registry fetch worker stopped unexpectedly.".to_owned());
                }
            }
        }

        if let Some(rx) = &self.download_rx {
            loop {
                match rx.try_recv() {
                    Ok(RegistryInstallEvent::Progress { done, total }) => {
                        self.progress_bytes = (done, total);
                    }
                    Ok(RegistryInstallEvent::Done(Ok(installed))) => {
                        self.download_rx = None;
                        self.download_cancel = None;
                        self.downloading_name = None;
                        self.progress_bytes = (0, 0);
                        catalog_changed = true;
                        notice.catalog_changed = true;
                        let n = installed.len();
                        notice.status = Some(if n == 1 {
                            format!(
                                "Installed `{}` into plugins/.",
                                installed[0].verified.plugin_name
                            )
                        } else {
                            format!("Installed {n} plugins into plugins/.")
                        });
                        break;
                    }
                    Ok(RegistryInstallEvent::Done(Err(err))) => {
                        self.download_rx = None;
                        self.download_cancel = None;
                        self.downloading_name = None;
                        self.progress_bytes = (0, 0);
                        if err == "cancelled" {
                            notice.status = Some("Cancelled plugin download.".to_owned());
                        } else {
                            notice.error = Some(err);
                        }
                        break;
                    }
                    Err(TryRecvError::Empty) => {
                        ctx.request_repaint();
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.download_rx = None;
                        self.download_cancel = None;
                        self.downloading_name = None;
                        self.progress_bytes = (0, 0);
                        notice.error =
                            Some("Plugin download worker stopped unexpectedly.".to_owned());
                        break;
                    }
                }
            }
        }
        catalog_changed
    }
}

impl PluginsTabState {
    pub(super) fn render_myth2_registry_panel(
        &mut self,
        ui: &mut egui::Ui,
        config_dir: &Path,
        m2_dir: Option<&Path>,
        plugins: &[Myth2PluginInfo],
        notice: &mut PluginsTabNotice,
    ) {
        let palette = LauncherPalette::for_ui(ui);
        let search_query = self.search.trim().to_ascii_lowercase();

        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::symmetric(12, 8))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut cancel_clicked = false;
                ui.horizontal_wrapped(|ui| {
                    let mut auto_fetch = self.registry.settings.auto_fetch;
                    if ui
                        .checkbox(
                            &mut auto_fetch,
                            "Auto-fetch missing plugins (with confirmation)",
                        )
                        .on_hover_text(
                            "When enabled ([plugins] auto_fetch = true), Myth II prompts to fetch missing plugins for saved films and multiplayer games.",
                        )
                        .changed()
                    {
                        self.registry.settings.auto_fetch = auto_fetch;
                        self.registry.save(config_dir, notice);
                        if notice.error.is_none() {
                            notice.status = Some(format!(
                                "Updated [plugins] auto_fetch = {} in mandrake.toml.",
                                auto_fetch
                            ));
                        }
                    }

                    ui.separator();

                    let mut peer_uploads = self.registry.settings.allow_peer_uploads;
                    if ui
                        .checkbox(&mut peer_uploads, "Share lobby plugins with peers")
                        .on_hover_text(
                            "When enabled ([plugins] allow_peer_uploads = true), hosting a Myth II multiplayer game allows joining Mandrake peers to download active third-party lobby plugins directly from you.",
                        )
                        .changed()
                    {
                        self.registry.settings.allow_peer_uploads = peer_uploads;
                        self.registry.save(config_dir, notice);
                        if notice.error.is_none() {
                            notice.status = Some(format!(
                                "Updated [plugins] allow_peer_uploads = {} in mandrake.toml.",
                                peer_uploads
                            ));
                        }
                    }

                    ui.separator();

                    let toggle_label = if self.registry.expanded {
                        "Hide Registry Browser"
                    } else {
                        "Browse Registry..."
                    };
                    if ui.button(toggle_label).clicked() {
                        self.registry.expanded = !self.registry.expanded;
                    }

                    if let Some(name) = &self.registry.downloading_name {
                        let (done, total) = self.registry.progress_bytes;
                        ui.spinner();
                        let label = if total > 0 {
                            format!(
                                "Downloading {name} ({}/{})",
                                format_bytes(done),
                                format_bytes(total)
                            )
                        } else {
                            format!("Downloading {name} ({})", format_bytes(done))
                        };
                        ui.label(RichText::new(label).small().color(palette.accent_text));
                        if ui.small_button("Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    }
                });
                if cancel_clicked {
                    self.registry.cancel_download(notice);
                }

                if self.registry.expanded {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Registry URL:")
                                .small()
                                .strong()
                                .color(palette.secondary_text),
                        );
                        let resp = ui.add_sized(
                            Vec2::new((ui.available_width() - 210.0).max(180.0), 22.0),
                            egui::TextEdit::singleline(&mut self.registry.registry_url_input)
                                .hint_text(
                                    "https://.../registry.json (or empty for plugin-registry.toml)",
                                ),
                        );
                        let enter_save =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.button("Save").clicked() || enter_save {
                            let url = self.registry.registry_url_input.trim().to_owned();
                            if !url.is_empty()
                                && let Err(err) = FetchUrlPolicy::production(
                                    self.registry.settings.allowed_hosts.clone(),
                                )
                                .validate_url(&url)
                            {
                                notice.error = Some(err);
                            } else {
                                self.registry.settings.registry_url = url;
                                self.registry.save(config_dir, notice);
                                if notice.error.is_none() {
                                    notice.status = Some(
                                        "Saved [plugins] registry_url in mandrake.toml.".to_owned(),
                                    );
                                }
                            }
                        }

                        let busy = self.registry.fetch_rx.is_some();
                        if ui
                            .add_enabled(!busy, egui::Button::new("Fetch"))
                            .clicked()
                        {
                            self.registry.save(config_dir, notice);
                            let ctx = ui.ctx().clone();
                            self.registry
                                .start_manifest_fetch(config_dir, true, Some(&ctx), notice);
                        }
                        if busy {
                            ui.spinner();
                        }
                    });

                    ui.label(
                        RichText::new(format!(
                            "Allowed HTTPS hosts: {}",
                            self.registry.settings.allowed_hosts.join(", ")
                        ))
                        .small()
                        .color(palette.muted_text),
                    );

                    if let Some(manifest) = &self.registry.manifest {
                        let matching: Vec<PluginRegistryEntry> = manifest
                            .entries
                            .iter()
                            .filter(|e| {
                                search_query.is_empty()
                                    || e.name.to_ascii_lowercase().contains(&search_query)
                                    || e.description
                                        .as_deref()
                                        .is_some_and(|d| d.to_ascii_lowercase().contains(&search_query))
                            })
                            .cloned()
                            .collect();
                        ui.add_space(4.0);
                        if matching.is_empty() {
                            ui.label(
                                RichText::new("No curated registry entries match the current search.")
                                    .italics()
                                    .small()
                                    .color(palette.muted_text),
                            );
                        } else {
                            let mut install_req: Option<PluginRegistryEntry> = None;
                            egui::ScrollArea::vertical()
                                .id_salt("myth2_registry_entries")
                                .max_height(150.0)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for entry in matching {
                                        let installed_exact = plugins.iter().any(|p| {
                                            p.checksum == entry.checksum
                                                || p.plugin_name.eq_ignore_ascii_case(&entry.name)
                                        });
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&entry.name)
                                                    .strong()
                                                    .small()
                                                    .color(palette.body_text),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "0x{:08x}  ({})",
                                                    entry.checksum,
                                                    format_bytes(entry.size_bytes)
                                                ))
                                                .small()
                                                .color(palette.muted_text),
                                            );
                                            if installed_exact {
                                                pill_badge(
                                                    ui,
                                                    "Installed",
                                                    palette.selected_badge_bg,
                                                    palette.selected_badge_border,
                                                    palette.selected_badge_text,
                                                );
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let can_install = m2_dir.is_some()
                                                        && self.registry.download_rx.is_none();
                                                    let btn_label = if installed_exact {
                                                        "Reinstall"
                                                    } else {
                                                        "Install"
                                                    };
                                                    if ui
                                                        .add_enabled(
                                                            can_install,
                                                            egui::Button::new(btn_label).small(),
                                                        )
                                                        .clicked()
                                                    {
                                                        install_req = Some(entry.clone());
                                                    }
                                                },
                                            );
                                        });
                                    }
                                });
                            if let (Some(entry), Some(dir)) = (install_req, m2_dir) {
                                let ctx = ui.ctx().clone();
                                self.registry.start_entry_install(dir, entry, Some(&ctx), notice);
                            }
                        }
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;
    use mandrake_common::plugin_registry::ArchiveKind;
    use mandrake_common::report::{Sha256, hex_encode};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    fn synthetic_myth2_plugin(name: &str, checksum: u32) -> Vec<u8> {
        let header = mandrake_tag::SBMonoHeader {
            r#type: mandrake_tag::tag_files::TYPE_PLUGIN,
            version: 1,
            name: mandrake_tag::encode_c_string(name),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: 1,
            checksum: checksum.to_be_bytes(),
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: mandrake_tag::SBMonoHeader::SIG_MTH2,
        };
        let tag = mandrake_tag::MonolithTag {
            header: mandrake_tag::SBTagHeader {
                identifier: 0,
                flags: 0,
                tag_type_idx: 0,
                name: mandrake_tag::encode_c_string("test"),
                tag_type: FourCC(*b"stli"),
                tag_id: FourCC(*b"test"),
                tag_data_offset: 0,
                tag_data_size: 0,
                user_data: 0,
                version: 1,
                destination: -1,
                owner_index: -1,
                signature: mandrake_tag::SBTagHeader::SIGNATURE,
            },
            data: b"hello".to_vec(),
        };
        mandrake_tag::write_monolith(&header, &[], &[tag]).expect("write monolith")
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data) in entries {
            let local_offset = out.len() as u32;
            let crc = crc32_ieee(data);
            let name_bytes = name.as_bytes();
            let size = data.len() as u32;

            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        let count = entries.len() as u16;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn crc32_ieee(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        hex_encode(&h.finalize())
    }

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-reg-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct MockHttpRoute {
        path: String,
        status: u16,
        body: Vec<u8>,
        headers: Vec<(String, String)>,
    }

    fn spawn_http_routes(routes: Vec<MockHttpRoute>) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let expected_reqs = routes.len().max(1);
        let handle = std::thread::spawn(move || {
            for _ in 0..expected_reqs {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                loop {
                    let mut h = String::new();
                    match reader.read_line(&mut h) {
                        Ok(0) | Err(_) => break,
                        Ok(_) if h == "\r\n" || h == "\n" => break,
                        Ok(_) => {}
                    }
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                let found = routes.iter().find(|route| route.path == path).map(|route| {
                    (
                        route.status,
                        route.body.as_slice(),
                        route.headers.as_slice(),
                    )
                });
                let (code, body, headers) = found.unwrap_or((404, b"not found", &[]));
                let mut head = format!("HTTP/1.1 {code} OK\r\nContent-Length: {}\r\n", body.len());
                for (k, v) in headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("Connection: close\r\n\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
            }
        });
        (base, handle)
    }

    #[test]
    fn registry_settings_persist_to_mandrake_toml_and_fetch_installs_verified_plugin() {
        let dir = temp_dir("e2e");
        let cfg_dir = dir.join("cfg");
        let game_dir = dir.join("game");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::create_dir_all(game_dir.join("plugins")).unwrap();

        let plug_bytes = synthetic_myth2_plugin("Launcher Demo", 0xCAFE_1234);
        let sha = sha256_hex(&plug_bytes);

        let (base, handle) = spawn_http_routes(vec![
            MockHttpRoute {
                path: "/registry.json".to_owned(),
                status: 200,
                body: serde_json::to_vec(&serde_json::json!({
                    "schema_version": 1,
                    "entries": [{
                        "name": "Launcher Demo",
                        "checksum": "0xcafe1234",
                        "sha256": sha,
                        "size_bytes": plug_bytes.len(),
                        "url": "https://github.com/org/repo/Launcher_Demo.plug",
                        "archive_kind": "raw",
                        "filename": "Launcher Demo.plug"
                    }]
                }))
                .unwrap(),
                headers: Vec::new(),
            },
            MockHttpRoute {
                path: "/Launcher_Demo.plug".to_owned(),
                status: 200,
                body: plug_bytes.clone(),
                headers: Vec::new(),
            },
        ]);
        let _ = handle;

        let mut tab = PluginsTabState::load(&cfg_dir).0;
        let mut notice = PluginsTabNotice::none();
        tab.registry.settings.auto_fetch = false;
        tab.registry.settings.registry_url = format!("{base}/registry.json");
        tab.registry.save(&cfg_dir, &mut notice);
        assert!(notice.error.is_none());

        let reloaded = PluginRegistryUiState::load(&cfg_dir);
        assert!(!reloaded.settings.auto_fetch);
        assert_eq!(
            reloaded.settings.registry_url,
            format!("{base}/registry.json")
        );

        let policy = FetchUrlPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
        let manifest = fetch_registry_manifest_with_policy(
            &reloaded.settings.registry_url,
            Some(&cfg_dir),
            &policy,
            true,
        )
        .expect("fetch manifest");
        assert_eq!(manifest.entries.len(), 1);
        assert!(
            plugin_registry_cache_path_in_dir(&cfg_dir, &reloaded.settings.registry_url).is_file()
        );

        let cached = fetch_registry_manifest_with_policy(
            &reloaded.settings.registry_url,
            Some(&cfg_dir),
            &policy,
            false,
        )
        .expect("cached manifest");
        assert_eq!(cached, manifest);

        let entry = PluginRegistryEntry {
            name: "Launcher Demo".to_owned(),
            checksum: 0xCAFE_1234,
            sha256: sha,
            size_bytes: plug_bytes.len() as u64,
            url: format!("{base}/Launcher_Demo.plug"),
            archive_kind: ArchiveKind::Raw,
            filename: Some("Launcher Demo.plug".to_owned()),
            description: None,
        };
        let mut progress_seen = false;
        let installed = download_and_install_entry_with_policy(
            &game_dir,
            &entry,
            1024 * 1024,
            &policy,
            None,
            &mut |_, _| progress_seen = true,
        )
        .expect("verified install");
        assert!(progress_seen);
        assert_eq!(installed.len(), 1);
        assert!(game_dir.join("plugins/Launcher Demo.plug").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidecar_priority_prefers_toml_and_falls_back_to_json_in_launcher() {
        let dir = temp_dir("sidecar");
        let cfg_dir = dir.join("cfg");
        fs::create_dir_all(&cfg_dir).unwrap();

        let json_manifest = serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "entries": [{
                "name": "Json Sidecar Mod",
                "checksum": "0x11112222",
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "size_bytes": 128,
                "url": "https://github.com/org/repo/json.plug",
                "archive_kind": "raw",
                "filename": "Json Sidecar Mod"
            }]
        }))
        .unwrap();
        fs::write(cfg_dir.join("plugin-registry.json"), &json_manifest).unwrap();

        let state_json = PluginRegistryUiState::load(&cfg_dir);
        assert_eq!(
            state_json.manifest.as_ref().unwrap().entries[0].name,
            "Json Sidecar Mod"
        );

        let toml_manifest = r#"
schema_version = 1

[[entries]]
name = "Toml Sidecar Mod"
checksum = 0x33334444
sha256 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
size_bytes = 256
url = "https://github.com/org/repo/toml.plug"
archive_kind = "raw"
filename = "Toml Sidecar Mod"
"#;
        fs::write(cfg_dir.join("plugin-registry.toml"), toml_manifest).unwrap();

        let state_toml = PluginRegistryUiState::load(&cfg_dir);
        assert_eq!(
            state_toml.manifest.as_ref().unwrap().entries[0].name,
            "Toml Sidecar Mod"
        );

        let policy = FetchUrlPolicy::production(vec!["github.com".to_owned()]);
        let fetched =
            fetch_registry_manifest_with_policy("", Some(&cfg_dir), &policy, true).expect("toml");
        assert_eq!(fetched.entries[0].name, "Toml Sidecar Mod");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_entry_without_explicit_filename_preserves_member_monolith_name() {
        let dir = temp_dir("zip-member-name");
        let game_dir = dir.join("game");
        fs::create_dir_all(game_dir.join("plugins")).unwrap();

        let plug_bytes = synthetic_myth2_plugin("Chimera Campaign", 0xABCD_4321);
        let zip_bytes = build_stored_zip(&[
            ("ReadMe.txt", b"notes"),
            ("plugins/Chimera Campaign", &plug_bytes),
        ]);
        let zip_sha = sha256_hex(&zip_bytes);

        let (base, _handle) = spawn_http_routes(vec![MockHttpRoute {
            path: "/chimera_bundle.zip".to_owned(),
            status: 200,
            body: zip_bytes.clone(),
            headers: Vec::new(),
        }]);

        let policy = FetchUrlPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
        let entry = PluginRegistryEntry {
            name: "Chimera Campaign".to_owned(),
            checksum: 0xABCD_4321,
            sha256: zip_sha,
            size_bytes: zip_bytes.len() as u64,
            url: format!("{base}/chimera_bundle.zip"),
            archive_kind: ArchiveKind::Zip,
            filename: None,
            description: None,
        };
        let installed = download_and_install_entry_with_policy(
            &game_dir,
            &entry,
            1024 * 1024,
            &policy,
            None,
            &mut |_, _| {},
        )
        .expect("zip install");
        assert_eq!(installed.len(), 1);
        assert!(game_dir.join("plugins/Chimera Campaign").is_file());
        assert!(!game_dir.join("plugins/chimera_bundle.zip").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_required_patches_before_download_and_supports_cancellation() {
        let dir = temp_dir("patch-and-cancel");
        let game_dir = dir.join("game");
        fs::create_dir_all(game_dir.join("plugins")).unwrap();

        let policy = FetchUrlPolicy::for_loopback_tests(vec!["127.0.0.1".to_owned()]);
        let patch_entry = PluginRegistryEntry {
            name: "Patch 1.5 Unity".to_owned(),
            checksum: 0x1234_5678,
            sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            size_bytes: 512,
            url: "http://127.0.0.1:9/never_contacted.plug".to_owned(),
            archive_kind: ArchiveKind::Raw,
            filename: Some("SafeName.plug".to_owned()),
            description: None,
        };
        let err = download_and_install_entry_with_policy(
            &game_dir,
            &patch_entry,
            1024 * 1024,
            &policy,
            None,
            &mut |_, _| {},
        )
        .expect_err("required patch must be rejected before HTTP connect");
        assert!(err.contains("protected stock or patch archive"));

        let plug_bytes = synthetic_myth2_plugin("Cancellable Mod", 0x9988_7766);
        let sha = sha256_hex(&plug_bytes);
        let (base, _handle) = spawn_http_routes(vec![MockHttpRoute {
            path: "/cancellable.plug".to_owned(),
            status: 200,
            body: plug_bytes.clone(),
            headers: Vec::new(),
        }]);
        let cancel = AtomicBool::new(true);
        let entry = PluginRegistryEntry {
            name: "Cancellable Mod".to_owned(),
            checksum: 0x9988_7766,
            sha256: sha,
            size_bytes: plug_bytes.len() as u64,
            url: format!("{base}/cancellable.plug"),
            archive_kind: ArchiveKind::Raw,
            filename: Some("Cancellable Mod".to_owned()),
            description: None,
        };
        let cancel_err = download_and_install_entry_with_policy(
            &game_dir,
            &entry,
            1024 * 1024,
            &policy,
            Some(&cancel),
            &mut |_, _| {},
        )
        .expect_err("pre-cancelled download should abort");
        assert_eq!(cancel_err, "cancelled");
        assert!(!game_dir.join("plugins/Cancellable Mod").exists());

        let remaining: Vec<_> = fs::read_dir(game_dir.join("plugins"))
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(
            remaining.is_empty(),
            "staging .part file must be cleaned up"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
