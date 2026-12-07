use mandrake_common::report::{
    MAX_FILM_BYTES, RedactionContext, ReportKind, compute_signature, redact_text,
    validate_film_bytes,
};

pub fn redact_web_text(text: &str) -> String {
    redact_text(text, &RedactionContext::default())
}

pub fn parse_report_kind(kind: &str) -> ReportKind {
    match kind {
        "panic" => ReportKind::Panic,
        "fatal_error" => ReportKind::FatalError,
        "abnormal_exit" => ReportKind::AbnormalExit,
        "hang" => ReportKind::Hang,
        "sim_stop" => ReportKind::SimStop,
        _ => ReportKind::Manual,
    }
}

pub fn compute_web_signature(
    kind: &str,
    game: Option<&str>,
    location: Option<&str>,
    message: Option<&str>,
) -> String {
    compute_signature(parse_report_kind(kind), game, location, message)
}

pub fn detect_film_game(preferred_game: Option<&str>, bytes: &[u8]) -> Option<&'static str> {
    if bytes.is_empty() || bytes.len() > MAX_FILM_BYTES {
        return None;
    }
    let ordered = match preferred_game {
        Some("tfl") => ["tfl", "myth2", "myth3"],
        Some("myth3") => ["myth3", "myth2", "tfl"],
        _ => ["myth2", "tfl", "myth3"],
    };
    ordered
        .into_iter()
        .find(|&game| validate_film_bytes(game, bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::report::{
        LocalReportBundle, ReportSurface, SCHEMA_VERSION, base64_encode, validate_submission,
    };

    fn synthetic_myth2_film() -> Vec<u8> {
        let mut bytes = vec![0u8; 64 + 2600 + 32];
        bytes[36..40].copy_from_slice(b"reco");
        bytes[44..48].copy_from_slice(&64u32.to_be_bytes());
        bytes[64..66].copy_from_slice(&3u16.to_be_bytes());
        bytes[68..72].copy_from_slice(&2600u32.to_be_bytes());
        bytes
    }

    fn synthetic_tfl_film() -> Vec<u8> {
        let mut bytes = vec![0u8; 64 + 0x724 + 16];
        bytes[0x20..0x24].copy_from_slice(b"reco");
        bytes[0x30..0x34].copy_from_slice(&64u32.to_be_bytes());
        bytes[0x3c..0x40].copy_from_slice(b"myth");
        bytes[64..66].copy_from_slice(&3u16.to_be_bytes());
        bytes[68..72].copy_from_slice(&(0x724u32).to_be_bytes());
        bytes
    }

    #[test]
    fn redacts_paths_and_ips_while_preserving_localhost() {
        let raw = concat!(
            "Error at /",
            "home",
            "/player/game/main.js connecting 203.0.113.55 vs 127.0.0.1 and myth.beaz.dev"
        );
        let redacted = redact_web_text(raw);
        assert!(!redacted.contains("player"));
        assert!(!redacted.contains("203.0.113.55"));
        assert!(redacted.contains(concat!("/", "home", "/<USER>/game/main.js")));
        assert!(redacted.contains("<IP>"));
        assert!(redacted.contains("127.0.0.1"));
        assert!(redacted.contains("myth.beaz.dev"));
    }

    #[test]
    fn signature_matches_common_and_stabilizes_volatile_tokens() {
        let a = compute_web_signature(
            "fatal_error",
            Some("myth2"),
            Some("https://myth.beaz.dev/client.js:412:19"),
            Some("WebGPU device lost at frame 1234 ptr 0xdeadbeef"),
        );
        let b = compute_web_signature(
            "fatal_error",
            Some("MYTH2"),
            Some("https://myth.beaz.dev/client.js:412:19"),
            Some("WebGPU device lost at frame 9999 ptr 0x12345678"),
        );
        assert_eq!(a.len(), 16);
        assert_eq!(a, b);
    }

    #[test]
    fn detect_film_game_validates_headers_and_rejects_oversize_or_garbage() {
        assert_eq!(
            detect_film_game(None, &synthetic_myth2_film()),
            Some("myth2")
        );
        assert_eq!(
            detect_film_game(Some("tfl"), &synthetic_tfl_film()),
            Some("tfl")
        );
        assert_eq!(detect_film_game(None, b"not a film"), None);
        assert_eq!(detect_film_game(None, &[]), None);
        let oversized = vec![0u8; MAX_FILM_BYTES + 1];
        assert_eq!(detect_film_game(None, &oversized), None);
    }

    #[test]
    fn web_submission_bundle_json_passes_schema_validation() {
        let film_b64 = base64_encode(&synthetic_myth2_film());
        let jpg_b64 = base64_encode(b"\xff\xd8\xff\xe0fake-jpeg-payload");
        let sig = compute_web_signature(
            "panic",
            Some("myth2"),
            Some("crates/mandrake-sim/src/combat.rs:42:5"),
            Some("index out of bounds"),
        );
        let bundle_json = format!(
            r#"{{
              "created_at": 1764935900,
              "report": {{
                "schema_version": {SCHEMA_VERSION},
                "challenge": {{
                  "nonce": "0123456789abcdef0123456789abcdef",
                  "issued_at": 1764935885,
                  "difficulty": 16,
                  "mac": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                  "solution": 42
                }},
                "kind": "panic",
                "signature": "{sig}",
                "build": {{
                  "version": "0.1.0",
                  "commit": "abcdef12",
                  "profile": "release",
                  "os": "unknown",
                  "arch": "wasm32",
                  "surface": "web"
                }},
                "environment": {{
                  "os_version": "Mozilla/5.0",
                  "gpu_name": "WebGPU",
                  "gpu_backend": "BrowserWebGpu",
                  "window_size": [1280, 720],
                  "scale_factor": 2.0,
                  "audio_backend": "webaudio",
                  "audio_sample_rate": 48000
                }},
                "session": {{
                  "game": "myth2",
                  "mode": "solo",
                  "map_name": "Willow Creek",
                  "mesh_tag": "02wi",
                  "tick": 1200,
                  "graphics_preset": "modern_retro"
                }},
                "failure": {{
                  "message": "index out of bounds",
                  "location": "crates/mandrake-sim/src/combat.rs:42:5",
                  "exit_code": 101
                }},
                "user": {{
                  "description": "Crashed on wave 2",
                  "contact": "@tester"
                }},
                "log_tail": "INFO started\n",
                "config_toml": "[net]\nname = \"<PLAYER>\"\nteam = \"<TEAM>\"\n[net.metaserver]\nlogin = \"<LOGIN>\"\npassword = \"<REDACTED>\"\n",
                "attachments": {{
                  "film": {{
                    "game": "myth2",
                    "encoding": "base64",
                    "data": "{film_b64}"
                  }},
                  "screenshot": {{
                    "format": "jpeg",
                    "width": 1280,
                    "height": 720,
                    "encoding": "base64",
                    "data": "{jpg_b64}"
                  }}
                }}
              }}
            }}"#
        );

        let bundle = LocalReportBundle::from_json_str(&bundle_json).unwrap();
        assert_eq!(bundle.report.build.surface, ReportSurface::Web);
        validate_submission(&bundle.report).unwrap();
    }
}
