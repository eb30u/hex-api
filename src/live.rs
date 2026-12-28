//! Gemini Live API (`BidiGenerateContent`) real-time speech-to-text over WebSocket.
//! Targets `gemini-3.5-transcribe-live` in `SMART` (or `VERBATIM`) mode with Manual VAD
//! (`activityStart` / `activityEnd`) driven by the Alt hotkey.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{
    Error as WsError, HandshakeError, Message, WebSocket, client::IntoClientRequest,
    client_tls_with_config,
};

use crate::cloud::{self, CancelToken, Profile};
use crate::config::{LiveConfig, LiveTranscriptionMode};
use crate::proxy::{self, ProxyConfig};

const PCM_CHUNK_SAMPLES: usize = 1_600; // 100 ms @ 16 kHz
const STREAM_POLL_TIMEOUT: Duration = Duration::from_millis(20);
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const FINISH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_KEY_ATTEMPTS: usize = 3;

enum LiveCmd {
    Audio(Vec<f32>),
    Finish,
    Cancel,
}

pub struct LiveSession {
    tx: Sender<LiveCmd>,
    result_rx: Receiver<Result<String, String>>,
    worker: Option<JoinHandle<()>>,
}

impl LiveSession {
    pub fn start(
        profile: Profile,
        live_cfg: LiveConfig,
        proxy_cfg: ProxyConfig,
        cancel: CancelToken,
        interim: Option<Sender<String>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("hex-live-stt".into())
            .spawn(move || {
                let outcome = run_session(
                    &profile,
                    &live_cfg,
                    &proxy_cfg,
                    &rx,
                    &cancel,
                    interim.as_ref(),
                );
                let _ = result_tx.send(outcome);
            })
            .ok();
        Self {
            tx,
            result_rx,
            worker,
        }
    }

    pub fn push_audio(&self, samples_16k: &[f32]) {
        if !samples_16k.is_empty() {
            let _ = self.tx.send(LiveCmd::Audio(samples_16k.to_vec()));
        }
    }

    pub fn finish(mut self) -> Result<String, String> {
        let _ = self.tx.send(LiveCmd::Finish);
        let outcome = self
            .result_rx
            .recv()
            .unwrap_or_else(|_| Err("Live transcription worker stopped unexpectedly".into()));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        outcome
    }

    pub fn cancel(mut self) {
        let _ = self.tx.send(LiveCmd::Cancel);
        // Never block the hotkey thread on a slow network handshake.
        drop(self.worker.take());
    }
}

fn websocket_url(endpoint: &str) -> Result<String, String> {
    let url = url::Url::parse(endpoint).map_err(|_| "Invalid Gemini API endpoint URL")?;
    let host = url
        .host_str()
        .ok_or_else(|| "Missing host in Gemini API endpoint URL".to_string())?;
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    let version = url
        .path_segments()
        .and_then(|mut segs| segs.find(|s| !s.is_empty()))
        .filter(|v| v.starts_with('v'))
        .unwrap_or("v1beta");
    Ok(format!(
        "wss://{host}{port}/ws/google.ai.generativelanguage.{version}.GenerativeService.BidiGenerateContent"
    ))
}

fn build_setup_payload(live_cfg: &LiveConfig) -> Value {
    let mut transcription = json!({
        "mode": live_cfg.mode.as_wire_str(),
        "languageCodes": live_cfg.language_codes,
    });
    let vocab: Vec<&str> = live_cfg
        .custom_vocabulary
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(1000)
        .collect();
    if !vocab.is_empty() {
        transcription["customVocabulary"] = json!(vocab);
    }
    json!({
        "setup": {
            "model": format!("models/{}", live_cfg.model.trim()),
            "generationConfig": {
                "responseModalities": ["TEXT"]
            },
            "realtimeInputConfig": {
                "automaticActivityDetection": {
                    "disabled": true
                }
            },
            "inputAudioTranscription": transcription
        }
    })
}

type LiveSocket = WebSocket<MaybeTlsStream<TcpStream>>;
type ConnectOutcome = Result<(LiveSocket, ServerReplyState), (String, Duration)>;

fn set_read_timeout(ws: &mut LiveSocket, timeout: Option<Duration>) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(timeout);
        }
        MaybeTlsStream::NativeTls(tls) => {
            let _ = tls.get_ref().set_read_timeout(timeout);
        }
        _ => {}
    }
}

fn samples_to_pcm16_le(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        let clamped = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let pcm = (clamped * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

fn send_json(ws: &mut LiveSocket, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|_| "Could not encode Live JSON payload")?;
    ws.send(Message::Text(text.into()))
        .map_err(|e| format!("Live WebSocket send failed: {e}"))
}

fn send_pcm_chunk(ws: &mut LiveSocket, samples: &[f32]) -> Result<(), String> {
    let pcm = samples_to_pcm16_le(samples);
    let payload = json!({
        "realtimeInput": {
            "audio": {
                "mimeType": "audio/pcm;rate=16000",
                "data": cloud::base64(&pcm)
            }
        }
    });
    send_json(ws, &payload)
}

#[derive(Default)]
struct ServerReplyState {
    setup_complete: bool,
    turn_complete: bool,
    final_text: String,
    interim_text: String,
    has_final: bool,
    final_revision: u64,
    /// Last interim line handed to the HUD, so repeats are not re-sent.
    published_interim: String,
    /// The first interim line of this session was logged once.
    logged_first_interim: bool,
    /// Receives each new interim line while the user is still speaking.
    interim_out: Option<Sender<String>>,
}

impl ServerReplyState {
    fn publish_interim(&mut self) {
        if self.interim_text == self.published_interim {
            return;
        }
        self.published_interim = self.interim_text.clone();
        if !self.logged_first_interim && !self.published_interim.trim().is_empty() {
            self.logged_first_interim = true;
            tracing::info!("Gemini Live sent the first interim transcript");
        }
        if let Some(out) = &self.interim_out {
            let _ = out.send(self.published_interim.clone());
        }
    }

    fn handle_message(&mut self, msg: Message, mode: LiveTranscriptionMode) -> Result<(), String> {
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8(b.to_vec())
                .map_err(|_| "Live WebSocket returned non-UTF8 binary frame".to_string())?,
            Message::Close(frame) => {
                if let Some(cf) = frame {
                    let code: u16 = cf.code.into();
                    if code != 1000 && code != 1001 {
                        return Err(format!("Live WebSocket closed ({code}: {})", cf.reason));
                    }
                }
                self.turn_complete = true;
                return Ok(());
            }
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => return Ok(()),
        };

        let json: Value = serde_json::from_str(&text)
            .map_err(|_| "Live WebSocket returned invalid JSON".to_string())?;

        if let Some(err) = json.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Live API returned an error");
            return Err(msg.to_string());
        }

        if json.get("setupComplete").is_some() {
            self.setup_complete = true;
        }

        if let Some(sc) = json.get("serverContent") {
            if let Some(interim) = sc
                .pointer("/interimInputTranscription/text")
                .and_then(Value::as_str)
            {
                self.interim_text = interim.to_string();
                self.publish_interim();
            }
            if let Some(final_t) = sc
                .pointer("/inputTranscription/text")
                .and_then(Value::as_str)
            {
                let final_t = final_t.trim();
                if !final_t.is_empty() {
                    self.has_final = true;
                    self.final_revision += 1;
                    match mode {
                        LiveTranscriptionMode::Smart => self.final_text = final_t.to_owned(),
                        LiveTranscriptionMode::Verbatim => {
                            if !self.final_text.is_empty()
                                && !final_t.starts_with([',', '.', '!', '?', ':', ';'])
                            {
                                self.final_text.push(' ');
                            }
                            self.final_text.push_str(final_t);
                        }
                    }
                    self.interim_text.clone_from(&self.final_text);
                    self.publish_interim();
                }
            }
            if let Some(parts) = sc.pointer("/modelTurn/parts").and_then(Value::as_array)
                && !self.has_final
            {
                for part in parts {
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        self.interim_text.push_str(t);
                    }
                }
                self.publish_interim();
            }
            if sc.get("turnComplete").and_then(Value::as_bool) == Some(true)
                || sc.get("generationComplete").and_then(Value::as_bool) == Some(true)
            {
                self.turn_complete = true;
            }
        }
        Ok(())
    }

    fn take_text(self) -> String {
        let out = if self.has_final {
            self.final_text
        } else {
            self.interim_text
        };
        out.trim().to_owned()
    }
}

fn is_would_block(err: &WsError) -> bool {
    matches!(
        err,
        WsError::Io(io_err)
            if matches!(io_err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
    )
}

fn drain_audio_commands(
    rx: &Receiver<LiveCmd>,
    pcm_buf: &mut Vec<f32>,
    finished: &mut bool,
    cancelled: &mut bool,
) {
    loop {
        match rx.try_recv() {
            Ok(LiveCmd::Audio(samples)) => pcm_buf.extend_from_slice(&samples),
            Ok(LiveCmd::Finish) => {
                *finished = true;
                break;
            }
            Ok(LiveCmd::Cancel) => {
                *cancelled = true;
                break;
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                *finished = true;
                break;
            }
        }
    }
}

struct ConnectTarget<'a> {
    ws_url: &'a str,
    host: &'a str,
    port: u16,
    proxy: &'a ProxyConfig,
    api_key: &'a str,
    setup: &'a Value,
}

fn connect_with_key(
    target: &ConnectTarget<'_>,
    rx: &Receiver<LiveCmd>,
    pcm_buf: &mut Vec<f32>,
    finished: &mut bool,
    cancelled: &mut bool,
    interim: Option<&Sender<String>>,
) -> ConnectOutcome {
    let mut req = target
        .ws_url
        .into_client_request()
        .map_err(|e| (format!("Invalid Live WebSocket URL: {e}"), Duration::ZERO))?;
    let header_val = HeaderValue::from_str(target.api_key).map_err(|_| {
        (
            "Invalid API key header".to_string(),
            Duration::from_secs(300),
        )
    })?;
    req.headers_mut().insert("x-goog-api-key", header_val);

    let tcp = proxy::connect_tcp_for_ws(target.ws_url, target.host, target.port, target.proxy)
        // Proxy outages must not cool keys shared with the REST fallback.
        .map_err(|e| (e, Duration::ZERO))?;

    let _ = tcp.set_read_timeout(Some(Duration::from_secs(8)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(8)));
    let (mut ws, _) = client_tls_with_config(req, tcp, None, None).map_err(|err| match err {
        HandshakeError::Failure(WsError::Http(resp)) => {
            let status = resp.status().as_u16();
            let cooldown = match status {
                401 | 403 => Duration::from_secs(300),
                429 => Duration::from_secs(60),
                500..=599 => Duration::from_secs(15),
                _ => Duration::ZERO,
            };
            (
                format!("Live API handshake rejected (HTTP {status})"),
                cooldown,
            )
        }
        HandshakeError::Failure(other) => (
            format!("Live WebSocket connection failed: {other}"),
            Duration::from_secs(15),
        ),
        HandshakeError::Interrupted(_) => (
            "Live WebSocket handshake interrupted".into(),
            Duration::from_secs(15),
        ),
    })?;

    set_read_timeout(&mut ws, Some(STREAM_POLL_TIMEOUT));
    send_json(&mut ws, target.setup).map_err(|e| (e, Duration::from_secs(15)))?;

    let mut state = ServerReplyState {
        interim_out: interim.cloned(),
        ..ServerReplyState::default()
    };
    let deadline = Instant::now() + SETUP_TIMEOUT;
    while !state.setup_complete {
        drain_audio_commands(rx, pcm_buf, finished, cancelled);
        if *cancelled {
            let _ = ws.close(None);
            return Err(("Dictation cancelled".into(), Duration::ZERO));
        }
        if Instant::now() >= deadline {
            let _ = ws.close(None);
            return Err(("Live API setup timed out".into(), Duration::from_secs(15)));
        }
        match ws.read() {
            Ok(msg) => {
                if let Err(err) = state.handle_message(msg, LiveTranscriptionMode::Smart) {
                    let _ = ws.close(None);
                    let cooldown = if err.to_lowercase().contains("api key")
                        || err.to_lowercase().contains("permission")
                    {
                        Duration::from_secs(300)
                    } else if err.to_lowercase().contains("quota")
                        || err.to_lowercase().contains("rate")
                    {
                        Duration::from_secs(60)
                    } else {
                        Duration::from_secs(15)
                    };
                    return Err((err, cooldown));
                }
            }
            Err(ref e) if is_would_block(e) => {}
            Err(e) => {
                return Err((
                    format!("Live setup read error: {e}"),
                    Duration::from_secs(15),
                ));
            }
        }
    }
    Ok((ws, state))
}

fn run_session(
    profile: &Profile,
    live_cfg: &LiveConfig,
    proxy_cfg: &ProxyConfig,
    rx: &Receiver<LiveCmd>,
    cancel: &CancelToken,
    interim: Option<&Sender<String>>,
) -> Result<String, String> {
    let ws_url = websocket_url(&profile.endpoint)?;
    let parsed_ws = url::Url::parse(&ws_url).map_err(|_| "Invalid WebSocket URL".to_string())?;
    let target_host = parsed_ws
        .host_str()
        .ok_or_else(|| "Missing host in WebSocket URL".to_string())?
        .to_owned();
    let target_port = parsed_ws.port_or_known_default().unwrap_or(443);
    let setup = build_setup_payload(live_cfg);

    let mut pcm_buf = Vec::with_capacity(PCM_CHUNK_SAMPLES * 4);
    let mut finished = false;
    let mut cancelled = false;

    let mut tried = Vec::new();
    let mut connected = None;
    let mut last_err = None;

    for _ in 0..MAX_KEY_ATTEMPTS {
        if cancel.is_cancelled() || cancelled {
            return Err("Dictation was cancelled".into());
        }
        let Some(key_idx) = cloud::take_key(profile, &tried) else {
            return Err(last_err
                .unwrap_or_else(|| "All API keys are cooling down; try again shortly".into()));
        };
        tried.push(key_idx);
        let target = ConnectTarget {
            ws_url: &ws_url,
            host: &target_host,
            port: target_port,
            proxy: proxy_cfg,
            api_key: &profile.api_keys[key_idx],
            setup: &setup,
        };
        match connect_with_key(
            &target,
            rx,
            &mut pcm_buf,
            &mut finished,
            &mut cancelled,
            interim,
        ) {
            Ok(pair) => {
                connected = Some(pair);
                break;
            }
            Err((err, cooldown)) => {
                if cancelled {
                    return Err(err);
                }
                if !cooldown.is_zero() {
                    cloud::cool_key(profile, key_idx, cooldown);
                }
                tracing::warn!(%err, key_idx, "Gemini Live connect attempt failed");
                if crate::gap::enabled() && live_cfg.fallback_to_rest {
                    return Err(err);
                }
                last_err = Some(err);
            }
        }
    }

    let (mut ws, mut state) = connected
        .ok_or_else(|| last_err.unwrap_or_else(|| "Could not connect to Gemini Live API".into()))?;

    // Begin Manual VAD activity turn now that setupComplete arrived.
    send_json(
        &mut ws,
        &json!({ "realtimeInput": { "activityStart": {} } }),
    )?;

    // Stream buffered + live chunks until Finish or Cancel.
    while !finished {
        if cancel.is_cancelled() {
            let _ = ws.close(None);
            return Err("Dictation was cancelled".into());
        }
        drain_audio_commands(rx, &mut pcm_buf, &mut finished, &mut cancelled);
        if cancelled {
            let _ = ws.close(None);
            return Err("Dictation was cancelled".into());
        }
        while pcm_buf.len() >= PCM_CHUNK_SAMPLES {
            let chunk: Vec<f32> = pcm_buf.drain(..PCM_CHUNK_SAMPLES).collect();
            send_pcm_chunk(&mut ws, &chunk)?;
        }
        if finished {
            break;
        }
        match ws.read() {
            Ok(msg) => state.handle_message(msg, live_cfg.mode)?,
            Err(ref e) if is_would_block(e) => {}
            Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => {
                return Err("Live WebSocket closed unexpectedly before finish".into());
            }
            Err(e) => return Err(format!("Live WebSocket read failed: {e}")),
        }
    }

    // Flush trailing audio + end Manual VAD turn.
    if !pcm_buf.is_empty() {
        send_pcm_chunk(&mut ws, &pcm_buf)?;
        pcm_buf.clear();
    }
    send_json(&mut ws, &json!({ "realtimeInput": { "activityEnd": {} } }))?;

    // Transcribe Live can emit final input without a turnComplete event.
    let finish_deadline = Instant::now() + FINISH_TIMEOUT;
    let mut settle = state
        .has_final
        .then(|| Instant::now() + Duration::from_secs(2));
    while !state.turn_complete {
        if cancel.is_cancelled() {
            let _ = ws.close(None);
            return Err("Dictation was cancelled".into());
        }
        if settle.is_some_and(|deadline| Instant::now() >= deadline) {
            break;
        }
        if Instant::now() >= finish_deadline {
            if state.has_final || !state.interim_text.is_empty() {
                tracing::warn!("Gemini Live finish timed out; using received transcript");
                break;
            }
            let _ = ws.close(None);
            return Err("Live API transcription timed out waiting for final transcript".into());
        }
        match ws.read() {
            Ok(msg) => {
                let before = state.final_revision;
                state.handle_message(msg, live_cfg.mode)?;
                if state.final_revision > before {
                    if live_cfg.mode == LiveTranscriptionMode::Smart {
                        break;
                    }
                    settle = Some(Instant::now() + Duration::from_millis(450));
                }
            }
            Err(ref e) if is_would_block(e) => {}
            Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => break,
            Err(e) => {
                if state.has_final {
                    break;
                }
                return Err(format!("Live WebSocket read failed while finishing: {e}"));
            }
        }
    }

    let _ = ws.close(None);
    Ok(state.take_text())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_interim_stream_uses_auto_detection_and_ignores_empty_finals() {
        assert_eq!(
            build_setup_payload(&LiveConfig::default())["setup"]["inputAudioTranscription"]["languageCodes"],
            json!([])
        );
        let (tx, rx) = mpsc::channel();
        let mut state = ServerReplyState {
            interim_out: Some(tx),
            ..Default::default()
        };
        for line in [
            r#"{"serverContent":{"inputTranscription":{"text":""}}}"#,
            r#"{"serverContent":{"interimInputTranscription":{"text":"Hello"}}}"#,
            r#"{"serverContent":{"interimInputTranscription":{"text":"Hello from London"}}}"#,
            r#"{"serverContent":{"inputTranscription":{"text":"Hello from London."}}}"#,
        ] {
            state
                .handle_message(Message::Text(line.into()), LiveTranscriptionMode::Smart)
                .unwrap();
        }
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            ["Hello", "Hello from London", "Hello from London."]
        );
        assert_eq!(state.final_revision, 1);
        assert!(!state.turn_complete);
        assert_eq!(state.take_text(), "Hello from London.");
    }

    #[test]
    #[ignore = "opt-in network test using the configured Gemini provider and a public synthetic English clip"]
    fn configured_english_live_fixture() {
        let path = std::env::var_os("HEX_LIVE_TEST_CONFIG").expect("set the test config path");
        let raw = std::fs::read_to_string(path).unwrap();
        let config: crate::config::Config = serde_json::from_str(&raw).unwrap();
        let profile = crate::picker::Engine::Gemini
            .profile(&config)
            .unwrap()
            .unwrap();
        let pcm = std::fs::read("../lessac.pcm").unwrap();
        let audio: Vec<_> = pcm
            .chunks_exact(4)
            .take(64_000)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let (tx, rx) = mpsc::channel();
        let session = LiveSession::start(
            profile,
            config.live,
            config.proxy,
            CancelToken::default(),
            Some(tx),
        );
        let mut english_before_release = false;
        for chunk in audio.chunks(1600) {
            session.push_audio(chunk);
            std::thread::sleep(Duration::from_millis(100));
            english_before_release |= rx.try_iter().any(|s| s.to_lowercase().contains("rainbow"));
        }
        let until = Instant::now() + Duration::from_secs(3);
        while !english_before_release
            && let Ok(line) = rx.recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            english_before_release = line.to_lowercase().contains("rainbow");
        }
        let final_text = session
            .finish()
            .expect("configured Live connection must accept the public audio fixture");
        assert!(
            english_before_release,
            "English preview was absent before release"
        );
        assert!(
            final_text.to_lowercase().contains("rainbow"),
            "English final was absent"
        );
    }

    #[test]
    fn interim_transcripts_are_published_while_speaking() {
        let (tx, rx) = mpsc::channel();
        let mut state = ServerReplyState {
            interim_out: Some(tx),
            ..ServerReplyState::default()
        };
        let first = Message::Text(
            r#"{"serverContent":{"interimInputTranscription":{"text":"سلام"}}}"#
                .to_string()
                .into(),
        );
        let second = Message::Text(
            r#"{"serverContent":{"interimInputTranscription":{"text":"سلام خوبی"}}}"#
                .to_string()
                .into(),
        );
        let repeat = Message::Text(
            r#"{"serverContent":{"interimInputTranscription":{"text":"سلام خوبی"}}}"#
                .to_string()
                .into(),
        );
        for msg in [first, second, repeat] {
            state
                .handle_message(msg, LiveTranscriptionMode::Smart)
                .unwrap();
        }
        assert_eq!(rx.try_recv().unwrap(), "سلام");
        assert_eq!(rx.try_recv().unwrap(), "سلام خوبی");
        assert!(
            rx.try_recv().is_err(),
            "a repeated interim line is not re-sent"
        );
    }

    #[test]
    fn websocket_url_derives_v1beta_bidi_endpoint() {
        assert_eq!(
            websocket_url("https://generativelanguage.googleapis.com/v1beta").unwrap(),
            "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
        );
    }

    #[test]
    fn smart_mode_replaces_cumulative_transcript() {
        let mut state = ServerReplyState::default();
        let msg1 = Message::Text(
            r#"{"serverContent":{"inputTranscription":{"text":"سلام"}}}"#
                .to_string()
                .into(),
        );
        let msg2 = Message::Text(
            r#"{"serverContent":{"inputTranscription":{"text":"سلام خوبی"},"turnComplete":true}}"#
                .to_string()
                .into(),
        );
        state
            .handle_message(msg1, LiveTranscriptionMode::Smart)
            .unwrap();
        state
            .handle_message(msg2, LiveTranscriptionMode::Smart)
            .unwrap();
        assert!(state.turn_complete);
        assert_eq!(state.take_text(), "سلام خوبی");
    }

    #[test]
    fn verbatim_mode_appends_segments() {
        let mut state = ServerReplyState::default();
        let msg1 = Message::Text(
            r#"{"serverContent":{"inputTranscription":{"text":"hello"}}}"#
                .to_string()
                .into(),
        );
        let msg2 = Message::Text(
            r#"{"serverContent":{"inputTranscription":{"text":"world"},"turnComplete":true}}"#
                .to_string()
                .into(),
        );
        state
            .handle_message(msg1, LiveTranscriptionMode::Verbatim)
            .unwrap();
        state
            .handle_message(msg2, LiveTranscriptionMode::Verbatim)
            .unwrap();
        assert_eq!(state.take_text(), "hello world");
    }
}
