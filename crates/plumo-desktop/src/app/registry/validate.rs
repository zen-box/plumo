//! The core formats are deliberately permissive for local use. Registry packages
//! use a narrower schema and only normalized declarations are published.
use super::{Metadata, github};
use plumo_core::{
    plugin::{BuiltinScriptEngine, PluginManifest, ScriptEngine},
    theme::{ThemeFile, builtin_themes},
};
use serde_json::Value;

fn text(s: &str, limit: usize) -> bool {
    !s.trim().is_empty()
        && s.len() <= limit
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !matches!(s, "con" | "prn" | "aux" | "nul")
        && !(s.len() == 4
            && (s.starts_with("com") || s.starts_with("lpt"))
            && s.as_bytes()[3].is_ascii_digit())
}

pub(super) fn metadata(m: &Metadata) -> Result<(), String> {
    let permissions = match m.kind.as_str() {
        "plugin" => m.permissions == ["notes:read"],
        "theme" => m.permissions.is_empty() && !builtin_themes().iter().any(|t| t.id == m.id),
        _ => false,
    };
    if !id(&m.id)
        || !text(&m.name, 120)
        || !text(&m.author, 120)
        || !text(&m.description, 600)
        || !m
            .github
            .strip_prefix("https://github.com/")
            .is_some_and(github::account)
        || m.version.split('.').count() != 3
        || !m
            .version
            .split('.')
            .all(|s| (1..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        || !matches!(
            m.preview.as_str(),
            "preview.svg" | "preview.png" | "preview.jpg" | "preview.webp"
        )
        || !permissions
    {
        return Err("Invalid extension metadata, ID or permissions".into());
    }
    Ok(())
}

fn keys(v: &Value, allowed: &[&str]) -> bool {
    v.as_object().is_some_and(|map| {
        map.keys()
            .all(|k| allowed.contains(&k.as_str()) && !v[k].is_null())
    })
}

fn matches_meta(v: &Value, m: &Metadata) -> bool {
    v["id"] == m.id && v["name"] == m.name && v["author"] == m.author && v["version"] == m.version
}

fn number(v: &Value, low: f64, high: f64) -> bool {
    v.as_f64().is_some_and(|n| (low..=high).contains(&n))
}

pub(super) fn theme(m: &Metadata, raw: &[u8]) -> Result<Vec<u8>, String> {
    let bad = "Invalid theme.json";
    let t: ThemeFile = serde_json::from_slice(raw).map_err(|_| bad)?;
    let v: Value = serde_json::from_slice(raw).map_err(|_| bad)?;
    if !matches_meta(&v, m)
        || v["schemaVersion"] != 1
        || v.get("appearance").is_none()
        || !keys(
            &v,
            &[
                "schemaVersion",
                "id",
                "name",
                "version",
                "author",
                "appearance",
                "base",
                "colors",
                "typography",
                "radius",
            ],
        )
        || t.base.as_ref().is_some_and(|b| {
            !builtin_themes()
                .iter()
                .any(|base| base.id == *b && base.appearance == t.appearance)
        })
        || !keys(
            &v["colors"],
            &[
                "background",
                "foreground",
                "muted",
                "border",
                "accent",
                "accentForeground",
                "sidebar",
                "selection",
                "danger",
                "warning",
                "success",
                "info",
            ],
        )
        || !v["colors"].as_object().is_some_and(|colors| {
            !colors.is_empty()
                && colors.values().all(|c| {
                    c.as_str()
                        .and_then(|s| s.strip_prefix('#'))
                        .is_some_and(|s| {
                            matches!(s.len(), 6 | 8) && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                })
        })
    {
        return Err(bad.into());
    }
    if let Some(fonts) = v.get("typography")
        && (!keys(fonts, &["ui", "text", "mono", "size", "lineHeight"])
            || fonts.get("size").is_some_and(|n| !number(n, 12., 24.))
            || fonts.get("lineHeight").is_some_and(|n| !number(n, 1., 3.))
            || [&t.typography.ui, &t.typography.text, &t.typography.mono]
                .iter()
                .any(|list| list.len() > 8 || list.iter().any(|f| !text(f, 80))))
    {
        return Err(bad.into());
    }
    if let Some(r) = v.get("radius")
        && (!keys(r, &["small", "medium", "large"])
            || !r
                .as_object()
                .is_some_and(|map| map.values().all(|n| number(n, 0., 64.))))
    {
        return Err(bad.into());
    }
    serde_json::to_vec(&v).map_err(|_| bad.into())
}

pub(super) fn plugin(
    m: &Metadata,
    raw: &[u8],
    source: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let bad = "Invalid manifest.json";
    let manifest: PluginManifest = serde_json::from_slice(raw).map_err(|_| bad)?;
    let v: Value = serde_json::from_slice(raw).map_err(|_| bad)?;
    let c = &manifest.contributes;
    let contributions = &v["contributes"];
    if !matches_meta(&v, m)
        || v["description"] != m.description
        || v["apiVersion"] != 1
        || v["main"] != "main.js"
        || !keys(
            &v,
            &[
                "id",
                "name",
                "version",
                "author",
                "description",
                "apiVersion",
                "main",
                "platforms",
                "permissions",
                "contributes",
            ],
        )
        || manifest.permissions != m.permissions
        || !manifest.platforms.iter().any(|s| s == "desktop")
        || !manifest
            .platforms
            .iter()
            .all(|s| matches!(s.as_str(), "desktop" | "ios" | "android"))
        || !keys(contributions, &["statusBar", "settings", "views"])
        || c.settings
            .iter()
            .any(|(k, v)| k != "goal" || !v.as_u64().is_some_and(|n| (1..=10000000).contains(&n)))
        || (!c.status_bar && c.views.is_empty())
        || c.views.len() > 1
        || c.views.iter().any(|view| {
            !id(&view.id)
                || !text(&view.title, 120)
                || view.location != "sidebar"
                || !keys(&contributions["views"][0], &["id", "title", "location"])
        })
    {
        return Err(bad.into());
    }
    let bad = "Only declarative Plumo UI is allowed in main.js";
    let mut rest = std::str::from_utf8(source).map_err(|_| bad)?.trim();
    let mut script = String::new();
    let mut count = 0;
    for (enabled, prefix) in [
        (c.status_bar, "plumo.statusBar("),
        (!c.views.is_empty(), "plumo.panel("),
    ] {
        if !enabled {
            continue;
        }
        let body = rest.strip_prefix(prefix).ok_or(bad)?;
        let mut stream = serde_json::Deserializer::from_str(body).into_iter::<Value>();
        let node = stream.next().ok_or(bad)?.map_err(|_| bad)?;
        if !valid_node(&node, 0, &mut count) {
            return Err(bad.into());
        }
        rest = body[stream.byte_offset()..]
            .trim_start()
            .strip_prefix(");")
            .ok_or(bad)?
            .trim_start();
        script.push_str(&format!("{prefix}{node});\n"));
    }
    if !rest.is_empty() || script.len() > super::LIMIT {
        return Err(bad.into());
    }
    // Check the exact bytes that the installed host will evaluate, including interpolation.
    let ctx = Default::default();
    let status = BuiltinScriptEngine
        .eval_status_bar(&script, &ctx, &c.settings)
        .map_err(|_| bad)?;
    let panel = BuiltinScriptEngine
        .eval_panel(&script, &ctx, &c.settings)
        .map_err(|_| bad)?;
    if status.is_some() != c.status_bar || panel.is_some() == c.views.is_empty() {
        return Err(bad.into());
    }
    Ok((
        serde_json::to_vec(&v).map_err(|_| bad)?,
        script.into_bytes(),
    ))
}

fn valid_node(v: &Value, depth: usize, count: &mut usize) -> bool {
    *count += 1;
    if depth > 8 || *count > 64 {
        return false;
    }
    let label = |k: &str| {
        v[k].as_str().is_some_and(|s| {
            text(s, 512) && !s.contains("plumo.statusBar(") && !s.contains("plumo.panel(")
        })
    };
    match v["type"].as_str().unwrap_or_default() {
        "text" => {
            keys(v, &["type", "text", "style"])
                && label("text")
                && (v.get("style").is_none()
                    || matches!(v["style"].as_str(), Some("muted" | "bold" | "accent")))
        }
        "badge" => {
            keys(v, &["type", "text", "tone"])
                && label("text")
                && (v.get("tone").is_none()
                    || matches!(
                        v["tone"].as_str(),
                        Some(
                            "success" | "info" | "warning" | "danger" | "default" | "{{goal_tone}}"
                        )
                    ))
        }
        "markdown" => keys(v, &["type", "content"]) && label("content"),
        "divider" => keys(v, &["type"]),
        "progress" => {
            keys(v, &["type", "value", "label"])
                && (number(&v["value"], 0., 1.) || v["value"] == "{{progress}}")
                && (v.get("label").is_none() || label("label"))
        }
        "row" | "column" | "list" => {
            let key = if v["type"] == "list" {
                if !keys(v, &["type", "items"]) {
                    return false;
                }
                "items"
            } else {
                if !keys(v, &["type", "gap", "children"])
                    || v.get("gap").is_some_and(|n| !number(n, 0., 64.))
                {
                    return false;
                }
                "children"
            };
            v[key]
                .as_array()
                .is_some_and(|a| !a.is_empty() && a.iter().all(|n| valid_node(n, depth + 1, count)))
        }
        _ => false,
    }
}
