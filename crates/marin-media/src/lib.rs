pub fn count_video_frames(path: &std::path::Path) -> Result<usize, ffmpeg_next::Error> {
    ffmpeg_next::init()?;
    let mut ictx = ffmpeg_next::format::input(path)?;
    let stream = ictx.streams().best(ffmpeg_next::media::Type::Video).ok_or(ffmpeg_next::Error::StreamNotFound)?;
    let index = stream.index();
    let mut decoder = ffmpeg_next::codec::Context::from_parameters(stream.parameters())?.decoder().video()?;
    let mut frame = ffmpeg_next::frame::Video::empty();
    let mut n = 0;
    for (s, packet) in ictx.packets() {
        if s.index() != index { continue; }
        decoder.send_packet(&packet)?;
        while decoder.receive_frame(&mut frame).is_ok() { n += 1; }
    }
    decoder.send_eof()?;
    while decoder.receive_frame(&mut frame).is_ok() { n += 1; }
    Ok(n)
}
