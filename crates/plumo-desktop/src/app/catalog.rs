//! Offline, first-party status bar plugins for the Explore panel.
mod store;
#[cfg(test)]
mod tests;

use super::*;
use plumo_core::plugin::{BuiltinScriptEngine, NoteContext, ScriptEngine, sha256_hex};
use store::{Action, Status};

#[derive(Default)]
pub(super) struct Catalog {
    details: Option<&'static str>,
}

struct Package {
    id: &'static str,
    name: (&'static str, &'static str),
    summary: (&'static str, &'static str),
    icon: Lucide,
    source: &'static str,
}

const VERSION: &str = "1.0.0";
static PICKS: &[Package] = &[
    Package {
        id: "plumo-reading-time",
        name: ("阅读时长", "Reading time"),
        summary: (
            "按每分钟 250 字估算当前笔记的阅读时间。",
            "Estimate reading time at 250 words per minute.",
        ),
        icon: Lucide::Eye,
        source: r#"plumo.statusBar({"type":"badge","text":"~{{reading_minutes}} min","tone":"info"});"#,
    },
    Package {
        id: "plumo-daily-draft",
        name: ("千字草稿", "1,000-word draft"),
        summary: (
            "跟踪单篇笔记的千字目标，达标后变为绿色。",
            "Track a 1,000-word goal per note. The bar turns green at the goal.",
        ),
        icon: Lucide::NotebookPen,
        source: r#"plumo.statusBar({"type":"progress","value":"{{progress}}","label":"{{percent}}%"});"#,
    },
    Package {
        id: "plumo-structure",
        name: ("结构计数", "Structure"),
        summary: (
            "并排显示标题数（H）与行数（L）。",
            "See the number of headings (H) and lines (L) side by side.",
        ),
        icon: Lucide::ListTree,
        source: r#"plumo.statusBar({"type":"text","text":"{{headings}} H · {{lines}} L","style":"muted"});"#,
    },
];

impl Package {
    fn manifest(&self) -> String {
        serde_json::json!({
            "id": self.id,
            "name": format!("{} / {}", self.name.0, self.name.1),
            "version": VERSION,
            "apiVersion": 1,
            "author": "Plumo",
            "description": format!("{} {}", self.summary.0, self.summary.1),
            "main": "main.js",
            "platforms": ["desktop"],
            "permissions": ["notes:read"],
            "contributes": { "statusBar": true }
        })
        .to_string()
    }

    fn details(&self, locale: Locale, cx: &App) -> AnyElement {
        let sample = NoteContext {
            words: 750,
            reading_minutes: 3,
            headings: 5,
            lines: 42,
            ..Default::default()
        };
        let preview = BuiltinScriptEngine
            .eval_status_bar(self.source, &sample, &Default::default())
            .ok()
            .flatten()
            .map(|node| crate::plugins::render_ui_node(&node, cx));
        let hash = sha256_hex(self.source.as_bytes());
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1p5()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(muted)
            .child(h_flex().gap_3().items_center()
                .child(locale.t("状态栏示例", "Sample status bar"))
                .children(preview))
            .child(format!("Plumo  ·  v{VERSION}  ·  Desktop API 1  ·  .plumo/plugins/{}/", self.id))
            .child(locale.t(
                "权限 notes:read · 使用当前笔记的统计数据，不写入笔记，不联网。",
                "Permission: notes:read · Uses current note statistics. No note edits or network access.",
            ))
            .child(format!("main.js  ·  SHA-256  {} {}", &hash[..32], &hash[32..]))
            .child(locale.t(
                "信任按插件 ID 和入口哈希在本机所有笔记库生效。",
                "Trust applies to this ID and entry hash across all vaults on this device.",
            ))
            .into_any_element()
    }
}

impl Workspace {
    pub(super) fn catalog_allowed(&self) -> bool {
        store::writable(
            self.app_state.local_security_mode,
            self.locked_screen,
            self.local_unlock_key.is_some(),
        )
    }

    pub(crate) fn render_catalog(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let allowed = self.catalog_allowed();
        let statuses = store::inspect(&self.vault.root, &self.app_state.enabled_plugins, allowed);
        let theme = cx.theme();
        let (border, muted, accent, success, warning) = (
            theme.border,
            theme.muted_foreground,
            theme.info,
            theme.success,
            theme.warning,
        );
        let mut list = v_flex().w_full().gap_2().child(
            h_flex().items_center().justify_between()
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD)
                    .child(locale.t("离线精选", "Offline picks")))
                .when(allowed, |row| row.child(
                    Button::new("catalog-refresh").ghost().xsmall().icon(Lucide::RefreshCw)
                        .tooltip(locale.t("重新校验插件", "Verify plugins again"))
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.notify())),
                )),
        ).child(div().text_xs().text_color(if allowed { muted } else { warning }).child(
            if allowed {
                locale.t("安装不会启用插件。启用或撤销信任会影响本机所有笔记库。",
                    "Installation leaves plugins disabled. Trust changes affect all vaults on this device.")
            } else {
                locale.t("解锁笔记库后可安装或启用插件。",
                    "Unlock the vault to install or enable plugins.")
            },
        ));

        for (pkg, status) in PICKS.iter().zip(statuses) {
            let expanded = self.catalog.details == Some(pkg.id);
            let (label, color) = match status {
                Status::Available => (locale.t("未安装", "Not installed"), muted),
                Status::Installed => (locale.t("已安装 · 未启用", "Installed · Off"), accent),
                Status::Enabled => (locale.t("已启用", "Enabled"), success),
                Status::Changed => (
                    locale.t("文件有变更或不完整", "Changed or incomplete"),
                    warning,
                ),
                Status::Duplicate => (locale.t("插件 ID 冲突", "ID conflict"), warning),
                Status::Blocked => (locale.t("无法安全校验", "Cannot verify safely"), warning),
                Status::PriorTrust => (locale.t("已有其他信任记录", "Prior trust"), warning),
                Status::Protected => (locale.t("仅浏览", "Browse only"), muted),
            };
            let action = match status {
                Status::Available => Some((Action::Install, locale.t("安装", "Install"))),
                Status::Installed if expanded => {
                    Some((Action::Enable, locale.t("信任并启用", "Trust & enable")))
                }
                Status::Enabled => Some((Action::Revoke, locale.t("停用", "Disable"))),
                _ if allowed && self.app_state.enabled_plugins.contains_key(pkg.id) => {
                    Some((Action::Revoke, locale.t("撤销信任", "Revoke trust")))
                }
                _ => None,
            };
            let mut buttons = h_flex().gap_1().flex_shrink_0().child(
                Button::new(SharedString::from(format!("catalog-details-{}", pkg.id)))
                    .ghost()
                    .xsmall()
                    .label(if expanded {
                        locale.t("收起", "Close")
                    } else if status == Status::Installed {
                        locale.t("查看权限", "Review permissions")
                    } else {
                        locale.t("详情", "Details")
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.catalog.details = (!expanded).then_some(pkg.id);
                        cx.notify();
                    })),
            );
            let mut consent = None;
            if let Some((action, text)) = action {
                let root = self.vault.root.clone();
                let button =
                    Button::new(SharedString::from(format!("catalog-{action:?}-{}", pkg.id)))
                        .outline()
                        .xsmall()
                        .label(text)
                        .when(action == Action::Install, |b| b.icon(Lucide::Plus))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            if action == Action::Install && this.storage_busy(window, cx) {
                                return;
                            }
                            let allowed = root == this.vault.root && this.catalog_allowed();
                            match store::apply(
                                &root,
                                &mut this.app_state.enabled_plugins,
                                allowed,
                                pkg,
                                action,
                            ) {
                                Ok(()) if action == Action::Install => {
                                    this.catalog.details = Some(pkg.id);
                                    window.push_notification(
                                        Notification::info(this.locale.t(
                                            "已安装，尚未启用。",
                                            "Installed, not yet enabled.",
                                        )),
                                        cx,
                                    );
                                }
                                Ok(()) => this.persist_state(Some(window), cx),
                                Err(err) => {
                                    let message = this.locale.t(
                                "操作未完成，请检查目录、文件和信任记录。",
                                "Operation incomplete. Check the folder, files and trust record.",
                            );
                                    window.push_notification(
                                        Notification::error(format!("{message} {err}")),
                                        cx,
                                    );
                                }
                            }
                            cx.notify();
                        }));
                if action == Action::Enable {
                    consent = Some(button);
                } else {
                    buttons = buttons.child(button);
                }
            }
            let mut item = v_flex()
                .gap_2()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(if expanded { accent } else { border })
                .child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(Icon::new(pkg.icon).small().text_color(accent))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(locale.t(pkg.name.0, pkg.name.1)),
                                        )
                                        .child(div().text_xs().text_color(color).child(label)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(locale.t(pkg.summary.0, pkg.summary.1)),
                                ),
                        )
                        .child(buttons),
                );
            if expanded {
                item = item.child(pkg.details(locale, cx));
                if let Some(button) = consent {
                    item = item.child(h_flex().child(button));
                }
                let hint = match status {
                    Status::PriorTrust => Some(locale.t(
                        "若要继续，请先撤销本机旧信任。", "Revoke prior device trust before proceeding.",
                    )),
                    Status::Changed | Status::Blocked | Status::Duplicate => Some(locale.t(
                        "无法确认是内置版本。目录不会覆盖文件，已有信任可能仍然生效。",
                        "Unverified copy. No files will be replaced. Existing trust may still apply.",
                    )),
                    _ => None,
                };
                if let Some(text) = hint {
                    item = item.child(div().text_xs().text_color(warning).child(text));
                }
            }
            list = list.child(item);
        }
        list.into_any_element()
    }
}
