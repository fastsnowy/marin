use url::{Host, Position, Url};

use crate::{Error, Result};

const DEFAULT_PORT: u16 = 4510;

/// The address of an EpgTimerSrv: `tcp://host`, `tcp://host:4510` or `tcp://[::1]:4510/`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EdcbUrl {
    host: Host<String>,
    port: u16,
}

impl EdcbUrl {
    pub fn parse(input: &str) -> Result<Self> {
        let invalid = |reason: &str| Error::Edcb {
            url: input.to_owned(),
            reason: format!("アドレスが正しくありません（{reason}）。例: tcp://192.168.0.10:4510"),
        };
        let url = Url::parse(input).map_err(|e| invalid(&e.to_string()))?;
        if url.scheme() != "tcp" {
            return Err(invalid("tcp:// で始まっていません"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("ユーザー名とパスワードは指定できません"));
        }
        if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
            return Err(invalid("ホスト名とポート番号だけを指定してください"));
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(invalid("ホスト名がありません"));
        }
        let port = url.port().unwrap_or(DEFAULT_PORT);
        if port == 0 {
            return Err(invalid("ポート番号 0 は使えません"));
        }
        // Only the URL standard's special schemes get host names checked and lowercased.
        let host = &url[Position::BeforeHost..Position::AfterHost];
        let host = Url::parse(&format!("http://{host}/"))
            .ok()
            .and_then(|http| http.host().map(|host| host.to_owned()))
            .ok_or_else(|| invalid("ホスト名を解釈できません"))?;
        Ok(Self { host, port })
    }

    /// The host as the resolver takes it: an IPv6 address without brackets.
    pub(super) fn address(&self) -> (String, u16) {
        let host = match &self.host {
            Host::Domain(name) => name.clone(),
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => ip.to_string(),
        };
        (host, self.port)
    }
}

impl std::fmt::Display for EdcbUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "tcp://{}:{}/", self.host, self.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_normalize_to_one_spelling() {
        for (input, expected) in [
            ("tcp://192.168.0.10", "tcp://192.168.0.10:4510/"),
            ("tcp://192.168.0.10:4510/", "tcp://192.168.0.10:4510/"),
            ("tcp://EDCB.local:80", "tcp://edcb.local:80/"),
            ("tcp://[::1]:5000", "tcp://[::1]:5000/"),
            ("tcp://[FE80::1]", "tcp://[fe80::1]:4510/"),
        ] {
            let url = EdcbUrl::parse(input).unwrap();
            assert_eq!(url.to_string(), expected, "{input}");
            assert_eq!(EdcbUrl::parse(expected).unwrap(), url);
        }
        assert_eq!(
            EdcbUrl::parse("tcp://[::1]").unwrap().address(),
            ("::1".to_owned(), 4510)
        );
    }

    #[test]
    fn anything_but_a_host_and_port_is_rejected() {
        for input in [
            "",
            "192.168.0.10:4510",
            "http://192.168.0.10:4510",
            "tcp://",
            "tcp:///",
            "tcp://:4510",
            "tcp:host",
            "tcp://user@host",
            "tcp://user:pass@host",
            "tcp://host:0",
            "tcp://host:99999",
            "tcp://host/path",
            "tcp://host/?q",
            "tcp://host/#f",
            "tcp://a b",
        ] {
            assert!(
                matches!(EdcbUrl::parse(input), Err(Error::Edcb { .. })),
                "{input}"
            );
        }
    }
}
