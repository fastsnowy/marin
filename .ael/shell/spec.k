import ael
import ael.impl
import ael.ref
import packs.security as security

# ==============================================================================
# State & Invariants
# ==============================================================================

ael.State(ref.component("shell"), "core_feed") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "mutex"
    title = "Core Thread Snapshot and Frame Feed"
    statement = "Publishes immutable Snapshots to subscribed Native Shell windows and atomically swaps FrameTap for the Metal/Direct2D video thread."
}

impl.Bind(ref.component("shell").state("core_feed")) {
    code = [impl.symbol("Feed", file="crates/marin-shell/src/core.rs"), impl.symbol("CoreHandle")]
}

ael.State(ref.component("shell"), "plugin_host_state") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "mutex"
    title = "Shell Plugin Host Listing"
    statement = "Manages staged bundled plugins, plugin load and filter order, developer-mode watcher reloads, GitHub install previews, and merged enricher metadata."
    preserves = [ref.invariant("bundled_plugin_parity")]
}

impl.Bind(ref.component("shell").state("plugin_host_state")) {
    code = [impl.symbol("Host", file="crates/marin-shell/src/plugins/mod.rs"), impl.symbol("Listing", file="crates/marin-shell/src/plugins/mod.rs")]
}

ael.Invariant("bundled_plugin_parity") {
    category = "consistency"
    scope = [ref.component("shell"), ref.component("bundled_plugins")]
    title = "Bundled Plugin Source-to-Artifact Parity"
    statement = "Every prebuilt plugin under crates/marin-shell/bundled/** matches a clean build of its plugins/<name> source and stages on startup."
}

impl.Bind(ref.invariant("bundled_plugin_parity")) {
    verified_by = [
        impl.symbol("every_bundled_plugin_matches_a_build_of_its_source")
        impl.symbol("a_bundled_plugin_installs_on_start_keeps_its_settings_and_is_written_again_when_changed")
    ]
}

ael.Invariant("app_setting_validation_gate") {
    category = "security"
    scope = [ref.component("shell")]
    title = "Validated Plugin AppSetting Mutation"
    statement = "with_setting rejects unknown setting keys and mismatched JSON value types before mutating marin's settings.json."
}

impl.Bind(ref.invariant("app_setting_validation_gate")) {
    verified_by = [impl.symbol("an_app_setting_changes_only_when_its_key_and_value_fit")]
}

# ==============================================================================
# Operations & Flows
# ==============================================================================

ael.Operation(ref.component("shell"), "core_tick_loop") {
    title = "Core Thread Tick and Broadcast"
    statement = "Drains window Msgs on the core thread, drives PlayerCore::tick at 60 Hz, forwards events to plugins, and notifies windows."
    calls = [
        ref.component("player_core").operation("send_command")
        ref.component("player_core").operation("tick")
        ref.component("plugin_host").operation("emit_event")
    ]
    writes = [ref.component("shell").state("core_feed")]
    preserves = [ref.invariant("plugin_ui_parity")]
}

impl.Bind(ref.component("shell").operation("core_tick_loop")) {
    code = [impl.symbol("spawn", file="crates/marin-shell/src/core.rs"), impl.symbol("CoreHandle::send", file="crates/marin-shell/src/core.rs")]
}

ael.Operation(ref.component("shell"), "dispatch_plugin_action") {
    interface = ref.interface("marin_host_api")
    title = "Dispatch Plugin Action to Shell or Core"
    statement = "Routes Marin.run Actions including plugin ordering, capture timeline/quick-capture, guide seeking, and app updates to CoreHandle, validated with_setting mutations, or window handlers."
    description = "Supports setPluginOrder, quickCapture, setCaptureZoom, panCapture, setCaptureShuttle, seekCapture, seekGuide, and checkUpdate/installUpdate alongside core commands and keymap actions."
    calls = [
        ref.component("player_core").operation("send_command")
        ref.component("source").operation("manage_reservations")
    ]
    writes = [ref.component("shell").state("core_feed")]
    post = ["Malformed keys or mismatched setting types are refused and reported via error notice."]
    preserves = [ref.invariant("plugin_ui_parity"), ref.invariant("app_setting_validation_gate")]
}

impl.Bind(ref.component("shell").operation("dispatch_plugin_action")) {
    code = [
        impl.symbol("run", file="crates/marin-shell/src/plugins/control.rs")
        impl.symbol("with_setting")
    ]
}

ael.Operation(ref.component("shell"), "pump_plugins") {
    title = "Pump Plugin Outgoing Requests"
    statement = "Drains plugin Outgoing queues at 50 ms cadence, dispatches Actions, updates native filter chains, and hot-reloads dev bundles."
    calls = [
        ref.component("shell").operation("dispatch_plugin_action")
        ref.component("plugin_host").operation("apply_filters")
    ]
    writes = [ref.component("shell").state("plugin_host_state")]
}

impl.Bind(ref.component("shell").operation("pump_plugins")) {
    code = [impl.symbol("pump")]
}

security.Label(ref.component("shell").operation("dispatch_plugin_action")) {
    sanitizes = [ref.invariant("app_setting_validation_gate")]
}
