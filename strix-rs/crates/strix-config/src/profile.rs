//! Per-model quirks.
//!
//! A profile is the single place where "Gemma behaves differently from Qwen"
//! is encoded. Every field has a conservative default: when a profile is
//! missing or a field is unknown, the engine assumes the worst case observed
//! in the wild for locally served models.

use serde::{Deserialize, Serialize};

use crate::provider::ProviderKind;

/// How the provider reports tool-call identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallIdMode {
    /// The server returns a usable, unique id for every call.
    Server,
    /// The server returns an empty id; the client synthesizes `call_<uuid>`.
    #[default]
    Synthesize,
    /// The server restarts its per-turn counter, so ids collide across turns
    /// and within a turn. The client rewrites them by position.
    Positional,
}

/// Quirks of one model served by a local provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelProfile {
    /// Display name of the profile family (`gemma`, `qwen`, ...).
    pub family: String,
    /// How tool-call ids arrive from the server.
    #[serde(default)]
    pub tool_call_id_mode: ToolCallIdMode,
    /// Whether the server can emit more than one tool call per assistant turn.
    #[serde(default)]
    pub supports_parallel_tool_calls: bool,
    /// Whether the server emits `reasoning_content` alongside the answer.
    #[serde(default)]
    pub supports_reasoning: bool,
    /// Maximum tool calls accepted in a single assistant turn.
    #[serde(default = "default_max_tool_calls_per_turn")]
    pub max_tool_calls_per_turn: usize,
    /// Context window in tokens, when known.
    #[serde(default)]
    pub context_tokens: Option<u32>,
    /// Maximum tokens the server may generate per turn, when known.
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// Sampling temperature used for scan turns.
    #[serde(default = "default_temperature")]
    pub temperature: f32,
}

fn default_max_tool_calls_per_turn() -> usize {
    8
}

fn default_temperature() -> f32 {
    0.2
}

impl ModelProfile {
    /// Build a profile from a model name using the built-in family heuristics.
    ///
    /// Detection is deliberately narrow: an unknown model gets the conservative
    /// default profile, never an optimistic one.
    #[must_use]
    pub fn detect(model: &str) -> Self {
        let lowered = model.to_ascii_lowercase();
        let family = if lowered.contains("gemma") {
            "gemma"
        } else if lowered.contains("qwen") {
            "qwen"
        } else if lowered.contains("llama") {
            "llama"
        } else {
            "generic"
        };

        match family {
            // Gemma ships a conservative chat template that emits a single
            // tool call per turn and frequently leaves the call id empty.
            "gemma" => Self {
                family: family.to_owned(),
                tool_call_id_mode: ToolCallIdMode::Synthesize,
                supports_parallel_tool_calls: false,
                supports_reasoning: false,
                max_tool_calls_per_turn: 1,
                context_tokens: None,
                max_output_tokens: None,
                temperature: default_temperature(),
            },
            // Qwen3 emits parallel calls with ids that restart per turn.
            "qwen" => Self {
                family: family.to_owned(),
                tool_call_id_mode: ToolCallIdMode::Positional,
                supports_parallel_tool_calls: true,
                supports_reasoning: false,
                max_tool_calls_per_turn: 8,
                context_tokens: None,
                max_output_tokens: None,
                temperature: default_temperature(),
            },
            _ => Self {
                family: family.to_owned(),
                tool_call_id_mode: ToolCallIdMode::Synthesize,
                supports_parallel_tool_calls: false,
                supports_reasoning: false,
                max_tool_calls_per_turn: default_max_tool_calls_per_turn(),
                context_tokens: None,
                max_output_tokens: None,
                temperature: default_temperature(),
            },
        }
    }

    /// Apply a profile supplied by the operator.
    ///
    /// Only the fields present in the override are replaced; the rest keep the
    /// detected values, so a partial override never silently resets the family
    /// heuristics.
    #[must_use]
    pub fn merged_with(&self, override_profile: &Self) -> Self {
        Self {
            family: if override_profile.family.is_empty() {
                self.family.clone()
            } else {
                override_profile.family.clone()
            },
            tool_call_id_mode: override_profile.tool_call_id_mode,
            supports_parallel_tool_calls: override_profile.supports_parallel_tool_calls,
            supports_reasoning: override_profile.supports_reasoning,
            max_tool_calls_per_turn: override_profile.max_tool_calls_per_turn,
            context_tokens: override_profile.context_tokens.or(self.context_tokens),
            max_output_tokens: override_profile
                .max_output_tokens
                .or(self.max_output_tokens),
            temperature: override_profile.temperature,
        }
    }

    /// Apply the provider's own defaults on top of the family heuristics.
    ///
    /// vLLM generates tool-call ids itself, so a model served by vLLM never
    /// needs the client to synthesize them; the family profile still decides
    /// parallel calls and the per-turn cap.
    #[must_use]
    pub fn with_provider_defaults(mut self, kind: ProviderKind) -> Self {
        if matches!(kind, ProviderKind::Vllm) {
            self.tool_call_id_mode = ToolCallIdMode::Server;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn detects_gemma_as_single_call_without_ids() {
        let profile = ModelProfile::detect("gemma-3-27b-it");
        assert_eq!(profile.family, "gemma");
        assert_eq!(profile.tool_call_id_mode, ToolCallIdMode::Synthesize);
        assert!(!profile.supports_parallel_tool_calls);
        assert_eq!(profile.max_tool_calls_per_turn, 1);
    }

    #[test]
    fn detects_qwen_with_positional_ids() {
        let profile = ModelProfile::detect("qwen3-coder-30b");
        assert_eq!(profile.family, "qwen");
        assert_eq!(profile.tool_call_id_mode, ToolCallIdMode::Positional);
        assert!(profile.supports_parallel_tool_calls);
    }

    #[test]
    fn unknown_model_gets_conservative_defaults() {
        let profile = ModelProfile::detect("some-local-model");
        assert_eq!(profile.family, "generic");
        assert!(!profile.supports_parallel_tool_calls);
        assert_eq!(profile.tool_call_id_mode, ToolCallIdMode::Synthesize);
    }

    #[test]
    fn override_keeps_detected_context_window_when_absent() {
        let detected = ModelProfile {
            context_tokens: Some(32_768),
            ..ModelProfile::detect("qwen3")
        };
        let mut override_profile = ModelProfile::detect("qwen3");
        override_profile.context_tokens = None;
        override_profile.family = String::new();
        let merged = detected.merged_with(&override_profile);
        assert_eq!(merged.context_tokens, Some(32_768));
        assert_eq!(merged.family, "qwen");
    }

    #[test]
    fn vllm_serves_tool_call_ids_itself() {
        let profile =
            ModelProfile::detect("some-local-model").with_provider_defaults(ProviderKind::Vllm);
        assert_eq!(profile.tool_call_id_mode, ToolCallIdMode::Server);
        let llama =
            ModelProfile::detect("some-local-model").with_provider_defaults(ProviderKind::LlamaCpp);
        assert_eq!(llama.tool_call_id_mode, ToolCallIdMode::Synthesize);
    }
}
