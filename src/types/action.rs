use crate::request::HideSecrets;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
#[cfg(feature = "docs")]
use utoipa::ToSchema;

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "Action", rename_all = "PascalCase")]
pub enum AmiAction {
    Login {
        username: String,
        secret: String,
        #[serde(rename = "Events")]
        events: Option<String>,
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Logoff {
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Ping {
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Command {
        command: String,
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Custom {
        action: String,
        #[serde(flatten)]
        params: HashMap<String, String>,
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
}

impl std::fmt::Debug for AmiAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AmiAction::Login {
                username,
                secret: _,
                events,
                action_id,
            } => f
                .debug_struct("Login")
                .field("username", username)
                .field("secret", &"[hidden]")
                .field("events", events)
                .field("action_id", action_id)
                .finish(),
            AmiAction::Logoff { action_id } => f
                .debug_struct("Logoff")
                .field("action_id", action_id)
                .finish(),
            AmiAction::Ping { action_id } => f
                .debug_struct("Ping")
                .field("action_id", action_id)
                .finish(),
            AmiAction::Command { command, action_id } => f
                .debug_struct("Command")
                .field("command", command)
                .field("action_id", action_id)
                .finish(),
            AmiAction::Custom {
                action,
                params,
                action_id,
            } => f
                .debug_struct("Custom")
                .field("action", action)
                .field("params", &HideSecrets(action, params))
                .field("action_id", action_id)
                .finish(),
        }
    }
}
