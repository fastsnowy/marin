import ael
import ael.impl
import ael.ref

# ==============================================================================
# Core (R1)
# ==============================================================================

ael.Invariant("pts_33bit_wrap") {
    category = "safety"
    scope = [ref.component("core")]
    title = "33-Bit PTS Wrap-Around Arithmetic"
    statement = "Pts90k::since computes signed shortest-path tick deltas across the 33-bit 90 kHz wrap boundary."
}

impl.Bind(ref.invariant("pts_33bit_wrap")) {
    verified_by = [impl.symbol("since_crosses_the_33_bit_wrap"), impl.symbol("isdb_hd_displays_at_1920")]
}

ael.Operation(ref.component("core"), "pts_delta") {
    title = "Compute Wrapped PTS Delta"
    statement = "Returns signed 90 kHz tick distance between two 33-bit Pts90k values across the 26.5-hour wrap."
    effects = { forbids = ["io", "blocking", "allocates", "unsafe"] }
    preserves = [ref.invariant("pts_33bit_wrap")]
}

impl.Bind(ref.component("core").operation("pts_delta")) {
    code = [impl.symbol("Pts90k::since", file="crates/marin-core/src/lib.rs"), impl.symbol("VideoFrame::display_width", file="crates/marin-core/src/lib.rs")]
}

# ==============================================================================
# Caption (R1)
# ==============================================================================

ael.Invariant("caption_decode_no_panic") {
    category = "safety"
    scope = [ref.component("caption")]
    title = "Malformed ARIB Captions Never Panic"
    statement = "Decoder::decode ignores malformed data groups or truncated control sequences and never panics on arbitrary bytes."
}

impl.Bind(ref.invariant("caption_decode_no_panic")) {
    verified_by = [impl.symbol("random_bytes_never_panic"), impl.symbol("malformed_payloads_yield_nothing")]
}

ael.Operation(ref.component("caption"), "decode_pes") {
    title = "Decode ARIB Caption PES"
    statement = "Parses ARIB STD-B24 management and statement data groups into per-language Screen and DRCS glyph models."
    effects = { forbids = ["io", "blocking", "unsafe"] }
    preserves = [ref.invariant("caption_decode_no_panic")]
}

impl.Bind(ref.component("caption").operation("decode_pes")) {
    code = [impl.symbol("Decoder::decode", file="crates/marin-caption/src/lib.rs")]
    verified_by = [impl.symbol("drcs_patterns_decode_to_alpha_and_show_as_bitmaps")]
}

# ==============================================================================
# Image (R1)
# ==============================================================================

ael.Invariant("image_bt709_pipeline") {
    category = "consistency"
    scope = [ref.component("image")]
    title = "Pure YUV-to-RGB and SAR Pipeline"
    statement = "Renders YUV420p frames through BT.709/BT.601 conversion, bounded crop, and SAR Lanczos3 resize into PNG iTXt or JPEG (COM and EXIF) without FFmpeg."
}

impl.Bind(ref.invariant("image_bt709_pipeline")) {
    verified_by = [
        impl.symbol("bt709_limited_maps_nominal_levels_to_full_rgb")
        impl.symbol("isdb_hd_renders_at_display_size_and_crop_keeps_the_sar")
        impl.symbol("png_round_trips_pixels_and_marin_itxt")
    ]
}

ael.Operation(ref.component("image"), "render_and_encode") {
    title = "Render RGB and Encode Still"
    statement = "Converts a VideoFrame to RGB, applies optional crop and Lanczos3 resize, and encodes PNG with iTXt metadata or JPEG with COM metadata and an EXIF date taken."
    effects = { forbids = ["io", "blocking"] }
    errors = {
        CropOutOfBounds = "Returned when crop rectangle exceeds source frame bounds."
        Invalid = "Returned when plane strides/lengths mismatch frame dimensions."
    }
    preserves = [ref.invariant("image_bt709_pipeline")]
}

impl.Bind(ref.component("image").operation("render_and_encode")) {
    code = [impl.symbol("render"), impl.symbol("encode_png"), impl.symbol("encode_jpeg")]
    verified_by = [impl.symbol("short_planes_are_rejected")]
}
