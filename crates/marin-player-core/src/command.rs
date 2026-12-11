//! Built-in player commands that a key can be bound to.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Command {
    TogglePause,
    PrevChannel,
    NextChannel,
    Capture,
    ToggleRecording,
    ToggleAlwaysOnTop,
    OpenGuide,
    OpenLibrary,
    OpenFile,
    OpenSettings,
    ToggleProgramInfo,
    PrevChapter,
    NextChapter,
    ClosePanel,
    CloseGuide,
    GuideUp,
    GuideDown,
    GuidePageUp,
    GuidePageDown,
    GuideLeft,
    GuideRight,
    GuideNow,
    NextBand,
    ToggleAnime,
    OpenSearch,
    PrevFrame,
    NextFrame,
    BackSecond,
    ForwardSecond,
    SaveFrame,
    CopyFrame,
    CloseCapture,
}
