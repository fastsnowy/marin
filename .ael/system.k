import ael
import ael.impl
import ael.ref

# ==============================================================================
# Interfaces
# ==============================================================================

ael.Interface("marin_host_api") {
    mechanism = "plugin"
    compatibility = "v2 (@marin/host API_VERSION = 2; breaking changes rejected by Manifest::parse and plugins/type-checks.ts)"
    delivery = "Coalescing FIFO inbox (256 discrete slots; state events coalesce) with 500 ms per-call CPU budget"
    title = "Marin Host Plugin API"
    statement = "Exposes player state, actions, data queries, frame samplers, IPC, updates, title normalization, and UI extensions to QuickJS plugin VMs."
    preserves = [ref.invariant("plugin_ui_parity")]
}

ael.Interface("plugin_manifest_schema") {
    mechanism = "format"
    compatibility = "api == 2 strict schema (deny_unknown_fields)"
    title = "Plugin Manifest Format"
    statement = "Defines plugin.json entrypoints, optional minMarinVersion semver gate, capability grants, and typed setting schemas validated before bundle execution."
}

ael.Interface("mirakurun_http_api") {
    mechanism = "wire"
    compatibility = "Mirakurun REST and SSE HTTP/1.1+2 JSON and MPEG-TS byte stream"
    title = "Mirakurun HTTP API"
    statement = "Serves tuner devices, TV services, EPG programmes, channel logos, SSE EIT updates, and decoded MPEG-TS streams."
}

ael.Interface("recorder_http_api") {
    mechanism = "wire"
    compatibility = "EPGStation v2 REST and KonomiTV REST/HTTP Range"
    title = "Recorder HTTP API"
    statement = "Provides recorded programme listings, HTTP Range byte streaming, and timer reservation management for external recorders."
}

# ==============================================================================
# Requirements
# ==============================================================================

ael.Requirement("req_live_and_file_playback") {
    title = "Live and File Playback"
    statement = "Plays live Mirakurun broadcasts, local MPEG-TS files, and remote recorder files at 59.94p with audio-master sync."
}

ael.Requirement("req_timeshift_and_recording") {
    title = "Timeshift and TS Recording"
    statement = "Supports live pause, keyframe timeshift seeking, and background TS recording without consuming an extra Mirakurun tuner."
}

ael.Requirement("req_frame_accurate_capture") {
    title = "Field-Accurate Frame Capture"
    statement = "Extracts deinterlaced fields from the ring buffer with optional ARIB caption burning, PNG metadata, and clipboard copy."
}

ael.Requirement("req_epg_guide_and_reservation") {
    title = "EPG Guide and Reservations"
    statement = "Displays live-updated TV schedules by band, genre, and search query, and creates or cancels recorder timers."
}

ael.Requirement("req_extensible_tsx_plugins") {
    title = "Extensible TSX Plugin Platform"
    statement = "Runs sandboxed TSX plugins with capability prompts, full UI control parity, native filters, and an npm SDK."
}

# ==============================================================================
# Constraints
# ==============================================================================

ael.Constraint("platform_macos_windows_only") {
    category = "platform"
    scope = [ref.component("shell")]
    title = "macOS and Windows Shell Target"
    statement = "Targets macOS arm64 (AppKit + Metal) and Windows x86_64 (Win32 + Direct2D) for marin-shell while core crates compile on Linux."
}

ael.Constraint("ffmpeg_lgpl_only") {
    category = "policy"
    scope = [ref.component("media"), ref.component("ffmpeg")]
    title = "LGPL FFmpeg Licensing Boundary"
    statement = "Links release builds only against LGPL-2.1-or-later FFmpeg shared libraries verified by release license checks."
}

ael.Constraint("plugin_feature_split") {
    category = "policy"
    scope = [ref.component("plugin_host"), ref.component("shell")]
    title = "Plugin Runtime vs Tooling Split"
    statement = "Links marin-shell against marin-plugins with runtime-only features so rolldown and oxc tooling never enter the desktop app."
}

ael.Constraint("rustls_ring_crypto") {
    category = "platform"
    scope = [ref.component("source")]
    title = "Ring TLS Crypto Provider"
    statement = "Installs rustls with the ring crypto provider rather than aws-lc-rs to avoid CMake and NASM build overhead on Windows."
}

ael.Constraint("sdk_version_lockstep") {
    category = "compatibility"
    scope = [ref.component("plugin_sdk")]
    title = "SDK Platform Package Lockstep"
    statement = "Requires marin-plugin-sdk package versions and optionalDependencies to match every platform CLI package manifest."
}

# ==============================================================================
# System-Wide Invariants & Decisions
# ==============================================================================

ael.Invariant("plugin_ui_parity") {
    category = "safety"
    scope = [ref.component("plugin_host"), ref.component("shell"), ref.component("player_core")]
    title = "UI and Plugin Control Parity"
    statement = "Every player command, core message, track pick, settings page, and keymap command remains reachable or explicitly justified in plugin control."
}

impl.Bind(ref.invariant("plugin_ui_parity")) {
    verified_by = [
        impl.symbol("every_message_a_window_sends_the_core_has_a_plugin_action_or_a_reason")
        impl.symbol("every_settings_page_opens_from_plugins")
        impl.symbol("every_builtin_command_is_offered_to_plugins_by_its_keymap_id")
        impl.symbol("quick_capture_zoom_and_shuttle_actions_roundtrip")
        impl.symbol("seek_capture_serializes_its_position_ms")
        impl.file("plugins/type-checks.ts")
        impl.file("plugins/guide-checks.ts")
        impl.file("plugins/host-version-checks.ts")
        impl.file("plugins/plugin-order-checks.ts")
        impl.file("plugins/quick-capture-checks.ts")
        impl.file("plugins/title-checks.ts")
        impl.file("plugins/update-checks.ts")
        impl.file("plugins/window-checks.ts")
        impl.file("crates/marin-plugins/tests/fixtures/control/main.ts")
    ]
}

ael.Invariant("single_tokio_runtime") {
    category = "safety"
    scope = [ref.component("player_core"), ref.component("source")]
    title = "Single Process-Wide Tokio Runtime"
    statement = "All Mirakurun REST, logo, guide feed, and stream HTTP tasks execute on one long-lived Tokio runtime so keep-alive pools never dangle."
    description = "Dropping a temporary current_thread runtime while reqwest's pool holds idle keep-alive connections caused intermittent first-launch stream hangs."
}

impl.Bind(ref.invariant("single_tokio_runtime")) {
    verified_by = [impl.file("crates/marin-source/tests/against_fake.rs")]
}

ael.Decision("feature_split_runtime_vs_tooling") {
    title = "Separate Runtime and Tooling Features"
    statement = "Split marin-plugins into runtime and tooling Cargo features with default-features disabled in marin-shell."
    rationale = "Keeping bundler and declaration crates (rolldown, oxc, nsh-core/declarations) out of marin-shell preserves fast macOS/Windows builds and Cargo feature fingerprints."
    motivated_by = [ref.constraint("plugin_feature_split")]
    governs = [ref.component("plugin_host"), ref.component("shell")]
    rejected_alternatives = {
        unified_default_features = "Pulling tooling into marin-shell compiles rolldown/oxc into the app and invalidates nsh-core Cargo fingerprints across CI jobs."
    }
}

ael.Decision("shared_core_dependency_free") {
    title = "Keep Core Domain Types Dependency-Free"
    statement = "Keep marin-core free of internal and heavy runtime crates so UI, media, TS, image, and capture share one frame and PTS model."
    rationale = "Zero-dependency shared types prevent cyclic crate graphs and let pure image and caption crates stay testable without FFmpeg or Native Shell."
    governs = [ref.component("core"), ref.component("image"), ref.component("caption")]
    rejected_alternatives = {
        types_in_media = "Placing VideoFrame or Pts90k in marin-media would force pure codecs and image encoders to link FFmpeg."
    }
}

ael.Decision("plugin_first_extension_boundary") {
    title = "Plugin-First Extension Boundary"
    statement = "Keep core DTV playback native while building optional features as bundled or external TSX plugins over @marin/host."
    description = "Full UI parity is enforced structurally by exhaustive reach_* tests in control.rs for core commands, messages, picks, keymaps, and settings pages, and manually plus via plugins/*-checks.ts for window-local actions. Plugin lifecycle management (installing, removing, enabling or disabling other plugins, and toggling developer mode) is intentionally not exposed to plugins via @marin/host."
    rationale = "Routing optional features like capture-tone through the same @marin/host contract used by external authors keeps marin-shell focused on core playback, prevents API blind spots, and preserves host control over plugin installation and trust."
    motivated_by = [ref.requirement("req_extensible_tsx_plugins"), ref.invariant("plugin_ui_parity")]
    governs = [
        ref.component("bundled_plugins")
        ref.component("plugin_host")
        ref.component("shell")
        ref.component("plugin_sdk")
    ]
    rejected_alternatives = {
        hardcoded_shell_features = "Hardcoding optional features such as capture tone adjustment directly into marin-shell bypasses @marin/host and leaves external plugins without equivalent extension points."
        plugin_lifecycle_in_host_api = "Exposing install, uninstall, enable/disable, or developer-mode toggles to plugins would let a single plugin bypass user consent and trust boundaries across other plugins."
    }
}

# ==============================================================================
# Cross-Component Flows
# ==============================================================================

ael.Flow("live_playback_and_timeshift_flow") {
    title = "Live Playback and Timeshift Flow"
    statement = "Streams Mirakurun MPEG-TS packets into the ring buffer, demuxes/deinterlaces fields, and presents video on the audio clock."
    mode = "pipeline"
    trigger = ref.component("shell").operation("core_tick_loop")
    steps = [
        ael.Step(ref.component("source").operation("fetch_live_stream")) {
            action = "Connect to Mirakurun service stream on the single Tokio runtime"
        }
        ael.Step(ref.component("buffer").operation("append_bytes")) {
            action = "Write incoming TS packets into the scratch RingBuffer and StreamIndex"
        }
        ael.Step(ref.component("media").operation("open_player")) {
            action = "Follow RingBuffer via TsStream, demux/decode, and deinterlace fields"
        }
        ael.Step(ref.component("media").operation("pull_due_frame")) {
            action = "Present frames against the cpal audio master clock"
        }
    ]
    satisfies = [ref.requirement("req_live_and_file_playback"), ref.requirement("req_timeshift_and_recording")]
    preserves = [ref.invariant("single_tokio_runtime")]
}

ael.Flow("frame_capture_flow") {
    title = "Field-Accurate Frame Capture Flow"
    statement = "Resolves the displayed PTS in the ring buffer, decodes deterministic fields and captions, filters, and saves or copies stills."
    mode = "pipeline"
    trigger = ref.component("player_core").operation("send_command")
    steps = [
        ael.Step(ref.component("ts").operation("locate_keyframe")) {
            action = "Resolve displayed PTS occurrence before read_before and preceding keyframe"
        }
        ael.Step(ref.component("capture").operation("open_session")) {
            action = "Read TS slice from RingBuffer and decode deterministic fields + ARIB captions"
        }
        ael.Step(ref.component("plugin_host").operation("apply_filters")) {
            action = "Apply capture-scoped native filters without playback frame deadline"
        }
        ael.Step(ref.component("capture").operation("save_capture")) {
            action = "Burn optional captions, resize/encode PNG or JPEG, and write or copy to clipboard"
        }
    ]
    satisfies = [ref.requirement("req_frame_accurate_capture")]
}

ael.Flow("plugin_event_and_action_flow") {
    title = "Plugin Event and Action Dispatch Flow"
    statement = "Validates untrusted plugin manifests, coalesces state events to QuickJS engines, and dispatches sanitized host actions."
    mode = "reconcile"
    trigger = ref.component("plugin_host").operation("validate_manifest")
    watches = [ref.component("plugin_host").state("inbox"), ref.component("shell").state("core_feed")]
    steps = [
        ael.Step(ref.component("plugin_host").operation("validate_manifest")) {
            action = "Validate untrusted plugin.json schema and capabilities before spawning VMs"
        }
        ael.Step(ref.component("plugin_host").operation("emit_event")) {
            action = "Coalesce state events and enqueue discrete events into QuickJS Inbox"
        }
        ael.Step(ref.component("shell").operation("pump_plugins")) {
            action = "Drain Outgoing actions and validate app setting mutations before CoreHandle dispatch"
        }
    ]
    satisfies = [ref.requirement("req_extensible_tsx_plugins")]
    preserves = [ref.invariant("plugin_ui_parity")]
}

# ==============================================================================
# Components
# ==============================================================================

ael.Component("core") {
    runtime = "rust_lib"
    title = "Core Types"
    statement = "Defines dependency-free 33-bit Pts90k, VideoFrame, ColorInfo, and Chapter types shared across all marin crates."
    forbids = [
        ael.Forbid(ref.component("ts")) { reason = "Core types remain the dependency-free workspace root." }
        ael.Forbid(ref.component("buffer")) { reason = "Core types must not depend on disk buffer I/O." }
        ael.Forbid(ref.component("caption")) { reason = "Core types must not depend on caption parsing." }
        ael.Forbid(ref.component("image")) { reason = "Core types must not depend on image encoders." }
        ael.Forbid(ref.component("source")) { reason = "Core types must not depend on HTTP/TLS stacks." }
        ael.Forbid(ref.component("guide")) { reason = "Core types must not depend on EPG schedules." }
        ael.Forbid(ref.component("media")) { reason = "Core types must stay independent of FFmpeg and audio output." }
        ael.Forbid(ref.component("capture")) { reason = "Core types must not depend on capture orchestration." }
        ael.Forbid(ref.component("player_core")) { reason = "Core types must not depend on player state." }
        ael.Forbid(ref.component("plugin_host")) { reason = "Core types must not depend on QuickJS or plugin manifests." }
        ael.Forbid(ref.component("shell")) { reason = "Core types must not depend on desktop UI." }
        ael.Forbid(ref.component("ffmpeg")) { per = [ref.decision("shared_core_dependency_free")] }
        ael.Forbid(ref.component("nsh")) { per = [ref.decision("shared_core_dependency_free")] }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production core crate never depends on bundled plugin sources." }
    ]
}

impl.Bind(ref.component("core")) {
    owns = [impl.glob("crates/marin-core/**")]
    code = [impl.symbol("Pts90k"), impl.symbol("VideoFrame")]
}

ael.Component("ts") {
    runtime = "rust_lib"
    title = "MPEG-TS Parser"
    statement = "Parses MPEG-TS packets, PSI tables, and ARIB TOT timestamps while maintaining a PTS-to-offset stream index."
    uses = [ael.Use(ref.component("core")) { purpose = "Uses Pts90k for 33-bit PCR/PTS timestamps and wrap arithmetic." }]
    forbids = [
        ael.Forbid(ref.component("ffmpeg")) { reason = "TS parsing stays pure Rust without FFmpeg." }
        ael.Forbid(ref.component("nsh")) { reason = "TS parsing stays independent of Native Shell UI." }
        ael.Forbid(ref.component("shell")) { reason = "Parser leaf must not depend on the desktop shell." }
        ael.Forbid(ref.component("player_core")) { reason = "Parser leaf must not depend on player orchestration." }
        ael.Forbid(ref.component("media")) { reason = "Parser leaf must not depend on decoder pipelines." }
        ael.Forbid(ref.component("capture")) { reason = "Parser leaf must not depend on capture pipelines." }
        ael.Forbid(ref.component("buffer")) { reason = "Parser leaf remains independent of ring-buffer storage." }
        ael.Forbid(ref.component("source")) { reason = "Parser leaf must not perform network I/O." }
        ael.Forbid(ref.component("guide")) { reason = "Parser leaf must not depend on EPG state." }
        ael.Forbid(ref.component("plugin_host")) { reason = "Parser leaf must not depend on plugin VMs." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
}

impl.Bind(ref.component("ts")) {
    owns = [impl.glob("crates/marin-ts/**")]
    code = [impl.symbol("TsParser"), impl.symbol("StreamIndex")]
}

ael.Component("buffer") {
    runtime = "rust_lib"
    title = "TS Ring Buffer"
    statement = "Provides a positional-I/O disk ring buffer for timeshift playback, recording, and capture look-back."
    uses = [ael.Use(ref.component("ts")) { purpose = "Feeds appended TS bytes through TsParser to populate StreamIndex and cache latest PSI packets." }]
    forbids = [
        ael.Forbid(ref.component("ffmpeg")) { reason = "Disk ring buffer remains pure Rust without FFmpeg." }
        ael.Forbid(ref.component("nsh")) { reason = "Disk ring buffer remains independent of UI toolkits." }
        ael.Forbid(ref.component("shell")) { reason = "Storage layer must not depend on the UI shell." }
        ael.Forbid(ref.component("player_core")) { reason = "Storage layer must not depend on player state." }
        ael.Forbid(ref.component("media")) { reason = "Storage layer must not depend on media decoding." }
        ael.Forbid(ref.component("capture")) { reason = "Storage layer must not depend on capture workflows." }
        ael.Forbid(ref.component("source")) { reason = "Storage layer must not perform network I/O." }
        ael.Forbid(ref.component("plugin_host")) { reason = "Storage layer must not depend on plugin VMs." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
    satisfies = [ref.requirement("req_timeshift_and_recording")]
}

impl.Bind(ref.component("buffer")) {
    owns = [impl.glob("crates/marin-buffer/**")]
    code = [impl.symbol("RingBuffer"), impl.symbol("Writer", file="crates/marin-buffer/src/lib.rs")]
}

ael.Component("caption") {
    runtime = "rust_lib"
    title = "ARIB Caption Decoder"
    statement = "Decodes ARIB STD-B24 closed-caption PES payloads into typed screen and DRCS glyph models."
    forbids = [
        ael.Forbid(ref.component("ffmpeg")) { reason = "ARIB caption decoder stays pure Rust without FFmpeg." }
        ael.Forbid(ref.component("nsh")) { reason = "ARIB caption decoder stays independent of UI frameworks." }
        ael.Forbid(ref.component("shell")) { reason = "Caption decoder must not depend on the UI shell." }
        ael.Forbid(ref.component("media")) { reason = "Caption decoder must not depend on the media pipeline." }
        ael.Forbid(ref.component("capture")) { reason = "Caption decoder must not depend on capture rendering." }
        ael.Forbid(ref.component("player_core")) { reason = "Caption decoder must not depend on player orchestration." }
        ael.Forbid(ref.component("plugin_host")) { reason = "Caption decoder must not depend on plugins." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
}

impl.Bind(ref.component("caption")) {
    owns = [impl.glob("crates/marin-caption/**")]
    code = [impl.symbol("Decoder"), impl.symbol("Screen", file="crates/marin-caption/src/lib.rs")]
}

ael.Component("image") {
    runtime = "rust_lib"
    title = "Image Pipeline"
    statement = "Converts decoded YUV420p frames to cropped, SAR-resized RGB images and encodes PNG or JPEG output."
    uses = [ael.Use(ref.component("core")) { purpose = "Consumes VideoFrame planes, SAR, and ColorInfo matrix/range parameters." }]
    forbids = [
        ael.Forbid(ref.component("ffmpeg")) { per = [ref.decision("shared_core_dependency_free")] }
        ael.Forbid(ref.component("nsh")) { reason = "Image encoding stays independent of Native Shell UI." }
        ael.Forbid(ref.component("shell")) { reason = "Image pipeline must not depend on the UI shell." }
        ael.Forbid(ref.component("media")) { reason = "Image pipeline stays testable without FFmpeg or the media stack." }
        ael.Forbid(ref.component("capture")) { reason = "Image leaf must not depend on capture session logic." }
        ael.Forbid(ref.component("player_core")) { reason = "Image leaf must not depend on player orchestration." }
        ael.Forbid(ref.component("plugin_host")) { reason = "Image leaf must not depend on plugins." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
}

impl.Bind(ref.component("image")) {
    owns = [impl.glob("crates/marin-image/**")]
    code = [impl.symbol("render"), impl.symbol("RgbImage")]
}

ael.Component("source") {
    runtime = "rust_lib"
    title = "Broadcast Source Clients"
    statement = "Fetches services, programs, streams, and recordings from Mirakurun, EPGStation, and KonomiTV over HTTP."
    uses = [ael.Use(ref.component("core")) { purpose = "Uses chapter extraction utilities when normalizing recorded programme titles." }]
    implements = [ref.interface("mirakurun_http_api"), ref.interface("recorder_http_api")]
    forbids = [
        ael.Forbid(ref.component("ffmpeg")) { reason = "HTTP/TS clients never link FFmpeg." }
        ael.Forbid(ref.component("nsh")) { reason = "HTTP clients stay independent of Native Shell UI." }
        ael.Forbid(ref.component("shell")) { reason = "HTTP clients must not depend on the UI shell." }
        ael.Forbid(ref.component("player_core")) { reason = "HTTP clients must not depend on player state." }
        ael.Forbid(ref.component("guide")) { reason = "HTTP clients stay lower than EPG guide aggregation." }
        ael.Forbid(ref.component("media")) { reason = "HTTP clients stay decoupled from media decoding." }
        ael.Forbid(ref.component("capture")) { reason = "HTTP clients stay decoupled from frame capture." }
        ael.Forbid(ref.component("plugin_host")) { reason = "HTTP clients must not depend on plugin VMs." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production source code never imports the test fake server." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
    preserves = [ref.invariant("single_tokio_runtime")]
}

impl.Bind(ref.component("source")) {
    owns = [impl.glob("crates/marin-source/**")]
    code = [impl.symbol("Client"), impl.symbol("RecorderClient"), impl.symbol("HttpRangeReader")]
}

ael.Component("guide") {
    runtime = "rust_lib"
    title = "Programme Guide"
    statement = "Maintains an in-memory per-service non-overlapping programme schedule updated from Mirakurun EIT events."
    uses = [ael.Use(ref.component("source")) { purpose = "Consumes Service, Program, and Mirakurun Event models." }]
    forbids = [
        ael.Forbid(ref.component("ffmpeg")) { reason = "EPG model stays independent of FFmpeg." }
        ael.Forbid(ref.component("nsh")) { reason = "EPG model stays independent of Native Shell UI." }
        ael.Forbid(ref.component("shell")) { reason = "EPG model must not depend on UI windows." }
        ael.Forbid(ref.component("player_core")) { reason = "EPG model must not depend on player controller state." }
        ael.Forbid(ref.component("media")) { reason = "EPG model must not depend on media playback." }
        ael.Forbid(ref.component("capture")) { reason = "EPG model must not depend on capture." }
        ael.Forbid(ref.component("plugin_host")) { reason = "EPG model must not depend on plugins." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
    satisfies = [ref.requirement("req_epg_guide_and_reservation")]
}

impl.Bind(ref.component("guide")) {
    owns = [impl.glob("crates/marin-guide/**")]
    code = [impl.symbol("Guide", file="crates/marin-guide/src/lib.rs")]
}

ael.Component("media") {
    runtime = "rust_lib"
    title = "Media Playback Engine"
    statement = "Demuxes MPEG-TS streams, decodes and deinterlaces fields with FFmpeg, and synchronizes video to the audio clock."
    uses = [
        ael.Use(ref.component("core")) { purpose = "Produces VideoFrame pictures tagged with Pts90k and ColorInfo." }
        ael.Use(ref.component("ts")) { purpose = "Discovers initial PMT streams and tracks mid-stream PMT changes." }
        ael.Use(ref.component("caption")) { purpose = "Decodes ARIB closed-caption PES payloads synchronized to the audio clock." }
        ael.Use(ref.component("ffmpeg")) { purpose = "Demuxes MPEG-TS, decodes audio/video, and runs bwdif field deinterlacing." }
    ]
    forbids = [
        ael.Forbid(ref.component("nsh")) { reason = "Media engine stays independent of Native Shell UI." }
        ael.Forbid(ref.component("shell")) { reason = "Media engine must not depend on the desktop shell." }
        ael.Forbid(ref.component("player_core")) { reason = "Media engine stays below PlayerCore orchestration." }
        ael.Forbid(ref.component("capture")) { reason = "Media engine must not depend on capture workflows." }
        ael.Forbid(ref.component("buffer")) { reason = "Media engine reads generic io::Read inputs without knowing about RingBuffer." }
        ael.Forbid(ref.component("source")) { reason = "Media engine never performs direct HTTP calls." }
        ael.Forbid(ref.component("guide")) { reason = "Media engine never queries EPG metadata." }
        ael.Forbid(ref.component("plugin_host")) { reason = "Media engine stays decoupled from QuickJS plugin hosts." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
    satisfies = [ref.requirement("req_live_and_file_playback")]
}

impl.Bind(ref.component("media")) {
    owns = [impl.glob("crates/marin-media/**")]
    code = [impl.symbol("Player", file="crates/marin-media/src/lib.rs"), impl.symbol("decode_video", file="crates/marin-media/src/lib.rs")]
}

ael.Component("capture") {
    runtime = "rust_lib"
    title = "Frame Capture Engine"
    statement = "Extracts field-accurate frames and ARIB captions from the ring buffer, renders metadata-tagged images, and copies to clipboard."
    uses = [
        ael.Use(ref.component("core")) { purpose = "Operates on Pts90k targets and VideoFrame buffers." }
        ael.Use(ref.component("ts")) { purpose = "Resolves keyframe offsets, stream spans, and PES caption packets." }
        ael.Use(ref.component("buffer")) { purpose = "Reads TS byte slices around the target PTS from RingBuffer." }
        ael.Use(ref.component("caption")) { purpose = "Decodes ARIB caption screens across the capture window." }
        ael.Use(ref.component("image")) { purpose = "Renders RGB images and encodes PNG/JPEG bytes without FFmpeg." }
        ael.Use(ref.component("media")) { purpose = "Calls decode_video to produce field-accurate decoded frames identical to playback." }
    ]
    forbids = [
        ael.Forbid(ref.component("shell")) { reason = "Capture engine runs headless in tests without desktop UI." }
        ael.Forbid(ref.component("nsh")) { reason = "Capture engine stays free of Native Shell UI dependencies." }
        ael.Forbid(ref.component("player_core")) { reason = "Capture engine stays below PlayerCore." }
        ael.Forbid(ref.component("plugin_host")) { reason = "Capture engine takes generic FrameFilter closures rather than depending on plugin VMs." }
        ael.Forbid(ref.component("source")) { reason = "Capture engine operates strictly on buffered TS bytes." }
        ael.Forbid(ref.component("guide")) { reason = "Capture engine takes resolved Meta values rather than querying Guide." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Production crates never depend on bundled plugin sources." }
    ]
    satisfies = [ref.requirement("req_frame_accurate_capture")]
}

impl.Bind(ref.component("capture")) {
    owns = [impl.glob("crates/marin-capture/**")]
    code = [impl.symbol("Session"), impl.symbol("open_session"), impl.symbol("save_with_caption")]
}

ael.Component("player_core") {
    runtime = "rust_lib"
    title = "Player Core Controller"
    statement = "Coordinates playback state, tuning, timeshift seeking, TS recording, settings persistence, keymaps, and media library."
    uses = [
        ael.Use(ref.component("core")) { purpose = "Uses Pts90k and chapter extraction/parsing types." }
        ael.Use(ref.component("ts")) { purpose = "Indexes local TS files and resolves keyframe/elapsed positions." }
        ael.Use(ref.component("buffer")) { purpose = "Writes live/file streams to RingBuffer for timeshift, capture, and recording." }
        ael.Use(ref.component("source")) { purpose = "Connects to Mirakurun and external recorders over HTTP." }
        ael.Use(ref.component("guide")) { purpose = "Maintains Live EPG Guide state and filters channels/programmes." }
        ael.Use(ref.component("media")) { purpose = "Drives real-time playback, track selection, volume, and FrameTap." }
        ael.Use(ref.component("capture")) { purpose = "Opens capture Sessions and supplies Meta for captures." }
    ]
    forbids = [
        ael.Forbid(ref.component("shell")) { reason = "PlayerCore remains UI-independent and never depends on marin-shell." }
        ael.Forbid(ref.component("nsh")) { reason = "PlayerCore remains independent of Native Shell UI." }
        ael.Forbid(ref.component("plugin_host")) { reason = "PlayerCore remains free of QuickJS plugin VMs; shell bridges plugins to PlayerCore." }
        ael.Forbid(ref.component("ffmpeg")) { reason = "PlayerCore delegates all FFmpeg work to marin-media." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Production crates never depend on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "PlayerCore never depends on bundled plugin sources." }
    ]
    satisfies = [
        ref.requirement("req_live_and_file_playback")
        ref.requirement("req_timeshift_and_recording")
        ref.requirement("req_epg_guide_and_reservation")
    ]
    preserves = [ref.invariant("single_tokio_runtime"), ref.invariant("plugin_ui_parity")]
}

impl.Bind(ref.component("player_core")) {
    owns = [impl.glob("crates/marin-player-core/**")]
    code = [impl.symbol("PlayerCore"), impl.symbol("Settings"), impl.symbol("tokio_runtime")]
}

ael.Component("plugin_host") {
    runtime = "rust_lib_and_cli"
    title = "Plugin Host and CLI"
    statement = "Runs sandboxed TSX plugins on QuickJS, exposes the @marin/host API and native filters, and bundles plugins."
    uses = [
        ael.Use(ref.component("core")) { purpose = "Uses marin_core::title helpers for default EPG title normalization." }
        ael.Use(ref.component("nsh")) { purpose = "Embeds QuickJS engines, capability sandboxes, and nsh-bundler/ts type generation." }
    ]
    implements = [ref.interface("marin_host_api"), ref.interface("plugin_manifest_schema")]
    forbids = [
        ael.Forbid(ref.component("shell")) { reason = "Plugin host exposes generic Outgoing/HostData contracts rather than depending on marin-shell." }
        ael.Forbid(ref.component("player_core")) { reason = "Plugin host stays decoupled from PlayerCore internals." }
        ael.Forbid(ref.component("media")) { reason = "Production plugin host stays decoupled from FFmpeg media playback." }
        ael.Forbid(ref.component("capture")) { reason = "Production plugin host stays decoupled from capture orchestration." }
        ael.Forbid(ref.component("source")) { reason = "Production plugin host never imports Mirakurun HTTP clients directly." }
        ael.Forbid(ref.component("guide")) { reason = "Production plugin host queries guide snapshots via HostData." }
        ael.Forbid(ref.component("ffmpeg")) { reason = "Plugin host and native filters operate on YUV slices without FFmpeg." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Production crates never depend on test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Plugin host never imports sample plugin code." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "Plugin host runs bundled plugins through @marin/host rather than importing their sources." }
    ]
    satisfies = [ref.requirement("req_extensible_tsx_plugins")]
    preserves = [ref.invariant("plugin_ui_parity")]
}

impl.Bind(ref.component("plugin_host")) {
    owns = [impl.glob("crates/marin-plugins/**")]
    code = [impl.symbol("Plugin", file="crates/marin-plugins/src/runtime.rs"), impl.symbol("Marin"), impl.symbol("Manifest")]
}

ael.Component("shell") {
    runtime = "desktop_app_macos_windows"
    title = "Native Desktop Shell"
    statement = "Presents the player, guide, capture, library, settings, and plugin windows using Native Shell on macOS and Windows."
    description = "Embeds prebuilt artifacts from bundled_plugins under crates/marin-shell/bundled/** and stages them on startup via store::install_bundled. Parity with plugins/capture-tone/** is verified by every_bundled_plugin_matches_a_build_of_its_source."
    uses = [
        ael.Use(ref.component("player_core")) { purpose = "Runs PlayerCore on the core thread and sends Commands/Picks." }
        ael.Use(ref.component("plugin_host")) { purpose = "Hosts enabled TSX plugins, bridges HostData/Actions, and runs native filters." }
        ael.Use(ref.component("capture")) { purpose = "Drives preview/full capture sessions, caption burning, and saves in the capture window." }
        ael.Use(ref.component("source")) { purpose = "Lists remote recorder recordings, manages reservations, and maps Service/Program DTOs." }
        ael.Use(ref.component("guide")) { purpose = "Renders EPG grids, presets, and genre filters in the guide window." }
        ael.Use(ref.component("media")) { purpose = "Pulls VideoFrames from FrameTap onto Metal/Direct2D display surfaces." }
        ael.Use(ref.component("buffer")) { purpose = "Passes RingBuffer handles to capture and thumbnail extraction." }
        ael.Use(ref.component("ts")) { purpose = "Indexes local TS files for library thumbnails and plugin chapter metadata." }
        ael.Use(ref.component("core")) { purpose = "Shares VideoFrame, Pts90k, and Chapter types with the video and UI threads." }
        ael.Use(ref.component("nsh")) { purpose = "Creates AppKit/Metal and Win32/Direct2D native windows and AppViews." }
    ]
    consumes = [ref.interface("marin_host_api")]
    forbids = [
        ael.Forbid(ref.component("ffmpeg")) { reason = "UI shell delegates all FFmpeg decoding and filtering to marin-media." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "Desktop shell binary never depends on fake test servers." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "Desktop shell binary never bundles sample plugins directly." }
    ]
    satisfies = [
        ref.requirement("req_live_and_file_playback")
        ref.requirement("req_timeshift_and_recording")
        ref.requirement("req_frame_accurate_capture")
        ref.requirement("req_epg_guide_and_reservation")
        ref.requirement("req_extensible_tsx_plugins")
    ]
    preserves = [ref.invariant("plugin_ui_parity")]
}

impl.Bind(ref.component("shell")) {
    owns = [impl.glob("crates/marin-shell/**")]
    code = [impl.symbol("CoreHandle"), impl.symbol("spawn", file="crates/marin-shell/src/core.rs")]
}

ael.Component("plugin_sdk") {
    runtime = "nodejs_npm_cli"
    title = "Plugin npm SDK"
    statement = "Distributes the marin-plugin CLI wrapper, generated declarations, docs/plugins.md, and agent skill for external TSX plugin authors."
    forbids = [
        ael.Forbid(ref.component("shell")) { reason = "npm SDK ships standalone CLI wrappers without Rust shell dependencies." }
        ael.Forbid(ref.component("plugin_examples")) { reason = "npm SDK distribution never depends on sample plugins." }
        ael.Forbid(ref.component("bundled_plugins")) { reason = "npm SDK distribution never depends on bundled plugin sources." }
        ael.Forbid(ref.component("fake_mirakurun")) { reason = "npm SDK distribution never depends on test servers." }
    ]
    satisfies = [ref.requirement("req_extensible_tsx_plugins")]
}

impl.Bind(ref.component("plugin_sdk")) {
    owns = [impl.glob("sdk/**")]
    code = [impl.symbol("resolveBinary"), impl.symbol("checkMetadata")]
}

ael.Component("bundled_plugins") {
    runtime = "quickjs_tsx_plugin"
    title = "Bundled First-Party Plugins"
    statement = "Implements first-party TSX plugins shipped inside marin-shell as prebuilt bundles under crates/marin-shell/bundled/**."
    uses = [ael.Use(ref.component("nsh")) { purpose = "Renders bundled plugin panels with nsh and nsh/base components." }]
    consumes = [ref.interface("marin_host_api"), ref.interface("plugin_manifest_schema")]
    forbids = [
        ael.Forbid(ref.component("shell")) { reason = "Bundled plugins reach marin exclusively through @marin/host, matching external plugins." }
        ael.Forbid(ref.component("player_core")) { reason = "Bundled plugins never import Rust core internals." }
    ]
    satisfies = [ref.requirement("req_extensible_tsx_plugins")]
}

impl.Bind(ref.component("bundled_plugins")) {
    owns = [impl.glob("plugins/capture-tone/**")]
    code = [impl.file("plugins/capture-tone/main.ts"), impl.file("plugins/capture-tone/Panel.tsx")]
}

ael.Component("plugin_examples") {
    runtime = "quickjs_tsx_plugin"
    title = "Sample Plugin and Contracts"
    statement = "Provides the reference hello TSX plugin and TypeScript compile-time contract checks against @marin/host."
    uses = [ael.Use(ref.component("nsh")) { purpose = "Renders sample UI panels, overlays, and tone windows with nsh and nsh/base components." }]
    consumes = [ref.interface("marin_host_api"), ref.interface("plugin_manifest_schema")]
    forbids = [
        ael.Forbid(ref.component("shell")) { reason = "Plugins only reach marin through the @marin/host API." }
        ael.Forbid(ref.component("player_core")) { reason = "Plugins never import Rust core internals." }
    ]
}

impl.Bind(ref.component("plugin_examples")) {
    owns = [
        impl.glob("plugins/hello/**")
        impl.glob("plugins/*-checks.ts")
        impl.glob("plugins/tsconfig.json")
    ]
    code = [impl.file("plugins/type-checks.ts"), impl.file("plugins/hello/main.ts")]
}

ael.Component("fake_mirakurun") {
    runtime = "rust_test_server"
    title = "Fake Mirakurun Server"
    statement = "Serves synthetic Mirakurun services, EPG events, and TS streams locally for integration and UI tests."
    implements = [ref.interface("mirakurun_http_api")]
    forbids = [
        ael.Forbid(ref.component("shell")) { reason = "Fake test server stays independent of the desktop UI." }
        ael.Forbid(ref.component("player_core")) { reason = "Fake test server stays independent of PlayerCore." }
    ]
}

impl.Bind(ref.component("fake_mirakurun")) {
    owns = [impl.glob("crates/fake-mirakurun/**")]
    code = [impl.symbol("main", file="crates/fake-mirakurun/src/main.rs")]
}

ael.Component("ffmpeg") {
    external = True
    title = "FFmpeg Libraries"
    statement = "External LGPL FFmpeg libraries used for MPEG-TS demuxing, audio/video decoding, and bwdif deinterlacing."
}

impl.Bind(ref.component("ffmpeg")) {
    packages = ["ffmpeg_next", "ffmpeg"]
}

ael.Component("nsh") {
    external = True
    title = "Native Shell Runtime"
    statement = "External Native Shell UI, AppView, QuickJS engine, and bundler crates."
}

impl.Bind(ref.component("nsh")) {
    packages = [
        "nsh_base"
        "nsh_bundler"
        "nsh_core"
        "nsh_engine"
        "nsh_js"
        "nsh_platform_macos"
        "nsh_platform_windows"
    ]
}
