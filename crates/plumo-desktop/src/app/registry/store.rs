use super::LIMIT;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::Path,
};

fn inspect(path: &Path) -> io::Result<Option<Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    if meta.is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(Some(meta))
}

fn check_dir(dir: &Path) -> io::Result<()> {
    if !inspect(dir)?.is_some_and(|m| m.is_dir()) || dir.canonicalize()? != dir {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

// Both loaders key by the embedded ID. Detect aliases without opening entry scripts.
fn check_free(dir: &Path, id: &str, plugin: bool) -> io::Result<()> {
    let target = if plugin {
        id.to_owned()
    } else {
        format!("{id}.json")
    };
    for (i, item) in fs::read_dir(dir)?.enumerate() {
        if i >= 256 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let path = item?.path();
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(&target))
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let definition = if plugin {
            if !inspect(&path)?.is_some_and(|m| m.is_dir()) {
                continue;
            }
            check_dir(&path)?;
            path.join("manifest.json")
        } else if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("json"))
        {
            path
        } else {
            continue;
        };
        let Some(meta) = inspect(&definition)? else {
            continue;
        };
        if !meta.is_file() || meta.len() > LIMIT as u64 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut data = Vec::new();
        File::open(definition)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data)
            && v["id"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(id))
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
    }
    Ok(())
}

fn write_new(dir: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    check_dir(dir)?;
    let mut file = File::create_new(dir.join(name))?;
    file.write_all(data)?;
    file.sync_all()
}

pub(super) fn publish(
    root: &Path,
    id: &str,
    definition: &[u8],
    script: Option<&[u8]>,
) -> io::Result<()> {
    if !inspect(root)?.is_some_and(|m| m.is_dir()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut dir = root.canonicalize()?;
    for name in [
        ".plumo",
        if script.is_some() {
            "plugins"
        } else {
            "themes"
        },
    ] {
        dir.push(name);
        if inspect(&dir)?.is_none() {
            fs::create_dir(&dir)?;
        }
        check_dir(&dir)?;
    }
    check_free(&dir, id, script.is_some())?;
    check_dir(&dir)?;
    if let Some(script) = script {
        dir.push(id);
        fs::create_dir(&dir)?;
        write_new(&dir, "main.js", script)?;
        // Publish the manifest last. Never remove a potentially repopulated directory on error.
        write_new(&dir, "manifest.json", definition)
    } else {
        write_new(&dir, &format!("{id}.json"), definition)
    }
}
