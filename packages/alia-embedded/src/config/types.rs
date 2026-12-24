use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Top-level configuration, deserialized from `config/embedded.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedConfig {
    pub modules: ModulesConfig,
    #[serde(default)]
    pub device_runtime: DeviceRuntimeConfig,
    pub identity: IdentityConfig,
    pub wakeword: WakewordConfig,
    #[serde(default)]
    pub r1: R1Config,
    #[serde(default)]
    pub speech: SpeechConfig,
    #[serde(default)]
    pub vad: VadConfig,
    pub audio: AudioConfig,
    pub discovery: DiscoveryConfig,
    #[serde(default)]
    pub hmmd_mmwave: HmmdMmWaveConfig,
    #[serde(default)]
    pub motion: MotionConfig,
    #[serde(default)]
    pub vision: VisionConfig,
    #[serde(default)]
    pub vision_debug: VisionDebugConfig,
    #[serde(default)]
    pub direct_response_defaults: DirectResponseDefaultsConfig,
    #[serde(default)]
    pub dev: DevConfig,
    #[serde(default)]
    pub direct_response: Vec<DirectResponseConfig>,
    #[serde(skip)]
    pub config_path: PathBuf,
    #[serde(skip)]
    pub provisioning_mode: bool,
}

/// Instance-local resources. Relative paths are based on the config file directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceRuntimeConfig {
    pub listen_addr: std::net::SocketAddr,
    pub state_path: PathBuf,
    pub plugins_dir: PathBuf,
    /// Total budget for gRPC drain plus module shutdown (also used for rollback).
    pub shutdown_grace_ms: u64,
    pub grpc_drain_timeout_ms: u64,
}

impl Default for DeviceRuntimeConfig {
    fn default() -> Self {
        Self {
            listen_addr: ([0, 0, 0, 0], 50051).into(),
            state_path: PathBuf::from("run/embedded-state.sqlite3"),
            plugins_dir: PathBuf::from("plugins"),
            shutdown_grace_ms: 5_000,
            grpc_drain_timeout_ms: 1_000,
        }
    }
}

impl DeviceRuntimeConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=300_000).contains(&self.shutdown_grace_ms),
            "device_runtime.shutdown_grace_ms must be between 1 and 300000"
        );
        anyhow::ensure!(
            self.grpc_drain_timeout_ms <= self.shutdown_grace_ms,
            "gRPC drain timeout must fit within shutdown_grace_ms"
        );
        anyhow::ensure!(
            !self.state_path.as_os_str().is_empty() && !self.plugins_dir.as_os_str().is_empty(),
            "device runtime paths must not be empty"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DevConfig {
    #[serde(default)]
    pub skip_binding: bool,
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub server_endpoint: String,
}

/// Module slot selection: which implementation to use for each pluggable slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModulesConfig {
    #[serde(default = "default_wakeword_module")]
    pub wakeword: String,
    #[serde(default = "default_vad_module")]
    pub vad: String,
    #[serde(default = "default_direct_response_module")]
    pub direct_response: String,
    #[serde(default = "default_audio_capture_module")]
    pub audio_capture: String,
    #[serde(default = "default_audio_playback_module")]
    pub audio_playback: String,
    #[serde(default = "default_face_tracker_module")]
    pub face_tracker: String,
    #[serde(default = "default_discovery_module")]
    pub discovery: String,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self {
            wakeword: default_wakeword_module(),
            vad: default_vad_module(),
            direct_response: default_direct_response_module(),
            audio_capture: default_audio_capture_module(),
            audio_playback: default_audio_playback_module(),
            face_tracker: default_face_tracker_module(),
            discovery: default_discovery_module(),
        }
    }
}

fn default_wakeword_module() -> String {
    "sherpa_onnx".to_string()
}

fn default_vad_module() -> String {
    "silero".to_string()
}
fn default_direct_response_module() -> String {
    "keyword".to_string()
}
fn default_audio_capture_module() -> String {
    "cpal".to_string()
}
fn default_audio_playback_module() -> String {
    "cpal".to_string()
}

fn default_face_tracker_module() -> String {
    "yunet".to_string()
}
fn default_discovery_module() -> String {
    "mdns".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityConfig {
    pub device_id: String,
    pub device_name: String,
    pub keypair_path: PathBuf,
}

impl Default for IdentityConfig {
    fn default() -> Self {
        Self {
            device_id: String::new(),
            device_name: "Alia Accessory".to_string(),
            keypair_path: PathBuf::from("device.key"),
        }
    }
}

/// Host control UART for the existing R1 firmware. Audio uses the capture slot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct R1Config {
    /// Explicit device path; an empty default never selects a serial device.
    pub serial_path: PathBuf,
}

impl R1Config {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.serial_path.as_os_str().is_empty(),
            "R1 control requires an explicit r1.serial_path"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WakewordConfig {
    pub engine: String,
    pub model_path: PathBuf,
    #[serde(default = "default_kws_encoder_path")]
    pub encoder_path: PathBuf,
    #[serde(default = "default_kws_decoder_path")]
    pub decoder_path: PathBuf,
    #[serde(default = "default_kws_joiner_path")]
    pub joiner_path: PathBuf,
    #[serde(default = "default_kws_tokens_path")]
    pub tokens_path: PathBuf,
    #[serde(default = "default_kws_keywords_file")]
    pub keywords_file: PathBuf,
    pub keywords: Vec<String>,
    #[serde(default = "default_sensitivity")]
    pub sensitivity: f32,
    #[serde(default = "default_kws_keywords_score")]
    pub keywords_score: f32,
    #[serde(default = "default_kws_keywords_threshold")]
    pub keywords_threshold: f32,
    #[serde(default = "default_sherpa_provider")]
    pub provider: String,
    #[serde(default = "default_kws_num_threads")]
    pub num_threads: i32,
    #[serde(default)]
    pub debug: bool,
}

impl Default for WakewordConfig {
    fn default() -> Self {
        Self {
            engine: "sherpa-onnx".to_string(),
            model_path: PathBuf::from("models/hey_alia.onnx"),
            encoder_path: default_kws_encoder_path(),
            decoder_path: default_kws_decoder_path(),
            joiner_path: default_kws_joiner_path(),
            tokens_path: default_kws_tokens_path(),
            keywords_file: default_kws_keywords_file(),
            keywords: vec!["你好阿利亚".to_string(), "Hey Alia".to_string()],
            sensitivity: default_sensitivity(),
            keywords_score: default_kws_keywords_score(),
            keywords_threshold: default_kws_keywords_threshold(),
            provider: default_sherpa_provider(),
            num_threads: default_kws_num_threads(),
            debug: false,
        }
    }
}

fn default_kws_encoder_path() -> PathBuf {
    PathBuf::from("models/sherpa-kws/encoder.onnx")
}
fn default_kws_decoder_path() -> PathBuf {
    PathBuf::from("models/sherpa-kws/decoder.onnx")
}
fn default_kws_joiner_path() -> PathBuf {
    PathBuf::from("models/sherpa-kws/joiner.onnx")
}
fn default_kws_tokens_path() -> PathBuf {
    PathBuf::from("models/sherpa-kws/tokens.txt")
}
fn default_kws_keywords_file() -> PathBuf {
    PathBuf::from("models/sherpa-kws/keywords.txt")
}
fn default_sensitivity() -> f32 {
    0.6
}
fn default_kws_keywords_score() -> f32 {
    1.0
}
fn default_kws_keywords_threshold() -> f32 {
    0.25
}
fn default_sherpa_provider() -> String {
    "cpu".to_string()
}
fn default_kws_num_threads() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpeechConfig {
    pub trigger: SpeechTrigger,
    /// Exact Server channel instance ID, never a channel-type alias.
    #[serde(deserialize_with = "deserialize_speech_channel_id")]
    pub channel_id: String,
    pub pre_roll_ms: u32,
    pub upload_queue_frames: usize,
    /// Locally soften ordinary voice playback during sustained overlap.
    /// Requires negotiation of dialogue tasks. Never grants pause or resume.
    pub duck_during_overlap: bool,
}

impl Default for SpeechConfig {
    fn default() -> Self {
        Self {
            trigger: SpeechTrigger::Wakeword,
            channel_id: "embedded".into(),
            pre_roll_ms: 200,
            upload_queue_frames: 32,
            duck_during_overlap: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechTrigger {
    #[default]
    Wakeword,
    System,
    /// Explicit device-local grants and manual Begin/End on VoiceSession.
    LiveManual,
}

impl SpeechConfig {
    pub fn validate(&self, audio: &AudioConfig) -> anyhow::Result<()> {
        validate_speech_channel_id(&self.channel_id)?;
        anyhow::ensure!(
            audio.capture_sample_rate == 16000 && audio.capture_channels == 1,
            "continuous voice requires 16 kHz mono capture"
        );
        anyhow::ensure!(
            self.pre_roll_ms <= 1000,
            "speech.pre_roll_ms must be <= 1000"
        );
        anyhow::ensure!(
            (1..=256).contains(&self.upload_queue_frames),
            "speech.upload_queue_frames must be between 1 and 256"
        );
        Ok(())
    }
}

pub(crate) fn validate_speech_channel_id(channel_id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !channel_id.is_empty() && channel_id.bytes().all(|byte| byte.is_ascii_graphic()),
        "speech.channel_id must be a nonempty visible-ASCII instance ID without whitespace"
    );
    Ok(())
}

fn deserialize_speech_channel_id<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let channel_id = String::deserialize(deserializer)?;
    validate_speech_channel_id(&channel_id).map_err(serde::de::Error::custom)?;
    Ok(channel_id)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VadConfig {
    #[serde(default = "default_vad_model_path")]
    pub model_path: PathBuf,
    #[serde(default = "default_vad_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_vad_threshold")]
    pub threshold: f32,
    #[serde(default = "default_vad_min_silence_duration_ms")]
    pub min_silence_duration_ms: u32,
    #[serde(default = "default_vad_min_speech_duration_ms")]
    pub min_speech_duration_ms: u32,
    #[serde(default = "default_vad_window_size")]
    pub window_size: i32,
    #[serde(default = "default_sherpa_provider")]
    pub provider: String,
    #[serde(default = "default_vad_num_threads")]
    pub num_threads: i32,
    #[serde(default)]
    pub debug: bool,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            model_path: default_vad_model_path(),
            sample_rate: default_vad_sample_rate(),
            threshold: default_vad_threshold(),
            min_silence_duration_ms: default_vad_min_silence_duration_ms(),
            min_speech_duration_ms: default_vad_min_speech_duration_ms(),
            window_size: default_vad_window_size(),
            provider: default_sherpa_provider(),
            num_threads: default_vad_num_threads(),
            debug: false,
        }
    }
}

impl VadConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.sample_rate == 16_000 && self.window_size == 512,
            "Silero VAD requires sample_rate = 16000 and window_size = 512"
        );
        anyhow::ensure!(
            self.provider == "cpu",
            "Silero VAD supports only provider = 'cpu'"
        );
        anyhow::ensure!(self.num_threads > 0, "VAD num_threads must be positive");
        anyhow::ensure!(
            self.threshold.is_finite() && self.threshold > 0.0 && self.threshold < 1.0,
            "VAD threshold must be finite and strictly between 0 and 1"
        );
        Ok(())
    }
}

fn default_vad_model_path() -> PathBuf {
    PathBuf::from("models/silero-vad/silero_vad.onnx")
}
fn default_vad_sample_rate() -> u32 {
    16_000
}
fn default_vad_threshold() -> f32 {
    0.5
}
fn default_vad_min_silence_duration_ms() -> u32 {
    700
}
fn default_vad_min_speech_duration_ms() -> u32 {
    250
}
fn default_vad_window_size() -> i32 {
    512
}
fn default_vad_num_threads() -> i32 {
    1
}

/// Local ceilings cannot be raised by a model or a remote volume change.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlaybackLimits {
    pub muted: bool,
    pub max_gain: f32,
    pub night_mode: bool,
    pub night_max_gain: f32,
}

impl Default for PlaybackLimits {
    fn default() -> Self {
        Self {
            muted: false,
            max_gain: 8.0,
            night_mode: false,
            night_max_gain: 0.25,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioConfig {
    #[serde(default)]
    pub capture_backend: AudioBackend,
    // Capture
    #[serde(default = "default_device")]
    pub capture_device: String,
    #[serde(default = "default_capture_sample_rate")]
    pub capture_sample_rate: u32,
    #[serde(default = "default_channels")]
    pub capture_channels: u16,
    #[serde(default = "default_audio_volume")]
    pub capture_volume: f32,

    #[serde(default)]
    pub playback_backend: AudioBackend,
    // Playback
    #[serde(default = "default_device")]
    pub playback_device: String,
    #[serde(default = "default_playback_sample_rate")]
    pub playback_sample_rate: u32,
    #[serde(default = "default_channels")]
    pub playback_channels: u16,
    #[serde(default = "default_audio_volume")]
    pub playback_volume: f32,
    #[serde(default)]
    pub playback_limits: PlaybackLimits,
    #[serde(default = "default_playback_buffer_ms")]
    pub playback_buffer_ms: u32,
    #[serde(default = "default_playback_target_buffer_ms")]
    pub playback_target_buffer_ms: u32,
    #[serde(default = "default_playback_max_buffer_ms")]
    pub playback_max_buffer_ms: u32,
    #[serde(default = "default_playback_command_queue_capacity")]
    pub playback_command_queue_capacity: usize,
    #[serde(default)]
    pub alsa_playback_lock_to_capture_rate: bool,
    #[serde(default)]
    pub alsa_capture_s32_alignment: AlsaCaptureS32Alignment,

    // Opus encoding
    #[serde(default = "default_opus_bitrate")]
    pub opus_bitrate: u32,
    #[serde(default = "default_opus_frame_ms")]
    pub opus_frame_ms: u32,

    // Flow control
    #[serde(default = "default_upload_buffer_frames")]
    pub upload_buffer_frames: u32,
    #[serde(default = "default_jitter_buffer_ms")]
    pub jitter_buffer_ms: u32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            capture_backend: AudioBackend::default(),
            capture_device: default_device(),
            capture_sample_rate: default_capture_sample_rate(),
            capture_channels: default_channels(),
            capture_volume: default_audio_volume(),
            playback_backend: AudioBackend::default(),
            playback_device: default_device(),
            playback_sample_rate: default_playback_sample_rate(),
            playback_channels: default_channels(),
            playback_volume: default_audio_volume(),
            playback_limits: PlaybackLimits::default(),
            playback_buffer_ms: default_playback_buffer_ms(),
            playback_target_buffer_ms: default_playback_target_buffer_ms(),
            playback_max_buffer_ms: default_playback_max_buffer_ms(),
            playback_command_queue_capacity: default_playback_command_queue_capacity(),
            alsa_playback_lock_to_capture_rate: false,
            alsa_capture_s32_alignment: AlsaCaptureS32Alignment::default(),
            opus_bitrate: default_opus_bitrate(),
            opus_frame_ms: default_opus_frame_ms(),
            upload_buffer_frames: default_upload_buffer_frames(),
            jitter_buffer_ms: default_jitter_buffer_ms(),
        }
    }
}

fn default_device() -> String {
    "default".to_string()
}
fn default_capture_sample_rate() -> u32 {
    16000
}
fn default_playback_sample_rate() -> u32 {
    24000
}
fn default_channels() -> u16 {
    1
}
fn default_audio_volume() -> f32 {
    1.0
}
fn default_playback_buffer_ms() -> u32 {
    60
}
fn default_playback_target_buffer_ms() -> u32 {
    300
}
fn default_playback_max_buffer_ms() -> u32 {
    2_000
}
fn default_playback_command_queue_capacity() -> usize {
    8
}
fn default_opus_bitrate() -> u32 {
    24000
}
fn default_opus_frame_ms() -> u32 {
    20
}
fn default_upload_buffer_frames() -> u32 {
    5
}
fn default_jitter_buffer_ms() -> u32 {
    60
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioBackend {
    #[default]
    Auto,
    Cpal,
    Alsa,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AlsaCaptureS32Alignment {
    #[default]
    Auto,
    LeftJustified,
    RightJustified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryConfig {
    #[serde(default = "default_true")]
    pub mdns_enabled: bool,
    #[serde(default = "default_mdns_service")]
    pub mdns_service_name: String,
    #[serde(default)]
    pub mdns_instance_name: Option<String>,

    #[serde(default)]
    pub ble_provision_enabled: bool,
    #[serde(default = "default_ble_timeout")]
    pub ble_provision_timeout_sec: u64,

    #[serde(default = "default_true")]
    pub require_physical_confirm: bool,
    #[serde(default = "default_max_bind_attempts")]
    pub max_bind_attempts: u32,
    #[serde(default = "default_lockout_duration")]
    pub lockout_duration_sec: u64,

    #[serde(default = "default_reconnect_interval")]
    pub reconnect_interval_sec: u64,
    #[serde(default = "default_reconnect_max_backoff")]
    pub reconnect_max_backoff_sec: u64,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            mdns_enabled: default_true(),
            mdns_service_name: default_mdns_service(),
            mdns_instance_name: None,
            ble_provision_enabled: true,
            ble_provision_timeout_sec: default_ble_timeout(),
            require_physical_confirm: default_true(),
            max_bind_attempts: default_max_bind_attempts(),
            lockout_duration_sec: default_lockout_duration(),
            reconnect_interval_sec: default_reconnect_interval(),
            reconnect_max_backoff_sec: default_reconnect_max_backoff(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HmmdMmWaveConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_hmmd_serial_path")]
    pub serial_path: PathBuf,
    #[serde(default = "default_hmmd_baud_rate")]
    pub baud_rate: u32,
    #[serde(default = "default_hmmd_sensor_prefix")]
    pub sensor_prefix: String,
    #[serde(default = "default_true")]
    pub configure_report_mode: bool,
    #[serde(default = "default_hmmd_read_timeout_ms")]
    pub read_timeout_ms: u64,
    #[serde(default = "default_hmmd_reconnect_delay_ms")]
    pub reconnect_delay_ms: u64,
    #[serde(default = "default_hmmd_stale_after_ms")]
    pub stale_after_ms: u64,
    #[serde(default)]
    pub debug: bool,
}

impl Default for HmmdMmWaveConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            serial_path: default_hmmd_serial_path(),
            baud_rate: default_hmmd_baud_rate(),
            sensor_prefix: default_hmmd_sensor_prefix(),
            configure_report_mode: true,
            read_timeout_ms: default_hmmd_read_timeout_ms(),
            reconnect_delay_ms: default_hmmd_reconnect_delay_ms(),
            stale_after_ms: default_hmmd_stale_after_ms(),
            debug: false,
        }
    }
}

fn default_hmmd_serial_path() -> PathBuf {
    PathBuf::from("/dev/ttyAMA0")
}
fn default_hmmd_baud_rate() -> u32 {
    115_200
}
fn default_hmmd_sensor_prefix() -> String {
    "hmmd".to_string()
}
fn default_hmmd_read_timeout_ms() -> u64 {
    200
}
fn default_hmmd_reconnect_delay_ms() -> u64 {
    1_000
}
fn default_hmmd_stale_after_ms() -> u64 {
    3_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_motion_neck_config_file")]
    pub neck_config_file: PathBuf,
    #[serde(default = "default_motion_animation_dir")]
    pub animation_dir: PathBuf,
    /// Reviewed local pins; remote settings cannot change this trust catalog.
    #[serde(default)]
    pub approved_animations: Vec<alia_core::embodiment::motion::MotionAnimationAsset>,
    #[serde(default = "default_motion_servo_count")]
    pub servo_count: usize,
    #[serde(default = "default_motion_servo_backend")]
    pub servo_backend: String,
    #[serde(default = "default_motion_serial_path")]
    pub serial_path: PathBuf,
    #[serde(default = "default_motion_serial_baud_rate")]
    pub serial_baud_rate: u32,
    #[serde(default = "default_motion_serial_startup_delay_ms")]
    pub serial_startup_delay_ms: u64,
    #[serde(default = "default_motion_i2c_device")]
    pub i2c_device: PathBuf,
    #[serde(default = "default_motion_pca9685_addresses")]
    pub pca9685_addresses: Vec<u16>,
    #[serde(default = "default_motion_pca_frequency_hz")]
    pub pca_frequency_hz: u16,
    #[serde(default = "default_motion_min_pulse_us")]
    pub min_pulse_us: u16,
    #[serde(default = "default_motion_max_pulse_us")]
    pub max_pulse_us: u16,
    #[serde(default)]
    pub hardware_enabled: bool,
    /// Local operator confirmation of calibration on the actual mechanism.
    /// A parseable bundled matrix alone does not authorize native movement.
    #[serde(default)]
    pub calibration_confirmed: bool,
    #[serde(default = "default_motion_fps")]
    pub fps: u32,
    #[serde(default = "default_motion_center_angle")]
    pub center_angle: f32,
    #[serde(default = "default_motion_max_servo_speed_deg_per_sec")]
    pub max_servo_speed_deg_per_sec: f32,
    #[serde(default = "default_motion_face_max_yaw")]
    pub face_max_yaw: f32,
    #[serde(default = "default_motion_face_max_pitch")]
    pub face_max_pitch: f32,
    #[serde(default = "default_motion_face_deadzone")]
    pub face_deadzone: f32,
    #[serde(default = "default_motion_face_smooth_alpha")]
    pub face_smooth_alpha: f32,
    #[serde(default)]
    pub face_center_offset_x: f32,
    #[serde(default)]
    pub face_center_offset_y: f32,
    #[serde(default)]
    pub face_camera_roll_deg: f32,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            neck_config_file: default_motion_neck_config_file(),
            animation_dir: default_motion_animation_dir(),
            approved_animations: Vec::new(),
            servo_count: default_motion_servo_count(),
            servo_backend: default_motion_servo_backend(),
            serial_path: default_motion_serial_path(),
            serial_baud_rate: default_motion_serial_baud_rate(),
            serial_startup_delay_ms: default_motion_serial_startup_delay_ms(),
            i2c_device: default_motion_i2c_device(),
            pca9685_addresses: default_motion_pca9685_addresses(),
            pca_frequency_hz: default_motion_pca_frequency_hz(),
            min_pulse_us: default_motion_min_pulse_us(),
            max_pulse_us: default_motion_max_pulse_us(),
            hardware_enabled: false,
            calibration_confirmed: false,
            fps: default_motion_fps(),
            center_angle: default_motion_center_angle(),
            max_servo_speed_deg_per_sec: default_motion_max_servo_speed_deg_per_sec(),
            face_max_yaw: default_motion_face_max_yaw(),
            face_max_pitch: default_motion_face_max_pitch(),
            face_deadzone: default_motion_face_deadzone(),
            face_smooth_alpha: default_motion_face_smooth_alpha(),
            face_center_offset_x: 0.0,
            face_center_offset_y: 0.0,
            face_camera_roll_deg: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisionConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_vision_camera_index")]
    pub camera_index: i32,
    #[serde(default = "default_vision_camera_width")]
    pub camera_width: i32,
    #[serde(default = "default_vision_camera_height")]
    pub camera_height: i32,
    #[serde(default = "default_vision_capture_fps")]
    pub capture_fps: f64,
    #[serde(default = "default_vision_detector_fps")]
    pub detector_fps: u32,
    #[serde(default = "default_vision_yunet_model_path")]
    pub yunet_model_path: PathBuf,
    #[serde(default = "default_vision_input_width")]
    pub input_width: i32,
    #[serde(default = "default_vision_input_height")]
    pub input_height: i32,
    #[serde(default = "default_vision_score_threshold")]
    pub score_threshold: f32,
    #[serde(default = "default_vision_nms_threshold")]
    pub nms_threshold: f32,
    #[serde(default = "default_vision_top_k")]
    pub top_k: i32,
    #[serde(default = "default_vision_min_motion_interval_ms")]
    pub min_motion_interval_ms: u64,
    #[serde(default = "default_vision_min_face_delta_px")]
    pub min_face_delta_px: f32,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            camera_index: default_vision_camera_index(),
            camera_width: default_vision_camera_width(),
            camera_height: default_vision_camera_height(),
            capture_fps: default_vision_capture_fps(),
            detector_fps: default_vision_detector_fps(),
            yunet_model_path: default_vision_yunet_model_path(),
            input_width: default_vision_input_width(),
            input_height: default_vision_input_height(),
            score_threshold: default_vision_score_threshold(),
            nms_threshold: default_vision_nms_threshold(),
            top_k: default_vision_top_k(),
            min_motion_interval_ms: default_vision_min_motion_interval_ms(),
            min_face_delta_px: default_vision_min_face_delta_px(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisionDebugConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_vision_debug_bind_addr")]
    pub bind_addr: String,
    #[serde(default = "default_vision_debug_stream_fps")]
    pub stream_fps: u32,
    #[serde(default = "default_vision_debug_jpeg_quality")]
    pub jpeg_quality: i32,
    #[serde(default = "default_true")]
    pub draw_overlay: bool,
}

impl Default for VisionDebugConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: default_vision_debug_bind_addr(),
            stream_fps: default_vision_debug_stream_fps(),
            jpeg_quality: default_vision_debug_jpeg_quality(),
            draw_overlay: true,
        }
    }
}

fn default_motion_neck_config_file() -> PathBuf {
    PathBuf::from("../packages/alia-embedded/assets/neck/controller/neck_matrix_config.json")
}
fn default_motion_animation_dir() -> PathBuf {
    PathBuf::from("../packages/alia-embedded/assets/neck/anim_data")
}
fn default_motion_servo_count() -> usize {
    8
}
fn default_motion_servo_backend() -> String {
    "serial".to_string()
}
fn default_motion_serial_path() -> PathBuf {
    PathBuf::from("/dev/ttyACM0")
}
fn default_motion_serial_baud_rate() -> u32 {
    115_200
}
fn default_motion_serial_startup_delay_ms() -> u64 {
    2_000
}
fn default_motion_i2c_device() -> PathBuf {
    PathBuf::from("/dev/i2c-1")
}
fn default_motion_pca9685_addresses() -> Vec<u16> {
    vec![0x40]
}
fn default_motion_pca_frequency_hz() -> u16 {
    50
}
fn default_motion_min_pulse_us() -> u16 {
    500
}
fn default_motion_max_pulse_us() -> u16 {
    2500
}
fn default_motion_fps() -> u32 {
    30
}
fn default_motion_center_angle() -> f32 {
    90.0
}
fn default_motion_max_servo_speed_deg_per_sec() -> f32 {
    60.0
}
fn default_motion_face_max_yaw() -> f32 {
    25.0
}
fn default_motion_face_max_pitch() -> f32 {
    18.0
}
fn default_motion_face_deadzone() -> f32 {
    0.04
}
fn default_motion_face_smooth_alpha() -> f32 {
    0.2
}
fn default_vision_camera_index() -> i32 {
    0
}
fn default_vision_camera_width() -> i32 {
    640
}
fn default_vision_camera_height() -> i32 {
    480
}
fn default_vision_capture_fps() -> f64 {
    30.0
}
fn default_vision_detector_fps() -> u32 {
    12
}
fn default_vision_yunet_model_path() -> PathBuf {
    PathBuf::from("models/vision/face_detection_yunet_2023mar.onnx")
}
fn default_vision_input_width() -> i32 {
    320
}
fn default_vision_input_height() -> i32 {
    320
}
fn default_vision_score_threshold() -> f32 {
    0.75
}
fn default_vision_nms_threshold() -> f32 {
    0.3
}
fn default_vision_top_k() -> i32 {
    256
}
fn default_vision_min_motion_interval_ms() -> u64 {
    80
}
fn default_vision_min_face_delta_px() -> f32 {
    6.0
}
fn default_vision_debug_bind_addr() -> String {
    "127.0.0.1:50052".to_string()
}
fn default_vision_debug_stream_fps() -> u32 {
    5
}
fn default_vision_debug_jpeg_quality() -> i32 {
    75
}

fn default_true() -> bool {
    true
}
fn default_mdns_service() -> String {
    "_alia-embedded._tcp".to_string()
}
fn default_ble_timeout() -> u64 {
    300
}
fn default_max_bind_attempts() -> u32 {
    3
}
fn default_lockout_duration() -> u64 {
    600
}
fn default_reconnect_interval() -> u64 {
    5
}
fn default_reconnect_max_backoff() -> u64 {
    60
}

/// Configuration for a direct (keyword → local audio) response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectResponseConfig {
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub audio: PathBuf,
    #[serde(default)]
    pub audio_variants: Vec<DirectResponseAudioConfig>,
    #[serde(default)]
    pub action: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectResponseAudioConfig {
    pub audio: PathBuf,
    #[serde(default = "default_direct_response_weight")]
    pub weight: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectResponseDefaultsConfig {
    #[serde(default = "default_direct_response_audio_dir")]
    pub audio_dir: PathBuf,
}

impl Default for DirectResponseDefaultsConfig {
    fn default() -> Self {
        Self {
            audio_dir: default_direct_response_audio_dir(),
        }
    }
}

fn default_direct_response_audio_dir() -> PathBuf {
    PathBuf::from("run/direct-responses")
}

fn default_direct_response_weight() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RuntimeConfigMeta {
    #[serde(default)]
    pub provisioned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct EmbeddedRuntimeSettings {
    #[serde(default)]
    pub modules: ModulesConfig,
    #[serde(default)]
    pub device_runtime: DeviceRuntimeConfig,
    #[serde(default)]
    pub runtime: RuntimeConfigMeta,
    #[serde(default)]
    pub identity: IdentityConfig,
    #[serde(default)]
    pub wakeword: WakewordConfig,
    #[serde(default)]
    pub r1: R1Config,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub speech: SpeechConfig,
    #[serde(default)]
    pub vad: VadConfig,
    #[serde(default)]
    pub discovery: DiscoveryConfig,
    #[serde(default)]
    pub hmmd_mmwave: HmmdMmWaveConfig,
    #[serde(default)]
    pub motion: MotionConfig,
    #[serde(default)]
    pub vision: VisionConfig,
    #[serde(default)]
    pub vision_debug: VisionDebugConfig,
    #[serde(default)]
    pub direct_response_defaults: DirectResponseDefaultsConfig,
    #[serde(default)]
    pub dev: DevConfig,
}

impl Default for EmbeddedConfig {
    fn default() -> Self {
        Self {
            modules: ModulesConfig::default(),
            device_runtime: DeviceRuntimeConfig::default(),
            identity: IdentityConfig::default(),
            wakeword: WakewordConfig::default(),
            r1: R1Config::default(),
            speech: SpeechConfig::default(),
            vad: VadConfig::default(),
            audio: AudioConfig::default(),
            discovery: DiscoveryConfig::default(),
            hmmd_mmwave: HmmdMmWaveConfig::default(),
            motion: MotionConfig::default(),
            vision: VisionConfig::default(),
            vision_debug: VisionDebugConfig::default(),
            direct_response_defaults: DirectResponseDefaultsConfig::default(),
            dev: DevConfig::default(),
            direct_response: Vec::new(),
            config_path: PathBuf::new(),
            provisioning_mode: true,
        }
    }
}

impl EmbeddedConfig {
    pub fn apply_runtime_settings(&mut self, runtime: EmbeddedRuntimeSettings) {
        self.modules = runtime.modules;
        self.device_runtime = runtime.device_runtime;
        self.identity = runtime.identity;
        self.wakeword = runtime.wakeword;
        self.r1 = runtime.r1;
        self.audio = runtime.audio;
        self.speech = runtime.speech;
        self.vad = runtime.vad;
        self.discovery = runtime.discovery;
        self.hmmd_mmwave = runtime.hmmd_mmwave;
        self.motion = runtime.motion;
        self.vision = runtime.vision;
        self.vision_debug = runtime.vision_debug;
        self.direct_response_defaults = runtime.direct_response_defaults;
        self.dev = runtime.dev;
        self.provisioning_mode = !runtime.runtime.provisioned;
    }

    pub fn runtime_settings(&self) -> EmbeddedRuntimeSettings {
        EmbeddedRuntimeSettings {
            modules: self.modules.clone(),
            device_runtime: self.device_runtime.clone(),
            runtime: RuntimeConfigMeta {
                provisioned: !self.provisioning_mode,
            },
            identity: self.identity.clone(),
            wakeword: self.wakeword.clone(),
            r1: self.r1.clone(),
            audio: self.audio.clone(),
            speech: self.speech.clone(),
            vad: self.vad.clone(),
            discovery: self.discovery.clone(),
            hmmd_mmwave: self.hmmd_mmwave.clone(),
            motion: self.motion.clone(),
            vision: self.vision.clone(),
            vision_debug: self.vision_debug.clone(),
            direct_response_defaults: self.direct_response_defaults.clone(),
            dev: self.dev.clone(),
        }
    }
}
