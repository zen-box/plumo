//! Search snapshots live only for the lifetime of a user-initiated query.
use super::{PaletteMode, SearchHit, Workspace};
use gpui::{Context, Window};
use plumo_core::{
    local_vault::{LocalSecurityMode, read_note_with_key},
    paths::local_path,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

struct Source {
    path: PathBuf,
    title: String,
    rel: String,
    edited: Option<String>,
}

impl Workspace {
    pub(crate) fn library_search(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette_mode(PaletteMode::Search, window, cx);
        self.palette.input.update(cx, |input, cx| {
            input.set_value(query.to_owned(), window, cx)
        });
        self.recompute_fulltext_hits(window, cx);
    }

    pub(super) fn recompute_fulltext_hits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette.hits.clear();
        self.library_view.search = None;
        let query = self.palette.input.read(cx).value().trim().to_lowercase();
        if query.is_empty()
            || self.locked_screen
            || (self.app_state.local_security_mode != LocalSecurityMode::Plaintext
                && self.local_unlock_key.is_none())
        {
            return;
        }
        let ticket = Arc::new(());
        let pending = Arc::downgrade(&ticket);
        self.library_view.search = Some(ticket);
        let root = self.vault.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            if pending.upgrade().is_none() {
                return;
            }
            let Ok(Some((notes, active, key))) = this.update_in(cx, |this, _, cx| {
                if this.locked_screen || this.vault.root != root {
                    return None;
                }
                let active = this
                    .active
                    .and_then(|ix| this.docs.get(ix))
                    .map(|doc| doc.path.clone());
                let mut edits: BTreeMap<_, _> = this
                    .docs
                    .iter()
                    .filter(|doc| doc.dirty)
                    .map(|doc| (&doc.path, doc.editor.read(cx).value().to_string()))
                    .collect();
                let notes = this
                    .vault
                    .notes
                    .iter()
                    .map(|note| Source {
                        path: note.path.clone(),
                        title: note.title.clone(),
                        rel: note.rel.clone(),
                        edited: edits.remove(&note.path),
                    })
                    .collect::<Vec<_>>();
                Some((notes, active, this.local_unlock_key))
            }) else {
                return;
            };
            let worker = pending.clone();
            let hits = cx
                .background_executor()
                .spawn(async move { scan(notes, &query, active.as_deref(), key.as_ref(), worker) })
                .await;
            if pending.upgrade().is_none() {
                return;
            }
            this.update_in(cx, |this, _, cx| {
                this.library_view.search = None;
                if !this.locked_screen
                    && this.vault.root == root
                    && this.local_unlock_key == key
                    && this.palette.mode == Some(PaletteMode::Search)
                {
                    this.palette.hits = hits;
                    this.palette.selected = 0;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn scan(
    notes: Vec<Source>,
    query: &str,
    active: Option<&Path>,
    key: Option<&[u8; 32]>,
    pending: Weak<()>,
) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    let mut counts = BTreeMap::<String, usize>::new();
    let browse = query.strip_prefix("tags:");
    let links = query == "links:";
    let mut terms = Vec::new();
    let mut tags = Vec::new();
    let mut titles = Vec::new();
    let mut paths = Vec::new();
    for term in query.split_whitespace() {
        if let Some(s) = term.strip_prefix("title:") {
            titles.push(s);
        } else if let Some(s) = term.strip_prefix("path:") {
            paths.push(s);
        } else if let Some(s) = term.strip_prefix("tag:").or_else(|| term.strip_prefix('#')) {
            tags.push(s);
        } else if !links && browse.is_none() {
            terms.push(term);
        }
    }
    for note in notes {
        if pending.upgrade().is_none() || hits.len() >= 60 {
            break;
        }
        if !titles
            .iter()
            .all(|s| note.title.to_lowercase().contains(*s))
            || !paths.iter().all(|s| note.rel.to_lowercase().contains(*s))
        {
            continue;
        }
        if links && (active.is_none() || active == Some(note.path.as_path())) {
            continue;
        }
        if terms.is_empty() && tags.is_empty() && !links && browse.is_none() {
            hits.push(SearchHit {
                path: note.path,
                title: note.title,
                line: 0,
                snippet: note.rel,
            });
            continue;
        }
        let text = match note.edited {
            Some(text) => text,
            None => match read_note_with_key(&note.path, key) {
                Ok(text) => text,
                Err(_) => continue,
            },
        };
        let mut found = BTreeSet::new();
        let mut fence = None;
        let mut tag_line = None;
        let mut matched = Vec::new();
        for (line, raw) in text.lines().enumerate() {
            let trimmed = raw.trim();
            if !terms.is_empty() {
                let lower = raw.to_lowercase();
                if terms.iter().all(|term| lower.contains(*term)) && matched.len() < 60 {
                    matched.push((line, trimmed));
                }
            }
            if !links && tags.is_empty() && browse.is_none() {
                continue;
            }
            if let Some(marker) = fence {
                if trimmed.starts_with(marker) {
                    fence = None;
                }
                continue;
            }
            fence = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(*m));
            if fence.is_some() {
                continue;
            }
            let mut link = false;
            for part in raw.split('`').step_by(2) {
                if links {
                    link |= active.is_some_and(|target| points_to(part, &note.path, target));
                } else {
                    for tag in inline_tags(part) {
                        if tags.contains(&tag.as_str()) {
                            tag_line.get_or_insert((line, trimmed));
                        }
                        found.insert(tag);
                    }
                }
            }
            if link {
                matched.push((line, trimmed));
                break;
            }
        }
        if let Some(filter) = browse {
            for tag in found.into_iter().filter(|tag| tag.contains(filter)) {
                *counts.entry(tag).or_default() += 1;
            }
            continue;
        }
        if !tags.iter().all(|tag| found.contains(*tag)) {
            continue;
        }
        if terms.is_empty() {
            matched.extend(tag_line);
        }
        for (line, raw) in matched.into_iter().take(60 - hits.len()) {
            let lower = raw.to_lowercase();
            let offset = terms
                .first()
                .and_then(|term| lower.find(*term))
                .map(|n| lower[..n].chars().count().saturating_sub(25))
                .unwrap_or_default();
            hits.push(SearchHit {
                path: note.path.clone(),
                title: format!("{} · {}", note.title, note.rel),
                line,
                snippet: raw.chars().skip(offset).take(100).collect(),
            });
        }
    }
    if browse.is_some() {
        let mut counts: Vec<_> = counts.into_iter().collect();
        counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        hits.extend(counts.into_iter().take(60).map(|(tag, count)| SearchHit {
            path: PathBuf::new(),
            title: format!("#{tag}"),
            snippet: String::new(),
            line: count,
        }));
    }
    hits
}

fn inline_tags(line: &str) -> impl Iterator<Item = String> + '_ {
    line.match_indices('#').filter_map(move |(i, _)| {
        if line[..i]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace() && !"([（，,".contains(c))
        {
            return None;
        }
        let tag = line[i + 1..]
            .split(|c: char| !c.is_alphanumeric() && !"-_/".contains(c))
            .next()?;
        tag.chars()
            .any(char::is_alphanumeric)
            .then(|| tag.to_lowercase())
    })
}

fn points_to(line: &str, source: &Path, target: &Path) -> bool {
    let base = source.parent().unwrap_or(Path::new(""));
    let wiki = line
        .split("[[")
        .skip(1)
        .filter_map(|s| s.split_once("]]"))
        .any(|(s, _)| {
            let name = s.split(['#', '|']).next().unwrap_or_default().trim();
            let name = name.strip_suffix(".md").unwrap_or(name);
            !name.is_empty() && target.with_extension("").ends_with(name)
        });
    wiki || line
        .split("](")
        .skip(1)
        .filter_map(|s| s.split_once(')'))
        .any(|(s, _)| {
            let link = s
                .split(['#', '?'])
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches(['<', '>']);
            !link.is_empty() && !link.contains("://") && local_path(base, link) == target
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(q: &str) -> Vec<SearchHit> {
        let ticket = Arc::new(());
        let source = Source {
            path: "vault/test.md".into(),
            rel: "test.md".into(),
            title: "Report".into(),
            edited: Some(
                "# H1\n#工作 #work #work\n```\n#hidden\n```\n正文 项目 Alpha\n[[Target|go]]".into(),
            ),
        };
        scan(
            vec![source],
            q,
            Some(Path::new("vault/Target.md")),
            None,
            Arc::downgrade(&ticket),
        )
    }
    #[test]
    fn counts_tags_once_and_ignores_code() {
        let hits = run("tags:");
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|hit| hit.line == 1));
        assert!(run("tag:wor").is_empty());
        assert_eq!(run("#工作")[0].line, 1);
    }
    #[test]
    fn combined_filters_and_unicode() {
        assert_eq!(run("title:report path:test tag:work alpha 项目")[0].line, 5);
        assert!(run("path:other alpha").is_empty());
    }
    #[test]
    fn links_resolve_relative_to_source() {
        assert_eq!(run("links:")[0].line, 6);
        assert!(points_to(
            "[go](../a%20b.md#part)",
            Path::new("vault/sub/n.md"),
            Path::new("vault/a b.md")
        ));
        assert!(!points_to(
            "[go](a.md)",
            Path::new("vault/sub/n.md"),
            Path::new("vault/a.md")
        ));
    }
}
