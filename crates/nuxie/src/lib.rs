//! Public Rust entry point for the translated Rive runtime.
//!
//! `File` is the upstream owner, not the former descriptor/graph facade.
//! Imports require a retained renderer factory. Artboard instances keep that
//! factory and draw with a renderer; there is no factory-free import, late
//! attachment, or backwards-compatibility execution path.
//!
//! Host authorization and allocation limits are explicit import boundaries.
//! Applications and bindings must migrate to this API separately.

pub use nux_engine as engine;
pub use nux_riv_convert as riv_convert;
pub use nuxie_runtime::engine_now_micros;
#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    not(feature = "js-host-seed")
))]
pub use nuxie_runtime::set_engine_clock;
pub use nuxie_runtime::source as runtime;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::{hosted_scene, live_move, page_player, spring_interpolator, video};
#[cfg(not(feature = "legacy-runtime"))]
pub use nuxie_runtime::{page_player, video};
// Renderer DTOs have their own namespace; the primary math names below are
// the types accepted and returned by the native runtime owners.
pub use nuxie_render_api as render_api;
#[cfg(feature = "legacy-runtime")]
pub use runtime::{
    advance_flags::AdvanceFlags,
    animation::{
        linear_animation::LinearAnimation,
        state_machine::StateMachine,
        state_machine_input_instance::{SMIBool, SMIInput, SMINumber, SMITrigger},
        state_machine_instance::RuntimeStateMachineInstanceHandle,
    },
    artboard::{Artboard, RuntimeArtboardInstanceHandle},
    bindable_artboard::RuntimeBindableArtboardHandle,
    command_queue, command_server,
    core::CoreHandle,
    factory::RuntimeFactoryHandle,
    file::{AssetRegisterError, File, ImportResult, RuntimeFileHandle, RuntimeFileWeakHandle},
    file_asset_loader::{FileAssetLoader, FileAssetLoaderRef},
    lua::scripting_vm::RuntimeScriptingVmHandle,
    text::raw_text::RawText,
    viewmodel::{
        runtime::{
            viewmodel_instance_runtime::{
                RuntimeViewModelInstanceHandle, ViewModelInstanceRuntime,
            },
            viewmodel_runtime::RuntimeViewModelHandle,
        },
        viewmodel::ViewModel,
    },
};
pub use runtime::{
    math::{aabb::Aabb, mat2d::Mat2D, path_types::PathVerb, raw_path::RawPath, vec2d::Vec2D},
    text_engine::{FontRef, TextAlign, TextOrigin, TextOverflow, TextSizing, TextWrap},
};

pub use nuxie_render_api::{
    BlendMode, ColorInt, Factory, FillRule, GpuCanvasAttachmentView, GpuCanvasBlendState,
    GpuCanvasColorAttachment, GpuCanvasColorTarget, GpuCanvasDepthStencilAttachment,
    GpuCanvasDepthStencilState, GpuCanvasDrawCommand, GpuCanvasError, GpuCanvasIndexBuffer,
    GpuCanvasIndexedDraw, GpuCanvasPassState, GpuCanvasPipelinePlan, GpuCanvasPipelineShaders,
    GpuCanvasPipelineState, GpuCanvasPlan, GpuCanvasRenderPass, GpuCanvasResourceLifetime,
    GpuCanvasSamplerBinding, GpuCanvasShader, GpuCanvasShaderArtifact, GpuCanvasShaderBinding,
    GpuCanvasShaderEntry, GpuCanvasShaderEntrySelection, GpuCanvasShaderLoad,
    GpuCanvasShaderProfile, GpuCanvasShaderResourceKind, GpuCanvasShaderStage,
    GpuCanvasShaderTextureSampleType, GpuCanvasShaderTextureViewDimension, GpuCanvasStencilFace,
    GpuCanvasTextureBinding, GpuCanvasTextureUpload, ImageDecodeError, ImageFilter, ImageSampler,
    ImageWrap, PersistentFactory, PersistentFactoryContext, RecordingFactory, RenderBuffer,
    RenderBufferFlags, RenderBufferType, RenderCanvas, RenderCanvasError, RenderCanvasFrame,
    RenderGpuCanvasShader, RenderImage, RenderPaint, RenderPaintStyle, RenderPath, RenderShader,
    Renderer, StrokeCap, StrokeJoin, StrokePosition,
};
#[cfg(all(
    feature = "renderer-metal",
    any(
        target_os = "ios",
        target_os = "macos",
        target_os = "tvos",
        target_os = "visionos"
    )
))]
pub use nuxie_renderer::{
    NativeMetalContextOptions, NativeMetalDrawableFrame, NativeMetalExecutionInventory,
    NativeMetalFactory, NativeMetalFrame, NativeMetalFrameOutput,
    NativeMetalSynthesizedFailureType, ShaderCompilationMode,
};
#[cfg(feature = "renderer-vulkan")]
pub use nuxie_renderer::{NativeVulkanFactory, NativeVulkanFrame};
#[cfg(feature = "renderer-webgpu")]
pub use nuxie_renderer::{NativeWebGpuFactory, NativeWebGpuFrame};
#[cfg(any(
    feature = "renderer-metal",
    feature = "renderer-vulkan",
    feature = "renderer-webgpu",
    feature = "renderer-webgl2"
))]
pub use nuxie_renderer::{RenderMode, RendererError};
#[cfg(all(
    feature = "renderer-webgl2",
    target_arch = "wasm32",
    target_os = "unknown"
))]
pub use nuxie_renderer::{WebGl2Factory, WebGl2Frame};

#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeCheckedValueBatchEntry;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeCheckedValueBatchResult;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeCheckedValueInput;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeCheckedValueRefusal;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeCheckedValueRoot;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeRuleGroup;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeRuleGroupMember;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValueMarker;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValuePolicy;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValuePolicyError;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValuePolicyOperation;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValueRule;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValueRuleKind;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValueRuleMode;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::RuntimeValueRuleReport;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::runtime_checked_value_root;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::runtime_checked_value_write;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::runtime_checked_value_write_batch;
#[cfg(feature = "legacy-runtime")]
pub use nuxie_runtime::{
    ArtboardInstance, LinearAnimationInstance, RuntimeEventPropertyValue, RuntimeHitResult,
    RuntimeOwnedViewModelGraphTransaction, RuntimeOwnedViewModelHandle,
    RuntimeOwnedViewModelInstance, RuntimeOwnedViewModelTransaction, RuntimeViewModelChange,
    RuntimeViewModelChangeCapture, RuntimeViewModelChangeValue,
    RuntimeViewModelGraphTransactionError, RuntimeViewModelLinkError, StateMachineInstance,
    StateMachineReportedEvent,
};
pub use nuxie_runtime::{
    AudioDecodeError, AudioEngine, AudioEngineError, AudioFormat, AudioReader, AudioSound,
    AudioSource, RuntimeAudioAssetOwners, RuntimeBlobAsset, RuntimeFontAssetOwners,
    RuntimeImageAssetOwners, RuntimeScriptProgram, ScriptAssetRegistration,
    ScriptAssetRegistrationResult, ScriptDataConverterMethod, ScriptDataConverterOptionalCall,
    ScriptError, ScriptHost, ScriptInstance, ScriptMethod, ScriptOptionalMethodResult,
    ScriptProgramAdapter, ScriptValue, ScriptViewModel, ScriptedContextSource, ScriptingVm,
};
#[cfg(feature = "legacy-runtime")]
pub use runtime::assets::{
    audio_asset::AudioAsset, font_asset::FontAsset, image_asset::ImageAsset,
    script_asset::ScriptAsset,
};
#[cfg(feature = "legacy-runtime")]
pub use runtime::scripted::scripted_drawable::ScriptedDrawable;

mod import_limits;
#[cfg(feature = "legacy-runtime")]
mod native_file;
pub use import_limits::FileImportLimits;
#[cfg(feature = "legacy-runtime")]
pub use native_file::{import_native, new_empty_native};

#[cfg(all(feature = "scripting", feature = "legacy-runtime"))]
mod checked_value_script;
#[cfg(all(feature = "scripting", feature = "legacy-runtime"))]
pub use checked_value_script::{
    script_checked_value_input, script_checked_value_root, script_checked_value_write_batch,
    script_list_property_values,
};
#[cfg(feature = "scripting")]
mod script_import;
#[cfg(feature = "scripting")]
pub use nuxie_scripting::host_commands::{HostCommand, HostCommandLimits, HostValue};
#[cfg(feature = "scripting")]
pub use nuxie_scripting::vm::{
    ScriptExecutionLimits, ScriptVm, ScriptingLogLevel, ScriptingLogSink,
};
#[cfg(feature = "scripting")]
pub use script_import::*;

#[cfg(all(
    feature = "ore-metal-authored-msl",
    any(target_os = "ios", target_os = "macos")
))]
#[doc(hidden)]
pub mod ore_metal_gpu_canvas;

// Assertions are retained, not disabled to conceal the deliberate API break.
// Adapting their old call sites is part of the later consumer/validation work.
#[cfg(test)]
mod previous_command_server_tests;
#[cfg(test)]
mod previous_facade_tests;
#[cfg(all(test, feature = "scripting"))]
mod scripted_interpolator_tests;
#[cfg(test)]
mod wave_c1_no_loader_owner_tests;
