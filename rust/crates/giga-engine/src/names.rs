//! Engine names, labels and aliases (`engine.CLAUDE`, `ANTIGRAVITY`, `LABELS`, `normalize`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One of the two AI engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiEngine {
    Claude,
    Antigravity,
}

/// `ENGINES`, in Python's order (Claude Code first, so existing setups behave as before).
pub const ENGINES: [AiEngine; 2] = [AiEngine::Claude, AiEngine::Antigravity];

impl AiEngine {
    /// `"claude"` or `"antigravity"`, as stored in `config/automation.json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
        }
    }

    /// `LABELS`: "Claude Code" or "Antigravity".
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Antigravity => "Antigravity",
        }
    }

    /// `SHORT_LABELS`: "Claude" or "Antigravity".
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
        }
    }

    /// The command: `claude` or `agy`.
    pub fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
        }
    }
}

/// `normalize(name)`: `claude`, `antigravity` (also `agy`, `gemini`, `claude-code`, `claude_code`), or
/// `None` for automatic (anything else, including "" and "auto").
pub fn normalize(name: &str) -> Option<AiEngine> {
    match giga_core::text::py_strip(name).to_lowercase().as_str() {
        "claude" | "claude-code" | "claude_code" => Some(AiEngine::Claude),
        "antigravity" | "agy" | "gemini" => Some(AiEngine::Antigravity),
        _ => None,
    }
}

/// `normalize(cfg.get("ai_engine"))` for a JSON value (`str(name or "")`).
pub fn normalize_value(value: Option<&Value>) -> Option<AiEngine> {
    normalize(&giga_core::pyjson::str_or_empty(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_aliases() {
        assert_eq!(normalize(" AGY "), Some(AiEngine::Antigravity));
        assert_eq!(normalize("claude_code"), Some(AiEngine::Claude));
        assert_eq!(normalize("auto"), None);
        assert_eq!(normalize(""), None);
        assert_eq!(normalize_value(Some(&serde_json::json!("gemini"))), Some(AiEngine::Antigravity));
        assert_eq!(normalize_value(None), None);
    }
}
