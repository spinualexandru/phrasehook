//! Actions bound to a phrase rule: commands, notifications, sounds and webhooks.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionType {
    Command,
    Notify,
    Sound,
    Webhook,
}

impl ActionType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Notify => "notify",
            Self::Sound => "sound",
            Self::Webhook => "webhook",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

impl Urgency {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::Critical => "critical",
        }
    }
}

/// A single action bound to a phrase rule.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionConfig {
    pub kind: ActionType,

    // command action fields
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub shell: bool,
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    pub timeout: Option<f64>,
    pub background: bool,

    // notify action fields
    pub title: String,
    pub body: String,
    pub urgency: Urgency,
    pub icon: Option<String>,

    // sound action fields
    pub sound: String,
    pub volume: f64,

    // webhook action fields
    pub url: Option<String>,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    /// A JSON object (rendered recursively) or a raw string body.
    pub payload: Option<Value>,
}

impl ActionConfig {
    fn base(kind: ActionType) -> Self {
        Self {
            kind,
            command: None,
            args: None,
            shell: false,
            cwd: None,
            env: BTreeMap::new(),
            timeout: None,
            background: true,
            title: "phrasehook".to_string(),
            body: "Detected: {{phrase}}".to_string(),
            urgency: Urgency::Normal,
            icon: None,
            sound: "chime".to_string(),
            volume: 0.6,
            url: None,
            method: "POST".to_string(),
            headers: BTreeMap::new(),
            payload: None,
        }
    }

    /// A shell command action (the `"echo hi"` string shorthand).
    pub fn command(command: impl Into<String>) -> Self {
        Self {
            command: Some(command.into()),
            shell: true,
            ..Self::base(ActionType::Command)
        }
    }

    /// An argv-list command action (no shell involved).
    pub fn args<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            args: Some(args.into_iter().map(Into::into).collect()),
            ..Self::base(ActionType::Command)
        }
    }

    pub fn notify(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            ..Self::base(ActionType::Notify)
        }
    }

    pub fn sound(sound: impl Into<String>) -> Self {
        Self {
            sound: sound.into(),
            ..Self::base(ActionType::Sound)
        }
    }

    pub fn webhook(url: impl Into<String>) -> Self {
        Self {
            url: Some(url.into()),
            ..Self::base(ActionType::Webhook)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionRaw {
    #[serde(rename = "type")]
    kind: Option<ActionType>,
    command: Option<String>,
    args: Option<Vec<String>>,
    shell: Option<bool>,
    cwd: Option<String>,
    env: Option<BTreeMap<String, String>>,
    timeout: Option<f64>,
    background: Option<bool>,
    title: Option<String>,
    body: Option<String>,
    urgency: Option<Urgency>,
    icon: Option<String>,
    sound: Option<String>,
    volume: Option<f64>,
    url: Option<String>,
    method: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    payload: Option<Value>,
}

impl TryFrom<ActionRaw> for ActionConfig {
    type Error = String;

    fn try_from(raw: ActionRaw) -> Result<Self, String> {
        // Infer the action type from whichever fields are present when `type` is omitted.
        let kind = raw
            .kind
            .unwrap_or(if raw.command.is_some() || raw.args.is_some() {
                ActionType::Command
            } else if raw.url.is_some() {
                ActionType::Webhook
            } else if raw.sound.is_some() {
                ActionType::Sound
            } else if raw.title.is_some() || raw.body.is_some() {
                ActionType::Notify
            } else {
                ActionType::Command
            });

        let mut action = ActionConfig::base(kind);
        action.command = raw.command.filter(|c| !c.is_empty());
        action.args = raw.args.filter(|a| !a.is_empty());
        action.cwd = raw.cwd;
        action.env = raw.env.unwrap_or_default();
        action.timeout = raw.timeout;
        action.background = raw.background.unwrap_or(true);
        if let Some(title) = raw.title {
            action.title = title;
        }
        if let Some(body) = raw.body {
            action.body = body;
        }
        action.urgency = raw.urgency.unwrap_or_default();
        action.icon = raw.icon;
        if let Some(sound) = raw.sound {
            action.sound = sound;
        }
        if let Some(volume) = raw.volume {
            action.volume = volume;
        }
        action.url = raw.url;
        if let Some(method) = raw.method {
            action.method = method;
        }
        action.headers = raw.headers.unwrap_or_default();
        action.payload = raw.payload;

        if let Some(timeout) = action.timeout
            && (timeout.is_nan() || timeout <= 0.0)
        {
            return Err("Action 'timeout' must be greater than 0.".to_string());
        }
        if !(0.0..=1.0).contains(&action.volume) {
            return Err("Action 'volume' must be between 0.0 and 1.0.".to_string());
        }
        if let Some(payload) = &action.payload
            && !payload.is_object()
            && !payload.is_string()
        {
            return Err("Webhook 'payload' must be a table/object or a string.".to_string());
        }

        match action.kind {
            ActionType::Command => {
                if action.command.is_none() && action.args.is_none() {
                    return Err("Command action requires either 'command' or 'args'.".to_string());
                }
                if action.command.is_some() && action.args.is_some() {
                    return Err(
                        "Command action cannot specify both 'command' and 'args'.".to_string()
                    );
                }
                action.shell = raw.shell.unwrap_or(action.command.is_some());
            }
            ActionType::Webhook => {
                if action.url.as_deref().unwrap_or("").is_empty() {
                    return Err("Webhook action requires 'url'.".to_string());
                }
                action.shell = raw.shell.unwrap_or(false);
            }
            _ => action.shell = raw.shell.unwrap_or(false),
        }
        Ok(action)
    }
}

impl<'de> Deserialize<'de> for ActionConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ActionConfig;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a shell command string or an action table")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v.is_empty() {
                    return Err(E::custom(
                        "Command action requires either 'command' or 'args'.",
                    ));
                }
                Ok(ActionConfig::command(v))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let raw = ActionRaw::deserialize(de::value::MapAccessDeserializer::new(map))?;
                ActionConfig::try_from(raw).map_err(de::Error::custom)
            }
        }
        d.deserialize_any(V)
    }
}

/// Accept a single action (string or table) or a list of actions.
pub(super) fn de_actions<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<ActionConfig>, D::Error> {
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Vec<ActionConfig>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an action or a list of actions")
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            ActionConfig::deserialize(de::value::StrDeserializer::new(v)).map(|a| vec![a])
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            ActionConfig::deserialize(de::value::MapAccessDeserializer::new(map)).map(|a| vec![a])
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(action) = seq.next_element::<ActionConfig>()? {
                out.push(action);
            }
            Ok(out)
        }
    }
    d.deserialize_any(V)
}
