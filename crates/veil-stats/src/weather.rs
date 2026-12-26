use std::time::Duration;

use veil_core::{
    fold_turkish_lower, map_wmo_code_with_context, AppConfig, IdleDisplayMode, IslandCommand,
    IslandEvent, WeatherLocationCandidate, WeatherSnapshot, DEFAULT_WEATHER_CITY,
};
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, trace, warn};

use crate::error::StatsError;

/// Refresh interval after a successful Open-Meteo weather query (30 minutes).
pub const WEATHER_REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Retry backoff interval after a failed network/geocoding query (5 minutes).
pub const WEATHER_RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Bounded HTTP timeout for on-demand assistant weather queries (5 seconds).
pub const ASSISTANT_WEATHER_TIMEOUT: Duration = Duration::from_secs(5);

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const GEOCODING_ENDPOINT: &str = "https://geocoding-api.open-meteo.com/v1/search";
const FORECAST_ENDPOINT: &str = "https://api.open-meteo.com/v1/forecast";

/// Returns `true` when the active idle display mode requires live weather queries.
pub const fn should_fetch_weather(mode: IdleDisplayMode) -> bool {
    mode.shows_weather()
}

/// Normalizes a configured city string into a non-empty display label and case-insensitive cache key.
pub fn normalize_weather_city(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    let display = if trimmed.is_empty() {
        DEFAULT_WEATHER_CITY.to_owned()
    } else {
        trimmed.to_owned()
    };
    let key = display.to_lowercase();
    (display, key)
}

/// Blocking weather provider abstraction (enables deterministic offline unit testing).
pub trait WeatherFetcher: Send + 'static {
    /// Fetches the current weather snapshot for `city`, returning `None` on any error.
    fn fetch_city(&mut self, city: &str) -> Option<WeatherSnapshot>;

    /// Fetches the current weather snapshot using cached `(lat, lon)` coordinates directly when
    /// available, skipping geocoding; falls back to `fetch_city` when `coords` is `None`.
    fn fetch_location(
        &mut self,
        city: &str,
        coords: Option<(f64, f64)>,
    ) -> Option<WeatherSnapshot> {
        let _ = coords;
        self.fetch_city(city)
    }
}

#[derive(Debug, Clone)]
struct CachedCoords {
    city_key: String,
    resolved_city: String,
    latitude: f64,
    longitude: f64,
}

#[derive(Debug, Deserialize)]
struct GeocodingResponse {
    results: Option<Vec<GeocodingResult>>,
}

#[derive(Debug, Deserialize)]
struct GeocodingResult {
    name: Option<String>,
    admin1: Option<String>,
    country: Option<String>,
    country_code: Option<String>,
    latitude: f64,
    longitude: f64,
}

/// Parses an Open-Meteo Geocoding JSON body into valid [`WeatherLocationCandidate`] entries.
pub fn parse_geocoding_candidates_json(body: &str) -> Vec<WeatherLocationCandidate> {
    let parsed: GeocodingResponse = match serde_json::from_str(body) {
        Ok(data) => data,
        Err(err) => {
            warn!(error = %err, "failed to parse Open-Meteo geocoding search JSON");
            return Vec::new();
        }
    };

    parsed
        .results
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| {
            if !item.latitude.is_finite()
                || !item.longitude.is_finite()
                || !(-90.0..=90.0).contains(&item.latitude)
                || !(-180.0..=180.0).contains(&item.longitude)
            {
                return None;
            }
            let name = item.name?.trim().to_owned();
            if name.is_empty() {
                return None;
            }
            let admin1 = item
                .admin1
                .as_deref()
                .map(str::trim)
                .filter(|adm| !adm.is_empty())
                .map(str::to_owned);
            let country = item.country.unwrap_or_default().trim().to_owned();
            let country_code = item
                .country_code
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase();

            Some(WeatherLocationCandidate {
                name,
                admin1,
                country,
                country_code,
                lat: item.latitude,
                lon: item.longitude,
            })
        })
        .collect()
}

/// Queries Open-Meteo Geocoding API (`count=5&language=tr&format=json`) for a city or country.
///
/// Never performs network I/O when `query.trim()` has fewer than 2 characters.
pub fn search_locations(query: &str) -> Vec<WeatherLocationCandidate> {
    let trimmed = query.trim();
    if trimmed.chars().count() < 2 {
        return Vec::new();
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(HTTP_TIMEOUT)
        .timeout_read(HTTP_TIMEOUT)
        .timeout(HTTP_TIMEOUT)
        .build();

    let response = match agent
        .get(GEOCODING_ENDPOINT)
        .query("name", trimmed)
        .query("count", "5")
        .query("language", "tr")
        .query("format", "json")
        .call()
    {
        Ok(resp) => resp,
        Err(err) => {
            warn!(query = %trimmed, error = %err, "Open-Meteo location search request failed");
            return Vec::new();
        }
    };

    let body = match response.into_string() {
        Ok(text) => text,
        Err(err) => {
            warn!(query = %trimmed, error = %err, "failed to read Open-Meteo location search body");
            return Vec::new();
        }
    };

    parse_geocoding_candidates_json(&body)
}

#[derive(Debug, Deserialize)]
struct ForecastResponse {
    current: Option<ForecastCurrent>,
    daily: Option<ForecastDaily>,
}

#[derive(Debug, Deserialize)]
struct ForecastCurrent {
    temperature_2m: f64,
    weather_code: u32,
    #[serde(default)]
    is_day: Option<u8>,
    #[serde(default)]
    wind_speed_10m: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ForecastDaily {
    temperature_2m_max: Option<Vec<f64>>,
    temperature_2m_min: Option<Vec<f64>>,
}

/// Lightweight, OpenSSL-free (rustls via `ureq`) Open-Meteo weather client with in-memory
/// geocoding cache so coordinates are resolved only once per city name.
pub struct OpenMeteoFetcher {
    agent: ureq::Agent,
    cached_coords: Option<CachedCoords>,
}

impl Default for OpenMeteoFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenMeteoFetcher {
    /// Creates a new Open-Meteo client with conservative connect/read timeouts.
    pub fn new() -> Self {
        Self::with_timeout(HTTP_TIMEOUT)
    }

    /// Creates a new Open-Meteo client with a custom connect/read timeout.
    pub fn with_timeout(timeout: Duration) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(timeout)
            .timeout_read(timeout)
            .timeout(timeout)
            .build();
        Self {
            agent,
            cached_coords: None,
        }
    }

    fn resolve_coords(&mut self, city: &str) -> Option<CachedCoords> {
        let (city_label, key) = normalize_weather_city(city);
        if let Some(cached) = self.cached_coords.as_ref() {
            if cached.city_key == key {
                return Some(cached.clone());
            }
        }

        let response = match self
            .agent
            .get(GEOCODING_ENDPOINT)
            .query("name", &city_label)
            .query("count", "1")
            .call()
        {
            Ok(resp) => resp,
            Err(err) => {
                warn!(city = %city_label, error = %err, "Open-Meteo geocoding request failed");
                return None;
            }
        };

        let body = match response.into_string() {
            Ok(text) => text,
            Err(err) => {
                warn!(city = %city_label, error = %err, "failed to read Open-Meteo geocoding body");
                return None;
            }
        };

        let parsed: GeocodingResponse = match serde_json::from_str(&body) {
            Ok(data) => data,
            Err(err) => {
                warn!(city = %city_label, error = %err, "failed to parse Open-Meteo geocoding JSON");
                return None;
            }
        };

        let first = parsed.results.and_then(|mut list| {
            if list.is_empty() {
                None
            } else {
                Some(list.remove(0))
            }
        })?;

        if !first.latitude.is_finite() || !first.longitude.is_finite() {
            return None;
        }

        let resolved_city = first
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or(city_label);

        let coords = CachedCoords {
            city_key: key,
            resolved_city,
            latitude: first.latitude,
            longitude: first.longitude,
        };
        self.cached_coords = Some(coords.clone());
        debug!(
            city = %coords.resolved_city,
            lat = coords.latitude,
            lon = coords.longitude,
            "cached Open-Meteo coordinates for city"
        );
        Some(coords)
    }

    fn fetch_forecast(&self, coords: &CachedCoords) -> Option<WeatherSnapshot> {
        let lat_str = format!("{:.4}", coords.latitude);
        let lon_str = format!("{:.4}", coords.longitude);

        let response = match self
            .agent
            .get(FORECAST_ENDPOINT)
            .query("latitude", &lat_str)
            .query("longitude", &lon_str)
            .query("current", "temperature_2m,weather_code,is_day,wind_speed_10m")
            .query("daily", "temperature_2m_max,temperature_2m_min")
            .query("forecast_days", "1")
            .query("timezone", "auto")
            .call()
        {
            Ok(resp) => resp,
            Err(err) => {
                warn!(city = %coords.resolved_city, error = %err, "Open-Meteo forecast request failed");
                return None;
            }
        };

        let body = match response.into_string() {
            Ok(text) => text,
            Err(err) => {
                warn!(city = %coords.resolved_city, error = %err, "failed to read Open-Meteo forecast body");
                return None;
            }
        };

        parse_forecast_json(&body, &coords.resolved_city)
    }
}

impl WeatherFetcher for OpenMeteoFetcher {
    fn fetch_city(&mut self, city: &str) -> Option<WeatherSnapshot> {
        let coords = self.resolve_coords(city)?;
        self.fetch_forecast(&coords)
    }

    fn fetch_location(
        &mut self,
        city: &str,
        coords: Option<(f64, f64)>,
    ) -> Option<WeatherSnapshot> {
        if let Some((latitude, longitude)) = coords {
            if latitude.is_finite()
                && longitude.is_finite()
                && (-90.0..=90.0).contains(&latitude)
                && (-180.0..=180.0).contains(&longitude)
            {
                let (resolved_city, city_key) = normalize_weather_city(city);
                let direct = CachedCoords {
                    city_key,
                    resolved_city,
                    latitude,
                    longitude,
                };
                return self.fetch_forecast(&direct);
            }
        }
        self.fetch_city(city)
    }
}

/// Parses an Open-Meteo `/v1/forecast` JSON response into a [`WeatherSnapshot`].
pub fn parse_forecast_json(body: &str, city: &str) -> Option<WeatherSnapshot> {
    let parsed: ForecastResponse = match serde_json::from_str(body) {
        Ok(data) => data,
        Err(err) => {
            warn!(city, error = %err, "failed to parse Open-Meteo forecast JSON");
            return None;
        }
    };
    let current = parsed.current?;
    if !current.temperature_2m.is_finite() {
        return None;
    }

    let rounded = current.temperature_2m.round().clamp(-99.0, 99.0);
    let temp_c = rounded as i8;
    let wmo_code = u8::try_from(current.weather_code).unwrap_or(3);
    let kind = map_wmo_code_with_context(
        wmo_code,
        current.is_day.map(|v| v != 0),
        current.wind_speed_10m,
    );

    let high_c = parsed
        .daily
        .as_ref()
        .and_then(|d| d.temperature_2m_max.as_ref())
        .and_then(|list| list.first().copied())
        .filter(|v| v.is_finite())
        .map(|v| v.round().clamp(-99.0, 99.0) as i8);
    let low_c = parsed
        .daily
        .as_ref()
        .and_then(|d| d.temperature_2m_min.as_ref())
        .and_then(|list| list.first().copied())
        .filter(|v| v.is_finite())
        .map(|v| v.round().clamp(-99.0, 99.0) as i8);

    Some(WeatherSnapshot {
        temp_c,
        kind,
        city: city.to_owned(),
        high_c,
        low_c,
    })
}

/// Performs a single on-demand blocking Open-Meteo weather query (for lazy Widgets tab load when
/// `idle_display` is `Minimal` or `Clock` so zero background traffic occurs while idle).
pub fn fetch_weather_once(city: &str, coords: Option<(f64, f64)>) -> Option<WeatherSnapshot> {
    let mut fetcher = OpenMeteoFetcher::new();
    fetcher.fetch_location(city, coords)
}

/// Result of resolving weather for an Assistant query (independent of dock/widget visibility).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantWeatherResolution {
    pub snapshot: WeatherSnapshot,
    /// `true` when answered from the fresh in-memory cache with zero network traffic.
    pub from_cache: bool,
    /// `true` when the resolved weather corresponds to the user's configured default city.
    pub is_default_city: bool,
}

/// Resolves weather for an Assistant query completely independently of `IdleDisplayMode` or
/// Weather widget visibility:
/// - Reuses `cached` when fresh (`cache_age < max_cache_age`) and matching the requested/default city.
/// - Otherwise (e.g. `cached` is `None` in "Sadece Gözler" mode, stale, or user asked for a
///   specific city like `"Kozan"`), fetches on-demand via `fetcher`.
pub fn resolve_assistant_weather<F: WeatherFetcher>(
    cached: Option<&WeatherSnapshot>,
    cache_age: Option<Duration>,
    requested_city: Option<&str>,
    default_city: &str,
    default_coords: Option<(f64, f64)>,
    max_cache_age: Duration,
    fetcher: &mut F,
) -> Option<AssistantWeatherResolution> {
    let (default_display, _) = normalize_weather_city(default_city);
    let default_key = fold_turkish_lower(&default_display);

    let req_trimmed = requested_city
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let target_is_default = match req_trimmed {
        None => true,
        Some(city) => fold_turkish_lower(city) == default_key,
    };

    let cache_fresh = cache_age.is_some_and(|age| age < max_cache_age);
    if let Some(snap) = cached {
        if cache_fresh {
            let snap_key = fold_turkish_lower(&snap.city);
            let matches_request = match req_trimmed {
                None => snap_key == default_key || snap.city.trim().is_empty(),
                Some(city) => snap_key == fold_turkish_lower(city),
            };
            if matches_request {
                return Some(AssistantWeatherResolution {
                    snapshot: snap.clone(),
                    from_cache: true,
                    is_default_city: target_is_default,
                });
            }
        }
    }

    let fetched = if target_is_default {
        fetcher.fetch_location(&default_display, default_coords)
    } else if let Some(city) = req_trimmed {
        fetcher.fetch_city(city)
    } else {
        None
    };

    fetched.map(|snapshot| AssistantWeatherResolution {
        snapshot,
        from_cache: false,
        is_default_city: target_is_default,
    })
}

/// Live Open-Meteo wrapper around [`resolve_assistant_weather`] with a bounded 5-second timeout.
pub fn resolve_assistant_weather_live(
    cached: Option<&WeatherSnapshot>,
    cache_age: Option<Duration>,
    requested_city: Option<&str>,
    default_city: &str,
    default_coords: Option<(f64, f64)>,
) -> Option<AssistantWeatherResolution> {
    let mut fetcher = OpenMeteoFetcher::with_timeout(ASSISTANT_WEATHER_TIMEOUT);
    resolve_assistant_weather(
        cached,
        cache_age,
        requested_city,
        default_city,
        default_coords,
        WEATHER_REFRESH_INTERVAL,
        &mut fetcher,
    )
}

/// Zero-unnecessary-traffic background weather watcher for the idle `Collapsed` pill.
///
/// Sleeps passively with zero network requests whenever `idle_display` is `Minimal` or `Clock`.
/// When `Weather` or `ClockAndWeather` is active, fetches Open-Meteo once every 30 minutes
/// (5-minute retry on error) and wakes immediately if `weather_city` or `idle_display` changes.
pub struct WeatherWatcher {
    task: Option<JoinHandle<()>>,
}

impl WeatherWatcher {
    /// Spawns the weather watcher on the current Tokio runtime.
    pub fn start(
        config_rx: watch::Receiver<AppConfig>,
        event_tx: mpsc::Sender<IslandEvent>,
        command_rx: broadcast::Receiver<IslandCommand>,
    ) -> Result<Self, StatsError> {
        let handle =
            tokio::runtime::Handle::try_current().map_err(|_| StatsError::NoTokioRuntime)?;
        let task = handle.spawn(Self::run_with_fetcher(
            config_rx,
            event_tx,
            command_rx,
            OpenMeteoFetcher::new(),
            WEATHER_REFRESH_INTERVAL,
            WEATHER_RETRY_INTERVAL,
        ));
        Ok(Self { task: Some(task) })
    }

    /// Awaits clean completion of the background weather task (after `IslandCommand::Quit`).
    pub async fn join(mut self) {
        if let Some(task) = self.task.take() {
            if let Err(err) = task.await {
                warn!(error = %err, "weather watcher task ended abnormally");
            }
        }
    }

    /// Aborts the background weather task immediately if still running.
    pub fn abort(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }

    /// Drives the weather watcher loop with a custom [`WeatherFetcher`] and intervals (for tests).
    pub async fn run_with_fetcher<F: WeatherFetcher>(
        mut config_rx: watch::Receiver<AppConfig>,
        event_tx: mpsc::Sender<IslandEvent>,
        mut command_rx: broadcast::Receiver<IslandCommand>,
        fetcher: F,
        refresh_interval: Duration,
        retry_interval: Duration,
    ) {
        info!("weather watcher started (zero network traffic while idle_display is Minimal/Clock)");
        let mut fetcher_slot = Some(fetcher);

        loop {
            // Passive zero-network sleep whenever weather display is disabled.
            while !should_fetch_weather(config_rx.borrow_and_update().appearance.idle_display) {
                tokio::select! {
                    biased;
                    cmd = command_rx.recv() => {
                        if should_stop_on_command(cmd) {
                            debug!("weather watcher stopping while idle");
                            return;
                        }
                    }
                    changed = config_rx.changed() => {
                        if changed.is_err() {
                            debug!("config watch channel closed; stopping weather watcher");
                            return;
                        }
                    }
                }
            }

            let (active_city, active_city_key, active_coords) = {
                let cfg = config_rx.borrow_and_update();
                let (city, key) = normalize_weather_city(&cfg.appearance.weather_city);
                let coords = cfg.appearance.weather_lat.zip(cfg.appearance.weather_lon);
                (city, key, coords)
            };

            let Some(mut active_fetcher) = fetcher_slot.take() else {
                return;
            };
            let city_for_task = active_city.clone();
            let snapshot = match tokio::task::spawn_blocking(move || {
                let result = active_fetcher.fetch_location(&city_for_task, active_coords);
                (active_fetcher, result)
            })
            .await
            {
                Ok((returned_fetcher, result)) => {
                    fetcher_slot = Some(returned_fetcher);
                    result
                }
                Err(err) => {
                    warn!(error = %err, "blocking weather fetch task failed");
                    return;
                }
            };

            if event_tx
                .send(IslandEvent::WeatherUpdated(snapshot.clone()))
                .await
                .is_err()
            {
                debug!("event channel closed; stopping weather watcher");
                return;
            }

            let wait_duration = if snapshot.is_some() {
                refresh_interval
            } else {
                retry_interval
            };
            debug!(
                city = %active_city,
                ok = snapshot.is_some(),
                next_poll_secs = wait_duration.as_secs(),
                "weather poll completed"
            );

            let sleep = tokio::time::sleep(wait_duration);
            tokio::pin!(sleep);

            loop {
                tokio::select! {
                    biased;
                    cmd = command_rx.recv() => {
                        if should_stop_on_command(cmd) {
                            debug!("weather watcher stopping on quit command");
                            return;
                        }
                    }
                    changed = config_rx.changed() => {
                        if changed.is_err() {
                            debug!("config watch channel closed; stopping weather watcher");
                            return;
                        }
                        let cfg = config_rx.borrow_and_update();
                        if !should_fetch_weather(cfg.appearance.idle_display) {
                            debug!("weather display disabled; returning to zero-network sleep");
                            break;
                        }
                        let (_, next_city_key) = normalize_weather_city(&cfg.appearance.weather_city);
                        let next_coords = cfg.appearance.weather_lat.zip(cfg.appearance.weather_lon);
                        if next_city_key != active_city_key || next_coords != active_coords {
                            debug!(
                                next_city = %cfg.appearance.weather_city,
                                ?next_coords,
                                "weather location changed; refreshing immediately"
                            );
                            break;
                        }
                        // Unrelated config change (e.g. bg_opacity, top_margin): keep sleeping without fetching.
                    }
                    () = &mut sleep => {
                        break;
                    }
                }
            }
        }
    }
}

impl Drop for WeatherWatcher {
    fn drop(&mut self) {
        self.abort();
    }
}

fn should_stop_on_command(result: Result<IslandCommand, broadcast::error::RecvError>) -> bool {
    match result {
        Ok(IslandCommand::Quit | IslandCommand::Shutdown) => true,
        Ok(_) => false,
        Err(broadcast::error::RecvError::Closed) => true,
        Err(broadcast::error::RecvError::Lagged(skipped)) => {
            trace!(skipped, "weather watcher command broadcast lagged");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use veil_core::WeatherKind;

    use super::*;

    type SeenCoords = Arc<Mutex<Vec<Option<(f64, f64)>>>>;

    struct MockWeatherFetcher {
        calls: Arc<AtomicUsize>,
        cities_seen: Arc<Mutex<Vec<String>>>,
        coords_seen: SeenCoords,
        should_fail: Arc<AtomicBool>,
    }

    impl WeatherFetcher for MockWeatherFetcher {
        fn fetch_city(&mut self, city: &str) -> Option<WeatherSnapshot> {
            self.fetch_location(city, None)
        }

        fn fetch_location(
            &mut self,
            city: &str,
            coords: Option<(f64, f64)>,
        ) -> Option<WeatherSnapshot> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut guard) = self.cities_seen.lock() {
                guard.push(city.to_owned());
            }
            if let Ok(mut guard) = self.coords_seen.lock() {
                guard.push(coords);
            }
            if self.should_fail.load(Ordering::SeqCst) {
                return None;
            }
            Some(WeatherSnapshot {
                temp_c: 21,
                kind: WeatherKind::Clear,
                city: city.to_owned(),
                high_c: Some(25),
                low_c: Some(15),
            })
        }
    }

    #[test]
    fn parses_open_meteo_forecast_json_and_handles_invalid_inputs() {
        let valid = r#"{"current":{"temperature_2m":18.6,"weather_code":2},"daily":{"temperature_2m_max":[22.4],"temperature_2m_min":[13.7]}}"#;
        assert_eq!(
            parse_forecast_json(valid, "Istanbul"),
            Some(WeatherSnapshot {
                temp_c: 19,
                kind: WeatherKind::PartlyCloudy,
                city: "Istanbul".to_owned(),
                high_c: Some(22),
                low_c: Some(14),
            })
        );

        let negative = r#"{"current":{"temperature_2m":-4.4,"weather_code":73}}"#;
        assert_eq!(
            parse_forecast_json(negative, "Erzurum"),
            Some(WeatherSnapshot {
                temp_c: -4,
                kind: WeatherKind::Snow,
                city: "Erzurum".to_owned(),
                high_c: None,
                low_c: None,
            })
        );

        assert_eq!(parse_forecast_json("not json", "Istanbul"), None);
        assert_eq!(parse_forecast_json("{}", "Istanbul"), None);
    }

    #[tokio::test]
    async fn zero_network_when_minimal_or_clock_and_wakes_on_weather_or_city_change() {
        let initial_cfg = AppConfig::default(); // Minimal -> zero network
        let (cfg_tx, cfg_rx) = watch::channel(initial_cfg.clone());
        let (event_tx, mut event_rx) = mpsc::channel(16);
        let (cmd_tx, cmd_rx) = broadcast::channel(16);

        let calls = Arc::new(AtomicUsize::new(0));
        let cities_seen = Arc::new(Mutex::new(Vec::new()));
        let coords_seen = Arc::new(Mutex::new(Vec::new()));
        let should_fail = Arc::new(AtomicBool::new(false));

        let task = tokio::spawn(WeatherWatcher::run_with_fetcher(
            cfg_rx,
            event_tx,
            cmd_rx,
            MockWeatherFetcher {
                calls: Arc::clone(&calls),
                cities_seen: Arc::clone(&cities_seen),
                coords_seen: Arc::clone(&coords_seen),
                should_fail: Arc::clone(&should_fail),
            },
            Duration::from_secs(60),
            Duration::from_millis(35),
        ));

        // 1. Minimal & Clock modes must emit ZERO fetches.
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let mut clock_cfg = initial_cfg.clone();
        clock_cfg.appearance.idle_display = IdleDisplayMode::Clock;
        let _ = cfg_tx.send(clock_cfg.clone());
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // 2. Switching to Weather triggers an immediate fetch for "Istanbul".
        let mut weather_cfg = clock_cfg;
        weather_cfg.appearance.idle_display = IdleDisplayMode::Weather;
        let _ = cfg_tx.send(weather_cfg.clone());

        let first = tokio::time::timeout(Duration::from_millis(250), event_rx.recv()).await;
        assert!(matches!(
            first,
            Ok(Some(IslandEvent::WeatherUpdated(Some(ref snap)))) if snap.city == "Istanbul" && snap.temp_c == 21
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 3. Unrelated appearance edit (bg_opacity) must NOT cause an extra fetch.
        let mut opacity_edit = weather_cfg.clone();
        opacity_edit.appearance.bg_opacity = 0.80;
        let _ = cfg_tx.send(opacity_edit.clone());
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 4. Changing city to "Mersin" wakes up immediately and fetches "Mersin".
        let mut mersin_cfg = opacity_edit;
        mersin_cfg.appearance.weather_city = "Mersin".to_owned();
        let _ = cfg_tx.send(mersin_cfg.clone());

        let second = tokio::time::timeout(Duration::from_millis(250), event_rx.recv()).await;
        assert!(matches!(
            second,
            Ok(Some(IslandEvent::WeatherUpdated(Some(ref snap)))) if snap.city == "Mersin"
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // 5. Same city name with explicit lat/lon wakes immediately and passes coords directly.
        let mut adana_coords_cfg = mersin_cfg.clone();
        adana_coords_cfg.appearance.weather_lat = Some(36.81);
        adana_coords_cfg.appearance.weather_lon = Some(34.64);
        let _ = cfg_tx.send(adana_coords_cfg.clone());
        let coord_event = tokio::time::timeout(Duration::from_millis(250), event_rx.recv()).await;
        assert!(matches!(
            coord_event,
            Ok(Some(IslandEvent::WeatherUpdated(Some(_))))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // 6. Network failure publishes None and retries after retry_interval.
        should_fail.store(true, Ordering::SeqCst);
        let mut adana_cfg = adana_coords_cfg;
        adana_cfg.appearance.weather_city = "Adana".to_owned();
        let _ = cfg_tx.send(adana_cfg);

        let failed = tokio::time::timeout(Duration::from_millis(250), event_rx.recv()).await;
        assert!(matches!(failed, Ok(Some(IslandEvent::WeatherUpdated(None)))));

        should_fail.store(false, Ordering::SeqCst);
        let retried = tokio::time::timeout(Duration::from_millis(250), event_rx.recv()).await;
        assert!(matches!(
            retried,
            Ok(Some(IslandEvent::WeatherUpdated(Some(ref snap)))) if snap.city == "Adana"
        ));

        // 7. Quit shuts down cleanly.
        let _ = cmd_tx.send(IslandCommand::Quit);
        let joined = tokio::time::timeout(Duration::from_millis(250), task).await;
        assert!(matches!(joined, Ok(Ok(()))));
    }

    #[test]
    fn parses_geocoding_candidates_and_skips_short_queries_without_network() {
        assert!(search_locations("").is_empty());
        assert!(search_locations(" a ").is_empty());

        let json = r#"{
            "results": [
                {"name":"Adana","admin1":"Adana","country":"Türkiye","country_code":"tr","latitude":37.0017,"longitude":35.3289},
                {"name":"Paris","admin1":"Ile-de-France","country":"Fransa","country_code":"FR","latitude":48.8534,"longitude":2.3488},
                {"name":"","country":"Invalid","latitude":10.0,"longitude":20.0},
                {"name":"OutOfBounds","country":"Invalid","latitude":95.0,"longitude":20.0}
            ]
        }"#;
        let list = parse_geocoding_candidates_json(json);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].country_code, "TR");
        assert_eq!(list[0].compact_label(), "Adana · TR");
        assert_eq!(list[1].display_label(), "Paris, Ile-de-France, FR");
    }

    struct RecordingWeatherFetcher {
        calls: Vec<(String, Option<(f64, f64)>)>,
        temp_c: i8,
    }

    impl WeatherFetcher for RecordingWeatherFetcher {
        fn fetch_city(&mut self, city: &str) -> Option<WeatherSnapshot> {
            self.calls.push((city.to_owned(), None));
            Some(WeatherSnapshot {
                temp_c: self.temp_c,
                kind: WeatherKind::Clear,
                city: city.to_owned(),
                high_c: Some(self.temp_c.saturating_add(4)),
                low_c: Some(self.temp_c.saturating_sub(5)),
            })
        }

        fn fetch_location(
            &mut self,
            city: &str,
            coords: Option<(f64, f64)>,
        ) -> Option<WeatherSnapshot> {
            self.calls.push((city.to_owned(), coords));
            Some(WeatherSnapshot {
                temp_c: self.temp_c,
                kind: WeatherKind::PartlyCloudy,
                city: city.to_owned(),
                high_c: Some(self.temp_c.saturating_add(3)),
                low_c: Some(self.temp_c.saturating_sub(4)),
            })
        }
    }

    #[test]
    fn assistant_weather_falls_back_to_on_demand_when_widget_off_and_cache_none() {
        // In "Sadece Gözler" (Eyes) mode, background polling is strictly disabled (`should_fetch_weather == false`),
        // so the in-memory cache is `None`. Assistant must still fetch on-demand using default city/coords.
        assert!(!should_fetch_weather(IdleDisplayMode::Eyes));

        let mut fetcher = RecordingWeatherFetcher {
            calls: Vec::new(),
            temp_c: 19,
        };
        let res = resolve_assistant_weather(
            None,
            None,
            None,
            "Istanbul",
            Some((41.01, 28.97)),
            WEATHER_REFRESH_INTERVAL,
            &mut fetcher,
        );
        assert!(res.is_some());
        if let Some(resolved) = res {
            assert!(!resolved.from_cache);
            assert!(resolved.is_default_city);
            assert_eq!(resolved.snapshot.city, "Istanbul");
            assert_eq!(resolved.snapshot.temp_c, 19);
        }
        assert_eq!(fetcher.calls.len(), 1);
        assert_eq!(fetcher.calls[0].0, "Istanbul");
        assert_eq!(fetcher.calls[0].1, Some((41.01, 28.97)));
    }

    #[test]
    fn assistant_weather_uses_fresh_cache_and_fetches_on_stale_or_different_city() {
        let cached = WeatherSnapshot {
            temp_c: 22,
            kind: WeatherKind::Clear,
            city: "İstanbul".to_owned(),
            high_c: Some(25),
            low_c: Some(15),
        };
        let mut fetcher = RecordingWeatherFetcher {
            calls: Vec::new(),
            temp_c: 27,
        };

        // 1. Fresh cache for default city -> zero network calls.
        let hit = resolve_assistant_weather(
            Some(&cached),
            Some(Duration::from_secs(60)),
            None,
            "Istanbul",
            Some((41.01, 28.97)),
            WEATHER_REFRESH_INTERVAL,
            &mut fetcher,
        );
        assert!(hit.as_ref().is_some_and(|r| r.from_cache && r.is_default_city && r.snapshot.temp_c == 22));
        assert!(fetcher.calls.is_empty());

        // 2. Explicit different city ("Kozan") bypasses default cache and default coords.
        let kozan = resolve_assistant_weather(
            Some(&cached),
            Some(Duration::from_secs(60)),
            Some("Kozan"),
            "Istanbul",
            Some((41.01, 28.97)),
            WEATHER_REFRESH_INTERVAL,
            &mut fetcher,
        );
        assert!(kozan.as_ref().is_some_and(|r| !r.from_cache && !r.is_default_city && r.snapshot.city == "Kozan"));
        assert_eq!(fetcher.calls.len(), 1);
        assert_eq!(fetcher.calls[0], ("Kozan".to_owned(), None));

        // 3. Stale cache (> 30 min) triggers on-demand refresh for default city.
        let stale = resolve_assistant_weather(
            Some(&cached),
            Some(WEATHER_REFRESH_INTERVAL + Duration::from_secs(10)),
            None,
            "Istanbul",
            Some((41.01, 28.97)),
            WEATHER_REFRESH_INTERVAL,
            &mut fetcher,
        );
        assert!(stale.as_ref().is_some_and(|r| !r.from_cache && r.is_default_city && r.snapshot.temp_c == 27));
        assert_eq!(fetcher.calls.len(), 2);
        assert_eq!(fetcher.calls[1], ("Istanbul".to_owned(), Some((41.01, 28.97))));
    }
}
