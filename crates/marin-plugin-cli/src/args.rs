//! A small command-line parser: positionals plus `--name value`, `--name=value` and boolean
//! `--flag` options, each subcommand declaring which names it takes.

use std::collections::BTreeMap;

pub struct Spec {
    /// Options that take a value.
    pub values: &'static [&'static str],
    /// Options that are on or off.
    pub flags: &'static [&'static str],
}

#[derive(Debug, Default)]
pub struct Args {
    pub positionals: Vec<String>,
    values: BTreeMap<&'static str, Vec<String>>,
    flags: Vec<&'static str>,
}

impl Args {
    pub fn parse(argv: &[String], spec: &Spec) -> Result<Args, String> {
        let mut out = Args::default();
        let mut it = argv.iter();
        let mut only_positionals = false;
        while let Some(arg) = it.next() {
            if only_positionals || !arg.starts_with("--") || arg == "--" {
                if arg == "--" && !only_positionals {
                    only_positionals = true;
                } else {
                    out.positionals.push(arg.clone());
                }
                continue;
            }
            let body = &arg[2..];
            let (name, inline) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (body, None),
            };
            if let Some(&known) = spec.values.iter().find(|v| **v == name) {
                let value = match inline {
                    Some(v) => v,
                    None => it
                        .next()
                        .cloned()
                        .ok_or_else(|| format!("--{name} needs a value"))?,
                };
                out.values.entry(known).or_default().push(value);
            } else if let Some(&known) = spec.flags.iter().find(|f| **f == name) {
                if inline.is_some() {
                    return Err(format!("--{name} does not take a value"));
                }
                out.flags.push(known);
            } else {
                return Err(format!("unknown option --{name}"));
            }
        }
        Ok(out)
    }

    /// The last value given for `name`.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values
            .get(name)
            .and_then(|v| v.last())
            .map(String::as_str)
    }

    pub fn all(&self, name: &str) -> &[String] {
        self.values.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(&name)
    }

    /// Exactly one positional, named `what` in the error.
    pub fn one(&self, what: &str) -> Result<&str, String> {
        match self.positionals.as_slice() {
            [one] => Ok(one),
            [] => Err(format!("missing <{what}>")),
            [_, extra, ..] => Err(format!("unexpected argument {extra:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: Spec = Spec {
        values: &["ext", "ipc-override"],
        flags: &["json"],
    };

    fn argv(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn values_flags_and_positionals() {
        let a = Args::parse(
            &argv(&[
                "p",
                "--ext",
                "a",
                "--ipc-override=x=/s",
                "--json",
                "--ipc-override",
                "y=/t",
                "--",
                "--not-an-option",
            ]),
            &SPEC,
        )
        .unwrap();
        assert_eq!(a.positionals, ["p", "--not-an-option"]);
        assert_eq!(a.value("ext"), Some("a"));
        assert_eq!(a.all("ipc-override"), ["x=/s", "y=/t"]);
        assert!(a.flag("json"));
    }

    #[test]
    fn unknown_and_missing_values_are_errors() {
        assert!(Args::parse(&argv(&["--nope"]), &SPEC).is_err());
        assert!(Args::parse(&argv(&["--ext"]), &SPEC).is_err());
        assert!(Args::parse(&argv(&["--json=1"]), &SPEC).is_err());
    }
}
