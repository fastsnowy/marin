import ael
import ael.impl
import ael.ref

# ==============================================================================
# State & Config
# ==============================================================================

ael.Config(ref.component("player_core"), "state_dir") {
    set_at = "boot"
    title = "MARIN_STATE_DIR Override"
    statement = "Overrides the OS application data directory for settings.json, last-service, logs, and installed plugins."
}

ael.State(ref.component("player_core"), "player_state") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "single_owner"
    phases = ["idle", "live", "shifted", "file", "recorded"]
    transitions = [
        ael.Transition {
            from = "idle"
            to = "live"
            via = [ref.component("player_core").operation("send_command")]
            condition = "Command::Tune opens a Mirakurun service stream"
        }
        ael.Transition {
            from = "live"
            to = "shifted"
            via = [ref.component("player_core").operation("send_command")]
            condition = "seek_timeshift resolves more than LIVE_SLACK (3 s) behind live edge"
        }
        ael.Transition {
            from = "shifted"
            to = "live"
            via = [ref.component("player_core").operation("send_command")]
            condition = "Command::SeekTimeshift(Goal::Live) or seek within LIVE_SLACK returns to live edge"
        }
        ael.Transition {
            from = "idle"
            to = "file"
            via = [ref.component("player_core").operation("send_command")]
            condition = "Command::OpenFile opens a local .ts path"
        }
        ael.Transition {
            from = "idle"
            to = "recorded"
            via = [ref.component("player_core").operation("send_command")]
            condition = "Command::OpenRecorded opens an EPGStation or KonomiTV recording"
        }
        ael.Transition {
            from = "live"
            to = "file"
            via = [ref.component("player_core").operation("send_command")]
            condition = "user opens a local TS file while tuned"
        }
        ael.Transition {
            from = "file"
            to = "live"
            via = [ref.component("player_core").operation("send_command")]
            condition = "user tunes a Mirakurun service"
        }
        ael.Transition {
            from = "recorded"
            to = "live"
            via = [ref.component("player_core").operation("send_command")]
            condition = "user tunes a Mirakurun service"
        }
        ael.Transition {
            from = "shifted"
            to = "idle"
            via = [ref.component("player_core").operation("tick")]
            condition = "playback stops or closes"
        }
    ]
    title = "PlayerCore Playback State"
    statement = "Tracks active playback mode, Live guide connection, Tuned RingBuffer, pending seek/capture tasks, and active Recording."
    preserves = [ref.invariant("recording_shares_live_stream"), ref.invariant("timeshift_keyframe_seek")]
}

impl.Bind(ref.component("player_core").state("player_state")) {
    code = [impl.symbol("PlayerCore"), impl.symbol("Live")]
}

ael.State(ref.component("player_core"), "app_settings") {
    form = "store"
    persistence = "disk"
    access = "shared_read"
    concurrency = "single_owner"
    title = "Persisted Settings Store"
    statement = "Stores settings.json and last-service under MARIN_STATE_DIR with clamped numeric bounds and debounced async writes."
    preserves = [ref.invariant("settings_clamping_and_defaults")]
}

impl.Bind(ref.component("player_core").state("app_settings")) {
    code = [impl.symbol("Settings"), impl.symbol("save_settings"), impl.symbol("load_settings")]
}

# ==============================================================================
# Invariants & Decisions
# ==============================================================================

ael.Invariant("recording_shares_live_stream") {
    category = "safety"
    scope = [ref.component("player_core")]
    title = "Recording Shares Existing RingBuffer"
    statement = "Recording copies TS bytes from the active Tuned RingBuffer starting at the on-screen keyframe with PAT/PMT, never opening a second tuner."
}

impl.Bind(ref.invariant("recording_shares_live_stream")) {
    verified_by = [
        impl.symbol("recording_from_a_keyframe_starts_with_the_pat_and_pmt_then_the_bytes_from_there")
        impl.symbol("recording_from_the_start_while_live_holds_exactly_the_appended_bytes_and_stops")
        impl.symbol("starts_at_the_keyframe_of_the_frame_on_screen")
    ]
}

ael.Invariant("timeshift_keyframe_seek") {
    category = "consistency"
    scope = [ref.component("player_core")]
    title = "Keyframe-Aligned Timeshift and Target Hold"
    statement = "Timeshift seeks resolve to the keyframe at or before the goal, snap to Live within 3 s of the edge, and hold target position until a frame renders."
}

impl.Bind(ref.invariant("timeshift_keyframe_seek")) {
    verified_by = [
        impl.symbol("a_seek_holds_its_target_until_the_new_player_shows_a_frame")
        impl.symbol("fractions_map_the_window_onto_the_bar_and_stay_in_the_buffer")
    ]
}

ael.Invariant("settings_clamping_and_defaults") {
    category = "safety"
    scope = [ref.component("player_core")]
    title = "Settings Validation and Legacy Fallbacks"
    statement = "Deserialized settings fill missing fields from defaults and clamp buffer size, JPEG quality, capture window, and seek steps within bounds."
}

impl.Bind(ref.invariant("settings_clamping_and_defaults")) {
    verified_by = [
        impl.symbol("settings_defaults_and_clamping")
        impl.symbol("settings_round_trip_and_missing_fields_take_defaults")
        impl.symbol("dual_recorder_urls_fall_back_to_legacy_single_recorder")
    ]
}

ael.Decision("long_lived_tokio_runtime") {
    title = "Process-Wide Tokio Runtime OnceLock"
    statement = "Run all async Mirakurun and recorder HTTP tasks on a single OnceLock multi-thread Tokio runtime."
    rationale = "Avoids dropping temporary current_thread runtimes while reqwest keep-alive connection pools still hold I/O reactor handles."
    motivated_by = [ref.invariant("single_tokio_runtime")]
    governs = [ref.component("player_core")]
    rejected_alternatives = {
        per_call_current_thread_runtime = "Caused intermittent first-launch stream failures and hangs when reqwest reused pooled keep-alive sockets."
    }
}

# ==============================================================================
# Operations
# ==============================================================================

ael.Operation(ref.component("player_core"), "send_command") {
    title = "Execute Player Command"
    statement = "Applies Command mutations to playback state, channel tuning, timeshift seeking, recording toggle, or capture launch."
    calls = [
        ref.component("media").operation("open_player")
        ref.component("media").operation("set_paused")
        ref.component("capture").operation("open_session")
        ref.component("buffer").operation("create_buffer")
    ]
    writes = [ref.component("player_core").state("player_state")]
    preserves = [ref.invariant("timeshift_keyframe_seek"), ref.invariant("plugin_ui_parity")]
}

impl.Bind(ref.component("player_core").operation("send_command")) {
    code = [impl.symbol("PlayerCore::command", file="crates/marin-player-core/src/player.rs")]
    verified_by = [impl.symbol("a_failed_open_reports_the_error_and_retry_opens_it_again")]
}

ael.Operation(ref.component("player_core"), "tick") {
    title = "Advance PlayerCore Background Poll"
    statement = "Polls tuning, seeking, guide EIT feeds, capture decodes, recording program-end stops, and auto CM skip at display cadence."
    writes = [ref.component("player_core").state("player_state")]
    post = ["Emits CoreEvents describing source changes, notices, capture results, and state transitions."]
}

impl.Bind(ref.component("player_core").operation("tick")) {
    code = [impl.symbol("PlayerCore::tick", file="crates/marin-player-core/src/player.rs")]
}

ael.Operation(ref.component("player_core"), "start_recording") {
    title = "Start Shared-Stream TS Recording"
    statement = "Creates a collision-free .ts file and streams from the active RingBuffer at the current keyframe until stopped or stream end."
    calls = [ref.component("buffer").operation("read_slice")]
    reads = [ref.component("player_core").state("player_state")]
    effects = ["io"]
    preserves = [ref.invariant("recording_shares_live_stream")]
}

impl.Bind(ref.component("player_core").operation("start_recording")) {
    code = [impl.symbol("Recording::start", file="crates/marin-player-core/src/record.rs")]
    verified_by = [impl.symbol("stops_at_the_programme_end_only_when_asked_and_known")]
}
