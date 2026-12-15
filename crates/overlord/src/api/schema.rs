//! The types the API reads and answers. An answer's type is the type the route serializes (`http::ok` accepts only a
//! type utoipa derives a schema from), so `openapi.json`, and the web client generated from it, describe the bytes the
//! daemon sends. A request body (`…Body`) and a query (`Project`, …) deserialize: the routes decode their input into
//! them ([`super::extract`]), their `#[schema]` bounds enforced by the `deserialize_with` check beside each.
#![allow(
    clippy::large_enum_variant,
    clippy::struct_excessive_bools,
    clippy::doc_markdown,
    reason = "the shapes and words of the document: a type's doc comment is its description"
)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::openapi::schema::{
    AdditionalProperties, AnyOfBuilder, Array, ArrayBuilder, Object, ObjectBuilder, Schema,
    SchemaType,
};
use utoipa::openapi::{RefOr, Type as OasType};
use utoipa::{IntoParams, PartialSchema, ToSchema};

use super::extract::{self, ANY};
use crate::config::row::{Section, SettingRow, Tab};
use crate::footprint::status::FootprintStatus;
use crate::processes::load::Load;
use crate::processes::measure::LoadSource;
use crate::processes::pass::{Axis, Held, LoadBy};
use crate::profile::Profile;
use crate::secrets::Scope;

/// A boolean that is always `true` when present (`{"type": "boolean", "enum": [true]}`).
fn only_true() -> Object {
    ObjectBuilder::new()
        .schema_type(OasType::Boolean)
        .enum_values(Some([true]))
        .build()
}

/// `true`, the one value an answer's flag holds (`{"type": "boolean", "enum": [true]}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct True;

/// `false`, the one value an answer's flag holds (`{"type": "boolean", "enum": [false]}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct False;

/// The boolean literal `VALUE` as JSON reads and writes it, for [`True`] and [`False`].
macro_rules! bool_literal {
    ($name:ident, $value:literal) => {
        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_bool($value)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                if bool::deserialize(d)? == $value {
                    Ok($name)
                } else {
                    Err(serde::de::Error::custom(concat!("expected ", $value)))
                }
            }
        }

        impl PartialSchema for $name {
            fn schema() -> RefOr<Schema> {
                ObjectBuilder::new()
                    .schema_type(OasType::Boolean)
                    .enum_values(Some([$value]))
                    .build()
                    .into()
            }
        }

        impl ToSchema for $name {}
    };
}
bool_literal!(True, true);
bool_literal!(False, false);

/// A list of strings with its count and each string's length bounded, as `extract::texts` checks them: utoipa's field
/// attributes bound the list, never its items.
fn texts(items: (Option<usize>, Option<usize>), length: (usize, Option<usize>)) -> Array {
    let item = ObjectBuilder::new()
        .schema_type(OasType::String)
        .min_length(Some(length.0))
        .max_length(length.1);
    ArrayBuilder::new()
        .items(item)
        .min_items(items.0)
        .max_items(items.1)
        .build()
}

/// `SeenBody.ids`: todo ids, none empty.
fn todo_ids() -> Array {
    texts((None, None), (1, None))
}

/// `ResolveBody.paths`: at most 50, each of 1 to 4096.
fn resolved_paths() -> Array {
    texts((None, Some(50)), (1, Some(4096)))
}

/// `null`, the one value (`{"type": "null"}`).
fn only_null() -> Object {
    ObjectBuilder::new().schema_type(OasType::Null).build()
}

/// `T`'s branches (utoipa writes an enum as `oneOf`) as `anyOf`: a value may fit more than one.
fn any_of<T: PartialSchema>() -> RefOr<Schema> {
    match T::schema() {
        RefOr::T(Schema::OneOf(one)) => one
            .items
            .into_iter()
            .fold(AnyOfBuilder::new(), AnyOfBuilder::item)
            .into(),
        other => other,
    }
}

/// `T`'s object open to more properties than it names (`additionalProperties: {}`): what the agent or a store adds
/// passes through.
fn open<T: PartialSchema>() -> RefOr<Schema> {
    match T::schema() {
        RefOr::T(Schema::Object(mut object)) => {
            let any = ObjectBuilder::new()
                .schema_type(SchemaType::AnyValue)
                .build();
            object.additional_properties = Some(Box::new(AdditionalProperties::RefOr(RefOr::T(
                Schema::Object(any),
            ))));
            RefOr::T(Schema::Object(object))
        }
        other => other,
    }
}

/// A component whose schema is another type's, reshaped: `$name` is `$shape::<$of>()`, and holds what `$of` refers
/// to.
macro_rules! reshaped {
    ($(#[$doc:meta])* $name:ident = $shape:ident($of:ty)) => {
        $(#[$doc])*
        #[derive(Debug, Serialize)]
        pub struct $name;

        impl PartialSchema for $name {
            fn schema() -> RefOr<Schema> {
                $shape::<$of>()
            }
        }

        impl ToSchema for $name {
            fn schemas(schemas: &mut Vec<(String, RefOr<Schema>)>) {
                <$of as ToSchema>::schemas(schemas);
            }
        }
    };
}

reshaped!(
    /// A form's answer: its fields, or its cancellation.
    AnswerBody = any_of(FormAnswer)
);
reshaped!(
    /// One frame of a session's event stream.
    SessionEvent = any_of(SessionEventFrame)
);
reshaped!(
    /// overlordd's own frame: the stream's hello, or its reset.
    OverlordFrame = any_of(SessionEventOverlordData)
);
reshaped!(
    /// A ticket, as the ticket store prints it.
    Ticket = open(TicketFields)
);
reshaped!(
    /// An agent event, as the agent wrote it.
    SessionEventAgentData = open(SessionEventAgentDataFields)
);
reshaped!(
    /// A form field's value.
    AnswerValue = any_of(AnswerBodyV0DataValue)
);

/// A request enum's value as the wire spells it (`"xhigh"`, `"image/png"`).
pub fn wire_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        _ => String::new(),
    }
}

/// A file's bytes, typed by its media type.
#[derive(Debug, Serialize, ToSchema)]
#[schema(value_type = String, format = Binary)]
pub struct Binary(pub Vec<u8>);

/// The workspace a read or an action is about, required.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Project {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[param(min_length = 1)]
    pub project: String,
}

/// The workspace an action is about, when the caller names one.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MaybeProject {
    #[serde(default, deserialize_with = "extract::opt_text::<_, 1, ANY>")]
    #[param(min_length = 1, nullable = false)]
    pub project: Option<String>,
}

/// A finished registration: the challenge its options carried, and the credential `PublicKeyCredential#toJSON` wrote.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterBody {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub challenge: String,
    #[schema(value_type = RegistrationResponse)]
    pub credential: webauthn_rs::prelude::RegisterPublicKeyCredential,
}

/// `RegistrationResponseJSON`, as far as the server reads it. A member the spec omits when null may come as null from
/// a browser that writes it anyway; `clientExtensionResults` may be missing (some passkey providers leave it out), as
/// webauthn-rs reads its absence as no extension output.
#[derive(Debug, Serialize, ToSchema)]
pub struct RegistrationResponse {
    pub id: String,
    #[serde(rename = "rawId")]
    pub raw_id: String,
    #[serde(rename = "type")]
    pub type_: String,
    #[schema(inline)]
    pub response: AttestationResponse,
    #[serde(rename = "clientExtensionResults")]
    #[schema(required = false)]
    pub client_extension_results: serde_json::Value,
    #[serde(rename = "authenticatorAttachment")]
    pub authenticator_attachment: Option<String>,
}

/// `AuthenticatorAttestationResponseJSON`, as far as the server reads it.
#[derive(Debug, Serialize, ToSchema)]
pub struct AttestationResponse {
    #[serde(rename = "attestationObject")]
    pub attestation_object: String,
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    pub transports: Option<Vec<String>>,
}

/// A finished login: the challenge its options carried, and the credential `PublicKeyCredential#toJSON` wrote.
#[derive(Debug, Deserialize, ToSchema)]
pub struct LoginBody {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub challenge: String,
    #[schema(value_type = AuthenticationResponse)]
    pub credential: webauthn_rs::prelude::PublicKeyCredential,
}

/// `AuthenticationResponseJSON`, as far as the server reads it; `clientExtensionResults` may be missing, as in
/// [`RegistrationResponse`].
#[derive(Debug, Serialize, ToSchema)]
pub struct AuthenticationResponse {
    pub id: String,
    #[serde(rename = "rawId")]
    pub raw_id: String,
    #[serde(rename = "type")]
    pub type_: String,
    #[schema(inline)]
    pub response: AssertionResponse,
    #[serde(rename = "clientExtensionResults")]
    #[schema(required = false)]
    pub client_extension_results: serde_json::Value,
    #[serde(rename = "authenticatorAttachment")]
    pub authenticator_attachment: Option<String>,
}

/// `AuthenticatorAssertionResponseJSON`.
#[derive(Debug, Serialize, ToSchema)]
pub struct AssertionResponse {
    #[serde(rename = "authenticatorData")]
    pub authenticator_data: String,
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    pub signature: String,
    #[serde(rename = "userHandle")]
    pub user_handle: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct RevokeBody {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub id: String,
}

pub use overlord_core::levels::Level;

/// Why an open ticket waits, first match wins: no session, its session gone, queued behind its session's head, its
/// start prompt pending, an ask or a pin for the user, a declared wait, failing checks, its merge slot (held for the user, called, call
/// expired, changes asked, waiting for a reviewer, under review, gate running, behind its base's call, waiting for its
/// call), running checks; `unknown` when nothing overlord holds explains it.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitingKind {
    Unassigned,
    SessionGone,
    Queued,
    Starting,
    Ask,
    Question,
    Wait,
    CiFailing,
    MergeAwaitsUser,
    MergeCalled,
    MergeExpired,
    ReviewChanges,
    ReviewWaiting,
    InReview,
    BaseBusy,
    MergePreparing,
    MergeCall,
    CiRunning,
    Unknown,
}

/// What an open ticket waits on: the few words under its status, its tooltip's sentence, the ticket it waits
/// behind (its slug), when one does, and the pin that asks the user: its title, one line of plain text, and its optional
/// Markdown body, drawn as a block rather than inlined in a sentence.
#[derive(Debug, Serialize, ToSchema)]
pub struct TicketWaiting {
    pub kind: WaitingKind,
    pub text: String,
    pub detail: String,
    #[schema(nullable = false)]
    pub ticket: Option<String>,
    #[schema(nullable = false)]
    pub note: Option<String>,
    #[schema(nullable = false)]
    pub note_body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Error {
    pub error: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoCounts {
    pub band: TodoTally,
    pub age: TodoTally,
    pub source: TodoTally,
    pub level: TodoTally,
    pub state: TodoTally,
    pub commitment: TodoTally,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoSummary {
    pub bands: TodoTally,
    pub unseen_needs: i64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoTally(pub BTreeMap<String, i64>);

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodosPage {
    pub items: Todos,
    pub total: i64,
    pub counts: TodoCounts,
    pub summary: TodoSummary,
    /// Absent from a Vigie older than 0.2, whose page is the last one: null.
    #[serde(default)]
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Todos(pub Vec<TodoListed>);

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoMatchesItem {
    pub id: String,
    #[schema(inline)]
    pub state: TodoState,
    #[schema(required = true)]
    pub postponed_until: Option<f64>,
    #[schema(inline)]
    pub level: Level,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoMatches(pub Vec<TodoMatchesItem>);

#[derive(Debug, Serialize, ToSchema)]
pub enum UsageReset {
    #[serde(rename = "absolute")]
    Absolute,
    #[serde(rename = "delta")]
    Delta,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Json(pub serde_json::Value);

#[derive(Debug, Serialize, ToSchema)]
pub struct Pool {
    #[serde(rename = "usedPct")]
    pub used_pct: f64,
    #[serde(rename = "nextResetAt")]
    #[schema(required = true)]
    pub next_reset_at: Option<f64>,
    pub approx: bool,
    #[serde(rename = "staleSince")]
    #[schema(required = true)]
    pub stale_since: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum State {
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "waiting")]
    Waiting,
    #[serde(rename = "stale")]
    Stale,
    #[serde(rename = "collecting")]
    Collecting,
    #[serde(rename = "no-reset")]
    NoReset,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Projection {
    #[schema(inline)]
    pub state: State,
    #[serde(rename = "usedPctAtReset")]
    #[schema(required = true)]
    pub used_pct_at_reset: Option<f64>,
    #[schema(required = true)]
    pub at: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Pace {
    #[schema(required = true)]
    pub short: Option<f64>,
    #[schema(required = true)]
    pub sustainable: Option<f64>,
    /// The pace over the whole history, × the weekly pace; absent from a Mimic that does not send it.
    pub long: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Lockout {
    pub at: f64,
    #[schema(required = true)]
    pub back: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum PredictionState {
    #[serde(rename = "learning")]
    Learning,
    #[serde(rename = "ready")]
    Ready,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Prediction {
    #[schema(inline)]
    pub state: PredictionState,
    #[serde(rename = "pLockout")]
    #[schema(required = true)]
    pub p_lockout: Option<f64>,
    #[serde(rename = "atP10")]
    #[schema(required = true)]
    pub at_p10: Option<f64>,
    #[serde(rename = "atP50")]
    #[schema(required = true)]
    pub at_p50: Option<f64>,
    #[serde(rename = "atP90")]
    #[schema(required = true)]
    pub at_p90: Option<f64>,
    #[serde(rename = "forHoursP50")]
    #[schema(required = true)]
    pub for_hours_p50: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SevenDay {
    #[serde(rename = "usedPct")]
    pub used_pct: f64,
    #[serde(rename = "resetsAt")]
    #[schema(required = true)]
    pub resets_at: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FiveHour {
    #[serde(rename = "usedPct")]
    pub used_pct: f64,
    #[serde(rename = "resetsAt")]
    #[schema(required = true)]
    pub resets_at: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LastError {
    #[schema(required = true)]
    pub status: Option<f64>,
    pub at: f64,
    #[serde(rename = "retryAt")]
    pub retry_at: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UsageAccountsItem {
    pub label: Option<String>,
    /// The plan's weekly allowance in Pro units (Pro 1, Max 5x 5, Ultra 10); `null` while the plan is unknown, absent
    /// from a Mimic older than its usage forecast.
    pub weight: Option<f64>,
    #[serde(rename = "sevenDay")]
    #[schema(inline, required = true)]
    pub seven_day: Option<SevenDay>,
    #[serde(rename = "fiveHour")]
    #[schema(inline, required = true)]
    pub five_hour: Option<FiveHour>,
    pub stale: bool,
    #[serde(rename = "lastError")]
    #[schema(inline, required = true)]
    pub last_error: Option<LastError>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Usage {
    #[schema(inline)]
    pub pool: Pool,
    #[schema(inline)]
    pub projection: Projection,
    #[schema(inline)]
    pub pace: Pace,
    #[schema(inline, required = true)]
    pub lockout: Option<Lockout>,
    #[schema(inline)]
    pub prediction: Option<Prediction>,
    #[schema(inline, nullable = false)]
    pub accounts: Option<Vec<UsageAccountsItem>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Status {
    #[serde(rename = "proxyRunning")]
    pub proxy_running: bool,
    #[schema(nullable = false)]
    pub restoring: Option<bool>,
    #[serde(rename = "poolLocked")]
    #[schema(nullable = false)]
    pub pool_locked: Option<bool>,
    #[serde(rename = "fallbackReady")]
    #[schema(nullable = false)]
    pub fallback_ready: Option<bool>,
    #[schema(inline)]
    pub usage: Option<Usage>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UsageStatus {
    #[schema(inline, required = true)]
    pub status: Option<Status>,
    pub at: f64,
}

/// Every workspace's sessions, how many of their omp agents run, and how many subagents (`task` children) those agents
/// run now; `subagents` is null when omp's agent mesh cannot say.
#[derive(Debug, Serialize, ToSchema)]
pub struct Prompted {
    pub session: String,
    #[schema(schema_with = only_true)]
    pub prompted: bool,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum StreamingBehavior {
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "followUp")]
    FollowUp,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct PromptBody {
    pub message: String,
    #[serde(
        default,
        deserialize_with = "extract::present",
        rename = "streamingBehavior"
    )]
    #[schema(inline, nullable = false)]
    pub streaming_behavior: Option<StreamingBehavior>,
    #[serde(deserialize_with = "extract::opt_items::<_, _, 0, 4>", default)]
    #[schema(max_items = 4, nullable = false)]
    pub images: Option<Vec<ImageContent>>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Type {
    #[serde(rename = "image")]
    Image,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum MimeType {
    #[serde(rename = "image/png")]
    ImagePng,
    #[serde(rename = "image/jpeg")]
    ImageJpeg,
    #[serde(rename = "image/gif")]
    ImageGif,
    #[serde(rename = "image/webp")]
    ImageWebp,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageContent {
    #[serde(rename = "type")]
    #[schema(inline)]
    pub type_: Type,
    pub data: String,
    #[serde(rename = "mimeType")]
    #[schema(inline)]
    pub mime_type: MimeType,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Steered {
    pub session: String,
    #[schema(schema_with = only_true)]
    pub steered: bool,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct SteerBody {
    pub text: String,
    #[serde(deserialize_with = "extract::opt_items::<_, _, 0, 4>", default)]
    #[schema(max_items = 4, nullable = false)]
    pub images: Option<Vec<ImageContent>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Aborted {
    pub session: String,
    #[schema(schema_with = only_true)]
    pub aborted: bool,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AbortBody {}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Queue {
    #[serde(rename = "steering")]
    Steering,
    #[serde(rename = "followUp")]
    FollowUp,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct QueuedMessageBody {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub message: String,
    #[schema(inline)]
    pub queue: Queue,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Delivered {
    pub session: String,
    #[schema(schema_with = only_true)]
    pub delivered: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Removed {
    pub session: String,
    pub removed: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum AnsweredState {
    #[serde(rename = "answered")]
    Answered,
    #[serde(rename = "cancelled")]
    Cancelled,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Answered {
    pub id: i64,
    #[schema(inline)]
    pub state: AnsweredState,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum AnswerBodyV0DataValue {
    V0(String),
    V1(f64),
    V2(bool),
    V3(Vec<String>),
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum FormAnswer {
    V0 {
        #[schema(value_type = BTreeMap<String, AnswerValue>, inline)]
        data: BTreeMap<String, AnswerBodyV0DataValue>,
        #[serde(deserialize_with = "extract::opt_text::<_, 0, 8192>", default)]
        #[schema(max_length = 8192, nullable = false)]
        lines: Option<String>,
    },
    V1 {
        #[schema(schema_with = only_true)]
        cancelled: bool,
    },
}

/// The agent's model picker, passed through: the keys it adds beside the named ones are kept.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ModelPicker {
    /// One row per model, as omp writes it.
    pub rows: Vec<serde_json::Value>,
    pub recent: u64,
    pub total: u64,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ModelSet {
    pub session: String,
    pub model: String,
}

/// What `POST /sessions/{id}/new` answers: the session, and the session file its new conversation writes.
#[derive(Debug, Serialize, ToSchema)]
pub struct NewConversation {
    pub session: String,
    #[serde(rename = "sessionFile")]
    pub session_file: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum ThinkingLevel {
    #[serde(rename = "inherit")]
    Inherit,
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "minimal")]
    Minimal,
    #[serde(rename = "low")]
    Low,
    #[serde(rename = "medium")]
    Medium,
    #[serde(rename = "high")]
    High,
    #[serde(rename = "xhigh")]
    Xhigh,
    #[serde(rename = "max")]
    Max,
    #[serde(rename = "auto")]
    Auto,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ModelBody {
    #[serde(deserialize_with = "extract::opt_text::<_, 1, ANY>", default)]
    #[schema(min_length = 1, nullable = false)]
    pub model: Option<String>,
    #[serde(deserialize_with = "extract::opt_text::<_, 1, ANY>", default)]
    #[schema(min_length = 1, nullable = false)]
    pub provider: Option<String>,
    #[serde(
        deserialize_with = "extract::opt_text::<_, 1, ANY>",
        default,
        rename = "modelId"
    )]
    #[schema(min_length = 1, nullable = false)]
    pub model_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "extract::present",
        rename = "thinkingLevel"
    )]
    #[schema(inline, nullable = false)]
    pub thinking_level: Option<ThinkingLevel>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Model {
    #[serde(rename = "ref")]
    pub ref_: String,
    #[schema(required = true)]
    pub name: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Thinking {
    pub levels: Vec<String>,
    #[schema(required = true)]
    pub current: Option<String>,
    #[schema(inline, required = true)]
    pub model: Option<Model>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ThinkingSet {
    pub session: String,
    pub level: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ThinkingBody {
    #[schema(inline)]
    pub level: ThinkingLevel,
}

/// What the agent's compaction answered, passed through: the keys it adds beside the named ones are kept.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Compacted {
    pub summary: String,
    #[serde(rename = "shortSummary")]
    pub short_summary: String,
    #[serde(rename = "firstKeptEntryId")]
    pub first_kept_entry_id: String,
    #[serde(rename = "tokensBefore")]
    pub tokens_before: u64,
    /// The files the compacted turns read and changed, as omp writes them.
    pub details: serde_json::Value,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CompactBody {
    #[serde(
        default,
        deserialize_with = "extract::present",
        rename = "customInstructions"
    )]
    #[schema(nullable = false)]
    pub custom_instructions: Option<String>,
}

/// One slash command, passed through: the keys omp adds beside its name are kept.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CommandsCommandsItem {
    pub name: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The slash commands the agent lists, passed through: the keys it adds beside `commands` are kept.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Commands {
    #[schema(inline)]
    pub commands: Vec<CommandsCommandsItem>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// What the agent's move in the tree answered, passed through: the keys it adds beside `cancelled` are kept.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Navigated {
    pub cancelled: bool,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct NavigateBody {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>", rename = "entryId")]
    #[schema(min_length = 1)]
    pub entry_id: String,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub summarize: Option<bool>,
}

/// What the composer tells omp about its next-message offer.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum ComposerPredictionEvent {
    /// The chat renders offers: omp requests one after each completed turn from now on, and this answers the current
    /// one.
    #[serde(rename = "subscribe")]
    Subscribe,
    /// The chat painted the current offer.
    #[serde(rename = "shown")]
    Shown,
    /// The chat inserted choice `rank` into its draft.
    #[serde(rename = "accepted")]
    Accepted,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ComposerPredictionBody {
    #[schema(inline)]
    pub event: ComposerPredictionEvent,
    /// The inserted choice, 0 for the first; required with `accepted`.
    #[serde(deserialize_with = "extract::opt_int::<_, 0, 3>", default)]
    #[schema(minimum = 0, maximum = 3, nullable = false)]
    pub rank: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ComposerPrediction {
    /// The session's omp takes the composer-prediction commands (a fork build); a stock omp does not, and nothing was
    /// sent to it.
    pub supported: bool,
    /// The offer as omp holds it, most likely first; `null` when there is none (or the call was not `subscribe`).
    #[schema(required = true)]
    pub choices: Option<Vec<String>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Files {
    pub files: Vec<String>,
}

/// The `type` of an overlordd frame that opens a stream.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub enum HelloType {
    #[serde(rename = "hello")]
    Hello,
}

/// The `type` of an overlordd frame that ends a stream.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub enum ResetType {
    #[serde(rename = "reset")]
    Reset,
}

/// What the stream opens with: whether the agent is busy, and what it holds queued.
#[derive(Debug, Serialize, ToSchema)]
pub struct OverlordHello {
    pub busy: bool,
    pub pid: u32,
    pub queue: crate::rpc::watch::Queue,
    #[serde(rename = "type")]
    pub type_: HelloType,
}

/// Why the stream ends.
#[derive(Debug, Serialize, ToSchema)]
pub struct OverlordReset {
    pub reason: String,
    #[serde(rename = "type")]
    pub type_: ResetType,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(untagged)]
pub enum SessionEventOverlordData {
    Hello(OverlordHello),
    Reset(OverlordReset),
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionEventAgentDataFields {
    #[serde(rename = "type")]
    pub type_: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "event")]
pub enum SessionEventFrame {
    #[serde(rename = "overlord")]
    Overlord {
        #[schema(inline)]
        data: OverlordFrame,
    },
    #[serde(rename = "entry")]
    Entry {
        id: String,
        #[schema(inline)]
        data: crate::api::transcript::TranscriptEntry,
    },
    #[serde(rename = "agent")]
    Agent {
        id: String,
        #[schema(inline)]
        data: SessionEventAgentData,
    },
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct EventsAfter(pub String);

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionSummariesItem {
    pub session: String,
    #[schema(inline, required = true)]
    pub profile: Option<Profile>,
    pub main: bool,
    pub running: bool,
    #[schema(required = true)]
    pub working: Option<bool>,
    #[schema(required = true)]
    pub ticket: Option<String>,
    /// Its omp child's pid while the child runs (the `agent://<pid>` other sessions message it at); null once it is gone.
    #[schema(required = true)]
    pub pid: Option<u32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionSummaries(pub Vec<SessionSummariesItem>);

#[derive(Debug, Serialize, ToSchema)]
pub struct Pr {
    pub number: f64,
    #[schema(required = true)]
    pub url: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TicketAlertsItem {
    pub kind: String,
    #[schema(required = true)]
    pub since: Option<String>,
    pub detail: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TicketFields {
    pub slug: String,
    #[schema(required = true)]
    pub id: Option<String>,
    pub title: String,
    pub body: String,
    #[schema(required = true)]
    pub session: Option<String>,
    #[schema(required = true)]
    pub pane: Option<String>,
    #[schema(required = true)]
    pub home: Option<String>,
    #[schema(required = true)]
    pub tab: Option<String>,
    #[schema(inline)]
    pub level: Level,
    #[schema(required = true)]
    pub repo: Option<String>,
    pub worktree: Option<String>,
    #[schema(required = true)]
    pub branch: Option<String>,
    #[schema(required = true)]
    pub created: Option<String>,
    #[schema(required = true)]
    pub closed: Option<String>,
    #[schema(inline, nullable = false)]
    pub pr: Option<Pr>,
    #[schema(inline, nullable = false)]
    pub alerts: Option<Vec<TicketAlertsItem>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AsideSent {
    pub sent: True,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Action {
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "rename")]
    Rename,
    #[serde(rename = "close")]
    Close,
    #[serde(rename = "pause")]
    Pause,
    #[serde(rename = "delete")]
    Delete,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AsideBody {
    #[schema(inline)]
    pub action: Action,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub text: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoSourcesItem {
    pub channel: String,
    pub msg_id: String,
    #[schema(required = true)]
    pub permalink: Option<String>,
    #[schema(required = true)]
    pub sender: Option<String>,
    #[schema(required = true)]
    pub msg_ts: Option<f64>,
    #[schema(required = true)]
    pub chat: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum TodoState {
    #[serde(rename = "new")]
    New,
    #[serde(rename = "postponed")]
    Postponed,
    #[serde(rename = "in_progress")]
    InProgress,
    #[serde(rename = "delegating")]
    Delegating,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "stale")]
    Stale,
    #[serde(rename = "ask")]
    Ask,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "noise")]
    Noise,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Band {
    #[serde(rename = "needs")]
    Needs,
    #[serde(rename = "hand")]
    Hand,
    #[serde(rename = "later")]
    Later,
    #[serde(rename = "closed")]
    Closed,
}

/// whom the user's commitment to it came from: asked (they accepted what the sender asked them to take on) or made (they wrote they would do it); null when they did not commit to it
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Commitment {
    #[serde(rename = "asked")]
    Asked,
    #[serde(rename = "made")]
    Made,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Todo {
    pub id: String,
    pub title: String,
    pub text: String,
    pub source: String,
    #[schema(inline)]
    pub sources: Vec<TodoSourcesItem>,
    pub subjects: Vec<String>,
    #[schema(inline)]
    pub state: TodoState,
    #[schema(inline)]
    pub level: Level,
    #[schema(required = true)]
    pub postponed_until: Option<f64>,
    pub note: String,
    #[schema(required = true)]
    pub recorded_by: Option<String>,
    pub created_ts: f64,
    pub state_ts: f64,
    #[schema(required = true)]
    pub seen_ts: Option<f64>,
    /// the channel it came from: its first cited message's, a scan finding's cited channel, else its source
    pub channel: String,
    /// when the message it rests on was sent (the earliest), as its citation or its message id says; null when unknown
    #[schema(required = true)]
    pub cited_ts: Option<f64>,
    #[schema(inline)]
    pub band: Band,
    pub unseen: bool,
    #[schema(inline, required = true)]
    pub commitment: Option<Commitment>,
    /// when the commitment is due, stated or implied by its message; null without one
    #[schema(required = true)]
    pub due_ts: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum TodoStateBodyState {
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "stale")]
    Stale,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "noise")]
    Noise,
    #[serde(rename = "in_progress")]
    InProgress,
    #[serde(rename = "ask")]
    Ask,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "new")]
    New,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoStateBody {
    #[schema(inline)]
    pub state: TodoStateBodyState,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum TodoLevelBodyLevel {
    #[serde(rename = "CRITICAL")]
    Critical,
    #[serde(rename = "HIGH")]
    High,
    #[serde(rename = "MEDIUM")]
    Medium,
    #[serde(rename = "LOW")]
    Low,
    #[serde(rename = "NONE")]
    None,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoLevelBody {
    #[schema(inline)]
    pub level: TodoLevelBodyLevel,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct PostponeBody {
    pub window: PostponeWindow,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum PostponeWindow {
    #[serde(rename = "1h")]
    V1h,
    #[serde(rename = "1d")]
    V1d,
    #[serde(rename = "1w")]
    V1w,
    #[serde(rename = "1m")]
    V1m,
    #[serde(rename = "forever")]
    Forever,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoSendBody {
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum BulkAction {
    #[serde(rename = "state")]
    State,
    #[serde(rename = "level")]
    Level,
    #[serde(rename = "postpone")]
    Postpone,
    #[serde(rename = "hand-off")]
    HandOff,
    #[serde(rename = "undo")]
    Undo,
}

/// One action over many todos: `ids` is 1 to 1000 (1 to 20 for `hand-off`); `state` (and `note`), `level` or `window`
/// go with their action.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkBody {
    #[schema(inline)]
    pub action: BulkAction,
    #[serde(deserialize_with = "extract::texts::<_, 1, 1000, 1, ANY>")]
    #[schema(min_items = 1, max_items = 1000)]
    pub ids: Vec<String>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(inline, nullable = false)]
    pub state: Option<TodoStateBodyState>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(inline, nullable = false)]
    pub level: Option<TodoLevelBodyLevel>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub window: Option<PostponeWindow>,
}

/// One id's outcome: the todo as it is now, or the status and words its own route would have answered.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum BulkResult {
    Done {
        id: String,
        ok: True,
        todo: Todo,
    },
    Refused {
        id: String,
        ok: False,
        status: u16,
        error: String,
    },
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct BulkResults {
    pub results: Vec<BulkResult>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct InvestigatingTodoSourcesItem {
    pub channel: String,
    pub msg_id: String,
    #[schema(required = true)]
    pub permalink: Option<String>,
    #[schema(required = true)]
    pub sender: Option<String>,
    #[schema(required = true)]
    pub msg_ts: Option<f64>,
    #[schema(required = true)]
    pub chat: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct InvestigatingTodo {
    pub id: String,
    pub title: String,
    pub text: String,
    pub source: String,
    #[schema(inline)]
    pub sources: Vec<InvestigatingTodoSourcesItem>,
    pub subjects: Vec<String>,
    #[schema(inline)]
    pub state: TodoState,
    #[schema(inline)]
    pub level: Level,
    #[schema(required = true)]
    pub postponed_until: Option<f64>,
    pub note: String,
    #[schema(required = true)]
    pub recorded_by: Option<String>,
    pub created_ts: f64,
    pub state_ts: f64,
    #[schema(required = true)]
    pub seen_ts: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Investigating {
    #[schema(inline)]
    pub todo: InvestigatingTodo,
    pub slug: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Seen {
    pub seen: f64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct SeenBody {
    #[serde(deserialize_with = "extract::texts::<_, 0, ANY, 1, ANY>")]
    #[schema(schema_with = todo_ids)]
    pub ids: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Dismissed {
    pub id: String,
    pub dismissed: True,
}

/// The body of `PUT /host-alerts/{key}`: what an outside process says is wrong.
#[derive(Debug, Deserialize, ToSchema)]
pub struct HostAlertBody {
    /// What happened, in a few words (1 to 200 characters).
    #[schema(min_length = 1, max_length = 200)]
    pub what: String,
    /// What it means or the detail (up to 1000 characters).
    #[serde(default)]
    #[schema(nullable = false, max_length = 1000)]
    pub why: Option<String>,
    /// Seconds the alert lasts unless the caller renews it (1 to 86400); absent: until cleared.
    #[serde(default)]
    #[schema(nullable = false, minimum = 1, maximum = 86400)]
    pub ttl_seconds: Option<u32>,
}

/// An open host alert.
#[derive(Debug, Serialize, ToSchema)]
pub struct HostAlert {
    /// The episode id a dismissal names: `host:<key>:<since>`.
    pub id: String,
    pub key: String,
    pub what: String,
    pub why: String,
    pub since: String,
    #[schema(required = true)]
    pub expires: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HostAlertCleared {
    pub key: String,
    /// Whether the key was raised; clearing one that is not is not an error.
    pub cleared: bool,
}

/// Where a node's machine-change request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeApprovalState {
    /// Waiting for the user.
    Pending,
    /// The user approved it; the central is sending it to the node.
    Approving,
    /// The node took the approval and the run: it runs the command once its digest matches.
    Approved,
    /// The user denied it: it never runs.
    Denied,
    /// The node refused it (`approval_mismatch`): nothing ran.
    Refused,
    /// It ran on the node, and the user cancelled its password prompt there (`prompt_cancelled`): what needed the
    /// password did not run.
    Cancelled,
}

/// A machine change a session on a node asks for: the exact command, run only once the user approves it.
#[derive(Debug, Serialize, ToSchema)]
pub struct NodeApproval {
    /// The node's id (`nd_…`).
    pub node: String,
    /// The node's name, as it enrolled.
    pub node_name: String,
    /// The node's id for the request.
    pub request: String,
    /// The session that asks.
    pub session: String,
    /// The exact command line.
    pub command: String,
    /// SHA-256 of the command line: what an approval names.
    #[schema(pattern = "^[0-9a-f]{64}$")]
    pub command_sha256: String,
    /// SHA-256 of the script the command fetches and runs, when it does.
    #[schema(required = true, pattern = "^[0-9a-f]{64}$")]
    pub script_sha256: Option<String>,
    /// Why, in the session's words.
    pub why: String,
    pub requested: String,
    #[schema(required = true)]
    pub decided: Option<String>,
    pub state: NodeApprovalState,
    /// Its `run` was sent to the node, which may have run it even when the send did not come back taken: it is no
    /// longer denied, only approved again (a request runs at most once on the node).
    pub run_sent: bool,
}

/// Every machine-change request the nodes' sessions made since overlordd started, oldest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct NodeApprovals {
    pub approvals: Vec<NodeApproval>,
}

/// The user's answer to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeApprovalDecision {
    Approve,
    Deny,
}

/// The body of `POST /node-approvals/{node}/{request}`: an approval names the digest of the command the user saw.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeApprovalDecisionBody {
    pub decision: NodeApprovalDecision,
    /// SHA-256 of the command the card showed; required to approve.
    #[serde(default)]
    #[schema(nullable = false, pattern = "^[0-9a-f]{64}$")]
    pub command_sha256: Option<String>,
}

/// Where a user approval stands (`crate::approvals`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserApprovalState {
    /// Waiting for the user.
    Pending,
    /// The user approved it: the same call runs once, within 30 minutes.
    Approved,
    /// The user denied it: it never runs.
    Denied,
    /// Approved, and the call ran.
    Used,
    /// Nobody answered within a day, or the approved call was not made within 30 minutes.
    Expired,
}

/// A verb acting for the user that a session, a client token or the bearer asked to run: it runs only once the user
/// approves it here.
#[derive(Debug, Serialize, ToSchema)]
pub struct UserApproval {
    pub id: i64,
    /// The workspace it acts in; empty when it names none.
    pub workspace: String,
    /// The session's name, `the user` (a client token of theirs) or `overlordd` (the bearer).
    pub requester: String,
    /// `session`, `user` or `overlordd`.
    pub requester_kind: String,
    /// The verb (`merge admin ask`).
    pub verb: String,
    /// The words as typed after `overlord`; a secret setting's value reads `[secret]`.
    pub argv: Vec<String>,
    /// Why it needs the user.
    pub why: String,
    pub state: UserApprovalState,
    pub requested: String,
    #[schema(required = true)]
    pub decided: Option<String>,
}

/// The approvals of the last day, newest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct UserApprovals {
    pub approvals: Vec<UserApproval>,
}

/// The user's answer to an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserApprovalDecision {
    Approve,
    Deny,
}

/// The body of `POST /approvals/{id}`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UserApprovalDecisionBody {
    pub decision: UserApprovalDecision,
}

/// The queue: the pool, then running processes and the queue in admission order.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProcessesView {
    pub enabled: bool,
    pub sessions: u32,
    pub cpu: Axis,
    pub ram: Axis,
    pub entries: Vec<ProcessEntry>,
    /// Why the head of the queue waits, by the pass's own check; none when nothing tracked waits or the next pass
    /// starts it.
    #[schema(required = true)]
    pub held: Option<Held>,
    #[schema(inline)]
    pub source: LoadSource,
}

/// A session's head ticket in a process's workspace.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProcessEntryTicket {
    /// The ticket's key: what the Tasks page opens it by.
    pub slug: String,
    #[schema(required = true)]
    pub id: Option<String>,
    pub title: String,
}

/// One request as the page draws it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProcessEntry {
    pub id: String,
    #[schema(required = true)]
    pub session: Option<String>,
    pub workspace: String,
    #[schema(inline, required = true)]
    pub ticket: Option<ProcessEntryTicket>,
    pub command: String,
    pub cwd: String,
    #[schema(inline)]
    pub load: Load,
    #[serde(rename = "loadBy")]
    #[schema(required = true)]
    pub load_by: Option<LoadBy>,
    #[schema(required = true)]
    pub footprint: Option<FootprintStatus>,
    pub running: bool,
    pub position: usize,
    pub since: f64,
    pub service: bool,
    #[serde(rename = "untrackedBy")]
    #[schema(required = true)]
    pub untracked_by: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Settings {
    pub tabs: Vec<SettingsTab>,
    #[schema(inline)]
    pub sections: Vec<Section>,
    pub rows: Vec<SettingRow>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SettingsTab {
    #[schema(inline)]
    pub id: Tab,
    pub label: String,
    pub lead: String,
    #[schema(inline)]
    pub groups: Vec<Section>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Models {
    pub models: Vec<String>,
    /// The enabled models whose provider cannot force a tool call; still offered, marked "validated after the call"
    pub no_tool_choice: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Allowlist {
    pub selected: Vec<AllowlistChat>,
    pub available: Vec<AllowlistChat>,
    #[schema(required = true)]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AllowlistChat {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ValueBody {
    pub value: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct SettingRemoved {
    pub removed: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SecretState {
    #[schema(inline)]
    pub scope: Scope,
    pub name: String,
    pub set: bool,
}

/// Mimic's address and key, for the setup to check and keep.
#[derive(Debug, Deserialize, ToSchema)]
pub struct MimicBody {
    #[serde(deserialize_with = "extract::text::<_, 1, 2048>")]
    #[schema(min_length = 1, max_length = 2048)]
    pub url: String,
    #[serde(deserialize_with = "extract::text::<_, 1, 512>")]
    #[schema(min_length = 1, max_length = 512)]
    pub key: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CreateWorkspaceBody {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub model: String,
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub name: String,
    /// How many sessions to start besides the main session: none when absent, which leaves the main session to start
    /// the ones it wants.
    #[serde(deserialize_with = "extract::opt_int::<_, 0, 20>", default)]
    #[schema(minimum = 0, maximum = 20, nullable = false)]
    pub size: Option<i64>,
    #[serde(deserialize_with = "extract::opt_text::<_, 1, ANY>", default)]
    #[schema(min_length = 1, nullable = false)]
    pub repo: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct UpgradeBody {
    #[serde(deserialize_with = "extract::version")]
    #[schema(pattern = r"^[0-9]+\.[0-9]+\.[0-9]+$")]
    pub target: String,
}

/// What `POST /api/upgrade/quiesce` found: how long overlordd waited for its quiet point, and the tool calls its stop
/// cut (none at a quiet point).
#[derive(Debug, Serialize, ToSchema)]
pub struct UpgradeQuiesce {
    pub waited_s: f64,
    #[schema(inline)]
    pub cut: Vec<UpgradeQuiesceCutItem>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UpgradeQuiesceCutItem {
    pub session: String,
    pub call: String,
}

/// overlordd as a restart sees it: when this run started (epoch seconds, which a restarted overlordd answers anew), and
/// why a restart is refused now (an upgrade's own restart runs), `null` while one may run.
#[derive(Debug, Serialize, ToSchema)]
pub struct RestartStatus {
    pub started_ts: f64,
    pub refusal: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ResolvedFiles {
    pub files: Vec<crate::api::files::Resolved>,
}

/// A file attached to a prompt, stored on the host: where it is, and its size in bytes.
#[derive(Debug, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Uploaded {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ResolveBody {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub project: String,
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub session: String,
    #[serde(deserialize_with = "extract::texts::<_, 0, 50, 1, 4096>")]
    #[schema(schema_with = resolved_paths)]
    pub paths: Vec<String>,
}

/// `UserVerificationRequirement`; overlordd requires it in both ceremonies.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UserVerification {
    Required,
    Preferred,
    Discouraged,
}

/// `ResidentKeyRequirement`.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ResidentKey {
    Required,
    Preferred,
    Discouraged,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuthenticatorSelection {
    #[serde(rename = "residentKey", skip_serializing_if = "Option::is_none")]
    #[schema(inline, nullable = false)]
    pub resident_key: Option<ResidentKey>,
    #[serde(rename = "requireResidentKey")]
    pub require_resident_key: bool,
    #[serde(rename = "userVerification")]
    #[schema(inline)]
    pub user_verification: UserVerification,
}

/// The one credential type WebAuthn has.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub enum RegisterOptionsPubKeyCredParamsItemType {
    #[serde(rename = "public-key")]
    PublicKey,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RegisterOptionsPubKeyCredParamsItem {
    pub alg: i64,
    #[serde(rename = "type")]
    #[schema(inline)]
    pub type_: RegisterOptionsPubKeyCredParamsItemType,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Rp {
    pub id: String,
    pub name: String,
}

/// `PublicKeyCredentialUserEntityJSON`: `id` is the user handle, base64url.
#[derive(Debug, Serialize, ToSchema)]
pub struct User {
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub id: String,
    pub name: String,
}

/// `AuthenticatorTransport`.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Usb,
    Nfc,
    Ble,
    Internal,
    Hybrid,
    Test,
    Unknown,
}

/// `PublicKeyCredentialDescriptorJSON`: a credential the browser may use, or must not register again.
#[derive(Debug, Serialize, ToSchema)]
pub struct CredentialDescriptor {
    pub id: String,
    #[serde(rename = "type")]
    #[schema(inline)]
    pub type_: RegisterOptionsPubKeyCredParamsItemType,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(inline, nullable = false)]
    pub transports: Option<Vec<Transport>>,
}

/// `AttestationConveyancePreference`.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Attestation {
    None,
    Indirect,
    Direct,
}

/// `credProtect`'s policies.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum CredentialProtectionPolicy {
    UserVerificationOptional,
    UserVerificationOptionalWithCredentialIDList,
    UserVerificationRequired,
}

/// The registration's extension inputs: credProtect (user verification required), uvm and credProps.
#[derive(Debug, Serialize, ToSchema)]
pub struct RegistrationExtensions {
    #[serde(
        rename = "credentialProtectionPolicy",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(inline, nullable = false)]
    pub credential_protection_policy: Option<CredentialProtectionPolicy>,
    #[serde(
        rename = "enforceCredentialProtectionPolicy",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(nullable = false)]
    pub enforce_credential_protection_policy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub uvm: Option<bool>,
    #[serde(rename = "credProps", skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub cred_props: Option<bool>,
}

/// `PublicKeyCredentialCreationOptionsJSON`, as webauthn-rs writes it.
#[derive(Debug, Serialize, ToSchema)]
pub struct RegisterOptions {
    #[schema(inline)]
    pub rp: Rp,
    #[schema(inline)]
    pub user: User,
    pub challenge: String,
    #[serde(rename = "pubKeyCredParams")]
    #[schema(inline)]
    pub pub_key_cred_params: Vec<RegisterOptionsPubKeyCredParamsItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub timeout: Option<u32>,
    #[serde(rename = "excludeCredentials", skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub exclude_credentials: Option<Vec<CredentialDescriptor>>,
    #[serde(
        rename = "authenticatorSelection",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(inline, nullable = false)]
    pub authenticator_selection: Option<AuthenticatorSelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(inline, nullable = false)]
    pub attestation: Option<Attestation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(inline, nullable = false)]
    pub extensions: Option<RegistrationExtensions>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Registered {
    pub id: String,
}

/// The login's extension inputs: uvm.
#[derive(Debug, Serialize, ToSchema)]
pub struct LoginExtensions {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub uvm: Option<bool>,
}

/// `PublicKeyCredentialRequestOptionsJSON`, as webauthn-rs writes it.
#[derive(Debug, Serialize, ToSchema)]
pub struct LoginOptions {
    pub challenge: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub timeout: Option<u32>,
    #[serde(rename = "rpId")]
    pub rp_id: String,
    #[serde(rename = "allowCredentials")]
    pub allow_credentials: Vec<CredentialDescriptor>,
    #[serde(rename = "userVerification")]
    #[schema(inline)]
    pub user_verification: UserVerification,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(inline, nullable = false)]
    pub extensions: Option<LoginExtensions>,
}

/// Whether the first passkey is still to be made.
#[derive(Debug, Serialize, ToSchema)]
pub struct Enrollment {
    pub open: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WebSession {
    pub csrf: String,
    pub subject: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Done {
    #[schema(schema_with = only_true)]
    pub ok: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PasskeysItem {
    #[serde(rename = "createdTs")]
    pub created_ts: f64,
    pub id: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Passkeys(pub Vec<PasskeysItem>);

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum SourceIconSource {
    #[serde(rename = "slack")]
    Slack,
    #[serde(rename = "gmail-work")]
    GmailWork,
    #[serde(rename = "gmail-perso")]
    GmailPerso,
    #[serde(rename = "whatsapp")]
    Whatsapp,
    #[serde(rename = "imessage")]
    Imessage,
}

/// A source's uploaded icon: where to fetch it, its content hash in the URL
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceIcon {
    #[schema(inline)]
    pub source: SourceIconSource,
    pub url: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceIcons {
    pub icons: Vec<SourceIcon>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceIconReset {
    #[schema(inline)]
    pub source: SourceIconSource,
    #[schema(schema_with = only_null)]
    pub url: (),
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum SourceIconUploadMimeType {
    #[serde(rename = "image/png")]
    ImagePng,
    #[serde(rename = "image/jpeg")]
    ImageJpeg,
    #[serde(rename = "image/webp")]
    ImageWebp,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceIconUpload {
    /// The picture's bytes, base64
    pub data: String,
    #[serde(rename = "mimeType")]
    #[schema(inline)]
    pub mime_type: SourceIconUploadMimeType,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupTarget {
    pub channel: String,
    pub msg_id: String,
    #[schema(required = true)]
    pub permalink: Option<String>,
    #[schema(required = true)]
    pub sender: Option<String>,
    #[schema(required = true)]
    pub msg_ts: Option<f64>,
    #[schema(required = true)]
    pub chat: Option<String>,
}

/// an event's fields as a change names them; null ones stay as they are (update) or unset (create)
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct EventFields {
    #[schema(required = true)]
    pub title: Option<String>,
    /// RFC 3339 with its offset
    #[schema(required = true)]
    pub start: Option<String>,
    #[schema(required = true)]
    pub end: Option<String>,
    /// IANA zone
    #[schema(required = true)]
    pub timezone: Option<String>,
    pub attendees: Vec<String>,
    #[schema(required = true)]
    pub location: Option<String>,
    #[schema(required = true)]
    pub description: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupDecision {
    pub question: String,
    /// what Yes tells the sender
    pub yes: String,
    /// what No tells the sender
    pub no: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Op {
    #[serde(rename = "create")]
    Create,
    #[serde(rename = "update")]
    Update,
    #[serde(rename = "delete")]
    Delete,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Calendar {
    #[serde(rename = "work")]
    Work,
    #[serde(rename = "perso")]
    Perso,
}

/// the existing event an update or a delete acts on
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Match {
    #[schema(required = true)]
    pub title: Option<String>,
    #[schema(required = true)]
    pub start: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupCalendar {
    #[schema(inline)]
    pub op: Op,
    #[schema(inline)]
    pub calendar: Calendar,
    pub event: EventFields,
    #[serde(rename = "match")]
    #[schema(inline, required = true)]
    pub match_: Option<Match>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum FollowupKind {
    #[serde(rename = "decision")]
    Decision,
    #[serde(rename = "calendar")]
    Calendar,
    #[serde(rename = "commitment")]
    Commitment,
    #[serde(rename = "done")]
    Done,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum FollowupState {
    #[serde(rename = "open")]
    Open,
    #[serde(rename = "looking")]
    Looking,
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "sending")]
    Sending,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "dismissed")]
    Dismissed,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Answer {
    #[serde(rename = "yes")]
    Yes,
    #[serde(rename = "no")]
    No,
}

/// what the scan proposed the user do about a todo's message: a yes/no answer, one calendar change, a commitment (asked of them, to accept or refuse; or made by them, done at once), or once a commitment's todo is done the reply telling its person so, run only on their click
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Followup {
    pub id: i64,
    pub todo_id: String,
    #[schema(inline)]
    pub kind: FollowupKind,
    pub target: FollowupTarget,
    #[schema(required = true)]
    pub decision: Option<FollowupDecision>,
    #[schema(required = true)]
    pub calendar: Option<FollowupCalendar>,
    #[schema(required = true)]
    pub commitment: Option<FollowupCommitment>,
    #[schema(inline)]
    pub state: FollowupState,
    #[schema(inline, required = true)]
    pub answer: Option<Answer>,
    #[schema(required = true)]
    pub draft: Option<String>,
    /// a commitment refusal's reason, in the user's words, as they last wrote it
    #[schema(required = true)]
    pub comment: Option<String>,
    #[schema(required = true)]
    pub event_id: Option<String>,
    /// the event an update or a delete acts on, as overlord's run read it: title, start, end, location, attendees, link
    #[schema(required = true)]
    pub current: Option<serde_json::Map<String, serde_json::Value>>,
    /// who carries the order out: `overlord`
    #[schema(required = true)]
    pub scout: Option<String>,
    /// when the order went out
    #[schema(required = true)]
    pub dispatched_ts: Option<f64>,
    /// a decision's {sent_id} or {copied}; a calendar change's {event_id, link}
    #[schema(required = true)]
    pub result: Option<serde_json::Map<String, serde_json::Value>>,
    #[schema(required = true)]
    pub error: Option<String>,
    pub created_ts: f64,
    pub updated_ts: f64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoListedSourcesItem {
    pub channel: String,
    pub msg_id: String,
    #[schema(required = true)]
    pub permalink: Option<String>,
    #[schema(required = true)]
    pub sender: Option<String>,
    #[schema(required = true)]
    pub msg_ts: Option<f64>,
    #[schema(required = true)]
    pub chat: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TodoListed {
    pub id: String,
    pub title: String,
    pub text: String,
    pub source: String,
    #[schema(inline)]
    pub sources: Vec<TodoListedSourcesItem>,
    pub subjects: Vec<String>,
    #[schema(inline)]
    pub state: TodoState,
    #[schema(inline)]
    pub level: Level,
    #[schema(required = true)]
    pub postponed_until: Option<f64>,
    pub note: String,
    #[schema(required = true)]
    pub recorded_by: Option<String>,
    pub created_ts: f64,
    pub state_ts: f64,
    #[schema(required = true)]
    pub seen_ts: Option<f64>,
    /// the channel it came from: its first cited message's, a scan finding's cited channel, else its source
    pub channel: String,
    /// when the message it rests on was sent (the earliest), as its citation or its message id says; null when unknown
    #[schema(required = true)]
    pub cited_ts: Option<f64>,
    #[schema(inline)]
    pub band: Band,
    pub unseen: bool,
    pub followups: Vec<Followup>,
    #[schema(inline, required = true)]
    pub commitment: Option<Commitment>,
    /// when the commitment is due, stated or implied by its message; null without one
    #[schema(required = true)]
    pub due_ts: Option<f64>,
}

/// a decision's yes or no; a commitment's no (its refusal), or done once its todo is: the reply telling its person so
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum FollowupAnswerBodyAnswer {
    #[serde(rename = "yes")]
    Yes,
    #[serde(rename = "no")]
    No,
    #[serde(rename = "done")]
    Done,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupAnswerBody {
    #[schema(inline)]
    pub answer: FollowupAnswerBodyAnswer,
    /// a commitment refusal (answer no): why, in the user's words
    #[serde(deserialize_with = "extract::opt_text::<_, 0, 1000>", default)]
    #[schema(max_length = 1000, nullable = false)]
    pub comment: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum FollowupSendBodyAnswer {
    #[serde(rename = "yes")]
    Yes,
    #[serde(rename = "no")]
    No,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupSendBody {
    #[schema(inline)]
    pub answer: FollowupSendBodyAnswer,
    #[serde(deserialize_with = "extract::text::<_, 1, 10000>")]
    #[schema(min_length = 1, max_length = 10000)]
    pub body: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupApplyBody {
    /// send the guests Google's update
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub notify: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Target {
    pub channel: String,
    pub msg_id: String,
    pub recipient: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupDraft {
    pub followup: Followup,
    #[schema(inline)]
    pub target: Target,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupAnswered {
    pub followup: Followup,
    pub todo_state: String,
    /// when the answer was copied, not sent: the body for the clipboard
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub body: Option<String>,
    /// why it was copied
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub reason: Option<String>,
}

/// the thread's language, which every answer follows
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum Language {
    #[serde(rename = "fr")]
    Fr,
    #[serde(rename = "en")]
    En,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowupCommitment {
    /// what the user takes on, in one line
    pub ask: String,
    /// the deadline as the message words it, if any
    #[schema(required = true)]
    pub deadline: Option<String>,
    #[schema(inline)]
    pub language: Language,
    #[schema(inline)]
    pub origin: Commitment,
    /// whom the user made it to, as the message names them
    #[schema(required = true)]
    pub to: Option<String>,
    /// the deadline resolved: a date (due by its end) or an RFC 3339 time
    #[schema(required = true)]
    pub due: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VerbBody {
    /// the verb and its options, as typed after `overlord`
    #[serde(deserialize_with = "extract::items::<_, _, 1, ANY>")]
    #[schema(min_items = 1)]
    pub argv: Vec<String>,
    /// the client's stdin, base64
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub stdin: Option<String>,
    /// each file option's contents, base64, by the path as the option gives it
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub files: Option<BTreeMap<String, String>>,
    /// the client's working directory, absolute
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub cwd: Option<String>,
    /// the origin remote URL of the client's checkout
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub origin: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum MimicStateStatus {
    #[serde(rename = "not-configured")]
    NotConfigured,
    #[serde(rename = "unreachable")]
    Unreachable,
    #[serde(rename = "running")]
    Running,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MimicState {
    /// `mimic.url`, when set.
    #[schema(nullable = false)]
    pub url: Option<String>,
    #[schema(inline)]
    pub status: MimicStateStatus,
    /// Why it is not running.
    #[schema(nullable = false)]
    pub detail: Option<String>,
    /// The ids Mimic lists, in its order.
    pub models: Vec<String>,
    #[serde(rename = "fallbackReady")]
    #[schema(nullable = false)]
    pub fallback_ready: Option<bool>,
    #[schema(nullable = false)]
    pub restoring: Option<bool>,
    #[serde(rename = "poolLocked")]
    #[schema(nullable = false)]
    pub pool_locked: Option<bool>,
    #[serde(rename = "checkedAt")]
    pub checked_at: f64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub enum TitlesBodyItemsItemRole {
    #[serde(rename = "user")]
    User,
    #[serde(rename = "assistant")]
    Assistant,
    #[serde(rename = "ask")]
    Ask,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TitlesBodyItemsItem {
    #[serde(deserialize_with = "extract::text::<_, 1, 512>")]
    #[schema(min_length = 1, max_length = 512)]
    pub key: String,
    #[schema(inline)]
    pub role: TitlesBodyItemsItemRole,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct TitlesBody {
    #[serde(deserialize_with = "extract::items::<_, _, 0, 4000>")]
    #[schema(max_items = 4000, inline)]
    pub items: Vec<TitlesBodyItemsItem>,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum TitlesTitlesItemRole {
    #[serde(rename = "user")]
    User,
    #[serde(rename = "assistant")]
    Assistant,
    #[serde(rename = "ask")]
    Ask,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TitlesTitlesItem {
    pub key: String,
    #[schema(inline)]
    pub role: TitlesTitlesItemRole,
    pub title: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Titles {
    pub enabled: bool,
    pub pending: usize,
    #[schema(inline)]
    pub titles: Vec<TitlesTitlesItem>,
}

/// A `changed` event of `GET /stream`: the topics whose reads changed since the stream's last event.
#[derive(Debug, Serialize, ToSchema)]
pub struct StreamChanged {
    /// `snapshot`, `sessions`, `todos`, `processes`, `usage`, `upgrade`, `preflight`, `mcp-auth`, `skills`, `mimic`; per session `status:<session>` and `titles:<session>`; per framed open artifact `artifact:<id>`
    pub topics: Vec<String>,
}

/// An `artifact` event of `GET /stream`: a session of the workspace just published artifact `id`, for the page to show.
#[derive(Debug, Serialize, ToSchema)]
pub struct StreamArtifact {
    pub id: String,
    /// The session that published it.
    pub session: String,
}

/// `GET /stream`'s query: the workspace, and whether this page opens what is published (the Overlord shell does; a page
/// that shows one artifact alone does not).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StreamQuery {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[param(min_length = 1)]
    pub project: String,
    /// `true` when absent.
    #[serde(default)]
    #[param(nullable = false)]
    pub opens_artifacts: Option<bool>,
}

/// An empty JSON object.
#[derive(Debug, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct McpEmpty {}

#[derive(Debug, Serialize, ToSchema)]
pub struct McpServerInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct McpCapabilities {
    pub tools: McpEmpty,
}

/// `initialize`'s result.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct McpInitialized {
    pub protocol_version: String,
    pub capabilities: McpCapabilities,
    pub server_info: McpServerInfo,
    pub instructions: String,
}

/// `tools/list`'s result.
#[derive(Debug, Serialize, ToSchema)]
pub struct McpToolList {
    pub tools: Vec<crate::cli::tools::ListedTool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum McpTextKind {
    #[serde(rename = "text")]
    Text,
}

/// One text block of a tool's answer.
#[derive(Debug, Serialize, ToSchema)]
pub struct McpText {
    #[serde(rename = "type")]
    #[schema(inline)]
    pub kind: McpTextKind,
    pub text: String,
}

/// `tools/call`'s result: `isError` when the verb refused or failed.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct McpToolResult {
    pub content: Vec<McpText>,
    pub is_error: bool,
}

/// A JSON-RPC result: `initialize`'s, `tools/list`'s, `tools/call`'s, or `{}` (`ping`).
#[derive(Debug, Serialize, ToSchema)]
#[serde(untagged)]
pub enum McpResult {
    Initialized(McpInitialized),
    Tools(McpToolList),
    Called(McpToolResult),
    Empty(McpEmpty),
}

#[derive(Debug, Serialize, ToSchema)]
pub struct McpAnswerError {
    pub code: i64,
    pub message: String,
}

/// The JSON-RPC answer. `id` echoes the request's, whatever JSON it was (null for a message that did not parse).
#[derive(Debug, Serialize, ToSchema)]
pub struct McpAnswer {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub result: Option<McpResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(inline, nullable = false)]
    pub error: Option<McpAnswerError>,
}

/// A webhook from Vigie, as its signature covers it.
#[derive(Debug, Deserialize, ToSchema)]
pub struct VigieEvent {
    /// The event's id (a ULID), also `Vigie-Event-Id`: the idempotency key
    pub id: String,
    /// `scan.report`, `todo.closed`, `todos.changed` or `ping`
    #[serde(rename = "type")]
    pub kind: String,
    /// When Vigie made it, epoch seconds
    pub ts: f64,
    /// The type's payload
    #[schema(value_type = BTreeMap<String, String>)]
    pub data: serde_json::Map<String, serde_json::Value>,
}

/// What a taken webhook answers: the effect's own answer on its first delivery, the stored answer again on a
/// repeated id, or the refusal (`error`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
pub enum VigieEventTaken {
    /// The id was taken before: nothing ran again.
    Duplicate(VigieEventDuplicate),
    /// The effect's answer.
    Result(VigieEventResult),
    Error(Error),
}

/// A repeated id's answer: what the first delivery answered, as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VigieEventDuplicate {
    pub duplicate: bool,
    #[schema(required = true)]
    pub result: Option<VigieEventResult>,
}

/// An effect's answer: `ping` and the notices answer `ok`; `todo.closed` answers the pins it ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum VigieEventResult {
    Ended(VigieEventEnded),
    Ok(VigieEventOk),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VigieEventOk {
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VigieEventEnded {
    pub ended: Vec<VigieEndedPin>,
}

/// A pin a closed to-do ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VigieEndedPin {
    pub workspace: String,
    pub id: String,
}

/// A Mimic sign-in started: the page to open, where Anthropic shows the code to paste back
#[derive(Debug, Serialize, ToSchema)]
pub struct MimicSignIn {
    /// Anthropic's authorization page for a new account
    pub url: String,
}

/// The code Anthropic's page showed at the end of the sign-in, and the new account's name
#[derive(Debug, Deserialize, ToSchema)]
pub struct MimicSignInFinish {
    /// The code as the page shows it, `<code>#<state>`
    #[serde(deserialize_with = "extract::text::<_, 1, 4096>")]
    #[schema(min_length = 1, max_length = 4096)]
    pub code: String,
    /// The new account's name in Mimic (1 to 200 characters); absent: Mimic's default
    #[serde(default, deserialize_with = "extract::opt_text::<_, 1, 200>")]
    #[schema(nullable = false, min_length = 1, max_length = 200)]
    pub label: Option<String>,
}

/// A change to one Mimic account: each field present changes, each absent one stays
#[derive(Debug, Deserialize, ToSchema)]
pub struct MimicAccountChange {
    /// On: Mimic routes to it and reads its usage. Off: it stays listed with its credential and serves nothing
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub enabled: Option<bool>,
    /// Its new name in Mimic (1 to 200 characters, trimmed; Mimic refuses a blank one)
    #[serde(default, deserialize_with = "extract::opt_text::<_, 1, 200>")]
    #[schema(nullable = false, min_length = 1, max_length = 200)]
    pub label: Option<String>,
}

/// Mimic's accounts in a new order: every account's id (`status.accounts[].id`) once. Mimic's round-robin rotates in this order; its planner ignores it
#[derive(Debug, Deserialize, ToSchema)]
pub struct MimicAccountOrder {
    #[serde(deserialize_with = "extract::texts::<_, 1, 1000, 1, ANY>")]
    #[schema(min_items = 1, max_items = 1000)]
    pub ids: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct McpLoginServers {
    pub servers: Vec<crate::mcp_auth::ServerState>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct McpLoginBody {
    /// The server's name in mcp.json
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub server: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct McpLoginStarted {
    pub server: String,
    /// The authorization URL to open: omp waits there in the background until the login completes, fails or times out
    pub url: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct McpLoginRedirectBody {
    /// The server's name in mcp.json
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub server: String,
    /// The whole address the browser showed once the authorization page sent it on (`http://localhost:<port>/callback?code=…&state=…`)
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub address: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct McpLoginRelayed {
    pub server: String,
}

/// A login omp runs for the server now, or the last one, which failed
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "state")]
pub enum McpServerLogin {
    /// omp waits for the browser at `url`; `paste`: its redirect comes back to overlordd's machine, so the address a browser on another machine ends on can be pasted back (`POST /mcp-auth/redirect`); `since`: epoch milliseconds
    #[serde(rename = "waiting")]
    Waiting {
        url: String,
        paste: bool,
        since: i64,
    },
    /// The login failed or timed out: `error` is omp's words; `since`: epoch milliseconds
    #[serde(rename = "failed")]
    Failed { error: String, since: i64 },
}

#[derive(Debug, Serialize, ToSchema)]
pub enum McpServerTransport {
    #[serde(rename = "stdio")]
    Stdio,
    #[serde(rename = "http")]
    Http,
    #[serde(rename = "sse")]
    Sse,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum McpServerState {
    #[serde(rename = "mounted")]
    Mounted,
    #[serde(rename = "disabled")]
    Disabled,
    #[serde(rename = "needs-login")]
    NeedsLogin,
    #[serde(rename = "checking")]
    Checking,
    #[serde(rename = "error")]
    Error,
}

/// One server of mcp.json. Environment variables and headers are listed by name: their values are never read back
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    pub name: String,
    #[schema(inline)]
    pub transport: McpServerTransport,
    /// Overlord's own entry: it can be neither removed nor disabled
    pub managed: bool,
    pub enabled: bool,
    // mounted (sessions started now mount it; an HTTP one omp connected), disabled, needs-login (omp was refused for want of a login), checking (omp has not answered for it yet), or error (it could not be asked)
    #[schema(inline)]
    pub state: McpServerState,
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub args: Vec<String>,
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub env_names: Vec<String>,
    pub header_names: Vec<String>,
    /// An HTTP server that sends no Authorization of its own: an MCP OAuth login applies to it
    pub loginable: bool,
    /// Why the server could not be asked
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// omp is being asked of the server now: state is its last answer, or checking when it has none yet
    pub checking: bool,
    /// How many tools omp listed when it last connected the server
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<u32>,
    /// When omp last answered for the server, epoch milliseconds
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<i64>,
    /// A login omp runs for the server now, or the last one when it failed
    #[schema(nullable = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<McpServerLogin>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct McpServers {
    pub servers: Vec<McpServer>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub enum McpServerAddTransport {
    #[serde(rename = "stdio")]
    Stdio,
    #[serde(rename = "http")]
    Http,
}

/// A server to add: a stdio one by command, or an HTTP one by url, each with the fields of its kind
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct McpServerAdd {
    /// 1 to 64 letters, digits, - _ or .; not overlord
    pub name: String,
    #[schema(inline)]
    pub transport: McpServerAddTransport,
    /// stdio: the program
    #[serde(default)]
    #[schema(nullable = false)]
    pub command: Option<String>,
    /// stdio: its arguments
    #[serde(default)]
    pub args: Vec<String>,
    /// stdio: its working directory
    #[serde(default)]
    #[schema(nullable = false)]
    pub cwd: Option<String>,
    /// stdio: its environment variables
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// http: the server's URL
    #[serde(default)]
    #[schema(nullable = false)]
    pub url: Option<String>,
    /// http: its request headers
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// http: a bearer token, sent as the Authorization header
    #[serde(default)]
    #[schema(nullable = false)]
    pub token: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct McpServerName {
    /// The server's name in mcp.json
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct McpServerEnabled {
    /// The server's name in mcp.json
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Skill {
    pub name: String,
    /// The SKILL.md frontmatter's description
    pub description: String,
    /// Where omp found it: the marketplace name, ~/.agents/skills, or omp's provider name; null: one of omp's built-in skills
    pub source: Option<String>,
    /// Sessions load it; false: turned off (omp's disabledExtensions), listed so it can be turned on again
    pub enabled: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Skills {
    pub skills: Vec<Skill>,
}

/// What the roles' access is read against, and where each running session of the workspace stands
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RoleAccess {
    /// The MCP servers of mcp.json a role may name, Overlord's own left out (always loaded)
    pub servers: Vec<String>,
    /// The servers of `servers` turned off in mcp.json: no role starts with them, whatever its access says
    pub servers_off: Vec<String>,
    /// The skills a role may name: every skill omp lists, turned off ones included
    pub skills: Vec<String>,
    /// The skills of `skills` turned off (Settings → Skills): no role starts with them, whatever its access says
    pub skills_off: Vec<String>,
    /// Each role's overlord verbs, in `Profile` order: the tools of Overlord's MCP server its sessions see (the to-do,
    /// scout and notify ones only while Vigie is on). The role fixes them; no setting changes them
    pub verbs: Vec<RoleVerbs>,
    /// Why the verbs could not be listed (Overlord's tool catalogue or the Vigie setting could not be read); `verbs` is
    /// then empty. Null when they were
    #[schema(required = true)]
    pub verbs_error: Option<String>,
    /// Each session of the workspace with a running agent, in the order the sessions were created, the main one first
    pub sessions: Vec<RoleAccessSession>,
}

/// The overlord verbs a role's sessions call as tools
#[derive(Debug, Serialize, ToSchema)]
pub struct RoleVerbs {
    pub role: Profile,
    /// In the order Overlord's MCP server lists them
    pub verbs: Vec<RoleVerb>,
}

/// One overlord verb as a tool: its name and the first line of its description
#[derive(Debug, Serialize, ToSchema)]
pub struct RoleVerb {
    /// The tool's name, `subject_note`
    pub name: String,
    pub summary: String,
}

/// A running session and whether it runs the access its role has saved now
#[derive(Debug, Serialize, ToSchema)]
pub struct RoleAccessSession {
    pub name: String,
    /// The role whose access it starts with: lead (the main session), orchestrator, reviewer or worker (a bare session too)
    pub role: Profile,
    /// It started with the servers and skills its role has saved now; false: it gets them at its next start
    pub current: bool,
}

/// Skills to turn on or off for the sessions started from now on
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsEnabled {
    /// Skill names as the list gives them
    #[schema(min_items = 1)]
    pub names: Vec<String>,
    pub enabled: bool,
}

/// A role skill entry naming a removed skill source that could not be turned into skill names, and so was dropped
#[derive(Debug, Serialize, ToSchema)]
pub struct DroppedSkillEntry {
    /// The workspace whose role setting held it
    pub workspace: String,
    /// The role setting it was in, `sessions.skills.<role>`
    pub setting: String,
    /// The entry as it was stored, `@<source>` or `-@<source>`
    pub entry: String,
}

/// The dropped role skill entries nobody dismissed yet
#[derive(Debug, Serialize, ToSchema)]
pub struct DroppedSkillEntries {
    pub entries: Vec<DroppedSkillEntry>,
}

/// A scout source with an icon of its own, as a path parameter.
#[derive(Debug, Serialize, ToSchema)]
pub enum IconSource {
    #[serde(rename = "slack")]
    Slack,
    #[serde(rename = "gmail-work")]
    GmailWork,
    #[serde(rename = "gmail-perso")]
    GmailPerso,
    #[serde(rename = "whatsapp")]
    Whatsapp,
    #[serde(rename = "imessage")]
    Imessage,
}

/// What the Memory page reads: which docs, newest first, or a query's hits ranked
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MemoryQuery {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[param(min_length = 1)]
    pub project: String,
    /// Search text, ranked as `overlord memory search` ranks it; absent or empty: list newest first
    #[serde(default, deserialize_with = "extract::opt_text::<_, 0, ANY>")]
    #[param(nullable = false)]
    pub q: Option<String>,
    /// Sources to keep, comma-separated: subject, note, pin, session, retain; absent: all
    #[serde(default, deserialize_with = "extract::opt_text::<_, 0, ANY>")]
    #[param(nullable = false)]
    pub source: Option<String>,
    /// Keep rows stamped at or after this time (epoch seconds)
    #[serde(default)]
    #[param(nullable = false)]
    pub since: Option<f64>,
    /// Keep rows stamped at or before this time (epoch seconds)
    #[serde(default)]
    #[param(nullable = false)]
    pub until: Option<f64>,
    /// At most this many rows, 1 to 50; default 20
    #[serde(default)]
    #[param(nullable = false, minimum = 1, maximum = 50)]
    pub limit: Option<i64>,
    /// Rows to skip when listing (a search has no pages)
    #[serde(default)]
    #[param(nullable = false, minimum = 0)]
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub enum MemoryBackendName {
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "local")]
    Local,
    #[serde(rename = "hindsight")]
    Hindsight,
}

/// A hit's place in one of the two rankings, with the raw score (BM25 or cosine)
#[derive(Debug, Serialize, ToSchema)]
pub struct MemoryRanking {
    pub rank: usize,
    pub score: f64,
}

/// One memory row, and for a search hit the scores that ranked it
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRow {
    pub id: i64,
    /// subject, note, pin, session or retain
    pub source: String,
    /// The row's key within its source
    pub reference: String,
    /// The ticket it comes from, when it has one
    #[schema(required = true)]
    pub subject: Option<String>,
    /// When the record was written, epoch seconds
    pub ts: f64,
    pub text: String,
    pub tags: Vec<String>,
    /// Only a retained row can be deleted
    pub deletable: bool,
    /// Why it cannot be deleted
    #[schema(required = true)]
    pub undeletable_reason: Option<String>,
    /// Position among the hits, from 1; null when listing
    #[schema(required = true)]
    pub rank: Option<usize>,
    #[schema(inline, required = true)]
    pub lexical: Option<MemoryRanking>,
    #[schema(inline, required = true)]
    pub vector: Option<MemoryRanking>,
    /// The two rankings fused
    #[schema(required = true)]
    pub rrf: Option<f64>,
    /// The cross-encoder's score, when it read the hit
    #[schema(required = true)]
    pub rerank: Option<f64>,
    /// What the hits are ordered by
    #[schema(required = true)]
    pub score: Option<f64>,
}

/// The workspace's memory as the page shows it
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPage {
    #[schema(inline)]
    pub backend: MemoryBackendName,
    /// Why there are no rows, when the backend is not local
    #[schema(required = true)]
    pub reason: Option<String>,
    /// The search text; empty when listing
    pub query: String,
    /// Rows the index holds for the workspace
    pub docs: usize,
    /// Rows matching the filter; a search shows at most the limit of them
    pub total: usize,
    /// What the meaning ranking did on a search: used, or why skipped
    #[schema(required = true)]
    pub vector: Option<String>,
    /// What the cross-encoder did on a search: used, or why skipped
    #[schema(required = true)]
    pub rerank: Option<String>,
    pub rows: Vec<MemoryRow>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MemoryDeleted {
    pub id: i64,
}

// ── Prompts: the roles, the parts their stacks read, and every write to them (the Prompts & Roles study §9) ──────

/// What a write restates of its preview (`BlastRadiusV1.confirm`): the revision it edits over and the roles its change
/// reaches. The write is refused 409 when either moved since
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmV1 {
    /// The part's revision (its newest save, 0 before any), or the role stack's
    pub revision: i64,
    /// The roles reading the part, or the one role whose stack it is
    pub roles: Vec<Profile>,
}

/// What rewriting every brief after a prompt change did. The change is saved either way: `error` names a rewrite that
/// failed, every session then owing the change (`pending`)
#[derive(Debug, Serialize, ToSchema)]
pub struct Rebriefed {
    /// Some session reads other rules than before
    pub changed: bool,
    /// Sessions told now to re-read their prompt: a session holding a ticket, a standing session, the main session
    pub rebriefed: Vec<String>,
    /// Sessions owed a re-read, which their next dispatch or nudge carries
    pub pending: Vec<String>,
    /// Sessions whose pane the host no longer knows
    pub pane_gone: Vec<String>,
    /// The workspace's brief version after the rewrite
    pub version: i64,
    /// Why the rewrite failed; null when it ran
    #[schema(required = true)]
    pub error: Option<String>,
}

/// Who reads a part: every role that includes it, or one role alone
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PartScopeV1 {
    Shared,
    Local,
}

/// A part's text: a header, rules and a footer; or one prose text
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PartKindV1 {
    #[default]
    Ruled,
    Prose,
}

/// Who wrote a part: the binary ships it, or this workspace made it
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PartOwnerV1 {
    Repo,
    Workspace,
}

/// One part of a role's stack, in reading order: a part the workspace has (`present`), or one the stack names that it no
/// longer has (`missing`: a shipped part a release renamed or removed), which the role's prompt cannot render until the
/// stack leaves it out
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "state")]
pub enum IncludeV1 {
    #[serde(rename = "present", rename_all = "camelCase")]
    Present {
        part: String,
        title: String,
        /// 1 for the common prompt, which every stack reads first
        position: usize,
        scope: PartScopeV1,
        kind: PartKindV1,
        /// The part's rules this role does not read
        disabled_rules: Vec<String>,
        /// How many roles read the part
        used_by: usize,
    },
    #[serde(rename = "missing", rename_all = "camelCase")]
    Missing {
        part: String,
        position: usize,
        /// The part's rules this role does not read
        disabled_rules: Vec<String>,
    },
}

/// A role, and the stack of parts its sessions read
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RoleV1 {
    pub role: Profile,
    /// The workspace's word for a session of the role
    pub word: String,
    pub icon: String,
    pub stack: Vec<IncludeV1>,
    /// The workspace set the stack; false: the shipped one
    pub stack_edited: bool,
    /// The shipped stack changed since the workspace set its own
    pub shipped_stack_moved: bool,
    /// The stack's revision: what a write to it restates
    pub revision: i64,
    /// The sessions of the role, retired ones left out
    pub live_sessions: Vec<String>,
    /// The texts overlord writes for the role's sessions, which no setting edits, in reading order; the fixed section
    /// and the peers text are left out while the role's prompt does not render (`promptError`)
    pub generated: Vec<GeneratedLayerV1>,
    /// Why the role's prompt does not render now (a workspace text breaks it); null when it renders
    #[schema(required = true)]
    pub prompt_error: Option<String>,
    /// The model and effort a new session of the role starts on
    pub model: RoleModelV1,
}

/// An omp effort (thinking) level, as omp's `--thinking` names it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum EffortV1 {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Auto,
}

/// A role's model and effort: what a new session of the role starts on. A live session keeps the model it runs
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RoleModelV1 {
    /// A `provider/id`; null: the main session's (for the main session: the model its own session records, else the
    /// agent's default)
    #[schema(required = true)]
    pub model: Option<String>,
    /// The effort; null: the main session's (for the main session: the one its own session records, else omp's
    /// default)
    #[schema(required = true)]
    pub effort: Option<EffortV1>,
    /// The `provider/id:effort` selector a new session of the role is started on (omp's `--model`); null: the agent's
    /// default model
    #[schema(required = true)]
    pub starts_on: Option<String>,
}

/// A role's model and effort as a write sets them; null follows the main session's
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleModelBodyV1 {
    /// A `provider/id` with no `:effort` suffix; null: the main session's
    #[schema(required = true, min_length = 1)]
    pub model: Option<String>,
    /// Null: the main session's
    #[schema(required = true)]
    pub effort: Option<EffortV1>,
}

/// A text overlord writes for a role's sessions: read-only, labelled "generated by Overlord". `fixed` the fixed
/// section; `peers` the peers text a rule places with `{{ PEERS_START }}` (in its text or an example; refused in any
/// workspace text); `mcpInstructions` the overlord MCP server's
/// instructions for the role; `tools` the overlord verb tools the role sees
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GeneratedV1 {
    Fixed,
    Peers,
    McpInstructions,
    Tools,
}

/// Where a generated text sits in a role's reading order: `beforeStack` in omp's blocks, ahead of the prompt file
/// (the MCP instructions, the tools); `first` the prompt file's first text (the fixed section); `rule` the text of
/// that rule of a part of the stack (the peers text)
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "at", rename_all = "camelCase")]
pub enum GeneratedAtV1 {
    BeforeStack,
    First,
    Rule { part: String, rule: String },
}

/// One text overlord writes for a role's sessions; its text is the role's assembly piece of the same `generated`
#[derive(Debug, Serialize, ToSchema)]
pub struct GeneratedLayerV1 {
    pub what: GeneratedV1,
    pub at: GeneratedAtV1,
    /// The tools listed for `tools`, else the text's lines
    pub size: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RolesV1 {
    pub roles: Vec<RoleV1>,
}

/// One part of a stack as a write sets it
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StackIncludeBodyV1 {
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub part: String,
    /// The part's rules this role does not read
    #[serde(default)]
    pub disabled_rules: Vec<String>,
}

/// A role's new stack, in reading order, the common prompt first
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StackBodyV1 {
    pub includes: Vec<StackIncludeBodyV1>,
    pub confirm: ConfirmV1,
}

/// A stack to preview; null: back to the shipped one
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StackPreviewBodyV1 {
    #[schema(required = true)]
    pub includes: Option<Vec<StackIncludeBodyV1>>,
}

/// The confirm of a write that takes nothing else, and its note for History
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmBodyV1 {
    pub confirm: ConfirmV1,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

/// A role's stack saved, and the briefs rewritten after it
#[derive(Debug, Serialize, ToSchema)]
pub struct StackWrittenV1 {
    pub role: Profile,
    pub revision: i64,
    pub briefs: Rebriefed,
}

/// How many rules a ruled part has; zeros for a prose part
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuleCountsV1 {
    pub total: usize,
    pub active: usize,
    /// The workspace's own rules
    pub workspace: usize,
    /// Switched off in the part
    pub off: usize,
    /// With at least one pass and one fail example
    pub with_example_pair: usize,
    /// Written by overlord, not editable
    pub generated: usize,
}

/// A role reading a part
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsedByV1 {
    pub role: Profile,
    /// Its place in the role's stack, 1 for the first
    pub position: usize,
    pub disabled_rules: Vec<String>,
}

/// The shared part a role's own part was forked from
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForkedFromV1 {
    pub part: String,
    /// The source's revision when it was forked
    pub revision: i64,
    /// The source was saved since
    pub source_moved: bool,
}

/// One part, without its text
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PartSummaryV1 {
    pub id: String,
    pub title: String,
    pub owner: PartOwnerV1,
    pub scope: PartScopeV1,
    /// The role a local part belongs to; null for a shared one
    #[schema(required = true)]
    pub role: Option<Profile>,
    pub kind: PartKindV1,
    pub used_by: Vec<UsedByV1>,
    pub counts: RuleCountsV1,
    /// Lines of its text: a prose part's, or a ruled part's header, rule bodies and footer
    pub lines: usize,
    /// Its newest save, 0 before any: what a write to it restates
    pub revision: i64,
    /// The workspace changed it from what ships
    pub edited: bool,
    /// The shipped text changed under an edit of the workspace's
    pub base_moved: bool,
    #[schema(required = true)]
    pub forked_from: Option<ForkedFromV1>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PartsV1 {
    pub parts: Vec<PartSummaryV1>,
}

/// A part's header, footer or prose text
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BlockV1 {
    /// The template a session reads, placeholders kept: what a write takes
    pub template: String,
    /// Rendered as a session of the first role reading the part reads it; null when it does not render
    #[schema(required = true)]
    pub text: Option<String>,
    /// The shipped template; null for a part the workspace made
    #[schema(required = true)]
    pub repo_template: Option<String>,
    pub edited: bool,
    pub base_moved: bool,
}

/// Read always, or only while the user has not given their name
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum WhenV1 {
    #[default]
    Always,
    UserUnnamed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ExampleKindV1 {
    Pass,
    Fail,
}

/// An example of a rule: the rule followed (`pass`) or broken (`fail`), as a template
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ExampleV1 {
    pub kind: ExampleKindV1,
    pub text: String,
}

/// Where a rule is read among its part's rules: a repo rule's shipped place (a workspace rule's: last, before the
/// footer), first, or right after another rule
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "at", rename_all = "camelCase", deny_unknown_fields)]
pub enum RulePlaceV1 {
    Shipped,
    First,
    After { rule: String },
}

/// Who wrote a rule
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum RuleOriginV1 {
    Repo,
    Workspace,
}

/// One rule of a ruled part, a switched-off one included
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuleV1 {
    /// The rule's id, as `<rule id="…">` writes it
    pub id: String,
    pub part: String,
    pub origin: RuleOriginV1,
    /// The rule's body as a template, placeholders kept: what a write takes
    pub template: String,
    /// The body rendered as a session of the first role reading the part reads it; null when it does not render
    #[schema(required = true)]
    pub text: Option<String>,
    /// The shipped body; null for a rule of the workspace's own
    #[schema(required = true)]
    pub repo_template: Option<String>,
    /// The workspace changed the rule (text, examples, flag, place, switch) or wrote it
    pub edited: bool,
    /// The shipped body changed since the workspace's text was set over it
    pub base_moved: bool,
    pub active: bool,
    pub when: WhenV1,
    pub examples: Vec<ExampleV1>,
    pub place: RulePlaceV1,
    /// `peers` for the rule placing overlord's peers text: read-only, an edit is refused; null for any other
    #[schema(required = true)]
    pub generated: Option<GeneratedV1>,
}

/// The rules of a part, in reading order
#[derive(Debug, Serialize, ToSchema)]
pub struct RulesV1 {
    pub part: String,
    pub rules: Vec<RuleV1>,
    /// The workspace's brief version
    pub version: i64,
}

/// One part with its text: a ruled part's header, rules and footer, or a prose part's body
#[derive(Debug, Serialize, ToSchema)]
pub struct PartV1 {
    pub part: PartSummaryV1,
    #[schema(required = true)]
    pub header: Option<BlockV1>,
    #[schema(required = true)]
    pub footer: Option<BlockV1>,
    #[schema(required = true)]
    pub body: Option<BlockV1>,
    pub rules: Vec<RuleV1>,
}

/// A block of a part a write names
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum BlockNameV1 {
    Header,
    Footer,
    /// A prose part's whole text
    Body,
}

/// A ruled part's block
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum RuledBlockV1 {
    Header,
    Footer,
}

/// A block's new text
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BlockBodyV1 {
    pub text: String,
    pub confirm: ConfirmV1,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

/// A rule the workspace adds to a ruled part
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewRuleBodyV1 {
    pub id: String,
    /// The body as a template, with no `<rule>` or `<example>` tag lines
    pub text: String,
    #[serde(default)]
    pub examples: Vec<ExampleV1>,
    #[serde(default)]
    pub when: WhenV1,
    /// Absent: last, before the footer
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub place: Option<RulePlaceV1>,
    pub confirm: ConfirmV1,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

/// What an edit of one rule changes; an absent field keeps it
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RulePatchBodyV1 {
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub text: Option<String>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub examples: Option<Vec<ExampleV1>>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub active: Option<bool>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub when: Option<WhenV1>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub place: Option<RulePlaceV1>,
    pub confirm: ConfirmV1,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

/// A revision to restore, as a new revision
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreBodyV1 {
    pub rev: i64,
    pub confirm: ConfirmV1,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

/// The role a shared part is forked for: it reads the copy, its own, right before its own parts
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ForkBodyV1 {
    pub role: Profile,
    pub confirm: ConfirmV1,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

/// A role reading a new part, at its 1-based place in the role's stack (2 or more: the common prompt is first)
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PositionV1 {
    pub role: Profile,
    pub position: usize,
}

/// What a new shared part takes from a ruled part: rules, its header or its footer. A repo rule is copied and switched
/// off in its part; a rule of the workspace's own moves
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PromoteFromV1 {
    pub part: String,
    #[serde(default)]
    pub rules: Vec<String>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub block: Option<RuledBlockV1>,
}

/// A new shared part: empty, or promoted from another part's rules or block (`from`, which takes `confirm`: the
/// source part's)
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewPartBodyV1 {
    pub id: String,
    pub title: String,
    /// An empty part's kind; a promoted part is ruled
    #[serde(default)]
    pub kind: PartKindV1,
    pub roles: Vec<PositionV1>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub from: Option<PromoteFromV1>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub confirm: Option<ConfirmV1>,
    #[serde(default, deserialize_with = "extract::present")]
    #[schema(nullable = false)]
    pub note: Option<String>,
}

/// One change of a part, unsaved, to preview: what each write route takes, but its confirm and note
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum PartChangeV1 {
    SetBlock {
        block: BlockNameV1,
        text: String,
    },
    ResetBlock {
        block: BlockNameV1,
    },
    AddRule {
        id: String,
        text: String,
        #[serde(default)]
        examples: Vec<ExampleV1>,
        #[serde(default)]
        when: WhenV1,
        #[serde(default, deserialize_with = "extract::present")]
        #[schema(nullable = false)]
        place: Option<RulePlaceV1>,
    },
    EditRule {
        rule: String,
        #[serde(default, deserialize_with = "extract::present")]
        #[schema(nullable = false)]
        text: Option<String>,
        #[serde(default, deserialize_with = "extract::present")]
        #[schema(nullable = false)]
        examples: Option<Vec<ExampleV1>>,
        #[serde(default, deserialize_with = "extract::present")]
        #[schema(nullable = false)]
        active: Option<bool>,
        #[serde(default, deserialize_with = "extract::present")]
        #[schema(nullable = false)]
        when: Option<WhenV1>,
        #[serde(default, deserialize_with = "extract::present")]
        #[schema(nullable = false)]
        place: Option<RulePlaceV1>,
    },
    DeleteRule {
        rule: String,
    },
    Restore {
        rev: i64,
    },
    RestoreRule {
        rule: String,
        rev: i64,
    },
    Reset,
    Fork {
        role: Profile,
    },
    Promote {
        id: String,
        title: String,
        #[serde(default)]
        rules: Vec<String>,
        #[serde(default, deserialize_with = "extract::present")]
        #[schema(nullable = false)]
        block: Option<RuledBlockV1>,
        roles: Vec<PositionV1>,
    },
    Delete,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewBodyV1 {
    pub change: PartChangeV1,
}

/// A part saved (a fork's or a promotion's new part, the part itself otherwise), and the briefs rewritten after it
#[derive(Debug, Serialize, ToSchema)]
pub struct PartWrittenV1 {
    pub part: String,
    pub revision: i64,
    pub briefs: Rebriefed,
}

/// One save of a part
#[derive(Debug, Serialize, ToSchema)]
pub struct RevisionV1 {
    pub rev: i64,
    /// Who saved it: `user`, `migration`
    pub by: String,
    #[schema(required = true)]
    pub note: Option<String>,
    /// Epoch seconds
    pub ts: f64,
    /// The part as that revision reads over today's shipped text: a ruled part's TOML, a prose part's text
    pub source: String,
    /// A ruled part's header as that revision reads it, a template; null for a prose part
    #[schema(required = true)]
    pub header: Option<String>,
    /// A ruled part's footer as that revision reads it, a template; null for a prose part
    #[schema(required = true)]
    pub footer: Option<String>,
    /// A prose part's text as that revision reads it, a template; null for a ruled part
    #[schema(required = true)]
    pub body: Option<String>,
    /// A ruled part's rules as that revision reads them, switched-off ones included, in reading order; empty for a
    /// prose part. What a rule's history compares and restores.
    pub rules: Vec<RuleV1>,
}

/// Every save of a part, oldest first
#[derive(Debug, Serialize, ToSchema)]
pub struct RevisionsV1 {
    pub part: String,
    pub revisions: Vec<RevisionV1>,
}

/// What a problem breaks: a value the stack does not fill, a rule id given twice, a rule cited that the stack does not
/// read (a warning), the stack's own shape, a template that does not render
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ProblemKindV1 {
    PlaceholderMissing,
    IdCollision,
    DanglingRef,
    Stack,
    Template,
}

/// A problem a change brings to a role's stack: every kind but `danglingRef` refuses the write
#[derive(Debug, Serialize, ToSchema)]
pub struct ProblemV1 {
    pub kind: ProblemKindV1,
    pub role: Profile,
    pub detail: String,
}

/// The rule ids that differ, each list sorted
#[derive(Debug, Serialize, ToSchema)]
pub struct RuleDiffV1 {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
}

/// How a role's prompt changes
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RoleReachV1 {
    pub role: Profile,
    pub rule_diff: RuleDiffV1,
    /// A unified diff of the role's prompt, before then after
    pub text_diff: String,
}

/// Who a change reaches, as of now (from the database, no pane asked)
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionsReachV1 {
    /// Told to re-read at once: a session holding a ticket, a standing session, the main session
    pub told_now: Vec<String>,
    /// Owed a re-read their next dispatch or nudge carries
    pub next_dispatch: Vec<String>,
    /// Every session of a reached role: its system prompt takes the change at its next start
    pub next_start: Vec<String>,
    /// Sessions with no pane recorded
    pub pane_gone: Vec<String>,
}

/// What a write would do, nothing saved
#[derive(Debug, Serialize, ToSchema)]
pub struct BlastRadiusV1 {
    /// What the write restates
    pub confirm: ConfirmV1,
    /// The roles whose prompt changes
    pub roles: Vec<RoleReachV1>,
    pub sessions: SessionsReachV1,
    /// The problems the change brings
    pub problems: Vec<ProblemV1>,
}

/// How much of a session's system prompt an assembly is: overlord's texts alone (omp's own blocks are left out)
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AssemblyExactV1 {
    OverlordOnly,
}

/// Where a piece of a prompt comes from
#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SourceV1 {
    /// The fixed section: overlord's own text, never edited
    OverlordFixed,
    OverlordBlock {
        part: String,
        block: BlockNameV1,
    },
    OverlordRule {
        part: String,
        id: String,
        origin: RuleOriginV1,
    },
    /// An MCP server's instructions, which omp shows in its `MCP Server Instructions` block
    OverlordMcpInstructions {
        server: String,
    },
    /// One of the server's tools, which omp lists to the model as `mcp__<server>_<name>`: the text is its description
    OverlordTool {
        server: String,
        name: String,
    },
}

/// What a write edits to change a piece
#[derive(Debug, Serialize, ToSchema)]
pub struct EditRefV1 {
    pub part: String,
    #[schema(required = true)]
    pub block: Option<BlockNameV1>,
    #[schema(required = true)]
    pub rule: Option<String>,
}

/// One piece of a role's prompt, filled
#[derive(Debug, Serialize, ToSchema)]
pub struct PartTextV1 {
    pub source: SourceV1,
    pub text: String,
    /// Null for a text overlord writes
    #[schema(required = true)]
    pub editable: Option<EditRefV1>,
    /// What overlord wrote, read-only; null for a setting's text
    #[schema(required = true)]
    pub generated: Option<GeneratedV1>,
}

/// What a session of a role reads of overlord's texts, rendered for a stand-in session named `Session` (the main
/// session as itself): the whole prompt file, and in reading order the pieces of overlord's MCP server (its
/// instructions, then one per tool the role sees, `generated` `mcpInstructions` and `tools`: not in `text`), then the
/// prompt file's, which cut `text`
#[derive(Debug, Serialize, ToSchema)]
pub struct AssemblyV1 {
    pub exact: AssemblyExactV1,
    pub role: Profile,
    pub text: String,
    pub parts: Vec<PartTextV1>,
}

/// A password manager a node grants access to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub enum VaultProvider {
    #[serde(rename = "1password")]
    OnePassword,
    #[serde(rename = "bitwarden")]
    Bitwarden,
}

/// An enrolled node as the vault pane shows it.
#[derive(Debug, Serialize, ToSchema)]
pub struct VaultNode {
    /// The node's id (`nd_…`).
    pub node: String,
    /// The node's name, as it enrolled.
    pub name: String,
    /// Connected, with a heartbeat within 45 s.
    pub online: bool,
    /// What its last heartbeat advertised: `vault:1password`, `vault:bitwarden`.
    pub capabilities: Vec<String>,
    /// The Overlord release it runs, as its last `hello` named it; null when it has not linked since the central
    /// started or predates the self-upgrade.
    #[schema(required = true)]
    pub version: Option<String>,
    /// It runs the central's release, or has not said which: a node on another one takes no session until it moved.
    pub on_central_release: bool,
    /// Its move to the central's release, while one runs or once one failed.
    #[schema(required = true)]
    pub upgrade: Option<NodeUpgradeView>,
}

/// A node's move to the central's release.
#[derive(Debug, Serialize, ToSchema)]
pub struct NodeUpgradeView {
    pub state: NodeUpgradeStateView,
    /// The release it moves to.
    pub version: String,
    /// Why it failed.
    #[schema(required = true)]
    pub detail: Option<String>,
    /// When this state began (epoch seconds).
    pub at: f64,
}

/// Where a node's move stands: downloading and checking the release, waiting for its sessions' turns to end before
/// it restarts into it, or failed (it runs its own release still).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeUpgradeStateView {
    Installing,
    Restarting,
    Failed,
}

impl From<&overlord_node_proto::NodeUpgrade> for NodeUpgradeView {
    fn from(u: &overlord_node_proto::NodeUpgrade) -> NodeUpgradeView {
        use overlord_node_proto::NodeUpgradeState as S;
        NodeUpgradeView {
            state: match u.state {
                S::Installing => NodeUpgradeStateView::Installing,
                S::Restarting => NodeUpgradeStateView::Restarting,
                S::Failed => NodeUpgradeStateView::Failed,
            },
            version: u.version.clone(),
            detail: u.detail.clone(),
            at: u.at,
        }
    }
}

/// A grant a node holds open: no secret in it.
#[derive(Debug, Serialize, ToSchema)]
pub struct VaultGrant {
    /// The node's id for the grant.
    pub grant: String,
    /// The id of the node that holds it.
    pub node: String,
    pub node_name: String,
    pub provider: VaultProvider,
    /// The session that asked for it (`user` for the user).
    pub session: String,
    /// Why, as the session said it.
    pub reason: String,
    /// When the user approved it (epoch seconds).
    pub opened_ts: f64,
    /// When it closes (epoch seconds).
    pub until_ts: f64,
}

/// The nodes and the grants they hold open.
#[derive(Debug, Serialize, ToSchema)]
pub struct VaultView {
    pub nodes: Vec<VaultNode>,
    pub grants: Vec<VaultGrant>,
}

/// Whether output cleaning is on: from the first credential value handed out until overlordd restarts.
#[derive(Debug, Serialize, ToSchema)]
pub struct VaultCleanState {
    pub active: bool,
}

/// Texts to clean, or cleaned, in the same order.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VaultTexts {
    pub texts: Vec<String>,
}

/// The body of `POST /vault/scan`: the checkout, and which change of it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VaultScanBody {
    /// The checkout's absolute directory.
    #[serde(deserialize_with = "extract::text::<_, 1, ANY>")]
    #[schema(min_length = 1)]
    pub cwd: String,
    pub kind: crate::vault::scan::ScanKind,
}

/// The added lines holding a value handed out: where, never the value.
#[derive(Debug, Serialize, ToSchema)]
pub struct VaultScan {
    pub hits: Vec<crate::vault::scan::Hit>,
}
