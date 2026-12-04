use gpui::{App, Context, IntoElement, Render, Window, WindowOptions, div, prelude::*};

struct Hello { frames: usize }

impl Render for Hello {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(gpui::rgb(0x205080)).text_color(gpui::rgb(0xffffff)).text_3xl().flex().items_center().justify_center().child(format!("decoded {} frames", self.frames))
    }
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "fixtures/sample.ts".into());
    let frames = marin_media::count_video_frames(path.as_ref()).expect("decode");
    println!("decoded {frames} frames");
    gpui_platform::application().run(move |cx: &mut App| {
        cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Hello { frames })).unwrap();
    });
}
