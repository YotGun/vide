use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

const DEFAULT_CAPABILITIES_TOML: &str =
    include_str!("../../../resources/codec-capabilities.toml");
const DEFAULT_ENCODERS_TOML: &str = include_str!("../../../resources/encoders.toml");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodecCapability {
    pub name: String,
    pub decode: bool,
    pub hardware_decode: bool,
    pub copy_trim: bool,
    pub trust_keyframe_flag: bool,
    pub smart_render: bool,
    pub encode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodecCapabilityTable {
    pub codecs: Vec<CodecCapability>,
}

impl Default for CodecCapabilityTable {
    fn default() -> Self {
        toml::from_str(DEFAULT_CAPABILITIES_TOML).expect("embedded codec-capabilities.toml valid")
    }
}

impl CodecCapabilityTable {
    pub fn load_or_default(path: Option<&Path>) -> Self {
        if let Some(p) = path
            && let Ok(text) = std::fs::read_to_string(p)
            && let Ok(parsed) = toml::from_str(&text)
        {
            return parsed;
        }
        Self::default()
    }

    pub fn lookup(&self, codec_name: &str) -> Option<&CodecCapability> {
        let normalized = normalize_codec_name(codec_name);
        self.codecs.iter().find(|c| c.name == normalized)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderProfile {
    #[serde(default)]
    pub default_args: Vec<String>,
    #[serde(default)]
    pub high_quality_args: Vec<String>,
    #[serde(default)]
    pub smart_args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderConfig {
    #[serde(default)]
    pub hardware_priority: Vec<String>,
    pub software_fallback: String,
    #[serde(default)]
    pub profiles: HashMap<String, EncoderProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderProfileTable {
    #[serde(flatten)]
    pub codecs: HashMap<String, EncoderConfig>,
}

impl Default for EncoderProfileTable {
    fn default() -> Self {
        toml::from_str(DEFAULT_ENCODERS_TOML).expect("embedded encoders.toml valid")
    }
}

impl EncoderProfileTable {
    pub fn load_or_default(path: Option<&Path>) -> Self {
        if let Some(p) = path
            && let Ok(text) = std::fs::read_to_string(p)
            && let Ok(parsed) = toml::from_str(&text)
        {
            return parsed;
        }
        Self::default()
    }

    pub fn config_for(&self, codec_name: &str) -> Option<&EncoderConfig> {
        let normalized = normalize_codec_name(codec_name);
        self.codecs.get(normalized.as_str())
    }
}

pub fn normalize_codec_name(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "h264" | "avc" | "avc1" | "x264" => "h264".to_string(),
        "hevc" | "h265" | "hvc1" | "hev1" | "x265" => "hevc".to_string(),
        "vp9" | "vp09" => "vp9".to_string(),
        "av1" | "av01" => "av1".to_string(),
        other => other.to_string(),
    }
}
