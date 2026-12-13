use super::Fetch;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, io::Read, time::Duration};

pub(super) fn client() -> impl Fn(&str, usize) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .https_only(true)
        .redirects(0)
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .user_agent("Plumo-Desktop")
        .build();
    move |url, limit| {
        if !url.starts_with("https://api.github.com/repos/")
            && !url.starts_with("https://raw.githubusercontent.com/")
        {
            return Err("Unexpected registry host".into());
        }
        let response = agent.get(url).call().map_err(|e| match e {
            ureq::Error::Status(status, _) => format!("GitHub HTTP {status}"),
            _ => "GitHub connection failed".into(),
        })?;
        if response.status() != 200 {
            return Err("Unexpected GitHub response".into());
        }
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "GitHub download failed")?;
        if bytes.len() > limit {
            return Err("GitHub response too large".into());
        }
        Ok(bytes)
    }
}

pub(super) fn account(s: &str) -> bool {
    (1..=39).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn segment(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && !s.starts_with('.')
        && !s.ends_with('.')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[derive(Deserialize)]
struct Tree {
    truncated: bool,
    tree: Vec<File>,
}
#[derive(Deserialize)]
pub(super) struct File {
    path: String,
    mode: String,
    size: Option<usize>,
}

pub(super) struct Snapshot {
    pub repo: String,
    pub commit: String,
    pub path: String,
    pub official_theme: Option<bool>,
    pub files: HashMap<String, File>,
}

impl Snapshot {
    pub fn require(&self, path: &str, max: usize) -> Result<(), String> {
        if self
            .files
            .get(path)
            .is_some_and(|f| f.mode == "100644" && f.size.is_some_and(|n| (1..=max).contains(&n)))
        {
            Ok(())
        } else {
            Err(format!("Missing, unsafe or oversized file: {path}"))
        }
    }
    pub fn url(&self, path: &str) -> String {
        format!(
            "https://raw.githubusercontent.com/{}/{}/{path}",
            self.repo, self.commit
        )
    }
}

pub(super) fn snapshot(url: &str, fetch: &Fetch) -> Result<Snapshot, String> {
    let bad = "Expected https://github.com/owner/repo[/tree/branch/path]";
    let suffix = url.trim().strip_prefix("https://github.com/").ok_or(bad)?;
    if suffix.len() > 512 {
        return Err(bad.into());
    }
    let parts: Vec<_> = suffix
        .strip_suffix('/')
        .unwrap_or(suffix)
        .split('/')
        .collect();
    let [owner, name, rest @ ..] = parts.as_slice() else {
        return Err(bad.into());
    };
    let name = name.strip_suffix(".git").unwrap_or(name);
    if !account(owner) || !segment(name) || !rest.iter().all(|s| segment(s)) {
        return Err(bad.into());
    }
    let repo = format!("{owner}/{name}");
    let official = match repo.to_ascii_lowercase().as_str() {
        "zen-box/plumo_plugins" => Some(false),
        "zen-box/plumo_themes" => Some(true),
        _ => None,
    };
    let api = format!("https://api.github.com/repos/{repo}");
    let json = |url: &str| -> Result<Value, String> {
        serde_json::from_slice(&fetch(url, 256 * 1024)?)
            .map_err(|_| "Invalid GitHub response".into())
    };
    let (branch, path) = match rest {
        [] if official.is_some() => ("main".into(), String::new()),
        [] => (
            json(&api)?["default_branch"]
                .as_str()
                .ok_or(bad)?
                .to_owned(),
            String::new(),
        ),
        ["tree", branch, path @ ..] => (branch.to_string(), path.join("/")),
        _ => return Err(bad.into()),
    };
    if !segment(&branch) {
        return Err(bad.into());
    }
    // Resolve a branch explicitly, so a tag of the same name cannot substitute for main.
    let info = json(&format!("{api}/branches/{branch}"))?;
    let sha = |v: &Value| {
        v.as_str()
            .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned)
            .ok_or("Invalid GitHub SHA")
    };
    let commit = sha(&info["commit"]["sha"])?;
    let tree = sha(&info["commit"]["commit"]["tree"]["sha"])?;
    let data = fetch(
        &format!("{api}/git/trees/{tree}?recursive=1"),
        2 * 1024 * 1024,
    )?;
    let tree: Tree = serde_json::from_slice(&data).map_err(|_| "Invalid Git tree")?;
    if tree.truncated {
        return Err("Git tree too large".into());
    }
    let files = tree.tree.into_iter().map(|f| (f.path.clone(), f)).collect();
    Ok(Snapshot {
        repo,
        commit,
        path,
        files,
        official_theme: official.filter(|_| branch == "main"),
    })
}
