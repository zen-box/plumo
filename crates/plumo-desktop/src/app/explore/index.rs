//! One in-memory snapshot for the graph and property views. Never follow a link on disk.
use plumo_core::{
    local_vault::read_note_with_key,
    paths::local_path,
    vault::{Note, excerpt, is_markdown},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Weak,
};
use time::{Date, Month};

#[derive(Default)]
pub(super) struct Snapshot {
    pub rows: Vec<Row>,
    pub failed: usize,
}

pub(super) struct Row {
    pub path: PathBuf,
    pub rel: String,
    pub title: String,
    pub preview: String,
    pub props: BTreeMap<String, String>,
    pub date: Option<Date>,
    pub status: String,
    pub incoming: BTreeSet<usize>,
    pub outgoing: BTreeSet<usize>,
    pub tasks: (usize, usize),
    search: String,
}

impl Row {
    pub fn matches(&self, query: &str) -> bool {
        query
            .split_whitespace()
            .all(|term| self.search.contains(term))
    }
}

fn date(value: &str) -> Option<Date> {
    let s = value.split(['T', ' ']).next()?;
    let mut parts = s.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if (y.len(), m.len(), d.len()) != (4, 2, 2) || parts.next().is_some() {
        return None;
    }
    Date::from_calendar_date(
        y.parse().ok()?,
        Month::try_from(m.parse::<u8>().ok()?).ok()?,
        d.parse().ok()?,
    )
    .ok()
}

// Deliberately read only top-level, single-line front matter values. Do not rewrite YAML.
fn properties(text: &str) -> (BTreeMap<String, String>, &str) {
    let mut fields = BTreeMap::new();
    let mut lines = text.trim_start_matches('\u{feff}').split_inclusive('\n');
    if lines.next().is_none_or(|s| s.trim_end() != "---") {
        return (fields, text);
    }
    let mut offset = text.len() - text.trim_start_matches('\u{feff}').len()
        + text
            .trim_start_matches('\u{feff}')
            .split_inclusive('\n')
            .next()
            .unwrap()
            .len();
    for line in lines.take(256) {
        offset += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return (fields, &text[offset..]);
        }
        if line.starts_with(char::is_whitespace) || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim().trim_matches(['\'', '"']);
            if !key.trim().is_empty() && key.len() < 96 && !value.is_empty() && value.len() <= 1024
            {
                fields.insert(key.trim().to_lowercase(), value.to_owned());
            }
        }
    }
    (BTreeMap::new(), text)
}

#[derive(Default)]
struct Links {
    paths: HashMap<PathBuf, usize>,
    aliases: HashMap<PathBuf, Option<usize>>,
}
impl Links {
    fn new(notes: &[Note]) -> Self {
        let mut index = Self::default();
        for (id, n) in notes.iter().enumerate() {
            index.paths.insert(n.path.clone(), id);
            let rel = Path::new(&n.rel).with_extension("");
            for alias in [
                rel.as_path(),
                Path::new(rel.file_name().unwrap_or_default()),
            ] {
                let entry = index.aliases.entry(alias.to_owned()).or_insert(Some(id));
                if *entry != Some(id) {
                    *entry = None;
                }
            }
        }
        index
    }
    fn resolve(&self, part: &str, base: &Path, out: &mut BTreeSet<usize>) {
        for (s, _) in part.split("](").skip(1).filter_map(|s| s.split_once(')')) {
            let link = s
                .split(['#', '?'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['<', '>']);
            if !link.is_empty()
                && !link.contains("://")
                && let Some(id) = self.paths.get(&local_path(base, link))
            {
                out.insert(*id);
            }
        }
        for (s, _) in part.split("[[").skip(1).filter_map(|s| s.split_once("]]")) {
            let name = s.split(['#', '|']).next().unwrap_or("").trim();
            if name.is_empty() {
                continue;
            }
            let mut alias = PathBuf::from(name);
            if is_markdown(&alias) {
                alias.set_extension("");
            }
            if let Some(Some(id)) = self.aliases.get(&alias) {
                out.insert(*id);
            }
        }
    }
}

pub(super) fn collect(
    notes: Vec<Note>,
    mut edits: HashMap<PathBuf, String>,
    key: Option<&[u8; 32]>,
    live: Weak<()>,
) -> Snapshot {
    let mut snap = Snapshot::default();
    let links = Links::new(&notes);
    for (i, n) in notes.into_iter().enumerate() {
        if live.upgrade().is_none() {
            return Snapshot::default();
        }
        let text = edits
            .remove(&n.path)
            .or_else(|| read_note_with_key(&n.path, key).ok())
            .unwrap_or_else(|| {
                snap.failed += 1;
                String::new()
            });
        let (props, body) = properties(&text);
        let date = ["due", "date", "日期", "截止日期"]
            .iter()
            .find_map(|k| props.get(*k).and_then(|v| date(v)));
        let status = ["status", "状态"]
            .iter()
            .find_map(|k| props.get(*k))
            .cloned()
            .unwrap_or_default();
        let mut outgoing = BTreeSet::new();
        let mut tasks = (0, 0);
        let mut fence = None;
        for line in body.lines().map(str::trim) {
            if let Some(marker) = fence {
                if line.starts_with(marker) {
                    fence = None;
                }
                continue;
            }
            fence = ["```", "~~~"]
                .into_iter()
                .find(|marker| line.starts_with(*marker));
            if fence.is_some() {
                continue;
            }
            if let Some(task) = line
                .strip_prefix(['-', '*', '+'])
                .and_then(|s| s.strip_prefix(" ["))
            {
                if task.starts_with("x]") || task.starts_with("X]") {
                    tasks.0 += 1;
                    tasks.1 += 1;
                } else if task.starts_with(" ]") {
                    tasks.1 += 1;
                }
            }
            for part in line.split('`').step_by(2) {
                links.resolve(
                    part,
                    n.path.parent().unwrap_or(Path::new("")),
                    &mut outgoing,
                );
            }
        }
        outgoing.remove(&i);
        let mut search = format!("{}\n{}", n.title, n.rel);
        for (k, v) in &props {
            search.push_str(&format!("\n{k}:{v}"));
        }
        snap.rows.push(Row {
            path: n.path,
            rel: n.rel,
            title: n.title,
            preview: excerpt(body, 120),
            props,
            date,
            status,
            incoming: BTreeSet::new(),
            outgoing,
            tasks,
            search: search.to_lowercase(),
        });
    }
    for i in 0..snap.rows.len() {
        for j in snap.rows[i].outgoing.clone() {
            snap.rows[j].incoming.insert(i);
        }
    }
    snap
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::SystemTime};
    fn note(rel: &str) -> Note {
        Note::new(
            Path::new("vault"),
            Path::new("vault").join(rel),
            "",
            SystemTime::now(),
        )
    }
    #[test]
    fn graph_resolves_paths_aliases_and_excludes_code_and_ambiguous_names() {
        let notes = vec![
            note("d/a.md"),
            note("B 1.markdown"),
            note("d/C.md"),
            note("C.md"),
            note("D.md"),
        ];
        let mut edits: HashMap<_, _> = notes
            .iter()
            .map(|n| (n.path.clone(), String::new()))
            .collect();
        edits.insert(notes[0].path.clone(),"[b](../B%201.markdown#x) [[B 1|alias]] [[C]] [[d/C#x]] [[a]] `[[D]]`\n~~~\n[[D]]\n~~~\n- [x] done\n- [ ] open".into());
        let live = Arc::new(());
        let s = collect(notes, edits, None, Arc::downgrade(&live));
        assert_eq!(s.failed, 0);
        assert_eq!(s.rows[0].outgoing, BTreeSet::from([1, 2]));
        assert_eq!(s.rows[1].incoming, BTreeSet::from([0]));
        assert_eq!(s.rows[0].tasks, (1, 2));
    }
    #[test]
    fn fields_dates_and_filters() {
        let n = note("work.md");
        let edits = HashMap::from([(
            n.path.clone(),
            "\u{feff}---\r\n状态: '进行中'\r\ndue: 2024-02-29\r\ntags: [design, 蓝]\r\n---\r\n正文"
                .to_string(),
        )]);
        let live = Arc::new(());
        let s = collect(vec![n], edits, None, Arc::downgrade(&live));
        assert_eq!(s.rows[0].date.unwrap().day(), 29);
        assert_eq!(s.rows[0].status, "进行中");
        assert!(s.rows[0].matches("work 状态:进行中 design"));
        assert!(!s.rows[0].matches("work draft"));
        assert!(date("2023-02-29").is_none());
        assert!(properties("---\nstatus: draft").0.is_empty());
    }
    #[test]
    fn encrypted_snapshot_refuses_incorrect_key_and_cancels() {
        let root = std::env::temp_dir().join(format!("plumo-explore-{}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("n.md");
        std::fs::write(
            &path,
            plumo_core::local_vault::encrypt_local_bytes(&[1; 32], b"---\nstatus: private\n---\n"),
        )
        .unwrap();
        let notes = || vec![Note::new(&root, path.clone(), "", SystemTime::now())];
        let ticket = Arc::new(());
        let scan = |key| {
            collect(
                notes(),
                HashMap::new(),
                Some(&[key; 32]),
                Arc::downgrade(&ticket),
            )
        };
        assert_eq!(scan(1).rows[0].status, "private");
        assert_eq!(scan(2).failed, 1);
        assert!(
            collect(notes(), HashMap::new(), None, Weak::new())
                .rows
                .is_empty()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
