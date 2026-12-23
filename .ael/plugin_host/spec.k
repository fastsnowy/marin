import ael
import ael.impl
import ael.ref
import packs.security as security

# ==============================================================================
# Config & Measures
# ==============================================================================

ael.Config(ref.component("plugin_host"), "execution_stage") {
    set_at = "boot"
    values = ["playback_deadline", "capture_unbounded"]
    default = "playback_deadline"
    title = "Filter Execution Stage"
    statement = "Selects whether FilterChain enforces the 8.3 ms playback frame deadline or runs unbounded for capture."
}

ael.Config(ref.component("plugin_host"), "filter_scope") {
    set_at = "dynamic"
    values = ["all", "playback", "capture"]
    default = "all"
    title = "Plugin Filter Scope"
    statement = "Selects whether a plugin FilterSpec applies to playback frames, capture frames, or both."
}

ael.Measure("plugin_call_cpu_budget") {
    scope = [ref.component("plugin_host")]
    unit = "ms"
    title = "Per-Call VM CPU Budget"
    statement = "Maximum synchronous QuickJS execution time allowed per callback turn before termination."
}

impl.Bind(ref.measure("plugin_call_cpu_budget")) {
    verified_by = [impl.symbol("a_call_past_its_budget_is_cut_off_and_the_plugin_goes_on")]
}

# ==============================================================================
# States
# ==============================================================================

ael.State(ref.component("plugin_host"), "inbox") {
    form = "stream"
    persistence = "memory"
    access = "owner_only"
    concurrency = "mutex"
    title = "Plugin Engine Inbox"
    statement = "Queues discrete commands/events up to 256 slots while coalescing unread state, settings, and appSettings events."
    preserves = [ref.invariant("plugin_inbox_coalesce")]
}

impl.Bind(ref.component("plugin_host").state("inbox")) {
    code = [impl.symbol("DEFAULT_QUEUE"), impl.symbol("Bridge")]
}

ael.State(ref.component("plugin_host"), "engine_state") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    phases = ["unbound", "attached", "stopped"]
    transitions = [
        ael.Transition {
            from = "unbound"
            to = "attached"
            via = [ref.component("plugin_host").operation("start_headless"), ref.component("plugin_host").operation("attach_view")]
            condition = "headless EngineConfig binds Bridge or View calls Marin.attach(token)"
        }
        ael.Transition {
            from = "attached"
            to = "attached"
            via = [ref.component("plugin_host").operation("attach_view")]
            condition = "view reloads with valid token, resetting listeners, commands, and providers"
        }
        ael.Transition {
            from = "attached"
            to = "stopped"
            via = [ref.component("plugin_host").operation("start_headless"), ref.component("plugin_host").operation("attach_view")]
            condition = "Headless or View handle drops, withdrawing token and clearing engine filters"
        }
    ]
    title = "Per-Engine Thread-Local State"
    statement = "Holds each QuickJS engine's active Bridge, event listeners, commands, buttons, IPC handles, title normalizer, and providers."
}

impl.Bind(ref.component("plugin_host").state("engine_state")) {
    code = [impl.symbol("Local"), impl.symbol("Registration")]
}

ael.State(ref.component("plugin_host"), "filter_chain") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    title = "Native Filter Chain"
    statement = "Orders enabled plugin delogo, color, and sharpen native filters according to plugin_order with per-filter last-run cost estimates."
    preserves = [ref.invariant("filter_deadline_budget")]
}

impl.Bind(ref.component("plugin_host").state("filter_chain")) {
    code = [impl.symbol("FilterChain")]
}

# ==============================================================================
# Invariants, Decisions & Tradeoffs
# ==============================================================================

ael.Invariant("manifest_capability_allowlist") {
    category = "security"
    scope = [ref.component("plugin_host")]
    title = "Strict Manifest and Capability Allowlist"
    statement = "Manifest::parse rejects unknown fields, api != 2, incompatible minMarinVersion, invalid IDs/sizes, and capabilities outside network, clipboard, files, and ipc."
}

impl.Bind(ref.invariant("manifest_capability_allowlist")) {
    verified_by = [
        impl.symbol("capabilities_are_required_and_unknown_keys_are_refused")
        impl.symbol("bad_ids_versions_and_api_are_reported_together")
        impl.symbol("min_marin_version_validates_format_and_compares_semver")
        impl.symbol("ipc_capabilities_validate_and_match_patterns")
        impl.symbol("fetch_outside_declared_hosts_is_refused")
        impl.symbol("ipc_connect_is_gated_by_capabilities_ipc")
        impl.symbol("ipc_connect_allows_matching_pattern_and_caps_open_connections")
        impl.symbol("host_version_returns_running_package_version")
    ]
}

ael.Invariant("plugin_inbox_coalesce") {
    category = "safety"
    scope = [ref.component("plugin_host")]
    title = "Non-Blocking Coalescing Inbox"
    statement = "State events overwrite unread state entries without consuming queue capacity, and discrete overflows drop without blocking callers."
    bounds = [
        ael.Bound {
            measure = ref.measure("plugin_call_cpu_budget")
            op = "<="
            limit = 500
            workload = "single callback turn in default_limits"
        }
    ]
}

impl.Bind(ref.invariant("plugin_inbox_coalesce")) {
    verified_by = [
        impl.symbol("a_slow_listener_gets_the_newest_state_and_discrete_events_in_order_up_to_the_queue")
        impl.symbol("a_runaway_plugin_never_stalls_the_caller")
    ]
}

ael.Invariant("filter_deadline_budget") {
    category = "budget"
    scope = [ref.component("plugin_host")]
    when = [ael.ConfigGate { config = ref.component("plugin_host").config("execution_stage"), any_of = ["playback_deadline"] }]
    title = "Playback Filter Frame Deadline"
    statement = "FilterChain::apply_within skips any filter whose prior cost exceeds remaining budget and halves its cost estimate."
}

impl.Bind(ref.invariant("filter_deadline_budget")) {
    verified_by = [
        impl.symbol("a_filter_over_the_deadline_is_skipped_and_reported_while_the_others_run")
        impl.symbol("delogo_on_a_1440x1080_frame_takes_under_2_ms")
        impl.symbol("color_on_a_1440x1080_frame_takes_under_2_ms")
        impl.symbol("sharpen_steepens_an_edge_and_leaves_flat_areas_and_chroma_alone")
        impl.symbol("sharpen_at_zero_leaves_the_frame_alone_and_refuses_unknown_params")
        impl.symbol("sharpen_on_a_1440x1080_frame_takes_under_4_ms")
    ]
}

ael.Invariant("js_region_pixel_cap") {
    category = "safety"
    scope = [ref.component("plugin_host")]
    title = "JS Region Processor Bounds"
    statement = "Region processors clip coordinates to even chroma boundaries within 512x512 pixels and leave frames untouched on mismatch."
}

impl.Bind(ref.invariant("js_region_pixel_cap")) {
    verified_by = [
        impl.symbol("a_region_crops_and_pastes_back_unchanged")
        impl.symbol("a_plugin_selects_native_filters_and_processes_a_small_region_in_js")
    ]
}

ael.Decision("per_surface_quickjs_vms") {
    title = "Isolate Each Plugin Surface VM"
    statement = "Run headless main and each open panel, overlay, and window in its own QuickJS Engine with a single-use view attach token."
    rationale = "Per-surface isolation keeps UI drawer reloads, window closes, and 500 ms CPU timeouts contained without tearing down headless logic."
    governs = [ref.component("plugin_host")]
    rejected_alternatives = {
        shared_plugin_vm = "Sharing one VM across main and UI views couples panel reloads and UI render stalls to background event listeners."
    }
}

ael.Tradeoff("playback_filter_budget_vs_completeness") {
    title = "Playback Frame Timing vs Filter Completeness"
    statement = "Playback skips filters whose previous duration exceeds the remaining 8.3 ms frame budget instead of delaying video presentation."
    rationale = "Keeping 59.94p video synchronized with the audio master clock matters more than running slow filters on every frame."
    via = [ref.component("plugin_host").operation("apply_filters"), ref.component("plugin_host").config("execution_stage")]
    sides = [
        ael.TradeoffSide {
            item = ref.invariant("filter_deadline_budget")
            direction = "improves"
            explanation = "Caps per-frame filter overhead on the playback video thread."
        }
        ael.TradeoffSide {
            item = ref.requirement("req_extensible_tsx_plugins")
            direction = "degrades"
            explanation = "Slow filters may be temporarily skipped on playback frames while capture remains deterministic."
        }
    ]
}

# ==============================================================================
# Operations & Security Annotations
# ==============================================================================

ael.Operation(ref.component("plugin_host"), "validate_manifest") {
    interface = ref.interface("plugin_manifest_schema")
    title = "Validate Plugin Manifest"
    statement = "Parses plugin.json with unknown-field denial, enforces API_VERSION == 2 and minMarinVersion semver, and maps only network/clipboard/files/ipc capabilities."
    pre = ["Input bytes come from an untrusted plugin.json file on disk or a release archive."]
    post = ["Returns validated Manifest with bounded window sizes (200..=2000), checked host version, and sanitized Capabilities."]
    errors = {
        InvalidManifest = "Rejects unknown keys, invalid reverse-DNS ID, bad or newer minMarinVersion, bad semver, unsupported api version, or forbidden capability."
    }
    preserves = [ref.invariant("manifest_capability_allowlist")]
}

impl.Bind(ref.component("plugin_host").operation("validate_manifest")) {
    code = [impl.symbol("Manifest::parse", file="crates/marin-plugins/src/manifest.rs")]
}

ael.Operation(ref.component("plugin_host"), "start_headless") {
    interface = ref.interface("marin_host_api")
    title = "Start Headless Plugin Engine"
    statement = "Launches a plugin's main.js inside a QuickJS Engine configured with granted capabilities and default resource limits."
    pre = ["Manifest has been validated and plugin bundle exists on disk."]
    post = ["Engine runs with Bridge context; dropping Headless stops the VM and clears its filters."]
}

impl.Bind(ref.component("plugin_host").operation("start_headless")) {
    code = [impl.symbol("Plugin::start_headless", file="crates/marin-plugins/src/runtime.rs")]
}

ael.Operation(ref.component("plugin_host"), "attach_view") {
    interface = ref.interface("marin_host_api")
    title = "Attach Plugin View Engine"
    statement = "Binds a panel, overlay, or window VM to its Bridge via host.params.marin token and resets thread-local callbacks on reload."
    pre = ["Shell issued a launch token via Plugin::register before loading the view bundle."]
    post = ["Previous listeners, commands, buttons, and providers on that VM thread are replaced cleanly."]
    preserves = [ref.invariant("plugin_ui_parity")]
}

impl.Bind(ref.component("plugin_host").operation("attach_view")) {
    code = [
        impl.symbol("Marin::attach", file="crates/marin-plugins/src/host_module.rs")
        impl.symbol("Plugin::open_view", file="crates/marin-plugins/src/runtime.rs")
    ]
    verified_by = [impl.symbol("a_view_attaches_reloads_and_detaches_with_its_view")]
}

ael.Operation(ref.component("plugin_host"), "emit_event") {
    interface = ref.interface("marin_host_api")
    title = "Emit Plugin Event"
    statement = "Broadcasts an Event to every active engine inbox, coalescing state events and never blocking the player thread."
    writes = [ref.component("plugin_host").state("inbox")]
    effects = { forbids = ["blocking", "io"] }
    post = ["State events replace older unread entries; discrete events enqueue up to DEFAULT_QUEUE or increment dropped."]
    preserves = [ref.invariant("plugin_inbox_coalesce")]
}

impl.Bind(ref.component("plugin_host").operation("emit_event")) {
    code = [impl.symbol("Plugin::emit", file="crates/marin-plugins/src/runtime.rs")]
}

ael.Operation(ref.component("plugin_host"), "apply_filters") {
    title = "Apply Native Filter Chain"
    statement = "Applies configured delogo, color, and sharpen native filters in plugin order on YUV420p frames, enforcing budget during playback."
    reads = [ref.component("plugin_host").state("filter_chain")]
    writes = [ref.component("plugin_host").state("filter_chain")]
    when = [ael.ConfigGate { config = ref.component("plugin_host").config("execution_stage"), any_of = ["playback_deadline", "capture_unbounded"] }]
    preserves = [ref.invariant("filter_deadline_budget")]
}

impl.Bind(ref.component("plugin_host").operation("apply_filters")) {
    code = [
        impl.symbol("FilterChain::apply_within", file="crates/marin-plugins/src/filter/mod.rs")
        impl.symbol("FilterChain::set", file="crates/marin-plugins/src/filter/mod.rs")
    ]
}

ael.Operation(ref.component("plugin_host"), "process_region") {
    interface = ref.interface("marin_host_api")
    title = "Process Region in JS"
    statement = "Crops an even-aligned YUV420p region up to 512x512 pixels, runs the JS callback, and validates output byte length before pasting."
    pre = ["Region pixel count is at most MAX_REGION_PIXELS (512 * 512)."]
    post = ["Leaves the frame unchanged if the callback times out or returns mismatched byte length."]
    preserves = [ref.invariant("js_region_pixel_cap")]
}

impl.Bind(ref.component("plugin_host").operation("process_region")) {
    code = [
        impl.symbol("Plugin::process_region", file="crates/marin-plugins/src/runtime.rs")
        impl.symbol("clip")
    ]
}

ael.Operation(ref.component("plugin_host"), "build_bundle") {
    title = "Bundle Plugin and Generate Types"
    statement = "Validates plugin.json, bundles TSX entrypoints via nsh-bundler, and generates @marin/host TypeScript declarations."
    effects = ["io"]
    post = ["Outputs flat bundle files (main.js, panel/overlay/window JS) or .d.ts declarations."]
}

impl.Bind(ref.component("plugin_host").operation("build_bundle")) {
    code = [impl.symbol("build", file="crates/marin-plugins/src/build.rs"), impl.symbol("type_definitions")]
}

ael.Operation(ref.component("plugin_host"), "host_services") {
    interface = ref.interface("marin_host_api")
    title = "Expose Host Version, IPC, Updates, and Titles"
    statement = "Exposes hostVersion, capability-gated ipcConnect/ipcWrite/ipcClose, checkUpdate/installUpdate, pluginOrder, and provideTitleNormalizer to plugins."
    description = "Enforces capabilities.ipc pattern matching and per-plugin connection caps before connecting local IPC sockets, delegates app update checks/installs to HostData, and routes title normalization requests sequentially to registered providers."
    preserves = [ref.invariant("manifest_capability_allowlist"), ref.invariant("plugin_ui_parity")]
}

impl.Bind(ref.component("plugin_host").operation("host_services")) {
    code = [
        impl.symbol("Marin::host_version", file="crates/marin-plugins/src/host_module.rs")
        impl.symbol("Marin::ipc_connect", file="crates/marin-plugins/src/host_module.rs")
        impl.symbol("Marin::ipc_write", file="crates/marin-plugins/src/host_module.rs")
        impl.symbol("Marin::ipc_close", file="crates/marin-plugins/src/host_module.rs")
        impl.symbol("Marin::provide_title_normalizer", file="crates/marin-plugins/src/host_module.rs")
    ]
    verified_by = [
        impl.symbol("the_title_normalizer_reads_titles_in_order_and_leaves_others_to_marin")
        impl.symbol("a_plugin_reads_and_changes_the_plugin_order")
        impl.symbol("a_plugin_installs_the_update_and_learns_that_marin_restarts")
    ]
}

security.Label(ref.interface("plugin_manifest_schema")) {
    integrity = "untrusted"
}

security.Label(ref.component("plugin_host").operation("validate_manifest")) {
    sanitizes = [ref.invariant("manifest_capability_allowlist")]
}

security.Label(ref.component("plugin_host").state("inbox")) {
    integrity = "validated"
}
