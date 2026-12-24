mod custom;
pub use custom::target_budget;
pub mod discovery;
pub mod encoders;
pub mod executor;
mod gif;
mod join;
pub mod planner;
pub mod verify;

pub use discovery::{ToolPaths, discover_tools};
pub use encoders::{detect_hardware_encoders, pick_encoder};
pub use executor::{
    ExportError, ExportProgress, ExportResult, HWACCEL, execute_export, execute_export_spans,
};
pub use join::{merge_spans, plan_export_spans};
pub use planner::{clean_display_path, default_clip_output_path, plan_export};
pub use verify::{
    FrameIdentityReport, verify_export_basic, verify_export_frames, verify_frame_identity,
};
