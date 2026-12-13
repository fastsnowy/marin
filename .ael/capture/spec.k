import ael
import ael.impl
import ael.ref

# ==============================================================================
# Config & State
# ==============================================================================

ael.Config(ref.component("capture"), "caption_burn_mode") {
    set_at = "dynamic"
    values = ["none", "burned", "both"]
    default = "none"
    title = "Capture Caption Burn Mode"
    statement = "Selects whether saved or copied captures omit ARIB captions, burn them in, or produce both variants."
}

ael.State(ref.component("capture"), "capture_session") {
    form = "model"
    persistence = "memory"
    access = "owner_only"
    concurrency = "immutable"
    title = "Decoded Capture Field Session"
    statement = "Holds presentation-ordered deinterlaced fields around a Target PTS, selected index, TOT broadcast time, and CaptionTimeline."
    preserves = [
        ref.invariant("capture_pts_disambiguation")
        ref.invariant("capture_deterministic_filtering")
    ]
}

impl.Bind(ref.component("capture").state("capture_session")) {
    code = [impl.symbol("Session")]
}

# ==============================================================================
# Invariants
# ==============================================================================

ael.Invariant("capture_pts_disambiguation") {
    category = "safety"
    scope = [ref.component("capture")]
    title = "Disambiguate Repeating PTS via read_before"
    statement = "Capture targets resolve to the PTS occurrence nearest before Target::read_before so looping or spliced TS streams pick the displayed frame."
}

impl.Bind(ref.invariant("capture_pts_disambiguation")) {
    verified_by = [
        impl.symbol("a_looping_source_resolves_the_occurrence_before_the_read_position")
        impl.symbol("a_pts_that_is_not_in_the_buffer_is_an_error")
    ]
}

ael.Invariant("capture_deterministic_filtering") {
    category = "safety"
    scope = [ref.component("capture")]
    title = "Deterministic Capture Filtering and Exact Re-Decode"
    statement = "Capture sessions and full-resolution decode_frame apply native filters without playback's 8.3 ms skip deadline and match byte-for-byte."
}

impl.Bind(ref.invariant("capture_deterministic_filtering")) {
    verified_by = [
        impl.symbol("decode_frame_is_byte_for_byte_identical_to_open_session")
        impl.symbol("every_frame_of_a_capture_session_goes_through_the_filter")
        impl.symbol("the_frame_a_save_decodes_goes_through_the_filter")
    ]
}

ael.Invariant("capture_png_metadata_and_jst") {
    category = "safety"
    scope = [ref.component("capture")]
    title = "PNG iTXt Metadata and Fixed JST Filenames"
    statement = "PNG saves embed marin-capture/1 JSON iTXt metadata and template timestamps always format in fixed JST (+09:00) with sanitized reserved names."
}

impl.Bind(ref.invariant("capture_png_metadata_and_jst")) {
    verified_by = [
        impl.symbol("saving_writes_ffmpegs_1920_render_of_the_field_with_its_metadata")
        impl.symbol("name_uses_the_broadcast_time_in_jst_and_the_pts_in_ms")
        impl.symbol("save_with_caption_writes_clean_burned_or_both")
    ]
}

# ==============================================================================
# Operations
# ==============================================================================

ael.Operation(ref.component("capture"), "open_session") {
    title = "Open Capture Field Session"
    statement = "Reads a keyframe-aligned TS window around Target from RingBuffer, decodes fields via media::decode_video, and extracts ARIB captions."
    calls = [ref.component("media").operation("decode_video")]
    post = ["Returns a Session holding presentation-ordered fields, selected index, TOT broadcast_time, and CaptionTimeline."]
    errors = {
        NotInBuffer = "Target PTS was overwritten or never written before read_before."
        NoKeyframe = "No preceding keyframe remains in the ring buffer to start decoding."
        Cancelled = "A newer preview or session request superseded this decode."
    }
    preserves = [ref.invariant("capture_pts_disambiguation"), ref.invariant("capture_deterministic_filtering")]
}

impl.Bind(ref.component("capture").operation("open_session")) {
    code = [
        impl.symbol("open_session")
        impl.symbol("open_session_with")
        impl.symbol("open_preview_session")
    ]
    verified_by = [
        impl.symbol("a_session_holds_the_target_field_and_a_window_either_side")
        impl.symbol("open_preview_session_immediate_does_not_sleep_at_live_edge_and_supports_cancel")
    ]
}

ael.Operation(ref.component("capture"), "save_capture") {
    title = "Render, Burn Captions, and Save"
    statement = "Applies optional ARIB caption burning, renders RGB at OutputSize, encodes PNG/JPEG with metadata, and writes to disk or memory."
    when = [ael.ConfigGate { config = ref.component("capture").config("caption_burn_mode"), any_of = ["none", "burned", "both"] }]
    effects = ["io"]
    post = ["Creates unique non-clobbering filenames and burns active captions without mutating clean variants."]
    preserves = [ref.invariant("capture_png_metadata_and_jst")]
}

impl.Bind(ref.component("capture").operation("save_capture")) {
    code = [
        impl.symbol("save_with_caption")
        impl.symbol("encode_all_with_caption")
        impl.symbol("burn_caption")
        impl.symbol("copy_to_clipboard")
    ]
    verified_by = [
        impl.symbol("burning_draws_text_drcs_and_boxes_and_an_empty_screen_draws_nothing")
        impl.symbol("encode_all_with_caption_produces_variants_in_memory")
    ]
}
