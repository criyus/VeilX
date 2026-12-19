#![forbid(unsafe_code)]

//! Isolated hardware telemetry service for OpenNotch's `IslandState::GameStrip`.
//!
//! Strictly follows the zero-idle-CPU rule: sleeps passively on `watch::Receiver<IslandState>`
//! whenever the island is not in `GameStrip`, and samples CPU, RAM, and optional NVIDIA NVML
//! GPU metrics once per second only while `GameStrip` is active.

pub mod assistant;
pub mod error;
pub mod sampler;
pub mod service;
pub mod updater;
pub mod weather;

pub use assistant::{
    build_chat_completions_url, build_chat_request_body, extract_openai_message_content,
    list_local_models, list_provider_models, normalize_model_id, parse_ollama_tags_json,
    parse_openai_models_json, send_assistant_prompt, test_assistant_profile,
    uses_anthropic_headers, AssistantCallSuccess, AssistantRequestTarget, AssistantTestResult,
};
pub use error::StatsError;
pub use sampler::{
    bytes_per_sec_to_mbps, bytes_to_gb_tenths, clamp_percent_f32, clamp_percent_u32, clamp_temp_c,
    compute_ram_percent, should_sample_for_state, HardwareSampler, SystemHardwareSampler,
};
pub use service::{StatsHandle, StatsService, DEFAULT_SAMPLE_INTERVAL};
pub use updater::{
    check_latest_release, download_and_verify_installer, launch_silent_installer,
    parse_github_release_json,
};
pub use weather::{
    fetch_weather_once, normalize_weather_city, parse_forecast_json,
    parse_geocoding_candidates_json, search_locations, should_fetch_weather, OpenMeteoFetcher,
    WeatherFetcher, WeatherWatcher, WEATHER_REFRESH_INTERVAL, WEATHER_RETRY_INTERVAL,
};
