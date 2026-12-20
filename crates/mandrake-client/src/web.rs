use mandrake_common::report::{
    FailureInfo, LocalReportBundle, MAX_FILM_BYTES, ReportKind, ReportSubmission,
    validate_film_bytes,
};
use std::cell::Cell;
use std::io;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

pub(crate) struct ConsoleLine(pub(crate) Vec<u8>);

impl io::Write for ConsoleLine {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ConsoleLine {
    fn drop(&mut self) {
        let line = String::from_utf8_lossy(&self.0);
        let line = line.trim_end();
        if !line.is_empty() {
            console(line);
        }
    }
}

pub fn set_audio_rate(rate: u32) {
    crate::audio_out::set_web_rate(rate);
}

pub fn mix_audio(out: &mut [f32]) -> bool {
    crate::audio_out::web_mix(out)
}

struct ConfigStoreFilmStore;

impl mandrake_session::films::tfl::FilmStore for ConfigStoreFilmStore {
    fn write_replacing(&self, path: &std::path::Path, data: &[u8]) -> io::Result<()> {
        crate::config_store::write_bytes_replacing(path, ".tmp", data)
    }

    fn remove_file(&self, path: &std::path::Path) -> io::Result<()> {
        crate::config_store::remove_file(path)
    }

    fn rename_header(
        &self,
        from: &std::path::Path,
        to: &std::path::Path,
        _header_prefix: &[u8],
        full_data: &[u8],
    ) -> io::Result<()> {
        crate::config_store::write_bytes(to, full_data)?;
        if from != to {
            crate::config_store::remove_file(from)?;
        }
        Ok(())
    }
}

type GameFilesSink = fn(&str, Option<Vec<u8>>);

static GAME_FILES_SINK: std::sync::OnceLock<GameFilesSink> = std::sync::OnceLock::new();

pub fn set_game_files(sink: GameFilesSink) {
    let _ = GAME_FILES_SINK.set(sink);
    if let Some(dir) = crate::tfl_live::our_films_dir() {
        crate::config_store::mirror_into_game_files(&dir, sink);
    }
    let _ = mandrake_session::films::tfl::set_film_store(Box::new(ConfigStoreFilmStore));
}

pub(crate) fn insert_game_file(path: &str, bytes: Vec<u8>) -> Result<(), String> {
    let Some(sink) = GAME_FILES_SINK.get() else {
        return Err("browser game file store is not initialized".to_owned());
    };
    sink(path, Some(bytes));
    Ok(())
}

pub fn push_log_line(line: &str) {
    crate::crash_report::push_web_log_line(line);
}

pub fn log_tail_snapshot() -> String {
    crate::crash_report::web_log_tail_snapshot()
}

pub fn set_build_revision(revision: &str) {
    crate::crash_report::set_web_build_commit(revision);
}

pub fn console(line: &str) {
    push_log_line(line);
    web_sys::console::log_1(&web_sys::wasm_bindgen::JsValue::from_str(line));
}

fn call_report_on_failure(json: &str) {
    use web_sys::wasm_bindgen::{JsCast, JsValue};
    let global = js_sys::global();
    let Ok(report) = js_sys::Reflect::get(&global, &JsValue::from_str("m2Report")) else {
        return;
    };
    if !report.is_object() {
        return;
    }
    let Ok(func) = js_sys::Reflect::get(&report, &JsValue::from_str("onFailure"))
        .and_then(|v| v.dyn_into::<js_sys::Function>())
    else {
        return;
    };
    let _ = func.call1(&report, &JsValue::from_str(json));
}

fn submission_to_json(submission: ReportSubmission) -> Option<String> {
    let wrapped = LocalReportBundle {
        created_at: 0,
        report: submission,
    }
    .to_json_pretty()
    .ok()?;
    let parsed = js_sys::JSON::parse(&wrapped).ok()?;
    let report =
        js_sys::Reflect::get(&parsed, &web_sys::wasm_bindgen::JsValue::from_str("report")).ok()?;
    js_sys::JSON::stringify(&report).ok()?.as_string()
}

fn emit_web_failure(kind: ReportKind, failure: FailureInfo) {
    let submission = crate::crash_report::build_web_report_submission(kind, Some(failure), None);
    if let Some(json) = submission_to_json(submission) {
        call_report_on_failure(&json);
    }
}

pub(crate) fn notify_sim_stop(reason: &str, detail: &str) {
    emit_web_failure(
        ReportKind::SimStop,
        FailureInfo {
            message: Some(format!("{reason}: {detail}")),
            location: None,
            exit_code: None,
            signal: None,
            backtrace: None,
        },
    );
}

pub fn report_context_json() -> String {
    let submission =
        crate::crash_report::build_web_report_submission(ReportKind::Manual, None, None);
    submission_to_json(submission).unwrap_or_else(|| "{}".to_owned())
}

pub fn last_recording_bytes() -> Option<Vec<u8>> {
    if let Some(bytes) = crate::crash_report::snapshot_web_live_recording_bytes()
        && !bytes.is_empty()
        && bytes.len() <= MAX_FILM_BYTES
        && validate_film_bytes("myth2", &bytes).is_ok()
    {
        return Some(bytes);
    }
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(5);
    if let Some(path) = crate::crash_report::last_recording_path() {
        candidates.push(path);
    }
    if let Some(dir) = crate::tfl_live::our_films_dir() {
        candidates.push(dir.join("LAST RECORDING"));
    }
    candidates.push(PathBuf::from("/game/recordings/Last Recording"));
    candidates.push(PathBuf::from("/game/recordings/LAST RECORDING"));
    candidates.push(PathBuf::from("/tfl/tags/Local/RECO/LAST RECORDING"));

    for path in candidates {
        let key = path.to_string_lossy().replace('\\', "/");
        let bytes = mandrake_common::game_vfs()
            .read_file(&key)
            .ok()
            .or_else(|| {
                crate::config_store::read_to_string(&path)
                    .ok()
                    .map(|text| text.chars().map(|c| c as u32 as u8).collect())
            });
        let Some(bytes) = bytes else {
            continue;
        };
        if bytes.is_empty() || bytes.len() > MAX_FILM_BYTES {
            continue;
        }
        if validate_film_bytes("myth2", &bytes).is_ok()
            || validate_film_bytes("tfl", &bytes).is_ok()
            || validate_film_bytes("myth3", &bytes).is_ok()
        {
            return Some(bytes);
        }
    }
    None
}

pub fn start(words: Vec<String>) -> Result<(), String> {
    std::panic::set_hook(Box::new(|info| {
        thread_local! {
            static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
        }
        if IN_PANIC_HOOK.with(|flag| flag.replace(true)) {
            console(&format!("panic: {info}"));
            return;
        }
        console(&format!("panic: {info}"));
        let message = crate::crash_report::panic_payload_message(info);
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()));
        emit_web_failure(
            ReportKind::Panic,
            FailureInfo {
                message: Some(message),
                location,
                exit_code: Some(101),
                signal: None,
                backtrace: None,
            },
        );
        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(
            "info,wgpu_core=warn,wgpu_hal=warn,naga=warn",
        ))
        .without_time()
        .with_ansi(false)
        .with_writer(|| ConsoleLine(Vec::new()))
        .try_init();
    crate::crash_report::record_raw_cli_args(&words);
    let words = std::iter::once("mandrake".to_owned())
        .chain(words)
        .map(Into::into)
        .collect();
    let args = match crate::conf::parse_args(words) {
        Ok(args) => args,
        Err(e) => {
            let msg = e.to_string();
            console(&format!("fatal error: {msg}"));
            emit_web_failure(
                ReportKind::FatalError,
                FailureInfo {
                    message: Some(msg.clone()),
                    location: None,
                    exit_code: Some(1),
                    signal: None,
                    backtrace: None,
                },
            );
            return Err(msg);
        }
    };
    if let Err(e) = crate::run(args) {
        let msg = format!("{e:#}");
        console(&format!("fatal error: {msg}"));
        emit_web_failure(
            ReportKind::FatalError,
            FailureInfo {
                message: Some(msg.clone()),
                location: None,
                exit_code: Some(1),
                signal: None,
                backtrace: None,
            },
        );
        return Err(msg);
    }
    Ok(())
}

pub(crate) mod net_ws {
    use std::io;

    use web_sys::wasm_bindgen::{JsCast, JsValue};

    fn call(name: &str, args: &[JsValue]) -> io::Result<JsValue> {
        let global = js_sys::global();
        let net = js_sys::Reflect::get(&global, &JsValue::from_str("m2Net"))
            .ok()
            .filter(|v| v.is_object())
            .ok_or_else(|| io::Error::other("the page has no m2Net"))?;
        let f: js_sys::Function = js_sys::Reflect::get(&net, &JsValue::from_str(name))
            .ok()
            .and_then(|f| f.dyn_into().ok())
            .ok_or_else(|| io::Error::other(format!("m2Net.{name}?")))?;
        let array = js_sys::Array::new();
        for a in args {
            array.push(a);
        }
        f.apply(&net, &array)
            .map_err(|e| io::Error::other(format!("m2Net.{name}: {e:?}")))
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum State {
        Connecting,
        Open,
        Closed,
    }

    #[derive(Debug)]
    pub(crate) struct Socket {
        id: f64,
    }

    impl Socket {
        pub(crate) fn open(address: &str) -> io::Result<Socket> {
            let id = call("open", &[JsValue::from_str(address)])?
                .as_f64()
                .ok_or_else(|| io::Error::other("m2Net.open: no id"))?;
            Ok(Socket { id })
        }

        pub(crate) fn url(&self) -> String {
            call("url", &[JsValue::from_f64(self.id)])
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default()
        }

        pub(crate) fn state(&self) -> State {
            match call("state", &[JsValue::from_f64(self.id)])
                .ok()
                .and_then(|v| v.as_f64())
            {
                Some(0.0) => State::Connecting,
                Some(1.0) => State::Open,
                _ => State::Closed,
            }
        }

        pub(crate) fn why(&self) -> String {
            call("why", &[JsValue::from_f64(self.id)])
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default()
        }
    }

    impl mandrake_net::transport::ByteStream for Socket {
        fn read(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
            let got = call("take", &[JsValue::from_f64(self.id)])?;
            if let Some(bytes) = got.dyn_ref::<js_sys::Uint8Array>() {
                out.extend_from_slice(&bytes.to_vec());
            }
            match self.state() {
                State::Closed if got.is_null() || got.is_undefined() => {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, self.why()))
                }
                _ => Ok(()),
            }
        }

        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            const MAX_WS_WRITE_CHUNK: usize = 16_384;
            match self.state() {
                State::Open => {}
                State::Connecting => return Err(io::ErrorKind::WouldBlock.into()),
                State::Closed => return Err(io::Error::new(io::ErrorKind::BrokenPipe, self.why())),
            }
            if bytes.is_empty() {
                return Ok(0);
            }
            let chunk = &bytes[..bytes.len().min(MAX_WS_WRITE_CHUNK)];
            let array = js_sys::Uint8Array::from(chunk);
            let sent = call("send", &[JsValue::from_f64(self.id), array.into()])?;
            if sent.as_bool() == Some(false) {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, self.why()));
            }
            Ok(chunk.len())
        }

        fn close(&mut self) {
            let _ = call("close", &[JsValue::from_f64(self.id)]);
        }
    }

    impl Drop for Socket {
        fn drop(&mut self) {
            let _ = call("close", &[JsValue::from_f64(self.id)]);
        }
    }
}

enum JoinTransport {
    Standard(mandrake_net::game_kind::GameKind),
    Metaserver {
        kind: mandrake_net::game_kind::GameKind,
        expected_foundation_checksum: Option<u32>,
    },
}

pub(crate) struct Connecting {
    socket: Option<net_ws::Socket>,
    request: Option<mandrake_net::player_data::JoinRequest>,
    since: crate::clock::Instant,
    transport: JoinTransport,
}

impl Connecting {
    pub(crate) fn start(
        address: &str,
        request: mandrake_net::player_data::JoinRequest,
    ) -> std::io::Result<Self> {
        Self::start_as(mandrake_net::game_kind::GameKind::Myth2, address, request)
    }

    pub(crate) fn start_as(
        kind: mandrake_net::game_kind::GameKind,
        address: &str,
        request: mandrake_net::player_data::JoinRequest,
    ) -> std::io::Result<Self> {
        let socket = net_ws::Socket::open(address)?;
        tracing::info!("net: connecting to {}", socket.url());
        Ok(Self {
            socket: Some(socket),
            request: Some(request),
            since: crate::clock::Instant::now(),
            transport: JoinTransport::Standard(kind),
        })
    }

    pub(crate) fn start_metaserver(
        url: &str,
        request: mandrake_net::player_data::JoinRequest,
        expected_foundation_checksum: Option<u32>,
    ) -> std::io::Result<Self> {
        Self::start_metaserver_as(
            mandrake_net::game_kind::GameKind::Myth2,
            url,
            request,
            expected_foundation_checksum,
        )
    }

    pub(crate) fn start_metaserver_as(
        kind: mandrake_net::game_kind::GameKind,
        url: &str,
        request: mandrake_net::player_data::JoinRequest,
        expected_foundation_checksum: Option<u32>,
    ) -> std::io::Result<Self> {
        let socket = net_ws::Socket::open(url)?;
        tracing::info!("net: connecting (metaserver) to {}", socket.url());
        Ok(Self {
            socket: Some(socket),
            request: Some(request),
            since: crate::clock::Instant::now(),
            transport: JoinTransport::Metaserver {
                kind,
                expected_foundation_checksum,
            },
        })
    }

    pub(crate) fn poll(&mut self) -> Option<std::io::Result<mandrake_net::endpoint::Endpoint>> {
        let state = self.socket.as_ref()?.state();
        match state {
            net_ws::State::Connecting
                if self.since.elapsed() < mandrake_net::transport::CONNECT_TIMEOUT =>
            {
                None
            }
            net_ws::State::Connecting => {
                self.socket = None;
                Some(Err(std::io::ErrorKind::TimedOut.into()))
            }
            net_ws::State::Closed => {
                let why = self.socket.take().map(|s| s.why()).unwrap_or_default();
                Some(Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    why,
                )))
            }
            net_ws::State::Open => {
                let socket = self.socket.take()?;
                let request = self.request.take()?;
                let endpoint = match self.transport {
                    JoinTransport::Standard(kind) => {
                        mandrake_net::endpoint::Endpoint::join_over_as(
                            kind,
                            Box::new(socket),
                            request,
                            0,
                        )
                    }
                    JoinTransport::Metaserver {
                        kind,
                        expected_foundation_checksum,
                    } => mandrake_net::endpoint::Endpoint::join_over_metaserver_as(
                        kind,
                        Box::new(socket),
                        request,
                        expected_foundation_checksum,
                        0,
                    ),
                };
                Some(Ok(endpoint))
            }
        }
    }
}

pub(crate) fn site_origin() -> Option<crate::metaserver::WebOrigin> {
    use web_sys::wasm_bindgen::JsValue;
    let loc = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("location")).ok()?;
    let protocol = js_sys::Reflect::get(&loc, &JsValue::from_str("protocol"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let host = js_sys::Reflect::get(&loc, &JsValue::from_str("host"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    if host.is_empty() {
        return None;
    }
    Some(crate::metaserver::WebOrigin::from_location(
        &protocol, &host,
    ))
}

pub(crate) fn site_address() -> String {
    use web_sys::wasm_bindgen::JsValue;
    js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("location"))
        .and_then(|l| js_sys::Reflect::get(&l, &JsValue::from_str("host")))
        .ok()
        .and_then(|h| h.as_string())
        .unwrap_or_default()
}

fn conf_path(conf: Option<&str>) -> Option<std::path::PathBuf> {
    match conf.filter(|c| !c.is_empty()) {
        Some(name) => Some(crate::conf::resolve(std::path::Path::new(name))),
        None => crate::conf::default_path(),
    }
}

pub fn net_player(conf: Option<&str>) -> (String, [u16; 8]) {
    let conf_file = conf_path(conf);
    let profile = crate::settings::net_profile_path_for_conf(conf_file.as_deref());
    let net = crate::settings::load_net_settings_from_profile(
        profile.as_deref(),
        conf_file.as_deref(),
        None,
    )
    .unwrap_or_else(|_| crate::settings::net_defaults());
    let name = net.name.0.iter().map(|&b| char::from(b)).collect();
    (name, net.colors)
}

pub fn set_net_player(name: &str, colors: [u16; 8], conf: Option<&str>) -> Result<(), String> {
    let conf_file = conf_path(conf);
    let profile = crate::settings::net_profile_path_for_conf(conf_file.as_deref())
        .ok_or("no settings file")?;
    let mut net = crate::settings::load_net_settings_from_profile(
        Some(&profile),
        conf_file.as_deref(),
        None,
    )?;
    net.name = mandrake_session::Text(crate::settings::typed_net_name(name));
    net.colors = colors;
    crate::settings::save_net_settings_to_profile(&profile, &net, None)
}

pub fn tfl_net_player(conf: Option<&str>) -> (String, [u16; 8]) {
    let conf_file = conf_path(conf);
    let profile = crate::settings::net_profile_path_for_conf(conf_file.as_deref());
    let net = crate::settings::load_tfl_net_settings_from_profile(
        profile.as_deref(),
        conf_file.as_deref(),
    )
    .unwrap_or_else(|_| crate::settings::net_defaults());
    let name = net.name.0.iter().map(|&b| char::from(b)).collect();
    (name, net.colors)
}

pub fn set_tfl_net_player(name: &str, colors: [u16; 8], conf: Option<&str>) -> Result<(), String> {
    let conf_file = conf_path(conf);
    let profile = crate::settings::net_profile_path_for_conf(conf_file.as_deref())
        .ok_or("no settings file")?;
    let mut net =
        crate::settings::load_tfl_net_settings_from_profile(Some(&profile), conf_file.as_deref())?;
    net.name = mandrake_session::Text(crate::settings::typed_net_name(name));
    net.colors = colors;
    crate::settings::save_tfl_net_settings_to_profile(&profile, &net, None)
}

pub fn install_conf(name: &str, shipped: &str) -> Result<(), String> {
    let path = conf_path(Some(name)).ok_or("no settings file")?;
    if let Some(profile) = crate::settings::net_profile_path_for_conf(Some(&path)) {
        crate::settings::migrate_legacy_net_profile_files(&path, &profile)?;
    }
    crate::config_store::write(&path, shipped).map_err(|e| e.to_string())
}

pub(crate) fn quit_to_page() {
    use web_sys::wasm_bindgen::{JsCast, JsValue};
    let quit = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("m2Quit"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if let Some(quit) = quit {
        let _ = quit.call0(&JsValue::NULL);
    }
}

pub(crate) mod web_fetch {
    use std::sync::atomic::{AtomicBool, Ordering};
    use wasm_bindgen_futures::JsFuture;
    use web_sys::wasm_bindgen::{JsCast, JsValue};

    #[derive(Debug, Clone)]
    pub(crate) struct WebFetchMeta {
        pub(crate) status: u16,
        pub(crate) content_length: Option<u64>,
        pub(crate) sha256_header: Option<String>,
        pub(crate) name_header: Option<String>,
    }

    fn header_str(headers: &JsValue, name: &str) -> Option<String> {
        let get_fn: js_sys::Function = js_sys::Reflect::get(headers, &JsValue::from_str("get"))
            .ok()?
            .dyn_into()
            .ok()?;
        let val = get_fn.call1(headers, &JsValue::from_str(name)).ok()?;
        val.as_string()
    }

    async fn send_fetch(url: &str, method: &str) -> Result<(JsValue, WebFetchMeta), String> {
        let fetch_fn: js_sys::Function =
            js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("fetch"))
                .ok()
                .and_then(|v| v.dyn_into().ok())
                .ok_or_else(|| "browser fetch API is unavailable".to_owned())?;
        let init = js_sys::Object::new();
        let _ = js_sys::Reflect::set(
            &init,
            &JsValue::from_str("method"),
            &JsValue::from_str(method),
        );
        let _ = js_sys::Reflect::set(
            &init,
            &JsValue::from_str("cache"),
            &JsValue::from_str("no-store"),
        );
        let promise_val = fetch_fn
            .call2(&js_sys::global(), &JsValue::from_str(url), &init)
            .map_err(|e| format!("fetch({url}) failed: {e:?}"))?;
        let promise: js_sys::Promise = promise_val
            .dyn_into()
            .map_err(|_| "fetch did not return a Promise".to_owned())?;
        let resp = JsFuture::from(promise)
            .await
            .map_err(|e| format!("fetch({url}) failed: {e:?}"))?;
        let status = js_sys::Reflect::get(&resp, &JsValue::from_str("status"))
            .ok()
            .and_then(|v| v.as_f64())
            .map(|n| n as u16)
            .unwrap_or(0);
        let headers = js_sys::Reflect::get(&resp, &JsValue::from_str("headers"))
            .unwrap_or(JsValue::UNDEFINED);
        let content_length =
            header_str(&headers, "content-length").and_then(|s| s.trim().parse::<u64>().ok());
        let sha256_header = header_str(&headers, "x-plugin-sha256")
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| mandrake_common::plugin_registry::is_valid_sha256_hex(s));
        let name_header = header_str(&headers, "x-plugin-name")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Ok((
            resp,
            WebFetchMeta {
                status,
                content_length,
                sha256_header,
                name_header,
            },
        ))
    }

    pub(crate) async fn head_plugin(url: &str) -> Result<WebFetchMeta, String> {
        let (_resp, meta) = send_fetch(url, "HEAD").await?;
        Ok(meta)
    }

    fn cancel_reader(reader: &JsValue) {
        if let Ok(cancel_fn) = js_sys::Reflect::get(reader, &JsValue::from_str("cancel"))
            .and_then(|v| v.dyn_into::<js_sys::Function>())
        {
            let _ = cancel_fn.call0(reader);
        }
    }

    pub(crate) async fn fetch_bytes_bounded(
        url: &str,
        max_bytes: u64,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(WebFetchMeta, Vec<u8>), String> {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".to_owned());
        }
        let (resp, meta) = send_fetch(url, "GET").await?;
        if meta.status != 200 {
            return Err(format!("server returned HTTP {}", meta.status));
        }
        if let Some(len) = meta.content_length
            && len > max_bytes
        {
            return Err(format!(
                "{len} bytes exceeds plugin download limit of {max_bytes}"
            ));
        }
        let expected_total = meta.content_length.unwrap_or(0);
        on_progress(0, expected_total);

        let body =
            js_sys::Reflect::get(&resp, &JsValue::from_str("body")).unwrap_or(JsValue::UNDEFINED);
        if body.is_object()
            && !body.is_null()
            && let Ok(get_reader) = js_sys::Reflect::get(&body, &JsValue::from_str("getReader"))
                .and_then(|f| f.dyn_into::<js_sys::Function>())
            && let Ok(reader) = get_reader.call0(&body)
        {
            let read_fn: js_sys::Function =
                js_sys::Reflect::get(&reader, &JsValue::from_str("read"))
                    .ok()
                    .and_then(|f| f.dyn_into().ok())
                    .ok_or_else(|| "ReadableStream reader missing read()".to_owned())?;
            let mut out = Vec::with_capacity(
                usize::try_from(expected_total.min(8 * 1024 * 1024)).unwrap_or(0),
            );
            loop {
                if cancel.load(Ordering::SeqCst) {
                    cancel_reader(&reader);
                    return Err("cancelled".to_owned());
                }
                let chunk_promise: js_sys::Promise = read_fn
                    .call0(&reader)
                    .map_err(|e| format!("stream read failed: {e:?}"))?
                    .dyn_into()
                    .map_err(|_| "stream read did not return a Promise".to_owned())?;
                let chunk = JsFuture::from(chunk_promise)
                    .await
                    .map_err(|e| format!("stream read failed: {e:?}"))?;
                let done = js_sys::Reflect::get(&chunk, &JsValue::from_str("done"))
                    .ok()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if done {
                    break;
                }
                let val = js_sys::Reflect::get(&chunk, &JsValue::from_str("value"))
                    .unwrap_or(JsValue::UNDEFINED);
                if let Some(arr) = val.dyn_ref::<js_sys::Uint8Array>() {
                    let chunk_len = arr.length() as u64;
                    let next_len = (out.len() as u64).saturating_add(chunk_len);
                    if next_len > max_bytes {
                        cancel_reader(&reader);
                        return Err(format!("download exceeds plugin cap of {max_bytes} bytes"));
                    }
                    let start = out.len();
                    out.resize(start + chunk_len as usize, 0);
                    arr.copy_to(&mut out[start..]);
                    on_progress(out.len() as u64, expected_total.max(out.len() as u64));
                }
            }
            return Ok((meta, out));
        }

        let buf_fn: js_sys::Function =
            js_sys::Reflect::get(&resp, &JsValue::from_str("arrayBuffer"))
                .ok()
                .and_then(|f| f.dyn_into().ok())
                .ok_or_else(|| "fetch response missing arrayBuffer()".to_owned())?;
        let promise: js_sys::Promise = buf_fn
            .call0(&resp)
            .map_err(|e| format!("arrayBuffer() failed: {e:?}"))?
            .dyn_into()
            .map_err(|_| "arrayBuffer() did not return a Promise".to_owned())?;
        let abuf = JsFuture::from(promise)
            .await
            .map_err(|e| format!("reading response body failed: {e:?}"))?;
        let bytes = js_sys::Uint8Array::new(&abuf);
        let len = bytes.length() as u64;
        if len > max_bytes {
            return Err(format!(
                "{len} bytes exceeds plugin download limit of {max_bytes}"
            ));
        }
        let mut out = vec![0u8; len as usize];
        bytes.copy_to(&mut out);
        on_progress(len, len);
        Ok((meta, out))
    }
}
