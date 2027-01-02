//! device and session tokens, and registering

use crate::ClientOptions;
use crate::entities::{FileHash, ItemId};
use crate::error::{Error, Result, ValidationError, ValidationErrorKind};
use crate::hash::{base64url_decode, sha256_parts};
use crate::platform::{Method, Platform, Request, send_one};
use crate::raw::{AUTHORIZATION, name_of};
use serde_json::json;
use std::fmt::{self, Debug, Display, Formatter};
use std::str::FromStr;
use std::sync::Arc;

/// the long-lived token of a registered device, whose `Debug` form leaves it out
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceToken {
    token: String,
    device: DeviceId,
    account: AccountId,
}

impl DeviceToken {
    /// read a token saved earlier
    ///
    /// # Errors
    /// [`TokenError`] if `token` is not a jwt that names a device and an account.
    pub fn parse(token: impl Into<String>) -> std::result::Result<Self, TokenError> {
        let token = token.into();
        let claims = jwt_claims(&token)?;
        let device = device_of(&claims)?;
        let account = account_in(claims.get("auth0-userid")).ok_or(TokenError::NoAccount)?;
        Ok(Self {
            token,
            device,
            account,
        })
    }

    /// the token as issued
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.token
    }

    /// the token as issued
    #[must_use]
    pub fn into_inner(self) -> String {
        self.token
    }

    /// the id the token's device registered under
    #[must_use]
    pub const fn device_id(&self) -> &DeviceId {
        &self.device
    }

    /// the account the token's device is registered to
    #[must_use]
    pub const fn account(&self) -> &AccountId {
        &self.account
    }
}

impl Debug for DeviceToken {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeviceToken")
            .field("device", &self.device)
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl FromStr for DeviceToken {
    type Err = TokenError;

    fn from_str(text: &str) -> std::result::Result<Self, TokenError> {
        Self::parse(text)
    }
}

impl serde::Serialize for DeviceToken {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.token)
    }
}

impl<'de> serde::Deserialize<'de> for DeviceToken {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// the claims of `token`, a jwt of three base64url parts whose payload is a json object
fn jwt_claims(token: &str) -> std::result::Result<Claims, NotAJwt> {
    let is_base64url = |part: &str| {
        part.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    };
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(NotAJwt);
    };
    // the signature may be empty, as in an unsecured jwt
    if header.is_empty() || !is_base64url(header) || !is_base64url(signature) {
        return Err(NotAJwt);
    }
    base64url_decode(payload)
        .and_then(|json| serde_json::from_slice::<Claims>(&json).ok())
        .ok_or(NotAJwt)
}

/// the claims of a jwt
type Claims = serde_json::Map<String, serde_json::Value>;

/// the device the `device-id` claim names
fn device_of(claims: &Claims) -> std::result::Result<DeviceId, TokenError> {
    claims
        .get("device-id")
        .and_then(serde_json::Value::as_str)
        .map(DeviceId::new)
        .ok_or(TokenError::NoDeviceId)
}

/// the account a claim holds the id of
fn account_in(claim: Option<&serde_json::Value>) -> Option<AccountId> {
    claim
        .and_then(serde_json::Value::as_str)
        .map(AccountId::new)
}

/// the id a device registered under
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(Arc<str>);

/// the namespace a device id derived from a machine is hashed in
const MACHINE_NAMESPACE: uuid::Uuid = uuid::Uuid::from_bytes(*b"rmapi machine id");

impl DeviceId {
    /// the id `text` spells
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self(Arc::from(text))
    }

    /// the id the client named by the hash `name` registers under on the machine whose
    /// [`machine_id`](Platform::machine_id) is `machine`, a uuid hashed from both
    fn derive(machine: &[u8; 32], name: &[u8; 32]) -> Self {
        let digest = sha256_parts([
            MACHINE_NAMESPACE.as_bytes().as_slice(),
            machine.as_slice(),
            name.as_slice(),
        ]);
        let bytes = *digest.first_chunk::<16>().unwrap_or(&[0; 16]);
        Self::new(
            &uuid::Builder::from_custom_bytes(bytes)
                .into_uuid()
                .to_string(),
        )
    }

    /// the id as text
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for DeviceId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl serde::Serialize for DeviceId {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for DeviceId {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        Ok(Self::new(&text))
    }
}

/// the account a device is registered to, as its device token's `auth0-userid` claim names it
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccountId {
    id: Arc<str>,
    storage_name: Arc<str>,
}

impl AccountId {
    /// the id `text` spells
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self {
            id: Arc::from(text),
            storage_name: Arc::from(FileHash::of(text.as_bytes()).to_string()),
        }
    }

    /// the id as text
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.id
    }

    /// the id as a file or database name: the hex SHA-256 of its text
    #[must_use]
    pub fn storage_name(&self) -> &str {
        &self.storage_name
    }
}

impl Display for AccountId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.id)
    }
}

/// a session token names a device other than the client's
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OtherDevice {
    /// the client's device
    pub expected: DeviceId,
    /// the device the token names
    pub found: DeviceId,
}

impl Display for OtherDevice {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the session token is device {}'s, not this client's device {}",
            self.found, self.expected
        )
    }
}

impl std::error::Error for OtherDevice {}

/// a session token names an account other than the client's
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OtherAccount {
    /// the client's account
    pub expected: AccountId,
    /// the account the token names
    pub found: AccountId,
}

impl Display for OtherAccount {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the session token is for account {}, not this client's account {}",
            self.found, self.expected
        )
    }
}

impl std::error::Error for OtherAccount {}

/// why a client refused a session token given to it
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetSessionError {
    /// the token names another device
    OtherDevice(OtherDevice),
    /// the token names the client's device registered to another account
    OtherAccount(OtherAccount),
}

impl From<OtherDevice> for SetSessionError {
    fn from(other: OtherDevice) -> Self {
        Self::OtherDevice(other)
    }
}

impl From<OtherAccount> for SetSessionError {
    fn from(other: OtherAccount) -> Self {
        Self::OtherAccount(other)
    }
}

impl Display for SetSessionError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherDevice(other) => Display::fmt(other, formatter),
            Self::OtherAccount(other) => Display::fmt(other, formatter),
        }
    }
}

// each variant's text is the inner error's own, so there is no source to add
impl std::error::Error for SetSessionError {}

/// the text is not a jwt
struct NotAJwt;

impl From<NotAJwt> for TokenError {
    fn from(NotAJwt: NotAJwt) -> Self {
        Self::NotAJwt
    }
}

/// why text is not a device or session token
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TokenError {
    /// the text is not a jwt
    NotAJwt,
    /// the jwt has no `device-id` claim
    NoDeviceId,
    /// the device token has no `auth0-userid` claim
    NoAccount,
}

impl Display for TokenError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotAJwt => "the token is not a jwt",
            Self::NoDeviceId => "the token has no device-id claim",
            Self::NoAccount => "the device token has no auth0-userid claim",
        })
    }
}

impl std::error::Error for TokenError {}

/// the short-lived token sent with each request, whose `Debug` form leaves it out
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken {
    token: String,
    device: DeviceId,
    /// absent for a token that names none
    account: Option<AccountId>,
}

impl SessionToken {
    /// read a token fetched elsewhere
    ///
    /// # Errors
    /// [`TokenError`] if `token` is not a jwt that names a device.
    pub fn parse(token: impl Into<String>) -> std::result::Result<Self, TokenError> {
        let token = token.into();
        let claims = jwt_claims(&token)?;
        let device = device_of(&claims)?;
        let account = account_in(
            claims
                .get("auth0-profile")
                .and_then(|profile| profile.get("UserID")),
        );
        Ok(Self {
            token,
            device,
            account,
        })
    }

    /// the token as issued
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.token
    }

    /// the token as issued
    #[must_use]
    pub fn into_inner(self) -> String {
        self.token
    }

    /// the id the token's device registered under
    #[must_use]
    pub const fn device_id(&self) -> &DeviceId {
        &self.device
    }

    /// the account the token is for, if it names one
    pub(crate) const fn account(&self) -> Option<&AccountId> {
        self.account.as_ref()
    }
}

impl Debug for SessionToken {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SessionToken")
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

impl FromStr for SessionToken {
    type Err = TokenError;

    fn from_str(text: &str) -> std::result::Result<Self, TokenError> {
        Self::parse(text)
    }
}

/// how a client describes itself when registering
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DeviceDescription {
    /// a windows desktop client
    DesktopWindows,
    /// a macos desktop client
    DesktopMacos,
    /// a linux desktop client
    DesktopLinux,
    /// an android client
    MobileAndroid,
    /// an ios client
    MobileIos,
    /// a browser client
    #[default]
    BrowserChrome,
    /// a reMarkable device
    Remarkable,
}

impl DeviceDescription {
    /// the value the cloud expects
    #[must_use]
    pub(crate) const fn as_wire(self) -> &'static str {
        match self {
            Self::DesktopWindows => "desktop-windows",
            Self::DesktopMacos => "desktop-macos",
            Self::DesktopLinux => "desktop-linux",
            Self::MobileAndroid => "mobile-android",
            Self::MobileIos => "mobile-ios",
            Self::BrowserChrome => "browser-chrome",
            Self::Remarkable => "remarkable",
        }
    }
}

/// the options of a registration
#[derive(Debug, Clone, Default)]
pub struct RegisterOptions {
    /// how this client describes itself (default: a browser client)
    pub description: DeviceDescription,
    /// the device's id, or when absent one derived from the platform's
    /// [`machine_id`](Platform::machine_id) and the client's
    /// [`name`](ClientOptions::name), so signing in again on the same machine gives the same id,
    /// or a new uuid where the name is empty or the platform has no machine id (default:
    /// absent)
    ///
    /// The derived id does not include the account, so every account signed in from one
    /// program on one machine registers under the same device id. Two copies of one program
    /// under one name share it too, and so cannot tell each other's syncs apart; give the
    /// second an id of its own or another name.
    pub device_id: Option<DeviceId>,
}

/// a one-time code from the account's connect page, whose `Debug` form leaves it out
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ConnectCode<'code>(&'code str);

impl<'code> ConnectCode<'code> {
    /// the number of characters in a connect code
    pub const LENGTH: usize = 8;

    /// check that `code` is as long as a connect code
    ///
    /// # Errors
    /// [`ConnectCodeError`] if `code` is not eight characters.
    pub fn parse(code: &'code str) -> std::result::Result<Self, ConnectCodeError> {
        let found = code.chars().count();
        if found == Self::LENGTH {
            Ok(Self(code))
        } else {
            Err(ConnectCodeError { found })
        }
    }

    /// the code as typed
    #[must_use]
    pub const fn as_str(&self) -> &'code str {
        self.0
    }
}

impl Debug for ConnectCode<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectCode")
            .finish_non_exhaustive()
    }
}

/// a connect code has the wrong length
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnectCodeError {
    /// the number of characters it has
    pub found: usize,
}

impl Display for ConnectCodeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "a connect code has {} characters and this one has {}",
            ConnectCode::LENGTH,
            self.found
        )
    }
}

impl std::error::Error for ConnectCodeError {}

impl DeviceToken {
    /// exchange a one-time connect code for a device token, which does not expire
    ///
    /// `options` names the host that issues tokens, as it does for [`SessionToken::fetch`], and
    /// its [`name`](ClientOptions::name) goes into the default device id, so two programs on
    /// one machine register under different ids. With an empty name the device id is a new
    /// random one each time, as programs that give no name would share one. See
    /// [`RegisterOptions::device_id`].
    ///
    /// # Errors
    /// [`Error::Status`] if the code was refused, and [`Error::Validation`] with the answer
    /// as its [`text`](crate::ValidationError::text) if the answer is not a device token.
    pub async fn register<P: Platform>(
        platform: &P,
        code: ConnectCode<'_>,
        options: &ClientOptions,
        registration: &RegisterOptions,
    ) -> Result<Self, P> {
        let device_id = match &registration.device_id {
            Some(given) => given.clone(),
            None if options.name.is_empty() => DeviceId::new(&ItemId::mint().to_string()),
            None => match platform.machine_id().await {
                Some(machine) => DeviceId::derive(&machine, &name_of(options)),
                None => DeviceId::new(&ItemId::mint().to_string()),
            },
        };
        let url = format!("{}/token/json/2/device/new", options.auth_host);
        let body = json!({
            "code": code.as_str(),
            "deviceDesc": registration.description.as_wire(),
            "deviceID": device_id.as_str(),
        })
        .to_string()
        .into();
        // an empty bearer, as there is nothing to prove yet; never re-sent, as the code works once
        let request = Request {
            retryable: false,
            ..Request::new(
                Method::Post,
                url,
                vec![(AUTHORIZATION, Arc::from("Bearer"))],
                Some(body),
            )
        };
        let response = send_one(platform, &request).await?.into_response();
        if response.is_success() {
            let text = response.text();
            Ok(Self::parse(text.trim()).map_err(|error| {
                ValidationError::new(ValidationErrorKind::DeviceToken(error))
                    .with_text(text.as_ref())
            })?)
        } else {
            Err(Error::Status {
                status: response.status,
                body: response.body,
            })
        }
    }
}

impl SessionToken {
    /// exchange the device token for a session token
    ///
    /// [`Client::new`][crate::Client::new] calls this when a call first needs a session.
    ///
    /// # Errors
    /// [`Error::Status`] if the device token is no longer accepted, and
    /// [`Error::Validation`] if the answer is not a session token.
    #[cfg_attr(
        not(feature = "client"),
        doc = "",
        doc = "[crate::Client::new]: crate#features"
    )]
    pub async fn fetch<P: Platform>(
        platform: &P,
        device: &DeviceToken,
        options: &ClientOptions,
    ) -> Result<Self, P> {
        fetch(platform, device, &options.auth_host).await
    }
}

pub(crate) async fn fetch<P: Platform>(
    platform: &P,
    device: &DeviceToken,
    host: &str,
) -> Result<SessionToken, P> {
    let url = format!("{host}/token/json/2/user/new");
    let headers = vec![(
        AUTHORIZATION,
        Arc::from(format!("Bearer {}", device.as_str())),
    )];
    let request = Request::new(Method::Post, url, headers, Some(bytes::Bytes::new()));
    let response = send_one(platform, &request).await?.into_response();
    if response.is_success() {
        Ok(SessionToken::parse(response.text().trim())
            .map_err(ValidationErrorKind::SessionToken)?)
    } else {
        Err(Error::Status {
            status: response.status,
            body: response.body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ClientOptions, ConnectCode, ConnectCodeError, DeviceId, DeviceToken, RegisterOptions,
        SessionToken, TokenError,
    };
    use crate::error::{Error, ValidationErrorKind};
    use crate::fake::{AUTH_HOST, DEVICE_TOKEN, FakeCloud, SESSION, TestEnv};

    fn device() -> DeviceToken {
        DeviceToken::parse(DEVICE_TOKEN).unwrap()
    }

    fn auth_options() -> ClientOptions {
        ClientOptions {
            auth_host: AUTH_HOST.into(),
            ..ClientOptions::default()
        }
    }

    fn code() -> ConnectCode<'static> {
        ConnectCode::parse("abcdefgh").unwrap()
    }

    async fn register(
        env: &TestEnv,
        hosts: &ClientOptions,
    ) -> crate::error::Result<DeviceToken, TestEnv> {
        DeviceToken::register(env, code(), hosts, &RegisterOptions::default()).await
    }

    #[tokio::test]
    async fn a_connect_code_becomes_a_device_token() {
        let env = TestEnv::new(FakeCloud::default());
        let device = register(&env, &auth_options()).await.unwrap();
        assert_eq!(device.as_str(), DEVICE_TOKEN);
    }

    #[tokio::test]
    async fn registering_is_never_re_sent_since_a_code_works_once() {
        let env = TestEnv::new(FakeCloud::default());
        env.cloud().fail_requests(1);
        let failed = register(&env, &auth_options()).await;
        assert!(matches!(failed, Err(Error::Transport(_))), "{failed:?}");
        let once = env.cloud().calls().once;
        assert_eq!(once.len(), 1, "sent once and not again: {once:?}");
        assert!(once[0].ends_with("/device/new"), "{once:?}");
    }

    #[test]
    fn a_code_of_the_wrong_length_is_refused_as_it_is_read() {
        assert_eq!(
            ConnectCode::parse("short"),
            Err(ConnectCodeError { found: 5 })
        );
        assert_eq!(
            ConnectCode::parse("abcdefghi").unwrap_err().to_string(),
            "a connect code has 8 characters and this one has 9"
        );
        // characters, not bytes
        assert_eq!(ConnectCode::parse("abcdefgé").unwrap().as_str(), "abcdefgé");
        assert!(!format!("{:?}", code()).contains("abcdefgh"));
    }

    /// the device id the last registration sent
    fn registered_id(env: &TestEnv) -> String {
        let registration = env
            .cloud()
            .requests()
            .into_iter()
            .rfind(|request| request.url.ends_with("/device/new"))
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&registration.body).unwrap();
        body["deviceID"].as_str().unwrap().to_owned()
    }

    fn named(name: &'static str) -> ClientOptions {
        ClientOptions {
            name: name.into(),
            ..auth_options()
        }
    }

    #[tokio::test]
    async fn a_machine_registers_one_program_under_the_same_uuid_each_time() {
        let env = TestEnv::new(FakeCloud::default()).with_machine_id([7; 32]);
        register(&env, &named("notes")).await.unwrap();
        let first = registered_id(&env);
        register(&env, &named("notes")).await.unwrap();
        assert_eq!(registered_id(&env), first);
        let uuid = uuid::Uuid::try_parse(&first).unwrap();
        assert_eq!(
            uuid.hyphenated().to_string(),
            first,
            "a lower-case hyphenated uuid"
        );
        register(&env, &named("sketches")).await.unwrap();
        assert_ne!(registered_id(&env), first, "another program, another id");
        let elsewhere = TestEnv::new(FakeCloud::default()).with_machine_id([8; 32]);
        register(&elsewhere, &named("notes")).await.unwrap();
        assert_ne!(
            registered_id(&elsewhere),
            first,
            "another machine, another id"
        );
    }

    #[test]
    fn a_derived_id_stays_the_same_from_release_to_release() {
        let machine = crate::hash::sha256(b"machine");
        let name = crate::hash::sha256(b"notes");
        assert_eq!(
            DeviceId::derive(&machine, &name).as_str(),
            "64197807-b3e5-8682-91c3-9f30c8b77445"
        );
    }

    #[tokio::test]
    async fn a_machine_id_is_never_sent() {
        let machine = [7; 32];
        let env = TestEnv::new(FakeCloud::default()).with_machine_id(machine);
        register(&env, &named("notes")).await.unwrap();
        let hex = const_hex::encode(machine);
        let sent = env.cloud().requests();
        assert!(sent.iter().all(|request| {
            !request.url.contains(&hex) && !String::from_utf8_lossy(&request.body).contains(&hex)
        }));
    }

    #[tokio::test]
    async fn a_program_with_no_name_registers_under_a_new_uuid_each_time() {
        let env = TestEnv::new(FakeCloud::default()).with_machine_id([7; 32]);
        register(&env, &auth_options()).await.unwrap();
        let first = registered_id(&env);
        uuid::Uuid::try_parse(&first).unwrap();
        register(&env, &auth_options()).await.unwrap();
        assert_ne!(registered_id(&env), first);
    }

    #[tokio::test]
    async fn a_platform_with_no_machine_id_registers_under_a_new_uuid_each_time() {
        let env = TestEnv::new(FakeCloud::default());
        register(&env, &named("notes")).await.unwrap();
        let first = registered_id(&env);
        uuid::Uuid::try_parse(&first).unwrap();
        register(&env, &named("notes")).await.unwrap();
        assert_ne!(registered_id(&env), first);
    }

    #[tokio::test]
    async fn a_given_device_id_is_registered_as_given() {
        let env = TestEnv::new(FakeCloud::default()).with_machine_id([7; 32]);
        let registration = RegisterOptions {
            device_id: Some(DeviceId::new("chosen")),
            ..RegisterOptions::default()
        };
        DeviceToken::register(&env, code(), &auth_options(), &registration)
            .await
            .unwrap();
        assert_eq!(registered_id(&env), "chosen");
    }

    #[tokio::test]
    async fn registering_asks_the_auth_host_the_client_options_name() {
        let env = TestEnv::new(FakeCloud::default());
        register(&env, &auth_options()).await.unwrap();
        let elsewhere = ClientOptions {
            auth_host: "https://nowhere.test".into(),
            ..auth_options()
        };
        let error = register(&env, &elsewhere).await.unwrap_err();
        assert!(matches!(error, Error::Status { status: 404, .. }));
    }

    #[tokio::test]
    async fn a_device_token_becomes_a_session() {
        let env = TestEnv::new(FakeCloud::default());
        let session = SessionToken::fetch(&env, &device(), &auth_options())
            .await
            .unwrap();
        assert_eq!(session.as_str(), SESSION);
        assert_eq!(session.device_id().as_str(), "a-device");
        assert_eq!(session.into_inner(), SESSION);
    }

    #[tokio::test]
    async fn a_token_answered_with_a_trailing_newline_is_read() {
        let env = TestEnv::new(FakeCloud::default());
        env.cloud().answer_auth_with(&format!("{DEVICE_TOKEN}\n"));
        let device = register(&env, &auth_options()).await.unwrap();
        assert_eq!(device.as_str(), DEVICE_TOKEN);
        env.cloud().answer_auth_with(&format!("{SESSION}\r\n"));
        let session = SessionToken::fetch(&env, &device, &auth_options())
            .await
            .unwrap();
        assert_eq!(session.as_str(), SESSION);
    }

    #[tokio::test]
    async fn a_registration_answered_with_no_jwt_keeps_the_answer() {
        let env = TestEnv::new(FakeCloud::default());
        env.cloud().answer_auth_with("not a token");
        let error = register(&env, &auth_options()).await.unwrap_err();
        let Error::Validation(error) = error else {
            panic!("expected a validation error, got {error:?}");
        };
        assert!(matches!(error.kind(), ValidationErrorKind::DeviceToken(_)));
        assert_eq!(error.text(), Some("not a token"));
    }

    #[tokio::test]
    async fn a_session_answered_with_no_jwt_is_refused_as_a_session() {
        let env = TestEnv::new(FakeCloud::default());
        env.cloud().answer_auth_with("not a token");
        let error = SessionToken::fetch(&env, &device(), &auth_options())
            .await
            .unwrap_err();
        let Error::Validation(error) = error else {
            panic!("expected a validation error, got {error:?}");
        };
        assert!(matches!(error.kind(), ValidationErrorKind::SessionToken(_)));
    }

    #[test]
    fn a_session_knows_the_device_it_registered_under() {
        // a jwt whose payload is {"device-id":"5bd526e8-a264-4e7b-ac82-78fbd72960b8"}
        let text =
            "header.eyJkZXZpY2UtaWQiOiI1YmQ1MjZlOC1hMjY0LTRlN2ItYWM4Mi03OGZiZDcyOTYwYjgifQ.sig";
        let token = SessionToken::parse(text).unwrap();
        assert_eq!(
            token.device_id().as_str(),
            "5bd526e8-a264-4e7b-ac82-78fbd72960b8"
        );
        assert_eq!(text.parse::<SessionToken>().unwrap(), token);
    }

    #[test]
    fn text_that_names_no_device_is_not_a_session_token() {
        assert_eq!(SessionToken::parse("opaque"), Err(TokenError::NotAJwt));
        // {"sub":"someone"}
        assert_eq!(
            SessionToken::parse("header.eyJzdWIiOiJzb21lb25lIn0.sig"),
            Err(TokenError::NoDeviceId)
        );
    }

    #[test]
    fn a_device_token_is_a_jwt_that_names_a_device_and_an_account() {
        // {"device-id":"a-device","auth0-userid":"auth0|an-account"}
        let text = "header.eyJkZXZpY2UtaWQiOiJhLWRldmljZSIsImF1dGgwLXVzZXJpZCI6ImF1dGgwfGFuLWFjY291bnQifQ.sig";
        let token = DeviceToken::parse(text).unwrap();
        assert_eq!(token.as_str(), text);
        assert_eq!(token.device_id().as_str(), "a-device");
        assert_eq!(token.account().as_str(), "auth0|an-account");
        assert_eq!(
            token.account().storage_name(),
            "6e0f8229c0e6841157c570e028b4514a73b6dcdd50510bd309458fd657289077"
        );
        assert_eq!(text.parse::<DeviceToken>().unwrap().into_inner(), text);
        assert!(DeviceToken::parse(text.trim_end_matches("sig")).is_ok());
        // {"sub":"someone"}, which names no device
        assert_eq!(
            DeviceToken::parse("header.eyJzdWIiOiJzb21lb25lIn0.sig"),
            Err(TokenError::NoDeviceId)
        );
        // {"device-id":"a-device"}, which names no account
        let unowned = "header.eyJkZXZpY2UtaWQiOiJhLWRldmljZSJ9.sig";
        assert_eq!(DeviceToken::parse(unowned), Err(TokenError::NoAccount));
        assert_eq!(
            TokenError::NoAccount.to_string(),
            "the device token has no auth0-userid claim"
        );
        assert!(SessionToken::parse(unowned).is_ok());
        // too few parts, too many, an empty header, a part that is not base64url, a payload
        // that is not json ("not json"), and one that is json but not an object ("[]")
        for wrong in [
            "opaque",
            "header.eyJzdWIiOiJzb21lb25lIn0",
            "header.eyJzdWIiOiJzb21lb25lIn0.sig.more",
            ".eyJzdWIiOiJzb21lb25lIn0.sig",
            "header.not base64!.sig",
            "head er.eyJzdWIiOiJzb21lb25lIn0.sig",
            "header.bm90IGpzb24.sig",
            "header.W10.sig",
        ] {
            assert_eq!(
                DeviceToken::parse(wrong),
                Err(TokenError::NotAJwt),
                "{wrong}"
            );
            assert_eq!(
                SessionToken::parse(wrong),
                Err(TokenError::NotAJwt),
                "{wrong}"
            );
        }
        assert_eq!(TokenError::NotAJwt.to_string(), "the token is not a jwt");
    }

    #[test]
    fn a_device_token_is_saved_as_a_json_string() {
        let json = serde_json::to_string(&device()).unwrap();
        assert_eq!(json, format!("\"{DEVICE_TOKEN}\""));
        assert_eq!(
            serde_json::from_str::<DeviceToken>(&json).unwrap(),
            device()
        );
        assert!(serde_json::from_str::<DeviceToken>("\"opaque\"").is_err());
        assert!(serde_json::from_str::<DeviceToken>("7").is_err());
    }

    #[test]
    fn a_token_is_left_out_of_its_debug_form() {
        let device = format!("{:?}", device());
        assert!(!device.contains(DEVICE_TOKEN), "{device}");
        assert!(device.contains("a-device"), "{device}");
        let session = format!("{:?}", SessionToken::parse(SESSION).unwrap());
        assert!(!session.contains(SESSION), "{session}");
        assert!(session.contains("a-device"), "{session}");
    }

    #[tokio::test]
    async fn a_transport_failure_is_not_a_refusal() {
        let env = TestEnv::new(FakeCloud::default());
        env.cloud().fail_requests(1);
        let error = SessionToken::fetch(&env, &device(), &auth_options())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Transport(_)));
    }
}
