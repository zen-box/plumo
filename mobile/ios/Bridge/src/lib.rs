//! Only iOS-specific additions to the shared v2 ABI. Same envelope and deallocator.
use base64::{Engine, engine::general_purpose::STANDARD};
use plumo_core::{ai, blocks, local_vault, plugin, theme};
pub use plumo_ffi::*;
use serde_json::{Value, json};
use std::{
    ffi::{CStr, CString, c_char},
    path::Path,
};

fn dispatch(req: Value) -> Result<Value, String> {
    let string = |field: &str| {
        req[field]
            .as_str()
            .ok_or_else(|| format!("missing {field}"))
    };
    let root = || string("root").map(Path::new);
    match string("op")? {
        "blocks" => {
            let text = string("text")?;
            let mut prev = 0;
            let mut line = 1;
            let parts: Vec<_> = blocks::split_blocks(text)
                .into_iter()
                .map(|b| {
                    let gap = &text[prev..b.range.start];
                    line += gap.matches('\n').count();
                    let start = line;
                    line += b.source.matches('\n').count();
                    prev = b.range.end;
                    json!({"prefix":gap, "source":b.source, "line":start})
                })
                .collect();
            Ok(json!({"parts":parts,"tail":&text[prev..]}))
        }
        "plugins" => {
            let hashes =
                serde_json::from_value(req["hashes"].clone()).map_err(|e| e.to_string())?;
            Ok(Value::Array(plugin::scan_plugins(root()?, &hashes).into_iter().map(|p| json!({
                "id":p.manifest.id,"name":p.manifest.name,"version":p.manifest.version,
                "description":p.manifest.description,"permissions":p.manifest.permissions,
                "hash":p.sha256,"enabled":p.enabled,"tampered":p.tampered,"error":p.error
            })).collect()))
        }
        "samplePlugin" | "sampleTheme" => {
            let path = if string("op")? == "samplePlugin" {
                plugin::write_sample_plugin(root()?)
            } else {
                theme::write_sample_theme(root()?)
            };
            path.map(|_| json!(true)).map_err(|e| e.to_string())
        }
        "derive" => {
            let salt = STANDARD
                .decode(string("salt")?)
                .map_err(|e| e.to_string())?
                .try_into()
                .map_err(|_| "invalid salt")?;
            Ok(json!(STANDARD.encode(
                local_vault::derive_local_password_key(string("password")?, &salt)?
            )))
        }
        "prompts" => Ok(json!(ai::default_ai_prompts())),
        "testAI" | "complete" => {
            let cfg = serde_json::from_value(req["config"].clone()).map_err(|e| e.to_string())?;
            if string("op")? == "testAI" {
                return Ok(json!(ai::ai_test_connection(&cfg)?));
            }
            Ok(json!(ai::ai_complete(
                &cfg,
                string("instruction")?,
                string("text")?
            )?))
        }
        _ => Err("unsupported mobile operation".into()),
    }
}

/// # Safety
/// `request` must be a NUL-terminated JSON string or null. Free via `plumo_free_string`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_ios(request: *const c_char) -> *mut c_char {
    let result = std::panic::catch_unwind(|| {
        if request.is_null() {
            return Err("null request".to_owned());
        }
        let bytes = unsafe { CStr::from_ptr(request) }.to_bytes();
        dispatch(serde_json::from_slice(bytes).map_err(|e| e.to_string())?)
    })
    .unwrap_or_else(|_| Err("mobile bridge failed".into()));
    let envelope = match result {
        Ok(data) => json!({"ok":true,"data":data}),
        Err(error) => json!({"ok":false,"error":error}),
    };
    CString::new(envelope.to_string()).unwrap().into_raw()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_separators() {
        for text in ["", "  \n", "\n# 中文\r\n\r\n🐦\r\n\r\n```\nfoo\n\n```\n"] {
            let doc = dispatch(json!({"op":"blocks","text":text})).unwrap();
            let mut out = String::new();
            for part in doc["parts"].as_array().unwrap() {
                out.push_str(part["prefix"].as_str().unwrap());
                assert_eq!(part["line"], out.matches('\n').count() + 1);
                out.push_str(part["source"].as_str().unwrap());
            }
            out.push_str(doc["tail"].as_str().unwrap());
            assert_eq!(out, text);
        }
    }
    #[test]
    fn abi_compatible() {
        unsafe {
            for (ptr, success) in [
                (plumo_core_version(), true),
                (plumo_ios(std::ptr::null()), false),
                (plumo_ios(c"{\"op\":\"prompts\"}".as_ptr()), true),
            ] {
                let v: Value = serde_json::from_slice(CStr::from_ptr(ptr).to_bytes()).unwrap();
                plumo_free_string(ptr);
                assert_eq!(v["ok"], success);
            }
        }
    }
}
