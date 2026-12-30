//! Messages from the Starling team, shown when the launcher opens. They come from a file on the
//! site, so they reach the players who can't install an update.
//!
//! A start asks for the file in the background and keeps it; the next start shows what it holds,
//! once each. The request sends nothing about the player. A message is plain text with at most one
//! https link, whose host shows beside its button.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The site, then the same file in its repository, for the day the domain doesn't answer.
const SOURCES: [&str; 2] = [
    "https://starling.vasys.ru/notices.json",
    "https://raw.githubusercontent.com/starling-client/starling-client.github.io/main/notices.json",
];
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub id: String,
    pub title: String,
    pub text: String,
    /// The link's label, address and host.
    pub link: Option<(String, String, String)>,
}

fn kept(private: &Path) -> PathBuf {
    private.join("notices.json")
}
fn read_ids(private: &Path) -> PathBuf {
    private.join("notices-read.txt")
}

/// Asks for the file in the background, for the next start.
pub fn fetch(private: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("notices".into())
        .spawn(move || {
            for source in SOURCES {
                match download(source) {
                    Ok(text) => {
                        let part = private.join("notices.json.part");
                        if let Err(error) = std::fs::write(&part, text)
                            .and_then(|()| std::fs::rename(&part, kept(&private)))
                        {
                            log::warn!("Notices: could not keep them: {error}");
                        }
                        return;
                    }
                    Err(error) => log::info!("Notices: {error}"),
                }
            }
        });
    if let Err(error) = spawned {
        log::warn!("Notices: {error}");
    }
}

fn download(source: &str) -> Result<String, String> {
    use std::io::Read;
    let agent = super::proxy::agent(
        ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(15))
            .redirects(0),
        source,
    )
    .build();
    let response = agent.get(source).call().map_err(|e| e.to_string())?;
    if response.status() != 200 {
        return Err(format!("{source}: status {}", response.status()));
    }
    let mut text = String::new();
    response
        .into_reader()
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_BYTES {
        return Err(format!("{source}: too big"));
    }
    // A captive portal's page is not the file: the one kept stays.
    let file: Value = serde_json::from_str(&text).map_err(|e| format!("{source}: {e}"))?;
    if !file["notices"].is_array() {
        return Err(format!("{source}: not a notices file"));
    }
    Ok(text)
}

/// The messages to show at this start.
pub fn unread(private: &Path, language: &str, version: &str) -> Vec<Notice> {
    let Ok(file) = std::fs::read_to_string(kept(private)) else {
        return Vec::new();
    };
    let read = std::fs::read_to_string(read_ids(private)).unwrap_or_default();
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    choose(&file, &read, language, version, &today)
}

/// Doesn't show `id` again.
pub fn mark_read(private: &Path, id: &str) {
    use std::io::Write;
    let result = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(read_ids(private))
        .and_then(|mut file| writeln!(file, "{id}"));
    if let Err(error) = result {
        log::warn!("Notices: could not mark {id} as read: {error}");
    }
}

fn choose(file: &str, read: &str, language: &str, version: &str, today: &str) -> Vec<Notice> {
    let Ok(file) = serde_json::from_str::<Value>(file) else {
        return Vec::new();
    };
    file["notices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|notice| {
            let id = notice["id"].as_str().filter(|id| {
                !id.is_empty()
                    && id.len() <= 64
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })?;
            let day = |key: &str| notice[key].as_str();
            if read.lines().any(|line| line == id)
                || day("from").is_some_and(|from| today < from)
                || day("until").is_some_and(|until| today > until)
                || day("below_version").is_some_and(|below| !older(version, below))
            {
                return None;
            }
            Some(Notice {
                id: id.to_owned(),
                title: said(&notice["title"], language, 80)?,
                text: said(&notice["text"], language, 700)?,
                link: link(notice, language),
            })
        })
        .take(3)
        .collect()
}

/// `value`'s text in `language` ("pt-BR", then "pt"), else in English. Control characters other
/// than line breaks go.
fn said(value: &Value, language: &str, most: usize) -> Option<String> {
    let short = language.split(['-', '_']).next().unwrap_or_default();
    let text = [language, short, "en"]
        .iter()
        .find_map(|key| value[*key].as_str())
        .or_else(|| value.as_str())?;
    let text: String = text
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .take(most)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn link(notice: &Value, language: &str) -> Option<(String, String, String)> {
    let address = said(&notice["url"], language, 500)?;
    let parsed = url::Url::parse(&address).ok()?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?.to_owned();
    let label = said(&notice["button"], language, 24)?;
    Some((label, parsed.into(), host))
}

/// Whether `version` ("0.9.3", "0.9.3-preview") is older than `other`, by its numbers. A version
/// that can't be read is not.
fn older(version: &str, other: &str) -> bool {
    let numbers = |v: &str| -> Option<Vec<u32>> {
        let mut read = v
            .split(['-', '+', ' '])
            .next()?
            .split('.')
            .map(|n| n.parse().ok())
            .collect::<Option<Vec<u32>>>()?;
        read.resize(4, 0);
        Some(read)
    };
    matches!((numbers(version), numbers(other)), (Some(a), Some(b)) if a < b)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{"notices":[
        {"id":"a","title":{"en":"Hi","pt":"Oi"},"text":{"en":"One\ntwo","pt":"Um\ndois"},
         "button":{"en":"Read","pt":"Ler"},"url":{"en":"https://example.org/","pt":"https://example.org/pt/"}},
        {"id":"late","from":"2027-02-01","title":{"en":"L"},"text":{"en":"L"}},
        {"id":"over","until":"2026-12-01","title":{"en":"O"},"text":{"en":"O"}},
        {"id":"old","below_version":"0.9.4","title":{"en":"U"},"text":{"en":"U"},
         "button":{"en":"Go"},"url":{"en":"http://example.org/"}},
        {"id":"bad id","title":{"en":"B"},"text":{"en":"B"}},
        {"id":"no-text","title":{"en":"N"}}
    ]}"#;

    fn ids(read: &str, version: &str, today: &str) -> Vec<String> {
        choose(FILE, read, "en", version, today)
            .into_iter()
            .map(|n| n.id)
            .collect()
    }

    #[test]
    fn a_notice_shows_in_its_days_to_its_versions_until_read() {
        assert_eq!(ids("", "0.9.3", "2026-12-31"), ["a", "old"]);
        assert_eq!(ids("a\n", "0.9.3-preview", "2026-12-31"), ["old"]);
        assert_eq!(ids("a\nold\n", "0.9.3", "2026-12-31"), [""; 0]);
        assert_eq!(ids("", "0.9.10", "2026-12-31"), ["a"]);
        assert_eq!(ids("", "?", "2027-02-01"), ["a", "late"]);
    }

    #[test]
    fn the_phones_language_then_english() {
        let title = |language| {
            choose(FILE, "", language, "0.9.3", "2026-12-31")[0]
                .title
                .clone()
        };
        assert_eq!(title("pt-BR"), "Oi");
        assert_eq!(title("ru-RU"), "Hi");
        let notice = &choose(FILE, "", "pt-BR", "0.9.3", "2026-12-31")[0];
        assert_eq!(notice.text, "Um\ndois");
        assert_eq!(
            notice.link,
            Some((
                "Ler".into(),
                "https://example.org/pt/".into(),
                "example.org".into()
            ))
        );
    }

    #[test]
    fn only_https_links_and_only_a_notices_file() {
        assert_eq!(choose(FILE, "a", "en", "0.9.3", "2026-12-31")[0].link, None);
        for file in ["", "<html>", "[]", "{}", r#"{"notices":3}"#] {
            assert!(choose(file, "", "en", "0.9.3", "2026-12-31").is_empty());
        }
    }

    #[test]
    fn a_read_notice_stays_read() {
        let dir = std::env::temp_dir().join(format!("starling-notices-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            kept(&dir),
            r#"{"notices":[{"id":"x","title":"T","text":"B"}]}"#,
        )
        .unwrap();
        assert_eq!(unread(&dir, "en", "0.9.3").len(), 1);
        mark_read(&dir, "x");
        assert!(unread(&dir, "en", "0.9.3").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
