//! Picking and typing the live TV server, for the settings page and the setup window.

use std::rc::Rc;

use nsh_core::prelude::*;

use super::rows::{Probe, note, segmented};
use crate::kit::{Action, text_input};

const EDCB_NOTE: &str = "EDCB を使うには、EpgTimerSrv でネットワーク接続を許可し、「視聴に使用するBonDriver」を設定し、EpgDataCap_Bon の TCP 送信先に「SrvPipe」を追加してください";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKind {
    Mirakurun,
    Edcb,
}

impl ServerKind {
    const ALL: [ServerKind; 2] = [ServerKind::Mirakurun, ServerKind::Edcb];

    fn label(self) -> &'static str {
        match self {
            ServerKind::Mirakurun => "Mirakurun",
            ServerKind::Edcb => "EDCB",
        }
    }

    fn scheme(self) -> &'static str {
        match self {
            ServerKind::Mirakurun => "http://",
            ServerKind::Edcb => "tcp://",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            ServerKind::Mirakurun => "http://localhost:40772",
            ServerKind::Edcb => "tcp://localhost:4510",
        }
    }

    /// The kind the scheme of `url` names; `None` while it has no known scheme.
    pub fn of(url: &str) -> Option<Self> {
        let (scheme, _) = url.trim_start().split_once("://")?;
        match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => Some(ServerKind::Mirakurun),
            "tcp" => Some(ServerKind::Edcb),
            _ => None,
        }
    }

    /// The URL `typed` stands for: an address without a scheme gets this kind's.
    fn url(self, typed: &str) -> String {
        let typed = typed.trim();
        if typed.is_empty() || typed.contains("://") { typed.to_owned() } else { format!("{}{typed}", self.scheme()) }
    }
}

/// The kind picked and the address typed. A URL of the other kind in the field picks that kind.
#[derive(Clone, Copy)]
pub struct ServerField {
    pub kind: Signal<ServerKind>,
    pub url: Signal<String>,
    /// What the field held for the kind not picked.
    other: Signal<String>,
}

impl ServerField {
    pub fn new(url: String) -> Self {
        let field = Self { kind: signal(ServerKind::of(&url).unwrap_or(ServerKind::Mirakurun)), url: signal(url), other: signal(String::new()) };
        effect(move || {
            if let Some(kind) = field.url.with(|url| ServerKind::of(url))
                && kind != field.kind.get_untracked()
            {
                field.other.set(String::new());
                field.kind.set(kind);
            }
        });
        field
    }

    fn pick(self, kind: ServerKind) {
        if self.kind.get_untracked() != kind {
            let typed = self.url.get_untracked();
            self.kind.set(kind);
            self.url.set(self.other.get_untracked());
            self.other.set(typed);
        }
    }

    /// The URL to connect to, which the field shows from then on. Empty when nothing is typed.
    pub fn complete(self) -> String {
        let url = self.url.with_untracked(|typed| self.kind.get_untracked().url(typed));
        self.url.set(url.clone());
        url
    }

    /// The kinds to pick from. Picking another one clears the result `probe` shows.
    pub fn kinds(self, probe: Signal<Probe>) -> AnyElement {
        let pick = move |kind| {
            if kind != self.kind.get_untracked() && !probe.get_untracked().running() {
                probe.set(Probe::Idle);
            }
            self.pick(kind);
        };
        dynamic(move || {
            let picked = self.kind.get();
            segmented(ServerKind::ALL.into_iter().map(|kind| (kind.label().to_owned(), kind == picked, Rc::new(move || pick(kind)) as Action)).collect())
        })
    }

    pub fn input(self, submit: impl Fn() + 'static) -> Input {
        text_input(self.url, "", submit).placeholder(move || self.kind.get().placeholder().to_owned())
    }

    /// What the kind picked needs set up on the server before marin can play from it.
    pub fn requirements(self) -> AnyElement {
        when(move || self.kind.get() == ServerKind::Edcb, || note(EDCB_NOTE)).into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_names_its_kind_by_its_scheme() {
        for (url, kind) in [
            ("http://h:40772", Some(ServerKind::Mirakurun)),
            (" HTTPS://proxy/mirakurun", Some(ServerKind::Mirakurun)),
            ("TCP://h:4510", Some(ServerKind::Edcb)),
            ("tcp:", None),
            ("192.168.0.2:4510", None),
            ("ftp://h", None),
            ("", None),
        ] {
            assert_eq!(ServerKind::of(url), kind, "{url}");
        }
    }

    #[test]
    fn an_address_without_a_scheme_gets_the_one_of_the_kind_picked() {
        assert_eq!(ServerKind::Mirakurun.url(" 192.168.0.2:40772 "), "http://192.168.0.2:40772");
        assert_eq!(ServerKind::Edcb.url("192.168.0.2"), "tcp://192.168.0.2");
        assert_eq!(ServerKind::Mirakurun.url("https://h"), "https://h");
        assert_eq!(ServerKind::Edcb.url("  "), "");
        for kind in ServerKind::ALL {
            assert_eq!(ServerKind::of(kind.placeholder()), Some(kind));
            assert!(marin_source::ServerUrl::parse(&kind.url("h:1234")).is_ok());
        }
    }
}
