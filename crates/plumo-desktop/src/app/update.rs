//! User-triggered checks for stable Plumo releases on GitHub.

use std::{io::Read, time::Duration};

use gpui::prelude::*;
use gpui::{AnyElement, ClickEvent, Context, Window, div};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, button::Button, h_flex, v_flex};
use serde::Deserialize;

use super::Workspace;

const LATEST_URL: &str = "https://api.github.com/repos/zen-box/plumo/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/zen-box/plumo/releases/tag/";
const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_TAG_BYTES: usize = 128;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum UpdateState {
    #[default]
    Idle,
    Checking,
    Current,
    Available {
        tag: String,
        url: String,
    },
    Unpublished,
    Error,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
}

fn stable_version(tag: &str) -> Option<[u64; 3]> {
    if tag.len() > MAX_TAG_BYTES {
        return None;
    }
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let core = match version.split_once('+') {
        Some((core, build)) => {
            if !build.split('.').all(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }) {
                return None;
            }
            core
        }
        None => version,
    };
    let number = |part: &str| {
        if (part.len() > 1 && part.starts_with('0')) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse::<u64>().ok()
    };
    let mut parts = core.split('.');
    let version = [
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next()?)?,
    ];
    parts.next().is_none().then_some(version)
}

fn decode_release(bytes: &[u8], installed: &str) -> Option<UpdateState> {
    let release: Release = serde_json::from_slice(bytes).ok()?;
    if release.draft || release.prerelease {
        return Some(UpdateState::Unpublished);
    }
    let latest = stable_version(&release.tag_name)?;
    let installed = stable_version(installed)?;
    let url = format!("{RELEASE_PAGE}{}", release.tag_name);
    if release.html_url != url {
        return None;
    }
    Some(if latest > installed {
        UpdateState::Available {
            tag: release.tag_name,
            url,
        }
    } else {
        UpdateState::Current
    })
}

fn read_release(status: u16, body: impl Read, installed: &str) -> UpdateState {
    match status {
        404 => UpdateState::Unpublished,
        200 => {
            let mut bytes = Vec::new();
            if body
                .take((MAX_BODY_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .is_err()
                || bytes.len() > MAX_BODY_BYTES
            {
                return UpdateState::Error;
            }
            decode_release(&bytes, installed).unwrap_or(UpdateState::Error)
        }
        _ => UpdateState::Error,
    }
}

fn check_latest_release() -> UpdateState {
    let agent = ureq::AgentBuilder::new()
        .https_only(true)
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .user_agent("Plumo-Desktop")
        .build();
    let response = match agent
        .get(LATEST_URL)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .call()
    {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(_) => return UpdateState::Error,
    };
    read_release(
        response.status(),
        response.into_reader(),
        env!("CARGO_PKG_VERSION"),
    )
}

impl Workspace {
    fn check_for_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update == UpdateState::Checking {
            return;
        }
        self.update = UpdateState::Checking;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { check_latest_release() })
                .await;
            this.update(cx, |this, cx| {
                this.update = result;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn render_update(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let muted = cx.theme().muted_foreground;
        let (status, release_url) = match &self.update {
            UpdateState::Idle => (None, None),
            UpdateState::Checking => (
                Some(locale.t("正在检查更新…", "Checking for updates…").into()),
                None,
            ),
            UpdateState::Current => (
                Some(locale.t("已是最新版本。", "Plumo is up to date.").into()),
                None,
            ),
            UpdateState::Available { tag, url } => (
                Some(
                    locale
                        .t(
                            "新版本 {version} 已发布。",
                            "Version {version} is available.",
                        )
                        .replace("{version}", tag),
                ),
                Some(url.clone()),
            ),
            UpdateState::Unpublished => (
                Some(
                    locale
                        .t(
                            "GitHub 上暂无正式版本。",
                            "No stable release is available on GitHub.",
                        )
                        .into(),
                ),
                None,
            ),
            UpdateState::Error => (
                Some(
                    locale
                        .t(
                            "无法检查更新，请稍后重试。",
                            "Could not check for updates. Try again later.",
                        )
                        .into(),
                ),
                None,
            ),
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("check-for-updates")
                            .small()
                            .outline()
                            .label(locale.t("检查更新", "Check for updates"))
                            .disabled(self.update == UpdateState::Checking)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.check_for_updates(window, cx);
                            })),
                    )
                    .when_some(release_url, |row, url| {
                        row.child(
                            Button::new("open-update-release")
                                .small()
                                .outline()
                                .label(locale.t("在 GitHub 查看发行版", "View release on GitHub"))
                                .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url)),
                        )
                    }),
            )
            .when_some(status, |panel, text| {
                panel.child(div().text_xs().text_color(muted).child(text))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn release(tag: &str) -> Value {
        json!({
            "tag_name": tag,
            "html_url": format!("{RELEASE_PAGE}{tag}"),
            "draft": false,
            "prerelease": false,
        })
    }

    fn read(status: u16, release: Value) -> UpdateState {
        read_release(status, release.to_string().as_bytes(), "0.1.0")
    }

    #[test]
    fn compares_stable_versions_numerically() {
        assert_eq!(stable_version("v0.10.2"), Some([0, 10, 2]));
        assert!(stable_version("0.10.0") > stable_version("0.9.99"));
        assert_eq!(
            stable_version("1.2.3+build.001-abc"),
            stable_version("1.2.3")
        );
        assert_eq!(read(200, release("0.1.0+build.001")), UpdateState::Current);
        assert_eq!(read(200, release("v0.0.9")), UpdateState::Current);
        assert_eq!(
            read(200, release("v0.10.0")),
            UpdateState::Available {
                tag: "v0.10.0".into(),
                url: format!("{RELEASE_PAGE}v0.10.0"),
            }
        );
    }

    #[test]
    fn rejects_invalid_or_unbounded_version_tags() {
        for tag in [
            "",
            "1.2",
            "1.2.3.4",
            "1.2.",
            "v01.2.3",
            "1.02.3",
            "1.2.03",
            " v1.2.3",
            "1.2.3\n",
            "1.2.3-rc.1",
            "1.2.3+",
            "1.2.3+a..b",
            "1.2.3+a+b",
            "1.2.3+x/y",
            "1.2.3?x",
            "1.2.3%2f",
            "1.2.３",
            "18446744073709551616.0.0",
        ] {
            assert_eq!(stable_version(tag), None, "{tag:?}");
        }
        assert_eq!(
            stable_version(&format!("1.2.3+{}", "a".repeat(MAX_TAG_BYTES))),
            None
        );
        let mut value = release("v0.2.0");
        value["tag_name"] = json!(2);
        assert_eq!(read(200, value), UpdateState::Error);
    }

    #[test]
    fn requires_the_exact_official_release_page() {
        for url in [
            "http://github.com/zen-box/plumo/releases/tag/v0.2.0",
            "https://github.com.evil.test/zen-box/plumo/releases/tag/v0.2.0",
            "https://github.com/other/plumo/releases/tag/v0.2.0",
            "https://github.com/zen-box/plumo/releases/tag/v0.3.0",
            "https://github.com/zen-box/plumo/releases/tag/v0.2.0?download=1",
            "https://github.com/zen-box/plumo/releases/tag/v0.2.0#assets",
        ] {
            let mut value = release("v0.2.0");
            value["html_url"] = json!(url);
            assert_eq!(read(200, value), UpdateState::Error, "{url}");
        }
    }

    #[test]
    fn handles_status_flags_and_body_limits() {
        assert_eq!(read(404, Value::Null), UpdateState::Unpublished);
        assert_eq!(read(302, release("v0.2.0")), UpdateState::Error);
        assert_eq!(read(403, Value::Null), UpdateState::Error);
        for field in ["draft", "prerelease"] {
            let mut value = release("v0.2.0");
            value[field] = json!(true);
            assert_eq!(read(200, value), UpdateState::Unpublished);
        }
        assert_eq!(read(200, Value::Null), UpdateState::Error);
        let mut body = release("v0.1.0").to_string().into_bytes();
        body.resize(MAX_BODY_BYTES, b' ');
        assert_eq!(
            read_release(200, body.as_slice(), "0.1.0"),
            UpdateState::Current
        );
        body.push(b' ');
        assert_eq!(
            read_release(200, body.as_slice(), "0.1.0"),
            UpdateState::Error
        );
    }
}
