#![forbid(unsafe_code)]

//! Isolated hardware telemetry service for OpenNotch's `IslandState::GameStrip`.
//!
//! Strictly follows the zero-idle-CPU rule: sleeps passively on `watch::Receiver<IslandState>`
//! whenever the island is not in `GameStrip`, and samples CPU, RAM, and optional NVIDIA NVML
//! GPU metrics once per second only while `GameStrip` is active.

pub mod assistant;
pub mod error;
pub mod local_llm;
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
pub use local_llm::{
    check_required_disk_space, default_llm_models_dir, download_local_llm_assets,
    is_llama_server_installed, is_local_llm_ready, remove_local_llm_files,
    resolve_active_gguf_path, LlmChildJobBinder, LocalLlmDownloadProgress, LocalLlmManager,
    LocalLlmManagerConfig, DEFAULT_GGUF_BYTES, DEFAULT_GGUF_FILE_NAME, DEFAULT_GGUF_SHA256,
    DEFAULT_GGUF_URL, LLAMA_REQUIRED_DLLS, LLAMA_SERVER_EXE_NAME, LLAMA_SERVER_ZIP_BYTES,
    LLAMA_SERVER_ZIP_SHA256, LLAMA_SERVER_ZIP_URL, LOCAL_LLM_DOWNLOAD_CANCELLED_ERR,
    LOCAL_LLM_NOT_INSTALLED_ERR, MIN_FREE_DISK_BYTES_FULL_INSTALL,
    MIN_FREE_DISK_BYTES_RUNTIME_ONLY,
};
pub use sampler::{
    bytes_per_sec_to_mbps, bytes_to_gb_tenths, clamp_percent_f32, clamp_percent_u32, clamp_temp_c,
    compute_ram_percent, should_sample_for_state, HardwareSampler, SystemHardwareSampler,
};
pub use service::{StatsHandle, StatsService, DEFAULT_SAMPLE_INTERVAL};
pub use updater::{
    build_installer_args, check_latest_release, download_and_verify_installer,
    execute_installer_handoff, launch_silent_installer, parse_github_release_json,
};
pub use weather::{
    fetch_weather_once, normalize_weather_city, parse_forecast_json,
    parse_geocoding_candidates_json, resolve_assistant_weather, resolve_assistant_weather_live,
    search_locations, should_fetch_weather, AssistantWeatherResolution, OpenMeteoFetcher,
    WeatherFetcher, WeatherWatcher, ASSISTANT_WEATHER_TIMEOUT, WEATHER_REFRESH_INTERVAL,
    WEATHER_RETRY_INTERVAL,
};
