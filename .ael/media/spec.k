import ael
import ael.impl
import ael.ref

# ==============================================================================
# State, Config & Measures
# ==============================================================================

ael.Config(ref.component("media"), "playback_state") {
    set_at = "dynamic"
    values = ["playing", "paused"]
    default = "playing"
    title = "Media Playback Pause State"
    statement = "Controls whether the audio master clock advances and frames are presented or held."
}

ael.Measure("media_packet_backlog_bytes") {
    scope = [ref.component("media")]
    unit = "bytes"
    title = "Queued Compressed Video Cap"
    statement = "Maximum compressed video packet bytes held in PacketQueue when audio lags."
}

impl.Bind(ref.measure("media_packet_backlog_bytes")) {
    verified_by = [impl.symbol("resuming_display_after_hidden_window_skips_stale_backlog_without_fast_forward")]
}

ael.State(ref.component("media"), "playback_queues") {
    form = "stream"
    persistence = "memory"
    access = "owner_only"
    concurrency = "mutex"
    phases = ["starting", "playing", "paused", "stopped"]
    transitions = [
        ael.Transition {
            from = "starting"
            to = "playing"
            via = [ref.component("media").operation("open_player")]
            condition = "first frame is taken by UI (viewer_ready) and audio output starts"
        }
        ael.Transition {
            from = "playing"
            to = "paused"
            via = [ref.component("media").operation("set_paused")]
            condition = "caller pauses playback"
        }
        ael.Transition {
            from = "paused"
            to = "playing"
            via = [ref.component("media").operation("set_paused")]
            condition = "caller resumes playback"
        }
        ael.Transition {
            from = "playing"
            to = "stopped"
            via = [ref.component("media").operation("open_player")]
            condition = "Player drops or stream hits EOF"
        }
        ael.Transition {
            from = "paused"
            to = "stopped"
            via = [ref.component("media").operation("open_player")]
            condition = "Player drops while paused"
        }
    ]
    title = "Playback Queues and Master Clock"
    statement = "Coordinates PacketQueue (max 64 MiB), AudioQueue (300 ms ahead), FrameQueue (8 fields), and the cpal audio master Clock."
    preserves = [
        ref.invariant("audio_master_clock_sync")
        ref.invariant("epoch_discontinuity_isolation")
        ref.invariant("bounded_video_backlog")
    ]
}

impl.Bind(ref.component("media").state("playback_queues")) {
    code = [impl.symbol("Player", file="crates/marin-media/src/lib.rs"), impl.symbol("Frames")]
}

# ==============================================================================
# Invariants & Decisions
# ==============================================================================

ael.Invariant("audio_master_clock_sync") {
    category = "consistency"
    scope = [ref.component("media")]
    title = "Audio Sample Position Is Master Clock"
    statement = "Video frames wait in FrameQueue until the cpal audio output clock reaches their PTS; stale frames behind a newer due frame are dropped."
}

impl.Bind(ref.invariant("audio_master_clock_sync")) {
    verified_by = [
        impl.symbol("clock_extrapolates_and_stops_at_the_last_written_sample")
        impl.symbol("the_first_frame_can_be_taken_before_it_is_due_and_the_rest_wait_for_the_clock")
        impl.symbol("take_due_drops_frames_only_when_a_later_one_is_past_due_by_the_slack")
    ]
}

ael.Invariant("epoch_discontinuity_isolation") {
    category = "safety"
    scope = [ref.component("media")]
    title = "Epoch Isolation Across PTS Jumps"
    statement = "When stream timestamps jump backward, demux starts a new epoch so the video decoder/bwdif finishes old frames and resets cleanly."
}

impl.Bind(ref.invariant("epoch_discontinuity_isolation")) {
    verified_by = [
        impl.symbol("continuity_flags_only_jumps_back")
        impl.symbol("frames_after_a_jump_back_wait_for_the_clock_to_cross_it")
        impl.symbol("stamp_lag_behind_orders_same_earlier_and_later_epochs")
    ]
}

ael.Invariant("bounded_video_backlog") {
    category = "safety"
    scope = [ref.component("media")]
    bounds = [
        ael.Bound {
            measure = ref.measure("media_packet_backlog_bytes")
            op = "<="
            limit = 67108864
            workload = "MAX_VIDEO_BYTES cap in PacketQueue"
        }
    ]
    title = "Bounded Compressed Backlog and Keyframe Catch-Up"
    statement = "PacketQueue caps queued video at 64 MiB and prunes to a fresher keyframe when lagging more than 0.5 s behind the audio clock."
}

impl.Bind(ref.invariant("bounded_video_backlog")) {
    verified_by = [
        impl.symbol("resuming_display_after_hidden_window_skips_stale_backlog_without_fast_forward")
        impl.symbol("push_checked_drops_stale_frame_only_after_blocking_on_full_queue")
    ]
}

ael.Decision("first_stream_over_av_find_best") {
    title = "Select First PMT Stream Over av_find_best_stream"
    statement = "Pick the first elementary stream of each media type from the PMT rather than calling FFmpeg's av_find_best_stream."
    rationale = "av_find_best_stream skips ISDB audio streams whose sample rate is initially unknown before decoding probes them."
    governs = [ref.component("media")]
    rejected_alternatives = {
        av_find_best_stream = "Skips valid ISDB audio tracks lacking pre-probed sample rates."
    }
}

# ==============================================================================
# Operations
# ==============================================================================

ael.Operation(ref.component("media"), "open_player") {
    title = "Open Media Playback Pipeline"
    statement = "Discovers initial PAT/PMT tracks (up to 4096 packets), spawns demux/video threads, and starts cpal audio output."
    writes = [ref.component("media").state("playback_queues")]
    effects = ["io", "unsafe"]
    pre = ["Input implements io::Read + Send and provides valid MPEG-TS packets."]
    post = ["Replays up to 512 prefetched packets so the first keyframe and accompanying audio are never lost."]
    preserves = [ref.invariant("audio_master_clock_sync"), ref.invariant("epoch_discontinuity_isolation")]
}

impl.Bind(ref.component("media").operation("open_player")) {
    code = [impl.symbol("Player::open", file="crates/marin-media/src/lib.rs"), impl.symbol("discover_initial_tracks")]
    verified_by = [
        impl.symbol("opens_stream_when_pat_and_pmt_arrive_after_leading_padding")
        impl.symbol("discovers_tracks_switches_video_and_decodes_bilingual_captions")
    ]
}

ael.Operation(ref.component("media"), "set_paused") {
    title = "Pause or Resume Playback"
    statement = "Toggles the shared pause state and wakes audio and video queues cleanly."
    writes = [ref.component("media").state("playback_queues")]
    when = [ael.ConfigGate { config = ref.component("media").config("playback_state"), any_of = ["playing", "paused"] }]
}

impl.Bind(ref.component("media").operation("set_paused")) {
    code = [impl.symbol("Player::set_paused", file="crates/marin-media/src/lib.rs")]
}

ael.Operation(ref.component("media"), "pull_due_frame") {
    title = "Pull Due Video Frame for Display"
    statement = "Returns the next FrameTap frame due against the audio master clock, dropping stale intermediates and counting drops."
    reads = [ref.component("media").state("playback_queues")]
    writes = [ref.component("media").state("playback_queues")]
    effects = { forbids = ["io"] }
    preserves = [ref.invariant("audio_master_clock_sync")]
}

impl.Bind(ref.component("media").operation("pull_due_frame")) {
    code = [impl.symbol("FrameTap::frame_for_display", file="crates/marin-media/src/lib.rs"), impl.symbol("FrameQueue::take_due", file="crates/marin-media/src/sync.rs")]
    verified_by = [impl.file("crates/marin-media/tests/frame_tap.rs")]
}

ael.Operation(ref.component("media"), "decode_video") {
    title = "Decode Video Fields Headlessly"
    statement = "Decodes an MPEG-TS byte stream through FFmpeg and bwdif without opening audio output, yielding 59.94p VideoFrames."
    effects = ["unsafe"]
    post = ["Produces identical deinterlaced field frames to live playback for capture sessions."]
}

impl.Bind(ref.component("media").operation("decode_video")) {
    code = [impl.symbol("decode_video", file="crates/marin-media/src/lib.rs"), impl.symbol("decode_video_cancelable")]
}
