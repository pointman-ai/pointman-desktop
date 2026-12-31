//! A saved login nobody but this extension sees: one vault item, `desktop.<label>`, the record the apps seal from
//! `/desktop add`'s form, `{"kind":"env","vars":{NAME: value, …},"plain":["EMAIL","URL"]}`. An agent, or the operator's
//! model, writes `{{PASSWORD}}` for a value. It's put in here, on agent-desktop's stdin, and only into a page on the
//! login's own site (`set-value --only-on`, which reads the page's address in the same call).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Context};
use serde_json::Value;

/// The shortest hidden value: blanking a shorter one would take those letters out of every answer.
const MIN_HIDDEN: usize = 8;
/// What stands for a hidden value in an answer.
const BLANK: &str = "***";

#[derive(Clone, PartialEq)]
pub struct Login {
    pub label: String,
    /// `https://host[:port]`, the one site its values go to.
    pub site: String,
    vars: BTreeMap<String, String>,
    plain: BTreeSet<String>,
}

/// Never prints a value.
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Login {{ label: {:?}, site: {:?}, names: {:?} }}", self.label, self.site, self.names())
    }
}

/// The vault item of the login called `label`.
pub fn item(label: &str) -> anyhow::Result<String> {
    let ok = (1..=32).contains(&label.len())
        && label.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !label.starts_with(['.', '_', '-']);
    if !ok {
        bail!("login is the name `/desktop add` was given (letters, digits, . _ -), such as shop");
    }
    Ok(format!("desktop.{label}"))
}

/// `NAME` in a text that is `{{NAME}}` and nothing else.
pub fn named(text: &str) -> Option<&str> {
    let name = text.trim().strip_prefix("{{")?.strip_suffix("}}")?.trim();
    let ok = name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    ok.then_some(name)
}

impl Login {
    /// Errors name its keys, never a value.
    pub fn parse(label: &str, record: &str) -> anyhow::Result<Login> {
        let bad =
            |why: &str| format!("the login {label} isn't usable: {why}. Its person adds it again with `/desktop add`");
        let v: Value =
            serde_json::from_str(record.trim()).map_err(|_| anyhow::anyhow!(bad("it isn't a form's record")))?;
        let given = v["vars"].as_object().with_context(|| bad("it has no values"))?;
        let plain: BTreeSet<String> =
            v["plain"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        let mut vars = BTreeMap::new();
        for (name, value) in given {
            if named(&format!("{{{{{name}}}}}")).is_none() {
                bail!(bad("a name in it isn't capitals, digits and _"));
            }
            let value = value.as_str().with_context(|| bad(&format!("its {name} isn't text")))?;
            if value.trim().is_empty() {
                continue;
            }
            let shown = plain.contains(name);
            if !shown && value.chars().count() < MIN_HIDDEN {
                bail!(bad(&format!("its {name} is hidden and shorter than {MIN_HIDDEN} characters")));
            }
            if value.contains(char::is_control) {
                bail!(bad(&format!("its {name} has a line break or another control character")));
            }
            // a hidden one is used exactly as it was saved
            vars.insert(name.clone(), if shown { value.trim().to_string() } else { value.to_string() });
        }
        let url = vars.get("URL").with_context(|| bad("it has no URL, so there's no site to keep it to"))?;
        let site = site(url).with_context(|| bad("its URL has to start with https:// and name a site"))?;
        if vars.len() < 2 {
            bail!(bad("it has only a URL"));
        }
        Ok(Login { label: label.into(), site, vars, plain })
    }

    /// The value to type for `name`: the URL is where it goes, not one of them.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.vars.get(name).filter(|_| name != "URL").map(String::as_str)
    }

    pub fn hidden(&self, name: &str) -> bool {
        self.vars.contains_key(name) && !self.plain.contains(name)
    }

    /// Every hidden value, to blank.
    pub fn secrets(&self) -> Vec<String> {
        self.vars.iter().filter(|(n, _)| self.hidden(n)).map(|(_, v)| v.clone()).collect()
    }

    pub fn names(&self) -> Vec<&str> {
        self.vars.keys().filter(|n| *n != "URL").map(String::as_str).collect()
    }

    /// What a model may write for its values: `{{EMAIL}}, {{PASSWORD}}`.
    pub fn tokens(&self) -> String {
        self.names().iter().map(|n| format!("{{{{{n}}}}}")).collect::<Vec<_>>().join(", ")
    }

    /// `v` with every hidden value blanked, in every string: a page can show what was typed into it.
    pub fn scrub(&self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.scrubbed(s),
            Value::Array(all) => all.iter_mut().for_each(|v| self.scrub(v)),
            Value::Object(all) => all.values_mut().for_each(|v| self.scrub(v)),
            _ => {}
        }
    }

    pub fn scrubbed(&self, s: &str) -> String {
        let mut hidden: Vec<&String> = self.vars.iter().filter(|(n, _)| self.hidden(n)).map(|(_, v)| v).collect();
        // one that holds another goes whole
        hidden.sort_by_key(|v| std::cmp::Reverse(v.len()));
        hidden.iter().fold(s.to_string(), |s, v| s.replace(v.as_str(), BLANK))
    }
}

/// `https://host[:port]` of `url`. Plain http is only for this machine's own pages, as in a test. agent-desktop reads
/// the address again, and strictly: this is for a clear error when a login is saved wrong.
fn site(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']');
    let name = host.rsplit_once(':').filter(|(_, port)| !port.contains(']')).map_or(host.as_str(), |(name, _)| name);
    let here = matches!(name, "localhost" | "127.0.0.1" | "[::1]");
    let scheme = scheme.to_ascii_lowercase();
    let ok = !name.is_empty() && host.chars().all(plain) && (scheme == "https" || (scheme == "http" && here));
    ok.then(|| format!("{scheme}://{host}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(vars: Value) -> String {
        json!({"kind": "env", "vars": vars, "plain": ["URL", "EMAIL"]}).to_string()
    }

    fn shop() -> Login {
        let vars =
            json!({"URL": "https://Shop.example/login?x=1", "EMAIL": "bot at shop", "PASSWORD": " hunter2 pass"});
        Login::parse("shop", &record(vars)).unwrap()
    }

    #[test]
    fn a_login_is_kept_to_its_site_and_never_printed() {
        let l = shop();
        assert_eq!((l.site.as_str(), l.tokens().as_str()), ("https://shop.example", "{{EMAIL}}, {{PASSWORD}}"));
        assert_eq!((l.value("PASSWORD"), l.value("URL"), l.value("OTP")), (Some(" hunter2 pass"), None, None));
        assert!(l.hidden("PASSWORD") && !l.hidden("EMAIL"));
        assert!(!format!("{l:?}").contains("hunter2"));
        let mut v = json!({"a": ["typed  hunter2 pass!"], "b": {"c": "bot at shop"}});
        l.scrub(&mut v);
        assert_eq!(v, json!({"a": ["typed ***!"], "b": {"c": "bot at shop"}}));
    }

    #[test]
    fn an_unusable_login_says_which_part_and_no_value() {
        for (vars, why) in [
            (json!({"PASSWORD": "hunter2 pass"}), "no URL"),
            (json!({"URL": "https://shop.example"}), "only a URL"),
            (json!({"URL": "http://shop.example", "PASSWORD": "hunter2 pass"}), "https://"),
            (json!({"URL": "shop.example", "PASSWORD": "hunter2 pass"}), "https://"),
            (json!({"URL": format!("https://a{}shop.example", '@'), "PASSWORD": "hunter2 pass"}), "https://"),
            (json!({"URL": "https://shop.example", "PASSWORD": "hunter2"}), "shorter than 8"),
            (json!({"URL": "https://shop.example", "PASSWORD": "hunter2\npass"}), "control character"),
            (json!({"URL": "https://shop.example", "pass word": "hunter2 pass"}), "isn't capitals"),
        ] {
            let e = format!("{:#}", Login::parse("shop", &record(vars)).unwrap_err());
            assert!(e.contains(why) && e.contains("/desktop add") && !e.contains("hunter2"), "{why}: {e}");
        }
        for here in ["http://localhost:8799/x", "http://127.0.0.1:1", "http://[::1]:8799"] {
            assert!(site(here).is_some(), "{here}");
        }
        assert!(item("shop").is_ok() && item("../x").is_err() && item("").is_err());
    }

    #[test]
    fn only_a_whole_token_names_a_value() {
        assert_eq!((named("{{PASSWORD}}"), named(" {{ OTP_1 }} ")), (Some("PASSWORD"), Some("OTP_1")));
        for text in ["PASSWORD", "x{{PASSWORD}}", "{{PASSWORD}}{{EMAIL}}", "{{password}}", "{{}}"] {
            assert_eq!(named(text), None, "{text}");
        }
    }
}
