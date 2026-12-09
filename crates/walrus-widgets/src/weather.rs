//! The `weather` provider's data: Open-Meteo requests and responses, and the
//! WMO weather code table. Nothing here touches the network (the runtime
//! does), so all of it is tested against recorded responses.

use serde::{Deserialize, Serialize};
use walrus_scene::bind::{Provider, Units, Value};

/// A place with coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// URL of the geocoding request for `city`.
pub fn geocode_url(city: &str) -> String {
    format!("https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=en&format=json", percent_encode(city))
}

/// The best match in a geocoding response.
pub fn parse_geocode(json: &[u8]) -> Result<Place, String> {
    #[derive(Deserialize)]
    struct Response {
        #[serde(default)]
        results: Vec<Hit>,
    }
    #[derive(Deserialize)]
    struct Hit {
        name: String,
        latitude: f64,
        longitude: f64,
    }
    let r: Response = serde_json::from_slice(json).map_err(|e| format!("unreadable geocoding response: {e}"))?;
    let hit = r.results.into_iter().next().ok_or("no place with that name")?;
    Ok(Place { name: hit.name, latitude: hit.latitude, longitude: hit.longitude })
}

/// URL of the forecast request: current conditions and today's range.
pub fn forecast_url(place: &Place, units: Units) -> String {
    let (temperature, wind) = match units {
        Units::Metric => ("celsius", "kmh"),
        Units::Imperial => ("fahrenheit", "mph"),
    };
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.4}&longitude={:.4}\
         &current=temperature_2m,relative_humidity_2m,apparent_temperature,is_day,precipitation,weather_code,cloud_cover,pressure_msl,wind_speed_10m,wind_direction_10m\
         &daily=temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=1\
         &temperature_unit={temperature}&wind_speed_unit={wind}",
        place.latitude, place.longitude
    )
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Parses a forecast response into the weather provider's values, in the
/// order of its field table. `place` names the city.
pub fn parse_forecast(json: &[u8], place: &str, units: Units) -> Result<Vec<Value>, String> {
    #[derive(Deserialize)]
    struct Response {
        current: Current,
        #[serde(default)]
        daily: Daily,
    }
    #[derive(Deserialize)]
    struct Current {
        temperature_2m: f64,
        relative_humidity_2m: f64,
        apparent_temperature: f64,
        #[serde(default)]
        is_day: f64,
        #[serde(default)]
        precipitation: f64,
        weather_code: f64,
        #[serde(default)]
        cloud_cover: f64,
        #[serde(default)]
        pressure_msl: f64,
        wind_speed_10m: f64,
        #[serde(default)]
        wind_direction_10m: f64,
    }
    #[derive(Deserialize, Default)]
    struct Daily {
        #[serde(default)]
        temperature_2m_max: Vec<Option<f64>>,
        #[serde(default)]
        temperature_2m_min: Vec<Option<f64>>,
    }
    let r: Response = serde_json::from_slice(json).map_err(|e| format!("unreadable forecast: {e}"))?;
    let c = r.current;
    let high = r.daily.temperature_2m_max.first().copied().flatten().unwrap_or(c.temperature_2m);
    let low = r.daily.temperature_2m_min.first().copied().flatten().unwrap_or(c.temperature_2m);
    let day = c.is_day >= 0.5;
    let code = c.weather_code as u32;
    let (condition, icon) = describe(code, day);
    let values: Vec<(&str, Value)> = vec![
        ("temperature", Value::Number(c.temperature_2m)),
        ("feels_like", Value::Number(c.apparent_temperature)),
        ("high", Value::Number(high)),
        ("low", Value::Number(low)),
        ("humidity", Value::Number(c.relative_humidity_2m)),
        ("wind", Value::Number(c.wind_speed_10m)),
        ("wind_dir", Value::Number(c.wind_direction_10m)),
        ("pressure", Value::Number(c.pressure_msl)),
        ("clouds", Value::Number(c.cloud_cover)),
        ("precipitation", Value::Number(c.precipitation)),
        ("code", Value::Number(code as f64)),
        ("is_day", Value::Number(if day { 1.0 } else { 0.0 })),
        ("condition", Value::text(condition)),
        ("icon", Value::text(icon)),
        ("unit", Value::text(if units == Units::Metric { "°C" } else { "°F" })),
        ("city", Value::text(place)),
    ];
    // Arrange by the schema, so a table change cannot silently misalign values.
    Provider::Weather
        .fields()
        .iter()
        .map(|f| values.iter().find(|(n, _)| *n == f.name).map(|(_, v)| v.clone()).ok_or_else(|| format!("weather field {} has no value", f.name)))
        .collect()
}

/// A WMO weather code in words, with an emoji.
pub fn describe(code: u32, day: bool) -> (&'static str, &'static str) {
    match code {
        0 => {
            if day {
                ("Clear sky", "☀️")
            } else {
                ("Clear night", "🌙")
            }
        }
        1 => {
            if day {
                ("Mainly clear", "🌤️")
            } else {
                ("Mainly clear", "🌙")
            }
        }
        2 => ("Partly cloudy", "⛅"),
        3 => ("Overcast", "☁️"),
        45 | 48 => ("Fog", "🌫️"),
        51 | 53 | 55 => ("Drizzle", "🌦️"),
        56 | 57 => ("Freezing drizzle", "🌧️"),
        61 => ("Light rain", "🌧️"),
        63 => ("Rain", "🌧️"),
        65 => ("Heavy rain", "🌧️"),
        66 | 67 => ("Freezing rain", "🌧️"),
        71 => ("Light snow", "🌨️"),
        73 => ("Snow", "🌨️"),
        75 => ("Heavy snow", "❄️"),
        77 => ("Snow grains", "🌨️"),
        80..=82 => ("Rain showers", "🌦️"),
        85 | 86 => ("Snow showers", "🌨️"),
        95 => ("Thunderstorm", "⛈️"),
        96 | 99 => ("Thunderstorm with hail", "⛈️"),
        _ => ("Unknown", "❔"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A recorded response (Ghent, 2026-12-09).
    const FORECAST: &str = r#"{"latitude":51.052,"longitude":3.712,"generationtime_ms":0.16,"utc_offset_seconds":3600,"timezone":"Europe/Brussels",
        "current_units":{"time":"iso8601","temperature_2m":"°C"},
        "current":{"time":"2026-12-09T12:00","interval":900,"temperature_2m":10.4,"relative_humidity_2m":94,"apparent_temperature":7.7,"is_day":1,
                   "precipitation":0.03,"weather_code":51,"cloud_cover":100,"pressure_msl":1022.0,"wind_speed_10m":17.3,"wind_direction_10m":275},
        "daily_units":{"time":"iso8601"},"daily":{"time":["2026-12-09"],"temperature_2m_max":[10.8],"temperature_2m_min":[2.4]}}"#;

    #[test]
    fn a_forecast_becomes_the_providers_values_in_schema_order() {
        let values = parse_forecast(FORECAST.as_bytes(), "Ghent", Units::Metric).unwrap();
        let fields = Provider::Weather.fields();
        assert_eq!(values.len(), fields.len());
        let get = |name: &str| values[fields.iter().position(|f| f.name == name).unwrap()].clone();
        assert_eq!(get("temperature"), Value::Number(10.4));
        assert_eq!(get("feels_like"), Value::Number(7.7));
        assert_eq!(get("high"), Value::Number(10.8));
        assert_eq!(get("low"), Value::Number(2.4));
        assert_eq!(get("humidity"), Value::Number(94.0));
        assert_eq!(get("wind"), Value::Number(17.3));
        assert_eq!(get("wind_dir"), Value::Number(275.0));
        assert_eq!(get("code"), Value::Number(51.0));
        assert_eq!(get("is_day"), Value::Number(1.0));
        assert_eq!(get("condition"), Value::text("Drizzle"));
        assert_eq!(get("icon"), Value::text("🌦️"));
        assert_eq!(get("unit"), Value::text("°C"));
        assert_eq!(get("city"), Value::text("Ghent"));
        // Every field's kind matches the schema.
        for (v, f) in values.iter().zip(fields) {
            assert_eq!(matches!(v, Value::Text(_)), f.text, "{}", f.name);
        }
        assert_eq!(get_unit(Units::Imperial), Value::text("°F"));
    }

    fn get_unit(units: Units) -> Value {
        let values = parse_forecast(FORECAST.as_bytes(), "x", units).unwrap();
        let i = Provider::Weather.fields().iter().position(|f| f.name == "unit").unwrap();
        values[i].clone()
    }

    #[test]
    fn a_missing_daily_range_falls_back_to_the_current_temperature() {
        let json = FORECAST.replace(r#""daily":{"time":["2026-12-09"],"temperature_2m_max":[10.8],"temperature_2m_min":[2.4]}"#, r#""daily":{}"#);
        let values = parse_forecast(json.as_bytes(), "Ghent", Units::Metric).unwrap();
        let i = Provider::Weather.fields().iter().position(|f| f.name == "high").unwrap();
        assert_eq!(values[i], Value::Number(10.4));
    }

    #[test]
    fn broken_responses_are_errors() {
        assert!(parse_forecast(b"not json", "x", Units::Metric).is_err());
        assert!(parse_forecast(br#"{"error":true,"reason":"Latitude must be in range"}"#, "x", Units::Metric).is_err());
    }

    #[test]
    fn geocoding_picks_the_first_hit() {
        let json = r#"{"results":[{"id":2797656,"name":"Ghent","latitude":51.05,"longitude":3.71667,"country":"Belgium"}],"generationtime_ms":0.2}"#;
        let p = parse_geocode(json.as_bytes()).unwrap();
        assert_eq!((p.name.as_str(), p.latitude, p.longitude), ("Ghent", 51.05, 3.71667));
        assert!(parse_geocode(br#"{"generationtime_ms":0.2}"#).unwrap_err().contains("no place"));
    }

    #[test]
    fn urls_are_encoded_and_use_the_chosen_units() {
        assert!(geocode_url("São Paulo").contains("name=S%C3%A3o%20Paulo&"));
        assert!(geocode_url("a&b=c").contains("name=a%26b%3Dc&"));
        let p = Place { name: "x".into(), latitude: 51.05, longitude: -3.7 };
        let metric = forecast_url(&p, Units::Metric);
        assert!(metric.starts_with("https://api.open-meteo.com/v1/forecast?latitude=51.0500&longitude=-3.7000&"));
        assert!(metric.contains("temperature_unit=celsius&wind_speed_unit=kmh"));
        assert!(forecast_url(&p, Units::Imperial).contains("temperature_unit=fahrenheit&wind_speed_unit=mph"));
    }

    #[test]
    fn codes_are_described() {
        assert_eq!(describe(0, true), ("Clear sky", "☀️"));
        assert_eq!(describe(0, false), ("Clear night", "🌙"));
        assert_eq!(describe(95, true).0, "Thunderstorm");
        assert_eq!(describe(1234, true).0, "Unknown");
    }
}
