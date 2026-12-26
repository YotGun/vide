mod custom;
pub use custom::target_budget;
pub mod discovery;
pub mod encoders;
pub mod executor;
mod gif;
mod join;
mod native;
mod parts;
pub mod planner;
pub mod verify;

pub use discovery::{ToolPaths, discover_tools};
pub use encoders::{FAST_EXPORTS, detect_hardware_encoders, fast_encoder, pick_encoder};
pub use executor::{
    ExportError, ExportProgress, ExportResult, HWACCEL, can_prepare, execute_export,
    execute_export_spans, frames_to_encode, prepare_export,
};
pub use join::{merge_spans, plan_export_spans};
pub use parts::PartCache;
pub use planner::{clean_display_path, default_clip_output_path, plan_export};
pub use verify::{
    FrameIdentityReport, verify_export_basic, verify_export_frames, verify_frame_identity,
};
