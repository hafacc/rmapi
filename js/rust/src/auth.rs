//! registering a device and fetching sessions, and the client's options

use crate::convert::{JsError as _, from_js, type_error};
use crate::platform::{JsPlatform, PlatformObject};
use rmapi::{
    AccountId, ClientOptions, ConnectCode, DeviceDescription, DeviceId, DeviceToken,
    RegisterOptions, SessionToken,
};
use serde::Deserialize;
use wasm_bindgen::prelude::*;

/// the options of a client as `rmapi-js` spells them
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ClientOptionsInput {
    auth_host: Option<String>,
    raw_host: Option<String>,
    upload_host: Option<String>,
    max_cache_chars: Option<f64>,
    max_generation_retries: Option<u32>,
    max_session_renewals: Option<u32>,
    name: Option<String>,
}

/// the client options in `value`, `undefined` for the defaults
pub(crate) fn client_options(value: JsValue) -> Result<ClientOptions, JsValue> {
    let input: ClientOptionsInput = if value.is_undefined() || value.is_null() {
        ClientOptionsInput::default()
    } else {
        from_js(value)?
    };
    let defaults = ClientOptions::default();
    Ok(ClientOptions {
        auth_host: input.auth_host.map_or(defaults.auth_host, Into::into),
        raw_host: input.raw_host.map_or(defaults.raw_host, Into::into),
        upload_host: input.upload_host.map_or(defaults.upload_host, Into::into),
        max_cache_chars: input
            .max_cache_chars
            .map_or(defaults.max_cache_chars, |chars| {
                usize::try_from(crate::platform::float_to_u64(chars)).unwrap_or(usize::MAX)
            }),
        max_generation_retries: input
            .max_generation_retries
            .unwrap_or(defaults.max_generation_retries),
        max_session_renewals: input
            .max_session_renewals
            .unwrap_or(defaults.max_session_renewals),
        name: input.name.map_or(defaults.name, Into::into),
    })
}

fn description(wire: &str) -> Result<DeviceDescription, JsValue> {
    Ok(match wire {
        "desktop-windows" => DeviceDescription::DesktopWindows,
        "desktop-macos" => DeviceDescription::DesktopMacos,
        "desktop-linux" => DeviceDescription::DesktopLinux,
        "mobile-android" => DeviceDescription::MobileAndroid,
        "mobile-ios" => DeviceDescription::MobileIos,
        "browser-chrome" => DeviceDescription::BrowserChrome,
        "remarkable" => DeviceDescription::Remarkable,
        other => return Err(type_error(&format!("not a device description: {other}"))),
    })
}

/// a device token, checked to be a JWT
pub(crate) fn device_token(text: String) -> Result<DeviceToken, JsValue> {
    DeviceToken::parse(text).map_err(|error| error.to_js())
}

/// a session token, checked to be a JWT that names a device
pub(crate) fn session_token(text: String) -> Result<SessionToken, JsValue> {
    SessionToken::parse(text).map_err(|error| error.to_js())
}

/// check a device token, returning it as it was given
///
/// # Errors
/// A `TokenError` if it is not a JWT that names a device.
#[wasm_bindgen(js_name = parseDeviceToken)]
pub fn parse_device_token(text: String) -> Result<String, JsValue> {
    device_token(text).map(DeviceToken::into_inner)
}

/// the account a device token's device is registered to
///
/// # Errors
/// A `TokenError` if it is not a JWT that names a device and an account.
#[wasm_bindgen(js_name = deviceAccount)]
pub fn device_account(text: String) -> Result<String, JsValue> {
    device_token(text).map(|token| token.account().as_str().to_owned())
}

/// the device a device token names
///
/// # Errors
/// A `TokenError` if it is not a JWT that names a device.
#[wasm_bindgen(js_name = deviceTokenDevice)]
pub fn device_token_device(text: String) -> Result<String, JsValue> {
    device_token(text).map(|token| token.device_id().as_str().to_owned())
}

/// an account's id as a database or file name: the hex SHA-256 of the id
#[wasm_bindgen(js_name = accountStorageName)]
#[must_use]
pub fn account_storage_name(id: &str) -> String {
    AccountId::new(id).storage_name().to_owned()
}

/// the device a session token was issued to
///
/// # Errors
/// A `TokenError` if it is not a JWT that names a device.
#[wasm_bindgen(js_name = sessionDevice)]
pub fn session_device(text: String) -> Result<String, JsValue> {
    session_token(text).map(|token| token.device_id().as_str().to_owned())
}

/// register a new device with a one-time code, resolving to its device token
///
/// # Errors
/// A `ConnectCodeError` if the code is not eight characters, and the account's error if it
/// refuses the code.
#[wasm_bindgen]
pub async fn register(
    platform: PlatformObject,
    code: String,
    options: JsValue,
    device_description: Option<String>,
    device_id: Option<String>,
) -> Result<String, JsValue> {
    let platform = JsPlatform::new(platform)?;
    let code = ConnectCode::parse(&code).map_err(|error| error.to_js())?;
    let options = client_options(options)?;
    let registration = RegisterOptions {
        description: match device_description {
            Some(wire) => description(&wire)?,
            None => DeviceDescription::default(),
        },
        device_id: device_id.as_deref().map(DeviceId::new),
    };
    DeviceToken::register(&platform, code, &options, &registration)
        .await
        .map(DeviceToken::into_inner)
        .map_err(|error| error.to_js())
}

/// fetch a session token for a device token
///
/// # Errors
/// A `TokenError` if the device token is not a JWT that names a device, and the account's
/// error if it refuses it.
#[wasm_bindgen(js_name = fetchSession)]
pub async fn fetch_session(
    platform: PlatformObject,
    device: String,
    options: JsValue,
) -> Result<String, JsValue> {
    let platform = JsPlatform::new(platform)?;
    let device = device_token(device)?;
    let options = client_options(options)?;
    SessionToken::fetch(&platform, &device, &options)
        .await
        .map(SessionToken::into_inner)
        .map_err(|error| error.to_js())
}
