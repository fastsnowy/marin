//! Display labels for video, audio, dual-mono and caption tracks, from the programme's metadata
//! when it is known.

use marin_media::{DualMono, Language};
use marin_source::{Program, ProgramAudio};

/// Maps an ISO 639-2 language code (`jpn`, `eng`, ...) to a concise Japanese display name.
pub fn language_name(code: &str) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "jpn" => "日本語".into(),
        "eng" => "英語".into(),
        "ger" | "deu" => "ドイツ語".into(),
        "fre" | "fra" => "フランス語".into(),
        "ita" => "イタリア語".into(),
        "spa" => "スペイン語".into(),
        "kor" => "韓国語".into(),
        "zho" | "chi" => "中国語".into(),
        "rus" => "ロシア語".into(),
        "por" => "ポルトガル語".into(),
        other if !other.is_empty() => other.to_ascii_uppercase(),
        _ => String::new(),
    }
}

pub fn video_label(component_tag: Option<u8>, index: usize, total: usize, program: Option<&Program>) -> String {
    if program.is_some() {
        if component_tag == Some(0x00) {
            return "主映像".into();
        }
        if total == 2 {
            return "副映像".into();
        }
    }
    format!("映像{}", index + 1)
}

fn match_program_audio(component_tag: Option<u8>, index: usize, program: Option<&Program>) -> Option<&ProgramAudio> {
    let p = program?;
    if let Some(tag) = component_tag
        && let Some(found) = p.audios.iter().find(|a| a.component_tag == tag)
    {
        return Some(found);
    }
    p.audios.get(index)
}

pub fn audio_label(component_tag: Option<u8>, index: usize, program: Option<&Program>) -> String {
    let Some(pa) = match_program_audio(component_tag, index, program) else {
        return format!("音声{}", index + 1);
    };
    let role = if pa.is_main { "主音声" } else { "副音声" };
    let mut langs: Vec<String> = Vec::new();
    for code in &pa.langs {
        let name = language_name(code);
        if !name.is_empty() && langs.last() != Some(&name) {
            langs.push(name);
        }
    }
    if langs.is_empty() {
        role.into()
    } else {
        format!("{role} ({})", langs.join("・"))
    }
}

pub fn dual_mono_labels(component_tag: Option<u8>, index: usize, program: Option<&Program>) -> [(DualMono, String); 3] {
    let pa = match_program_audio(component_tag, index, program);
    let main = pa
        .and_then(|a| a.langs.first())
        .map(|l| language_name(l))
        .filter(|s| !s.is_empty())
        .map(|name| format!("主 ({name})"))
        .unwrap_or_else(|| "主音声".into());
    let sub = pa
        .and_then(|a| a.langs.get(1))
        .map(|l| language_name(l))
        .filter(|s| !s.is_empty())
        .map(|name| format!("副 ({name})"))
        .unwrap_or_else(|| "副音声".into());
    [(DualMono::Main, main), (DualMono::Sub, sub), (DualMono::Both, "主+副".into())]
}

pub fn caption_language_label(lang: Language) -> String {
    let code = std::str::from_utf8(&lang.code).unwrap_or("");
    let name = language_name(code);
    if name.is_empty() {
        format!("言語{}", lang.tag + 1)
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marin_source::{EventId, NetworkId, ProgramId, ServiceId};

    fn sample_program(audios: Vec<ProgramAudio>) -> Program {
        Program {
            id: ProgramId(1),
            event_id: EventId(1),
            service_id: ServiceId(1),
            network_id: NetworkId(1),
            start_at: 0,
            duration: 1000,
            is_free: true,
            name: Some("ニュース".into()),
            description: None,
            genres: vec![],
            extended: None,
            video: None,
            audios,
            related_items: vec![],
        }
    }

    #[test]
    fn audio_and_video_labels_use_program_metadata_and_fall_back_for_files() {
        let p = sample_program(vec![
            ProgramAudio { component_type: 3, component_tag: 0x10, is_main: true, sampling_rate: 48000, langs: vec!["jpn".into()] },
            ProgramAudio { component_type: 3, component_tag: 0x11, is_main: false, sampling_rate: 48000, langs: vec!["eng".into()] },
        ]);
        assert_eq!(audio_label(Some(0x10), 0, Some(&p)), "主音声 (日本語)");
        assert_eq!(audio_label(Some(0x11), 1, Some(&p)), "副音声 (英語)");
        assert_eq!(audio_label(Some(0x10), 0, None), "音声1");
        assert_eq!(audio_label(Some(0x11), 1, None), "音声2");

        assert_eq!(video_label(Some(0x00), 0, 2, Some(&p)), "主映像");
        assert_eq!(video_label(Some(0x01), 1, 2, Some(&p)), "副映像");
        assert_eq!(video_label(Some(0x00), 0, 2, None), "映像1");
        assert_eq!(video_label(Some(0x01), 1, 2, None), "映像2");
    }

    #[test]
    fn dual_mono_and_caption_language_labels_format_cleanly() {
        let p = sample_program(vec![ProgramAudio {
            component_type: 2,
            component_tag: 0x10,
            is_main: true,
            sampling_rate: 48000,
            langs: vec!["jpn".into(), "eng".into()],
        }]);
        assert_eq!(
            dual_mono_labels(Some(0x10), 0, Some(&p)),
            [(DualMono::Main, "主 (日本語)".into()), (DualMono::Sub, "副 (英語)".into()), (DualMono::Both, "主+副".into())]
        );
        assert_eq!(
            dual_mono_labels(Some(0x10), 0, None),
            [(DualMono::Main, "主音声".into()), (DualMono::Sub, "副音声".into()), (DualMono::Both, "主+副".into())]
        );
        assert_eq!(caption_language_label(Language { tag: 0, code: *b"jpn" }), "日本語");
        assert_eq!(caption_language_label(Language { tag: 1, code: *b"eng" }), "英語");
    }
}
