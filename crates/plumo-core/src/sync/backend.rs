//! Storage backends behind the four-operation [`StorageBackend`] trait:
//! a local folder, WebDAV, S3-compatible object storage and GitHub.
//!
//! Every backend lists recursively, returns files only (never directories)
//! and validates keys, so a hostile listing cannot make the engine read,
//! write or delete outside the backend root.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    sync::Mutex,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::util::{
    civil_from_days, days_from_civil, now_secs, safe_segment, system_time_ms, write_atomic,
};
use crate::{crypto::hex_encode, net};

/// Upper bound for one downloaded object (objects are at most ~9 MiB; plain
/// mode files can be larger).
const MAX_BODY: u64 = 4 << 30;

/// One stored object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObjectMeta {
    /// `/`-separated key relative to the backend root.
    pub key: String,
    pub size: u64,
    /// ETag (or Git blob sha) when the backend reports one.
    pub etag: Option<String>,
    /// Last modification time in Unix milliseconds, when known.
    pub modified_ms: Option<u64>,
}

impl ObjectMeta {
    /// A change fingerprint: the ETag, else size plus modification time.
    pub fn fingerprint(&self) -> Option<String> {
        match (&self.etag, self.modified_ms) {
            (Some(etag), _) => Some(etag.clone()),
            (None, Some(ms)) => Some(format!("{}:{ms}", self.size)),
            (None, None) => None,
        }
    }
}

/// The storage interface the sync engine needs (spec §6.5).
pub trait StorageBackend: Send + Sync {
    /// Every object under the directory `prefix` ("" = all), recursively,
    /// files only.
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>, String>;
    /// An object or a byte range of it; `Ok(None)` when it does not exist.
    fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Option<Vec<u8>>, String>;
    /// Creates or replaces an object.
    fn put(&self, key: &str, data: &[u8]) -> Result<(), String>;
    /// Deletes an object; deleting a missing object succeeds.
    fn delete(&self, key: &str) -> Result<(), String>;
    /// Whether a ranged `get` transfers only that range. When it does not,
    /// callers fetch a pack once and slice it themselves.
    fn supports_range(&self) -> bool {
        true
    }
    /// The local directory this backend writes into, if any.
    fn local_root(&self) -> Option<&Path> {
        None
    }
}

/// Rejects keys that could escape the backend root or that some backends
/// cannot store.
pub fn check_key(key: &str, allow_empty: bool) -> Result<(), String> {
    if key.is_empty() {
        return if allow_empty {
            Ok(())
        } else {
            Err("对象键为空".into())
        };
    }
    if key.len() > 1024 || !key.split('/').all(safe_segment) {
        return Err(format!("非法的对象键：{key}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Configuration

/// Serializable backend settings (stored in `state.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SyncBackendConfig {
    #[default]
    None,
    LocalFolder {
        path: PathBuf,
    },
    WebDav {
        url: String,
        username: String,
        password: String,
    },
    S3 {
        endpoint: String,
        region: String,
        bucket: String,
        prefix: String,
        access_key: String,
        secret_key: String,
    },
    GitHub {
        owner: String,
        repo: String,
        branch: String,
        token: String,
    },
}

impl SyncBackendConfig {
    pub fn build(&self) -> Result<Box<dyn StorageBackend>, String> {
        match self {
            Self::None => Err("未配置同步后端".into()),
            Self::LocalFolder { path } => Ok(Box::new(LocalFolderBackend::new(path.clone())?)),
            Self::WebDav {
                url,
                username,
                password,
            } => Ok(Box::new(WebDavBackend::new(url, username, password)?)),
            Self::S3 {
                endpoint,
                region,
                bucket,
                prefix,
                access_key,
                secret_key,
            } => Ok(Box::new(S3Backend::new(
                endpoint, region, bucket, prefix, access_key, secret_key,
            )?)),
            Self::GitHub {
                owner,
                repo,
                branch,
                token,
            } => Ok(Box::new(GitHubBackend::new(owner, repo, branch, token)?)),
        }
    }

    /// Identifies the storage location without credentials, so the engine
    /// notices when the user points sync somewhere else.
    pub fn location_id(&self) -> String {
        match self {
            Self::None => "none".into(),
            Self::LocalFolder { path } => format!("local:{}", path.display()),
            Self::WebDav { url, username, .. } => {
                format!("webdav:{username}@{}", url.trim().trim_end_matches('/'))
            }
            Self::S3 {
                endpoint,
                bucket,
                prefix,
                ..
            } => format!(
                "s3:{}/{}/{}",
                endpoint.trim().trim_end_matches('/'),
                bucket.trim(),
                prefix.trim().trim_matches('/')
            ),
            Self::GitHub {
                owner,
                repo,
                branch,
                ..
            } => format!("github:{}/{}#{}", owner.trim(), repo.trim(), branch.trim()),
        }
    }
}

// ---------------------------------------------------------------------------
// 1. Local folder (also covers OneDrive / iCloud Drive / Syncthing folders)

pub struct LocalFolderBackend {
    root: PathBuf,
}

impl LocalFolderBackend {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        if root.as_os_str().is_empty() {
            return Err("同步目录为空".into());
        }
        fs::create_dir_all(&root).map_err(|e| format!("无法创建同步目录：{e}"))?;
        Ok(Self { root })
    }

    fn path_for(&self, key: &str, allow_empty: bool) -> Result<PathBuf, String> {
        check_key(key, allow_empty)?;
        let mut path = self.root.clone();
        path.extend(key.split('/').filter(|s| !s.is_empty()));
        Ok(path)
    }
}

impl StorageBackend for LocalFolderBackend {
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>, String> {
        let base = self.path_for(prefix.trim_matches('/'), true)?;
        let mut out = Vec::new();
        match fs::symlink_metadata(&base) {
            Ok(meta) if meta.is_dir() => walk_local(&self.root, &base, &mut out)?,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("读取同步目录失败：{e}")),
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Option<Vec<u8>>, String> {
        let path = self.path_for(key, false)?;
        let mut file = match fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("读取失败 {key}：{e}")),
        };
        let mut buf = Vec::new();
        let res = match range {
            Some(r) => file.seek(SeekFrom::Start(r.start)).and_then(|_| {
                file.take(r.end.saturating_sub(r.start))
                    .read_to_end(&mut buf)
            }),
            None => file.read_to_end(&mut buf),
        };
        res.map_err(|e| format!("读取失败 {key}：{e}"))?;
        Ok(Some(buf))
    }

    fn put(&self, key: &str, data: &[u8]) -> Result<(), String> {
        let path = self.path_for(key, false)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        write_atomic(&path, data).map_err(|e| format!("写入失败 {key}：{e}"))
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        let path = self.path_for(key, false)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("删除失败 {key}：{e}")),
        }
    }

    fn local_root(&self) -> Option<&Path> {
        Some(&self.root)
    }
}

fn walk_local(root: &Path, dir: &Path, out: &mut Vec<ObjectMeta>) -> Result<(), String> {
    let err = |e: io::Error| format!("读取同步目录失败：{e}");
    for entry in fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let kind = entry.file_type().map_err(err)?;
        let path = entry.path();
        if kind.is_dir() {
            walk_local(root, &path, out)?;
            continue;
        }
        // Symlinks and other special files are never followed.
        if !kind.is_file()
            || entry
                .file_name()
                .to_string_lossy()
                .ends_with(".plumo-sync-tmp")
        {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let Some(segs) = rel
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let meta = entry.metadata().map_err(err)?;
        out.push(ObjectMeta {
            key: segs.join("/"),
            size: meta.len(),
            etag: None,
            modified_ms: meta.modified().ok().and_then(system_time_ms),
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. WebDAV (Nutstore / Nextcloud / Synology / ownCloud)

pub struct WebDavBackend {
    base_url: String,
    /// Decoded path of `base_url`, without a trailing slash.
    base_path: String,
    auth: String,
    /// Collections known to exist, so a put does not MKCOL every parent.
    known_dirs: Mutex<HashSet<String>>,
}

struct DavEntry {
    key: String,
    is_dir: bool,
    size: u64,
    etag: Option<String>,
    modified_ms: Option<u64>,
}

impl WebDavBackend {
    pub fn new(url: &str, username: &str, password: &str) -> Result<Self, String> {
        let base_url = url.trim().trim_end_matches('/').to_string();
        if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
            return Err("WebDAV 地址必须以 http:// 或 https:// 开头".into());
        }
        let base_path = percent_decode(url_path(&base_url))
            .trim_end_matches('/')
            .to_string();
        Ok(Self {
            base_url,
            base_path,
            auth: format!("Basic {}", B64.encode(format!("{username}:{password}"))),
            known_dirs: Mutex::new(HashSet::new()),
        })
    }

    fn url_for(&self, key: &str, dir: bool) -> String {
        let mut url = self.base_url.clone();
        for seg in key.split('/').filter(|s| !s.is_empty()) {
            url.push('/');
            url.push_str(&uri_encode(seg, false));
        }
        if dir {
            url.push('/');
        }
        url
    }

    fn request(&self, method: &str, url: &str) -> ureq::Request {
        net::agent()
            .request(method, url)
            .set("Authorization", &self.auth)
    }

    /// Children of the collection `dir` (one level), or `None` if it is missing.
    fn propfind(&self, dir: &str) -> Result<Option<Vec<DavEntry>>, String> {
        const BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/><d:getetag/></d:prop></d:propfind>"#;
        let resp = match self
            .request("PROPFIND", &self.url_for(dir, true))
            .set("Depth", "1")
            .set("Content-Type", "application/xml; charset=utf-8")
            .send_string(BODY)
        {
            Ok(r) => r,
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(e) => return Err(format!("WebDAV 列目录失败：{}", net::describe(&e))),
        };
        let xml = resp
            .into_string()
            .map_err(|e| format!("WebDAV 响应读取失败：{e}"))?;
        Ok(Some(parse_propfind(&xml, &self.base_path)))
    }

    fn mark_dir(&self, key: &str) {
        if let Ok(mut dirs) = self.known_dirs.lock() {
            dirs.insert(key.to_string());
        }
    }

    /// Creates the base collection and every parent of `key`. Failures are
    /// left for the PUT to report: some servers refuse MKCOL on their root.
    fn ensure_parents(&self, key: &str) {
        let segs: Vec<&str> = key.split('/').collect();
        let mut cur = String::new();
        for i in 0..segs.len() {
            if i > 0 {
                if !cur.is_empty() {
                    cur.push('/');
                }
                cur.push_str(segs[i - 1]);
            }
            if self.known_dirs.lock().is_ok_and(|d| d.contains(&cur)) {
                continue;
            }
            // 201 created; 405 already exists.
            if let Ok(_) | Err(ureq::Error::Status(301 | 302 | 405, _)) =
                self.request("MKCOL", &self.url_for(&cur, true)).call()
            {
                self.mark_dir(&cur);
            }
        }
    }

    fn put_once(&self, key: &str, data: &[u8]) -> Result<(), Box<ureq::Error>> {
        self.request("PUT", &self.url_for(key, false))
            .send_bytes(data)
            .map(|_| ())
            .map_err(Box::new)
    }
}

impl StorageBackend for WebDavBackend {
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>, String> {
        let prefix = prefix.trim_matches('/');
        check_key(prefix, true)?;
        let mut out = Vec::new();
        let mut queue = vec![prefix.to_string()];
        let mut seen = HashSet::new();
        while let Some(dir) = queue.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            if seen.len() > 20_000 {
                return Err("WebDAV 目录过多，已中止列举".into());
            }
            let Some(entries) = self.propfind(&dir)? else {
                continue;
            };
            self.mark_dir(&dir);
            let child_prefix = if dir.is_empty() {
                String::new()
            } else {
                format!("{dir}/")
            };
            for e in entries {
                if e.key == dir
                    || !e.key.starts_with(&child_prefix)
                    || check_key(&e.key, false).is_err()
                {
                    continue;
                }
                if e.is_dir {
                    queue.push(e.key);
                } else {
                    out.push(ObjectMeta {
                        key: e.key,
                        size: e.size,
                        etag: e.etag,
                        modified_ms: e.modified_ms,
                    });
                }
            }
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Option<Vec<u8>>, String> {
        check_key(key, false)?;
        let mut req = self.request("GET", &self.url_for(key, false));
        if let Some(r) = &range {
            if r.start >= r.end {
                return Ok(Some(Vec::new()));
            }
            req = req.set("Range", &format!("bytes={}-{}", r.start, r.end - 1));
        }
        match req.call() {
            Ok(resp) => {
                let partial = resp.status() == 206;
                let body = read_body(resp)?;
                Ok(Some(if partial { body } else { slice(body, range) }))
            }
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(ureq::Error::Status(416, _)) => Ok(Some(Vec::new())),
            Err(e) => Err(format!("WebDAV 读取失败 {key}：{}", net::describe(&e))),
        }
    }

    fn put(&self, key: &str, data: &[u8]) -> Result<(), String> {
        check_key(key, false)?;
        self.ensure_parents(key);
        match self.put_once(key, data) {
            Ok(()) => Ok(()),
            // 409: a parent collection vanished since we cached it.
            Err(e) if matches!(*e, ureq::Error::Status(409, _)) => {
                if let Ok(mut dirs) = self.known_dirs.lock() {
                    dirs.clear();
                }
                self.ensure_parents(key);
                self.put_once(key, data)
                    .map_err(|e| format!("WebDAV 写入失败 {key}：{}", net::describe(&e)))
            }
            Err(e) => Err(format!("WebDAV 写入失败 {key}：{}", net::describe(&e))),
        }
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        // Only file keys reach here (list never returns collections), so a
        // recursive collection DELETE cannot happen.
        check_key(key, false)?;
        match self.request("DELETE", &self.url_for(key, false)).call() {
            Ok(_) | Err(ureq::Error::Status(404, _)) => Ok(()),
            Err(e) => Err(format!("WebDAV 删除失败 {key}：{}", net::describe(&e))),
        }
    }
}

fn parse_propfind(xml: &str, base_path: &str) -> Vec<DavEntry> {
    let mut out = Vec::new();
    for block in xml_elements(xml, "response") {
        let Some(href) = first_text(block, "href") else {
            continue;
        };
        let href = xml_unescape(href.trim());
        let path = percent_decode(url_path(&href));
        let Some(key) = strip_base(&path, base_path) else {
            continue;
        };
        let is_dir = href.ends_with('/') || !xml_elements(block, "collection").is_empty();
        out.push(DavEntry {
            key,
            is_dir,
            size: first_text(block, "getcontentlength")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0),
            etag: first_text(block, "getetag")
                .map(|s| xml_unescape(s.trim()).trim_matches('"').to_string())
                .filter(|s| !s.is_empty()),
            modified_ms: first_text(block, "getlastmodified")
                .and_then(|s| parse_http_date(&xml_unescape(s.trim()))),
        });
    }
    out
}

/// `path` relative to `base` (both decoded), or `None` when outside it.
fn strip_base(path: &str, base: &str) -> Option<String> {
    let path = path.trim_end_matches('/');
    if path.len() < base.len() || !path.is_char_boundary(base.len()) {
        return None;
    }
    let (head, rest) = path.split_at(base.len());
    if !head.eq_ignore_ascii_case(base) {
        return None;
    }
    if rest.is_empty() {
        return Some(String::new());
    }
    rest.strip_prefix('/').map(str::to_string)
}

/// The path part of an absolute URL, or the input when it already is a path.
fn url_path(url: &str) -> &str {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    match rest {
        Some(r) => r.find('/').map_or("", |i| &r[i..]),
        None => url,
    }
}

// ---------------------------------------------------------------------------
// 3. S3-compatible (AWS S3 / Cloudflare R2 / MinIO / Aliyun OSS / Tencent COS)

pub struct S3Backend {
    scheme: &'static str,
    /// The Host header value.
    host: String,
    /// Path-style requests put the bucket into the path (`/bucket/key`).
    path_style: bool,
    region: String,
    bucket: String,
    prefix: String,
    access_key: String,
    secret_key: String,
}

impl S3Backend {
    pub fn new(
        endpoint: &str,
        region: &str,
        bucket: &str,
        prefix: &str,
        access_key: &str,
        secret_key: &str,
    ) -> Result<Self, String> {
        let ep = endpoint.trim().trim_end_matches('/');
        let (scheme, rest) = if let Some(r) = ep.strip_prefix("https://") {
            ("https", r)
        } else if let Some(r) = ep.strip_prefix("http://") {
            ("http", r)
        } else {
            ("https", ep)
        };
        let endpoint_host = rest.split('/').next().unwrap_or("").to_string();
        let bucket = bucket.trim().to_string();
        if endpoint_host.is_empty() || bucket.is_empty() {
            return Err("S3 Endpoint 或 Bucket 为空".into());
        }
        // Aliyun OSS and Tencent COS only accept virtual-hosted requests.
        let virtual_only =
            endpoint_host.ends_with(".aliyuncs.com") || endpoint_host.ends_with(".myqcloud.com");
        let (host, path_style) = if endpoint_host.starts_with(&format!("{bucket}.")) {
            (endpoint_host, false)
        } else if virtual_only {
            (format!("{bucket}.{endpoint_host}"), false)
        } else {
            (endpoint_host, true)
        };
        let region = region.trim();
        Ok(Self {
            scheme,
            host,
            path_style,
            region: if region.is_empty() {
                "auto".into()
            } else {
                region.into()
            },
            bucket,
            prefix: prefix.trim().trim_matches('/').to_string(),
            access_key: access_key.trim().to_string(),
            secret_key: secret_key.trim().to_string(),
        })
    }

    fn full_key(&self, key: &str) -> String {
        match (self.prefix.is_empty(), key.is_empty()) {
            (true, _) => key.to_string(),
            (false, true) => self.prefix.clone(),
            (false, false) => format!("{}/{key}", self.prefix),
        }
    }

    /// Encoded canonical URI of an object, or of the bucket for `None`.
    fn uri(&self, key: Option<&str>) -> String {
        let mut uri = String::new();
        if self.path_style {
            uri.push('/');
            uri.push_str(&uri_encode(&self.bucket, false));
        }
        match key {
            Some(k) => {
                uri.push('/');
                uri.push_str(&uri_encode(&self.full_key(k), true));
            }
            None if uri.is_empty() => uri.push('/'),
            None => {}
        }
        uri
    }

    /// Builds an AWS Signature V4 signed request.
    fn signed(
        &self,
        method: &str,
        uri: &str,
        query: &[(&str, &str)],
        payload: &[u8],
        range: Option<&Range<u64>>,
    ) -> ureq::Request {
        let (amz_date, date_stamp) = sigv4_now();
        let payload_hash = hex_encode(&Sha256::digest(payload));
        let mut pairs: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
            .collect();
        pairs.sort();
        let canonical_query = pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");

        let mut headers = BTreeMap::new();
        headers.insert("host", self.host.clone());
        headers.insert("x-amz-content-sha256", payload_hash.clone());
        headers.insert("x-amz-date", amz_date.clone());
        let range_value = range.map(|r| format!("bytes={}-{}", r.start, r.end.saturating_sub(1)));
        if let Some(v) = &range_value {
            headers.insert("range", v.clone());
        }
        let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
        let signed_headers = headers.keys().copied().collect::<Vec<_>>().join(";");
        let canonical_request = format!(
            "{method}\n{uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            hex_encode(&Sha256::digest(canonical_request.as_bytes()))
        );
        let k_date = hmac_sha256(
            format!("AWS4{}", self.secret_key).as_bytes(),
            date_stamp.as_bytes(),
        );
        let k_region = hmac_sha256(&k_date, self.region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex_encode(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key
        );

        let mut url = format!("{}://{}{uri}", self.scheme, self.host);
        if !canonical_query.is_empty() {
            url.push('?');
            url.push_str(&canonical_query);
        }
        let mut req = net::agent()
            .request(method, &url)
            .set("Host", &self.host)
            .set("x-amz-content-sha256", &payload_hash)
            .set("x-amz-date", &amz_date)
            .set("Authorization", &auth);
        if let Some(v) = &range_value {
            req = req.set("Range", v);
        }
        req
    }
}

impl StorageBackend for S3Backend {
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>, String> {
        let prefix = prefix.trim_matches('/');
        check_key(prefix, true)?;
        let full = self.full_key(prefix);
        let list_prefix = if full.is_empty() {
            String::new()
        } else {
            format!("{full}/")
        };
        let strip = if self.prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", self.prefix)
        };
        let uri = self.uri(None);
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _page in 0..10_000 {
            let mut query = vec![("list-type", "2"), ("prefix", list_prefix.as_str())];
            if let Some(t) = &token {
                query.push(("continuation-token", t.as_str()));
            }
            let xml = self
                .signed("GET", &uri, &query, &[], None)
                .call()
                .map_err(|e| format!("S3 列举失败：{}", net::describe(&e)))?
                .into_string()
                .map_err(|e| format!("S3 响应读取失败：{e}"))?;
            for block in xml_elements(&xml, "Contents") {
                let Some(raw) = first_text(block, "Key") else {
                    continue;
                };
                let raw = xml_unescape(raw);
                let Some(key) = raw.strip_prefix(&strip) else {
                    continue;
                };
                if key.ends_with('/') || check_key(key, false).is_err() {
                    continue;
                }
                out.push(ObjectMeta {
                    key: key.to_string(),
                    size: first_text(block, "Size")
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(0),
                    etag: first_text(block, "ETag")
                        .map(|s| xml_unescape(s.trim()).trim_matches('"').to_string()),
                    modified_ms: first_text(block, "LastModified")
                        .and_then(|s| parse_iso8601(s.trim())),
                });
            }
            let truncated = first_text(&xml, "IsTruncated").is_some_and(|v| v.trim() == "true");
            token = first_text(&xml, "NextContinuationToken").map(|t| xml_unescape(t.trim()));
            if !truncated || token.is_none() {
                out.sort_by(|a, b| a.key.cmp(&b.key));
                return Ok(out);
            }
        }
        Err("S3 列举分页过多".into())
    }

    fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Option<Vec<u8>>, String> {
        check_key(key, false)?;
        if range.as_ref().is_some_and(|r| r.start >= r.end) {
            return Ok(Some(Vec::new()));
        }
        match self
            .signed("GET", &self.uri(Some(key)), &[], &[], range.as_ref())
            .call()
        {
            Ok(resp) => {
                let partial = resp.status() == 206;
                let body = read_body(resp)?;
                Ok(Some(if partial { body } else { slice(body, range) }))
            }
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(ureq::Error::Status(416, _)) => Ok(Some(Vec::new())),
            Err(e) => Err(format!("S3 读取失败 {key}：{}", net::describe(&e))),
        }
    }

    fn put(&self, key: &str, data: &[u8]) -> Result<(), String> {
        check_key(key, false)?;
        self.signed("PUT", &self.uri(Some(key)), &[], data, None)
            .send_bytes(data)
            .map(|_| ())
            .map_err(|e| format!("S3 写入失败 {key}：{}", net::describe(&e)))
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        check_key(key, false)?;
        match self
            .signed("DELETE", &self.uri(Some(key)), &[], &[], None)
            .call()
        {
            Ok(_) | Err(ureq::Error::Status(404, _)) => Ok(()),
            Err(e) => Err(format!("S3 删除失败 {key}：{}", net::describe(&e))),
        }
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC accepts any key");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// `(YYYYMMDDTHHMMSSZ, YYYYMMDD)` for SigV4.
fn sigv4_now() -> (String, String) {
    let secs = now_secs();
    let (y, mo, d) = civil_from_days((secs / 86_400) as i64);
    let sod = secs % 86_400;
    let date = format!("{y:04}{mo:02}{d:02}");
    let time = format!(
        "{date}T{:02}{:02}{:02}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    );
    (time, date)
}

// ---------------------------------------------------------------------------
// 4. GitHub private repository (REST API)

pub struct GitHubBackend {
    owner: String,
    repo: String,
    branch: String,
    token: String,
}

impl GitHubBackend {
    pub fn new(owner: &str, repo: &str, branch: &str, token: &str) -> Result<Self, String> {
        let (owner, repo, token) = (owner.trim(), repo.trim(), token.trim());
        if owner.is_empty() || repo.is_empty() || token.is_empty() {
            return Err("GitHub Owner、仓库或 Token 为空".into());
        }
        let branch = branch.trim();
        Ok(Self {
            owner: owner.into(),
            repo: repo.into(),
            branch: if branch.is_empty() {
                "main".into()
            } else {
                branch.into()
            },
            token: token.into(),
        })
    }

    fn repo_url(&self) -> String {
        format!(
            "https://api.github.com/repos/{}/{}",
            uri_encode(&self.owner, false),
            uri_encode(&self.repo, false)
        )
    }

    fn contents_url(&self, key: &str) -> String {
        format!("{}/contents/{}", self.repo_url(), uri_encode(key, true))
    }

    fn req(&self, method: &str, url: &str) -> ureq::Request {
        net::agent()
            .request(method, url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28")
    }

    fn sha_of(&self, key: &str) -> Result<Option<String>, String> {
        let url = format!(
            "{}?ref={}",
            self.contents_url(key),
            uri_encode(&self.branch, false)
        );
        match self.req("GET", &url).call() {
            Ok(resp) => {
                let v: serde_json::Value = resp
                    .into_json()
                    .map_err(|e| format!("GitHub 响应解析失败：{e}"))?;
                Ok(v.get("sha").and_then(|s| s.as_str()).map(String::from))
            }
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => Err(format!("GitHub 读取失败 {key}：{}", net::describe(&e))),
        }
    }

    /// Keys that are written once and never replaced (no sha lookup needed).
    fn write_once(key: &str) -> bool {
        key.starts_with("packs/")
            || key.starts_with("blobs/")
            || (key.starts_with("devices/") && key.contains("/log/"))
    }
}

impl StorageBackend for GitHubBackend {
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>, String> {
        let prefix = prefix.trim_matches('/');
        check_key(prefix, true)?;
        let url = format!(
            "{}/git/trees/{}?recursive=1",
            self.repo_url(),
            uri_encode(&self.branch, false)
        );
        let v: serde_json::Value = match self.req("GET", &url).call() {
            Ok(resp) => resp
                .into_json()
                .map_err(|e| format!("GitHub 响应解析失败：{e}"))?,
            // 404: no such branch yet; 409: the repository is empty.
            Err(ureq::Error::Status(404 | 409, _)) => return Ok(Vec::new()),
            Err(e) => return Err(format!("GitHub 列举失败：{}", net::describe(&e))),
        };
        if v.get("truncated").and_then(|t| t.as_bool()) == Some(true) {
            return Err("GitHub 仓库文件过多，无法一次列出".into());
        }
        let want = if prefix.is_empty() {
            String::new()
        } else {
            format!("{prefix}/")
        };
        let mut out = Vec::new();
        for item in v
            .get("tree")
            .and_then(|t| t.as_array())
            .into_iter()
            .flatten()
        {
            let (Some("blob"), Some(path)) = (
                item.get("type").and_then(|t| t.as_str()),
                item.get("path").and_then(|p| p.as_str()),
            ) else {
                continue;
            };
            if !path.starts_with(&want) || check_key(path, false).is_err() {
                continue;
            }
            out.push(ObjectMeta {
                key: path.to_string(),
                size: item.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                etag: item.get("sha").and_then(|s| s.as_str()).map(String::from),
                modified_ms: None,
            });
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    fn get(&self, key: &str, range: Option<Range<u64>>) -> Result<Option<Vec<u8>>, String> {
        check_key(key, false)?;
        let url = format!(
            "{}?ref={}",
            self.contents_url(key),
            uri_encode(&self.branch, false)
        );
        // The raw media type works for files up to 100 MB (the JSON form
        // leaves `content` empty above 1 MB).
        match self
            .req("GET", &url)
            .set("Accept", "application/vnd.github.raw+json")
            .call()
        {
            Ok(resp) => Ok(Some(slice(read_body(resp)?, range))),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => Err(format!("GitHub 读取失败 {key}：{}", net::describe(&e))),
        }
    }

    fn put(&self, key: &str, data: &[u8]) -> Result<(), String> {
        check_key(key, false)?;
        let mut sha = if Self::write_once(key) {
            None
        } else {
            self.sha_of(key)?
        };
        let content = B64.encode(data);
        for attempt in 0..3 {
            let mut body = serde_json::json!({
                "message": format!("plumo: {key}"),
                "content": content,
                "branch": self.branch,
            });
            if let Some(s) = &sha {
                body["sha"] = serde_json::Value::String(s.clone());
            }
            match self.req("PUT", &self.contents_url(key)).send_json(body) {
                Ok(_) => return Ok(()),
                // 422: exists but no sha given; 409: another commit got in first.
                Err(ureq::Error::Status(409 | 422, _)) if attempt < 2 => sha = self.sha_of(key)?,
                Err(e) => return Err(format!("GitHub 写入失败 {key}：{}", net::describe(&e))),
            }
        }
        Err(format!("GitHub 写入失败 {key}：多次冲突"))
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        check_key(key, false)?;
        for attempt in 0..3 {
            let Some(sha) = self.sha_of(key)? else {
                return Ok(());
            };
            let body = serde_json::json!({
                "message": format!("plumo: delete {key}"),
                "sha": sha,
                "branch": self.branch,
            });
            match self.req("DELETE", &self.contents_url(key)).send_json(body) {
                Ok(_) | Err(ureq::Error::Status(404, _)) => return Ok(()),
                Err(ureq::Error::Status(409, _)) if attempt < 2 => {}
                Err(e) => return Err(format!("GitHub 删除失败 {key}：{}", net::describe(&e))),
            }
        }
        Err(format!("GitHub 删除失败 {key}：多次冲突"))
    }

    fn supports_range(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Small HTTP / XML / encoding helpers

fn read_body(resp: ureq::Response) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    resp.into_reader()
        .take(MAX_BODY)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取响应失败：{e}"))?;
    Ok(buf)
}

fn slice(mut buf: Vec<u8>, range: Option<Range<u64>>) -> Vec<u8> {
    let Some(r) = range else {
        return buf;
    };
    let len = buf.len() as u64;
    let (start, end) = (r.start.min(len) as usize, r.end.min(len) as usize);
    buf.truncate(end);
    buf.drain(..start.min(end));
    buf
}

/// Percent-encodes everything except RFC 3986 unreserved characters (and
/// `/` when `keep_slash`), as SigV4 and URL paths need.
pub(crate) fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        (b as char).to_digit(16).map(|d| d as u8)
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Inner text of every element whose local name (ignoring any namespace
/// prefix) is `local`. Self-closing elements yield "".
pub(crate) fn xml_elements<'a>(xml: &'a str, local: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = xml[pos..].find('<') {
        let start = pos + rel;
        let Some(len) = xml[start..].find('>') else {
            break;
        };
        let tag = &xml[start + 1..start + len];
        pos = start + len + 1;
        if tag.starts_with(['/', '?', '!']) {
            continue;
        }
        let self_closing = tag.ends_with('/');
        let name = tag
            .trim_end_matches('/')
            .split(char::is_whitespace)
            .next()
            .unwrap_or("");
        if !name
            .rsplit(':')
            .next()
            .unwrap_or("")
            .eq_ignore_ascii_case(local)
        {
            continue;
        }
        if self_closing {
            out.push("");
            continue;
        }
        let close = format!("</{name}");
        let Some(end) = xml[pos..].find(&close) else {
            break;
        };
        out.push(&xml[pos..pos + end]);
        pos += end + close.len();
    }
    out
}

pub(crate) fn first_text<'a>(xml: &'a str, local: &str) -> Option<&'a str> {
    xml_elements(xml, local).into_iter().next()
}

pub(crate) fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let decoded = rest.find(';').filter(|&j| j <= 10).and_then(|semi| {
            let entity = &rest[1..semi];
            let ch = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            ch.map(|c| (c, semi))
        });
        match decoded {
            Some((c, semi)) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// RFC 1123 dates (`Sun, 13 Dec 2026 06:05:01 GMT`) to Unix milliseconds.
pub(crate) fn parse_http_date(s: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let parts: Vec<&str> = s.split_whitespace().collect();
    let [_, day, mon, year, time, ..] = parts.as_slice() else {
        return None;
    };
    let mon = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(mon))? as u32 + 1;
    civil_to_ms(year.parse().ok()?, mon, day.parse().ok()?, time)
}

/// ISO 8601 UTC timestamps (`2026-12-13T06:05:01.000Z`) to Unix milliseconds.
pub(crate) fn parse_iso8601(s: &str) -> Option<u64> {
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let time = time.trim_end_matches('Z').split(['.', '+']).next()?;
    civil_to_ms(y, m, day, time)
}

fn civil_to_ms(y: i64, m: u32, d: u32, hms: &str) -> Option<u64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut t = hms.split(':');
    let (h, mi, s): (u64, u64, u64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next().unwrap_or("0").parse().ok()?,
    );
    let days = u64::try_from(days_from_civil(y, m, d)).ok()?;
    Some((days * 86_400 + h * 3600 + mi * 60 + s) * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nutstore_style_propfind() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:">
 <d:response><d:href>/dav/Plumo%20Notes/</d:href><d:propstat><d:prop>
   <d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
 <d:response><d:href>https://dav.example.com/dav/Plumo%20Notes/blobs/</d:href><d:propstat><d:prop>
   <d:resourcetype><d:collection/></d:resourcetype><d:getcontentlength/></d:prop></d:propstat></d:response>
 <d:response><d:href>/dav/Plumo%20Notes/%E7%AC%94%E8%AE%B0&amp;1.md</d:href><d:propstat><d:prop>
   <d:resourcetype/><d:getcontentlength>42</d:getcontentlength>
   <d:getlastmodified>Sun, 13 Dec 2026 06:05:01 GMT</d:getlastmodified>
   <d:getetag>"abc"</d:getetag></d:prop></d:propstat></d:response>
</d:multistatus>"#;
        let entries = parse_propfind(xml, "/dav/Plumo Notes");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].key, "");
        assert!(entries[1].is_dir && entries[1].key == "blobs");
        let file = &entries[2];
        assert_eq!(file.key, "笔记&1.md");
        assert!(!file.is_dir);
        assert_eq!(file.size, 42);
        assert_eq!(file.etag.as_deref(), Some("abc"));
        // 2026-12-13T06:05:01Z
        assert_eq!(file.modified_ms, Some(1_797_141_901_000));
        assert_eq!(parse_iso8601("2026-12-13T06:05:01.000Z"), file.modified_ms);
    }

    #[test]
    fn rejects_escaping_keys_and_encodes_uris() {
        for bad in [
            "../x",
            "a/../b",
            "a\\b",
            "C:/x",
            "a//b",
            "con",
            "a/NUL.txt",
            "a/b.",
            "x\u{0}",
        ] {
            assert!(check_key(bad, false).is_err(), "{bad}");
        }
        assert!(check_key("blobs/ab/cdef", false).is_ok());
        assert!(check_key("plain/笔记/图 1.png", false).is_ok());
        assert_eq!(uri_encode("a b/c+d~", true), "a%20b/c%2Bd~");
        assert_eq!(percent_decode("%E7%AC%94%20x"), "笔 x");
        assert_eq!(slice(b"0123456789".to_vec(), Some(2..5)), b"234");
        assert_eq!(xml_unescape("a&amp;b&#x4E2D;&lt;"), "a&b中<");
    }

    #[test]
    fn local_backend_lists_recursively_and_reads_ranges() {
        let dir = std::env::temp_dir().join(format!("plumo-backend-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let b = LocalFolderBackend::new(dir.clone()).unwrap();
        b.put("blobs/ab/abcd", b"0123456789").unwrap();
        b.put("heads/dev-1", b"x").unwrap();
        let keys: Vec<_> = b.list("").unwrap().into_iter().map(|m| m.key).collect();
        assert_eq!(keys, ["blobs/ab/abcd", "heads/dev-1"]);
        assert_eq!(b.list("blobs").unwrap().len(), 1);
        assert_eq!(b.get("blobs/ab/abcd", Some(3..6)).unwrap().unwrap(), b"345");
        assert!(b.get("../escape", None).is_err());
        b.delete("heads/dev-1").unwrap();
        b.delete("heads/dev-1").unwrap();
        assert!(b.get("heads/dev-1", None).unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
